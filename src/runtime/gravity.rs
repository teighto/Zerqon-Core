//! Gravity is driven by committed block edits. Keep the block in the world
//! between updates so an interrupted move can never strand a dropped item.
use super::{BulkEditConflict, State, World};
use crate::Result;
use std::{
    collections::{BTreeMap, HashSet, VecDeque},
    sync::{Arc, Mutex},
};
use zerqon_blocks::StateId;

type Pos = [i32; 3];
const LIMIT: usize = 262_144;
const NEIGHBORS: [Pos; 7] = [
    [0, 0, 0],
    [0, 1, 0],
    [0, -1, 0],
    [-1, 0, 0],
    [1, 0, 0],
    [0, 0, -1],
    [0, 0, 1],
];
#[derive(Default)]
struct Pending {
    queue: VecDeque<Pos>,
    scheduled: HashSet<Pos>,
    overflow: bool,
}

#[derive(Default)]
pub(super) struct Queue(Mutex<Pending>);

impl Queue {
    pub(super) fn changed(&self, pos: Pos) {
        let mut pending = self.0.lock().unwrap_or_else(|e| e.into_inner());
        if pending.queue.len() >= LIMIT {
            if !pending.overflow {
                tracing::warn!("Falling block queue full; new updates deferred to next edit");
                pending.overflow = true;
            }
        } else if pending.scheduled.insert(pos) {
            pending.queue.push_back(pos);
        }
    }

    fn take(&self) -> Vec<Pos> {
        let mut pending = self.0.lock().unwrap_or_else(|e| e.into_inner());
        let mut work = Vec::new();
        for _ in 0..512 {
            let Some(pos) = pending.queue.pop_front() else {
                break;
            };
            pending.scheduled.remove(&pos);
            work.push(pos);
        }
        if pending.queue.len() < LIMIT / 2 {
            pending.overflow = false;
        }
        work
    }
}

fn offset(p: Pos, d: Pos) -> Pos {
    std::array::from_fn(|i| p[i] + d[i])
}
fn falling(key: &str) -> bool {
    matches!(
        key,
        "minecraft:sand"
            | "minecraft:red_sand"
            | "minecraft:gravel"
            | "minecraft:suspicious_sand"
            | "minecraft:suspicious_gravel"
            | "minecraft:anvil"
            | "minecraft:chipped_anvil"
            | "minecraft:damaged_anvil"
            | "minecraft:dragon_egg"
    ) || key.ends_with("_concrete_powder")
}

impl World {
    pub(crate) async fn tick_gravity(self: &Arc<Self>, state: &State, tick: u64) -> Result<()> {
        if !tick.is_multiple_of(2) {
            return Ok(());
        }
        let Some(blocks) = state.blocks.clone() else {
            return Ok(());
        };
        let work = self.gravity.take();
        if work.is_empty() {
            return Ok(());
        }
        let world = self.clone();
        let retry = work.clone();
        let planned = self
            .execute(move || {
                let mut chunks = BTreeMap::new();
                let mut candidates = HashSet::new();
                let mut columns = HashSet::new();
                for pos in work {
                    for delta in NEIGHBORS {
                        let p = offset(pos, delta);
                        if !world.dimension.contains_y(p[1]) {
                            continue;
                        }
                        let key = (p[0].div_euclid(16), p[2].div_euclid(16));
                        if !columns.contains(&key) && columns.len() == super::bulk::MAX_EDIT_CHUNKS
                        {
                            world.gravity.changed(pos);
                            continue;
                        }
                        columns.insert(key);
                        candidates.insert(p);
                    }
                }
                for (x, z) in columns {
                    if let Some(chunk) = world.fluid_column(x, z)? {
                        chunks.insert((x, z), chunk);
                    }
                }
                let read = |[x, y, z]: Pos| {
                    chunks
                        .get(&(x.div_euclid(16), z.div_euclid(16)))?
                        .get_block(x.rem_euclid(16) as u8, y, z.rem_euclid(16) as u8)
                };
                let mut sorted: Vec<_> = candidates.into_iter().collect();
                sorted.sort_unstable_by_key(|[x, y, z]| (*y, *x, *z));
                let mut writes = BTreeMap::new();
                for p in sorted {
                    let Some(id) = read(p) else { continue };
                    let cell = blocks.state(StateId(id))?;
                    let key = cell.key();
                    if !falling(key) {
                        continue;
                    }
                    let below = offset(p, [0, -1, 0]);
                    let powder = key
                        .strip_suffix("_powder")
                        .filter(|_| key.ends_with("_concrete_powder"));
                    if let Some(solid) = powder
                        && NEIGHBORS
                            .iter()
                            .skip(1)
                            .filter(|d| d[1] >= 0)
                            .any(|&delta| {
                                read(offset(p, delta))
                                    .and_then(|id| blocks.state(StateId(id)).ok())
                                    .is_some_and(|s| {
                                        s.key() == "minecraft:water"
                                            || s.property("waterlogged") == Some("true")
                                    })
                            })
                        && let Some(solid) = world.data.default_block_state(solid)
                    {
                        writes.insert(p, (id, solid));
                        continue;
                    }
                    if !world.dimension.contains_y(below[1]) {
                        writes.insert(p, (id, world.data.flat.air));
                        continue;
                    }
                    let Some(previous) = read(below) else {
                        continue;
                    };
                    let base = writes.get(&below).map_or(previous, |&(_, next)| next);
                    let support = blocks.state(StateId(base))?;
                    // Like FallingBlock.isFree: plants and snow layers give way.
                    if !support.is_air()
                        && !support.replaceable()
                        && !matches!(
                            support.key(),
                            "minecraft:water"
                                | "minecraft:lava"
                                | "minecraft:fire"
                                | "minecraft:soul_fire"
                        )
                    {
                        continue;
                    }
                    let replacement = match (support.key(), powder) {
                        ("minecraft:water", Some(solid)) => {
                            world.data.default_block_state(solid).unwrap_or(id)
                        }
                        _ => id,
                    };
                    writes.insert(p, (id, world.data.flat.air));
                    writes.insert(below, (previous, replacement));
                }
                Ok(writes
                    .into_iter()
                    .map(|(p, (expected, to))| (p, expected, to))
                    .collect::<Vec<_>>())
            })
            .await;
        let result = match planned {
            Ok(v) if v.is_empty() => return Ok(()),
            Ok(v) => {
                let places = v.iter().map(|edit| edit.0).collect();
                match self.edit_blocks_if(v).await {
                    Ok(_) => state.settle(self, places, false).await,
                    Err(error) => Err(error),
                }
            }
            Err(e) => Err(e),
        };
        if let Err(e) = result {
            for p in retry {
                self.gravity.changed(p);
            }
            if e.downcast_ref::<BulkEditConflict>().is_none() {
                return Err(e);
            }
        }
        Ok(())
    }
}
