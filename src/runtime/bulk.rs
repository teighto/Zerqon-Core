use super::{World, fail_world, generate_chunk, stripe, validate_chunk};
use crate::Result;
use std::{
    collections::{BTreeMap, BTreeSet},
    sync::{Arc, atomic::Ordering},
};
use zerqon_world::{
    ChunkKey, ChunkWrite, CommitError, GenerationPolicy, MIN_Y, WORLD_HEIGHT, WorldError,
};

pub const MAX_EDIT_BLOCKS: usize = 65_536;
pub const MAX_EDIT_CHUNKS: usize = 16;
pub const MAX_READ_CHUNKS: usize = 256;

#[derive(Debug, thiserror::Error)]
#[error("selected blocks changed before editing; retry the operation")]
pub struct BulkEditConflict;

type Edit = ([i32; 3], Option<u32>, u32);

/// Acquired before the gameplay guard, in the same order as player mining.
pub(crate) struct BulkDrops {
    pub lease: crate::item_drops::DropLease,
    pub writes: Vec<zerqon_world::DropWrite>,
    /// Containers that this edit takes away leave what they hold.
    pub spill: Option<Arc<zerqon_inventory::ItemCatalog>>,
    /// What finds no room is lost, as the game itself must not stop for it.
    pub lossy: bool,
}

/// So many items may fall out of one edit that must not fail.
const MAX_SPILL: usize = 256;

impl BulkDrops {
    fn leave(
        &mut self,
        key: zerqon_world::DropKey,
        item: crate::drop_record::DropRecord,
    ) -> Result<()> {
        if self.lossy && self.writes.len() >= MAX_SPILL {
            return Ok(());
        }
        match self.lease.stage(key, item) {
            Ok(write) => self.writes.push(write),
            Err(error) if self.lossy && error.is::<crate::item_drops::ItemsFull>() => {}
            Err(error) => return Err(error),
        }
        Ok(())
    }
}

impl super::State {
    /// Puts blocks into the world as the game itself does: whatever has to
    /// make room for them drops what it holds. A later edit of the same place
    /// wins.
    pub(crate) async fn build(
        &self,
        world: &Arc<World>,
        edits: Vec<([i32; 3], u32)>,
    ) -> Result<usize> {
        let mut parts = BTreeMap::<ChunkKey, BTreeMap<[i32; 3], u32>>::new();
        for (at, block) in edits {
            validate_position(at)?;
            parts.entry(key(at)).or_default().insert(at, block);
        }
        // As few transactions as the limits allow.
        let mut batches: Vec<(usize, BTreeMap<[i32; 3], u32>)> = Vec::new();
        for part in parts.into_values() {
            match batches.last_mut() {
                Some((chunks, cells))
                    if *chunks < MAX_EDIT_CHUNKS && cells.len() + part.len() <= MAX_EDIT_BLOCKS =>
                {
                    *chunks += 1;
                    cells.extend(part);
                }
                _ => batches.push((1, part)),
            }
        }
        let mut changed = 0;
        for (_, cells) in batches {
            // Somebody may build here at the same time.
            for attempt in 0.. {
                let places: Vec<_> = cells.keys().copied().collect();
                let old = world.read_blocks(places).await?;
                let edits = cells.iter().zip(old);
                let edits: Vec<_> = edits
                    .filter(|((_, new), old)| *new != old)
                    .map(|((at, new), old)| (*at, old, *new))
                    .collect();
                let drops = match (self.drops_in(world.dimension), &self.items) {
                    (Some(service), Some(items)) => Some(BulkDrops {
                        lease: service.reserve().await?,
                        writes: Vec::new(),
                        spill: Some(Arc::clone(items)),
                        lossy: true,
                    }),
                    _ => None,
                };
                match world.edit_blocks_with_drops_if(edits, drops).await {
                    Err(error) if error.is::<BulkEditConflict>() && attempt < 4 => {}
                    result => {
                        changed += result?;
                        break;
                    }
                }
            }
        }
        Ok(changed)
    }
}

impl World {
    pub async fn edit_blocks(&self, edits: Vec<([i32; 3], u32)>) -> Result<usize> {
        if edits.len() > MAX_EDIT_BLOCKS {
            return Err("edit exceeds the 65536 block limit".into());
        }
        self.apply_bulk_inner(
            edits
                .into_iter()
                .map(|(position, state)| (position, None, state))
                .collect(),
            false,
            None,
        )
        .await
    }

    pub async fn edit_blocks_if(&self, edits: Vec<([i32; 3], u32, u32)>) -> Result<usize> {
        self.edit_blocks_with_drops_if(edits, None).await
    }

    pub(crate) async fn edit_blocks_with_drops_if(
        &self,
        edits: Vec<([i32; 3], u32, u32)>,
        drops: Option<BulkDrops>,
    ) -> Result<usize> {
        if edits.len() > MAX_EDIT_BLOCKS {
            return Err("edit exceeds the 65536 block limit".into());
        }
        self.apply_bulk_inner(
            edits
                .into_iter()
                .map(|(position, expected, state)| (position, Some(expected), state))
                .collect(),
            false,
            drops,
        )
        .await
    }

    pub(super) async fn remove_straw_bed(&self, halves: [([i32; 3], u32); 2]) -> Result<usize> {
        let edits = halves
            .into_iter()
            .map(|(pos, id)| (pos, Some(id), self.data.flat.air))
            .collect();
        self.apply_bulk_inner(edits, true, None).await
    }
    async fn apply_bulk_inner(
        &self,
        edits: Vec<Edit>,
        finishing: bool,
        mut drops: Option<BulkDrops>,
    ) -> Result<usize> {
        if finishing {
            self.check_health()?;
        } else {
            self.check_available()?;
        }
        let mut grouped = BTreeMap::<ChunkKey, Vec<Edit>>::new();
        let mut positions = BTreeSet::new();
        for edit @ (position, expected, replacement) in edits {
            validate_position(position)?;
            if !self.data.is_valid_state(replacement)
                || expected.is_some_and(|state| !self.data.is_valid_state(state))
            {
                return Err("invalid block state in edit".into());
            }
            if !positions.insert(position) {
                return Err("duplicate block position in edit".into());
            }
            grouped.entry(key(position)).or_default().push(edit);
            if grouped.len() > MAX_EDIT_CHUNKS {
                return Err("edit exceeds the 16 chunk transaction limit".into());
            }
        }
        if grouped.is_empty() {
            return Ok(0);
        }
        let gameplay = Arc::clone(&self.gameplay).write_owned().await;
        let permit = Arc::clone(&self.inflight).acquire_owned().await?;
        let store = Arc::clone(&self.store);
        let cache = Arc::clone(&self.cache);
        let data = Arc::clone(&self.data);
        let generator = self.generator.clone();
        let stripes = Arc::clone(&self.stripes);
        let players = self.players.clone();
        let light_queue = Arc::clone(&self.light_queue);
        let fluids = Arc::clone(&self.fluids);
        let redstone = Arc::clone(&self.redstone);
        let gravity = Arc::clone(&self.gravity);
        let rules = self.redstone.rules.get().cloned();
        let dimension = self.dimension;
        let failed = Arc::clone(&self.failed);
        let shutdown = self.shutdown.clone();
        let ticket = self.workers.try_submit(move || {
            let result = (|| -> Result<usize> {
                let _gameplay = gameplay;
                store.check_available()?;
                if failed.load(Ordering::Acquire) {
                    return Err(WorldError::StorageUnavailable.into());
                }
                if !finishing && *shutdown.borrow() {
                    return Err(crate::lifecycle::Stopped.into());
                }
                let keys: Vec<_> = grouped.keys().copied().collect();
                let stripe_ids: BTreeSet<_> = keys.iter().map(|key| stripe(key.x, key.z)).collect();
                let _guards: Vec<_> = stripe_ids
                    .iter()
                    .map(|index| stripes[*index].lock().map_err(|_| "chunk lock poisoned"))
                    .collect::<std::result::Result<_, _>>()?;
                let beacon = rules
                    .as_ref()
                    .and_then(|rules| rules.resolve(crate::decor::BEACON, &BTreeMap::new()).ok())
                    .map(|state| state.0);
                let mut spilling = false;
                if let Some(batch) = &mut drops
                    && let Some(items) = batch.spill.clone()
                {
                    spilling = true;
                    for snapshot in store.snapshot_domain(&keys, &[], &[])?.chunks {
                        let Some(chunk) = snapshot.chunk() else {
                            continue;
                        };
                        for &([x, y, z], _, replacement) in &grouped[&snapshot.key()] {
                            let (local_x, local_z) =
                                (x.rem_euclid(16) as u8, z.rem_euclid(16) as u8);
                            let kind = chunk
                                .get_block(local_x, y, local_z)
                                .and_then(|state| data.container_key(state));
                            let old = chunk.get_block(local_x, y, local_z);
                            let record = chunk.block_entity(local_x, y, local_z);
                            if kind.is_none()
                                && let (Some(old), Some(record)) = (old, record)
                                && data.block_entity_type(old)
                                    != data.block_entity_type(replacement)
                            {
                                for stack in crate::holder::contents(record, &items) {
                                    let key = zerqon_world::DropKey::new(uuid::Uuid::new_v4());
                                    let item =
                                        crate::item_drops::mined_record(key, stack, [x, y, z]);
                                    batch.leave(key, item)?;
                                }
                            }
                            if data.container_key(replacement) == kind {
                                continue;
                            }
                            let (Some(kind), Some(payload)) =
                                (kind, chunk.block_entity(local_x, y, local_z))
                            else {
                                continue;
                            };
                            if kind == crate::menus::SHULKER_BOX {
                                let block = rules.as_ref().zip(old).and_then(|(rules, old)| {
                                    rules.state(zerqon_blocks::StateId(old)).ok()
                                });
                                let key = block.map_or(kind, |block| block.key());
                                let item = items.item_id(key).ok_or("unknown shulker box")?;
                                let stack = crate::carried::taken(
                                    zerqon_inventory::ItemStack::new(item, 1, Default::default())?,
                                    kind,
                                    payload,
                                    (store.uuid()?, [x, y, z]),
                                    &items,
                                )?;
                                let key = zerqon_world::DropKey::new(uuid::Uuid::new_v4());
                                let item = crate::item_drops::mined_record(key, stack, [x, y, z]);
                                batch.leave(key, item)?;
                                continue;
                            }
                            let (stacks, _) = crate::menus::decode_container_state(
                                payload,
                                store.uuid()?,
                                [x, y, z],
                                kind,
                                &items,
                            )?;
                            for stack in stacks.into_iter().flatten() {
                                let key = zerqon_world::DropKey::new(uuid::Uuid::new_v4());
                                let item = crate::item_drops::mined_record(key, stack, [x, y, z]);
                                batch.leave(key, item)?;
                            }
                        }
                    }
                }
                let drop_writes = drops
                    .as_ref()
                    .map_or(&[][..], |batch| batch.writes.as_slice());
                let drop_keys: Vec<_> = drop_writes.iter().map(|write| write.key).collect();
                let reads = store.snapshot_domain(&keys, &[], &drop_keys)?;
                if reads.drops.iter().any(|drop| drop.revision() != 0) {
                    return Err("item drop already exists".into());
                }
                let mut writes = Vec::new();
                let mut changed = Vec::new();
                let mut transitions = Vec::new();
                let mut lighting = super::relight::Changes::default();
                for snapshot in &reads.chunks {
                    let key = snapshot.key();
                    let mut chunk = match snapshot.chunk() {
                        Some(chunk) => (**chunk).clone(),
                        None if store.generation_policy() == GenerationPolicy::ExistingOnly => {
                            return Err(
                                WorldError::MissingImportedChunk { x: key.x, z: key.z }.into()
                            );
                        }
                        None => generate_chunk(key.x, key.z, &data, &generator),
                    };
                    validate_chunk(&chunk, &data)?;
                    let before = changed.len();
                    let same_block = |old, new| {
                        let key = |id| {
                            Some(
                                rules
                                    .as_ref()?
                                    .state(zerqon_blocks::StateId(id))
                                    .ok()?
                                    .key(),
                            )
                        };
                        key(old).is_some_and(|old| key(new) == Some(old))
                    };
                    for &([x, y, z], expected, replacement) in &grouped[&key] {
                        let old = chunk
                            .get_block(x.rem_euclid(16) as u8, y, z.rem_euclid(16) as u8)
                            .ok_or(WorldError::OutOfBounds)?;
                        if expected.is_some_and(|expected| old != expected) {
                            return Err(BulkEditConflict.into());
                        }
                        if old != replacement {
                            let stored = chunk
                                .block_entity(x.rem_euclid(16) as u8, y, z.rem_euclid(16) as u8)
                                .is_some();
                            // The same block only turns or flips a property
                            // and keeps its slots in the same chunk image.
                            let kind = data.container_key(old);
                            let retain = stored
                                && kind.is_some()
                                && (expected.is_some() || same_block(old, replacement))
                                && data.container_key(replacement) == kind
                                || stored
                                    && kind.is_none()
                                    && data.block_entity_type(replacement)
                                        == data.block_entity_type(old);
                            if stored && !retain {
                                // The game itself must not lose items. Commands
                                // and plugins replace a chest with its contents.
                                if expected.is_some()
                                    && kind.is_some()
                                    && kind != Some(crate::menus::SHULKER_BOX)
                                    && !spilling
                                {
                                    return Err(
                                        "This edit would destroy the items of a container".into()
                                    );
                                }
                                chunk.set_block_entity(
                                    x.rem_euclid(16) as u8,
                                    y,
                                    z.rem_euclid(16) as u8,
                                    None,
                                )?;
                            }
                            if !retain && let Some(kind) = data.container_key(replacement) {
                                chunk.set_block_entity(
                                    x.rem_euclid(16) as u8,
                                    y,
                                    z.rem_euclid(16) as u8,
                                    Some(crate::menus::empty_container(
                                        store.uuid()?,
                                        [x, y, z],
                                        kind,
                                    )?),
                                )?;
                            }
                            if !retain && Some(replacement) == beacon {
                                chunk.set_block_entity(
                                    x.rem_euclid(16) as u8,
                                    y,
                                    z.rem_euclid(16) as u8,
                                    Some(crate::decor::idle_beacon()?),
                                )?;
                            }
                            chunk.set_block(
                                x.rem_euclid(16) as u8,
                                y,
                                z.rem_euclid(16) as u8,
                                replacement,
                            )?;
                            changed.push(([x, y, z], replacement));
                            transitions.push(([x, y, z], old, replacement));
                            lighting.record(dimension, [x, y, z], old, replacement);
                        }
                    }
                    if changed.len() != before {
                        writes.push(ChunkWrite {
                            key,
                            replacement: Arc::new(chunk),
                        });
                    }
                }
                if changed.is_empty() {
                    return Ok(0);
                }
                let packets = crate::edit_packets::section_updates(&changed);
                let mut publication = BulkPublication {
                    failed: Arc::clone(&failed),
                    shutdown: shutdown.clone(),
                    committed: false,
                };
                let revision = match store.commit_domain(
                    uuid::Uuid::new_v4(),
                    &reads,
                    &writes,
                    &[],
                    drop_writes,
                ) {
                    Ok(receipt) => {
                        publication.committed = true;
                        receipt.revision
                    }
                    Err(error @ CommitError::Indeterminate { .. }) => {
                        fail_world(&failed, &shutdown);
                        return Err(error.into());
                    }
                    Err(error) => {
                        if store.check_available().is_err() {
                            fail_world(&failed, &shutdown);
                        }
                        return Err(error.into());
                    }
                };
                {
                    let mut cache = cache
                        .lock()
                        .map_err(|_| "edit committed but cache publication failed")?;
                    for write in writes {
                        cache.insert(write.replacement);
                    }
                    fluids.changed(&data, &mut cache, changed.iter().copied())?;
                    redstone.changed(&mut cache, transitions)?;
                    for &(pos, _) in &changed {
                        gravity.changed(pos);
                    }
                }
                players.send_chunk_updates(&packets)?;
                light_queue.submit(lighting, &players)?;
                if let Some(batch) = &mut drops {
                    batch.lease.publish_new(revision)?;
                }
                publication.committed = false;
                Ok(changed.len())
            })();
            Ok(result)
        })?;
        tokio::task::spawn_blocking(move || {
            let _permit = permit;
            ticket.wait()
        })
        .await??
    }

    pub async fn read_blocks(&self, positions: Vec<[i32; 3]>) -> Result<Vec<u32>> {
        self.check_available()?;
        if positions.len() > MAX_EDIT_BLOCKS {
            return Err("block read exceeds the 65536 position limit".into());
        }
        let mut keys = BTreeSet::new();
        for &position in &positions {
            validate_position(position)?;
            keys.insert(key(position));
            if keys.len() > MAX_READ_CHUNKS {
                return Err("block read exceeds the 256 chunk limit".into());
            }
        }
        let gameplay = Arc::clone(&self.gameplay).read_owned().await;
        let store = Arc::clone(&self.store);
        let cache = Arc::clone(&self.cache);
        let data = Arc::clone(&self.data);
        let generator = self.generator.clone();
        let stripes = Arc::clone(&self.stripes);
        let shutdown = self.shutdown.clone();
        self.execute(move || {
            let _gameplay = gameplay;
            if *shutdown.borrow() {
                return Err(crate::lifecycle::Stopped.into());
            }
            let stripe_ids: BTreeSet<_> = keys.iter().map(|key| stripe(key.x, key.z)).collect();
            let _guards: Vec<_> = stripe_ids
                .iter()
                .map(|index| stripes[*index].lock().map_err(|_| "chunk lock poisoned"))
                .collect::<std::result::Result<_, _>>()?;
            store.check_available()?;
            let mut chunks = BTreeMap::new();
            for key in keys {
                let cached = cache
                    .lock()
                    .map_err(|_| "chunk cache lock poisoned")?
                    .get(key.x, key.z);
                let chunk = match cached {
                    Some(chunk) => chunk,
                    None => Arc::new(
                        store
                            .load(key.x, key.z)?
                            .unwrap_or_else(|| generate_chunk(key.x, key.z, &data, &generator)),
                    ),
                };
                validate_chunk(&chunk, &data)?;
                chunks.insert(key, chunk);
            }
            positions
                .into_iter()
                .map(|position @ [x, y, z]| {
                    chunks[&key(position)]
                        .get_block(x.rem_euclid(16) as u8, y, z.rem_euclid(16) as u8)
                        .ok_or_else(|| WorldError::OutOfBounds.into())
                })
                .collect()
        })
        .await
    }
}

struct BulkPublication {
    failed: Arc<std::sync::atomic::AtomicBool>,
    shutdown: tokio::sync::watch::Sender<bool>,
    committed: bool,
}
impl Drop for BulkPublication {
    fn drop(&mut self) {
        if self.committed {
            fail_world(&self.failed, &self.shutdown);
        }
    }
}

fn key([x, _, z]: [i32; 3]) -> ChunkKey {
    ChunkKey::new(x.div_euclid(16), z.div_euclid(16))
}
fn validate_position([x, y, z]: [i32; 3]) -> Result<()> {
    if x.unsigned_abs() > 30_000_000
        || z.unsigned_abs() > 30_000_000
        || !(MIN_Y..MIN_Y + WORLD_HEIGHT as i32).contains(&y)
    {
        return Err("block position is outside the world".into());
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        config::Settings,
        game_data::GameData,
        lifecycle::Lifecycle,
        players::{EntityIds, Players},
    };
    use std::path::Path;
    use tokio::sync::{RwLock, watch};
    use zerqon_world::WorldStore;

    #[tokio::test]
    #[ignore = "requires prepared official Minecraft 26.3 reports"]
    async fn bulk_edits_persist_and_reject_entire_stale_or_invalid_selection() {
        let temporary = tempfile::tempdir().unwrap();
        let root = Path::new(env!("CARGO_MANIFEST_DIR"));
        let data = Arc::new(GameData::load(&root.join(".cache/vanilla/26.3")).unwrap());
        let palette = data.flat;
        let settings = Settings {
            world_threads: 1,
            work_queue_capacity: 4,
            ..Settings::default()
        };
        let (shutdown, _) = watch::channel(false);
        let world_path = temporary.path().join("world");
        let world = World::new(
            0,
            zerqon_world::Dimension::Overworld,
            WorldStore::open(&world_path).unwrap(),
            &settings,
            data,
            Arc::new(RwLock::new(())),
            crate::players::WorldPlayers::new(
                Players::new(1, 64.0, 0, Arc::new(EntityIds::default())),
                zerqon_world::Dimension::Overworld,
            ),
            shutdown,
            Lifecycle::new(),
            crate::runtime::Generator::Flat,
        )
        .unwrap();
        let first = [-1, 64, -1];
        let second = [16, 64, 0];
        assert_eq!(
            world
                .edit_blocks(vec![(first, palette.grass), (second, palette.stone)])
                .await
                .unwrap(),
            2
        );
        assert_eq!(
            world
                .read_blocks(vec![second, first, second])
                .await
                .unwrap(),
            vec![palette.stone, palette.grass, palette.stone]
        );
        let stale = world
            .edit_blocks_if(vec![
                (first, palette.grass, palette.dirt),
                (second, palette.air, palette.dirt),
            ])
            .await
            .unwrap_err();
        assert!(stale.downcast_ref::<BulkEditConflict>().is_some());
        assert!(
            world
                .edit_blocks(vec![(first, palette.dirt), ([0, 320, 0], palette.dirt)])
                .await
                .is_err()
        );
        assert!(
            world
                .edit_blocks(vec![(first, palette.dirt), (first, palette.stone)])
                .await
                .is_err()
        );
        assert!(
            world
                .edit_blocks((0..17).map(|x| ([x * 16, 64, 0], palette.dirt)).collect())
                .await
                .is_err()
        );
        assert_eq!(
            world.read_blocks(vec![first, second]).await.unwrap(),
            vec![palette.grass, palette.stone]
        );
        drop(world);
        let store = crate::player_session::command_tests::reopened(world_path).await;
        assert_eq!(
            store.load(-1, -1).unwrap().unwrap().get_block(15, 64, 15),
            Some(palette.grass)
        );
        assert_eq!(
            store.load(1, 0).unwrap().unwrap().get_block(0, 64, 0),
            Some(palette.stone)
        );
    }
}
