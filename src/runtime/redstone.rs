//! A dimension owns its pending neighbor notifications and delayed transitions.
//! Only committed changes reach this queue. The solver works on a bounded
//! neighborhood and submits its read set to the normal guarded world commit.
use super::{BulkEditConflict, State, World, bulk::BulkDrops, noise::Noise};
use crate::Result;
use serde::{Deserialize, Serialize};
use std::{
    collections::{BTreeMap, BTreeSet, HashMap, HashSet, VecDeque},
    fs,
    io::{Read, Write},
    path::Path,
    sync::{Arc, Mutex, OnceLock, TryLockError},
    time::{Duration, Instant},
};
use uuid::Uuid;
use zerqon_blocks::{Catalog, Direction, Position, RedstonePart as Part, StateId};
use zerqon_world::{Chunk, ChunkCache, Dimension, DropKey};

mod crafter;
mod dispense;
mod hopper;
mod plates;
mod power;
mod sources;

pub(crate) use hopper::CART_TICKS;

type Pos = [i32; 3];
type Key = (i32, i32);
type Edit = (Pos, u32, u32);
const MAX_PENDING: usize = 131_072;
const MAX_SEEDS: usize = 64;
const MAX_VISITS: usize = 384;
/// One batch covers a single chunk and its neighbors, so a tick runs several.
const MAX_BATCHES: u64 = 256;
const TICK_BUDGET: Duration = Duration::from_millis(15);
const FILE: &str = "redstone-ticks.json";

fn column([x, _, z]: Pos) -> Key {
    (x.div_euclid(16), z.div_euclid(16))
}

fn step([x, y, z]: Pos, direction: Direction) -> Pos {
    let p = Position::new(x, y, z)
        .relative(direction)
        .expect("bounded circuit position");
    [p.x, p.y, p.z]
}

fn block(chunk: &Chunk, [x, y, z]: Pos) -> Option<u32> {
    chunk.get_block(x.rem_euclid(16) as u8, y, z.rem_euclid(16) as u8)
}

#[derive(Default)]
struct Pending {
    ready: VecDeque<Pos>,
    queued: HashSet<Pos>,
    due: BTreeSet<(u64, Pos)>,
    timers: HashMap<Pos, (u64, u32)>,
    now: u64,
    saturated: bool,
    /// Triggered dispensers and droppers with the tick they fire at.
    dispenses: BTreeSet<(u64, Pos)>,
}

impl Pending {
    fn push(&mut self, pos: Pos) {
        if self.queued.len() >= MAX_PENDING {
            if !self.saturated {
                tracing::warn!("Redstone work queue at capacity");
                self.saturated = true;
            }
        } else if self.queued.insert(pos) {
            self.ready.push_back(pos);
        }
    }

    fn cancel(&mut self, pos: Pos) {
        if let Some((tick, _)) = self.timers.remove(&pos) {
            self.due.remove(&(tick, pos));
        }
    }

    fn schedule(&mut self, pos: Pos, expected: u32, delay: u64) {
        if self.timers.get(&pos).is_some_and(|&(_, id)| id == expected) {
            return; // unrelated updates never restart a running delay
        }
        self.cancel(pos);
        if self.timers.len() >= MAX_PENDING {
            self.push(pos);
            return;
        }
        let tick = self.now.saturating_add(delay);
        self.timers.insert(pos, (tick, expected));
        self.due.insert((tick, pos));
    }

    /// Takes work from one chunk. Clocks always have an expired timer
    /// somewhere, so `timers_first` alternates to let other updates through.
    fn take(&mut self, tick: u64, timers_first: bool) -> Vec<(Pos, Option<u32>)> {
        self.now = tick;
        if self.ready.len() < MAX_PENDING {
            self.saturated = false;
        }
        let mut batch = Vec::new();
        let timer = self
            .due
            .first()
            .filter(|(at, _)| *at <= tick)
            .map(|&(_, p)| p);
        let update = self.ready.front().copied();
        let first = if timers_first {
            timer.or(update)
        } else {
            update.or(timer)
        };
        let Some(first) = first else {
            return batch;
        };
        let due: Vec<_> = self
            .due
            .iter()
            .take(MAX_SEEDS)
            .copied()
            .take_while(|(at, _)| *at <= tick)
            .filter(|&(_, pos)| column(pos) == column(first))
            .collect();
        for (when, pos) in due {
            self.due.remove(&(when, pos));
            batch.push((pos, Some(self.timers[&pos].1)));
        }
        for _ in 0..self.ready.len().min(MAX_SEEDS - batch.len()) {
            let pos = self.ready.pop_front().expect("pending circuit");
            if column(pos) != column(first) {
                self.ready.push_back(pos);
                continue;
            }
            self.queued.remove(&pos);
            if batch.iter().any(|&(p, _)| p == pos) {
                continue;
            }
            let due = self
                .timers
                .get(&pos)
                .filter(|(at, _)| *at <= tick)
                .map(|&(_, id)| id);
            batch.push((pos, due));
        }
        batch
    }
}

#[derive(Serialize, Deserialize)]
struct Saved {
    world: Uuid,
    dimension: Dimension,
    pending: Vec<Pos>,
    timers: Vec<(Pos, u32, u64)>,
    #[serde(default)]
    comparators: Vec<(Pos, u8)>,
    #[serde(default)]
    dispenses: Vec<(Pos, u64)>,
}

#[derive(Default)]
pub(super) struct Queue {
    dimension: Dimension,
    pub(super) rules: OnceLock<Arc<Catalog>>,
    pending: Mutex<Pending>,
    processing: Arc<tokio::sync::Mutex<()>>,
    hoppers: Mutex<hopper::Index>,
    /// Output strength of every known comparator.
    levels: Mutex<HashMap<Pos, u8>>,
    /// Container records that comparators saw last.
    watched: Mutex<HashMap<Pos, Vec<Record>>>,
    /// Jukeboxes that play, with the tick their song ends.
    playing: Mutex<HashMap<Pos, u64>>,
    /// How many players look into each trapped chest.
    crowds: Mutex<HashMap<Pos, u8>>,
    /// How full the carts on detector rails are.
    carts: Mutex<HashMap<Pos, u8>>,
    /// What the item frames tell comparators.
    frames: Mutex<power::Frames>,
    detectors: Mutex<sources::Detectors>,
}

type Record = Option<Arc<[u8]>>;

impl Queue {
    pub(super) fn open(root: &Path, world: Uuid, dimension: Dimension) -> Result<Self> {
        let file = root.join(FILE);
        match fs::symlink_metadata(&file) {
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
                return Ok(Self {
                    dimension,
                    ..Default::default()
                });
            }
            Err(error) => return Err(error.into()),
            Ok(meta) if !meta.is_file() => return Err("invalid redstone tick file".into()),
            _ => {}
        }
        const LIMIT: u64 = 12 * 1024 * 1024;
        let mut bytes = Vec::new();
        fs::File::open(&file)?
            .take(LIMIT + 1)
            .read_to_end(&mut bytes)?;
        if bytes.len() as u64 > LIMIT {
            return Err("redstone tick file too large".into());
        }
        let saved: Saved = serde_json::from_slice(&bytes)?;
        if saved.world != world
            || saved.dimension != dimension
            || saved.pending.len() > MAX_PENDING
            || saved.timers.len() > MAX_PENDING
            || saved.comparators.len() > MAX_PENDING
            || saved.dispenses.len() > MAX_PENDING
        {
            return Err("invalid redstone queue identity or size".into());
        }
        let valid = |[x, y, z]: Pos| {
            x.unsigned_abs() <= 30_000_000
                && z.unsigned_abs() <= 30_000_000
                && dimension.contains_y(y)
        };
        let mut pending = Pending::default();
        for p in saved.pending {
            if !valid(p) {
                return Err("invalid redstone update position".into());
            }
            pending.push(p);
        }
        for (p, id, delay) in saved.timers {
            if !valid(p) || delay > 30 || pending.timers.contains_key(&p) {
                return Err("invalid redstone timer".into());
            }
            pending.schedule(p, id, delay);
        }
        for (p, delay) in saved.dispenses {
            if !valid(p) || delay > dispense::DELAY {
                return Err("invalid dispenser timer".into());
            }
            pending.dispenses.insert((delay, p));
        }
        if saved
            .comparators
            .iter()
            .any(|&(p, level)| !valid(p) || level > 15)
        {
            return Err("invalid comparator record".into());
        }
        Ok(Self {
            dimension,
            pending: Mutex::new(pending),
            levels: Mutex::new(saved.comparators.into_iter().collect()),
            ..Default::default()
        })
    }

    pub(super) fn bind(&self, rules: &Arc<Catalog>) {
        self.rules.get_or_init(|| Arc::clone(rules));
    }

    fn save(&self, root: &Path, world: Uuid, dimension: Dimension) -> Result<()> {
        let path = root.join(FILE);
        let comparators: Vec<_> = {
            let levels = self.levels.lock().map_err(|_| "comparators poisoned")?;
            levels.iter().map(|(&p, &level)| (p, level)).collect()
        };
        let saved = {
            let q = self.pending.lock().map_err(|_| "redstone queue poisoned")?;
            Saved {
                world,
                dimension,
                pending: q.ready.iter().copied().collect(),
                timers: q
                    .timers
                    .iter()
                    .map(|(&p, &(at, id))| (p, id, at.saturating_sub(q.now)))
                    .collect(),
                comparators,
                dispenses: q
                    .dispenses
                    .iter()
                    .map(|&(at, p)| (p, at.saturating_sub(q.now)))
                    .collect(),
            }
        };
        if saved.pending.is_empty()
            && saved.timers.is_empty()
            && saved.comparators.is_empty()
            && saved.dispenses.is_empty()
            && !path.try_exists()?
        {
            return Ok(());
        }
        let mut file = tempfile::NamedTempFile::new_in(root)?;
        serde_json::to_writer(&mut file, &saved)?;
        file.flush()?;
        file.as_file().sync_all()?;
        file.persist(path)?;
        #[cfg(unix)]
        fs::File::open(root)?.sync_all()?;
        Ok(())
    }

    // Called while publishing the chunk cache, never reads from disk.
    pub(super) fn changed(
        &self,
        cache: &mut ChunkCache,
        edits: impl IntoIterator<Item = Edit>,
    ) -> Result<()> {
        let Some(blocks) = self.rules.get() else {
            return Ok(());
        };
        let component = |id| {
            blocks
                .state(StateId(id))
                .ok()
                .and_then(|s| s.redstone_part())
        };
        let mut q = self.pending.lock().map_err(|_| "redstone queue poisoned")?;
        let edits: Vec<_> = edits
            .into_iter()
            .filter(|&(pos, old, new)| old != new && self.dimension.contains_y(pos[1]))
            .collect();
        // First of all: a change may start the timer of an observer edited with it.
        for &(pos, ..) in &edits {
            q.cancel(pos);
        }
        let sensed = |id| blocks.state(StateId(id)).is_ok_and(power::sensed);
        for (pos, old, new) in edits {
            for d in Direction::ALL {
                let p = step(pos, d);
                let (x, z) = column(p);
                let watching = cache.get(x, z).and_then(|chunk| block(&chunk, p));
                if let Some(id) = watching
                    && component(id) == Some(Part::Observer)
                    && let Ok(state) = blocks.state(StateId(id))
                    && state.redstone_facing() == Some(d.opposite())
                    && state.property("powered") == Some("false")
                {
                    q.schedule(p, id, 2);
                }
            }
            let part = component(new);
            let previous = component(old);
            if part == Some(Part::Hopper) || previous == Some(Part::Hopper) {
                self.hoppers
                    .lock()
                    .map_err(|_| "hopper index poisoned")?
                    .update(pos, part == Some(Part::Hopper));
            }
            if part == Some(Part::Daylight) || previous == Some(Part::Daylight) {
                self.detectors
                    .lock()
                    .map_err(|_| "detectors poisoned")?
                    .update(pos, part == Some(Part::Daylight));
            }
            if previous == Some(Part::Comparator) && part != previous {
                self.levels
                    .lock()
                    .map_err(|_| "comparators poisoned")?
                    .remove(&pos);
            }
            if part.is_some()
                || sensed(old)
                || sensed(new)
                || previous.is_some()
                || Direction::ALL.into_iter().any(|d| {
                    let p = step(pos, d);
                    let (x, z) = column(p);
                    match cache.get(x, z) {
                        Some(chunk) => block(&chunk, p).and_then(component).is_some(),
                        // A wall-mounted part can be just across an evicted
                        // seam. The worker will check for an existing neighbor.
                        None => {
                            (x, z) != column(pos)
                                && blocks.state(StateId(new)).is_ok_and(|s| s.is_air())
                        }
                    }
                })
            {
                q.push(pos);
            }
            if part == Some(Part::Shelf) && previous != part {
                q.schedule(pos, new, 1);
            }
            if matches!(
                part,
                Some(
                    Part::Button
                        | Part::Plate
                        | Part::Weighted
                        | Part::Detector
                        | Part::Observer
                        | Part::Lectern
                )
            ) && let Ok(state) = blocks.state(StateId(new))
                && (state.property("powered") == Some("true")
                    || state.property("power").is_some_and(|power| power != "0"))
            {
                q.schedule(pos, new, power::release_delay(state));
            }
        }
        Ok(())
    }
}

struct Batch<'a> {
    queue: &'a Queue,
    seeds: Vec<(Pos, Option<u32>)>,
}

impl Drop for Batch<'_> {
    fn drop(&mut self) {
        // Cancellation, storage conflicts and exhausted drop capacity all
        // re-read the affected cells instead of reusing stale after-images.
        if !self.seeds.is_empty() {
            let mut queue = self.queue.pending.lock().unwrap_or_else(|e| e.into_inner());
            for &(pos, _) in &self.seeds {
                queue.push(pos);
            }
        }
    }
}

impl World {
    pub(crate) async fn save_redstone_ticks(self: &Arc<Self>) -> Result<()> {
        let guard = Arc::clone(&self.redstone.processing).lock_owned().await;
        let world = Arc::clone(self);
        self.execute(move || {
            let _guard = guard;
            world
                .redstone
                .save(world.store.root(), world.store.uuid()?, world.dimension)
        })
        .await
    }

    fn circuit_columns(&self, (cx, cz): Key) -> Result<BTreeMap<Key, Arc<Chunk>>> {
        let mut chunks = BTreeMap::new();
        for x in cx - 1..=cx + 1 {
            for z in cz - 1..=cz + 1 {
                if let Some(chunk) = self.fluid_column(x, z)? {
                    chunks.insert((x, z), chunk);
                }
            }
        }
        Ok(chunks)
    }

    pub(crate) async fn tick_redstone(self: &Arc<Self>, state: &State, tick: u64) -> Result<()> {
        let Some(blocks) = self.redstone.rules.get() else {
            return Ok(());
        };
        let Ok(_processing) = self.redstone.processing.try_lock() else {
            return Ok(());
        };
        if tick.is_multiple_of(2) {
            self.press_plates(state, blocks).await?;
        }
        self.tick_music(blocks, tick)?;
        self.tick_detectors(blocks, tick).await?;
        self.watch_containers(blocks)?;
        // Work that does not fit stays queued for the next tick.
        let started = Instant::now();
        // On a slow disk only one batch fits, so the turns go on in the next tick.
        for turn in 0..MAX_BATCHES {
            let more = self
                .redstone_batch(state, blocks, tick, (tick + turn).is_multiple_of(2))
                .await?;
            if !more || started.elapsed() >= TICK_BUDGET || *state.shutdown.borrow() {
                break;
            }
        }
        self.tick_dispensers(state, tick).await
    }

    /// Remembers what the item frames say, and wakes the comparators of those
    /// that changed. A comparator reads a frame behind a solid block.
    pub(crate) fn read_frames(&self, now: power::Frames) -> Result<()> {
        let mut frames = self.redstone.frames.lock().map_err(|_| "frames poisoned")?;
        if *frames == now {
            return Ok(());
        }
        let places = frames.keys().chain(now.keys());
        let changed: BTreeSet<_> = places
            .filter(|place| frames.get(*place) != now.get(*place))
            .copied()
            .collect();
        *frames = now;
        drop(frames);
        let mut queue = self
            .redstone
            .pending
            .lock()
            .map_err(|_| "redstone queue poisoned")?;
        for (cell, facing) in changed {
            let back = Direction::from_id(facing).map(Direction::opposite);
            if let Some(back) = back.filter(|back| back.horizontal()) {
                queue.push(step(step(cell, back), back));
            }
        }
        Ok(())
    }

    /// Wakes the comparators whose container has a new record.
    fn watch_containers(&self, blocks: &Catalog) -> Result<()> {
        let positions: Vec<_> = {
            let levels = self
                .redstone
                .levels
                .lock()
                .map_err(|_| "comparators poisoned")?;
            levels.keys().copied().collect()
        };
        let mut watched = self
            .redstone
            .watched
            .lock()
            .map_err(|_| "comparators poisoned")?;
        if positions.is_empty() {
            watched.clear();
            return Ok(());
        }
        let loaded = self.chunk_index()?;
        let mut seen = HashMap::new();
        let mut changed = Vec::new();
        for pos in positions {
            let get = |p: Pos| {
                let id = block(loaded.get(&column(p))?, p)?;
                blocks.state(StateId(id)).ok()
            };
            let Some(state) = get(pos).filter(|s| s.redstone_part() == Some(Part::Comparator))
            else {
                continue;
            };
            let records: Vec<Record> = power::reads_container(pos, state, get)
                .into_iter()
                .map(|p| {
                    let [x, y, z] = [p[0].rem_euclid(16), p[1], p[2].rem_euclid(16)];
                    loaded
                        .get(&column(p))?
                        .shared_block_entity(x as u8, y, z as u8)
                        .cloned()
                })
                .collect();
            if records.is_empty() {
                continue;
            }
            let same = watched.get(&pos).is_some_and(|old| {
                old.len() == records.len()
                    && old.iter().zip(&records).all(|(a, b)| match (a, b) {
                        (Some(a), Some(b)) => Arc::ptr_eq(a, b),
                        (None, None) => true,
                        _ => false,
                    })
            });
            if !same {
                changed.push(pos);
            }
            seen.insert(pos, records);
        }
        *watched = seen;
        drop(watched);
        if !changed.is_empty() {
            let mut queue = self
                .redstone
                .pending
                .lock()
                .map_err(|_| "redstone queue poisoned")?;
            for pos in changed {
                queue.push(pos);
            }
        }
        Ok(())
    }

    /// Returns whether there was anything to do.
    async fn redstone_batch(
        self: &Arc<Self>,
        state: &State,
        blocks: &Arc<Catalog>,
        tick: u64,
        timers_first: bool,
    ) -> Result<bool> {
        let seeds = match self.redstone.pending.try_lock() {
            Ok(mut pending) => pending.take(tick, timers_first),
            Err(TryLockError::WouldBlock) => return Ok(false),
            Err(TryLockError::Poisoned(_)) => return Err("redstone queue poisoned".into()),
        };
        if seeds.is_empty() {
            return Ok(false);
        }
        let mut batch = Batch {
            queue: &self.redstone,
            seeds,
        };
        let work = batch.seeds.clone();
        let world = Arc::clone(self);
        let rules = Arc::clone(blocks);
        let items = state.items.clone();
        let plan = self
            .execute(move || {
                world.check_available()?;
                let center = column(work[0].0);
                let chunks = world.circuit_columns(center)?;
                let uuid = world.store.uuid()?;
                let levels = world
                    .redstone
                    .levels
                    .lock()
                    .map_err(|_| "comparators poisoned")?;
                let explosive = world
                    .players
                    .rules()
                    .enabled(super::rules::Rule::TntExplodes);
                let playing = world
                    .redstone
                    .playing
                    .lock()
                    .map_err(|_| "jukeboxes poisoned")?;
                let crowds = world
                    .redstone
                    .crowds
                    .lock()
                    .map_err(|_| "trapped chests poisoned")?;
                let carts = world.redstone.carts.lock().map_err(|_| "carts poisoned")?;
                let frames = world
                    .redstone
                    .frames
                    .lock()
                    .map_err(|_| "frames poisoned")?;
                let signals = power::Signals {
                    frames: &frames,
                    carts: &carts,
                    playing: &playing,
                    crowds: &crowds,
                    data: &world.data,
                    levels: &levels,
                    items: items.as_deref(),
                    world: uuid,
                    explosive,
                };
                power::solve(&rules, &chunks, center, world.dimension, &work, signals)
            })
            .await?;
        if !plan.edits.is_empty() {
            let mut drops = None;
            if !plan.detached.is_empty()
                && self.players.rules().enabled(super::rules::Rule::BlockDrops)
            {
                let items = state.items.as_ref().ok_or("missing item catalog")?;
                let mut lease = state
                    .drops_in(self.dimension)
                    .ok_or("missing item service")?
                    .reserve()
                    .await?;
                let mut writes = Vec::new();
                for (pos, id) in plan.detached {
                    let block = blocks.state(StateId(id))?;
                    if crate::decor::keeps_item(block.key())
                        && let (_, Some(record)) = self.block_record(pos).await?
                        && let Some(stack) = crate::decor::Decor::item(&record, items)
                    {
                        let key = DropKey::new(Uuid::new_v4());
                        let item = crate::item_drops::mined_record(key, stack, pos);
                        writes.push(lease.stage(key, item)?);
                        continue;
                    }
                    for stack in super::fluids::broken_stacks(blocks, items, block)? {
                        let key = DropKey::new(Uuid::new_v4());
                        writes.push(
                            lease.stage(key, crate::item_drops::mined_record(key, stack, pos))?,
                        );
                    }
                }
                drops = Some(BulkDrops {
                    lease,
                    writes,
                    spill: Some(Arc::clone(items)),
                    lossy: true,
                });
            }
            // Reserve after the item drops, in the order that players use.
            let mut ignition = None;
            if !plan.primed.is_empty() {
                let mut tnt = state
                    .tnt_in(self.dimension)
                    .ok_or("missing TNT service")?
                    .reserve_ignition()
                    .await?;
                if !tnt.has_room(plan.primed.len()) {
                    // The batch stays queued until some of the lit TNT explodes.
                    return Ok(false);
                }
                for pos in plan.primed {
                    tnt.stage(pos)?;
                }
                ignition = Some(tnt);
            }
            let mut noises: Vec<_> = plan
                .edits
                .iter()
                .filter_map(|&(at, old, new)| Noise::switched(blocks, at, [old, new], None))
                .collect();
            for (at, action) in plan.sounded {
                let bell = action[0] == 1;
                let name = if bell {
                    noises.push(Noise::sound(
                        "block.bell.use",
                        super::noise::BLOCK_SOUNDS,
                        at,
                        [2.0, 1.0],
                        None,
                    ));
                    "minecraft:bell"
                } else {
                    "minecraft:note_block"
                };
                let kind = self.data.block_type(name);
                noises.extend(kind.map(|kind| Noise::acted(at, kind, action)));
            }
            match self.edit_blocks_with_drops_if(plan.edits, drops).await {
                // The batch returns to the queue. Try again on the next tick.
                Err(error) if error.is::<BulkEditConflict>() => return Ok(false),
                result => {
                    result?;
                    if let Some(tnt) = ignition {
                        tnt.publish()?;
                    }
                    self.make_noise(&noises)?;
                }
            }
        }
        if !plan.settled.is_empty() {
            state.settle(self, plan.settled, false).await?;
        }
        if !plan.levels.is_empty() {
            self.redstone
                .levels
                .lock()
                .map_err(|_| "comparators poisoned")?
                .extend(plan.levels);
        }
        let mut queue = self
            .redstone
            .pending
            .lock()
            .map_err(|_| "redstone queue poisoned")?;
        for pos in plan.dispensed {
            if queue.dispenses.len() < MAX_PENDING {
                queue.dispenses.insert((tick + dispense::DELAY, pos));
            }
        }
        for &(pos, expected) in &batch.seeds {
            if expected.is_some()
                && !plan.deferred.contains(&pos)
                && queue
                    .timers
                    .get(&pos)
                    .is_some_and(|&(when, _)| when <= tick)
            {
                queue.cancel(pos);
            }
        }
        for (pos, transition) in plan.transitions {
            if let Some((expected, delay)) = transition {
                queue.schedule(pos, expected, delay);
            } else {
                queue.cancel(pos);
            }
        }
        for pos in plan.deferred {
            queue.push(pos);
        }
        batch.seeds.clear();
        Ok(true)
    }
}
