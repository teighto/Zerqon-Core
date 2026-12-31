//! Blocks react when something beside them changes: torches fall, fences let
//! go and doors lose their other half.
use super::*;
use crate::runtime::{
    bulk::{BulkEditConflict, MAX_EDIT_CHUNKS},
    noise::Noise,
};
use std::collections::BTreeMap;
use zerqon_blocks::{Bounds, Position, StateId};

type Pos = [i32; 3];

/// Another change may come in between. Then the neighbours are asked again.
const TRIES: usize = 3;
/// So many blocks and their neighbours fit into the reads of one plan.
const MAX_PART: usize = 32_768;

impl State {
    /// Lets everything around changed blocks react. With `adapt` the blocks
    /// themselves first take the shape that their neighbours ask for.
    pub(in crate::runtime) async fn settle(
        &self,
        world: &Arc<World>,
        changed: Vec<Pos>,
        adapt: bool,
    ) -> Result<()> {
        let Some(blocks) = self.blocks.clone() else {
            return Ok(());
        };
        let parts = super::commands::parts(changed, |at| *at, MAX_EDIT_CHUNKS);
        for part in parts.iter().flat_map(|part| part.chunks(MAX_PART)) {
            for _ in 0..TRIES {
                let edits = {
                    let (part, blocks, world) = (part.to_vec(), blocks.clone(), world.clone());
                    let reader = Arc::clone(&world);
                    world
                        .execute(move || reactions(&reader, &blocks, &part, adapt))
                        .await?
                };
                if edits.is_empty() {
                    break;
                }
                // Reactions may reach chunks beside the changed ones.
                let mut again = false;
                for edits in super::commands::parts(edits, |edit| edit.0, MAX_EDIT_CHUNKS) {
                    match self.fall_apart(world, edits).await {
                        Err(error) if error.is::<BulkEditConflict>() => again = true,
                        result => result?,
                    }
                }
                if !again {
                    break;
                }
            }
        }
        Ok(())
    }

    /// Changes blocks that nobody broke; those that vanish leave their items.
    async fn fall_apart(&self, world: &Arc<World>, edits: Vec<(Pos, u32, u32)>) -> Result<()> {
        let blocks = self.blocks.as_ref().ok_or("Blocks are unavailable")?;
        let items = self.items.as_ref().ok_or("Items are unavailable")?;
        let (mut noises, mut fallen) = (Vec::new(), Vec::new());
        for &(at, old, new) in &edits {
            let (before, after) = (blocks.state(StateId(old))?, blocks.state(StateId(new))?);
            if before.is_air() || !(after.is_air() || after.has_fluid() && !before.has_fluid()) {
                continue;
            }
            noises.push(Noise::destroyed(at, old, None));
            let kept = if crate::decor::keeps_item(before.key()) {
                let (_, record) = world.block_record(at).await?;
                record.and_then(|record| crate::decor::Decor::item(&record, items))
            } else {
                None
            };
            match kept {
                Some(stack) => fallen.push((at, stack)),
                None => {
                    let stacks = super::fluids::broken_stacks(blocks, items, before)?;
                    fallen.extend(stacks.into_iter().map(|stack| (at, stack)));
                }
            }
        }
        let mut drops = None;
        if !noises.is_empty()
            && world
                .players
                .rules()
                .enabled(super::rules::Rule::BlockDrops)
            && let Some(service) = self.drops_in(world.dimension)
        {
            let mut lease = service.reserve().await?;
            let mut writes = Vec::new();
            for (at, stack) in fallen {
                let key = zerqon_world::DropKey::new(Uuid::new_v4());
                match lease.stage(key, crate::item_drops::mined_record(key, stack, at)) {
                    Ok(write) => writes.push(write),
                    Err(error) if error.is::<crate::item_drops::ItemsFull>() => break,
                    Err(error) => return Err(error),
                }
            }
            drops = Some(super::bulk::BulkDrops {
                lease,
                writes,
                spill: Some(Arc::clone(items)),
                lossy: true,
            });
        }
        world.edit_blocks_with_drops_if(edits, drops).await?;
        world.make_noise(&noises)
    }
}

fn reactions(
    world: &World,
    blocks: &zerqon_blocks::Catalog,
    changed: &[Pos],
    adapt: bool,
) -> Result<Vec<(Pos, u32, u32)>> {
    // Unknown terrain stays as it is and holds up what stands on it.
    let unknown = blocks.resolve("minecraft:bedrock", &BTreeMap::new())?;
    let chunks = std::cell::RefCell::new(BTreeMap::new());
    let view = |at: Position| {
        let key = (at.x.div_euclid(16), at.z.div_euclid(16));
        let mut chunks = chunks.borrow_mut();
        let chunk = chunks
            .entry(key)
            .or_insert_with(|| world.fluid_column(key.0, key.1).ok().flatten());
        let state = chunk.as_ref().and_then(|chunk| {
            chunk.get_block(at.x.rem_euclid(16) as u8, at.y, at.z.rem_euclid(16) as u8)
        });
        Some(state.map_or(unknown, StateId))
    };
    let low = world.dimension.min_y();
    let high = low + world.dimension.height() as i32 - 1;
    let bounds = Bounds {
        min: Position::new(-30_000_000, low, -30_000_000),
        max: Position::new(30_000_000, high, 30_000_000),
    };
    let places: Vec<_> = changed
        .iter()
        .map(|&[x, y, z]| Position::new(x, y, z))
        .collect();
    let plan = blocks.plan_settle(&view, bounds, &places, adapt)?;
    Ok(plan
        .changes()
        .iter()
        .filter(|change| change.expected != change.replacement)
        .map(|change| {
            let at = change.position;
            ([at.x, at.y, at.z], change.expected.0, change.replacement.0)
        })
        .collect())
}
