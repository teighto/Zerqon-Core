//! Deferred light publication. Writers only merge masks after the block
//! transaction has committed. A single batch per dimension may be in flight.
use super::{World, light_neighbor};
use crate::{
    Result,
    lighting::{self, LightMask},
    packets,
    players::WorldPlayers,
};
use bytes::Bytes;
use std::{
    collections::{HashMap, VecDeque},
    sync::{Arc, Mutex, TryLockError},
};
use zerqon_world::{Chunk, Dimension, WorldError};

const BATCH_SIZE: usize = 8;
type Column = (i32, i32);
type Neighborhood = [[Option<Arc<Chunk>>; 3]; 3];

pub(super) fn neighborhood(
    x: i32,
    z: i32,
    mut load: impl FnMut(i32, i32) -> std::result::Result<Option<Arc<Chunk>>, WorldError>,
) -> std::result::Result<Neighborhood, WorldError> {
    let mut grid: Neighborhood = Default::default();
    for (row, chunks) in grid.iter_mut().enumerate() {
        for (column, chunk) in chunks.iter_mut().enumerate() {
            *chunk = load(x + column as i32 - 1, z + row as i32 - 1)?;
        }
    }
    Ok(grid)
}

#[derive(Default)]
pub(super) struct Changes {
    order: VecDeque<Column>,
    masks: HashMap<Column, LightMask>,
}

impl Changes {
    fn merge(&mut self, column: Column, mask: LightMask) {
        self.masks
            .entry(column)
            .or_insert_with(|| {
                self.order.push_back(column);
                LightMask::default()
            })
            .merge(mask);
    }

    pub(super) fn record(&mut self, dimension: Dimension, pos: [i32; 3], old: u32, new: u32) {
        lighting::affected(dimension, pos, old, new, |column, mask| {
            self.merge(column, mask)
        });
    }

    fn take(&mut self) -> Vec<(Column, LightMask)> {
        self.order
            .drain(..self.order.len().min(BATCH_SIZE))
            .filter_map(|column| self.masks.remove(&column).map(|mask| (column, mask)))
            .collect()
    }

    fn retry(&mut self, batch: &[(Column, LightMask)]) {
        for &(column, mask) in batch {
            self.merge(column, mask);
        }
    }

    fn filter_stale(&mut self, batch: &[(Column, LightMask)], packets: &mut Vec<(Column, Bytes)>) {
        for &(column, mask) in batch {
            if let Some(newer) = self.masks.get_mut(&column) {
                newer.merge(mask);
            }
        }
        packets.retain(|(column, _)| !self.masks.contains_key(column));
    }
}

#[derive(Default)]
struct Pending {
    changes: Changes,
    busy: bool,
}

#[derive(Default)]
pub(super) struct Queue(Mutex<Pending>);

fn visible(players: &WorldPlayers) -> Result<impl Fn(Column) -> bool + use<>> {
    let radius = players.view_distance();
    let centers = players.chunk_centers()?;
    Ok(move |(x, z): Column| {
        centers
            .iter()
            .any(|&(cx, cz)| cx.abs_diff(x).max(cz.abs_diff(z)) <= radius as u32)
    })
}

impl Queue {
    pub(super) fn pending_columns(&self) -> Option<usize> {
        self.0
            .try_lock()
            .ok()
            .map(|pending| pending.changes.order.len())
    }

    pub(super) fn submit(&self, changes: Changes, players: &WorldPlayers) -> Result<()> {
        if changes.order.is_empty() {
            return Ok(());
        }
        let mut pending = self.0.lock().map_err(|_| "light queue lock poisoned")?;
        let queue = &mut pending.changes;
        for column in changes.order {
            queue.merge(column, changes.masks[&column]);
        }
        // Bound the queue by one view per connected player plus a fixed
        // burst allowance. Unwatched chunks rebuild on their next delivery.
        if queue.order.len() > 4096 {
            let view_area = (players.view_distance() as usize * 2 + 1).pow(2);
            if queue.order.len() > 4096 + players.count() * view_area {
                let watched = visible(players)?;
                queue.order.retain(|column| watched(*column));
                queue.masks.retain(|column, _| watched(*column));
            }
        }
        Ok(())
    }
}

impl World {
    /// Sky and block light at one position, from 0 to 15.
    pub(super) async fn light_at(&self, [x, y, z]: [i32; 3]) -> Result<[u8; 2]> {
        if !self.dimension.contains_y(y) {
            let above = y >= self.dimension.min_y() && self.dimension.has_skylight();
            return Ok([if above { 15 } else { 0 }, 0]);
        }
        let (cx, cz) = (x.div_euclid(16), z.div_euclid(16));
        let mut chunks = HashMap::new();
        for x in cx - 1..=cx + 1 {
            for z in cz - 1..=cz + 1 {
                match self.chunk(x, z).await {
                    Ok(chunk) => {
                        chunks.insert((x, z), chunk);
                    }
                    Err(error) if World::missing_imported_chunk(error.as_ref()) => {}
                    Err(error) => return Err(error),
                }
            }
        }
        let dimension = self.dimension;
        self.execute(move || {
            let grid = neighborhood(cx, cz, |x, z| Ok(chunks.get(&(x, z)).cloned()))?;
            Ok(lighting::compute(&grid, dimension).at(dimension, [x, y, z]))
        })
        .await
    }

    pub(crate) fn schedule_lighting(self: &Arc<Self>) -> Result<()> {
        let mut pending = match self.light_queue.0.try_lock() {
            Ok(pending) => pending,
            Err(TryLockError::WouldBlock) => return Ok(()),
            Err(TryLockError::Poisoned(_)) => return Err("light queue lock poisoned".into()),
        };
        if pending.busy || pending.changes.order.is_empty() {
            return Ok(());
        }
        let job = self.lifecycle.register("update light")?;
        let batch = pending.changes.take();
        pending.busy = true;
        let world = Arc::clone(self);
        tokio::spawn(async move {
            let worker = Arc::clone(&world);
            let columns = batch.clone();
            let result = world.execute(move || worker.light_packets(&columns)).await;
            // A writer either already enqueued a newer mask, or cannot publish
            // its block update until this read guard is released.
            let _guard = world.gameplay.read().await;
            let Ok(mut pending) = world.light_queue.0.lock() else {
                job.finish(Err("light queue lock poisoned".into()));
                return;
            };
            pending.busy = false;
            if !*world.shutdown.borrow() {
                let delivery = result.and_then(|mut packets| {
                    pending.changes.filter_stale(&batch, &mut packets);
                    if !packets.is_empty() {
                        world.players.send_chunk_updates(&packets)?;
                    }
                    Ok(())
                });
                if let Err(error) = delivery {
                    pending.changes.retry(&batch);
                    tracing::warn!(%error, dimension = world.dimension.key(), "Light update deferred");
                }
            }
            job.finish(Ok(()));
        });
        Ok(())
    }

    fn light_packets(&self, columns: &[(Column, LightMask)]) -> Result<Vec<(Column, Bytes)>> {
        let watched = visible(&self.players)?;
        let mut snapshots = HashMap::new();
        let mut packets = Vec::new();
        for &((x, z), mask) in columns {
            self.check_available()?;
            if !watched((x, z)) {
                continue;
            }
            let neighbors = neighborhood(x, z, |nx, nz| {
                if let Some(snapshot) = snapshots.get(&(nx, nz)) {
                    return Ok(Clone::clone(snapshot));
                }
                let chunk = light_neighbor(
                    &self.store,
                    &self.cache,
                    nx,
                    nz,
                    &self.data,
                    &self.generator,
                )?;
                snapshots.insert((nx, nz), chunk.clone());
                Ok(chunk)
            })?;
            if neighbors[1][1].is_none() {
                continue;
            }
            let light = lighting::compute_masked(&neighbors, self.dimension, mask);
            let bytes = packets::light_update(
                x,
                z,
                self.dimension.section_count(),
                mask.sky,
                mask.block,
                packets::LightLayers {
                    sky: light.sky.as_deref(),
                    block: &light.block,
                },
            );
            packets.push(((x, z), Bytes::from(bytes)));
        }
        Ok(packets)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn stale_batch_is_suppressed_and_retried_with_both_masks() {
        let mut changes = Changes::default();
        let column = (-1, 0);
        for _ in 0..1000 {
            changes.merge(column, LightMask { block: 6, sky: 0 });
        }
        let batch = changes.take();
        assert_eq!(batch.len(), 1);
        changes.merge(column, LightMask { block: 12, sky: 14 });
        let mut packets = vec![(column, Bytes::from_static(&[49]))];
        changes.filter_stale(&batch, &mut packets);
        assert!(packets.is_empty());
        assert_eq!(
            changes.take(),
            vec![(column, LightMask { block: 14, sky: 14 })]
        );
    }
}
