//! The climate of a place, its biome and the height of its land. The biomes are
//! laid out by the table of the original, over noise of our own.
use super::LandGenerator;
use crate::NORMAL_SEA_LEVEL;
use crate::normal::{lerp, smooth};

macro_rules! biomes {
    ($($kind:ident = $name:literal, $warmth:literal;)*) => {
        #[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
        pub enum LandBiome { $($kind,)* }

        impl LandBiome {
            pub const ALL: &'static [Self] = &[$(Self::$kind,)*];

            pub fn name(self) -> &'static str {
                match self { $(Self::$kind => concat!("minecraft:", $name),)* }
            }

            fn warmth(self) -> f32 {
                match self { $(Self::$kind => $warmth,)* }
            }
        }
    };
}

biomes! {
    Badlands = "badlands", 2.0;
    BambooJungle = "bamboo_jungle", 0.95;
    Beach = "beach", 0.8;
    BirchForest = "birch_forest", 0.6;
    CherryGrove = "cherry_grove", 0.5;
    ColdOcean = "cold_ocean", 0.5;
    DappledForest = "dappled_forest", 0.6;
    DarkForest = "dark_forest", 0.7;
    DeepDark = "deep_dark", 0.8;
    DripstoneCaves = "dripstone_caves", 0.8;
    LushCaves = "lush_caves", 0.5;
    SulfurCaves = "sulfur_caves", 0.8;
    DeepColdOcean = "deep_cold_ocean", 0.5;
    DeepFrozenOcean = "deep_frozen_ocean", 0.5;
    DeepLukewarmOcean = "deep_lukewarm_ocean", 0.5;
    DeepOcean = "deep_ocean", 0.5;
    Desert = "desert", 2.0;
    ErodedBadlands = "eroded_badlands", 2.0;
    FlowerForest = "flower_forest", 0.7;
    Forest = "forest", 0.7;
    FrozenOcean = "frozen_ocean", 0.0;
    FrozenPeaks = "frozen_peaks", -0.7;
    FrozenRiver = "frozen_river", 0.0;
    Grove = "grove", -0.2;
    IceSpikes = "ice_spikes", 0.0;
    JaggedPeaks = "jagged_peaks", -0.7;
    Jungle = "jungle", 0.95;
    LukewarmOcean = "lukewarm_ocean", 0.5;
    MangroveSwamp = "mangrove_swamp", 0.8;
    Meadow = "meadow", 0.5;
    MushroomFields = "mushroom_fields", 0.9;
    Ocean = "ocean", 0.5;
    OldGrowthBirchForest = "old_growth_birch_forest", 0.6;
    OldGrowthPineTaiga = "old_growth_pine_taiga", 0.3;
    OldGrowthSpruceTaiga = "old_growth_spruce_taiga", 0.25;
    PaleGarden = "pale_garden", 0.7;
    Plains = "plains", 0.8;
    River = "river", 0.5;
    Savanna = "savanna", 2.0;
    SavannaPlateau = "savanna_plateau", 2.0;
    SnowyBeach = "snowy_beach", 0.05;
    SnowyPlains = "snowy_plains", 0.0;
    SnowySlopes = "snowy_slopes", -0.3;
    SnowyTaiga = "snowy_taiga", -0.5;
    SparseJungle = "sparse_jungle", 0.95;
    StonyPeaks = "stony_peaks", 1.0;
    StonyShore = "stony_shore", 0.2;
    SunflowerPlains = "sunflower_plains", 0.8;
    Swamp = "swamp", 0.8;
    Taiga = "taiga", 0.25;
    WarmOcean = "warm_ocean", 0.5;
    WindsweptForest = "windswept_forest", 0.2;
    WindsweptGravellyHills = "windswept_gravelly_hills", 0.2;
    WindsweptHills = "windswept_hills", 0.2;
    WindsweptSavanna = "windswept_savanna", 2.0;
    WoodedBadlands = "wooded_badlands", 2.0;
}

use LandBiome as B;

impl LandBiome {
    /// Whether water freezes and snow lies at this height.
    pub fn cold(self, y: i32) -> bool {
        self.warmth() - (y - 80).max(0) as f32 * 0.05 / 40.0 < 0.15
    }

    pub fn ocean(self) -> bool {
        matches!(
            self,
            B::ColdOcean
                | B::DeepColdOcean
                | B::DeepFrozenOcean
                | B::DeepLukewarmOcean
                | B::DeepOcean
                | B::FrozenOcean
                | B::LukewarmOcean
                | B::Ocean
                | B::WarmOcean
        )
    }

    /// Whether it lies below the ground.
    pub fn cave(self) -> bool {
        matches!(
            self,
            B::DeepDark | B::DripstoneCaves | B::LushCaves | B::SulfurCaves
        )
    }

    pub(super) fn badlands(self) -> bool {
        matches!(self, B::Badlands | B::ErodedBadlands | B::WoodedBadlands)
    }

    /// Whether emeralds lie below it.
    pub(super) fn mountain(self) -> bool {
        matches!(
            self,
            B::CherryGrove
                | B::FrozenPeaks
                | B::Grove
                | B::JaggedPeaks
                | B::Meadow
                | B::SnowySlopes
                | B::StonyPeaks
                | B::WindsweptForest
                | B::WindsweptGravellyHills
                | B::WindsweptHills
        )
    }
}

/// The five numbers that decide everything, each roughly between -1 and 1.
#[derive(Clone, Copy, Debug)]
pub(super) struct Climate {
    temperature: f64,
    humidity: f64,
    /// Oceans are low, the inner land is high.
    continent: f64,
    /// Mountains are low, plains are high.
    erosion: f64,
    /// Rivers are at zero. Its sign picks between a biome and its rare variant.
    weird: f64,
}

/// What decides about the biomes below a place.
#[derive(Clone, Copy, Debug)]
pub(super) struct Strata {
    climate: Climate,
    height: i32,
}

impl Strata {
    /// The biome of the caves at this height, if there is one.
    pub fn cave(&self, y: i32) -> Option<LandBiome> {
        self.deep(f64::from(self.height - y) / 128.0)
    }

    /// Whether this biome lies somewhere below.
    pub fn has(&self, biome: LandBiome) -> bool {
        self.deep(0.5) == Some(biome)
    }

    /// As in the original, the nearest biome wins. Those of the surface end at
    /// a depth of zero and start again at one.
    fn deep(&self, depth: f64) -> Option<LandBiome> {
        if depth <= 0.0 {
            return None;
        }
        let Climate {
            humidity,
            continent,
            erosion,
            weird,
            ..
        } = self.climate;
        let short = |least: f64, value: f64| (least - value).max(0.0).powi(2);
        let layer = short(0.2, depth) + short(-0.9, -depth);
        let mut nearest = (depth.min((1.0 - depth).abs()).powi(2), None);
        for (far, biome) in [
            (layer + short(0.8, continent), B::DripstoneCaves),
            (layer + short(0.7, humidity), B::LushCaves),
            (
                layer
                    + short(COAST[0], continent)
                    + short(-0.55, -continent)
                    + short(EROSION[4], erosion)
                    + short(0.85, -weird),
                B::SulfurCaves,
            ),
            (
                (depth - 1.1).powi(2) + short(-EROSION[1], -erosion),
                B::DeepDark,
            ),
        ] {
            if far < nearest.0 {
                nearest = (far, Some(biome));
            }
        }
        nearest.1
    }
}

/// Where the land starts and where the shore ends.
const COAST: [f64; 2] = [-0.19, -0.155];
const DEEP: f64 = -0.455;
const NEAR: f64 = 0.03;
const MIDDLE: f64 = 0.3;
const MUSHROOMS: f64 = -1.03;
const EROSION: [f64; 6] = [-0.78, -0.375, -0.2225, 0.05, 0.45, 0.55];
/// How far the influence of a river goes, and how far the river itself.
const VALLEY: f64 = 0.085;
const RIVER: f64 = 0.05;

fn step(low: f64, high: f64, value: f64) -> f64 {
    smooth(((value - low) / (high - low)).clamp(0.0, 1.0))
}

fn spline(points: &[(f64, f64)], at: f64) -> f64 {
    let after = points.partition_point(|&(place, _)| place <= at);
    match (after.checked_sub(1).map(|i| points[i]), points.get(after)) {
        (Some((from, low)), Some(&(to, high))) => lerp(low, high, (at - from) / (to - from)),
        (Some((_, last)), None) => last,
        (None, first) => first.map_or(0.0, |&(_, first)| first),
    }
}

fn level(limits: &[f64], value: f64) -> usize {
    limits.partition_point(|&limit| limit <= value)
}

impl Climate {
    /// From -1 in a valley to 1 on a ridge.
    fn ridge(&self) -> f64 {
        1.0 - (3.0 * self.weird.abs() - 2.0).abs()
    }

    pub(super) fn biome(&self) -> LandBiome {
        let t = level(&[-0.45, -0.15, 0.2, 0.55], self.temperature);
        let h = level(&[-0.35, -0.1, 0.1, 0.3], self.humidity);
        if self.continent < MUSHROOMS {
            return B::MushroomFields;
        }
        if self.continent < COAST[0] {
            let deep = self.continent < DEEP;
            return match (t, deep) {
                (0, true) => B::DeepFrozenOcean,
                (0, false) => B::FrozenOcean,
                (1, true) => B::DeepColdOcean,
                (1, false) => B::ColdOcean,
                (2, true) => B::DeepOcean,
                (2, false) => B::Ocean,
                (3, true) => B::DeepLukewarmOcean,
                (3, false) => B::LukewarmOcean,
                _ => B::WarmOcean,
            };
        }
        let c = level(&[COAST[1], NEAR, MIDDLE], self.continent);
        let e = level(&EROSION, self.erosion);
        let odd = self.weird >= 0.0;
        let middle = middle(t, h, odd);
        let badlands_if_hot = if t == 4 { badlands(h, odd) } else { middle };
        let slope_if_cold = if t == 0 {
            slope(t, h, odd)
        } else {
            badlands_if_hot
        };
        let swamp = || match t {
            0 => middle,
            1 | 2 => B::Swamp,
            _ => B::MangroveSwamp,
        };
        let windy = |usual| {
            if t > 1 && h < 4 && odd {
                B::WindsweptSavanna
            } else {
                usual
            }
        };
        let beach = match t {
            0 => B::SnowyBeach,
            4 => B::Desert,
            _ => B::Beach,
        };
        let broken_coast = || windy(if odd { middle } else { beach });
        let river = if t == 0 { B::FrozenRiver } else { B::River };
        let bank = self.weird.abs();
        if bank < RIVER {
            return match (c, e) {
                (0, 0 | 1) if !odd => B::StonyShore,
                (2 | 3, 0 | 1) => slope_if_cold,
                (1..=3, 6) if t > 0 => swamp(),
                _ => river,
            };
        }
        let peak = (0.5667..0.7667).contains(&bank);
        let high = (0.4..0.9333).contains(&bank);
        if peak || high {
            return match (c, e) {
                (0..=3, 0) if peak => summit(t, h, odd),
                (0, 0 | 1) if !peak => middle,
                (1, 0) => slope(t, h, odd),
                (2 | 3, 0) => summit(t, h, odd),
                (0 | 1, 1) => slope_if_cold,
                (2 | 3, 1) if peak => summit(t, h, odd),
                (2 | 3, 1) => slope(t, h, odd),
                (2 | 3, 2) | (3, 3) => plateau(t, h, odd),
                (2, 3) => badlands_if_hot,
                (0 | 1, 5) => windy(if peak { broken(t, h, odd) } else { middle }),
                (2 | 3, 5) => broken(t, h, odd),
                _ => middle,
            };
        }
        let low = bank < 0.2667;
        match (c, e) {
            (0, 0..=2) => B::StonyShore,
            (1..=3, 6) => swamp(),
            (0, 3) if low => beach,
            (0, 4 | 6) if low || !odd => beach,
            (0, 5) => broken_coast(),
            (1, 5) => windy(middle),
            (2 | 3, 5) if !low => broken(t, h, odd),
            (1..=3, 0) if !low => slope(t, h, odd),
            (3, 1) if !low => {
                if t == 0 {
                    slope(t, h, odd)
                } else {
                    plateau(t, h, odd)
                }
            }
            (1..=3, 0 | 1) => slope_if_cold,
            (3, 2) if !low => plateau(t, h, odd),
            (2 | 3, 2 | 3) => badlands_if_hot,
            _ => middle,
        }
    }
}

fn middle(t: usize, h: usize, odd: bool) -> LandBiome {
    if odd {
        match (t, h) {
            (0, 0) => return B::IceSpikes,
            (0, 2) => return B::SnowyTaiga,
            (1, 0) => return B::DappledForest,
            (1, 4) => return B::OldGrowthPineTaiga,
            (2, 0) => return B::SunflowerPlains,
            (2, 3) => return B::OldGrowthBirchForest,
            (3, 2) => return B::Plains,
            (3, 3) => return B::SparseJungle,
            (3, 4) => return B::BambooJungle,
            _ => {}
        }
    }
    match (t, h) {
        (0, 0..=2) => B::SnowyPlains,
        (0, 3) => B::SnowyTaiga,
        (0, _) | (1, 3) => B::Taiga,
        (1, 0 | 1) | (2, 1) => B::Plains,
        (1..=3, 2) => B::Forest,
        (1, _) => B::OldGrowthSpruceTaiga,
        (2, 0) => B::FlowerForest,
        (2, 3) => B::BirchForest,
        (2, _) => B::DarkForest,
        (3, 0 | 1) => B::Savanna,
        (3, _) => B::Jungle,
        _ => B::Desert,
    }
}

fn plateau(t: usize, h: usize, odd: bool) -> LandBiome {
    if odd {
        match (t, h) {
            (0, 0) => return B::IceSpikes,
            (1, 0) | (2, 0 | 1) => return B::CherryGrove,
            (1, 2 | 3) => return B::Meadow,
            (1, 4) => return B::OldGrowthPineTaiga,
            (2, 2) => return B::Forest,
            (2, 3) => return B::BirchForest,
            (4, 0 | 1) => return B::ErodedBadlands,
            _ => {}
        }
    }
    match (t, h) {
        (0, 0..=2) => B::SnowyPlains,
        (0, _) => B::SnowyTaiga,
        (1, 0 | 1) | (2, 0..=3) => B::Meadow,
        (1, 2) | (3, 2 | 3) => B::Forest,
        (1, 3) => B::Taiga,
        (1, _) => B::OldGrowthSpruceTaiga,
        (2, _) => B::PaleGarden,
        (3, 0 | 1) => B::SavannaPlateau,
        (3, _) => B::Jungle,
        (_, 0..=2) => B::Badlands,
        _ => B::WoodedBadlands,
    }
}

fn badlands(h: usize, odd: bool) -> LandBiome {
    match h {
        0 | 1 if odd => B::ErodedBadlands,
        0..=2 => B::Badlands,
        _ => B::WoodedBadlands,
    }
}

fn slope(t: usize, h: usize, odd: bool) -> LandBiome {
    match (t, h) {
        (3.., _) => plateau(t, h, odd),
        (_, 0 | 1) => B::SnowySlopes,
        _ => B::Grove,
    }
}

fn summit(t: usize, h: usize, odd: bool) -> LandBiome {
    match t {
        0..=2 if odd => B::FrozenPeaks,
        0..=2 => B::JaggedPeaks,
        3 => B::StonyPeaks,
        _ => badlands(h, odd),
    }
}

fn broken(t: usize, h: usize, odd: bool) -> LandBiome {
    match (t, h) {
        (0 | 1, 0 | 1) => B::WindsweptGravellyHills,
        (0..=2, 0..=2) => B::WindsweptHills,
        (0..=2, _) => B::WindsweptForest,
        _ => middle(t, h, odd),
    }
}

/// What the land looks like at one column, before buildings change it.
#[derive(Clone, Copy, Debug)]
pub(super) struct Column {
    pub height: i32,
    pub biome: LandBiome,
    /// No river, sea or swamp is near, so a cave may open to the sky.
    pub dry: bool,
    /// A building has changed the height.
    pub moved: bool,
}

impl LandGenerator {
    fn field(&self, x: f64, z: f64, scale: f64, salt: u64) -> f64 {
        let at = |scale: f64, salt| self.noise3(x / scale, 0.0, z / scale, salt);
        (at(scale, salt) + 0.45 * at(scale / 2.3, salt + 100) + 0.2 * at(scale / 5.3, salt + 200))
            * 1.02
    }

    pub(super) fn strata(&self, x: i64, z: i64) -> Strata {
        Strata {
            climate: self.climate(x, z),
            height: self.surface_height(x, z),
        }
    }

    pub(super) fn climate(&self, x: i64, z: i64) -> Climate {
        // The borders wind a little instead of following the smooth noise.
        let bend =
            |salt| 9.0 * self.noise2(x, z, 41.0, salt) + 3.0 * self.noise2(x, z, 13.0, salt + 1);
        let (bx, bz) = (x as f64 + bend(21), z as f64 + bend(23));
        Climate {
            temperature: self.field(bx, bz, 760.0, 31),
            humidity: self.field(bx, bz, 540.0, 32),
            continent: self.field(bx, bz, 900.0, 33) + 0.12,
            erosion: self.field(bx, bz, 620.0, 34),
            weird: self.field(bx, bz, 430.0, 35),
        }
    }

    pub(super) fn column(&self, x: i64, z: i64) -> Column {
        let climate = self.climate(x, z);
        let biome = climate.biome();
        let Climate {
            continent: c,
            erosion: e,
            weird,
            ..
        } = climate;
        let ridge = climate.ridge();
        let sea = f64::from(NORMAL_SEA_LEVEL);
        let base = spline(
            &[
                (MUSHROOMS - 0.08, 71.0),
                (MUSHROOMS - 0.012, 63.5),
                (MUSHROOMS + 0.02, 44.0),
                (MUSHROOMS + 0.08, 33.0),
                (DEEP, 36.0),
                (DEEP + 0.06, 46.0),
                (COAST[0] - 0.01, 57.0),
                (COAST[0] + 0.004, 62.6),
                (COAST[1], 64.6),
                (0.03, 67.5),
                (0.3, 72.0),
                (1.0, 80.0),
            ],
            c,
        );
        let inland = step(COAST[0], 0.08, c);
        let deep_inland = step(0.0, 0.16, c);
        let steep = spline(
            &[
                (-1.0, 128.0),
                (EROSION[0], 104.0),
                (EROSION[1], 56.0),
                (EROSION[2], 24.0),
                (EROSION[3], 11.0),
                (EROSION[4], 8.0),
                (EROSION[5], 5.0),
                (1.0, 2.0),
            ],
            e,
        );
        let up = ((ridge + 0.6) / 1.6).max(0.0).powf(1.5);
        let coarse = self.noise2(x, z, 57.0, 41);
        let fine = self.noise2(x, z, 19.0, 42);
        let mut height = base + steep * inland * up;
        // Table lands, and the cliffs where the hills are broken.
        let table = step(-0.46, -0.36, e) * (1.0 - step(-0.22, -0.12, e));
        height += 24.0 * table * deep_inland * step(-0.45, -0.1, ridge);
        let broken = step(0.42, 0.47, e) * (1.0 - step(0.53, 0.58, e));
        let crags = self.noise2(x, z, 71.0, 43).max(0.0) + 0.35 * self.noise2(x, z, 23.0, 44).abs();
        height += 58.0 * broken * deep_inland * step(-0.4, 0.2, ridge) * crags;
        // Sharp crests between the slopes.
        let crest = 1.0 - self.noise2(x, z, 88.0, 45).abs();
        height += steep * 0.28 * inland * step(0.2, 0.9, ridge) * (crest * crest - 0.4);
        // A rocky shore rises at once.
        height += 13.0 * (1.0 - step(-0.42, -0.24, e)) * step(COAST[0], COAST[1], c);
        let valley = if c > COAST[0] {
            let shallow = deep_inland * (1.0 - step(-0.42, -0.34, e));
            smooth((1.0 - weird.abs() / VALLEY).max(0.0)) * (1.0 - shallow)
        } else {
            0.0
        };
        let rough = (0.3 + steep / 55.0) * (0.35 + 0.65 * inland) * (1.0 - valley);
        height += (coarse * 4.6 + fine * 1.6) * rough;
        // Swamps are flat and stand in the water.
        let flat = step(0.5, 0.57, e) * (1.0 - step(0.1, 0.5, ridge)) * step(COAST[1], -0.1, c);
        height = lerp(height, sea + 0.9 + fine * 0.6, flat);
        height = lerp(height, sea - 7.5, valley);
        let ocean = biome.ocean();
        if ocean {
            height = height.min(sea - 1.0);
        } else if valley == 0.0 && height < sea + 1.0 {
            // No accidental lakes on dry land.
            height = sea + 1.0 + (height - sea - 1.0) * 0.12;
        }
        match biome {
            B::ErodedBadlands => {
                let pillar = self.noise2(x, z, 8.0, 46) + 0.5 * self.noise2(x, z, 31.0, 47);
                height += 30.0 * step(0.42, 0.62, pillar) * (1.0 - valley);
            }
            B::Swamp | B::MangroveSwamp if height < sea + 2.0 => {
                let pool = self.noise2(x, z, 15.0, 48) + 0.5 * self.noise2(x, z, 6.0, 49);
                if pool > 0.18 {
                    height = sea - 1.0 - 2.0 * step(0.3, 0.8, pool);
                }
            }
            _ => {}
        }
        Column {
            height: height.round().clamp(16.0, 236.0) as i32,
            biome,
            dry: valley == 0.0 && c > -0.1 && e < EROSION[4] && height > sea + 5.0,
            moved: false,
        }
    }
}
