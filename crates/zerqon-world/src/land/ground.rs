//! What the land is made of: rock, caves, ores, the surface and the frost on it.
use super::climate::{Column, LandBiome as B};
use super::{Canvas, LandGenerator};
use crate::normal::hash;
use crate::{MIN_Y, NORMAL_SEA_LEVEL, WORLD_HEIGHT};

macro_rules! materials {
    ($($kind:ident = $name:literal,)*) => {
        #[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
        pub enum Material { $($kind,)* }

        impl Material {
            pub const ALL: &'static [Self] = &[$(Self::$kind,)*];

            /// The block, with those of its properties that are not the usual ones.
            pub fn name(self) -> &'static str {
                match self { $(Self::$kind => $name,)* }
            }
        }
    };
}

materials! {
    Air = "air",
    Bedrock = "bedrock",
    Stone = "stone",
    Deepslate = "deepslate",
    Granite = "granite",
    Diorite = "diorite",
    Andesite = "andesite",
    Tuff = "tuff",
    Calcite = "calcite",
    Water = "water",
    Lava = "lava",
    Dirt = "dirt",
    CoarseDirt = "coarse_dirt",
    Podzol = "podzol",
    Grass = "grass_block",
    SnowyGrass = "grass_block[snowy=true]",
    SnowyPodzol = "podzol[snowy=true]",
    Mycelium = "mycelium",
    Mud = "mud",
    MuddyRoots = "muddy_mangrove_roots",
    WetRoots = "mangrove_roots[waterlogged=true]",
    Moss = "moss_block",
    PaleMoss = "pale_moss_block",
    PaleMossCarpet = "pale_moss_carpet",
    Sand = "sand",
    Sandstone = "sandstone",
    SandstoneSlab = "sandstone_slab",
    RedSand = "red_sand",
    RedSandstone = "red_sandstone",
    Gravel = "gravel",
    Clay = "clay",
    Snow = "snow",
    SnowBlock = "snow_block",
    PowderSnow = "powder_snow",
    Ice = "ice",
    PackedIce = "packed_ice",
    BlueIce = "blue_ice",
    Terracotta = "terracotta",
    WhiteTerracotta = "white_terracotta",
    OrangeTerracotta = "orange_terracotta",
    YellowTerracotta = "yellow_terracotta",
    BrownTerracotta = "brown_terracotta",
    RedTerracotta = "red_terracotta",
    LightGrayTerracotta = "light_gray_terracotta",
    MossyCobblestone = "mossy_cobblestone",
    CoalOre = "coal_ore",
    DeepCoalOre = "deepslate_coal_ore",
    IronOre = "iron_ore",
    DeepIronOre = "deepslate_iron_ore",
    CopperOre = "copper_ore",
    DeepCopperOre = "deepslate_copper_ore",
    GoldOre = "gold_ore",
    DeepGoldOre = "deepslate_gold_ore",
    RedstoneOre = "redstone_ore",
    DeepRedstoneOre = "deepslate_redstone_ore",
    DiamondOre = "diamond_ore",
    DeepDiamondOre = "deepslate_diamond_ore",
    LapisOre = "lapis_ore",
    DeepLapisOre = "deepslate_lapis_ore",
    EmeraldOre = "emerald_ore",
    DeepEmeraldOre = "deepslate_emerald_ore",
    InfestedStone = "infested_stone",
    InfestedDeepslate = "infested_deepslate",
    DripstoneBlock = "dripstone_block",
    Sulfur = "sulfur",
    Cinnabar = "cinnabar",
    SmoothBasalt = "smooth_basalt",
    Amethyst = "amethyst_block",
    BuddingAmethyst = "budding_amethyst",
    RootedDirt = "rooted_dirt",
    Sculk = "sculk",
    SculkCatalyst = "sculk_catalyst",
    ShortGrass = "short_grass",
    TallGrass = "tall_grass[half=lower]",
    TallGrassTop = "tall_grass[half=upper]",
    Fern = "fern",
    LargeFern = "large_fern[half=lower]",
    LargeFernTop = "large_fern[half=upper]",
    Bush = "bush",
    FireflyBush = "firefly_bush",
    DeadBush = "dead_bush",
    ShortDryGrass = "short_dry_grass",
    TallDryGrass = "tall_dry_grass",
    RedShrub = "red_shrub",
    Dandelion = "dandelion",
    Poppy = "poppy",
    BlueOrchid = "blue_orchid",
    Allium = "allium",
    AzureBluet = "azure_bluet",
    RedTulip = "red_tulip",
    OrangeTulip = "orange_tulip",
    WhiteTulip = "white_tulip",
    PinkTulip = "pink_tulip",
    OxeyeDaisy = "oxeye_daisy",
    Cornflower = "cornflower",
    LilyOfTheValley = "lily_of_the_valley",
    Eyeblossom = "closed_eyeblossom",
    Sunflower = "sunflower[half=lower]",
    SunflowerTop = "sunflower[half=upper]",
    Lilac = "lilac[half=lower]",
    LilacTop = "lilac[half=upper]",
    RoseBush = "rose_bush[half=lower]",
    RoseBushTop = "rose_bush[half=upper]",
    Peony = "peony[half=lower]",
    PeonyTop = "peony[half=upper]",
    BrownMushroom = "brown_mushroom",
    RedMushroom = "red_mushroom",
    SweetBerries = "sweet_berry_bush[age=3]",
    Pumpkin = "pumpkin",
    Melon = "melon",
    SugarCane = "sugar_cane",
    Cactus = "cactus",
    CactusFlower = "cactus_flower",
    LilyPad = "lily_pad",
    Bamboo = "bamboo[age=1]",
    BambooSmall = "bamboo[age=1,leaves=small]",
    BambooLarge = "bamboo[age=1,leaves=large]",
    BambooTop = "bamboo[age=1,leaves=large,stage=1]",
    Seagrass = "seagrass",
    TallSeagrass = "tall_seagrass[half=lower]",
    TallSeagrassTop = "tall_seagrass[half=upper]",
    Kelp = "kelp[age=20]",
    KelpPlant = "kelp_plant",
    SeaPickles = "sea_pickle[pickles=3]",
    TubeBlock = "tube_coral_block",
    BrainBlock = "brain_coral_block",
    BubbleBlock = "bubble_coral_block",
    FireBlock = "fire_coral_block",
    HornBlock = "horn_coral_block",
    TubeCoral = "tube_coral",
    BrainCoral = "brain_coral",
    BubbleCoral = "bubble_coral",
    FireCoral = "fire_coral",
    HornCoral = "horn_coral",
    TubeFan = "tube_coral_fan",
    BrainFan = "brain_coral_fan",
    BubbleFan = "bubble_coral_fan",
    FireFan = "fire_coral_fan",
    HornFan = "horn_coral_fan",
    Petals1 = "pink_petals[flower_amount=1]",
    Petals2 = "pink_petals[flower_amount=2,facing=east]",
    Petals3 = "pink_petals[flower_amount=3,facing=south]",
    Petals4 = "pink_petals[flower_amount=4,facing=west]",
    Wildflowers1 = "wildflowers[flower_amount=1]",
    Wildflowers2 = "wildflowers[flower_amount=2,facing=east]",
    Wildflowers3 = "wildflowers[flower_amount=3,facing=south]",
    Wildflowers4 = "wildflowers[flower_amount=4,facing=west]",
    Litter1 = "leaf_litter[segment_amount=1]",
    Litter2 = "leaf_litter[segment_amount=2,facing=east]",
    Litter3 = "leaf_litter[segment_amount=3,facing=south]",
    Litter4 = "leaf_litter[segment_amount=4,facing=west]",
    DripTip = "pointed_dripstone[vertical_direction=down,thickness=tip]",
    DripFrustum = "pointed_dripstone[vertical_direction=down,thickness=frustum]",
    DripMiddle = "pointed_dripstone[vertical_direction=down,thickness=middle]",
    DripBase = "pointed_dripstone[vertical_direction=down,thickness=base]",
    DropTip = "pointed_dripstone[vertical_direction=up,thickness=tip]",
    DropFrustum = "pointed_dripstone[vertical_direction=up,thickness=frustum]",
    DropMiddle = "pointed_dripstone[vertical_direction=up,thickness=middle]",
    DropBase = "pointed_dripstone[vertical_direction=up,thickness=base]",
    SpikeTip = "sulfur_spike[vertical_direction=down,thickness=tip]",
    SpikeFrustum = "sulfur_spike[vertical_direction=down,thickness=frustum]",
    SpikeMiddle = "sulfur_spike[vertical_direction=down,thickness=middle]",
    SpikeBase = "sulfur_spike[vertical_direction=down,thickness=base]",
    SpurTip = "sulfur_spike[vertical_direction=up,thickness=tip]",
    SpurFrustum = "sulfur_spike[vertical_direction=up,thickness=frustum]",
    SpurMiddle = "sulfur_spike[vertical_direction=up,thickness=middle]",
    SpurBase = "sulfur_spike[vertical_direction=up,thickness=base]",
    SporeBlossom = "spore_blossom",
    CaveVines = "cave_vines[age=20]",
    CaveVinesBerries = "cave_vines[age=20,berries=true]",
    CaveVinesPlant = "cave_vines_plant",
    CaveVinesPlantBerries = "cave_vines_plant[berries=true]",
    Azalea = "azalea",
    FloweringAzalea = "flowering_azalea",
    MossCarpet = "moss_carpet",
    HangingRoots = "hanging_roots",
    SmallDripleaf = "small_dripleaf[half=lower]",
    SmallDripleafTop = "small_dripleaf[half=upper]",
    DripleafNorth = "big_dripleaf[facing=north]",
    DripleafSouth = "big_dripleaf[facing=south]",
    DripleafWest = "big_dripleaf[facing=west]",
    DripleafEast = "big_dripleaf[facing=east]",
    DripleafStemNorth = "big_dripleaf_stem[facing=north]",
    DripleafStemSouth = "big_dripleaf_stem[facing=south]",
    DripleafStemWest = "big_dripleaf_stem[facing=west]",
    DripleafStemEast = "big_dripleaf_stem[facing=east]",
    SculkSensor = "sculk_sensor",
    SculkShrieker = "sculk_shrieker[can_summon=true]",
    SculkVeinDown = "sculk_vein[down=true]",
    LichenUp = "glow_lichen[up=true]",
    LichenNorth = "glow_lichen[north=true]",
    LichenSouth = "glow_lichen[south=true]",
    LichenWest = "glow_lichen[west=true]",
    LichenEast = "glow_lichen[east=true]",
    ClusterUp = "amethyst_cluster[facing=up]",
    ClusterDown = "amethyst_cluster[facing=down]",
    ClusterNorth = "amethyst_cluster[facing=north]",
    ClusterSouth = "amethyst_cluster[facing=south]",
    ClusterWest = "amethyst_cluster[facing=west]",
    ClusterEast = "amethyst_cluster[facing=east]",
    BudUp = "large_amethyst_bud[facing=up]",
    BudDown = "medium_amethyst_bud[facing=down]",
    BudNorth = "medium_amethyst_bud[facing=north]",
    BudSouth = "large_amethyst_bud[facing=south]",
    BudWest = "small_amethyst_bud[facing=west]",
    BudEast = "small_amethyst_bud[facing=east]",
}

use Material as M;

/// The layers of the badlands. They are the same in the whole world.
pub(super) fn bands(seed: u64) -> Vec<Material> {
    let mut dice = Dice(hash(seed, 0, 192, 0));
    let mut bands = vec![M::Terracotta; 192];
    let mut at = 0;
    while at < bands.len() {
        at += 1 + dice.below(5) as usize;
        if let Some(band) = bands.get_mut(at) {
            *band = M::OrangeTerracotta;
        }
        at += 1;
    }
    for (material, thick) in [
        (M::YellowTerracotta, 1),
        (M::BrownTerracotta, 2),
        (M::RedTerracotta, 1),
    ] {
        for _ in 0..6 + dice.below(10) {
            let start = dice.below(192) as usize;
            let end = start + thick + dice.below(3) as usize;
            for band in bands.iter_mut().take(end).skip(start) {
                *band = material;
            }
        }
    }
    let mut at = 0;
    for _ in 0..9 + dice.below(7) {
        at += 4 + dice.below(16) as usize;
        if at >= bands.len() {
            break;
        }
        bands[at] = M::WhiteTerracotta;
        for beside in [at.wrapping_sub(1), at + 1] {
            if let Some(band) = bands.get_mut(beside)
                && dice.below(2) == 0
            {
                *band = M::LightGrayTerracotta;
            }
        }
    }
    bands
}

pub(super) struct Dice(pub u64);

impl Dice {
    pub fn next(&mut self) -> u64 {
        self.0 = self.0.wrapping_add(0x9e37_79b9_7f4a_7c15);
        hash(self.0, 0, 0, 0)
    }
    pub fn below(&mut self, limit: i32) -> i32 {
        (self.next() % limit.max(1) as u64) as i32
    }
    pub fn unit(&mut self) -> f64 {
        (self.next() >> 11) as f64 / (1_u64 << 53) as f64
    }
    pub fn chance(&mut self, chance: f64) -> bool {
        self.unit() < chance
    }
}

/// Where in the height of the world the veins of an ore are.
#[derive(Clone, Copy)]
enum Heights {
    Even(i32, i32),
    /// Most of them lie in the middle.
    Middle(i32, i32),
}

/// How many veins a chunk gets.
#[derive(Clone, Copy)]
enum Veins {
    Each(i32),
    /// One in so many chunks.
    Rare(i32),
}

struct Ore {
    rock: [Material; 2],
    size: i32,
    veins: Veins,
    heights: Heights,
    /// How often a block that touches air is left out.
    hidden: f64,
}

const fn ore(rock: [Material; 2], size: i32, veins: Veins, heights: Heights, hidden: f64) -> Ore {
    Ore {
        rock,
        size,
        veins,
        heights,
        hidden,
    }
}

const COAL: [Material; 2] = [M::CoalOre, M::DeepCoalOre];
const IRON: [Material; 2] = [M::IronOre, M::DeepIronOre];
const COPPER: [Material; 2] = [M::CopperOre, M::DeepCopperOre];
const GOLD: [Material; 2] = [M::GoldOre, M::DeepGoldOre];
const REDSTONE: [Material; 2] = [M::RedstoneOre, M::DeepRedstoneOre];
const DIAMOND: [Material; 2] = [M::DiamondOre, M::DeepDiamondOre];
const LAPIS: [Material; 2] = [M::LapisOre, M::DeepLapisOre];

use Heights::{Even, Middle};
use Veins::{Each, Rare};

/// The amounts and heights of the original.
const ORES: [Ore; 30] = [
    ore([M::Dirt; 2], 33, Each(7), Even(0, 160), 0.0),
    ore([M::Gravel; 2], 33, Each(14), Even(-64, 319), 0.0),
    ore([M::Granite; 2], 64, Rare(6), Even(64, 128), 0.0),
    ore([M::Granite; 2], 64, Each(2), Even(0, 60), 0.0),
    ore([M::Diorite; 2], 64, Rare(6), Even(64, 128), 0.0),
    ore([M::Diorite; 2], 64, Each(2), Even(0, 60), 0.0),
    ore([M::Andesite; 2], 64, Rare(6), Even(64, 128), 0.0),
    ore([M::Andesite; 2], 64, Each(2), Even(0, 60), 0.0),
    ore([M::Tuff; 2], 64, Each(2), Even(-64, 0), 0.0),
    ore(COAL, 17, Each(30), Even(136, 319), 0.0),
    ore(COAL, 17, Each(20), Middle(0, 192), 0.5),
    ore(IRON, 9, Each(90), Middle(80, 384), 0.0),
    ore(IRON, 9, Each(10), Middle(-24, 56), 0.0),
    ore(IRON, 4, Each(10), Even(-64, 72), 0.0),
    ore(GOLD, 9, Each(4), Middle(-64, 32), 0.5),
    ore(GOLD, 9, Rare(2), Even(-64, -48), 0.5),
    ore(REDSTONE, 8, Each(4), Even(-64, 15), 0.0),
    ore(REDSTONE, 8, Each(8), Middle(-96, -32), 0.0),
    ore(DIAMOND, 4, Each(7), Middle(-144, 16), 0.5),
    ore(DIAMOND, 8, Each(2), Even(-64, -4), 0.5),
    ore(DIAMOND, 12, Rare(9), Middle(-144, 16), 0.7),
    ore(DIAMOND, 8, Each(4), Middle(-144, 16), 1.0),
    ore(LAPIS, 7, Each(2), Middle(-32, 32), 0.0),
    ore(LAPIS, 7, Each(4), Even(-64, 64), 1.0),
    ore(COPPER, 10, Each(16), Middle(-16, 112), 0.0),
    // The rest is only below some biomes, see `belongs`.
    ore(GOLD, 9, Each(50), Even(32, 256), 0.0),
    ore(
        [M::EmeraldOre, M::DeepEmeraldOre],
        3,
        Each(100),
        Middle(-16, 480),
        0.0,
    ),
    ore(
        [M::InfestedStone, M::InfestedDeepslate],
        9,
        Each(14),
        Even(-64, 63),
        0.0,
    ),
    ore([M::Clay; 2], 33, Rare(5), Even(40, 60), 0.0),
    ore([M::Calcite; 2], 20, Rare(9), Even(-40, 20), 0.0),
];

fn belongs(index: usize, biome: B) -> bool {
    match index {
        25 => biome.badlands(),
        26 | 27 => biome.mountain(),
        28 => matches!(biome, B::Swamp | B::MangroveSwamp | B::River),
        _ => true,
    }
}

impl LandGenerator {
    /// Tunnels and halls. Some of them open to the sky.
    pub(super) fn cave(&self, x: i64, y: i32, z: i64) -> bool {
        let [wx, wy, wz] = [x as f64, f64::from(y), z as f64];
        let a = self.noise3(wx / 36.0, wy / 24.0, wz / 36.0, 11);
        // They end little by little towards the top.
        let fade = (f64::from(y - 12) / 24.0).max(0.0) * 0.36;
        if y < 35 && a > 0.64 + fade {
            return true;
        }
        // Wide halls deep below, with rough walls.
        if y < 30 {
            let hall = self.noise3(wx / 66.0, wy / 27.0, wz / 66.0, 13);
            if hall + 0.22 * a > 0.52 + fade {
                return true;
            }
        }
        if a * a >= 0.010 {
            return false;
        }
        let b = self.noise3(wx / 27.0, wy / 19.0, wz / 27.0, 12);
        a * a + b * b < 0.010
    }

    fn rock(&self, x: i64, y: i32, z: i64) -> Material {
        // The two kinds of rock run into each other.
        let blend = y < 0 || y < 8 && hash(self.seed ^ 21, x, i64::from(y), z) % 8 >= y as u64;
        if blend { M::Deepslate } else { M::Stone }
    }

    /// The block at a depth below the surface, or nothing for plain rock.
    pub(super) fn skin(
        &self,
        x: i64,
        y: i32,
        z: i64,
        column: Column,
        steep: bool,
    ) -> Option<Material> {
        let depth = column.height - y;
        let patch = |scale, salt| self.noise2(x, z, scale, salt);
        let drowned = column.height < NORMAL_SEA_LEVEL;
        let soil = |top| Some(if depth == 0 { top } else { M::Dirt });
        let sandy = |deep| match depth {
            0..=3 => Some(M::Sand),
            4..=7 if deep => Some(M::Sandstone),
            _ => None,
        };
        if column.biome.badlands() {
            return self.badlands(x, y, z, column);
        }
        match column.biome {
            B::Desert => return sandy(true),
            B::Beach | B::SnowyBeach => return sandy(depth < 6),
            B::WarmOcean | B::LukewarmOcean | B::DeepLukewarmOcean if drowned => {
                return sandy(depth < 6);
            }
            B::StonyShore => {
                let loose = patch(17.0, 51) > 0.3 && depth < 3;
                return loose.then_some(M::Gravel);
            }
            B::StonyPeaks => {
                let strip = patch(26.0, 52).abs() < 0.06;
                return (strip && depth < 4).then_some(M::Calcite);
            }
            B::JaggedPeaks => {
                return (depth < 3 && !steep).then_some(M::SnowBlock);
            }
            B::FrozenPeaks => {
                let ice = patch(11.0, 53);
                return match depth {
                    0..=4 if ice > 0.25 => Some(M::PackedIce),
                    0..=1 if ice < -0.6 => Some(M::Ice),
                    0..=3 if !steep => Some(M::SnowBlock),
                    _ => None,
                };
            }
            B::SnowySlopes | B::Grove => {
                let soft = patch(9.0, 54) > 0.42;
                let deep = column.biome == B::SnowySlopes;
                return match depth {
                    0..=3 if steep => None,
                    1..=2 if soft => Some(M::PowderSnow),
                    0 => Some(M::SnowBlock),
                    1..=3 if deep => Some(M::SnowBlock),
                    1..=3 => Some(M::Dirt),
                    _ => None,
                };
            }
            _ => {}
        }
        if depth > 3 {
            return None;
        }
        if drowned {
            // Beds of rivers and seas come in patches.
            let bed = patch(13.0, 55);
            let river = !column.biome.ocean();
            return Some(match column.biome {
                B::MangroveSwamp => M::Mud,
                B::Swamp if bed > 0.35 => M::Clay,
                B::Swamp => M::Dirt,
                _ if river && bed > 0.55 => M::Clay,
                _ if river && bed > -0.1 => M::Sand,
                _ if river && bed < -0.5 => M::Dirt,
                _ => M::Gravel,
            });
        }
        let spot = patch(8.0, 56) + 0.4 * patch(21.0, 57);
        match column.biome {
            B::MushroomFields => soil(M::Mycelium),
            B::MangroveSwamp => Some(M::Mud),
            B::WindsweptGravellyHills => match spot {
                spot if spot > 0.3 => soil(M::Grass),
                spot if spot > -0.35 => Some(M::Gravel),
                _ => None,
            },
            B::WindsweptHills if spot > 0.45 => None,
            B::WindsweptSavanna if spot > 0.45 => None,
            B::WindsweptSavanna if spot > 0.15 => soil(M::CoarseDirt),
            B::OldGrowthPineTaiga | B::OldGrowthSpruceTaiga if spot > 0.35 => soil(M::CoarseDirt),
            B::OldGrowthPineTaiga | B::OldGrowthSpruceTaiga if spot > -0.2 => soil(M::Podzol),
            B::BambooJungle if spot > 0.25 => soil(M::Podzol),
            B::PaleGarden if spot > 0.1 && depth == 0 => Some(M::PaleMoss),
            B::IceSpikes if depth == 0 => Some(M::SnowBlock),
            _ => soil(M::Grass),
        }
    }

    fn badlands(&self, x: i64, y: i32, z: i64, column: Column) -> Option<Material> {
        let depth = column.height - y;
        let wavy = (self.noise2(x, z, 90.0, 58) * 4.0).round() as i32;
        let band = || self.bands[(y + wavy).rem_euclid(192) as usize];
        if column.height < NORMAL_SEA_LEVEL + 12 {
            return match depth {
                0 => Some(M::RedSand),
                1..=3 if column.height < NORMAL_SEA_LEVEL => Some(M::OrangeTerracotta),
                1..=2 => Some(M::RedSand),
                _ if depth <= 5 => Some(M::RedSandstone),
                _ if y >= NORMAL_SEA_LEVEL - 4 => Some(M::Terracotta),
                _ => None,
            };
        }
        let green = column.biome == B::WoodedBadlands && column.height > 78 && depth < 2;
        if green {
            let coarse = self.noise2(x, z, 9.0, 59) > 0.1;
            return Some(match (coarse, depth) {
                (true, _) => M::CoarseDirt,
                (_, 0) => M::Grass,
                _ => M::Dirt,
            });
        }
        (y >= NORMAL_SEA_LEVEL - 4).then(band)
    }
}

impl Canvas<'_> {
    pub(super) fn steep(&self, x: i64, z: i64) -> bool {
        let height = |x, z| self.column(x, z).map_or(0, |column| column.height);
        (height(x - 1, z) - height(x + 1, z)).abs() >= 4
            || (height(x, z - 1) - height(x, z + 1)).abs() >= 4
    }

    pub(super) fn ground(&mut self) {
        let land = self.land;
        for index in 0..256 {
            let x = self.origin[0] + (index % 16) as i64;
            let z = self.origin[1] + (index / 16) as i64;
            let Some(column) = self.column(x, z) else {
                continue;
            };
            let roof = if column.dry { 0 } else { 6 };
            let mut opened = false;
            let steep = self.steep(x, z);
            for y in MIN_Y..=column.height.max(NORMAL_SEA_LEVEL) {
                let material = if y == MIN_Y
                    || (y < MIN_Y + 4
                        && hash(land.seed ^ 10, x, i64::from(y), z) % 4 > (y - MIN_Y) as u64)
                {
                    M::Bedrock
                } else if y > column.height {
                    M::Water
                } else if y > MIN_Y + 4
                    && y <= column.height - roof
                    && land.cave(x, y, z)
                    && !self.shaping.solid(x, y, z)
                {
                    opened |= y == column.height;
                    if y <= -54 { M::Lava } else { M::Air }
                } else {
                    let skin = if column.height - y < 60 {
                        land.skin(x, y, z, column, steep)
                    } else {
                        None
                    };
                    skin.unwrap_or_else(|| land.rock(x, y, z))
                };
                self.put(x, y, z, material);
            }
            if opened {
                self.crust(x, z, column);
            }
        }
    }

    /// Gives the bottom of an opening below the sky some grass.
    fn crust(&mut self, x: i64, z: i64, column: Column) {
        let palette = &self.land.palette;
        let dirt = palette.block(M::Dirt);
        let air = palette.block(M::Air);
        let mut y = column.height;
        while y > column.height - 4 && self.get(x, y, z) == Some(air) {
            y -= 1;
        }
        if self.get(x, y, z) == Some(dirt) {
            self.put(x, y, z, M::Grass);
        }
    }

    /// Veins of this chunk and those that reach into it from beside.
    pub(super) fn ores(&mut self) {
        let palette = &self.land.palette;
        let stone = [M::Stone, M::Granite, M::Diorite, M::Andesite].map(|rock| palette.block(rock));
        let deep = [M::Deepslate, M::Tuff].map(|rock| palette.block(rock));
        let air = palette.block(M::Air);
        for beside in 0..9 {
            let from = [
                self.origin[0] + (beside % 3 - 1) * 16,
                self.origin[1] + (beside / 3 - 1) * 16,
            ];
            // Every ore below a biome is looked up at the middle of its chunk.
            let biome = self.land.biome(from[0] + 8, from[1] + 8);
            for (index, ore) in ORES.iter().enumerate() {
                if !belongs(index, biome) {
                    continue;
                }
                let mut dice = Dice(hash(
                    self.land.seed ^ 0x6f72_6573,
                    from[0],
                    index as i64,
                    from[1],
                ));
                let veins = match ore.veins {
                    Each(veins) => veins,
                    Rare(chunks) => i32::from(dice.below(chunks) == 0),
                };
                for _ in 0..veins {
                    let x = from[0] + i64::from(dice.below(16));
                    let z = from[1] + i64::from(dice.below(16));
                    let y = match ore.heights {
                        Even(low, high) => low + dice.below(high - low + 1),
                        Middle(low, high) => {
                            let half = (high - low) / 2;
                            low + dice.below(half + 1) + dice.below(half + 1)
                        }
                    };
                    let own = Dice(dice.next());
                    if !(MIN_Y..MIN_Y + WORLD_HEIGHT as i32).contains(&y) {
                        continue;
                    }
                    self.vein(ore, [x, i64::from(y), z], own, (&stone, &deep, air));
                }
            }
        }
    }

    fn vein(
        &mut self,
        ore: &Ore,
        [x, y, z]: [i64; 3],
        mut dice: Dice,
        (stone, deep, air): (&[u32], &[u32], u32),
    ) {
        let size = f64::from(ore.size);
        let own = dice.0;
        // A long lump between two ends.
        let reach = size / 8.0 + size / 16.0 + 2.0;
        let far = |at: i64, from: i64| {
            (at as f64) + reach < from as f64 || at as f64 - reach > from as f64 + 16.0
        };
        if far(x, self.origin[0]) || far(z, self.origin[1]) {
            return;
        }
        let angle = dice.unit() * std::f64::consts::PI;
        let (sin, cos) = (angle.sin() * size / 8.0, angle.cos() * size / 8.0);
        let rise = [dice.below(3) - 2, dice.below(3) - 2].map(f64::from);
        let palette = &self.land.palette;
        let rock = ore.rock.map(|rock| palette.block(rock));
        for step in 0..ore.size {
            let part = f64::from(step) / size;
            let middle = [
                x as f64 + sin * (1.0 - 2.0 * part),
                y as f64 + rise[0] + (rise[1] - rise[0]) * part,
                z as f64 + cos * (1.0 - 2.0 * part),
            ];
            let thick = dice.unit() * size / 16.0;
            let radius = (((std::f64::consts::PI * part).sin() + 1.0) * thick + 1.0) / 2.0;
            let [mut low, mut high] =
                [-radius, radius].map(|by| middle.map(|axis| (axis + by).floor() as i64));
            // Only the part inside of this chunk.
            for (axis, from) in [(0, self.origin[0]), (2, self.origin[1])] {
                low[axis] = low[axis].max(from);
                high[axis] = high[axis].min(from + 15);
            }
            let away = |at: i64, axis: usize| ((at as f64 + 0.5 - middle[axis]) / radius).powi(2);
            for y in low[1]..=high[1] {
                let tall = away(y, 1);
                if tall >= 1.0 {
                    continue;
                }
                for z in low[2]..=high[2] {
                    let deep_in = tall + away(z, 2);
                    if deep_in >= 1.0 {
                        continue;
                    }
                    for x in low[0]..=high[0] {
                        if deep_in + away(x, 0) >= 1.0 {
                            continue;
                        }
                        let Some(index) = self.index(x, y as i32, z) else {
                            continue;
                        };
                        let old = self.blocks[index];
                        let new = if stone.contains(&old) {
                            rock[0]
                        } else if deep.contains(&old) {
                            rock[1]
                        } else {
                            continue;
                        };
                        if ore.hidden > 0.0 && self.airy([x, y, z], air) {
                            // The same answer for every chunk that asks.
                            let luck = Dice(hash(own, x, y, z)).unit();
                            if luck < ore.hidden {
                                continue;
                            }
                        }
                        self.blocks[index] = new;
                    }
                }
            }
        }
    }

    /// Whether air touches a block.
    fn airy(&self, [x, y, z]: [i64; 3], air: u32) -> bool {
        [
            [1, 0, 0],
            [-1, 0, 0],
            [0, 1, 0],
            [0, -1, 0],
            [0, 0, 1],
            [0, 0, -1],
        ]
        .iter()
        .any(|[dx, dy, dz]| self.get(x + dx, (y + dy) as i32, z + dz) == Some(air))
    }

    /// Ice on cold water, snow on everything else that the sky sees.
    pub(super) fn frost(&mut self) {
        let palette = &self.land.palette;
        let [air, water, grass, podzol] =
            [M::Air, M::Water, M::Grass, M::Podzol].map(|kind| palette.block(kind));
        let bare = self.bare();
        for index in 0..256 {
            let x = self.origin[0] + (index % 16) as i64;
            let z = self.origin[1] + (index / 16) as i64;
            let Some(column) = self.column(x, z) else {
                continue;
            };
            let Some(layer) = (0..WORLD_HEIGHT - 1)
                .rev()
                .find(|layer| self.blocks[layer * 256 + index] != air)
            else {
                continue;
            };
            let y = layer as i32 + MIN_Y;
            let mut cold = column.biome.cold(y + 1);
            if matches!(column.biome, B::FrozenOcean | B::DeepFrozenOcean) {
                // The ice of the sea has holes.
                cold = self.land.noise2(x, z, 23.0, 60) + 0.4 * self.land.noise2(x, z, 7.0, 61)
                    > -0.25;
            }
            if !cold {
                continue;
            }
            let top = layer * 256 + index;
            let old = self.blocks[top];
            if old == water {
                self.put(x, y, z, M::Ice);
            } else if !bare.contains(&old) {
                self.put(x, y + 1, z, M::Snow);
                if old == grass {
                    self.put(x, y, z, M::SnowyGrass);
                } else if old == podzol {
                    self.put(x, y, z, M::SnowyPodzol);
                }
            }
        }
    }

    /// Blocks on which no snow lies.
    fn bare(&self) -> Vec<u32> {
        let first = M::ShortGrass as usize;
        let plants = M::ALL[first..].iter().copied();
        let others = [
            M::Ice,
            M::PackedIce,
            M::BlueIce,
            M::Water,
            M::Lava,
            M::Snow,
            M::PowderSnow,
            M::PaleMossCarpet,
            M::SandstoneSlab,
        ];
        plants
            .chain(others)
            .filter(|kind| {
                !matches!(
                    kind,
                    M::Pumpkin
                        | M::Melon
                        | M::TubeBlock
                        | M::BrainBlock
                        | M::BubbleBlock
                        | M::FireBlock
                        | M::HornBlock
                )
            })
            .map(|kind| self.land.palette.block(kind))
            .collect()
    }
}
