use super::*;
use zerqon_entities::{AnimalAction, SpawnHabitat};
use zerqon_protocol::codec::put_varint;

pub(super) fn habitat(world: &World, data: &GameData, x: i32, z: i32) -> SpawnHabitat {
    let biome = world.biome_at(x, z);
    if let Some(p) = data.normal {
        if biome == p.desert {
            return SpawnHabitat::Desert;
        }
        if biome == p.snowy_plains {
            return SpawnHabitat::Snow;
        }
        if biome == p.mountains {
            return SpawnHabitat::Mountains;
        }
    }
    if data.nether.is_some_and(|p| p.soul_sand_valley == biome) {
        return SpawnHabitat::SoulSandValley;
    }
    SpawnHabitat::Temperate
}

pub(super) fn appearance(mob: &Mob) -> Option<Vec<u8>> {
    let mut packet = vec![101];
    put_varint(mob.id, &mut packet);
    // Both species extend AgeableMob, whose baby flag occupies index 16.
    match mob.kind {
        MobKind::Sheep => {
            packet.extend_from_slice(&[17, 0, mob.coat | (u8::from(mob.sheared) << 4), 255])
        }
        MobKind::Rabbit => packet.extend_from_slice(&[17, 1, mob.coat, 255]),
        _ => return None,
    }
    Some(packet)
}

pub(super) fn sound(action: AnimalAction) -> &'static str {
    match action {
        AnimalAction::Milk => "minecraft:entity.cow.milk",
        AnimalAction::Shear => "minecraft:entity.sheep.shear",
        AnimalAction::Dye(_) => "minecraft:item.dye.use",
    }
}

type GrassEdit = ([i32; 3], u32, u32);
impl ChunkView {
    pub(super) fn grass_edit(&self, [x, y, z]: [i32; 3]) -> Option<GrassEdit> {
        let chunk = self.chunks.get(&(x.div_euclid(16), z.div_euclid(16)))?;
        let at = |height| {
            let id = chunk.get_block(x.rem_euclid(16) as u8, height, z.rem_euclid(16) as u8)?;
            self.blocks.state(zerqon_blocks::StateId(id)).ok()
        };
        let plant = at(y)?;
        if plant.key() == "minecraft:short_grass" {
            return Some(([x, y, z], plant.id().0, self.blocks.air().0));
        }
        let ground = at(y - 1)?;
        if ground.key() != "minecraft:grass_block" {
            return None;
        }
        let dirt = self
            .blocks
            .resolve("minecraft:dirt", &BTreeMap::new())
            .ok()?;
        Some(([x, y - 1, z], ground.id().0, dirt.0))
    }
}

pub(super) fn grass_edits(
    view: &ChunkView,
    engine: &EntityWorld,
    changes: &[EntityChange],
) -> Vec<(i32, GrassEdit)> {
    let mut claimed = HashSet::new();
    changes
        .iter()
        .filter_map(|change| {
            let EntityChange::AteGrass { id } = change else {
                return None;
            };
            let mob = engine.get(*id).filter(|m| m.alive() && m.on_ground)?;
            let edit = view.grass_edit(mob.position.map(|x| x.floor() as i32))?;
            claimed.insert(edit.0).then_some((*id, edit))
        })
        .take(16)
        .collect()
}

impl Mobs {
    // Called with the mob serial lock held, after the tick's gameplay read
    // guard has been released. Only regrow wool if the original grass remained.
    pub(super) async fn graze(&self, targets: Vec<(i32, GrassEdit)>) -> Result<()> {
        if targets.is_empty() {
            return Ok(());
        }
        // Without griefing the grass stays, but the wool grows all the same.
        let griefs = self
            .players
            .rules()
            .enabled(crate::runtime::rules::Rule::MobGriefing);
        let edits = targets
            .iter()
            .filter(|_| griefs)
            .map(|(_, edit)| *edit)
            .collect();
        match self.world.edit_blocks_if(edits).await {
            Err(error)
                if error
                    .downcast_ref::<crate::runtime::BulkEditConflict>()
                    .is_some() =>
            {
                return Ok(());
            }
            result => {
                result?;
            }
        }
        let batches = self
            .persist_interaction(move |engine| {
                let mut changes = Vec::new();
                for (id, _) in targets {
                    changes.extend(engine.grazed(id)?);
                }
                Ok(changes)
            })
            .await??;
        self.players.dispatch_batches(batches)?;
        Ok(())
    }
}
