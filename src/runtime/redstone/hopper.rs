//! Five-slot hoppers. Each cycle reads and commits one bounded transaction
//! for both sides of every transfer, including any collected item records.
use super::*;
use crate::runtime::{
    cooking::SimulationArea,
    mixed::{self, Tune},
    stripe,
};
use crate::{
    game_data::GameData,
    holder::{self, Holder},
    item_drops::DropLease,
    menus,
};
use zerqon_inventory::{CookingBook, CookingKind, CookingProgress, ItemCatalog, ItemStack, Slot};
use zerqon_world::{ChunkKey, ChunkWrite, CommitError, DropWrite};

const HOPPER: &str = "minecraft:hopper";
const HOPPER_BUDGET: Duration = Duration::from_millis(20);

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

    fn next(&mut self, limit: usize) -> Vec<Pos> {
        use std::ops::Bound::{Excluded, Unbounded};
        let start = self.cursor.map_or(Unbounded, Excluded);
        let mut positions = Vec::new();
        let mut columns = BTreeSet::new();
        for &p in self
            .positions
            .range((start, Unbounded))
            .chain(self.positions.iter())
            .take(self.positions.len().min(MAX_SEEDS).min(limit))
        {
            for dx in [-2, 2] {
                for dz in [-2, 2] {
                    columns.insert(column([p[0] + dx, p[1], p[2] + dz]));
                }
            }
            if columns.len() > crate::runtime::bulk::MAX_EDIT_CHUNKS && !positions.is_empty() {
                break;
            }
            positions.push(p);
        }
        self.cursor = positions.last().copied();
        positions
    }
}

impl Queue {
    /// Comparators have no record of their own, so look for their states.
    fn comparators(&self, chunk: &Chunk) {
        let Some(blocks) = self.rules.get() else {
            return;
        };
        let is_one = |id| {
            blocks
                .state(StateId(id))
                .is_ok_and(|s| s.redstone_part() == Some(Part::Comparator))
        };
        for (index, section) in chunk.sections().iter().enumerate() {
            if !section.palette().iter().copied().any(is_one) {
                continue;
            }
            let mut queue = self.pending.lock().unwrap_or_else(|e| e.into_inner());
            for (cell, id) in section.iter().enumerate() {
                if is_one(id) {
                    let cell = cell as i32;
                    queue.push([
                        chunk.x * 16 + cell % 16,
                        zerqon_world::MIN_Y + index as i32 * 16 + cell / 256,
                        chunk.z * 16 + cell / 16 % 16,
                    ]);
                }
            }
        }
    }

    pub(in crate::runtime) fn loaded(&self, chunk: &Chunk, data: &GameData) {
        self.comparators(chunk);
        self.detectors(chunk);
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

pub(super) struct Container {
    name: String,
    pub slots: Vec<Slot>,
    cooking: Option<CookingProgress>,
    /// The numbers of a block that holds items without a menu.
    numbers: Option<Vec<i32>>,
    /// The item of a pot, which keeps its sherds.
    item: Slot,
    /// The closed slots of a crafter.
    closed: u16,
    pub dirty: bool,
}

impl Container {
    fn touched(&mut self, slot: usize) {
        self.dirty = true;
        // Bookshelves tell comparators which slot was used last.
        if let Some([last]) = self.numbers.as_deref_mut() {
            *last = slot as i32;
        }
    }
}

pub(super) struct Transfer<'a> {
    world: Uuid,
    blocks: &'a Catalog,
    items: &'a ItemCatalog,
    book: &'a CookingBook,
    chunks: &'a BTreeMap<ChunkKey, Arc<Chunk>>,
    pub containers: BTreeMap<Pos, Container>,
    received: BTreeSet<Pos>,
    sent: BTreeSet<Pos>,
}

impl<'a> Transfer<'a> {
    pub(super) fn new(
        world: Uuid,
        blocks: &'a Catalog,
        items: &'a ItemCatalog,
        book: &'a CookingBook,
        chunks: &'a BTreeMap<ChunkKey, Arc<Chunk>>,
    ) -> Self {
        Self {
            world,
            blocks,
            items,
            book,
            chunks,
            containers: BTreeMap::new(),
            received: BTreeSet::new(),
            sent: BTreeSet::new(),
        }
    }

    pub(super) fn state(&self, pos: Pos) -> Option<zerqon_blocks::State<'a>> {
        let chunk = self.chunks.get(&menus::chunk_key(pos))?;
        self.blocks.state(StateId(block(chunk, pos)?)).ok()
    }

    pub(super) fn open(&mut self, pos: Pos) -> Result<Vec<Pos>> {
        let Some(state) = self.state(pos) else {
            return Ok(vec![]);
        };
        let name = state.key();
        if holder::piped(name) {
            if !self.containers.contains_key(&pos) {
                let [x, y, z] = pos;
                let record = self.chunks.get(&menus::chunk_key(pos)).and_then(|chunk| {
                    chunk.block_entity(x.rem_euclid(16) as u8, y, z.rem_euclid(16) as u8)
                });
                let Some(held) = Holder::read(name, record, self.items) else {
                    return Ok(vec![]);
                };
                self.containers.insert(
                    pos,
                    Container {
                        name: name.into(),
                        slots: held.slots,
                        cooking: None,
                        numbers: Some(held.numbers),
                        item: held.item,
                        closed: 0,
                        dirty: false,
                    },
                );
            }
            return Ok(vec![pos]);
        }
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
                    numbers: None,
                    item: None,
                    closed: menus::Kept::of(payload).closed,
                    dirty: false,
                },
            );
        }
        Ok(parts)
    }

    pub(super) fn insert(
        &mut self,
        targets: &[Pos],
        direction: Direction,
        stack: &ItemStack,
    ) -> Result<bool> {
        for target in targets {
            let Some(container) = self.containers.get_mut(target) else {
                continue;
            };
            // Discs and books lie alone in their slots.
            let single = match container.name.as_str() {
                "minecraft:jukebox" if holder::song(stack, self.items).is_none() => continue,
                "minecraft:chiseled_bookshelf"
                    if !holder::shelved(&self.items.item(stack.item())?.key) =>
                {
                    continue;
                }
                "minecraft:jukebox" | "minecraft:chiseled_bookshelf" => true,
                name if name.ends_with("shulker_box") && !self.items.fits_inside(stack) => {
                    continue;
                }
                _ => false,
            };
            if container.name == menus::CRAFTER {
                let Some(index) = open_place(container, stack, self.items)? else {
                    continue;
                };
                let count = container.slots[index].as_ref().map_or(0, ItemStack::count);
                container.slots[index] = Some(stack.with_count(count + 1)?);
                container.touched(index);
                return Ok(true);
            }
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
                        if !single
                            && self.items.same_kind(existing, stack)?
                            && existing.count() < self.items.effective_max_stack(existing)? =>
                    {
                        existing.with_count(existing.count() + 1)?
                    }
                    _ => continue,
                });
                container.touched(index);
                if hopper {
                    self.received.insert(*target);
                }
                return Ok(true);
            }
        }
        Ok(false)
    }

    /// Like `insert`, but a hopper may take more than one item per cycle.
    pub(super) fn insert_whole(
        &mut self,
        targets: &[Pos],
        direction: Direction,
        stack: &ItemStack,
    ) -> Result<bool> {
        self.received.clear();
        self.insert(targets, direction, stack)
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
                from.touched(index);
                if from.name == HOPPER {
                    self.sent.insert(*source);
                }
                return Ok(true);
            }
        }
        Ok(false)
    }
}

/// The slot of a crafter that takes the next item: items spread evenly.
fn open_place(
    container: &Container,
    stack: &ItemStack,
    items: &ItemCatalog,
) -> Result<Option<usize>> {
    let most = items.effective_max_stack(stack)?;
    let open = (0..container.slots.len()).filter(|index| container.closed & 1 << index == 0);
    let mut best: Option<(usize, u8)> = None;
    for index in open {
        let count = match &container.slots[index] {
            None => 0,
            Some(held) if items.same_kind(held, stack)? => held.count(),
            Some(_) => continue,
        };
        if count < most && best.is_none_or(|(_, least)| count < least) {
            best = Some((index, count));
        }
    }
    Ok(best.map(|(index, _)| index))
}

pub(super) fn minus_one(stack: &ItemStack) -> Result<Slot> {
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
        // Every hopper gets one turn per cycle, in bounded transactions. After
        // the time budget the next cycle continues where this one stopped.
        let mut left = match self.redstone.hoppers.try_lock() {
            Ok(index) => index.positions.len(),
            Err(TryLockError::WouldBlock) => return Ok(()),
            Err(TryLockError::Poisoned(_)) => return Err("hopper index poisoned".into()),
        };
        let started = Instant::now();
        while left > 0 && started.elapsed() < HOPPER_BUDGET && !*state.shutdown.borrow() {
            let positions = match self.redstone.hoppers.try_lock() {
                Ok(mut index) => index.next(left),
                Err(TryLockError::WouldBlock) => return Ok(()),
                Err(TryLockError::Poisoned(_)) => return Err("hopper index poisoned".into()),
            };
            if positions.is_empty() {
                break;
            }
            left = left.saturating_sub(positions.len());
            self.hopper_batch(state, positions).await?;
        }
        Ok(())
    }

    async fn hopper_batch(self: &Arc<Self>, state: &State, mut positions: Vec<Pos>) -> Result<()> {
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
        let world = self.store.uuid()?;
        let inhibited = {
            let levels = self
                .redstone
                .levels
                .lock()
                .map_err(|_| "comparators poisoned")?;
            let playing = self
                .redstone
                .playing
                .lock()
                .map_err(|_| "jukeboxes poisoned")?;
            let crowds = self
                .redstone
                .crowds
                .lock()
                .map_err(|_| "trapped chests poisoned")?;
            let inputs = power::Signals {
                playing: &playing,
                crowds: &crowds,
                data: &self.data,
                levels: &levels,
                items: Some(items),
                world,
                explosive: false,
            };
            power::inhibited(blocks, &signals, self.dimension, &positions, inputs)
        };
        let mut transfer = Transfer::new(world, blocks, items, book, &chunks);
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
                .is_some_and(|s| menus::container_block(s.key()) || holder::piped(s.key()))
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
        self.store_containers(transfer, &reads, &item_writes, |revision| {
            if collected.is_empty() {
                Ok(())
            } else {
                lease.publish_hopper(revision, collected)
            }
        })
        .map(|_| ())
    }

    /// Puts items into the slots of one block. Open menus show them on the next
    /// refresh. Returns false if the block holds no items.
    pub(in crate::runtime) async fn set_container_slots(
        self: &Arc<Self>,
        state: &State,
        pos: Pos,
        slots: BTreeMap<usize, Slot>,
    ) -> Result<bool> {
        let (Some(items), Some(inventories), Some(blocks)) = (
            state.items.clone(),
            state.inventories.as_ref(),
            self.redstone.rules.get().cloned(),
        ) else {
            return Ok(false);
        };
        let data = inventories.crafting();
        let gameplay = Arc::clone(&self.gameplay).write_owned().await;
        let world = Arc::clone(self);
        self.execute(move || {
            let _gameplay = gameplay;
            world.check_available()?;
            // A double chest may continue in the next chunk.
            let [x, y, z] = pos;
            let keys: BTreeSet<_> = [(0, 0), (1, 0), (-1, 0), (0, 1), (0, -1)]
                .into_iter()
                .map(|(dx, dz)| menus::chunk_key([x + dx, y, z + dz]))
                .collect();
            let stripes: BTreeSet<_> = keys.iter().map(|key| stripe(key.x, key.z)).collect();
            let _locks = stripes
                .iter()
                .map(|&index| {
                    world.stripes[index]
                        .lock()
                        .map_err(|_| "chunk lock poisoned")
                })
                .collect::<std::result::Result<Vec<_>, _>>()?;
            let keys: Vec<_> = keys.into_iter().collect();
            let reads = world.store.snapshot_domain(&keys, &[], &[])?;
            let chunks: BTreeMap<_, _> = reads
                .chunks
                .iter()
                .filter_map(|found| Some((found.key(), found.chunk()?.clone())))
                .collect();
            let book = &data.cooking;
            let mut transfer = Transfer::new(world.store.uuid()?, &blocks, &items, book, &chunks);
            if transfer.open(pos)?.is_empty() {
                return Ok(false);
            }
            let Some(container) = transfer.containers.get_mut(&pos) else {
                return Ok(false);
            };
            for (slot, item) in slots {
                *container
                    .slots
                    .get_mut(slot)
                    .ok_or("The container has no such slot")? = item;
            }
            container.dirty = true;
            world.store_containers(transfer, &reads, &[], |_| Ok(()))
        })
        .await
    }

    /// Commits every changed container with the item records that belong to
    /// the same exchange. Returns false if nothing changed.
    pub(super) fn store_containers(
        &self,
        transfer: Transfer<'_>,
        reads: &zerqon_world::DomainSnapshot,
        item_writes: &[DropWrite],
        publish: impl FnOnce(u64) -> Result<()>,
    ) -> Result<bool> {
        let (items, chunks) = (transfer.items, transfer.chunks);
        let blocks = transfer.blocks;
        let mut changed = BTreeMap::new();
        let mut edits: Vec<Edit> = Vec::new();
        let mut shown = Vec::new();
        let mut songs = Vec::new();
        for (p @ [x, y, z], container) in transfer.containers {
            if !container.dirty {
                continue;
            }
            let key = menus::chunk_key(p);
            let chunk = changed
                .entry(key)
                .or_insert_with(|| (*chunks[&key]).clone());
            if let Some(numbers) = container.numbers {
                let held = Holder {
                    slots: container.slots,
                    numbers,
                    item: container.item,
                };
                let record = held.encode(items)?;
                let (local_x, local_z) = (x.rem_euclid(16) as u8, z.rem_euclid(16) as u8);
                let old = block(chunk, p).ok_or("missing block")?;
                let new = held.shown(blocks, blocks.state(StateId(old))?)?.0;
                if new != old {
                    chunk.set_block(local_x, y, local_z, new)?;
                    shown.push(crate::edit_packets::block_change(p, new));
                    edits.push((p, old, new));
                }
                if let Some(kind) = self.data.block_entity_type(new) {
                    let packet = crate::decor::update_packet(p, kind, Some(&record));
                    shown.push(((key.x, key.z), packet.into()));
                }
                chunk.set_block_entity(local_x, y, local_z, Some(record))?;
                if container.name == "minecraft:jukebox" {
                    let disc = held.slots[0].as_ref();
                    let song = disc
                        .and_then(|disc| holder::song(disc, items))
                        .and_then(|name| self.data.song(&name));
                    songs.push((p, song));
                }
                continue;
            }
            let place = (x.rem_euclid(16) as u8, z.rem_euclid(16) as u8);
            let kept = chunk
                .block_entity(place.0, y, place.1)
                .map(menus::Kept::of)
                .unwrap_or_default();
            let payload = menus::encode_container_state(
                transfer.world,
                p,
                &container.name,
                &container.slots,
                container.cooking.as_ref(),
                kept,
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
            return Ok(false);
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
                .commit_domain(Uuid::new_v4(), reads, &writes, &[], item_writes)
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
            self.redstone.changed(&mut cache, edits)?;
        }
        let mut noises = Vec::new();
        for (at, song) in songs {
            let (tune, event, data) = match song {
                Some(song) => (Tune::Start { ticks: song.ticks }, 1010, song.id),
                None => (Tune::Stop, 1011, 0),
            };
            self.redstone.tune(at, tune)?;
            noises.push(Noise::effect(at, event, data, None));
        }
        self.players.send_chunk_updates(&shown)?;
        self.make_noise(&noises)?;
        publish(receipt.revision)?;
        // Open menus reload their backing storage on the usual refresh tick,
        // and before accepting any player input.
        publication.1 = false;
        Ok(true)
    }
}
