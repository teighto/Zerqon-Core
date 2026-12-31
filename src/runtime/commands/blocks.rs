//! /setblock, /fill and /clone, and the block conditions of /execute.
use super::{
    select::{Frame, block_place, namespaced},
    *,
};
use crate::runtime::bulk::{BulkDrops, MAX_EDIT_BLOCKS, MAX_EDIT_CHUNKS, MAX_READ_CHUNKS};
use crate::runtime::rules::{Rule, Rules};
use std::collections::BTreeMap;
use uuid::Uuid;
use zerqon_blocks::StateId;
use zerqon_inventory::ItemStack;

type Pos = [i32; 3];

/// The most blocks that one command changes, as in vanilla.
/// The game rule cannot ask for more than the server can do in one go.
pub(super) const LIMIT: i32 = 1_048_576;
pub(super) const NOT_LOADED: &str = "That position is not in the world";

/// `stone`, `chest[facing=north]` or `#minecraft:logs`.
pub(super) struct BlockTest {
    names: HashSet<String>,
    properties: Vec<(String, String)>,
}

impl BlockTest {
    pub(super) fn holds(&self, blocks: &zerqon_blocks::Catalog, state: u32) -> bool {
        blocks.state(StateId(state)).is_ok_and(|block| {
            self.names.contains(block.key())
                && self
                    .properties
                    .iter()
                    .all(|(name, value)| block.property(name) == Some(value))
        })
    }
}

/// The lowest and the highest corner.
pub(super) fn area(frame: &Frame, args: &[String], rules: &Rules) -> Result<(Pos, Pos)> {
    if args.len() != 6 {
        return Err("Incomplete (expected 2 positions)".into());
    }
    let (a, b) = (
        block_place(frame, &args[..3])?,
        block_place(frame, &args[3..])?,
    );
    let min = [0, 1, 2].map(|axis| a[axis].min(b[axis]));
    let max = [0, 1, 2].map(|axis| a[axis].max(b[axis]));
    let volume = fill_volume(min, max);
    let most = rules.get(Rule::BlockLimit).min(LIMIT);
    if volume > most.unsigned_abs().into() {
        return Err(format!(
            "Too many blocks in the specified area (maximum {most}, specified {volume})"
        )
        .into());
    }
    if !frame.dimension.contains_y(min[1]) || !frame.dimension.contains_y(max[1]) {
        return Err(NOT_LOADED.into());
    }
    Ok((min, max))
}

fn cells(min: Pos, max: Pos) -> impl Iterator<Item = Pos> {
    (min[1]..=max[1]).flat_map(move |y| {
        (min[2]..=max[2]).flat_map(move |z| (min[0]..=max[0]).map(move |x| [x, y, z]))
    })
}

fn column([x, _, z]: Pos) -> (i32, i32) {
    (x.div_euclid(16), z.div_euclid(16))
}

/// Splits the work into parts of at most so many chunks and blocks.
pub(in crate::runtime) fn parts<T>(
    work: impl IntoIterator<Item = T>,
    position: impl Fn(&T) -> Pos,
    chunks: usize,
) -> Vec<Vec<T>> {
    let mut columns: BTreeMap<(i32, i32), Vec<T>> = BTreeMap::new();
    for item in work {
        columns
            .entry(column(position(&item)))
            .or_default()
            .push(item);
    }
    let mut out = Vec::new();
    let mut part = Vec::new();
    let mut count = 0;
    for column in columns.into_values() {
        let mut left = column;
        while !left.is_empty() {
            let rest = left.split_off(left.len().min(MAX_EDIT_BLOCKS));
            if count == chunks || part.len() + left.len() > MAX_EDIT_BLOCKS {
                out.push(std::mem::take(&mut part));
                count = 0;
            }
            part.append(&mut left);
            count += 1;
            left = rest;
        }
    }
    if !part.is_empty() {
        out.push(part);
    }
    out
}

impl World {
    /// Like `edit_blocks`, for any number of chunks. Each part is saved on its own.
    pub(in crate::runtime) async fn edit_many(
        &self,
        edits: impl IntoIterator<Item = (Pos, u32)>,
    ) -> Result<usize> {
        let mut changed = 0;
        for part in parts(edits, |edit| edit.0, MAX_EDIT_CHUNKS) {
            changed += self.edit_blocks(part).await?;
        }
        Ok(changed)
    }

    pub(super) async fn read_many(
        &self,
        positions: impl IntoIterator<Item = Pos>,
    ) -> Result<HashMap<Pos, u32>> {
        let mut found = HashMap::new();
        for part in parts(positions, |at| *at, MAX_READ_CHUNKS) {
            let states = self.read_blocks(part.clone()).await?;
            found.extend(part.into_iter().zip(states));
        }
        Ok(found)
    }
}

/// How `/clone` treats what is already there and what it copies.
#[derive(Clone, Copy, PartialEq)]
enum Copying {
    Normal,
    Force,
    Move,
}

impl State {
    pub(super) fn block_test(&self, text: &str) -> Result<BlockTest> {
        if text.contains('{') {
            return Err("This server cannot compare the data of blocks yet".into());
        }
        let blocks = self.blocks.as_ref().ok_or("Blocks are unavailable")?;
        let (name, properties) = match text.split_once('[') {
            Some((name, rest)) => (name, rest.strip_suffix(']').ok_or("Expected closing ]")?),
            None => (text, ""),
        };
        let mut pairs = Vec::new();
        for pair in properties.split(',').filter(|pair| !pair.trim().is_empty()) {
            let (key, value) = pair.split_once('=').ok_or("Expected value for property")?;
            pairs.push((key.trim().to_owned(), value.trim().to_owned()));
        }
        let names: HashSet<String> = if let Some(tag) = name.strip_prefix('#') {
            let tag = namespaced(tag);
            let data = self.data.as_ref().ok_or("Tags are unavailable")?;
            data.block_tag(&tag)
                .ok_or_else(|| format!("Unknown block tag '{tag}'"))?
                .clone()
        } else {
            let name = namespaced(name);
            let known = blocks
                .resolve(&name, &BTreeMap::new())
                .map_err(|_| format!("Unknown block type '{name}'"))?;
            let block = blocks.state(known)?;
            if let Some((key, _)) = pairs.iter().find(|(key, _)| block.property(key).is_none()) {
                return Err(format!("Block {name} does not have property '{key}'").into());
            }
            HashSet::from([name])
        };
        Ok(BlockTest {
            names,
            properties: pairs,
        })
    }

    /// Breaks blocks as a tool would and puts others in their place.
    async fn destroy_blocks(
        &self,
        world: &Arc<World>,
        edits: Vec<(Pos, u32, u32)>,
    ) -> Result<usize> {
        self.destroy_like(world, edits, None).await
    }

    /// Something that flies breaks blocks of one kind, which leave what another
    /// state of them would.
    pub(in crate::runtime) async fn destroy_as(
        &self,
        world: &Arc<World>,
        edits: Vec<(Pos, u32, u32)>,
        state: u32,
    ) -> Result<usize> {
        self.destroy_like(world, edits, Some(state)).await
    }

    async fn destroy_like(
        &self,
        world: &Arc<World>,
        edits: Vec<(Pos, u32, u32)>,
        like: Option<u32>,
    ) -> Result<usize> {
        let blocks = self.blocks.as_ref().ok_or("Blocks are unavailable")?;
        let items = self.items.as_ref().ok_or("Items are unavailable")?;
        let mut changed = 0;
        for part in parts(edits, |edit| edit.0, MAX_EDIT_CHUNKS) {
            let mut fallen = Vec::new();
            let mut kept = BTreeMap::new();
            for &(at, old, _) in &part {
                if crate::decor::keeps_item(blocks.state(StateId(old))?.key())
                    && let (_, Some(record)) = world.block_record(at).await?
                    && let Some(stack) = crate::decor::Decor::item(&record, items)
                {
                    kept.insert(at, stack);
                }
            }
            for &(at, old, _) in &part {
                if world.data.container_key(old) == Some(crate::menus::SHULKER_BOX) {
                    continue; // falls together with its items
                }
                let cause = crate::loot::Cause {
                    items,
                    block: Some(blocks.state(StateId(like.unwrap_or(old)))?),
                    beside: &|_| None,
                    tool: &None,
                    explosion: None,
                    by_entity: like.is_some(),
                    scene: Default::default(),
                };
                let mut dice = crate::loot::Dice::random();
                let kept = kept.remove(&at);
                for stack in crate::loot::block_drops(blocks, &cause, &mut dice)? {
                    let same = |kept: &ItemStack| kept.item() == stack.item();
                    let kept = kept.clone().filter(same);
                    fallen.push((at, kept.unwrap_or(stack)));
                }
            }
            let mut lease = self
                .drops_in(world.dimension)
                .ok_or("Item drops are unavailable")?
                .reserve()
                .await?;
            let mut writes = Vec::new();
            for (at, stack) in fallen {
                let key = zerqon_world::DropKey::new(Uuid::new_v4());
                match lease.stage(key, crate::item_drops::mined_record(key, stack, at)) {
                    Ok(write) => writes.push(write),
                    Err(error) if error.is::<crate::item_drops::ItemsFull>() => break,
                    Err(error) => return Err(error),
                }
            }
            let drops = BulkDrops {
                lease,
                writes,
                spill: Some(Arc::clone(items)),
                lossy: false,
            };
            changed += world.edit_blocks_with_drops_if(part, Some(drops)).await?;
        }
        Ok(changed)
    }

    pub(super) async fn setblock_command(
        &self,
        source: CommandSource<'_>,
        command: &Builtin,
        args: &[String],
    ) -> Result<Vec<String>> {
        let frame = self.frame(source)?;
        let (at, block, mode) = match args {
            [at @ .., block] if at.len() == 3 => (at, block, "replace"),
            [at @ .., block, mode] if at.len() == 3 => (at, block, mode.as_str()),
            _ => return usage(command),
        };
        let at = block_place(&frame, at)?;
        if !frame.dimension.contains_y(at[1]) {
            return Err(NOT_LOADED.into());
        }
        let state = self.block_state(block)?;
        let world = self.world_in(frame.dimension).ok_or("World unavailable")?;
        let air = world.data.flat.air;
        let old = *world
            .read_blocks(vec![at])
            .await?
            .first()
            .ok_or(NOT_LOADED)?;
        let changed = match mode {
            "keep" if old != air => 0,
            "destroy" if old != state => self.destroy_blocks(world, vec![(at, old, state)]).await?,
            "keep" => world.edit_blocks_if(vec![(at, old, state)]).await?,
            // The items of a replaced chest are gone, as in the original.
            "replace" | "strict" | "destroy" => world.edit_blocks(vec![(at, state)]).await?,
            _ => return usage(command),
        };
        if changed == 0 {
            return Err("Could not set the block".into());
        }
        if mode != "strict" {
            self.settle(world, vec![at], true).await?;
        }
        let [x, y, z] = at;
        Ok(vec![format!("Changed the block at {x}, {y}, {z}")])
    }

    pub(super) async fn fill_command(
        &self,
        source: CommandSource<'_>,
        command: &Builtin,
        args: &[String],
    ) -> Result<Vec<String>> {
        let frame = self.frame(source)?;
        let Some((corners, [block, rest @ ..])) = args.split_at_checked(6) else {
            return usage(command);
        };
        let rest: Vec<&str> = rest.iter().map(String::as_str).collect();
        let (mode, filter) = match rest.as_slice() {
            [] => ("replace", None),
            [mode @ ("replace" | "destroy" | "hollow" | "keep" | "outline" | "strict")] => {
                (*mode, None)
            }
            ["replace", filter] => ("replace", Some(*filter)),
            [
                "replace",
                filter,
                mode @ ("destroy" | "hollow" | "outline" | "strict"),
            ] => (*mode, Some(*filter)),
            _ => return usage(command),
        };
        let state = self.block_state(block)?;
        let filter = filter.map(|filter| self.block_test(filter)).transpose()?;
        let (min, max) = area(&frame, corners, &self.players.rules)?;
        let blocks = self.blocks.as_ref().ok_or("Blocks are unavailable")?;
        let world = self.world_in(frame.dimension).ok_or("World unavailable")?;
        let air = world.data.flat.air;
        let before = world.read_many(cells(min, max)).await?;
        let mut edits = Vec::new();
        for at in cells(min, max) {
            let old = before[&at];
            let shell = (0..3).any(|axis| at[axis] == min[axis] || at[axis] == max[axis]);
            let new = match mode {
                "outline" if !shell => continue,
                "hollow" if !shell => air,
                "keep" if old != air => continue,
                _ => state,
            };
            if old != new && filter.as_ref().is_none_or(|test| test.holds(blocks, old)) {
                edits.push((at, old, new));
            }
        }
        let places: Vec<_> = edits.iter().map(|edit| edit.0).collect();
        let strict = mode == "strict" || rest.last() == Some(&"strict");
        let changed = if mode == "destroy" {
            self.destroy_blocks(world, edits).await?
        } else {
            world
                .edit_many(edits.into_iter().map(|(at, _, new)| (at, new)))
                .await?
        };
        if changed == 0 {
            return Err("No blocks were filled".into());
        }
        if !strict {
            self.settle(world, places, true).await?;
        }
        outcome(changed);
        Ok(vec![format!("Successfully filled {changed} block(s)")])
    }

    pub(super) async fn clone_command(
        &self,
        source: CommandSource<'_>,
        command: &Builtin,
        args: &[String],
    ) -> Result<Vec<String>> {
        let mut from = self.frame(source)?;
        let mut to = from.clone();
        let mut args = args;
        if let [word, name, rest @ ..] = args
            && word == "from"
        {
            from.dimension = dimension(name)?;
            args = rest;
        }
        let Some((corners, mut args)) = args.split_at_checked(6) else {
            return usage(command);
        };
        if let [word, name, rest @ ..] = args
            && word == "to"
        {
            to.dimension = dimension(name)?;
            args = rest;
        }
        let Some((target, rest)) = args.split_at_checked(3) else {
            return usage(command);
        };
        let rest: Vec<&str> = rest.iter().map(String::as_str).collect();
        let (test, rest) = match rest.as_slice() {
            ["filtered", test, rest @ ..] => (Some(self.block_test(test)?), rest),
            rest => (None, rest),
        };
        let (masked, rest) = match rest {
            ["replace", rest @ ..] if test.is_none() => (false, rest),
            ["masked", rest @ ..] if test.is_none() => (true, rest),
            rest => (false, rest),
        };
        let copying = match rest {
            [] | ["normal"] | ["strict"] => Copying::Normal,
            ["force"] => Copying::Force,
            ["move"] => Copying::Move,
            _ => return usage(command),
        };
        let strict = rest == ["strict"];
        let (min, max) = area(&from, corners, &self.players.rules)?;
        let start = block_place(&to, target)?;
        let end = [0, 1, 2].map(|axis| start[axis] + max[axis] - min[axis]);
        if !to.dimension.contains_y(start[1]) || !to.dimension.contains_y(end[1]) {
            return Err(NOT_LOADED.into());
        }
        let same = from.dimension == to.dimension;
        let overlap = same && (0..3).all(|axis| start[axis] <= max[axis] && end[axis] >= min[axis]);
        if overlap && copying == Copying::Normal {
            return Err("The source and destination areas cannot overlap".into());
        }
        let blocks = self.blocks.as_ref().ok_or("Blocks are unavailable")?;
        let origin = self.world_in(from.dimension).ok_or("World unavailable")?;
        let world = self.world_in(to.dimension).ok_or("World unavailable")?;
        let air = origin.data.flat.air;
        let before = origin.read_many(cells(min, max)).await?;
        let shifted = |at: Pos| [0, 1, 2].map(|axis| at[axis] - min[axis] + start[axis]);
        let mut edits = BTreeMap::new();
        let mut records = Vec::new();
        let mut taken = Vec::new();
        for at in cells(min, max) {
            let state = before[&at];
            if masked && state == air
                || test.as_ref().is_some_and(|test| !test.holds(blocks, state))
            {
                continue;
            }
            edits.insert(shifted(at), state);
            taken.push(at);
            if origin.data.block_entity_type(state).is_some() {
                let (_, record) = origin.block_record(at).await?;
                if let Some(record) = record {
                    records.push((at, state, record));
                }
            }
        }
        let count = edits.len();
        if count == 0 {
            return Err("No blocks were cloned".into());
        }
        let mut emptied = Vec::new();
        if copying == Copying::Move {
            let cleared: Vec<_> = taken
                .iter()
                .filter(|at| !same || !edits.contains_key(*at))
                .copied()
                .collect();
            origin
                .edit_many(cleared.iter().map(|at| (*at, air)))
                .await?;
            emptied = cleared;
        }
        let places: Vec<_> = edits.keys().copied().collect();
        let changed = world.edit_many(edits).await?;
        for (at, state, record) in &records {
            self.copy_record(origin, *at, world, shifted(*at), *state, record)
                .await?;
        }
        if changed == 0 && records.is_empty() && copying != Copying::Move {
            return Err("No blocks were cloned".into());
        }
        if !strict {
            self.settle(origin, emptied, false).await?;
            self.settle(world, places, false).await?;
        }
        outcome(count);
        Ok(vec![format!("Successfully cloned {count} block(s)")])
    }

    /// Gives a copied block what the first one remembers.
    async fn copy_record(
        &self,
        origin: &Arc<World>,
        from: Pos,
        world: &Arc<World>,
        to: Pos,
        state: u32,
        record: &[u8],
    ) -> Result<()> {
        // The record of a container names its place.
        let record = match origin.data.container_key(state) {
            Some(kind) => {
                let items = self.items.as_ref().ok_or("Items are unavailable")?;
                let (slots, cooking) = crate::menus::decode_container_state(
                    record,
                    origin.storage().uuid()?,
                    from,
                    kind,
                    items,
                )?;
                crate::menus::encode_container_state(
                    world.storage().uuid()?,
                    to,
                    kind,
                    &slots,
                    cooking.as_ref(),
                    crate::menus::Kept::of(record),
                    items,
                )?
            }
            None => record.to_vec(),
        };
        world.change_record(to, state, move |_| Ok(record)).await?;
        Ok(())
    }

    /// `/execute if blocks`: how many blocks are alike, or nothing if one differs.
    pub(super) async fn compare_areas(
        &self,
        frame: &Frame,
        args: &[String],
        masked: bool,
    ) -> Result<Option<usize>> {
        let (min, max) = area(frame, &args[..6], &self.players.rules)?;
        let start = block_place(frame, &args[6..])?;
        let world = self.world_in(frame.dimension).ok_or("World unavailable")?;
        let shifted = |at: Pos| [0, 1, 2].map(|axis| at[axis] - min[axis] + start[axis]);
        if !frame.dimension.contains_y(shifted(max)[1]) || !frame.dimension.contains_y(start[1]) {
            return Err(NOT_LOADED.into());
        }
        let here = world.read_many(cells(min, max)).await?;
        let there = world.read_many(cells(start, shifted(max))).await?;
        let mut count = 0;
        for (at, state) in here {
            if masked && state == world.data.flat.air {
                continue;
            }
            if there[&shifted(at)] != state {
                return Ok(None);
            }
            count += 1;
        }
        Ok(Some(count))
    }
}

pub(super) fn dimension(name: &str) -> Result<Dimension> {
    let name = namespaced(name);
    Ok(Dimension::ALL
        .into_iter()
        .find(|dimension| dimension.key() == name)
        .ok_or_else(|| format!("Unknown dimension '{name}'"))?)
}

#[test]
fn work_is_split_by_chunks() {
    let row = (0..40).map(|chunk| [chunk * 16, 0, 0]);
    let split = parts(row, |at| *at, 16);
    assert_eq!(split.iter().map(Vec::len).collect::<Vec<_>>(), [16, 16, 8]);
    assert!(parts(Vec::<Pos>::new(), |at| *at, 16).is_empty());
    assert_eq!(cells([0, 0, 0], [1, 2, 3]).count(), 24);
}
