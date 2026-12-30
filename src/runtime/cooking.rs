use super::{State, World, fail_world, stripe};
use crate::{
    Result,
    menus::{self, MenuKind, OpenMenu},
};
use std::{
    collections::{BTreeMap, BTreeSet},
    sync::Arc,
};
use uuid::Uuid;
use zerqon_world::{ChunkWrite, CommitError, DropKey};

/// One center per occupied column. Search along the wider axis to avoid
/// scanning an entire line of players for every candidate chunk.
pub(super) struct SimulationArea {
    centers: Vec<(i32, i32)>,
    radius: i32,
    swapped: bool,
    forced: Arc<std::collections::BTreeSet<(i32, i32)>>,
}

impl SimulationArea {
    pub(super) fn for_world(world: &World) -> Result<Option<Self>> {
        let centers = world.players.simulation_centers()?;
        let forced = world.forced();
        let area = Self::new(centers, world.players.view_distance());
        Ok(match area {
            None if forced.is_empty() => None,
            Some(area) => Some(Self { forced, ..area }),
            None => Some(Self {
                centers: Vec::new(),
                radius: 0,
                swapped: false,
                forced,
            }),
        })
    }

    fn new(mut centers: Vec<(i32, i32)>, radius: i32) -> Option<Self> {
        let mut min = *centers.first()?;
        let mut max = min;
        for &(x, z) in &centers {
            min = (min.0.min(x), min.1.min(z));
            max = (max.0.max(x), max.1.max(z));
        }
        let swapped = max.1.abs_diff(min.1) > max.0.abs_diff(min.0);
        if swapped {
            for pair in &mut centers {
                *pair = (pair.1, pair.0);
            }
        }
        centers.sort_unstable();
        centers.dedup();
        Some(Self {
            centers,
            radius,
            swapped,
            forced: Arc::default(),
        })
    }

    pub(super) fn contains(&self, x: i32, z: i32) -> bool {
        if self.forced.contains(&(x, z)) {
            return true;
        }
        let (a, b) = if self.swapped { (z, x) } else { (x, z) };
        let start = self
            .centers
            .partition_point(|&(u, _)| u < a.saturating_sub(self.radius));
        self.centers[start..]
            .iter()
            .take_while(|&&(u, _)| u <= a.saturating_add(self.radius))
            .any(|&(_, v)| v.abs_diff(b) <= self.radius as u32)
    }
}

struct Publication {
    world: Arc<World>,
    committed: bool,
}
impl Drop for Publication {
    fn drop(&mut self) {
        if self.committed {
            fail_world(&self.world.failed, &self.world.shutdown);
        }
    }
}

pub(super) async fn tick(state: &State, tick: u64) -> Result<()> {
    for dimension in zerqon_world::Dimension::ALL {
        tick_in(state, dimension, tick).await?;
    }
    Ok(())
}

async fn tick_in(state: &State, dimension: zerqon_world::Dimension, tick: u64) -> Result<()> {
    let (Some(world), Some(items), Some(inventories), Some(drops), Some(rules)) = (
        state.world_in(dimension),
        &state.items,
        &state.inventories,
        state.drops_in(dimension),
        &state.blocks,
    ) else {
        return Ok(());
    };
    let Some(area) = SimulationArea::for_world(world)? else {
        return Ok(());
    };
    let mut positions = Vec::new();
    for chunk in world.cached_chunks()? {
        let mut entities = chunk.block_entities().peekable();
        if entities.peek().is_none() || !area.contains(chunk.x, chunk.z) {
            continue;
        }
        for (x, y, z, _) in entities {
            if chunk
                .get_block(x, y, z)
                .and_then(|state| world.data.container_key(state))
                .is_some_and(menus::timed_container)
            {
                positions.push([chunk.x * 16 + i32::from(x), y, chunk.z * 16 + i32::from(z)]);
            }
        }
    }
    if positions.is_empty() {
        return Ok(());
    }
    positions.sort_unstable_by_key(|position| (menus::chunk_key(*position), *position));
    let mut drops = drops.reserve().await?;
    let gameplay = Arc::clone(&state.gameplay).write_owned().await;
    world.check_available()?;
    let worker = Arc::clone(world);
    let items = Arc::clone(items);
    let inventories = Arc::clone(inventories);
    let rules = Arc::clone(rules);
    let crafting = inventories.crafting();
    world
        .execute(move || {
            let _gameplay = gameplay;
            let mut publication = Publication {
                world: Arc::clone(&worker),
                committed: false,
            };
            let mut cursor = 0;
            while cursor < positions.len() {
                worker.check_available()?;
                let start = cursor;
                let mut keys = BTreeSet::new();
                while cursor < positions.len() && cursor - start < 64 {
                    let key = menus::chunk_key(positions[cursor]);
                    if !keys.contains(&key) && keys.len() == 16 {
                        break;
                    }
                    keys.insert(key);
                    cursor += 1;
                }
                let keys: Vec<_> = keys.into_iter().collect();
                let stripe_ids: BTreeSet<_> = keys.iter().map(|key| stripe(key.x, key.z)).collect();
                let _locks: Vec<_> = stripe_ids
                    .iter()
                    .map(|index| {
                        worker.stripes[*index]
                            .lock()
                            .map_err(|_| "chunk lock poisoned")
                    })
                    .collect::<std::result::Result<_, _>>()?;
                let mut reads = worker.store.snapshot_domain(&keys, &[], &[])?;
                let chunks: BTreeMap<_, _> = reads
                    .chunks
                    .iter()
                    .filter_map(|read| read.chunk().cloned().map(|chunk| (read.key(), chunk)))
                    .collect();
                let mut changed = BTreeMap::new();
                let mut views = Vec::new();
                let mut updates = Vec::new();
                let mut lighting = super::relight::Changes::default();
                let mut drop_writes = Vec::new();
                for position in &positions[start..cursor] {
                    let key = menus::chunk_key(*position);
                    let Some(source) = chunks.get(&key) else {
                        continue;
                    };
                    let x = position[0].rem_euclid(16) as u8;
                    let z = position[2].rem_euclid(16) as u8;
                    let Some(old) = source.get_block(x, position[1], z) else {
                        continue;
                    };
                    let Some(block) = worker
                        .data
                        .container_key(old)
                        .filter(|key| menus::timed_container(key))
                    else {
                        continue;
                    };
                    let Some(payload) = source.block_entity(x, position[1], z) else {
                        continue;
                    };
                    let (contents, cooking) = menus::decode_container_state(
                        payload,
                        worker.store.uuid()?,
                        *position,
                        block,
                        &items,
                    )?;
                    let mut menu = OpenMenu::new(
                        0,
                        MenuKind::Storage {
                            positions: vec![*position],
                            block: block.into(),
                        },
                        contents,
                        &worker.data,
                    )?;
                    menu.cooking = cooking;
                    let before = menu.clone();
                    let remainders = menus::advance_cooking(
                        &mut menu,
                        worker.cooking_epoch,
                        tick,
                        &crafting,
                        &items,
                    )?;
                    let progress = menu.cooking.as_ref().ok_or("Missing cooking progress")?;
                    let replacement = menus::timed_block_state(&menu, &rules, old)?.0;
                    let mut comparable = progress.clone();
                    let original = before.cooking.as_ref().ok_or("Missing cooking progress")?;
                    comparable.epoch = original.epoch;
                    comparable.tick = original.tick;
                    if comparable == *original
                        && menu.contents == before.contents
                        && old == replacement
                    {
                        continue;
                    }
                    let payload = menus::encode_container_state(
                        worker.store.uuid()?,
                        *position,
                        block,
                        &menu.contents,
                        menu.cooking.as_ref(),
                        source
                            .block_entity(x, position[1], z)
                            .map(menus::Kept::of)
                            .unwrap_or_default(),
                        &items,
                    )?;
                    let chunk = changed.entry(key).or_insert_with(|| (**source).clone());
                    chunk.set_block_entity(x, position[1], z, Some(payload))?;
                    chunk.set_block(x, position[1], z, replacement)?;
                    if old != replacement {
                        lighting.record(worker.dimension, *position, old, replacement);
                        updates.push(crate::edit_packets::block_change(*position, replacement));
                    }
                    for stack in remainders {
                        let key = DropKey::new(Uuid::new_v4());
                        drop_writes.push(
                            drops.stage(
                                key,
                                crate::item_drops::mined_record(key, stack, *position),
                            )?,
                        );
                    }
                    views.push(menu);
                }
                if changed.is_empty() {
                    continue;
                }
                if !drop_writes.is_empty() {
                    let keys: Vec<_> = drop_writes.iter().map(|write| write.key).collect();
                    reads = worker.store.snapshot_domain(
                        &reads
                            .chunks
                            .iter()
                            .map(|read| read.key())
                            .collect::<Vec<_>>(),
                        &[],
                        &keys,
                    )?;
                    if reads.drops.iter().any(|read| read.revision() != 0) {
                        return Err("New cooking remainder identity already exists".into());
                    }
                }
                let writes: Vec<_> = changed
                    .into_iter()
                    .map(|(key, chunk)| ChunkWrite {
                        key,
                        replacement: Arc::new(chunk),
                    })
                    .collect();
                publication.committed = true;
                let receipt = match worker.store.commit_domain(
                    Uuid::new_v4(),
                    &reads,
                    &writes,
                    &[],
                    &drop_writes,
                ) {
                    Ok(receipt) => receipt,
                    Err(error @ (CommitError::Conflict | CommitError::Indeterminate { .. })) => {
                        return Err(error.into());
                    }
                    Err(error) => {
                        publication.committed = false;
                        return Err(error.into());
                    }
                };
                for write in writes {
                    worker
                        .cache
                        .lock()
                        .map_err(|_| "Furnace committed but cache unavailable")?
                        .insert(write.replacement);
                }
                worker.players.send_chunk_updates(&updates)?;
                worker.light_queue.submit(lighting, &worker.players)?;
                for view in views {
                    inventories.refresh_storage(Uuid::nil(), &view)?;
                }
                if !drop_writes.is_empty() {
                    drops.publish_new(receipt.revision)?;
                }
                publication.committed = false;
            }
            Ok(())
        })
        .await
}

#[cfg(test)]
mod tests {
    use super::SimulationArea;

    fn within(centers: &[(i32, i32)], x: i32, z: i32, radius: i32) -> bool {
        centers
            .iter()
            .any(|&(a, b)| (a - x).abs() <= radius && (b - z).abs() <= radius)
    }

    #[test]
    fn simulation_area_matches_square_distance_on_both_axes() {
        assert!(SimulationArea::new(vec![], 4).is_none());
        for centers in [
            vec![(3, -9), (3, 10), (3, 10)],
            vec![(-9, 3), (10, 3), (-9, 3)],
            vec![(0, 0), (1, 0), (-1, 0), (3, 4), (5, -4)],
        ] {
            for radius in [1, 4, 16] {
                let area = SimulationArea::new(centers.clone(), radius).unwrap();
                for x in -28..=28 {
                    for z in -28..=28 {
                        assert_eq!(area.contains(x, z), within(&centers, x, z, radius));
                    }
                }
            }
        }
    }

    #[test]
    #[ignore = "microbenchmark of 1000 player centers and 256 cached chunks"]
    fn benchmark_simulation_area() {
        use std::{hint::black_box, time::Instant};
        for spread in [false, true] {
            let centers: Vec<_> = (0..1000)
                .map(|id| {
                    if spread {
                        (0, (id * 673) % 1000 * 16)
                    } else {
                        (0, 0)
                    }
                })
                .collect();
            let mut reference = 0;
            let mut indexed = 0;
            let start = Instant::now();
            for _ in 0..100 {
                for z in 0..256 {
                    reference += usize::from(within(black_box(&centers), 0, z, 4));
                }
            }
            let direct = start.elapsed();
            let start = Instant::now();
            for _ in 0..100 {
                let area = SimulationArea::new(black_box(centers.clone()), 4).unwrap();
                for z in 0..256 {
                    indexed += usize::from(area.contains(0, z));
                }
            }
            let elapsed = start.elapsed();
            assert_eq!(indexed, reference);
            println!(
                "spread={spread} direct_us={} with_index_build_us={} matches={indexed}",
                direct.as_micros(),
                elapsed.as_micros()
            );
        }
    }
}
