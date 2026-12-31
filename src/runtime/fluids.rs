//! Re-evaluate only cells affected by committed edits. Each wave reads a
//! stable neighborhood and publishes its results through the normal guarded
//! block transaction, including collision changes, lighting and client updates.
use super::rules::Rule;
use super::{BulkEditConflict, GameData, Generator, World, validate_chunk};
use crate::Result;
use serde::{Deserialize, Serialize};
use std::{
    collections::{BTreeMap, BTreeSet, HashMap, VecDeque},
    fs,
    io::{Read, Write},
    path::Path,
    sync::{Arc, Mutex},
};
use uuid::Uuid;
use zerqon_blocks::{Catalog, StateId};
use zerqon_world::{Chunk, ChunkCache, Dimension, MIN_Y, WORLD_HEIGHT};

type Pos = [i32; 3];
type Column = (i32, i32);
type SectionBits = [u128; 32];
type Edits = BTreeMap<Pos, (u32, u32)>;
// At most two drops per cell (mature crops), plus 16 changed chunks, must
// fit a single world transaction with up to 512 records.
const BUDGET: usize = 192;
const MAX_SECTIONS: usize = 4096;
const SNAPSHOT: &str = "fluid-ticks.json";
const MAX_BYTES: u64 = 12 * 1024 * 1024;
const SIDES: [Pos; 4] = [[-1, 0, 0], [1, 0, 0], [0, 0, -1], [0, 0, 1]];
const UP: Pos = [0, 1, 0];
const DOWN: Pos = [0, -1, 0];

fn offset(p: Pos, d: Pos) -> Pos {
    std::array::from_fn(|i| p[i] + d[i])
}

fn valid([x, y, z]: Pos) -> bool {
    x.unsigned_abs() <= 30_000_000
        && z.unsigned_abs() <= 30_000_000
        && (MIN_Y..MIN_Y + WORLD_HEIGHT as i32).contains(&y)
}

fn column([x, _, z]: Pos) -> Column {
    (x.div_euclid(16), z.div_euclid(16))
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Kind {
    Water,
    Lava,
}

impl Kind {
    fn delay(self, dimension: Dimension) -> u64 {
        match self {
            Self::Water => 5,
            Self::Lava if dimension == Dimension::Nether => 10,
            Self::Lava => 30,
        }
    }

    fn drop_off(self, dimension: Dimension) -> u8 {
        if self == Self::Lava && dimension != Dimension::Nether {
            2
        } else {
            1
        }
    }
}

// One bit per position, even for a large /fill. The FIFO rotates partially
// processed sections so that a busy waterfall cannot starve the next one.
#[derive(Default)]
struct Schedule {
    order: VecDeque<Pos>,
    sections: HashMap<Pos, Box<SectionBits>>,
    saturated: bool,
}

impl Schedule {
    fn push(&mut self, pos: Pos) {
        if !valid(pos) {
            return;
        }
        let key = pos.map(|v| v.div_euclid(16));
        if self.sections.len() >= MAX_SECTIONS && !self.sections.contains_key(&key) {
            if !self.saturated {
                tracing::warn!(
                    MAX_SECTIONS,
                    "Fluid queue full, new sections will need another block update"
                );
                self.saturated = true;
            }
            return;
        }
        let bits = self.sections.entry(key).or_insert_with(|| {
            self.order.push_back(key);
            Box::new([0; 32])
        });
        let [x, y, z] = pos.map(|v| v.rem_euclid(16) as usize);
        let index = y * 256 + z * 16 + x;
        bits[index / 128] |= 1 << (index % 128);
    }

    fn wake(&mut self, pos: Pos) {
        self.push(pos);
        for dir in SIDES.into_iter().chain([UP, DOWN]) {
            self.push(offset(pos, dir));
        }
        // A changed floor can redirect the current immediately above it.
        for dir in SIDES {
            self.push(offset(offset(pos, UP), dir));
        }
    }

    fn take(&mut self) -> Vec<Pos> {
        let mut batch = Vec::new();
        let mut columns = BTreeSet::new();
        for _ in 0..self.order.len() {
            let key = self.order[0];
            // A one-cell halo covers the four neighbors and their floors.
            let [cx, _, cz] = key;
            for dx in -1..=1 {
                for dz in -1..=1 {
                    columns.insert((cx + dx, cz + dz));
                }
            }
            if columns.len() > super::bulk::MAX_EDIT_CHUNKS {
                break;
            }
            self.order.pop_front();
            let mut bits = self.sections.remove(&key).expect("queued section");
            for (i, word) in bits.iter_mut().enumerate() {
                while *word != 0 && batch.len() < BUDGET {
                    let index = i * 128 + word.trailing_zeros() as usize;
                    *word &= *word - 1;
                    let local = [index % 16, index / 256, index / 16 % 16];
                    batch.push(std::array::from_fn(|i| key[i] * 16 + local[i] as i32));
                }
                if batch.len() == BUDGET {
                    break;
                }
            }
            if bits.iter().any(|&v| v != 0) {
                self.order.push_back(key);
                self.sections.insert(key, bits);
            }
            if batch.len() == BUDGET {
                break;
            }
        }
        if self.sections.len() < MAX_SECTIONS {
            self.saturated = false;
        }
        batch
    }

    fn snapshot(&self) -> Vec<(Pos, SectionBits)> {
        self.order
            .iter()
            .map(|pos| (*pos, *self.sections[pos]))
            .collect()
    }

    fn restore(saved: Vec<(Pos, SectionBits)>) -> Result<Self> {
        if saved.len() > MAX_SECTIONS {
            return Err("fluid snapshot exceeds the section limit".into());
        }
        let mut schedule = Self::default();
        for (key, bits) in saved {
            if !valid(key.map(|v| v.saturating_mul(16)))
                || bits.iter().all(|&word| word == 0)
                || schedule.sections.insert(key, Box::new(bits)).is_some()
            {
                return Err("invalid or duplicate fluid tick section".into());
            }
            schedule.order.push_back(key);
        }
        Ok(schedule)
    }
}

#[derive(Serialize, Deserialize)]
struct Saved {
    world: Uuid,
    dimension: Dimension,
    water: Vec<(Pos, SectionBits)>,
    lava: Vec<(Pos, SectionBits)>,
}

#[derive(Default)]
struct Pending {
    water: Schedule,
    lava: Schedule,
}

impl Pending {
    fn for_kind(&mut self, kind: Kind) -> &mut Schedule {
        match kind {
            Kind::Water => &mut self.water,
            Kind::Lava => &mut self.lava,
        }
    }
}

#[derive(Default)]
pub(super) struct Queue {
    pending: Mutex<Pending>,
    // A snapshot must include either the current batch or its committed
    // successors, never the temporary gap between dequeue and publication.
    processing: Arc<tokio::sync::Mutex<()>>,
}

impl Queue {
    pub(super) fn open(root: &Path, world: Uuid, dimension: Dimension) -> Result<Self> {
        let file = match fs::File::open(root.join(SNAPSHOT)) {
            Ok(file) => file,
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
                return Ok(Self::default());
            }
            Err(error) => return Err(error.into()),
        };
        let mut bytes = Vec::new();
        file.take(MAX_BYTES + 1).read_to_end(&mut bytes)?;
        if bytes.len() as u64 > MAX_BYTES {
            return Err("fluid tick snapshot too large".into());
        }
        let saved: Saved = serde_json::from_slice(&bytes)?;
        if saved.world != world || saved.dimension != dimension {
            return Err("fluid ticks belong to another world or dimension".into());
        }
        Ok(Self {
            pending: Mutex::new(Pending {
                water: Schedule::restore(saved.water)?,
                lava: Schedule::restore(saved.lava)?,
            }),
            ..Default::default()
        })
    }

    fn save(&self, root: &Path, world: Uuid, dimension: Dimension) -> Result<()> {
        let saved = {
            let pending = self.pending.lock().map_err(|_| "fluid queue poisoned")?;
            Saved {
                world,
                dimension,
                water: pending.water.snapshot(),
                lava: pending.lava.snapshot(),
            }
        };
        let path = root.join(SNAPSHOT);
        if saved.water.is_empty() && saved.lava.is_empty() && !path.try_exists()? {
            return Ok(());
        }
        let mut tmp = tempfile::NamedTempFile::new_in(root)?;
        serde_json::to_writer(&mut tmp, &saved)?;
        tmp.flush()?;
        tmp.as_file().sync_all()?;
        tmp.persist(path)?;
        #[cfg(unix)]
        fs::File::open(root)?.sync_all()?;
        Ok(())
    }

    // Called after the edited chunks are committed and visible in the cache.
    // No disk reads here. Unknown neighbors at a seam are checked by a worker.
    pub(super) fn changed(
        &self,
        data: &GameData,
        cache: &mut ChunkCache,
        edits: impl IntoIterator<Item = (Pos, u32)>,
    ) -> Result<()> {
        let lava = data.default_block_state("minecraft:lava");
        let mut pending = self.pending.lock().map_err(|_| "fluid queue poisoned")?;
        for (p, state) in edits {
            // Most edits in a wave are flowing water. Its own wake-up already
            // checks every adjacent lava cell, so no cache probes are needed.
            if data.has_fluid(state) && !lava.is_some_and(|start| state.wrapping_sub(start) < 16) {
                pending.water.wake(p);
                continue;
            }
            let mut water = false;
            let mut molten = false;
            let mut observe = |s: u32| {
                if data.has_fluid(s) {
                    // The pinned 26.3 registry has 16 contiguous lava levels.
                    if lava.is_some_and(|start| s.wrapping_sub(start) < 16) {
                        molten = true
                    } else {
                        water = true
                    }
                }
            };
            observe(state);
            let mut seam = false;
            for d in SIDES.into_iter().chain([UP, DOWN]) {
                let q @ [x, y, z] = offset(p, d);
                if !valid(q) {
                    continue;
                }
                let (cx, cz) = column(q);
                if let Some(chunk) = cache.get(cx, cz) {
                    if let Some(s) =
                        chunk.get_block(x.rem_euclid(16) as u8, y, z.rem_euclid(16) as u8)
                    {
                        observe(s);
                    }
                } else {
                    seam = true;
                }
            }
            if water || seam {
                pending.water.wake(p);
            }
            if molten || seam {
                pending.lava.wake(p);
            }
        }
        Ok(())
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Cell {
    Open,
    Solid,
    WetBlock,
    Liquid(Kind, u8),
    Missing,
}

/// What a block without its own support, or in the way of water or a piston, leaves.
pub(super) fn broken_stacks(
    blocks: &Catalog,
    items: &zerqon_inventory::ItemCatalog,
    block: zerqon_blocks::State<'_>,
) -> Result<Vec<zerqon_inventory::ItemStack>> {
    // A shulker box falls together with its items, see `BulkDrops::spill`.
    if crate::menus::storage_kind(block.key()) == Some(crate::menus::SHULKER_BOX) {
        return Ok(Vec::new());
    }
    let cause = crate::loot::Cause {
        items,
        block: Some(block),
        beside: &|_| None,
        tool: &None,
        explosion: None,
        by_entity: false,
        scene: Default::default(),
    };
    crate::loot::block_drops(blocks, &cause, &mut crate::loot::Dice::random())
}

pub(super) fn washable(key: &str) -> bool {
    matches!(
        key,
        "minecraft:torch"
            | "minecraft:wall_torch"
            | "minecraft:copper_torch"
            | "minecraft:copper_wall_torch"
            | "minecraft:soul_torch"
            | "minecraft:soul_wall_torch"
            | "minecraft:redstone_torch"
            | "minecraft:redstone_wall_torch"
            | "minecraft:redstone_wire"
            | "minecraft:repeater"
            | "minecraft:comparator"
            | "minecraft:short_grass"
            | "minecraft:fern"
            | "minecraft:dead_bush"
            | "minecraft:poppy"
            | "minecraft:dandelion"
            | "minecraft:blue_orchid"
            | "minecraft:allium"
            | "minecraft:azure_bluet"
            | "minecraft:oxeye_daisy"
            | "minecraft:cornflower"
            | "minecraft:lily_of_the_valley"
            | "minecraft:wither_rose"
            | "minecraft:brown_mushroom"
            | "minecraft:red_mushroom"
    ) || key.ends_with("_sapling")
        || key.ends_with("_tulip")
        || key.ends_with("_carpet")
        || zerqon_blocks::Crop::from_block(key).is_some()
}

async fn washed_drops(
    state: &super::State,
    dimension: Dimension,
    blocks: &Catalog,
    edits: &[(Pos, u32, u32)],
) -> Result<Option<super::bulk::BulkDrops>> {
    let mut batch: Option<super::bulk::BulkDrops> = None;
    for &(pos, old, new) in edits {
        if old == new {
            continue;
        }
        let block = blocks.state(StateId(old))?;
        if !washable(block.key()) || blocks.state(StateId(new))?.key() != "minecraft:water" {
            continue;
        }
        if !state.players.rules.enabled(super::rules::Rule::BlockDrops) {
            continue;
        }
        let items = state.items.as_ref().ok_or("missing item catalog")?;
        for stack in broken_stacks(blocks, items, block)? {
            if batch.is_none() {
                batch = Some(super::bulk::BulkDrops {
                    lease: state
                        .drops_in(dimension)
                        .ok_or("item drops unavailable")?
                        .reserve()
                        .await?,
                    writes: Vec::new(),
                    spill: None,
                    lossy: true,
                });
            }
            let batch = batch.as_mut().expect("reserved item drops");
            let key = zerqon_world::DropKey::new(Uuid::new_v4());
            batch.writes.push(
                batch
                    .lease
                    .stage(key, crate::item_drops::mined_record(key, stack, pos))?,
            );
        }
    }
    Ok(batch)
}

impl Cell {
    fn water(self) -> bool {
        matches!(self, Self::WetBlock | Self::Liquid(Kind::Water, _))
    }

    fn receives(self, kind: Kind) -> bool {
        self == Self::Open || matches!(self, Self::Liquid(k, level) if k == kind && level != 0)
    }
}

struct Wave<'a> {
    blocks: &'a Catalog,
    chunks: &'a BTreeMap<Column, Arc<Chunk>>,
    dimension: Dimension,
    /// Whether two sources of water, or of lava, make a third.
    renews: [bool; 2],
    edits: Edits,
}

impl Wave<'_> {
    // All reads, including floors and supports, are guarded in edit_blocks_if.
    // Reads always see the previous wave, never a neighbor just scheduled here.
    fn cell(&mut self, pos @ [x, y, z]: Pos) -> Cell {
        if !valid(pos) {
            return Cell::Missing;
        }
        let Some(chunk) = self.chunks.get(&column(pos)) else {
            return Cell::Missing;
        };
        let (x, z) = (x.rem_euclid(16) as u8, z.rem_euclid(16) as u8);
        let Some(id) = chunk.get_block(x, y, z) else {
            return Cell::Missing;
        };
        self.edits.entry(pos).or_insert((id, id));
        let Ok(state) = self.blocks.state(StateId(id)) else {
            return Cell::Missing;
        };
        if state.has_block_entity() || chunk.block_entity(x, y, z).is_some() {
            return Cell::Solid;
        }
        match state.key() {
            "minecraft:water" | "minecraft:lava" => {
                let kind = if state.key() == "minecraft:water" {
                    Kind::Water
                } else {
                    Kind::Lava
                };
                let Some(level) = state.property("level").and_then(|v| v.parse::<u8>().ok()) else {
                    return Cell::Missing;
                };
                Cell::Liquid(kind, level)
            }
            "minecraft:fire" | "minecraft:soul_fire" => Cell::Open,
            _ if state.is_air() || washable(state.key()) => Cell::Open,
            _ if state.has_fluid() => Cell::WetBlock,
            _ => Cell::Solid,
        }
    }

    fn replacement(&mut self, pos: Pos, kind: Kind) -> Result<Option<StateId>> {
        use Cell::{Liquid, Missing, Solid, WetBlock};
        use Kind::{Lava, Water};
        let current = self.cell(pos);
        if matches!(current, Missing | Solid | WetBlock) {
            return Ok(None);
        }
        let above = self.cell(offset(pos, UP));
        let sides = SIDES.map(|d| self.cell(offset(pos, d)));
        // Water on top of or beside lava cools the lava. Lava pouring down
        // onto a water block solidifies the block below the lava instead.
        if let Liquid(Lava, level) = current
            && (above.water() || sides.iter().copied().any(Cell::water))
        {
            let key = if level == 0 {
                "minecraft:obsidian"
            } else {
                "minecraft:cobblestone"
            };
            return Ok(Some(self.blocks.resolve(key, &BTreeMap::new())?));
        }
        if matches!(current, Liquid(Water, _)) && matches!(above, Liquid(Lava, _)) {
            return Ok(Some(
                self.blocks.resolve("minecraft:stone", &BTreeMap::new())?,
            ));
        }
        if !current.receives(kind) {
            return Ok(None);
        }
        let sources = sides.iter().filter(|s| **s == Liquid(kind, 0)).count();
        let renews = self.renews[usize::from(kind == Lava)];
        let floor = self.cell(offset(pos, DOWN));
        let next = if renews
            && sources >= 2
            && (floor == Solid || floor == Liquid(kind, 0) || kind == Water && floor == WetBlock)
        {
            0 // two supported sources replenish a source
        } else if matches!(above, Liquid(k, _) if k == kind) {
            8 // falling
        } else {
            let mut best = 8;
            for (dir, neighbor) in SIDES.into_iter().zip(sides) {
                let Liquid(k, level) = neighbor else { continue };
                if k != kind {
                    continue;
                }
                let floor = self.cell(offset(offset(pos, dir), DOWN));
                if floor.receives(kind) || matches!(floor, Missing) {
                    continue; // the current is still falling
                }
                let depth = if level >= 8 { 0 } else { level };
                best = best.min(depth + kind.drop_off(self.dimension));
            }
            if best >= 8 {
                // Every horizontal step loses strength, so a detached flow
                // cannot keep its neighbors alive indefinitely.
                return Ok(matches!(current, Liquid(_, _)).then(|| self.blocks.air()));
            }
            best
        };
        if current == Liquid(kind, next) {
            return Ok(None);
        }
        let name = match kind {
            Water => "minecraft:water",
            Lava => "minecraft:lava",
        };
        let base = self.blocks.resolve(name, &BTreeMap::new())?;
        Ok(Some(self.blocks.with_properties(
            base,
            [("level", next.to_string().as_str())],
        )?))
    }

    fn plan(mut self, work: &[Pos], kind: Kind) -> Result<Vec<(Pos, u32, u32)>> {
        let mut changed = false;
        for &pos in work {
            if let Some(new) = self.replacement(pos, kind)? {
                self.edits.get_mut(&pos).expect("replacement was read").1 = new.0;
                changed = true;
            }
        }
        if !changed {
            return Ok(vec![]);
        }
        Ok(self
            .edits
            .into_iter()
            .map(|(pos, (old, new))| (pos, old, new))
            .collect())
    }
}

// Put work back if the caller is cancelled, the transaction conflicts with
// a player edit or a worker cannot run. A repeated evaluation is harmless.
struct Batch<'a> {
    queue: &'a Queue,
    kind: Kind,
    cells: Vec<Pos>,
}

impl Drop for Batch<'_> {
    fn drop(&mut self) {
        if !self.cells.is_empty() {
            let mut pending = self.queue.pending.lock().unwrap_or_else(|e| e.into_inner());
            for &p in &self.cells {
                pending.for_kind(self.kind).push(p);
            }
        }
    }
}

impl World {
    // Simulation may revisit evicted columns, but must never drive unbounded
    // procedural terrain generation. Flat worlds have no stored base chunks.
    pub(super) fn fluid_column(&self, x: i32, z: i32) -> Result<Option<Arc<Chunk>>> {
        if let Some(chunk) = self
            .cache
            .lock()
            .map_err(|_| "chunk cache poisoned")?
            .get(x, z)
        {
            return Ok(Some(chunk));
        }
        match self.store.load(x, z) {
            Ok(Some(chunk)) => {
                validate_chunk(&chunk, &self.data)?;
                Ok(Some(Arc::new(chunk)))
            }
            Ok(None) if matches!(self.generator, Generator::Flat) && !self.existing_only() => {
                Ok(Some(Arc::new(self.generate(x, z))))
            }
            Ok(None) | Err(zerqon_world::WorldError::MissingImportedChunk { .. }) => Ok(None),
            Err(error) => Err(error.into()),
        }
    }

    pub(crate) async fn save_fluid_ticks(self: &Arc<Self>) -> Result<()> {
        let processing = Arc::clone(&self.fluids.processing).lock_owned().await;
        let world = Arc::clone(self);
        self.execute(move || {
            let _processing = processing;
            world
                .fluids
                .save(world.store.root(), world.store.uuid()?, world.dimension)
        })
        .await
    }

    pub(crate) async fn tick_fluids(
        self: &Arc<Self>,
        state: &super::State,
        tick: u64,
    ) -> Result<()> {
        let Some(catalog) = &state.blocks else {
            return Ok(());
        };
        if !tick.is_multiple_of(5) {
            return Ok(());
        }
        let Ok(_processing) = self.fluids.processing.try_lock() else {
            return Ok(());
        };
        for kind in [Kind::Water, Kind::Lava] {
            if !tick.is_multiple_of(kind.delay(self.dimension)) {
                continue;
            }
            // A large bulk edit may still be enqueueing its first wave.
            // Leave it for the next tick rather than blocking a Tokio worker.
            let cells = match self.fluids.pending.try_lock() {
                Ok(mut pending) => pending.for_kind(kind).take(),
                Err(std::sync::TryLockError::WouldBlock) => continue,
                Err(std::sync::TryLockError::Poisoned(_)) => {
                    return Err("fluid queue poisoned".into());
                }
            };
            if cells.is_empty() {
                continue;
            }
            let mut batch = Batch {
                queue: &self.fluids,
                kind,
                cells,
            };
            let world = Arc::clone(self);
            let blocks = Arc::clone(catalog);
            let work = batch.cells.clone();
            let edits = self
                .execute(move || {
                    world.check_available()?;
                    let mut keys = BTreeSet::new();
                    for &pos in &work {
                        for dir in SIDES.into_iter().chain([[0; 3]]) {
                            let cell = offset(pos, dir);
                            if valid(cell) {
                                keys.insert(column(cell));
                            }
                        }
                    }
                    let mut chunks = BTreeMap::new();
                    for (x, z) in keys {
                        if let Some(chunk) = world.fluid_column(x, z)? {
                            chunks.insert((x, z), chunk);
                        }
                    }
                    Wave {
                        blocks: &blocks,
                        chunks: &chunks,
                        dimension: world.dimension,
                        renews: [Rule::WaterSource, Rule::LavaSource]
                            .map(|rule| world.players.rules().enabled(rule)),
                        edits: Edits::new(),
                    }
                    .plan(&work, kind)
                })
                .await?;
            if !edits.is_empty() {
                let drops = washed_drops(state, self.dimension, catalog, &edits).await?;
                match self.edit_blocks_with_drops_if(edits, drops).await {
                    Err(error) if error.downcast_ref::<BulkEditConflict>().is_some() => continue,
                    other => {
                        other?;
                    }
                }
            }
            batch.cells.clear();
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests;
