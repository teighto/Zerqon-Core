//! Puts the blocks of pieces into chunks.
use super::{
    jigsaw::Piece,
    library::{Element, Library, Processor, Rule},
    sites::Site,
    template::{Mirror, Point, Template, Turn, carry, turn_state},
};
use crate::{
    Result,
    decor::Decor,
    loot::{self, Dice},
    menus,
    nbt::Nbt,
    vehicles::Vehicle,
};
use std::collections::{BTreeMap, HashMap, HashSet};
use uuid::Uuid;
use zerqon_blocks::{Direction, StateId};
use zerqon_entities::MobKind;
use zerqon_inventory::{ItemCatalog, ItemStack, Slot};
use zerqon_world::{Chunk, MIN_Y, WORLD_HEIGHT};

/// A mob that a structure brings with it.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct Newborn {
    pub kind: MobKind,
    pub at: [f64; 3],
    pub yaw: f32,
    pub baby: bool,
    /// The number of its profession, if it is fixed.
    pub craft: Option<u8>,
}

/// A minecart with a chest that a structure brings with it.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct Wagon {
    pub at: Point,
    pub table: &'static str,
    pub seed: u64,
}

/// An item in a frame on a wall.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct Hung {
    pub at: Point,
    pub facing: Direction,
    pub item: &'static str,
}

/// Everything that comes with structures and is no block.
#[derive(Debug, Default, PartialEq)]
pub(crate) struct Arrivals {
    pub mobs: Vec<Newborn>,
    pub carts: Vec<Wagon>,
    pub frames: Vec<Hung>,
}

impl Arrivals {
    pub(crate) fn is_empty(&self) -> bool {
        self.mobs.is_empty() && self.carts.is_empty() && self.frames.is_empty()
    }
}

impl Wagon {
    /// The cart itself, with its items spread over the chest.
    pub(crate) fn build(&self, items: &ItemCatalog) -> Result<Vehicle> {
        let mut dice = at_place(self.at, self.seed);
        let at = self.at.map(|axis| f64::from(axis) + 0.5);
        let mut cart = Vehicle::new(crate::vehicles::Kind::CHEST_CART, at, 0.0);
        fill(
            &mut cart.slots,
            roll(self.table, items, &mut dice)?,
            &mut dice,
        )?;
        Ok(cart)
    }
}

/// What a command changes in chunks that exist.
pub(crate) struct Built {
    pub blocks: Vec<(Point, u32)>,
    pub records: Vec<(Point, u32, Vec<u8>)>,
    pub born: Arrivals,
}

/// The small things that `/place feature` knows.
pub(crate) const FEATURES: &[&str] = &[
    "acacia",
    "birch",
    "cherry",
    "dark_oak",
    "flower_plain",
    "jungle_tree",
    "oak",
    "orange_poplar",
    "pale_oak",
    "patch_berry_bush",
    "patch_cactus",
    "patch_taiga_grass",
    "pile_hay",
    "pile_ice",
    "pile_melon",
    "pile_pumpkin",
    "pile_snow",
    "pine",
    "red_poplar",
    "spruce",
    "yellow_poplar",
];

/// The chunks that are being built, and what else belongs into them.
pub(crate) struct Canvas<'a> {
    library: &'a Library,
    items: &'a ItemCatalog,
    world: Uuid,
    pub chunks: BTreeMap<(i32, i32), Chunk>,
    /// The ground before any building, one above the highest block.
    tops: BTreeMap<(i32, i32), [i32; 256]>,
    pub born: Arrivals,
    /// Every place that got a block.
    pub touched: HashSet<Point>,
    /// Blocks of drawn rooms, which join their neighbours in the end.
    pub(super) drawn: Vec<Point>,
}

pub(super) fn at_place(at: Point, salt: u64) -> Dice {
    let [x, y, z] = at.map(|axis| axis as u32 as u64);
    Dice::new(salt ^ x.wrapping_mul(0x9e37_79b9) ^ y << 40 ^ z.wrapping_mul(0x5851_f42d_4c95) << 8)
}

impl<'a> Canvas<'a> {
    pub(crate) fn new(
        library: &'a Library,
        items: &'a ItemCatalog,
        world: Uuid,
        chunks: impl IntoIterator<Item = Chunk>,
    ) -> Self {
        let mut canvas = Self {
            library,
            items,
            world,
            chunks: BTreeMap::new(),
            tops: BTreeMap::new(),
            born: Arrivals::default(),
            touched: HashSet::new(),
            drawn: Vec::new(),
        };
        for chunk in chunks {
            let mut tops = [MIN_Y; 256];
            for (index, top) in tops.iter_mut().enumerate() {
                let (x, z) = ((index % 16) as u8, (index / 16) as u8);
                let ground = |y: &i32| {
                    chunk
                        .get_block(x, *y, z)
                        .and_then(|id| library.blocks.state(StateId(id)).ok())
                        .is_some_and(|block| {
                            let key = block.key();
                            let grown = key.ends_with("_leaves") || key.ends_with("_log");
                            key == "minecraft:water"
                                || !block.is_air() && !block.replaceable() && !grown
                        })
                };
                let highest = MIN_Y + WORLD_HEIGHT as i32 - 1;
                *top = (MIN_Y..=highest)
                    .rev()
                    .find(ground)
                    .map_or(MIN_Y, |y| y + 1);
            }
            canvas.tops.insert((chunk.x, chunk.z), tops);
            canvas.chunks.insert((chunk.x, chunk.z), chunk);
        }
        canvas
    }

    /// What is different from the chunks before.
    pub(crate) fn finish(mut self, before: &[std::sync::Arc<Chunk>]) -> Built {
        let mut built = Built {
            blocks: Vec::new(),
            records: Vec::new(),
            born: std::mem::take(&mut self.born),
        };
        let mut touched: Vec<_> = self.touched.iter().copied().collect();
        touched.sort_unstable();
        for at in touched {
            let [cx, cz] = [at[0], at[2]].map(|axis| axis.div_euclid(16));
            let [x, z] = [at[0], at[2]].map(|axis| axis.rem_euclid(16) as u8);
            let old = before.iter().find(|chunk| (chunk.x, chunk.z) == (cx, cz));
            let (Some(old), Some(new)) = (old, self.chunks.get(&(cx, cz))) else {
                continue;
            };
            let Some(state) = new.get_block(x, at[1], z) else {
                continue;
            };
            if old.get_block(x, at[1], z) != Some(state) {
                built.blocks.push((at, state));
            }
            if let Some(record) = new.block_entity(x, at[1], z) {
                built.records.push((at, state, record.to_vec()));
            }
        }
        built
    }

    pub(super) fn block(&self, [x, y, z]: Point) -> Option<StateId> {
        let chunk = self.chunks.get(&(x.div_euclid(16), z.div_euclid(16)))?;
        let local = [x, z].map(|axis| axis.rem_euclid(16) as u8);
        chunk.get_block(local[0], y, local[1]).map(StateId)
    }

    pub(super) fn key(&self, at: Point) -> Option<&'a str> {
        let state = self.library.blocks.state(self.block(at)?).ok()?;
        Some(state.key())
    }

    pub(super) fn blocks(&self) -> &'a zerqon_blocks::Catalog {
        &self.library.blocks
    }

    /// The steps that draw a room.
    pub(super) fn room(&self, name: &str) -> Result<std::sync::Arc<[super::rooms::Step]>> {
        let room = self.library.rooms.get(name);
        Ok(std::sync::Arc::clone(room.ok_or("an unknown room")?))
    }

    /// Lets a block remember something.
    pub(super) fn keep(&mut self, [x, y, z]: Point, decor: &Decor) -> Result<()> {
        if let Some(chunk) = self.chunks.get_mut(&(x.div_euclid(16), z.div_euclid(16))) {
            let [x, z] = [x, z].map(|axis| axis.rem_euclid(16) as u8);
            chunk.set_block_entity(x, y, z, Some(decor.encode()?))?;
        }
        Ok(())
    }

    pub(super) fn inhabit(&mut self, kind: MobKind, [x, y, z]: Point) {
        self.born.mobs.push(Newborn {
            kind,
            at: [f64::from(x) + 0.5, f64::from(y), f64::from(z) + 0.5],
            yaw: 0.0,
            baby: false,
            craft: None,
        });
    }

    pub(super) fn has(&self, [x, _, z]: Point) -> bool {
        self.chunks
            .contains_key(&(x.div_euclid(16), z.div_euclid(16)))
    }

    pub(super) fn top(&self, x: i32, z: i32) -> Option<i32> {
        let tops = self.tops.get(&(x.div_euclid(16), z.div_euclid(16)))?;
        Some(tops[(z.rem_euclid(16) * 16 + x.rem_euclid(16)) as usize])
    }

    pub(super) fn set(&mut self, at: Point, state: StateId) -> Result<()> {
        let [x, y, z] = at;
        if !(MIN_Y..MIN_Y + WORLD_HEIGHT as i32).contains(&y) {
            return Ok(());
        }
        let Some(chunk) = self.chunks.get_mut(&(x.div_euclid(16), z.div_euclid(16))) else {
            return Ok(());
        };
        let [x, z] = [x, z].map(|axis| axis.rem_euclid(16) as u8);
        chunk.set_block(x, y, z, state.0)?;
        chunk.set_block_entity(x, y, z, None)?;
        self.touched.insert(at);
        Ok(())
    }

    pub(super) fn put(&mut self, at: Point, name: &str) -> Result<()> {
        let state = super::template::parse_state(&self.library.blocks, name)?;
        self.set(at, state)
    }

    /// Puts everything of a structure that lies in these chunks.
    pub(crate) fn raise(&mut self, site: &Site) -> Result<()> {
        for (index, piece) in site.pieces.iter().enumerate() {
            if self
                .chunks
                .keys()
                .any(|&(x, z)| piece.bounds.in_chunk(x, z))
            {
                let seed = site.seed ^ (index as u64) << 48;
                self.piece(&piece.element, piece, seed)?;
            }
        }
        let drawn = std::mem::take(&mut self.drawn);
        self.join(&drawn)?;
        if site.name == "pillager_outpost" {
            self.guard(site);
        }
        Ok(())
    }

    /// Pillagers stand around the tower of an outpost.
    fn guard(&mut self, site: &Site) {
        let Some(tower) = site.pieces.first() else {
            return;
        };
        let ([x0, _, z0], [x1, _, z1]) = (tower.bounds.min, tower.bounds.max);
        let corners = [
            [x0 - 2, z0 - 2],
            [x1 + 2, z0 - 2],
            [x0 - 2, z1 + 2],
            [x1 + 2, z1 + 2],
        ];
        for [x, z] in corners {
            if let Some(y) = self.top(x, z) {
                self.inhabit(MobKind::Pillager, [x, y, z]);
            }
        }
    }

    fn piece(&mut self, element: &Element, piece: &Piece, seed: u64) -> Result<()> {
        match element {
            Element::Empty => Ok(()),
            Element::List(elements, _) => elements
                .iter()
                .try_for_each(|element| self.piece(element, piece, seed)),
            Element::Feature(name, _) => self.grow(name, piece.at, seed),
            Element::Treasure if self.has(piece.at) => self.treasure(piece.at, seed),
            Element::Treasure => Ok(()),
            Element::Drawn(..) | Element::Shaft(_) => {
                // Every chunk is drawn alone, so that it never matters which come together.
                let chunks: Vec<_> = self.chunks.keys().copied().collect();
                for (x, z) in chunks {
                    if !piece.bounds.in_chunk(x, z) {
                        continue;
                    }
                    let clip = super::draw::clip(x, z);
                    match element {
                        Element::Drawn(name, flags) => self.draw(name, flags, piece, clip, seed)?,
                        Element::Shaft(shaft) => self.dig(shaft, piece, clip, seed)?,
                        _ => {}
                    }
                }
                Ok(())
            }
            Element::Single {
                location,
                processors,
                rigid,
                legacy,
                waterlog,
            } => {
                let template = self.library.template(location)?;
                let waterlog = waterlog.unwrap_or(piece.waterlog);
                self.stamp(
                    &template, processors, piece, *rigid, *legacy, waterlog, seed,
                )?;
                for (at, word) in &template.marks {
                    let at = place(piece, *at);
                    self.mark(location, word, at, piece.turn, seed)?;
                }
                if *rigid {
                    self.bear(&template, piece);
                }
                Ok(())
            }
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn stamp(
        &mut self,
        template: &Template,
        processors: &[Processor],
        piece: &Piece,
        rigid: bool,
        legacy: bool,
        waterlog: bool,
        seed: u64,
    ) -> Result<()> {
        let library = self.library;
        let blocks = &library.blocks;
        let palette = template.palette(piece.look, piece.mirror, piece.turn, blocks)?;
        // Rules that hold for a few blocks only choose among all of the piece,
        // so that every chunk comes to the same result.
        let mut chosen: HashMap<usize, HashSet<usize>> = HashMap::new();
        for (number, processor) in processors.iter().enumerate() {
            if let Processor::Capped(limit, rules) = processor {
                let mut dice = Dice::new(seed ^ number as u64);
                let mut fitting: Vec<usize> = template
                    .cells
                    .iter()
                    .enumerate()
                    .filter(|(_, cell)| {
                        let state = blocks.state(palette[usize::from(cell.kind)]).ok();
                        rules
                            .iter()
                            .any(|rule| rule.input.holds(state, &mut || 0.0))
                    })
                    .map(|(index, _)| index)
                    .collect();
                let mut few = HashSet::new();
                while few.len() < *limit as usize && !fitting.is_empty() {
                    few.insert(fitting.swap_remove(dice.below(fitting.len() as u32) as usize));
                }
                chosen.insert(number, few);
            }
        }
        'cells: for (index, cell) in template.cells.iter().enumerate() {
            let mut at = place(piece, cell.at);
            if !self.has(at) {
                continue;
            }
            if !rigid {
                // The layer above the ground is the first one of the template.
                at[1] = self.top(at[0], at[2]).unwrap_or(at[1]) - 1 + cell.at[1];
            }
            let mut state = match template.finals.get(&cell.at) {
                Some(last) => turn_state(blocks, *last, piece.mirror, piece.turn)?,
                None => {
                    let state = palette[usize::from(cell.kind)];
                    if legacy && blocks.state(state)?.key() == "minecraft:air" {
                        continue;
                    }
                    state
                }
            };
            let mut loot = None;
            let mut dice = at_place(at, seed);
            for (number, processor) in processors.iter().enumerate() {
                let changed = match processor {
                    Processor::Rot(integrity, which) => {
                        let key = blocks.state(state)?.key();
                        if which.as_ref().is_none_or(|names| names.contains(key))
                            && dice.unit() > *integrity
                        {
                            continue 'cells;
                        }
                        None
                    }
                    Processor::Protected(names) => {
                        if self.key(at).is_some_and(|key| names.contains(key)) {
                            continue 'cells;
                        }
                        None
                    }
                    Processor::Rules(rules) => self.rule(rules, state, at, piece, &mut dice)?,
                    Processor::Capped(_, rules) => match chosen.get(&number) {
                        Some(few) if few.contains(&index) => {
                            self.rule(rules, state, at, piece, &mut dice)?
                        }
                        _ => None,
                    },
                };
                if let Some(rule) = changed {
                    state = rule.output;
                    loot = rule.loot.as_deref();
                }
            }
            if waterlog && self.key(at) == Some("minecraft:water") {
                let block = blocks.state(state)?;
                if block.property("waterlogged") == Some("false") {
                    state = blocks.with_properties(state, [("waterlogged", "true")])?;
                }
            }
            self.set(at, state)?;
            // A joint has the data of the joint, not of the block after it.
            let data = cell.data.as_deref();
            let data = data.filter(|_| !template.finals.contains_key(&cell.at));
            self.furnish(at, state, data, loot, &mut dice)?;
        }
        Ok(())
    }

    fn rule<'r>(
        &self,
        rules: &'r [Rule],
        state: StateId,
        at: Point,
        piece: &Piece,
        dice: &mut Dice,
    ) -> Result<Option<&'r Rule>> {
        let blocks = &self.library.blocks;
        let state = blocks.state(state)?;
        let here = self.block(at).and_then(|state| blocks.state(state).ok());
        for rule in rules {
            let mut luck = || dice.unit();
            if !rule.input.holds(Some(state), &mut luck) || !rule.location.holds(here, &mut luck) {
                continue;
            }
            if let Some((most, distance)) = rule.far {
                let far = f64::from((at[1] - piece.at[1]).abs());
                if luck() > most * (far / distance).clamp(0.0, 1.0) {
                    continue;
                }
            }
            return Ok(Some(rule));
        }
        Ok(None)
    }

    /// Gives a block what it holds.
    fn furnish(
        &mut self,
        at: Point,
        state: StateId,
        data: Option<&Nbt>,
        loot: Option<&str>,
        dice: &mut Dice,
    ) -> Result<()> {
        let block = self.library.blocks.state(state)?;
        if let Some(table) = loot
            && block.key().starts_with("minecraft:suspicious_")
        {
            let buried = Decor::Buried {
                table: table.to_owned(),
                seed: dice.next(),
                brushed: 0,
            };
            return self.keep(at, &buried);
        }
        let Some(kind) = menus::storage_kind(block.key()) else {
            return Ok(());
        };
        let mut slots: Vec<Slot> = vec![None; menus::container_slots(kind)];
        let table = loot.or_else(|| data?.get("LootTable")?.text());
        if let Some(table) = table {
            fill(&mut slots, roll(table, self.items, dice)?, dice)?;
        } else if let Some(items) = data.and_then(|data| data.get("Items")) {
            for item in items.items() {
                let slot = item.get("Slot").and_then(Nbt::number).unwrap_or(0.0) as usize;
                if let (Some(slot), Ok(stack)) = (
                    slots.get_mut(slot),
                    crate::item_text::from_nbt(item, self.items),
                ) {
                    *slot = Some(stack);
                }
            }
        }
        let record = menus::encode_container_state(
            self.world,
            at,
            kind,
            &slots,
            menus::fresh_progress(kind).as_ref(),
            menus::Kept::default(),
            self.items,
        )?;
        let [x, y, z] = at;
        if let Some(chunk) = self.chunks.get_mut(&(x.div_euclid(16), z.div_euclid(16))) {
            let [x, z] = [x, z].map(|axis| axis.rem_euclid(16) as u8);
            chunk.set_block_entity(x, y, z, Some(record))?;
        }
        Ok(())
    }

    /// Fills a container that stands there already.
    pub(super) fn stock(&mut self, at: Point, table: &str, seed: u64) -> Result<()> {
        let Some(state) = self.block(at) else {
            return Ok(());
        };
        self.furnish(at, state, None, Some(table), &mut at_place(at, seed))
    }

    /// Does what a structure block says.
    fn mark(&mut self, template: &str, word: &str, at: Point, turn: Turn, seed: u64) -> Result<()> {
        if !self.has(at) {
            return Ok(());
        }
        let below = [at[0], at[1] - 1, at[2]];
        match (template.split('/').next().unwrap_or_default(), word) {
            ("igloo", "chest") => {
                self.put(at, "air")?;
                self.stock(below, "chests/igloo_chest", seed)
            }
            ("shipwreck", _) => {
                let table = match word {
                    "map_chest" => "chests/shipwreck_map",
                    "treasure_chest" => "chests/shipwreck_treasure",
                    "supply_chest" => "chests/shipwreck_supply",
                    _ => return Ok(()),
                };
                self.stock(below, table, seed)
            }
            ("underwater_ruin", "chest") => {
                let table = if template.contains("big_") {
                    "chests/underwater_ruin_big"
                } else {
                    "chests/underwater_ruin_small"
                };
                let wet = self.key(at) == Some("minecraft:water");
                self.put(at, &format!("chest[waterlogged={wet}]"))?;
                self.stock(at, table, seed)
            }
            ("underwater_ruin", "drowned") => {
                self.inhabit(MobKind::Drowned, at);
                Ok(())
            }
            ("end_city", word) if word.starts_with("Chest") => {
                self.stock(below, "chests/end_city_treasure", seed)
            }
            ("end_city", word) if word.starts_with("Sentry") => {
                self.inhabit(MobKind::Shulker, at);
                Ok(())
            }
            ("end_city", word) if word.starts_with("Elytra") => {
                let facing = [
                    Direction::South,
                    Direction::West,
                    Direction::North,
                    Direction::East,
                ][usize::from(turn.0 % 4)];
                self.born.frames.push(Hung {
                    at,
                    facing,
                    item: "minecraft:elytra",
                });
                Ok(())
            }
            _ => Ok(()),
        }
    }

    fn bear(&mut self, template: &Template, piece: &Piece) {
        for being in &template.beings {
            let name = being.data.get("id").and_then(Nbt::text).unwrap_or_default();
            let Some(kind) = MobKind::from_name(name) else {
                continue;
            };
            let at = stand(piece, being.at);
            if !self.has(at.map(|axis| axis.floor() as i32)) {
                continue;
            }
            let number = |key: &str| being.data.get(key).and_then(Nbt::number);
            let turn = being.data.get("Rotation").map(Nbt::items);
            let yaw = turn.and_then(|turn| turn.first()?.number()).unwrap_or(0.0) as f32;
            let craft = being
                .data
                .get("VillagerData")
                .and_then(|data| data.get("profession")?.text())
                .and_then(crate::mobs::craft_number)
                .filter(|craft| *craft != 0);
            self.born.mobs.push(Newborn {
                kind,
                at,
                yaw: (yaw + f32::from(piece.turn.0) * 90.0).rem_euclid(360.0),
                baby: number("Age").is_some_and(|age| age < 0.0)
                    || number("IsBaby").is_some_and(|baby| baby != 0.0),
                craft,
            });
        }
    }

    /// The small things that villages have between their houses.
    pub(crate) fn grow(&mut self, name: &str, at: Point, seed: u64) -> Result<()> {
        if !self.has(at)
            && !self
                .chunks
                .keys()
                .any(|&(x, z)| (at[0] - x * 16 - 8).abs() <= 16 && (at[2] - z * 16 - 8).abs() <= 16)
        {
            return Ok(());
        }
        let mut dice = at_place(at, seed);
        if let Some(what) = name.strip_prefix("pile_") {
            let pile = |dice: &mut Dice| match what {
                "hay" => [
                    "hay_block[axis=x]",
                    "hay_block[axis=y]",
                    "hay_block[axis=z]",
                ][dice.below(3) as usize],
                "melon" => "melon",
                "snow" => "snow_block",
                "ice" if dice.below(7) == 0 => "blue_ice",
                "ice" => "packed_ice",
                _ if dice.below(20) == 0 => "jack_o_lantern",
                _ => "pumpkin",
            };
            let (wide, deep) = (2 + dice.below(2) as i32, 2 + dice.below(2) as i32);
            for dx in -wide..=wide {
                for dz in -deep..=deep {
                    for dy in 0..=1 {
                        let [px, py, pz] = [at[0] + dx, at[1] + dy, at[2] + dz];
                        let far = f64::from(dx * dx + dz * dz);
                        let lucky =
                            far <= dice.unit() * 10.0 - dice.unit() * 6.0 || dice.unit() < 0.031;
                        let block = pile(&mut dice);
                        if lucky && self.free([px, py, pz]) && !self.free([px, py - 1, pz]) {
                            self.put([px, py, pz], block)?;
                        }
                    }
                }
            }
            return Ok(());
        }
        let patch: &[&str] = match name {
            "flower_plain" => &[
                "dandelion",
                "poppy",
                "azure_bluet",
                "oxeye_daisy",
                "cornflower",
            ],
            "patch_cactus" => &["cactus"],
            "patch_taiga_grass" => &["fern", "short_grass"],
            "patch_berry_bush" => &["sweet_berry_bush[age=3]"],
            "bamboo_in_structure" | "sculk_patch_ancient_city" => return Ok(()),
            _ => return self.tree(name, at, &mut dice),
        };
        for _ in 0..32 {
            let mut near = |span: u32| dice.below(span) as i32 - dice.below(span) as i32;
            let (x, z) = (at[0] + near(5), at[2] + near(5));
            let block = patch[dice.below(patch.len() as u32) as usize];
            for y in at[1] - 2..=at[1] + 2 {
                let ground = self.key([x, y - 1, z]).unwrap_or_default();
                let fits = match name {
                    "patch_cactus" => ground.ends_with("sand"),
                    _ => ground == "minecraft:grass_block",
                };
                let beside = [[1, 0], [-1, 0], [0, 1], [0, -1]];
                let roomy = name != "patch_cactus"
                    || beside
                        .iter()
                        .all(|[dx, dz]| self.key([x + dx, y, z + dz]) == Some("minecraft:air"));
                if fits && roomy && self.key([x, y, z]) == Some("minecraft:air") {
                    self.put([x, y, z], block)?;
                }
            }
        }
        Ok(())
    }

    fn free(&self, at: Point) -> bool {
        let state = self
            .block(at)
            .and_then(|id| self.library.blocks.state(id).ok());
        state.is_none_or(|block| block.is_air() || block.replaceable() && !block.has_fluid())
    }

    fn tree(&mut self, name: &str, [x, y, z]: Point, dice: &mut Dice) -> Result<()> {
        let wood = [
            "pale_oak", "dark_oak", "spruce", "pine", "birch", "acacia", "cherry", "jungle",
            "poplar",
        ]
        .into_iter()
        .find(|wood| name.contains(wood))
        .unwrap_or("oak");
        let wood = if wood == "pine" { "spruce" } else { wood };
        let leaves = match name.split_once("_poplar") {
            Some((color, _)) => format!("{color}_poplar_leaves"),
            None => format!("{wood}_leaves"),
        };
        let known = |key: &str| {
            let blocks = &self.library.blocks;
            super::template::parse_state(blocks, key).is_ok()
        };
        let (log, leaves) = if known(&format!("{wood}_log")) && known(&leaves) {
            (format!("{wood}_log"), leaves)
        } else {
            ("oak_log".into(), "oak_leaves".into())
        };
        let cone = wood == "spruce";
        let height = if cone { 7 } else { 4 } + dice.below(3) as i32;
        let layers = if cone { 6 } else { 3 };
        for down in 0..=layers {
            let radius: i32 = match (cone, down) {
                (true, down) => (1 + down / 2).min(3),
                (false, 0) => 1,
                (false, _) => 2,
            };
            for dx in -radius..=radius {
                for dz in -radius..=radius {
                    let corner = dx.abs() == radius && dz.abs() == radius && radius > 1;
                    let at = [x + dx, y + height - down, z + dz];
                    if !corner && self.has(at) && self.free(at) {
                        self.put(at, &leaves)?;
                    }
                }
            }
        }
        for up in 0..height {
            if self.has([x, y + up, z]) {
                self.put([x, y + up, z], &log)?;
            }
        }
        let ground = self.key([x, y - 1, z]);
        if ground == Some("minecraft:grass_block") {
            self.put([x, y - 1, z], "dirt")?;
        }
        Ok(())
    }
}

fn place(piece: &Piece, at: Point) -> Point {
    let at = carry(at, piece.mirror, piece.turn, piece.pivot);
    std::array::from_fn(|axis| at[axis] + piece.at[axis])
}

/// The same for places between the blocks.
fn stand(piece: &Piece, [x, y, z]: [f64; 3]) -> [f64; 3] {
    let (x, z) = match piece.mirror {
        Mirror::None => (x, z),
        Mirror::LeftRight => (x, 1.0 - z),
        Mirror::FrontBack => (1.0 - x, z),
    };
    let [px, pz] = piece.pivot.map(f64::from);
    let (x, z) = match piece.turn {
        Turn(0) => (x, z),
        Turn(1) => (px + pz + 1.0 - z, pz - px + x),
        Turn(2) => (2.0 * px + 1.0 - x, 2.0 * pz + 1.0 - z),
        _ => (px - pz + z, px + pz + 1.0 - x),
    };
    let [ax, ay, az] = piece.at.map(f64::from);
    [ax + x, ay + y, az + z]
}

fn roll(table: &str, items: &ItemCatalog, dice: &mut Dice) -> Result<Vec<ItemStack>> {
    let nothing = |_| None;
    let cause = loot::Cause {
        items,
        block: None,
        beside: &nothing,
        tool: &None,
        explosion: None,
        by_entity: false,
        scene: loot::Scene::default(),
    };
    loot::roll(super::library::plain(table), &cause, dice)
}

/// Spreads the loot over the slots of a chest and splits larger stacks.
fn fill(slots: &mut [Slot], items: Vec<ItemStack>, dice: &mut Dice) -> Result<()> {
    let (mut many, mut done): (Vec<_>, Vec<_>) =
        items.into_iter().partition(|stack| stack.count() > 1);
    let free = slots.len();
    while !many.is_empty() && free > many.len() + done.len() {
        let stack = many.swap_remove(dice.below(many.len() as u32) as usize);
        let part = 1 + dice.below(u32::from(stack.count() / 2)) as u8;
        for count in [part, stack.count() - part] {
            let half = stack.with_count(count)?;
            if count > 1 && dice.below(2) == 0 {
                many.push(half);
            } else {
                done.push(half);
            }
        }
    }
    done.append(&mut many);
    let mut order: Vec<usize> = (0..free).collect();
    for stack in done {
        if order.is_empty() {
            break;
        }
        let slot = order.swap_remove(dice.below(order.len() as u32) as usize);
        slots[slot] = Some(stack);
    }
    Ok(())
}
