use super::{State, World, block_update, fail_world, stripe};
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
    let players = state.players.snapshots_in(dimension)?;
    if players.is_empty() {
        return Ok(());
    }
    let radius = i32::from(state.properties.view_distance);
    let mut positions = Vec::new();
    for chunk in world.cached_chunks()? {
        if !players.iter().any(|player| {
            let (x, z) = crate::world_view::center(player.position.xyz[0], player.position.xyz[2]);
            (x - chunk.x).abs() <= radius && (z - chunk.z).abs() <= radius
        }) {
            continue;
        }
        for (x, y, z, _) in chunk.block_entities() {
            if chunk
                .get_block(x, y, z)
                .and_then(|state| world.data.container_key(state))
                .and_then(zerqon_inventory::CookingKind::from_block)
                .is_some()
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
                        .filter(|key| zerqon_inventory::CookingKind::from_block(key).is_some())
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
                    let replacement = rules
                        .with_properties(
                            zerqon_blocks::StateId(old),
                            [(
                                "lit",
                                if progress.fuel_left > 0 {
                                    "true"
                                } else {
                                    "false"
                                },
                            )],
                        )?
                        .0;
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
                        &items,
                    )?;
                    let chunk = changed.entry(key).or_insert_with(|| (**source).clone());
                    chunk.set_block_entity(x, position[1], z, Some(payload))?;
                    chunk.set_block(x, position[1], z, replacement)?;
                    if old != replacement {
                        updates.push(block_update(
                            position[0],
                            position[1],
                            position[2],
                            replacement,
                        ));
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
                for update in updates {
                    worker.players.broadcast(update.into())?;
                }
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
