//! Five-slot hoppers. Each cycle reads and commits one bounded transaction
//! for both sides of every transfer, including any collected item records.
use super::*;
use crate::runtime::{cooking::SimulationArea, mixed, stripe};
use crate::{game_data::GameData, item_drops::DropLease, menus};
use zerqon_inventory::{CookingBook, CookingKind, CookingProgress, ItemCatalog, ItemStack, Slot};
use zerqon_world::{ChunkKey, ChunkWrite, CommitError, DropWrite};

const HOPPER: &str = "minecraft:hopper";

#[derive(Default)]
pub(super) struct Index {
    positions: BTreeSet<Pos>,
    cursor: Option<Pos>,
}

impl Index {
    pub(super) fn update(&mut self, p: Pos, present: bool) {
        if !present {
            self.positions.remove(&p);
        } else if self.positions.len() < MAX_PENDING {
            self.positions.insert(p);
        }
    }

    fn next(&mut self) -> Vec<Pos> {
        use std::ops::Bound::{Excluded, Unbounded};
        let start = self.cursor.map_or(Unbounded, Excluded);
        let mut positions = Vec::new();
        let mut columns = BTreeSet::new();
        for &p in self
            .positions
            .range((start, Unbounded))
            .chain(self.positions.iter())
            .take(self.positions.len().min(MAX_SEEDS))
        {
            for dx in [-2, 2] {
                for dz in [-2, 2] {
                    columns.insert(column([p[0] + dx, p[1], p[2] + dz]));
                }
            }
            if columns.len() > crate::runtime::bulk::MAX_EDIT_CHUNKS {
                break;
            }
            positions.push(p);
        }
        self.cursor = positions.last().copied();
        positions
    }
}

impl Queue {
    pub(in crate::runtime) fn loaded(&self, chunk: &Chunk, data: &GameData) {
        for (x, y, z, _) in chunk.block_entities() {
            if chunk
                .get_block(x, y, z)
                .and_then(|id| data.container_key(id))
                == Some(HOPPER)
            {
                let p = [chunk.x * 16 + i32::from(x), y, chunk.z * 16 + i32::from(z)];
                self.pending
                    .lock()
                    .unwrap_or_else(|e| e.into_inner())
                    .push(p);
                self.hoppers
                    .lock()
                    .unwrap_or_else(|e| e.into_inner())
                    .update(p, true);
            }
        }
    }
}

struct Container {
    name: String,
    slots: Vec<Slot>,
    cooking: Option<CookingProgress>,
    dirty: bool,
}

struct Transfer<'a> {
    world: Uuid,
    blocks: &'a Catalog,
    items: &'a ItemCatalog,
    book: &'a CookingBook,
    chunks: &'a BTreeMap<ChunkKey, Arc<Chunk>>,
    containers: BTreeMap<Pos, Container>,
    received: BTreeSet<Pos>,
    sent: BTreeSet<Pos>,
}

impl<'a> Transfer<'a> {
    fn state(&self, pos: Pos) -> Option<zerqon_blocks::State<'a>> {
        let chunk = self.chunks.get(&menus::chunk_key(pos))?;
        self.blocks.state(StateId(block(chunk, pos)?)).ok()
    }

    fn open(&mut self, pos: Pos) -> Result<Vec<Pos>> {
        let Some(state) = self.state(pos) else {
            return Ok(vec![]);
        };
        let name = state.key();
        if !menus::container_block(name) || name == "minecraft:brewing_stand" {
            return Ok(vec![]);
        }
        // A missing second half cannot be treated as an empty inventory.
        let Ok(parts) = mixed::storage_positions(pos, state, self.chunks, self.blocks) else {
            return Ok(vec![]);
        };
        for &p @ [x, y, z] in &parts {
            if self.containers.contains_key(&p) {
                continue;
            }
            let Some(payload) = self.chunks.get(&menus::chunk_key(p)).and_then(|chunk| {
                chunk.block_entity(x.rem_euclid(16) as u8, y, z.rem_euclid(16) as u8)
            }) else {
                return Ok(vec![]); // imported block without an owned record
            };
            let (slots, cooking) =
                menus::decode_container_state(payload, self.world, p, name, self.items)?;
            self.containers.insert(
                p,
                Container {
                    name: name.into(),
                    slots,
                    cooking,
                    dirty: false,
                },
            );
        }
        Ok(parts)
    }

    fn insert(&mut self, targets: &[Pos], direction: Direction, stack: &ItemStack) -> Result<bool> {
        for target in targets {
            let Some(container) = self.containers.get_mut(target) else {
                continue;
            };
            let hopper = container.name == HOPPER;
            if hopper && self.received.contains(target) {
                continue;
            }
            let range = match CookingKind::from_block(&container.name) {
                Some(_) if direction == Direction::Down => 0..1,
                Some(kind) if self.book.fuel(kind, stack).is_some() => 1..2,
                Some(_) => continue,
                None => 0..container.slots.len(),
            };
            for index in range {
                let slot = &mut container.slots[index];
                *slot = Some(match slot {
                    None => stack.with_count(1)?,
                    Some(existing)
                        if self.items.same_kind(existing, stack)?
                            && existing.count() < self.items.effective_max_stack(existing)? =>
                    {
                        existing.with_count(existing.count() + 1)?
                    }
                    _ => continue,
                });
                container.dirty = true;
                if hopper {
                    self.received.insert(*target);
                }
                return Ok(true);
            }
        }
        Ok(false)
    }

    fn move_one(&mut self, sources: &[Pos], targets: &[Pos], direction: Direction) -> Result<bool> {
        if targets.is_empty() {
            return Ok(false);
        }
        for source in sources {
            // A stack must not traverse an entire pipe or loop in one cycle.
            if self.sent.contains(source) || self.received.contains(source) {
                continue;
            }
            let cooking = self.containers[source].cooking.is_some();
            let len = self.containers[source].slots.len();
            for index in 0..len {
                let Some(stack) = self.containers[source].slots[index].clone() else {
                    continue;
                };
                if cooking
                    && index != 2
                    && !(index == 1 && self.items.item(stack.item())?.key == "minecraft:bucket")
                {
                    continue;
                }
                if !self.insert(targets, direction, &stack)? {
                    continue;
                }
                let from = self.containers.get_mut(source).expect("opened source");
                from.slots[index] = minus_one(&stack)?;
                from.dirty = true;
                if from.name == HOPPER {
                    self.sent.insert(*source);
                }
                return Ok(true);
            }
        }
        Ok(false)
    }
}

fn minus_one(stack: &ItemStack) -> Result<Slot> {
    if stack.count() == 1 {
        Ok(None)
    } else {
        Ok(Some(stack.with_count(stack.count() - 1)?))
    }
}

struct Publication<'a>(&'a World, bool);
impl Drop for Publication<'_> {
    fn drop(&mut self) {
        if self.1 {
            self.0.stop_after_storage_failure();
        }
    }
}

impl World {
    pub(crate) async fn tick_hoppers(self: &Arc<Self>, state: &State) -> Result<()> {
        let mut positions = match self.redstone.hoppers.try_lock() {
            Ok(mut index) => index.next(),
            Err(TryLockError::WouldBlock) => return Ok(()),
            Err(TryLockError::Poisoned(_)) => return Err("hopper index poisoned".into()),
        };
        if positions.is_empty() {
            return Ok(());
        }
        let Some(area) = SimulationArea::for_world(self)? else {
            return Ok(());
        };
        let loaded = self.chunk_index()?;
        positions.retain(|&p| {
            let key = column(p);
            area.contains(key.0, key.1) && loaded.contains_key(&key)
        });
        drop(loaded);
        if positions.is_empty() {
            return Ok(());
        }
        let (Some(items), Some(inventories), Some(drops)) = (
            state.items.clone(),
            state.inventories.as_ref(),
            state.drops_in(self.dimension),
        ) else {
            return Ok(());
        };
        let data = inventories.crafting();
        // Match player pickup and furnace lock ordering: drops before gameplay.
        let lease = drops.reserve().await?;
        let gameplay = Arc::clone(&self.gameplay).write_owned().await;
        let world = Arc::clone(self);
        self.execute(move || {
            let _gameplay = gameplay;
            world.transfer_items(positions, &items, &data.cooking, lease)
        })
        .await
    }

    fn transfer_items(
        &self,
        positions: Vec<Pos>,
        items: &ItemCatalog,
        book: &CookingBook,
        mut lease: DropLease,
    ) -> Result<()> {
        self.check_available()?;
        let Some(blocks) = self.redstone.rules.get() else {
            return Ok(());
        };
        let loaded = self.chunk_index()?;
        let mut keys = BTreeSet::new();
        for &[x, y, z] in &positions {
            for dx in [-2, 2] {
                for dz in [-2, 2] {
                    let p = [x + dx, y, z + dz];
                    if loaded.contains_key(&column(p)) {
                        keys.insert(menus::chunk_key(p));
                    }
                }
            }
        }
        drop(loaded);
        let keys: Vec<_> = keys.into_iter().collect();
        if keys.is_empty() {
            return Ok(());
        }
        let stripes: BTreeSet<_> = keys.iter().map(|k| stripe(k.x, k.z)).collect();
        let _locks = stripes
            .iter()
            .map(|&i| {
                self.stripes[i]
                    .lock()
                    .map_err(|_| "hopper chunk lock poisoned")
            })
            .collect::<std::result::Result<Vec<_>, _>>()?;
        let candidates = lease.hopper_candidates(&positions.iter().copied().collect());
        let drop_keys: Vec<_> = candidates.values().copied().collect();
        let reads = self.store.snapshot_domain(&keys, &[], &drop_keys)?;
        let chunks: BTreeMap<_, _> = reads
            .chunks
            .iter()
            .filter_map(|s| Some((s.key(), s.chunk()?.clone())))
            .collect();
        let signals = chunks
            .iter()
            .map(|(key, chunk)| ((key.x, key.z), Arc::clone(chunk)))
            .collect();
        let inhibited = power::inhibited(blocks, &signals, self.dimension, &positions);
        let mut transfer = Transfer {
            world: self.store.uuid()?,
            blocks,
            items,
            book,
            chunks: &chunks,
            containers: BTreeMap::new(),
            received: BTreeSet::new(),
            sent: BTreeSet::new(),
        };
        let mut item_writes = Vec::new();
        let mut collected = Vec::new();
        for p in positions {
            let Some(state) = transfer.state(p) else {
                continue;
            };
            if state.key() != HOPPER
                || state.property("enabled") != Some("true")
                || inhibited.contains(&p)
            {
                continue;
            }
            let Some(face) = state.redstone_facing() else {
                continue;
            };
            let hopper = transfer.open(p)?;
            if hopper.is_empty() {
                continue;
            }
            let out = transfer.open(step(p, face))?;
            transfer.move_one(&hopper, &out, face)?;
            if transfer.received.contains(&p) {
                continue;
            }
            let above = step(p, Direction::Up);
            if transfer
                .state(above)
                .is_some_and(|s| menus::container_block(s.key()))
            {
                let inlet = transfer.open(above)?;
                transfer.move_one(&inlet, &hopper, Direction::Down)?;
            } else if let Some(&key) = candidates.get(&p)
                && let Some((_, mut record, revision)) = lease.item(key)
                && reads
                    .drops
                    .iter()
                    .any(|s| s.key() == key && s.revision() == revision && s.data().is_some())
                && transfer.insert(&hopper, Direction::Down, &record.stack)?
            {
                let next = if let Some(stack) = minus_one(&record.stack)? {
                    record.stack = stack;
                    Some(record)
                } else {
                    None
                };
                let replacement = next.as_ref().map(|r| lease.encode(key, r)).transpose()?;
                item_writes.push(DropWrite { key, replacement });
                collected.push((key, next));
            }
        }
        let mut changed = BTreeMap::new();
        for (p @ [x, y, z], container) in transfer.containers {
            if !container.dirty {
                continue;
            }
            let key = menus::chunk_key(p);
            let chunk = changed
                .entry(key)
                .or_insert_with(|| (*chunks[&key]).clone());
            let payload = menus::encode_container_state(
                transfer.world,
                p,
                &container.name,
                &container.slots,
                container.cooking.as_ref(),
                items,
            )?;
            chunk.set_block_entity(
                x.rem_euclid(16) as u8,
                y,
                z.rem_euclid(16) as u8,
                Some(payload),
            )?;
        }
        if changed.is_empty() {
            return Ok(());
        }
        let writes: Vec<_> = changed
            .into_iter()
            .map(|(key, chunk)| ChunkWrite {
                key,
                replacement: Arc::new(chunk),
            })
            .collect();
        let mut publication = Publication(self, true);
        let receipt =
            match self
                .store
                .commit_domain(Uuid::new_v4(), &reads, &writes, &[], &item_writes)
            {
                Ok(value) => value,
                Err(error @ CommitError::Indeterminate { .. }) => return Err(error.into()),
                Err(error) => {
                    publication.1 = false;
                    return Err(error.into());
                }
            };
        {
            let mut cache = self
                .cache
                .lock()
                .map_err(|_| "hopper cache publication failed")?;
            for write in writes {
                cache.insert(write.replacement);
            }
        }
        if !collected.is_empty() {
            lease.publish_hopper(receipt.revision, collected)?;
        }
        // Open menus reload their backing storage on the usual refresh tick,
        // and before accepting any player input.
        publication.1 = false;
        Ok(())
    }
}
