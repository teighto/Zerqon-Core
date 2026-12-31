//! Where structures stand, by the same grid as in the official game.
use super::{
    halls::{self, Way},
    jigsaw::Piece,
    library::{
        Adaptation, Element, Height, Jigsaw, Library, Placement, Plan, Processor, Rings, Rule, Set,
        Structure, Test,
    },
    shafts,
    template::{Bounds, Mirror, Point, Turn, carry, parse_state},
};
use crate::{Result, loot::Dice};
use serde_json::Value;
use std::{collections::HashSet, sync::Arc};

/// The land as it is without any structure.
pub(crate) trait Terrain {
    /// The highest block that is solid or water.
    fn surface(&self, x: i32, z: i32) -> i32;
    /// The highest solid block.
    fn floor(&self, x: i32, z: i32) -> i32;
    /// The biome of the surface.
    fn biome(&self, x: i32, z: i32) -> &str;
    /// The biome of a block, which may lie in a cave.
    fn biome_in(&self, at: [i32; 3]) -> &str {
        self.biome(at[0], at[2])
    }
    /// Every biome that the land may have.
    fn biomes(&self) -> Vec<&str>;
    /// The lowest and the highest layer.
    fn heights(&self) -> [i32; 2];
}

/// The first layer above the sea.
const SEA: i32 = zerqon_world::NORMAL_SEA_LEVEL + 1;

/// Java's generator of chance, which decides about the grid.
pub(super) struct Chance(i64);

const MASK: i64 = (1 << 48) - 1;

impl Chance {
    fn new(seed: i64) -> Self {
        Self((seed ^ 0x5_DEEC_E66D) & MASK)
    }
    fn region(seed: u64, x: i32, z: i32, salt: i32) -> Self {
        Self::new(
            i64::from(x)
                .wrapping_mul(341_873_128_712)
                .wrapping_add(i64::from(z).wrapping_mul(132_897_987_541))
                .wrapping_add(seed as i64)
                .wrapping_add(i64::from(salt)),
        )
    }
    pub(super) fn chunk(seed: u64, x: i32, z: i32) -> Self {
        let mut first = Self::new(seed as i64);
        let (a, b) = (first.long(), first.long());
        Self::new(i64::from(x).wrapping_mul(a) ^ i64::from(z).wrapping_mul(b) ^ seed as i64)
    }
    pub(super) fn bits(&mut self, count: u32) -> i32 {
        self.0 = (self.0.wrapping_mul(0x5_DEEC_E66D).wrapping_add(0xB)) & MASK;
        (self.0 >> (48 - count)) as i32
    }
    fn long(&mut self) -> i64 {
        (i64::from(self.bits(32)) << 32).wrapping_add(i64::from(self.bits(32)))
    }
    pub(super) fn below(&mut self, bound: i32) -> i32 {
        if bound <= 1 {
            return 0;
        }
        if bound & (bound - 1) == 0 {
            return ((i64::from(bound) * i64::from(self.bits(31))) >> 31) as i32;
        }
        loop {
            let bits = self.bits(31);
            let value = bits % bound;
            if bits.wrapping_sub(value).wrapping_add(bound - 1) >= 0 {
                return value;
            }
        }
    }
    fn float(&mut self) -> f32 {
        self.bits(24) as f32 / (1 << 24) as f32
    }
    fn double(&mut self) -> f64 {
        let high = i64::from(self.bits(26)) << 27;
        (high + i64::from(self.bits(27))) as f64 / (1_i64 << 53) as f64
    }
}

impl Placement {
    /// The chunk of one cell of the grid that may have a structure.
    pub(super) fn spot(&self, seed: u64, cell: [i32; 2]) -> [i32; 2] {
        let mut chance = Chance::region(seed, cell[0], cell[1], self.salt);
        let span = (self.spacing - self.separation).max(1);
        let mut offset = || {
            if self.triangular {
                (chance.below(span) + chance.below(span)) / 2
            } else {
                chance.below(span)
            }
        };
        let (x, z) = (offset(), offset());
        [cell[0] * self.spacing + x, cell[1] * self.spacing + z]
    }

    pub(super) fn lucky(&self, seed: u64, [x, z]: [i32; 2]) -> bool {
        if self.frequency >= 1.0 {
            return true;
        }
        match self.method.as_str() {
            "legacy_type_1" => {
                let mixed = i64::from((x >> 4) ^ ((z >> 4) << 4));
                let mut chance = Chance::new(mixed ^ seed as i64);
                chance.bits(32);
                chance.below((1.0 / self.frequency) as i32) == 0
            }
            "legacy_type_2" => Chance::region(seed, x, z, 10_387_320).float() < self.frequency,
            "legacy_type_3" => Chance::chunk(seed, x, z).double() < f64::from(self.frequency),
            _ => Chance::region(seed, self.salt, x, z).float() < self.frequency,
        }
    }

    pub(super) fn cell(&self, chunk: [i32; 2]) -> [i32; 2] {
        chunk.map(|axis| axis.div_euclid(self.spacing))
    }
}

/// A place on a ring, and the luck with which it looks for its biome.
#[derive(Clone, Copy, Debug)]
pub(super) struct Spot {
    pub chunk: [i32; 2],
    luck: i64,
}

impl Rings {
    /// Every place around the middle of the world.
    pub(super) fn spots(&self, seed: u64) -> Vec<Spot> {
        let mut chance = Chance::new(seed as i64);
        let whole = std::f64::consts::TAU;
        let mut angle = chance.double() * whole;
        let (mut spread, mut ring, mut placed) = (self.spread.max(1), 0, 0);
        let mut spots = Vec::new();
        for index in 0..self.count {
            let distance = f64::from(4 * self.distance + self.distance * ring * 6)
                + (chance.double() - 0.5) * f64::from(self.distance) * 2.5;
            // Java rounds halves upwards.
            let round = |value: f64| (value + 0.5).floor() as i32;
            spots.push(Spot {
                chunk: [round(angle.cos() * distance), round(angle.sin() * distance)],
                luck: chance.long(),
            });
            angle += whole / f64::from(spread);
            placed += 1;
            if placed == spread {
                ring += 1;
                placed = 0;
                spread += 2 * spread / (ring + 1);
                spread = spread.min(self.count - index).max(1);
                angle += chance.double() * whole;
            }
        }
        spots
    }

    /// Moves a place to a biome that it prefers, if there is one nearby.
    pub(super) fn settle(
        &self,
        spot: Spot,
        terrain: &dyn Terrain,
        data: &crate::game_data::GameData,
    ) -> [i32; 2] {
        let mut chance = Chance::new(spot.luck);
        let [x, z] = spot.chunk.map(|axis| (axis * 16 + 8) >> 2);
        let mut found = None;
        let mut count = 0;
        for dz in -28..=28 {
            for dx in -28..=28 {
                let at = [(x + dx) * 4, (z + dz) * 4];
                let biome = terrain.biome(at[0], at[1]);
                let mut wanted = self.preferred.iter();
                if wanted.any(|(tag, name)| data.is_biome(biome, name, *tag)) {
                    count += 1;
                    if found.is_none() || chance.below(count) == 0 {
                        found = Some(at.map(|axis| axis.div_euclid(16)));
                    }
                }
            }
        }
        found.unwrap_or(spot.chunk)
    }
}

/// One structure that stands in the world.
#[derive(Clone, Debug)]
pub(crate) struct Site {
    pub name: String,
    pub chunk: [i32; 2],
    pub pieces: Vec<Piece>,
    pub bounds: Bounds,
    pub adaptation: Adaptation,
    pub seed: u64,
}

impl Site {
    /// Without the pieces that stand upon this place.
    pub(super) fn beside(mut self, [x, y, z]: Point) -> Option<Self> {
        let place = Bounds {
            min: [x - 3, y - 6, z - 3],
            max: [x + 3, y + 64, z + 3],
        };
        self.pieces.retain(|piece| !piece.bounds.touches(&place));
        let bounds = self.pieces.iter().map(|piece| piece.bounds);
        self.bounds = bounds.reduce(|all, piece| all.join(&piece))?;
        Some(self)
    }

    /// Whether one of its pieces stands in this column.
    pub(crate) fn covers(&self, x: i32, z: i32) -> bool {
        let mut pieces = self.pieces.iter();
        pieces.any(|piece| super::aside(&piece.bounds, x, z) == [0, 0])
    }

    /// The chunks that it covers.
    pub(crate) fn chunks(&self) -> impl Iterator<Item = (i32, i32)> + use<> {
        let [x0, _, z0] = self.bounds.min.map(|axis| axis.div_euclid(16));
        let [x1, _, z1] = self.bounds.max.map(|axis| axis.div_euclid(16));
        (x0..=x1).flat_map(move |x| (z0..=z1).map(move |z| (x, z)))
    }

    pub(super) fn new(
        structure: &Structure,
        chunk: [i32; 2],
        pieces: Vec<Piece>,
        seed: u64,
    ) -> Option<Self> {
        Some(Self {
            chunk,
            adaptation: structure.adaptation,
            ..Self::of(&structure.name, pieces, seed)?
        })
    }

    /// Whether one of its rooms lies between these corners.
    pub(super) fn takes(&self, min: Point, max: Point) -> bool {
        self.pieces.iter().any(|piece| {
            (0..3).all(|axis| {
                piece.bounds.min[axis] <= max[axis] && piece.bounds.max[axis] >= min[axis]
            })
        })
    }

    fn of(name: &str, pieces: Vec<Piece>, seed: u64) -> Option<Self> {
        let bounds = pieces.iter().map(|piece| piece.bounds);
        let bounds = bounds.reduce(|all, piece| all.join(&piece))?;
        Some(Self {
            name: name.to_owned(),
            chunk: [bounds.min[0], bounds.min[2]].map(|axis| axis.div_euclid(16)),
            bounds,
            pieces,
            adaptation: Adaptation::None,
            seed,
        })
    }
}

fn mixed(seed: u64, [x, z]: [i32; 2], salt: u64) -> u64 {
    let mut dice = Dice::new(seed ^ salt.wrapping_mul(0x9e37_79b9_7f4a_7c15));
    let first = u64::from(dice.below(u32::MAX));
    seed ^ first << 17 ^ (x as u32 as u64) << 32 ^ z as u32 as u64
}

/// How a building of its own kind is put down, before its height is known.
pub(super) struct Block<'a> {
    pub name: String,
    pub processors: &'a Arc<[Processor]>,
    pub turn: Turn,
    pub mirror: Mirror,
    pub pivot: [i32; 2],
    pub look: usize,
    pub waterlog: bool,
    pub legacy: bool,
}

impl Library {
    /// Whether the program can build this kind.
    pub(super) fn known(&self, name: &str) -> bool {
        self.structures
            .get(name)
            .is_some_and(|structure| match &structure.plan {
                Plan::Jigsaw(_) => true,
                Plan::Own(kind, _) => matches!(
                    kind.as_str(),
                    "igloo"
                        | "shipwreck"
                        | "ocean_ruin"
                        | "nether_fossil"
                        | "ruined_portal"
                        | "mineshaft"
                        | "stronghold"
                        | "fortress"
                        | "desert_pyramid"
                        | "jungle_temple"
                        | "swamp_hut"
                        | "buried_treasure"
                        | "end_city"
                ),
            })
    }

    /// Whether a structure can be anywhere in this land.
    pub(super) fn possible(
        &self,
        name: &str,
        biomes: &[&str],
        data: &crate::game_data::GameData,
    ) -> bool {
        let structure = self.structures.get(name).filter(|_| self.known(name));
        structure.is_some_and(|structure| {
            let mut biomes = biomes.iter();
            biomes.any(|biome| self.lives(structure, biome, data))
        })
    }

    fn lives(&self, structure: &Structure, biome: &str, data: &crate::game_data::GameData) -> bool {
        let mut biomes = structure.biomes.iter();
        biomes.any(|(tag, name)| data.is_biome(biome, name, *tag))
    }

    /// How many chunks the last piece of a set may be away from the first.
    pub(super) fn reach(&self, set: &Set) -> i32 {
        let kinds = set.structures.iter().filter_map(|(name, _)| {
            Some(match &self.structures.get(name)?.plan {
                Plan::Own(kind, _) => match kind.as_str() {
                    "fortress" | "stronghold" => 9,
                    "mineshaft" | "end_city" => 8,
                    "nether_fossil" | "swamp_hut" | "jungle_temple" | "desert_pyramid" => 2,
                    "buried_treasure" => 1,
                    _ => 3,
                },
                Plan::Jigsaw(_) => super::REACH,
            })
        });
        kinds.max().unwrap_or(0)
    }

    /// Whether the grid of a set has this chunk.
    fn candidate(&self, set: &Set, seed: u64, chunk: [i32; 2]) -> bool {
        let placement = &set.placement;
        placement.spot(seed, placement.cell(chunk)) == chunk && placement.lucky(seed, chunk)
    }

    /// The structure of a set that begins in one chunk of its grid.
    pub(super) fn site(
        &self,
        set: &Set,
        chunk: [i32; 2],
        seed: u64,
        terrain: &dyn Terrain,
        data: &crate::game_data::GameData,
    ) -> Result<Option<Site>> {
        if !set.placement.lucky(seed, chunk) {
            return Ok(None);
        }
        if let Some((other, distance)) = &set.placement.away
            && let Some(other) = self.sets.iter().find(|set| set.name == *other)
        {
            for x in chunk[0] - distance..=chunk[0] + distance {
                for z in chunk[1] - distance..=chunk[1] + distance {
                    if self.candidate(other, seed, [x, z]) {
                        return Ok(None);
                    }
                }
            }
        }
        let mut choice: Vec<_> = set.structures.iter().collect();
        let mut chance = Chance::chunk(seed, chunk[0], chunk[1]);
        while !choice.is_empty() {
            let total: u32 = choice.iter().map(|(_, weight)| weight).sum();
            let mut left = chance.below(total as i32) as u32;
            let index = choice
                .iter()
                .position(|(_, weight)| {
                    let hit = left < *weight;
                    left = left.saturating_sub(*weight);
                    hit
                })
                .unwrap_or(0);
            let (name, _) = choice.remove(index);
            let Some(structure) = self.structures.get(name).filter(|_| self.known(name)) else {
                continue;
            };
            let middle = chunk.map(|axis| axis * 16 + 8);
            // Those that lie deep ask for the biome down there.
            let biome = match name.trim_start_matches("minecraft:") {
                "ancient_city" => terrain.biome_in([middle[0], -27, middle[1]]),
                "trial_chambers" => terrain.biome_in([middle[0], -30, middle[1]]),
                _ => terrain.biome(middle[0], middle[1]),
            };
            if !self.lives(structure, biome, data) {
                continue;
            }
            let own = match name.trim_start_matches("minecraft:") {
                // It is the same as in the official game.
                "end_city" => seed,
                _ => mixed(seed, chunk, set.placement.salt as u32 as u64),
            };
            if let Some(site) = self.build(structure, chunk, None, own, terrain)? {
                return Ok(Some(site));
            }
        }
        Ok(None)
    }

    /// Plans one structure, in a chunk or exactly at a place.
    pub(super) fn build(
        &self,
        structure: &Structure,
        chunk: [i32; 2],
        place: Option<Point>,
        seed: u64,
        terrain: &dyn Terrain,
    ) -> Result<Option<Site>> {
        let mut dice = Dice::new(seed);
        let corner = chunk.map(|axis| axis * 16);
        let pieces = match &structure.plan {
            Plan::Jigsaw(plan) => self.assemble(plan, corner, place, terrain, &mut dice)?,
            Plan::Own(kind, _) if kind == "end_city" => self.end_city(chunk, seed, terrain)?,
            Plan::Own(kind, value) => self.own(kind, value, corner, terrain, &mut dice)?,
        };
        Ok(Site::new(structure, chunk, pieces, seed))
    }

    /// What grows out of one pool, for a command.
    pub(crate) fn puzzle(
        &self,
        pool: &str,
        target: &str,
        depth: u32,
        at: Point,
        seed: u64,
        terrain: &dyn Terrain,
    ) -> Result<Option<Site>> {
        let plan = Jigsaw {
            pool: pool.to_owned(),
            start: Some(target.to_owned()),
            size: depth,
            height: Height::Constant(at[1]),
            projected: false,
            expansion: false,
            reach: 128,
            padding: 0,
            waterlog: true,
            aliases: Vec::new(),
        };
        let pieces = self.assemble(
            &plan,
            [at[0], at[2]],
            Some(at),
            terrain,
            &mut Dice::new(seed),
        )?;
        Ok(Site::of(pool, pieces, seed))
    }

    /// One template alone, for a command.
    pub(crate) fn single(
        &self,
        name: &str,
        at: Point,
        turn: Turn,
        mirror: Mirror,
        whole: f64,
        seed: u64,
    ) -> Result<Site> {
        let rot = (whole < 1.0).then_some(Processor::Rot(whole, None));
        let processors: Arc<[Processor]> = rot.into_iter().collect();
        let block = Block {
            name: name.to_owned(),
            processors: &processors,
            turn,
            mirror,
            pivot: [0, 0],
            look: 0,
            waterlog: true,
            legacy: false,
        };
        let piece = self.put(block, at)?;
        Ok(Site::of(name, vec![piece], seed).ok_or("an empty template")?)
    }

    pub(super) fn put(&self, block: Block<'_>, at: Point) -> Result<Piece> {
        let size = self.template(&block.name)?.size;
        Ok(Piece {
            element: Arc::new(Element::Single {
                location: block.name,
                processors: Arc::clone(block.processors),
                rigid: true,
                legacy: block.legacy,
                waterlog: None,
            }),
            at,
            turn: block.turn,
            mirror: block.mirror,
            pivot: block.pivot,
            bounds: Bounds::of(size, at, block.mirror, block.turn, block.pivot),
            ground: 1,
            waterlog: block.waterlog,
            look: block.look,
        })
    }

    fn own(
        &self,
        kind: &str,
        value: &Value,
        [x, z]: [i32; 2],
        terrain: &dyn Terrain,
        dice: &mut Dice,
    ) -> Result<Vec<Piece>> {
        let none: Arc<[Processor]> = Arc::from([]);
        let turn = Turn(dice.below(4) as u8);
        match kind {
            "igloo" => {
                let part = |name: &str, pivot, offset: Point, depth: i32| -> Result<Piece> {
                    let at = [x + offset[0], offset[1] - depth, z + offset[2]];
                    let block = Block {
                        name: format!("igloo/{name}"),
                        processors: &none,
                        turn,
                        mirror: Mirror::None,
                        pivot,
                        look: 0,
                        waterlog: false,
                        legacy: false,
                    };
                    self.put(block, at)
                };
                // All parts follow the ground at the entrance of the house.
                let door = carry([3, 0, 5], Mirror::None, turn, [3, 5]);
                let ground = terrain.surface(x + door[0], z + door[2]);
                let mut pieces = Vec::new();
                if dice.below(2) == 0 {
                    let depth = dice.below(8) as i32 + 4;
                    pieces.push(part("bottom", [3, 7], [0, ground - 3, -2], depth * 3)?);
                    for step in 0..depth - 1 {
                        pieces.push(part("middle", [1, 1], [2, ground - 3, 4], step * 3)?);
                    }
                }
                pieces.push(part("top", [3, 5], [0, ground, 0], 0)?);
                Ok(pieces)
            }
            "shipwreck" => {
                let beached = value["is_beached"] == true;
                let mut names = self.templates_in("shipwreck/");
                names.retain(|name| !beached || !name.contains("upsidedown"));
                let name = names[dice.below(names.len() as u32) as usize].clone();
                let look = dice.below(self.template(&name)?.palettes.len() as u32) as usize;
                let block = Block {
                    name,
                    processors: &none,
                    turn,
                    mirror: Mirror::None,
                    pivot: [4, 15],
                    look,
                    waterlog: true,
                    legacy: true,
                };
                let mut piece = self.put(block, [x, 0, z])?;
                let columns = columns(&piece.bounds);
                let y = if beached {
                    let lowest = columns.iter().map(|[x, z]| terrain.surface(*x, *z) + 1);
                    lowest.min().unwrap_or(64) - piece.bounds.height() / 2 - dice.below(3) as i32
                } else {
                    let floors = columns.iter().map(|[x, z]| terrain.floor(*x, *z) + 1);
                    floors.sum::<i32>() / columns.len().max(1) as i32
                };
                lift(&mut piece, y);
                Ok(vec![piece])
            }
            "ocean_ruin" => self.ocean_ruin(value, [x, z], terrain, dice),
            "nether_fossil" => {
                let number = dice.below(14) + 1;
                let (px, pz) = (x + dice.below(16) as i32, z + dice.below(16) as i32);
                let block = Block {
                    name: format!("nether_fossils/fossil_{number}"),
                    processors: &none,
                    turn,
                    mirror: Mirror::None,
                    pivot: [0, 0],
                    look: 0,
                    waterlog: false,
                    legacy: true,
                };
                let ground = terrain.floor(px, pz);
                if ground <= 32 {
                    return Ok(Vec::new());
                }
                Ok(vec![self.put(block, [px, ground, pz])?])
            }
            "ruined_portal" => self.ruined_portal(value, [x, z], terrain, dice),
            "mineshaft" => {
                let mesa = value["mineshaft_type"] == "mesa";
                Ok(shafts::assemble([x, z], mesa, terrain, SEA, dice))
            }
            "stronghold" => Ok(halls::stronghold([x, z], SEA, terrain.heights()[0], dice)),
            "fortress" => Ok(halls::fortress([x, z], dice)),
            "buried_treasure" => {
                let at = [x + 9, 90, z + 9];
                let bounds = Bounds { min: at, max: at };
                Ok(vec![halls::piece(Element::Treasure, bounds, Way::North)])
            }
            "desert_pyramid" | "jungle_temple" | "swamp_hut" => {
                let (name, size) = match kind {
                    "desert_pyramid" => ("temple/desert", [21, 15, 21]),
                    "jungle_temple" => ("temple/jungle", [12, 10, 15]),
                    _ => ("temple/swamp_hut", [7, 7, 9]),
                };
                let way = Way::any(dice);
                let mut bounds = super::draw::alone([x, z], 0, size, way);
                let (x, z) = (bounds.min[0]..=bounds.max[0], bounds.min[2]..=bounds.max[2]);
                let ground = x.flat_map(|x| z.clone().map(move |z| [x, z]));
                let ground: Vec<_> = ground.map(|[x, z]| terrain.surface(x, z) + 1).collect();
                let y = if kind == "desert_pyramid" {
                    // It stands on the lowest place and a bit deeper.
                    ground.iter().min().copied().unwrap_or(64) - dice.below(3) as i32
                } else {
                    ground.iter().sum::<i32>() / ground.len().max(1) as i32
                };
                bounds = bounds.moved([0, y, 0]);
                Ok(vec![halls::piece(
                    Element::Drawn(name, Arc::from([])),
                    bounds,
                    way,
                )])
            }
            _ => Ok(Vec::new()),
        }
    }

    fn templates_in(&self, folder: &str) -> Vec<String> {
        let mut names = self.template_names(folder);
        names.sort();
        names
    }

    fn ocean_ruin(
        &self,
        value: &Value,
        [x, z]: [i32; 2],
        terrain: &dyn Terrain,
        dice: &mut Dice,
    ) -> Result<Vec<Piece>> {
        let warm = value["biome_temp"] == "warm";
        let chance = |key: &str| value[key].as_f64().unwrap_or(0.0);
        let big = dice.unit() <= chance("large_probability");
        let mut pieces = Vec::new();
        let mut ruin = |at: [i32; 2], turn: Turn, big: bool, dice: &mut Dice| -> Result<()> {
            let folder = if big { "big_" } else { "" };
            let (looks, solid): (&[(&str, f64)], f64) = if warm {
                (&[("warm", 1.0)], if big { 0.9 } else { 0.8 })
            } else {
                (&[("brick", 0.8), ("cracked", 0.7), ("mossy", 0.5)], 1.0)
            };
            let names: Vec<_> = self
                .templates_in("underwater_ruin/")
                .into_iter()
                .filter(|name| name.starts_with(&format!("underwater_ruin/{folder}{}", looks[0].0)))
                .collect();
            if names.is_empty() {
                return Ok(());
            }
            let first = &names[dice.below(names.len() as u32) as usize];
            for (look, share) in looks {
                let processors: Arc<[Processor]> =
                    Arc::from([Processor::Rot(share * if warm { solid } else { 1.0 }, None)]);
                let name = first.replace(looks[0].0, look);
                if !self.has_template(&name) {
                    continue;
                }
                let block = Block {
                    name,
                    processors: &processors,
                    turn,
                    mirror: Mirror::None,
                    pivot: [0, 0],
                    look: 0,
                    waterlog: true,
                    legacy: true,
                };
                let mut piece = self.put(block, [at[0], 0, at[1]])?;
                let low = columns(&piece.bounds)
                    .iter()
                    .map(|[x, z]| terrain.floor(*x, *z) + 1)
                    .min();
                lift(&mut piece, low.unwrap_or(40));
                pieces.push(piece);
            }
            Ok(())
        };
        ruin([x, z], Turn(dice.below(4) as u8), big, dice)?;
        if big && dice.unit() <= chance("cluster_probability") {
            // Smaller ones around it.
            let around = [
                [-16, -16],
                [-16, 0],
                [-16, 17],
                [0, -16],
                [0, 17],
                [17, -16],
                [17, 0],
                [17, 17],
            ];
            for _ in 0..4 + dice.below(4) {
                let [dx, dz] = around[dice.below(8) as usize];
                let at = [x + dx + dice.below(8) as i32, z + dz + dice.below(8) as i32];
                ruin(at, Turn(dice.below(4) as u8), false, dice)?;
            }
        }
        // Two that fell on the same place would only destroy each other.
        let mut kept: Vec<Piece> = Vec::new();
        for piece in pieces {
            let same = |other: &Piece| other.at == piece.at;
            if kept
                .iter()
                .all(|other| same(other) || !other.bounds.touches(&piece.bounds))
            {
                kept.push(piece);
            }
        }
        Ok(kept)
    }

    fn ruined_portal(
        &self,
        value: &Value,
        [x, z]: [i32; 2],
        terrain: &dyn Terrain,
        dice: &mut Dice,
    ) -> Result<Vec<Piece>> {
        let setups = value["setups"].as_array().ok_or("a portal has no setup")?;
        let weight = |setup: &Value| setup["weight"].as_f64().unwrap_or(1.0);
        let mut left = dice.unit() * setups.iter().map(weight).sum::<f64>();
        let setup = setups
            .iter()
            .find(|setup| {
                left -= weight(setup);
                left < 0.0
            })
            .or(setups.last())
            .ok_or("a portal has no setup")?;
        let number = |key: &str| setup[key].as_f64().unwrap_or(0.0);
        let hollow = dice.unit() < number("air_pocket_probability");
        let name = if dice.unit() < 0.05 {
            format!("ruined_portal/giant_portal_{}", dice.below(3) + 1)
        } else {
            format!("ruined_portal/portal_{}", dice.below(10) + 1)
        };
        let state = |name: &str| parse_state(&self.blocks, name);
        let rule = |from: &str, chance: f64, to: &str| -> Result<Rule> {
            Ok(Rule {
                input: Test::Block(format!("minecraft:{from}"), chance),
                location: Test::Always,
                far: None,
                output: state(to)?,
                loot: None,
            })
        };
        let place = setup["placement"].as_str().unwrap_or_default();
        let nether = place == "in_nether";
        let mut rules = vec![rule("gold_block", 0.3, "air")?];
        if place == "on_ocean_floor" {
            rules.push(rule("lava", 1.0, "magma_block")?);
        } else if !nether {
            rules.push(rule("lava", 0.2, "magma_block")?);
        }
        if !nether {
            rules.push(rule("netherrack", 0.07, "magma_block")?);
        }
        let moss = number("mossiness");
        rules.push(rule("obsidian", 0.15, "crying_obsidian")?);
        if setup["replace_with_blackstone"] == true {
            rules.push(rule("stone_bricks", 0.5, "polished_blackstone_bricks")?);
            rules.push(rule(
                "stone_bricks",
                1.0,
                "cracked_polished_blackstone_bricks",
            )?);
            rules.push(rule(
                "chiseled_stone_bricks",
                1.0,
                "chiseled_polished_blackstone",
            )?);
        } else {
            rules.push(rule("stone_bricks", 0.5 * moss, "mossy_stone_bricks")?);
            rules.push(rule(
                "stone_bricks",
                0.5 * (1.0 - moss),
                "cracked_stone_bricks",
            )?);
        }
        let processors: Arc<[Processor]> = Arc::from([
            Processor::Rules(rules),
            Processor::Protected(HashSet::from(["minecraft:bedrock".to_owned()])),
        ]);
        let size = self.template(&name)?.size;
        let block = Block {
            name,
            processors: &processors,
            turn: Turn(dice.below(4) as u8),
            mirror: if dice.below(2) == 0 {
                Mirror::None
            } else {
                Mirror::FrontBack
            },
            pivot: [size[0] / 2, size[2] / 2],
            look: 0,
            waterlog: place == "on_ocean_floor",
            legacy: !hollow,
        };
        let mut piece = self.put(block, [x, 0, z])?;
        let center = [0, 2].map(|axis| (piece.bounds.min[axis] + piece.bounds.max[axis]) / 2);
        let height = piece.bounds.height();
        let top = match place {
            "on_ocean_floor" => terrain.floor(center[0], center[1]),
            _ => terrain.surface(center[0], center[1]),
        };
        let between = |low: i32, high: i32, dice: &mut Dice| {
            low + dice.below((high - low + 1).max(1) as u32) as i32
        };
        let [bottom, _] = terrain.heights();
        let y = match place {
            "underground" => between(bottom + 15, (top - height).max(bottom + 15), dice),
            "in_mountain" => between(70.min(top - height), top - height, dice),
            "partly_buried" => top - height + between(2, 8, dice),
            "in_nether" => terrain.floor(center[0], center[1]),
            _ => {
                // On a slope it stands where most of its corners touch.
                let corners = columns(&piece.bounds);
                let floors = corners.iter().map(|[x, z]| match place {
                    "on_ocean_floor" => terrain.floor(*x, *z),
                    _ => terrain.surface(*x, *z),
                });
                floors.min().unwrap_or(top).max(top - 6)
            }
        };
        lift(&mut piece, y);
        Ok(vec![piece])
    }
}

/// A few columns below a building: its corners and its middle.
fn columns(bounds: &Bounds) -> [[i32; 2]; 5] {
    let [x0, _, z0] = bounds.min;
    let [x1, _, z1] = bounds.max;
    [
        [x0, z0],
        [x1, z0],
        [x0, z1],
        [x1, z1],
        [(x0 + x1) / 2, (z0 + z1) / 2],
    ]
}

/// Moves a piece so that its lowest layer has this height.
fn lift(piece: &mut Piece, y: i32) {
    let up = y - piece.bounds.min[1];
    piece.at[1] += up;
    piece.bounds = piece.bounds.moved([0, up, 0]);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn chance_is_the_one_of_java() {
        // new java.util.Random(42): nextInt(10) three times.
        let mut chance = Chance::new(42);
        assert_eq!([0; 3].map(|_: i32| chance.below(10)), [0, 3, 8]);
        // new java.util.Random(0).nextLong()
        assert_eq!(Chance::new(0).long(), -4_962_768_465_676_381_896);
    }

    #[test]
    fn every_cell_has_one_spot_inside() {
        let placement = Placement {
            spacing: 34,
            separation: 8,
            triangular: false,
            salt: 10_387_312,
            frequency: 1.0,
            method: "default".into(),
            away: None,
            rings: None,
        };
        for x in -4..4 {
            for z in -4..4 {
                let spot = placement.spot(12345, [x, z]);
                assert_eq!(placement.cell(spot), [x, z]);
                assert!((0..26).contains(&(spot[0] - x * 34)));
            }
        }
    }
}
