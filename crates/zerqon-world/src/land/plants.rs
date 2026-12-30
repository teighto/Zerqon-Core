//! Everything that grows on the land and in the water, and what lies around there.
//! A thing that reaches into other chunks is worked out again for each of them.
use super::climate::{Column, LandBiome as B};
use super::ground::{Dice, Material as M};
use super::{Canvas, REACH};
use crate::normal::hash;
use crate::{MIN_Y, NORMAL_SEA_LEVEL};
use zerqon_blocks::trees::{Part, Tree};

const SEA: i32 = NORMAL_SEA_LEVEL;
/// One tree at most in a square of this size.
const CELL: i64 = 4;

/// How many trees a chunk has, and which ones.
fn woods(biome: B) -> (f64, &'static [(i32, Tree)]) {
    use Tree::*;
    const MIXED: &[(i32, Tree)] = &[(7, Oak), (2, Birch), (1, FancyOak)];
    const NORTH: &[(i32, Tree)] = &[(2, Spruce), (1, Pine)];
    const WINDY: &[(i32, Tree)] = &[(66, Spruce), (10, FancyOak), (24, Oak)];
    const DRY: &[(i32, Tree)] = &[(4, Acacia), (1, Oak)];
    match biome {
        B::Plains | B::SunflowerPlains => (0.05, &[(2, Oak), (1, FancyOak)]),
        B::Forest => (10.0, MIXED),
        B::FlowerForest => (6.0, MIXED),
        B::BirchForest => (10.0, &[(1, Birch)]),
        B::OldGrowthBirchForest => (10.0, &[(1, Birch), (1, TallBirch)]),
        B::DarkForest => (
            14.5,
            &[
                (62, DarkOak),
                (22, Oak),
                (6, Birch),
                (3, FancyOak),
                (5, RedMushroom),
                (3, BrownMushroom),
            ],
        ),
        B::PaleGarden => (13.0, &[(1, PaleOak)]),
        B::DappledForest => (
            6.0,
            &[
                (200, RedPoplar),
                (240, OrangePoplar),
                (90, YellowPoplar),
                (27, Spruce),
            ],
        ),
        B::Taiga | B::SnowyTaiga | B::Grove => (10.0, NORTH),
        B::OldGrowthSpruceTaiga => (10.0, &[(1, MegaSpruce), (1, Pine), (1, Spruce)]),
        B::OldGrowthPineTaiga => (
            10.0,
            &[(3, MegaSpruce), (31, MegaPine), (33, Pine), (33, Spruce)],
        ),
        B::SnowyPlains | B::IceSpikes => (0.1, &[(1, Spruce)]),
        B::WindsweptHills | B::WindsweptGravellyHills => (0.15, WINDY),
        B::WindsweptForest => (3.1, WINDY),
        B::Savanna => (1.1, DRY),
        B::SavannaPlateau | B::WindsweptSavanna => (2.1, DRY),
        B::Jungle => (
            14.0,
            &[
                (10, FancyOak),
                (25, JungleBush),
                (33, MegaJungle),
                (32, Jungle),
            ],
        ),
        B::SparseJungle => (2.1, &[(10, FancyOak), (45, JungleBush), (45, Jungle)]),
        B::BambooJungle => (5.0, &[(5, FancyOak), (15, JungleBush), (80, MegaJungle)]),
        B::Swamp => (2.1, &[(1, SwampOak)]),
        B::MangroveSwamp => (14.0, &[(1, Mangrove)]),
        B::CherryGrove => (8.0, &[(1, Cherry)]),
        B::Meadow => (0.02, &[(1, FancyOak), (1, TallBirch)]),
        B::WoodedBadlands => (5.1, &[(1, Oak)]),
        B::MushroomFields => (1.0, &[(1, RedMushroom), (1, BrownMushroom)]),
        _ => (0.0, &[]),
    }
}

/// How often a trunk lies on the ground of a chunk, and of which tree it was.
fn fallen(biome: B) -> (f64, Tree) {
    match biome {
        B::DappledForest => (0.9, Tree::OrangePoplar),
        B::Forest | B::DarkForest => (0.12, Tree::Oak),
        B::BirchForest | B::OldGrowthBirchForest => (0.12, Tree::Birch),
        B::Taiga | B::SnowyTaiga | B::OldGrowthPineTaiga | B::OldGrowthSpruceTaiga => {
            (0.12, Tree::Spruce)
        }
        B::Jungle | B::SparseJungle => (0.2, Tree::PlainJungle),
        _ => (0.0, Tree::Oak),
    }
}

/// What the ground below a plant has to be.
#[derive(Clone, Copy, PartialEq)]
enum Bed {
    Soil,
    /// Soil, sand and baked clay.
    Dry,
    Sand,
    /// The edge of water.
    Bank,
    /// Podzol and mycelium, or the shade of a tree.
    Shade,
    /// The water itself.
    Water,
    /// Pale moss.
    Moss,
}

#[derive(Clone, Copy)]
enum Plant {
    /// One of these.
    Any(&'static [M]),
    /// The same kind for a whole stretch of land.
    Drift(&'static [M]),
    /// One of these pairs, the lower half first.
    Tall(&'static [[M; 2]]),
    Cactus,
    Cane,
    Bamboo,
}

/// A loose group of plants.
struct Patch {
    /// How many of them a chunk has.
    count: f64,
    tries: i32,
    plant: Plant,
    bed: Bed,
}

const fn patch(count: f64, tries: i32, plant: Plant, bed: Bed) -> Patch {
    Patch {
        count,
        tries,
        plant,
        bed,
    }
}

const PETALS: Plant = Plant::Any(&[M::Petals1, M::Petals2, M::Petals3, M::Petals4]);
const WILD: Plant = Plant::Any(&[
    M::Wildflowers1,
    M::Wildflowers2,
    M::Wildflowers3,
    M::Wildflowers4,
]);
const LITTER: [M; 4] = [M::Litter1, M::Litter2, M::Litter3, M::Litter4];
const GRASS: Plant = Plant::Any(&[M::ShortGrass]);
const FERNS: Plant = Plant::Any(&[M::Fern, M::Fern, M::Fern, M::Fern, M::ShortGrass]);
const JUNGLE: Plant = Plant::Any(&[M::ShortGrass, M::ShortGrass, M::ShortGrass, M::Fern]);
const DRY_GRASS: Plant = Plant::Any(&[M::ShortDryGrass, M::TallDryGrass]);
const TALL_GRASS: Plant = Plant::Tall(&[[M::TallGrass, M::TallGrassTop]]);
const LARGE_FERN: Plant = Plant::Tall(&[[M::LargeFern, M::LargeFernTop]]);
const FLOWERS: Plant = Plant::Any(&[M::Poppy, M::Poppy, M::Dandelion]);
const TALL_FLOWERS: Plant = Plant::Tall(&[
    [M::Lilac, M::LilacTop],
    [M::RoseBush, M::RoseBushTop],
    [M::Peony, M::PeonyTop],
]);
const FOREST_DRIFT: Plant = Plant::Drift(&[
    M::Dandelion,
    M::Poppy,
    M::Allium,
    M::AzureBluet,
    M::RedTulip,
    M::OrangeTulip,
    M::WhiteTulip,
    M::PinkTulip,
    M::OxeyeDaisy,
    M::Cornflower,
    M::LilyOfTheValley,
]);
const MEADOW_DRIFT: Plant = Plant::Drift(&[
    M::Allium,
    M::Poppy,
    M::AzureBluet,
    M::Dandelion,
    M::Cornflower,
    M::OxeyeDaisy,
    M::ShortGrass,
]);
const PLAIN_FLOWERS: Plant = Plant::Any(&[
    M::Dandelion,
    M::Dandelion,
    M::Dandelion,
    M::Poppy,
    M::AzureBluet,
    M::OxeyeDaisy,
    M::Cornflower,
]);
const TULIPS: Plant = Plant::Drift(&[M::OrangeTulip, M::RedTulip, M::PinkTulip, M::WhiteTulip]);

/// The plants of a biome, roughly as many as in the original.
fn patches(biome: B) -> Vec<Patch> {
    use Plant::{Any, Bamboo, Cactus, Cane, Tall};
    let mut all = vec![
        patch(1.0 / 300.0, 24, Any(&[M::Pumpkin]), Bed::Soil),
        patch(0.02, 24, Any(&[M::BrownMushroom]), Bed::Shade),
        patch(0.01, 24, Any(&[M::RedMushroom]), Bed::Shade),
    ];
    let cane = match biome {
        B::Desert => 1.0,
        B::Badlands | B::ErodedBadlands | B::WoodedBadlands => 0.6,
        B::Swamp => 0.4,
        _ => 0.17,
    };
    all.push(patch(cane, 24, Cane, Bed::Bank));
    let bushes = if biome == B::Swamp { 1.5 } else { 0.4 };
    all.push(patch(bushes, 12, Any(&[M::FireflyBush]), Bed::Bank));
    // Few or many tufts, by the noise of the place, are left to the caller.
    let grass = match biome {
        B::Plains | B::SunflowerPlains | B::CherryGrove | B::Meadow => 8.0,
        B::Forest
        | B::BirchForest
        | B::OldGrowthBirchForest
        | B::DarkForest
        | B::PaleGarden
        | B::DappledForest => 2.0,
        B::Savanna | B::SavannaPlateau => 20.0,
        B::Swamp | B::MangroveSwamp | B::WindsweptSavanna => 5.0,
        B::Jungle
        | B::SparseJungle
        | B::BambooJungle
        | B::Taiga
        | B::SnowyTaiga
        | B::OldGrowthPineTaiga
        | B::OldGrowthSpruceTaiga
        | B::MushroomFields => 0.0,
        _ => 1.0,
    };
    all.push(patch(grass, 8, GRASS, Bed::Soil));
    let mut more = |list: Vec<Patch>| all.extend(list);
    match biome {
        B::Plains => more(vec![
            patch(0.25, 24, PLAIN_FLOWERS, Bed::Soil),
            patch(0.08, 20, TULIPS, Bed::Soil),
            patch(0.12, 24, TALL_GRASS, Bed::Soil),
            patch(0.2, 6, Any(&[M::Bush]), Bed::Soil),
        ]),
        B::SunflowerPlains => more(vec![
            patch(0.6, 24, Tall(&[[M::Sunflower, M::SunflowerTop]]), Bed::Soil),
            patch(0.25, 24, PLAIN_FLOWERS, Bed::Soil),
            patch(0.12, 24, TALL_GRASS, Bed::Soil),
        ]),
        B::Forest | B::DarkForest => more(vec![
            patch(0.12, 24, TALL_FLOWERS, Bed::Soil),
            patch(0.05, 24, Any(&[M::LilyOfTheValley]), Bed::Soil),
            patch(0.05, 16, FLOWERS, Bed::Soil),
            patch(0.2, 6, Any(&[M::Bush]), Bed::Soil),
        ]),
        B::BirchForest | B::OldGrowthBirchForest => more(vec![
            patch(0.12, 24, TALL_FLOWERS, Bed::Soil),
            patch(1.2, 16, WILD, Bed::Soil),
            patch(0.05, 16, FLOWERS, Bed::Soil),
            patch(0.2, 6, Any(&[M::Bush]), Bed::Soil),
        ]),
        B::FlowerForest => more(vec![
            patch(2.6, 24, FOREST_DRIFT, Bed::Soil),
            patch(0.4, 24, TALL_FLOWERS, Bed::Soil),
        ]),
        B::DappledForest => more(vec![
            patch(1.5, 4, Any(&[M::RedShrub]), Bed::Soil),
            patch(0.4, 24, Any(&[M::BrownMushroom]), Bed::Shade),
        ]),
        B::PaleGarden => more(vec![
            patch(0.25, 24, Any(&[M::Eyeblossom]), Bed::Soil),
            patch(4.0, 24, Any(&[M::PaleMossCarpet]), Bed::Moss),
        ]),
        B::Taiga | B::SnowyTaiga => {
            let berries = if biome == B::Taiga { 0.06 } else { 0.01 };
            more(vec![
                patch(3.0, 8, FERNS, Bed::Soil),
                patch(0.2, 24, LARGE_FERN, Bed::Soil),
                patch(berries, 24, Any(&[M::SweetBerries]), Bed::Soil),
                patch(0.03, 16, FLOWERS, Bed::Soil),
                patch(0.25, 20, Any(&[M::BrownMushroom]), Bed::Shade),
            ]);
        }
        B::OldGrowthPineTaiga | B::OldGrowthSpruceTaiga => more(vec![
            patch(7.0, 8, FERNS, Bed::Soil),
            patch(0.3, 24, LARGE_FERN, Bed::Soil),
            patch(0.06, 24, Any(&[M::SweetBerries]), Bed::Soil),
            patch(1.0, 1, Any(&[M::DeadBush]), Bed::Dry),
            patch(0.6, 16, Any(&[M::BrownMushroom]), Bed::Shade),
            patch(0.3, 16, Any(&[M::RedMushroom]), Bed::Shade),
        ]),
        B::Savanna | B::SavannaPlateau => more(vec![
            patch(1.2, 24, TALL_GRASS, Bed::Soil),
            patch(0.1, 16, FLOWERS, Bed::Soil),
        ]),
        B::Jungle | B::SparseJungle => {
            let lush = biome == B::Jungle;
            more(vec![
                patch(if lush { 25.0 } else { 14.0 }, 8, JUNGLE, Bed::Soil),
                patch(
                    if lush { 0.17 } else { 0.03 },
                    16,
                    Any(&[M::Melon]),
                    Bed::Soil,
                ),
                patch(if lush { 0.3 } else { 0.0 }, 10, Bamboo, Bed::Soil),
                patch(0.2, 16, FLOWERS, Bed::Soil),
            ]);
        }
        B::BambooJungle => more(vec![
            patch(8.0, 14, Bamboo, Bed::Soil),
            patch(20.0, 8, JUNGLE, Bed::Soil),
            patch(0.17, 16, Any(&[M::Melon]), Bed::Soil),
        ]),
        B::Swamp => more(vec![
            patch(0.12, 16, Any(&[M::BlueOrchid]), Bed::Soil),
            patch(4.0, 10, Any(&[M::LilyPad]), Bed::Water),
            patch(1.0, 1, Any(&[M::DeadBush]), Bed::Dry),
            patch(0.6, 16, Any(&[M::BrownMushroom]), Bed::Shade),
            patch(0.3, 16, Any(&[M::RedMushroom]), Bed::Shade),
        ]),
        B::MangroveSwamp => more(vec![
            patch(2.0, 10, Any(&[M::LilyPad]), Bed::Water),
            patch(1.0, 1, Any(&[M::DeadBush]), Bed::Dry),
        ]),
        B::CherryGrove => more(vec![patch(6.0, 24, PETALS, Bed::Soil)]),
        B::Meadow => more(vec![
            patch(1.0, 24, MEADOW_DRIFT, Bed::Soil),
            patch(0.6, 24, TALL_GRASS, Bed::Soil),
            patch(0.4, 16, WILD, Bed::Soil),
        ]),
        B::Desert => more(vec![
            patch(0.5, 8, Cactus, Bed::Sand),
            patch(2.0, 1, Any(&[M::DeadBush]), Bed::Dry),
            patch(0.34, 16, DRY_GRASS, Bed::Dry),
        ]),
        B::Badlands | B::ErodedBadlands | B::WoodedBadlands => more(vec![
            patch(0.7, 8, Cactus, Bed::Sand),
            patch(8.0, 1, Any(&[M::DeadBush]), Bed::Dry),
            patch(0.17, 16, DRY_GRASS, Bed::Dry),
        ]),
        B::MushroomFields => more(vec![
            patch(0.6, 16, Any(&[M::BrownMushroom]), Bed::Shade),
            patch(0.6, 16, Any(&[M::RedMushroom]), Bed::Shade),
        ]),
        _ => more(vec![patch(0.03, 16, FLOWERS, Bed::Soil)]),
    }
    all
}

/// Turns an average into a whole number.
fn whole(dice: &mut Dice, count: f64) -> i32 {
    count.floor() as i32 + i32::from(dice.chance(count.fract()))
}

impl Canvas<'_> {
    pub(super) fn plants(&mut self) {
        let mut littered = Vec::new();
        self.woods(&mut littered);
        self.undergrowth();
        self.untangle();
        self.landmarks();
        self.sea();
        self.meadows();
        self.litter(&littered);
    }

    fn dice(&self, x: i64, salt: i64, z: i64) -> Dice {
        Dice(hash(self.land.seed ^ 0x0070_6c61_6e74, x, salt, z))
    }

    /// Whether the natural ground is still there, without a cave or a building.
    fn untouched(&self, x: i64, z: i64) -> Option<Column> {
        let column = self.column(x, z)?;
        let burnt = |pool: &[i64; 2]| (pool[0] - x).abs().max((pool[1] - z).abs()) < 8;
        let open = column.dry && self.land.cave(x, column.height, z);
        let open = open || self.pools.iter().any(burnt);
        (!open && !column.moved && !self.shaping.clear(x, z)).then_some(column)
    }

    fn fertile(&self, x: i64, z: i64, column: Column) -> bool {
        let steep = self.steep(x, z);
        let top = self.land.skin(x, column.height, z, column, steep);
        matches!(
            top,
            Some(
                M::Grass
                    | M::Dirt
                    | M::CoarseDirt
                    | M::Podzol
                    | M::Mycelium
                    | M::Mud
                    | M::PaleMoss
                    | M::SnowBlock
                    | M::Clay
            )
        )
    }

    fn cells(&self) -> impl Iterator<Item = [i64; 2]> + use<> {
        let [x, z] = self.origin.map(|at| {
            (
                (at - REACH).div_euclid(CELL),
                (at + 15 + REACH).div_euclid(CELL),
            )
        });
        (x.0..=x.1).flat_map(move |cx| (z.0..=z.1).map(move |cz| [cx, cz]))
    }

    fn woods(&mut self, littered: &mut Vec<[i64; 2]>) {
        for [cx, cz] in self.cells() {
            let mut dice = self.dice(cx, 1, cz);
            let x = cx * CELL + i64::from(dice.below(3));
            let z = cz * CELL + i64::from(dice.below(3));
            let Some(column) = self.untouched(x, z) else {
                continue;
            };
            // The trees of the open land come first, then those over lush caves.
            if dice.chance(0.08) && column.height > SEA && self.land.strata(x, z).has(B::LushCaves)
            {
                let seed = dice.next();
                if self.plant(Tree::Azalea, [x, z], seed) {
                    self.roots([x, z], column.height);
                }
                continue;
            }
            let (count, kinds) = woods(column.biome);
            if !dice.chance(count / 16.0) {
                continue;
            }
            if column.biome == B::WoodedBadlands && column.height < 80 {
                continue;
            }
            let mut pick = dice.below(kinds.iter().map(|kind| kind.0).sum());
            let kind = kinds.iter().find(|kind| {
                pick -= kind.0;
                pick < 0
            });
            let Some(&(_, tree)) = kind else {
                continue;
            };
            let seed = dice.next();
            if self.plant(tree, [x, z], seed)
                && matches!(column.biome, B::Forest | B::DarkForest | B::DappledForest)
            {
                littered.push([x, z]);
            }
        }
    }

    /// Dirt with roots, from an azalea down to the cave below it.
    fn roots(&mut self, [x, z]: [i64; 2], ground: i32) {
        if self.index(x, ground, z).is_none() {
            return;
        }
        let cave = (ground - 100..ground - 4)
            .rev()
            .find(|&y| self.is([x, i64::from(y), z], M::Air));
        let Some(cave) = cave else { return };
        for y in cave + 1..=ground {
            self.put(x, y, z, M::RootedDirt);
        }
        self.put(x, cave, z, M::HangingRoots);
    }

    /// Low bushes between the giants of a jungle.
    fn undergrowth(&mut self) {
        for [cx, cz] in self.cells() {
            let mut dice = self.dice(cx, 2, cz);
            let x = cx * CELL + i64::from(dice.below(4));
            let z = cz * CELL + i64::from(dice.below(4));
            let chance = match self.column(x, z).map(|column| column.biome) {
                Some(B::Jungle) => 0.55,
                Some(B::BambooJungle) => 0.1,
                _ => continue,
            };
            if dice.chance(chance) && self.untouched(x, z).is_some() {
                let seed = dice.next();
                self.plant(Tree::JungleBush, [x, z], seed);
            }
        }
    }

    /// Returns false where the tree does not find its ground.
    fn plant(&mut self, tree: Tree, [x, z]: [i64; 2], seed: u64) -> bool {
        let side = i64::from(tree.wide());
        let feet = (0..=side).flat_map(|dx| (0..=side).map(move |dz| [x + dx, z + dz]));
        let feet: Vec<_> = feet.collect();
        let mut low = i32::MAX;
        let mut high = i32::MIN;
        for &[x, z] in &feet {
            let Some(column) = self.untouched(x, z) else {
                return false;
            };
            if !self.fertile(x, z, column) {
                return false;
            }
            low = low.min(column.height);
            high = high.max(column.height);
        }
        let deepest = match tree {
            Tree::Mangrove => SEA - 4,
            Tree::SwampOak => SEA - 2,
            _ => SEA,
        };
        if low < deepest || high - low > 2 {
            return false;
        }
        let palette = &self.land.palette;
        let [air, water, mud, wet, muddy] =
            [M::Air, M::Water, M::Mud, M::WetRoots, M::MuddyRoots].map(|kind| palette.block(kind));
        let vines = Part::all().filter(|part| matches!(part, Part::Vine(_) | Part::Moss(_)));
        let vines: Vec<_> = vines.map(|part| palette.part(tree, part)).collect();
        for ([dx, dy, dz], part) in tree.shape(seed) {
            let at = [x + i64::from(dx), z + i64::from(dz)];
            let y = high + 1 + dy;
            let Some(old) = self.get(at[0], y, at[1]).or_else(|| self.beside(at, y)) else {
                continue;
            };
            let leaf = palette.is_leaf(old);
            let new = palette.part(tree, part);
            let new = match part {
                Part::Root if old == water => wet,
                Part::Root if old == mud => muddy,
                Part::Root | Part::Log(_) if old == water => new,
                Part::Log(_) | Part::Stem | Part::Cap(_) | Part::Root
                    if old == air || leaf || vines.contains(&old) =>
                {
                    new
                }
                _ if old == air => new,
                _ => continue,
            };
            if self.index(at[0], y, at[1]).is_some() {
                self.set(at[0], y, at[1], new);
            } else {
                self.edge.insert([at[0], i64::from(y), at[1]], new);
            }
        }
        let podzol = matches!(tree, Tree::MegaPine | Tree::MegaSpruce);
        if tree != Tree::Mangrove {
            let log = palette.part(tree, Part::Log(zerqon_blocks::trees::Axis::Y));
            for &[x, z] in &feet {
                let Some(column) = self.column(x, z) else {
                    continue;
                };
                if tree.wide() {
                    for y in column.height + 1..=high {
                        self.set(x, y, z, log);
                    }
                }
                self.replace([x, z], column.height, &[M::Grass, M::Podzol], M::Dirt);
            }
        }
        if podzol {
            for dx in -4..=5 {
                for dz in -4..=5 {
                    let [x, z] = [x + dx, z + dz];
                    let near = (2 * dx - 1).pow(2) + (2 * dz - 1).pow(2) < 70;
                    let odd = hash(self.land.seed, x, 77, z).is_multiple_of(5);
                    if let Some(column) = self.column(x, z)
                        && near
                        && !odd
                    {
                        self.replace([x, z], column.height, &[M::Grass], M::Podzol);
                    }
                }
            }
        }
        true
    }

    /// A block of the row around the chunk, as far as trees care.
    fn beside(&self, [x, z]: [i64; 2], y: i32) -> Option<u32> {
        let near = [x - self.origin[0], z - self.origin[1]];
        if near.iter().any(|at| !(-1..=16).contains(at)) {
            return None;
        }
        if let Some(&state) = self.edge.get(&[x, i64::from(y), z]) {
            return Some(state);
        }
        let height = self.column(x, z)?.height;
        let kind = match y {
            y if y <= height => M::Stone,
            y if y <= SEA => M::Water,
            _ => M::Air,
        };
        Some(self.land.palette.block(kind))
    }

    /// Takes away vines that lost their hold to another tree.
    fn untangle(&mut self) {
        use zerqon_blocks::Direction;
        let palette = &self.land.palette;
        let sides = [
            (Direction::North, [0, -1]),
            (Direction::South, [0, 1]),
            (Direction::West, [-1, 0]),
            (Direction::East, [1, 0]),
        ];
        let vines = sides.map(|(face, way)| (palette.part(Tree::Jungle, Part::Vine(face)), way));
        for index in (0..self.blocks.len()).rev() {
            let state = self.blocks[index];
            let Some((_, way)) = vines.iter().find(|(vine, _)| *vine == state) else {
                continue;
            };
            let x = self.origin[0] + (index % 16) as i64;
            let z = self.origin[1] + (index / 16 % 16) as i64;
            let y = (index / 256) as i32 + MIN_Y;
            let at = [x + way[0], z + way[1]];
            let wall = self.get(at[0], y, at[1]).or_else(|| self.beside(at, y));
            let palette = &self.land.palette;
            let holds = wall.is_some_and(|wall| palette.crowns.binary_search(&wall).is_ok())
                || self.column(at[0], at[1]).is_some_and(|it| y <= it.height)
                || self.get(x, y + 1, z) == Some(state);
            if !holds {
                self.put(x, y, z, M::Air);
            }
        }
    }

    fn replace(&mut self, [x, z]: [i64; 2], y: i32, old: &[M], new: M) {
        if old.iter().any(|&old| self.is([x, i64::from(y), z], old)) {
            self.put(x, y, z, new);
        }
    }

    /// The chunks from which something may reach into this one.
    pub(super) fn around(&self) -> impl Iterator<Item = [i64; 2]> + use<> {
        let [x, z] = self.origin;
        (-1..=1).flat_map(move |cx| (-1..=1).map(move |cz| [x + cx * 16, z + cz * 16]))
    }

    fn landmarks(&mut self) {
        for from in self.around() {
            let mut dice = self.dice(from[0], 3, from[1]);
            let spot = |dice: &mut Dice| {
                [
                    from[0] + i64::from(dice.below(16)),
                    from[1] + i64::from(dice.below(16)),
                ]
            };
            let place = spot(&mut dice);
            if let Some(column) = self.column(place[0], place[1]) {
                let (count, tree) = fallen(column.biome);
                if dice.chance(count) {
                    self.fallen(tree, place, &mut dice);
                }
            }
            let mut dice = self.dice(from[0], 4, from[1]);
            for turn in 0..3 {
                let place = spot(&mut dice);
                let own = Dice(dice.next());
                let Some(column) = self.untouched(place[0], place[1]) else {
                    continue;
                };
                match column.biome {
                    B::IceSpikes => self.spike(place, column.height, own),
                    B::OldGrowthPineTaiga | B::OldGrowthSpruceTaiga if turn < 1 => {
                        self.boulder(place, column.height, own);
                    }
                    B::Desert if turn == 0 && column.height > SEA + 1 => {
                        self.well(place, column.height, own);
                    }
                    B::FrozenOcean | B::DeepFrozenOcean if turn == 0 => {
                        self.iceberg(place, own);
                    }
                    _ => {}
                }
            }
        }
    }

    /// A stump and the trunk that once stood on it.
    fn fallen(&mut self, tree: Tree, [x, z]: [i64; 2], dice: &mut Dice) {
        use zerqon_blocks::trees::Axis;
        let (along, axis) = match dice.below(4) {
            0 => ([1, 0], Axis::X),
            1 => ([-1, 0], Axis::X),
            2 => ([0, 1], Axis::Z),
            _ => ([0, -1], Axis::Z),
        };
        let length = 4 + i64::from(dice.below(4));
        let gap = 2 + i64::from(dice.below(2));
        let line = (0..gap + length - 2).map(|step| [x + along[0] * step, z + along[1] * step]);
        let line: Vec<_> = line.collect();
        let mut height = None;
        for &[x, z] in &line {
            let Some(column) = self.untouched(x, z) else {
                return;
            };
            let level = *height.get_or_insert(column.height) == column.height;
            if !level || column.height < SEA || !self.fertile(x, z, column) {
                return;
            }
        }
        let Some(ground) = height else { return };
        let palette = &self.land.palette;
        let air = palette.block(M::Air);
        let [stump, trunk] = [Axis::Y, axis].map(|axis| palette.part(tree, Part::Log(axis)));
        for (step, &[x, z]) in line.iter().enumerate() {
            let state = match step as i64 {
                0 => stump,
                step if step >= gap => trunk,
                _ => continue,
            };
            if self.get(x, ground + 1, z) != Some(air) {
                continue;
            }
            self.set(x, ground + 1, z, state);
            self.replace([x, z], ground, &[M::Grass], M::Dirt);
            let mushroom = hash(self.land.seed, x, 78, z).is_multiple_of(10);
            if step > 0 && mushroom && self.get(x, ground + 2, z) == Some(air) {
                self.put(x, ground + 2, z, M::BrownMushroom);
            }
        }
    }

    /// Puts a block where there is only air, water or something soft.
    fn build(&mut self, x: i64, y: i32, z: i64, material: M, over: &[M]) {
        if over.iter().any(|&old| self.is([x, i64::from(y), z], old)) {
            self.put(x, y, z, material);
        }
    }

    fn spike(&mut self, [x, z]: [i64; 2], ground: i32, mut dice: Dice) {
        const SOFT: &[M] = &[M::Air, M::SnowBlock, M::Dirt, M::Grass, M::Ice];
        let tall = 7 + dice.below(4);
        let mut width = tall / 4 + dice.below(2);
        let mut foot = ground + 1 + dice.below(4);
        if width > 1 && dice.below(60) == 0 {
            foot += 10 + dice.below(30);
        }
        width = width.min(4);
        for up in 0..tall {
            let size = (1.0 - f64::from(up) / f64::from(tall)) * f64::from(width);
            let edge = size.ceil() as i64;
            for dx in -edge..=edge {
                for dz in -edge..=edge {
                    let away = (dx.abs() as f64 - 0.25).powi(2) + (dz.abs() as f64 - 0.25).powi(2);
                    let middle = dx == 0 && dz == 0;
                    let rim = dx.abs() == edge || dz.abs() == edge;
                    if !middle && (away > size * size || rim && dice.chance(0.25)) {
                        continue;
                    }
                    self.build(x + dx, foot + up, z + dz, M::PackedIce, SOFT);
                    if up > 0 && edge > 1 {
                        self.build(x + dx, foot - up, z + dz, M::PackedIce, SOFT);
                    }
                }
            }
        }
        let leg = i64::from((width - 1).clamp(0, 1));
        for dx in -leg..=leg {
            for dz in -leg..=leg {
                for y in ground - 3..foot {
                    self.build(x + dx, y, z + dz, M::PackedIce, SOFT);
                }
            }
        }
    }

    fn boulder(&mut self, [mut x, mut z]: [i64; 2], ground: i32, mut dice: Dice) {
        const SOFT: &[M] = &[M::Air, M::Grass, M::Dirt, M::Podzol, M::CoarseDirt];
        let mut y = ground;
        for _ in 0..3 {
            let size = [dice.below(2), dice.below(2), dice.below(2)];
            let reach = f64::from(size.iter().sum::<i32>()) * 0.333 + 0.5;
            for dx in -2..=2 {
                for dy in -2..=2 {
                    for dz in -2..=2 {
                        let away = dx * dx + i64::from(dy * dy) + dz * dz;
                        if away as f64 <= reach * reach {
                            self.build(x + dx, y + dy, z + dz, M::MossyCobblestone, SOFT);
                        }
                    }
                }
            }
            x += i64::from(dice.below(2)) - 1;
            y -= dice.below(2);
            z += i64::from(dice.below(2)) - 1;
        }
    }

    fn well(&mut self, [x, z]: [i64; 2], ground: i32, mut dice: Dice) {
        if dice.below(500) != 0 {
            return;
        }
        let level = (-2..=2).all(|dx| {
            (-2..=2).all(|dz| {
                self.column(x + dx, z + dz)
                    .is_none_or(|column| column.height == ground)
            })
        });
        if !level {
            return;
        }
        for dx in -2..=2_i64 {
            for dz in -2..=2_i64 {
                let (ax, az) = (dx.abs(), dz.abs());
                for y in ground - 1..=ground {
                    self.put(x + dx, y, z + dz, M::Sandstone);
                }
                let above = match (ax, az) {
                    (0, 2) | (2, 0) => M::SandstoneSlab,
                    (2, _) | (_, 2) => M::Sandstone,
                    _ => M::Air,
                };
                self.put(x + dx, ground + 1, z + dz, above);
                if ax + az <= 1 {
                    self.put(x + dx, ground, z + dz, M::Water);
                }
                if ax == 1 && az == 1 {
                    for y in 1..=3 {
                        self.put(x + dx, ground + y, z + dz, M::Sandstone);
                    }
                }
                if ax <= 1 && az <= 1 {
                    let roof = if dx == 0 && dz == 0 {
                        M::Sandstone
                    } else {
                        M::SandstoneSlab
                    };
                    self.put(x + dx, ground + 4, z + dz, roof);
                }
            }
        }
    }

    fn iceberg(&mut self, [x, z]: [i64; 2], mut dice: Dice) {
        if dice.below(12) != 0 {
            return;
        }
        let blue = dice.below(12) == 0;
        let radius = f64::from(4 + dice.below(5));
        let tall = f64::from(5 + dice.below(10));
        let turn = dice.unit() * std::f64::consts::PI;
        let (sin, cos) = turn.sin_cos();
        let edge = radius.ceil() as i64;
        for dx in -edge..=edge {
            for dz in -edge..=edge {
                let (wx, wz) = (dx as f64, dz as f64);
                let long = (wx * cos + wz * sin) / radius;
                let short = (wz * cos - wx * sin) / (radius * 0.7);
                let ragged = 0.22 * self.land.noise2(x + dx, z + dz, 3.5, 62);
                let away = (long * long + short * short).sqrt() + ragged;
                if away >= 1.0 {
                    continue;
                }
                let up = (tall * (1.0 - away).powf(0.7)).round() as i32;
                let down = (tall * 1.4 * (1.0 - away * away)).round() as i32;
                for y in SEA - down..=SEA + up {
                    let material = if blue {
                        M::BlueIce
                    } else if y == SEA + up && y > SEA {
                        M::SnowBlock
                    } else {
                        M::PackedIce
                    };
                    self.build(x + dx, y, z + dz, material, &[M::Air, M::Water]);
                }
            }
        }
    }

    /// Weeds and corals, each only in the columns of this chunk.
    fn sea(&mut self) {
        self.corals();
        for index in 0..256 {
            let x = self.origin[0] + index % 16;
            let z = self.origin[1] + index / 16;
            let Some(column) = self.column(x, z) else {
                continue;
            };
            let floor = column.height;
            let water = |canvas: &Self, y: i32| canvas.is([x, i64::from(y), z], M::Water);
            if floor >= SEA || !water(self, floor + 1) {
                continue;
            }
            let mut dice = self.dice(x, 5, z);
            let forest = self.land.noise2(x, z, 38.0, 63) + 0.4 * self.land.noise2(x, z, 9.0, 64);
            let (weeds, tall, kelp) = match column.biome {
                B::Ocean => (0.16, 0.3, 0.3),
                B::DeepOcean => (0.16, 0.8, 0.3),
                B::ColdOcean => (0.1, 0.3, 0.3),
                B::DeepColdOcean => (0.13, 0.8, 0.3),
                B::LukewarmOcean | B::DeepLukewarmOcean => (0.25, 0.5, 0.2),
                B::WarmOcean => (0.25, 0.3, 0.0),
                B::River => (0.16, 0.4, 0.0),
                B::Swamp | B::MangroveSwamp => (0.2, 0.6, 0.0),
                _ => continue,
            };
            if forest > 0.15 && dice.chance(kelp) {
                let top = (floor + 1 + dice.below(10)).min(SEA - 1);
                for y in floor + 1..=top {
                    let part = if y == top { M::Kelp } else { M::KelpPlant };
                    self.put(x, y, z, part);
                }
            } else if dice.chance(weeds) {
                if dice.chance(tall) && water(self, floor + 2) {
                    self.put(x, floor + 1, z, M::TallSeagrass);
                    self.put(x, floor + 2, z, M::TallSeagrassTop);
                } else {
                    self.put(x, floor + 1, z, M::Seagrass);
                }
            }
        }
    }

    fn corals(&mut self) {
        const KINDS: [[M; 3]; 5] = [
            [M::TubeBlock, M::TubeCoral, M::TubeFan],
            [M::BrainBlock, M::BrainCoral, M::BrainFan],
            [M::BubbleBlock, M::BubbleCoral, M::BubbleFan],
            [M::FireBlock, M::FireCoral, M::FireFan],
            [M::HornBlock, M::HornCoral, M::HornFan],
        ];
        for [cx, cz] in self.cells() {
            let mut dice = self.dice(cx, 6, cz);
            let x = cx * CELL + i64::from(dice.below(4));
            let z = cz * CELL + i64::from(dice.below(4));
            let Some(column) = self.untouched(x, z) else {
                continue;
            };
            let reef = self.land.noise2(x, z, 44.0, 65);
            if column.biome != B::WarmOcean
                || column.height > SEA - 5
                || !dice.chance(0.15 + 0.5 * reef.max(0.0))
            {
                continue;
            }
            let [block, coral, fan] = KINDS[dice.below(5) as usize];
            let mut parts = Vec::new();
            let mut at = [x, i64::from(column.height) + 1, z];
            // A short stem, and arms that lean away from it.
            for _ in 0..1 + dice.below(3) {
                parts.push(at);
                at[1] += 1;
            }
            for (dx, dz) in [(1, 0), (-1, 0), (0, 1), (0, -1)] {
                if dice.below(5) < 2 {
                    continue;
                }
                let mut arm = [at[0], at[1] - 1, at[2]];
                for _ in 0..1 + dice.below(4) {
                    if dice.below(2) == 0 {
                        arm[1] += 1;
                    } else {
                        arm[0] += dx;
                        arm[2] += dz;
                    }
                    parts.push(arm);
                }
            }
            for &[x, y, z] in &parts {
                if y < i64::from(SEA) {
                    self.build(x, y as i32, z, block, &[M::Water]);
                }
            }
            for &[x, y, z] in &parts {
                if y + 1 >= i64::from(SEA) || !self.is([x, y + 1, z], M::Water) {
                    continue;
                }
                let top = match hash(self.land.seed, x, y, z) % 20 {
                    0..=5 => coral,
                    6..=8 => fan,
                    9 => M::SeaPickles,
                    _ => continue,
                };
                self.put(x, y as i32 + 1, z, top);
            }
        }
    }

    fn meadows(&mut self) {
        for from in self.around() {
            // The biome in the middle of the chunk says how many kinds there are.
            for quarter in 0..4 {
                let middle = [from[0] + 4 + quarter % 2 * 8, from[1] + 4 + quarter / 2 * 8];
                let biome = match self.column(middle[0], middle[1]) {
                    Some(column) => column.biome,
                    // Too far away to matter.
                    None => continue,
                };
                let lush = self.land.noise2(middle[0], middle[1], 200.0, 66) > -0.4;
                for (index, patch) in patches(biome).iter().enumerate() {
                    let mut dice = self.dice(middle[0], 16 + index as i64, middle[1]);
                    let thin = matches!(patch.plant, Plant::Any([M::ShortGrass])) && !lush;
                    let count = patch.count / if thin { 8.0 } else { 4.0 };
                    for _ in 0..whole(&mut dice, count) {
                        let x = middle[0] - 4 + i64::from(dice.below(8));
                        let z = middle[1] - 4 + i64::from(dice.below(8));
                        let mut own = Dice(dice.next());
                        for _ in 0..patch.tries {
                            let mut near = || i64::from(own.below(6) - own.below(6));
                            let at = [x + near(), z + near()];
                            let luck = Dice(own.next());
                            self.sow(patch, at, biome, luck);
                        }
                    }
                }
            }
        }
    }

    fn sow(&mut self, patch: &Patch, [x, z]: [i64; 2], biome: B, mut dice: Dice) {
        let Some(column) = self.column(x, z) else {
            return;
        };
        let ground = column.height;
        let y = ground.max(SEA) + 1;
        let is = |canvas: &Self, at: [i64; 3], kinds: &[M]| {
            kinds.iter().any(|&kind| canvas.is(at, kind))
        };
        let above = [x, i64::from(y), z];
        let below = [x, i64::from(y) - 1, z];
        if self.index(x, y, z).is_none() || !self.is(above, M::Air) {
            return;
        }
        let soil = is(
            self,
            below,
            &[
                M::Grass,
                M::Dirt,
                M::CoarseDirt,
                M::Podzol,
                M::Mycelium,
                M::Mud,
                M::PaleMoss,
            ],
        );
        let sand = is(self, below, &[M::Sand, M::RedSand]);
        let fits = match patch.bed {
            Bed::Soil => soil,
            Bed::Dry => {
                soil || sand
                    || is(
                        self,
                        below,
                        &[
                            M::Terracotta,
                            M::OrangeTerracotta,
                            M::WhiteTerracotta,
                            M::YellowTerracotta,
                            M::BrownTerracotta,
                            M::RedTerracotta,
                            M::LightGrayTerracotta,
                        ],
                    )
            }
            Bed::Sand => sand,
            Bed::Bank => {
                ground == SEA
                    && (soil || sand)
                    && !biome.cold(SEA)
                    && [(1, 0), (-1, 0), (0, 1), (0, -1)].iter().any(|&(dx, dz)| {
                        self.column(x + dx, z + dz)
                            .is_some_and(|column| column.height < SEA)
                    })
            }
            Bed::Shade => {
                is(self, below, &[M::Podzol, M::Mycelium]) || soil && self.shaded(x, y, z)
            }
            Bed::Water => self.is(below, M::Water),
            Bed::Moss => self.is(below, M::PaleMoss),
        };
        if !fits {
            return;
        }
        match patch.plant {
            Plant::Any(kinds) => {
                let kind = kinds[dice.below(kinds.len() as i32) as usize];
                self.put(x, y, z, kind);
            }
            Plant::Drift(kinds) => {
                let noise = self.land.noise2(x, z, 30.0, 67) * 0.7 + 0.5;
                let index = (noise.clamp(0.0, 0.999) * kinds.len() as f64) as usize;
                self.put(x, y, z, kinds[index]);
            }
            Plant::Tall(kinds) => {
                let [low, high] = kinds[dice.below(kinds.len() as i32) as usize];
                if self.is([x, i64::from(y) + 1, z], M::Air) {
                    self.put(x, y, z, low);
                    self.put(x, y + 1, z, high);
                }
            }
            Plant::Cane => {
                for up in 0..2 + dice.below(3).min(dice.below(3)) {
                    self.build(x, y + up, z, M::SugarCane, &[M::Air]);
                }
            }
            Plant::Cactus => {
                // It breaks when anything stands beside it.
                let alone = [(1, 0), (-1, 0), (0, 1), (0, -1)].iter().all(|&(dx, dz)| {
                    let beside = [x + dx, z + dz];
                    let low = self
                        .column(beside[0], beside[1])
                        .is_some_and(|column| column.height <= ground);
                    // Nothing is known about the plants of another chunk.
                    let inside = self.index(beside[0], y, beside[1]).is_some();
                    low && inside && self.is([beside[0], i64::from(y), beside[1]], M::Air)
                });
                if !alone {
                    return;
                }
                let tall = 1 + dice.below(3).min(dice.below(3));
                for up in 0..tall {
                    self.build(x, y + up, z, M::Cactus, &[M::Air]);
                }
                if dice.below(4) == 0 {
                    self.build(x, y + tall, z, M::CactusFlower, &[M::Air]);
                }
            }
            Plant::Bamboo => {
                let tall = 5 + dice.below(12);
                let free = (0..tall).take_while(|&up| self.is([x, i64::from(y + up), z], M::Air));
                let tall = free.count() as i32;
                if tall < 4 {
                    return;
                }
                for up in 0..tall {
                    let part = match tall - up {
                        1 => M::BambooTop,
                        2 => M::BambooLarge,
                        3 => M::BambooSmall,
                        _ => M::Bamboo,
                    };
                    self.put(x, y + up, z, part);
                }
            }
        }
    }

    /// Whether leaves hang over a place.
    fn shaded(&self, x: i64, y: i32, z: i64) -> bool {
        (1..24).any(|up| {
            self.get(x, y + up, z)
                .is_some_and(|state| self.land.palette.is_leaf(state))
        })
    }

    /// Dry leaves below the trees that lose them.
    fn litter(&mut self, trees: &[[i64; 2]]) {
        for index in 0..256 {
            let x = self.origin[0] + index % 16;
            let z = self.origin[1] + index / 16;
            let near = trees
                .iter()
                .any(|[tx, tz]| (tx - x).pow(2) + (tz - z).pow(2) <= 16);
            let Some(column) = self.column(x, z).filter(|_| near) else {
                continue;
            };
            let y = column.height + 1;
            let bits = hash(self.land.seed, x, 79, z);
            if bits.is_multiple_of(3)
                && y > MIN_Y
                && self.is([x, i64::from(y), z], M::Air)
                && self.is([x, i64::from(y) - 1, z], M::Grass)
            {
                self.put(x, y, z, LITTER[(bits >> 8) as usize % 4]);
            }
        }
    }
}
