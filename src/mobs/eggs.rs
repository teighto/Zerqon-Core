use super::*;
use crate::{game_mode::GameMode, player_inventory::InventoryHandle};
use zerqon_blocks::{Bounds, Direction, Interaction, Position, StateId};
use zerqon_inventory::{Hand, UseOnRequest};

pub(crate) enum EggTarget {
    Block(UseOnRequest),
    Liquid([f32; 2]),
}

impl ChunkView {
    fn egg_position(
        &self,
        target: &EggTarget,
        dimension: Dimension,
        mode: GameMode,
        eye: [f64; 3],
        sneaking: bool,
    ) -> Result<Option<Position>> {
        let block = |p: Position| {
            self.chunks
                .get(&(p.x.div_euclid(16), p.z.div_euclid(16)))?
                .get_block(p.x.rem_euclid(16) as u8, p.y, p.z.rem_euclid(16) as u8)
                .map(StateId)
        };
        let creative = mode == GameMode::Creative;
        let reach = if creative { 5.0 } else { 4.5 };
        let destination = match target {
            EggTarget::Block(request) => {
                let p = request.block;
                let pos = Position::new(p.x, p.y, p.z);
                if request.world_border_hit
                    || !dimension.contains_y(p.y)
                    || !request
                        .hit
                        .iter()
                        .all(|n| n.is_finite() && (-0.0001..=1.0001).contains(n))
                {
                    return Ok(None);
                }
                let Some(state) = block(pos) else {
                    return Ok(None);
                };
                let clicked = self.blocks.state(state)?;
                if clicked.is_air() || (!sneaking && clicked.interactive()) {
                    return Ok(None);
                }
                let face = Direction::from_id(request.face as u8).ok_or("Invalid face")?;
                let adjacent = pos.relative(face).ok_or("Invalid egg destination")?;
                let offset = [adjacent.x - p.x, adjacent.y - p.y, adjacent.z - p.z];
                let mut hit = [0.0; 3];
                for (i, c) in [p.x, p.y, p.z].into_iter().enumerate() {
                    hit[i] =
                        f64::from(c) + f64::from(request.hit[i]) + 0.001 * f64::from(offset[i]);
                }
                if !zerqon_entities::can_reach_box(eye, hit, 0.001, 0.001, reach, self) {
                    return Ok(None);
                }
                if clicked.collision()?.is_empty() {
                    pos
                } else {
                    adjacent
                }
            }
            EggTarget::Liquid(rotation) => {
                let context = Interaction {
                    eye,
                    block_range: reach,
                    creative,
                    operator: false,
                    blockers: &[],
                    bounds: Bounds {
                        min: Position::new(-30_000_000, dimension.min_y(), -30_000_000),
                        max: Position::new(
                            30_000_000,
                            dimension.min_y() + dimension.height() as i32 - 1,
                            30_000_000,
                        ),
                    },
                };
                // An empty bucket traces source fluids without skipping a nearer
                // solid. Read its hit only: spawning never drains the liquid.
                let Some((plan, _)) =
                    self.blocks
                        .plan_bucket(&block, &context, *rotation, "minecraft:bucket")?
                else {
                    return Ok(None);
                };
                let Some(change) = plan.changes().first() else {
                    return Ok(None);
                };
                if !matches!(
                    self.blocks.state(change.expected)?.key(),
                    "minecraft:water" | "minecraft:lava"
                ) {
                    return Ok(None);
                }
                change.position
            }
        };
        Ok(
            (dimension.contains_y(destination.y) && block(destination).is_some())
                .then_some(destination),
        )
    }
}

impl Mobs {
    pub(crate) async fn use_spawn_egg(
        &self,
        actor: (Uuid, i32),
        hand: Hand,
        inventory: &InventoryHandle,
        target: EggTarget,
    ) -> Result<bool> {
        let _serial = self.serial.lock().await;
        let Some(stack) = inventory.held_stack(hand)? else {
            return Ok(false);
        };
        let Some(kind) = MobKind::from_spawn_egg(&inventory.item_key(&stack)?) else {
            return Ok(false);
        };
        let (uuid, player) = actor;
        let world = Arc::clone(&self.world);
        let blocks = Arc::clone(&self.blocks);
        let aim = move || -> Result<_> {
            let Some((mode, eye, _)) = world.players.combat_pose(uuid, player)? else {
                return Ok(None);
            };
            if world.players.dimension_of(uuid)? != Some(world.dimension) {
                return Ok(None);
            }
            let view = ChunkView::new(world.nearby_chunks(eye[0], eye[2])?, Arc::clone(&blocks));
            let sneaking = world.players.is_sneaking(uuid, player)?;
            let Some(pos) = view.egg_position(&target, world.dimension, mode, eye, sneaking)?
            else {
                return Ok(None);
            };
            if !world
                .dimension
                .contains_y(pos.y + kind.dimensions()[1].ceil() as i32 - 1)
            {
                return Ok(None);
            }
            Ok(Some((pos, view)))
        };
        let cell = {
            let _guard = self.gameplay.read().await;
            let Some((pos, _)) = aim()? else {
                return Ok(false);
            };
            pos
        };
        let habitat = super::husbandry::habitat(&self.world, &self.data, cell.x, cell.z);
        let id = self.ids.next_of(super::room(kind))?;
        let trade = inventory.consume_hand(hand, stack).await?;
        self.commit_interaction(inventory, trade, move |engine| {
            let Some((pos, view)) = aim()? else {
                return Err("Spawn target no longer available".into());
            };
            if pos != cell {
                return Err("Spawn target changed".into());
            }
            let feet = [
                f64::from(pos.x) + 0.5,
                f64::from(pos.y),
                f64::from(pos.z) + 0.5,
            ];
            Ok(vec![engine.spawn_in(
                id,
                Uuid::new_v4(),
                kind,
                feet,
                &view,
                habitat,
            )?])
        })
        .await?;
        Ok(true)
    }
}
