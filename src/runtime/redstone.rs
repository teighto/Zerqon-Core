//! A dimension owns its pending neighbor notifications and delayed transitions.
//! Only committed changes reach this queue. The solver works on a bounded
//! neighborhood and submits its read set to the normal guarded world commit.
use super::{BulkEditConflict, State, World, bulk::BulkDrops};
use crate::Result;
use serde::{Deserialize, Serialize};
use std::{
    collections::{BTreeMap, BTreeSet, HashMap, HashSet, VecDeque},
    fs,
    io::{Read, Write},
    path::Path,
    sync::{Arc, Mutex, OnceLock, TryLockError},
};
use uuid::Uuid;
use zerqon_blocks::{Catalog, Direction, Position, RedstonePart as Part, StateId};
use zerqon_world::{Chunk, ChunkCache, Dimension, DropKey};

mod hopper;
mod power;

type Pos = [i32; 3];
type Key = (i32, i32);
type Edit = (Pos, u32, u32);
const MAX_PENDING: usize = 131_072;
const MAX_SEEDS: usize = 64;
const MAX_VISITS: usize = 384;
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

    fn take(&mut self, tick: u64) -> Vec<(Pos, Option<u32>)> {
        self.now = tick;
        if self.ready.len() < MAX_PENDING {
            self.saturated = false;
        }
        let mut batch = Vec::new();
        // Expiring buttons and repeater edges take priority over a large
        // unrelated /fill. Only inspect a bounded prefix of the timer queue.
        let Some(first) = self
            .due
            .first()
            .filter(|(at, _)| *at <= tick)
            .map(|&(_, p)| p)
            .or_else(|| self.ready.front().copied())
        else {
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
}

#[derive(Default)]
pub(super) struct Queue {
    dimension: Dimension,
    rules: OnceLock<Arc<Catalog>>,
    pending: Mutex<Pending>,
    processing: Arc<tokio::sync::Mutex<()>>,
    hoppers: Mutex<hopper::Index>,
}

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
        Ok(Self {
            dimension,
            pending: Mutex::new(pending),
            ..Default::default()
        })
    }

    pub(super) fn bind(&self, rules: &Arc<Catalog>) {
        self.rules.get_or_init(|| Arc::clone(rules));
    }

    fn save(&self, root: &Path, world: Uuid, dimension: Dimension) -> Result<()> {
        let path = root.join(FILE);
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
            }
        };
        if saved.pending.is_empty() && saved.timers.is_empty() && !path.try_exists()? {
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
        for (pos, old, new) in edits {
            if old == new || !self.dimension.contains_y(pos[1]) {
                continue;
            }
            q.cancel(pos);
            let part = component(new);
            let previous = component(old);
            if part == Some(Part::Hopper) || previous == Some(Part::Hopper) {
                self.hoppers
                    .lock()
                    .map_err(|_| "hopper index poisoned")?
                    .update(pos, part == Some(Part::Hopper));
            }
            if part.is_some()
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
            if part == Some(Part::Button)
                && let Ok(state) = blocks.state(StateId(new))
                && state.property("powered") == Some("true")
            {
                q.schedule(pos, new, power::button_delay(state));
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
        let seeds = match self.redstone.pending.try_lock() {
            Ok(mut pending) => pending.take(tick),
            Err(TryLockError::WouldBlock) => return Ok(()),
            Err(TryLockError::Poisoned(_)) => return Err("redstone queue poisoned".into()),
        };
        if seeds.is_empty() {
            return Ok(());
        }
        let mut batch = Batch {
            queue: &self.redstone,
            seeds,
        };
        let work = batch.seeds.clone();
        let world = Arc::clone(self);
        let rules = Arc::clone(blocks);
        let plan = self
            .execute(move || {
                world.check_available()?;
                let center = column(work[0].0);
                let chunks = world.circuit_columns(center)?;
                power::solve(&rules, &chunks, center, world.dimension, &work)
            })
            .await?;
        if !plan.edits.is_empty() {
            let mut drops = None;
            if !plan.detached.is_empty() {
                let items = state.items.as_ref().ok_or("missing item catalog")?;
                let mut lease = state
                    .drops_in(self.dimension)
                    .ok_or("missing item service")?
                    .reserve()
                    .await?;
                let mut writes = Vec::new();
                for (pos, item) in plan.detached {
                    let name = &blocks.item(item)?.key;
                    let stack = zerqon_inventory::ItemStack::new(
                        items.item_id(name).ok_or("unknown circuit item")?,
                        1,
                        Default::default(),
                    )?;
                    let key = DropKey::new(Uuid::new_v4());
                    writes
                        .push(lease.stage(key, crate::item_drops::mined_record(key, stack, pos))?);
                }
                drops = Some(BulkDrops { lease, writes });
            }
            match self.edit_blocks_with_drops_if(plan.edits, drops).await {
                Err(error) if error.is::<BulkEditConflict>() => return Ok(()),
                result => {
                    result?;
                }
            }
        }
        let mut queue = self
            .redstone
            .pending
            .lock()
            .map_err(|_| "redstone queue poisoned")?;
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
        Ok(())
    }
}
