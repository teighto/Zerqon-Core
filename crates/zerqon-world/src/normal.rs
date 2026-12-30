//! Initial native terrain generator. Deterministic for a seed, but not a vanilla seed replica.
use crate::{Chunk, MIN_Y, SECTION_VOLUME, Section, WORLD_HEIGHT};

pub const NORMAL_SEA_LEVEL: i32 = 62;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum NormalVersion {
    V1,
    V2,
    /// Land with all biomes, see `LandGenerator`.
    V3,
}

/// Registry IDs resolved by the application; generation never assumes numeric IDs.
#[derive(Clone, Copy, Debug)]
pub struct NormalPalette {
    pub air: u32,
    pub bedrock: u32,
    pub stone: u32,
    pub deepslate: u32,
    pub dirt: u32,
    pub grass: u32,
    pub short_grass: u32,
    pub sand: u32,
    pub sandstone: u32,
    pub gravel: u32,
    pub water: u32,
    pub lava: u32,
    pub snow: u32,
    pub oak_log: u32,
    pub oak_leaves: u32,
    pub spruce_log: u32,
    pub spruce_leaves: u32,
    pub coal_ore: u32,
    pub iron_ore: u32,
    pub copper_ore: u32,
    pub gold_ore: u32,
    pub redstone_ore: u32,
    pub diamond_ore: u32,
    pub plains: i32,
    pub forest: i32,
    pub desert: i32,
    pub snowy_plains: i32,
    pub ocean: i32,
    pub river: i32,
    pub mountains: i32,
}

/// What buildings do to the land before they are put on it.
pub trait Shaping {
    /// The height of a column instead of its natural one.
    fn height(&self, x: i64, z: i64, natural: i32) -> i32;
    /// Whether there must not be a cave.
    fn solid(&self, x: i64, y: i32, z: i64) -> bool;
    /// Whether no tree may grow here.
    fn clear(&self, x: i64, z: i64) -> bool;
}

pub(crate) struct Wild;

impl Shaping for Wild {
    fn height(&self, _: i64, _: i64, natural: i32) -> i32 {
        natural
    }
    fn solid(&self, _: i64, _: i32, _: i64) -> bool {
        false
    }
    fn clear(&self, _: i64, _: i64) -> bool {
        false
    }
}

/// Immutable and cheap to copy into bounded worker jobs.
#[derive(Clone, Copy, Debug)]
pub struct NormalGenerator {
    seed: u64,
    palette: NormalPalette,
    version: NormalVersion,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Biome {
    Plains,
    Forest,
    Desert,
    Snow,
    Ocean,
    River,
    Mountains,
}

#[derive(Clone, Copy)]
struct Column {
    height: i32,
    biome: Biome,
    shore: Option<Shore>,
}

#[derive(Clone, Copy)]
enum Shore {
    Sand,
    Gravel,
    Stone,
}

#[derive(Clone, Copy)]
struct Tree {
    x: i64,
    z: i64,
    ground: i32,
    height: i32,
    spruce: bool,
}

impl NormalGenerator {
    pub fn new(seed: u64, palette: NormalPalette) -> Self {
        Self::with_version(seed, palette, NormalVersion::V2)
    }

    pub fn with_version(seed: u64, palette: NormalPalette, version: NormalVersion) -> Self {
        Self {
            seed,
            palette,
            version,
        }
    }

    /// Every biome that this land may have.
    pub fn biomes(&self) -> [i32; 7] {
        let p = self.palette;
        [
            p.plains,
            p.forest,
            p.desert,
            p.snowy_plains,
            p.ocean,
            p.river,
            p.mountains,
        ]
    }

    /// Nominal solid surface, excluding water and vegetation.
    pub fn surface_height(&self, world_x: i64, world_z: i64) -> i32 {
        self.relief(world_x, world_z).0
    }

    /// Sample each quart cell at world block coordinates (`quart * 4`).
    /// Chunk stores blocks only; the client biome palette is supplied by the caller.
    pub fn biome_at(&self, world_x: i64, world_z: i64) -> i32 {
        match self.column(world_x, world_z).biome {
            Biome::Plains => self.palette.plains,
            Biome::Forest => self.palette.forest,
            Biome::Desert => self.palette.desert,
            Biome::Snow => self.palette.snowy_plains,
            Biome::Ocean => self.palette.ocean,
            Biome::River => self.palette.river,
            Biome::Mountains => self.palette.mountains,
        }
    }

    pub fn generate(&self, chunk_x: i32, chunk_z: i32) -> Chunk {
        self.generate_shaped(chunk_x, chunk_z, &Wild)
    }

    pub fn generate_shaped(&self, chunk_x: i32, chunk_z: i32, shaping: &dyn Shaping) -> Chunk {
        let origin_x = i64::from(chunk_x) * 16;
        let origin_z = i64::from(chunk_z) * 16;
        let columns: [Column; 256] = std::array::from_fn(|index| {
            let (x, z) = (
                origin_x + (index % 16) as i64,
                origin_z + (index / 16) as i64,
            );
            let mut column = self.column(x, z);
            column.height = shaping.height(x, z, column.height).clamp(MIN_Y + 8, 300);
            column
        });
        let mut blocks = vec![self.palette.air; WORLD_HEIGHT * 256];
        for (index, column) in columns.iter().copied().enumerate() {
            let x = origin_x + (index % 16) as i64;
            let z = origin_z + (index / 16) as i64;
            for y in MIN_Y..=column.height.max(NORMAL_SEA_LEVEL) {
                blocks[(y - MIN_Y) as usize * 256 + index] = self.terrain(x, y, z, column, shaping);
            }
        }
        // Global anchors include neighboring cells: crowns do not stop at chunk edges.
        for cell_x in (origin_x - 3).div_euclid(6)..=(origin_x + 18).div_euclid(6) {
            for cell_z in (origin_z - 3).div_euclid(6)..=(origin_z + 18).div_euclid(6) {
                if let Some(tree) = self.tree(cell_x, cell_z)
                    && !shaping.clear(tree.x, tree.z)
                    && shaping.height(tree.x, tree.z, tree.ground) == tree.ground
                {
                    self.place_tree(&mut blocks, origin_x, origin_z, tree);
                }
            }
        }
        for (index, column) in columns.iter().enumerate() {
            let surface = (column.height - MIN_Y) as usize * 256 + index;
            let above = surface + 256;
            if blocks[surface] == self.palette.grass
                && blocks.get(above) == Some(&self.palette.air)
                && hash(
                    self.seed,
                    origin_x + (index % 16) as i64,
                    91,
                    origin_z + (index / 16) as i64,
                )
                .is_multiple_of(9)
            {
                blocks[above] = self.palette.short_grass;
            }
        }
        let sections = std::array::from_fn(|section| {
            let offset = section * SECTION_VOLUME;
            let states = &blocks[offset..offset + SECTION_VOLUME];
            if states.iter().all(|&state| state == self.palette.air) {
                Section::uniform(self.palette.air)
            } else {
                Section::from_fn(|index| states[index])
            }
        });
        Chunk {
            x: chunk_x,
            z: chunk_z,
            sections,
            block_entities: Default::default(),
            painted: None,
        }
    }

    fn relief(&self, x: i64, z: i64) -> (i32, bool, f64) {
        let continental = self.noise2(x, z, 720.0, 1);
        let hills = self.noise2(x, z, 170.0, 2) * 11.0
            + self.noise2(x, z, 57.0, 3) * 5.0
            + self.noise2(x, z, 19.0, 4) * 1.7;
        let mountain_field = self.noise2(x, z, 310.0, 5);
        let mountain = ((mountain_field - 0.1) * 1.7).clamp(0.0, 1.0);
        let ridge = 1.0 - self.noise2(x, z, 94.0, 6).abs();
        let mut height =
            68.0 + continental * 43.0 + hills + mountain * mountain * (38.0 + ridge * 76.0);
        let river_distance = self.noise2(x, z, 260.0, 7).abs();
        let river = river_distance < 0.047;
        if river {
            let bank = smooth((river_distance / 0.047).clamp(0.0, 1.0));
            let strength = smooth(((132.0 - height) / 30.0).clamp(0.0, 1.0))
                * smooth(((continental + 0.28) / 0.1).clamp(0.0, 1.0));
            height = lerp(height, 57.0, (1.0 - bank) * strength);
        }
        let height = height.round().clamp(23.0, 226.0) as i32;
        (height, river, mountain)
    }

    fn column(&self, x: i64, z: i64) -> Column {
        let (height, river, mountain) = self.relief(x, z);
        let temperature = self.noise2(x, z, 470.0, 8);
        let moisture = self.noise2(x, z, 360.0, 9);
        // Keep the original macro-climate. Smaller, continuous fields bend the
        // transition and vary the snow line independently of the chunk grid.
        let (temperature, moisture, snow_line) = match self.version {
            NormalVersion::V1 => (temperature, moisture, 142),
            NormalVersion::V2 | NormalVersion::V3 => {
                let edge = self.noise2(x, z, 43.0, 15) + 0.4 * self.noise2(x, z, 11.0, 16);
                (
                    temperature + edge * 0.08,
                    moisture + 0.06 * self.noise2(x, z, 37.0, 17),
                    142 + (edge * 8.0).round() as i32,
                )
            }
        };
        let sea_floor = match self.version {
            NormalVersion::V1 => NORMAL_SEA_LEVEL - 1,
            NormalVersion::V2 | NormalVersion::V3 => NORMAL_SEA_LEVEL,
        };
        let biome = if river && height <= NORMAL_SEA_LEVEL + 1 {
            Biome::River
        } else if height < sea_floor {
            Biome::Ocean
        } else if temperature < -0.22 || height > snow_line {
            Biome::Snow
        } else if mountain > 0.4 && height > 100 {
            Biome::Mountains
        } else if temperature > 0.22 && moisture < 0.12 {
            Biome::Desert
        } else if moisture > 0.02 {
            Biome::Forest
        } else {
            Biome::Plains
        };
        let shore = match self.version {
            NormalVersion::V1 => None,
            NormalVersion::V2 | NormalVersion::V3 => self.shore(x, z, height, temperature),
        };
        Column {
            height,
            biome,
            shore,
        }
    }

    fn shore(&self, x: i64, z: i64, height: i32, temperature: f64) -> Option<Shore> {
        let elevation = height - NORMAL_SEA_LEVEL;
        if elevation > 3 {
            return None;
        }
        let coast = self.noise2(x, z, 29.0, 18);
        let detail = self.noise2(x, z, 7.0, 19);
        if elevation >= 0 {
            let rise = 1.4 + coast * 1.2 + detail * 0.5;
            if f64::from(elevation) > rise.round() {
                return None;
            }
            // Probe the same global height field on both sides of any chunk
            // edge. A low inland plateau must not become a beach.
            let width = 4 + (coast * 2.0 + detail).round() as i64;
            let near_water = [1, width].into_iter().any(|d| {
                [(x - d, z), (x + d, z), (x, z - d), (x, z + d)]
                    .into_iter()
                    .any(|(x, z)| self.surface_height(x, z) < NORMAL_SEA_LEVEL)
            });
            if !near_water {
                return None;
            }
        }
        let sediment = coast + 0.6 * detail;
        // The intermediate temperature band buffers snow from warm sand.
        Some(if temperature < -0.12 {
            if sediment > 0.45 && elevation >= -2 {
                Shore::Stone
            } else {
                Shore::Gravel
            }
        } else if elevation < -8 || (temperature < -0.04 && sediment < 0.0) {
            Shore::Gravel
        } else {
            Shore::Sand
        })
    }

    fn terrain(&self, x: i64, y: i32, z: i64, column: Column, shaping: &dyn Shaping) -> u32 {
        let p = self.palette;
        if y == MIN_Y
            || (y < MIN_Y + 4 && hash(self.seed ^ 10, x, i64::from(y), z) % 4 > (y - MIN_Y) as u64)
        {
            return p.bedrock;
        }
        if y > column.height {
            return p.water;
        }
        if y < column.height - 5 && y > MIN_Y + 4 && self.cave(x, y, z) && !shaping.solid(x, y, z) {
            return if y < -54 { p.lava } else { p.air };
        }
        let depth = column.height - y;
        if depth <= 3
            && let Some(shore) = column.shore
        {
            return match shore {
                Shore::Sand if depth < 3 => p.sand,
                Shore::Sand => p.sandstone,
                Shore::Gravel if depth < 2 => p.gravel,
                Shore::Gravel | Shore::Stone => p.stone,
            };
        }
        if depth == 0 {
            return match column.biome {
                Biome::Desert => p.sand,
                Biome::Ocean | Biome::River if self.version == NormalVersion::V1 => {
                    if column.height >= 54 {
                        p.sand
                    } else {
                        p.gravel
                    }
                }
                Biome::Snow => p.snow,
                Biome::Mountains if column.height > 120 => p.stone,
                _ if self.version == NormalVersion::V1 && column.height <= NORMAL_SEA_LEVEL + 1 => {
                    p.sand
                }
                _ => p.grass,
            };
        }
        if depth <= 3 {
            return match column.biome {
                Biome::Desert => {
                    if depth < 3 {
                        p.sand
                    } else {
                        p.sandstone
                    }
                }
                Biome::Ocean | Biome::River => p.gravel,
                Biome::Mountains if column.height > 120 => p.stone,
                _ => p.dirt,
            };
        }
        if let Some(ore) = self.ore(x, y, z) {
            return ore;
        }
        if y < 0 { p.deepslate } else { p.stone }
    }

    fn cave(&self, x: i64, y: i32, z: i64) -> bool {
        let a = self.noise3(x as f64 / 36.0, f64::from(y) / 24.0, z as f64 / 36.0, 11);
        let b = self.noise3(x as f64 / 27.0, f64::from(y) / 19.0, z as f64 / 27.0, 12);
        a * a + b * b < 0.010 || (y < 35 && a > 0.64)
    }

    fn ore(&self, x: i64, y: i32, z: i64) -> Option<u32> {
        let y = i64::from(y);
        // Veins are global spheres, including centers in neighboring lattice cells.
        // Looking only at the current cell would cut a vein at chunk-aligned borders.
        for cell_x in (x - 2).div_euclid(8)..=(x + 2).div_euclid(8) {
            for cell_y in (y - 2).div_euclid(8)..=(y + 2).div_euclid(8) {
                for cell_z in (z - 2).div_euclid(8)..=(z + 2).div_euclid(8) {
                    let cell = hash(self.seed ^ 13, cell_x, cell_y, cell_z);
                    let p = self.palette;
                    let ore = match cell % 1000 {
                        0..=109 if (0..=150).contains(&y) => p.coal_ore,
                        110..=179 if y <= 100 => p.iron_ore,
                        180..=219 if (0..=72).contains(&y) => p.copper_ore,
                        220..=234 if y < 32 => p.gold_ore,
                        235..=259 if y < 0 => p.redstone_ore,
                        260..=269 if y < -16 => p.diamond_ore,
                        _ => continue,
                    };
                    let dx = x - (cell_x * 8 + ((cell >> 16) & 7) as i64);
                    let dy = y - (cell_y * 8 + ((cell >> 19) & 7) as i64);
                    let dz = z - (cell_z * 8 + ((cell >> 22) & 7) as i64);
                    if dx * dx + dy * dy + dz * dz <= 6 {
                        return Some(ore);
                    }
                }
            }
        }
        None
    }

    fn tree(&self, cell_x: i64, cell_z: i64) -> Option<Tree> {
        let bits = hash(self.seed ^ 14, cell_x, 0, cell_z);
        let x = cell_x * 6 + 1 + ((bits >> 8) % 4) as i64;
        let z = cell_z * 6 + 1 + ((bits >> 16) % 4) as i64;
        let column = self.column(x, z);
        let chance = match column.biome {
            Biome::Forest => 62,
            Biome::Plains => 7,
            Biome::Snow if column.height < 139 => 28,
            _ => return None,
        };
        if bits % 100 >= chance || column.shore.is_some() || column.height <= NORMAL_SEA_LEVEL + 1 {
            return None;
        }
        if [(x - 2, z), (x + 2, z), (x, z - 2), (x, z + 2)]
            .iter()
            .any(|&(x, z)| (self.surface_height(x, z) - column.height).abs() > 3)
        {
            return None;
        }
        let spruce = column.biome == Biome::Snow;
        Some(Tree {
            x,
            z,
            ground: column.height,
            height: if spruce {
                7 + ((bits >> 24) % 3) as i32
            } else {
                4 + ((bits >> 24) % 3) as i32
            },
            spruce,
        })
    }

    fn place_tree(&self, blocks: &mut [u32], origin_x: i64, origin_z: i64, tree: Tree) {
        let p = self.palette;
        let (log, leaves) = if tree.spruce {
            (p.spruce_log, p.spruce_leaves)
        } else {
            (p.oak_log, p.oak_leaves)
        };
        let mut put = |x: i64, y: i32, z: i64, state: u32, trunk: bool| {
            let x = x - origin_x;
            let z = z - origin_z;
            if !(0..16).contains(&x)
                || !(0..16).contains(&z)
                || !(MIN_Y..MIN_Y + WORLD_HEIGHT as i32).contains(&y)
            {
                return;
            }
            let index = (y - MIN_Y) as usize * 256 + z as usize * 16 + x as usize;
            if blocks[index] == p.air
                || (trunk && (blocks[index] == p.oak_leaves || blocks[index] == p.spruce_leaves))
            {
                blocks[index] = state;
            }
        };
        for y in 1..=tree.height {
            put(tree.x, tree.ground + y, tree.z, log, true);
        }
        let top = tree.ground + tree.height;
        let layers = if tree.spruce { 6 } else { 3 };
        for down in 0..=layers {
            let radius: i64 = if tree.spruce {
                (1 + down / 2).min(3)
            } else if down >= 1 {
                2
            } else {
                1
            };
            for dx in -radius..=radius {
                for dz in -radius..=radius {
                    if dx.abs() == radius && dz.abs() == radius && radius > 1 {
                        continue;
                    }
                    put(
                        tree.x + dx,
                        top + 1 - down as i32,
                        tree.z + dz,
                        leaves,
                        false,
                    );
                }
            }
        }
    }

    fn noise2(&self, x: i64, z: i64, scale: f64, salt: u64) -> f64 {
        self.noise3(x as f64 / scale, 0.0, z as f64 / scale, salt)
    }

    fn noise3(&self, x: f64, y: f64, z: f64, salt: u64) -> f64 {
        value_noise(self.seed, salt, x, y, z)
    }
}

pub(crate) fn value_noise(seed: u64, salt: u64, x: f64, y: f64, z: f64) -> f64 {
    let ix = x.floor() as i64;
    let iy = y.floor() as i64;
    let iz = z.floor() as i64;
    let tx = smooth(x - ix as f64);
    let ty = smooth(y - iy as f64);
    let tz = smooth(z - iz as f64);
    let salted = seed.wrapping_add(salt.wrapping_mul(0x9e3779b97f4a7c15));
    let value = |dx, dy, dz| {
        let bits = hash(salted, ix + dx, iy + dy, iz + dz);
        (bits >> 11) as f64 * (2.0 / ((1_u64 << 53) as f64)) - 1.0
    };
    let low = lerp(
        lerp(value(0, 0, 0), value(1, 0, 0), tx),
        lerp(value(0, 0, 1), value(1, 0, 1), tx),
        tz,
    );
    if ty == 0.0 {
        return low;
    }
    let high = lerp(
        lerp(value(0, 1, 0), value(1, 1, 0), tx),
        lerp(value(0, 1, 1), value(1, 1, 1), tx),
        tz,
    );
    lerp(low, high, ty)
}

pub(crate) fn smooth(value: f64) -> f64 {
    value * value * (3.0 - 2.0 * value)
}
pub(crate) fn lerp(a: f64, b: f64, value: f64) -> f64 {
    a + (b - a) * value
}
pub(crate) fn hash(seed: u64, x: i64, y: i64, z: i64) -> u64 {
    let mut value = seed
        ^ (x as u64).wrapping_mul(0x9e3779b97f4a7c15)
        ^ (y as u64).wrapping_mul(0xbf58476d1ce4e5b9)
        ^ (z as u64).wrapping_mul(0x94d049bb133111eb);
    value = (value ^ (value >> 30)).wrapping_mul(0xbf58476d1ce4e5b9);
    value = (value ^ (value >> 27)).wrapping_mul(0x94d049bb133111eb);
    value ^ (value >> 31)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn palette() -> NormalPalette {
        NormalPalette {
            air: 0,
            bedrock: 1,
            stone: 2,
            deepslate: 3,
            dirt: 4,
            grass: 5,
            short_grass: 22,
            sand: 6,
            sandstone: 7,
            gravel: 8,
            water: 9,
            lava: 10,
            snow: 11,
            oak_log: 12,
            oak_leaves: 13,
            spruce_log: 14,
            spruce_leaves: 15,
            coal_ore: 16,
            iron_ore: 17,
            copper_ore: 18,
            gold_ore: 19,
            redstone_ore: 20,
            diamond_ore: 21,
            plains: 0,
            forest: 1,
            desert: 2,
            snowy_plains: 3,
            ocean: 4,
            river: 5,
            mountains: 6,
        }
    }

    #[test]
    fn existing_world_bytes_are_stable() {
        let fixtures = [(0, 0, 0), (42, -3, 7), (1337, 37, -49), (u64::MAX, -64, 18)];
        let mut digest = crc32fast::Hasher::new();
        for (seed, x, z) in fixtures {
            let generator = NormalGenerator::with_version(seed, palette(), NormalVersion::V1);
            digest.update(&generator.generate(x, z).to_bytes());
            for dx in 0..16 {
                for dz in 0..16 {
                    digest.update(
                        &generator
                            .biome_at(i64::from(x) * 16 + dx, i64::from(z) * 16 + dz)
                            .to_le_bytes(),
                    );
                }
            }
        }
        assert_eq!(digest.finalize(), 0x25d0_36a1);
    }

    #[test]
    fn land_follows_the_buildings_on_it() {
        struct Yard;
        impl Shaping for Yard {
            fn height(&self, x: i64, _: i64, natural: i32) -> i32 {
                if x < 8 { 90 } else { natural }
            }
            fn solid(&self, _: i64, _: i32, _: i64) -> bool {
                true
            }
            fn clear(&self, _: i64, _: i64) -> bool {
                true
            }
        }
        let p = palette();
        let generator = NormalGenerator::new(42, p);
        for (cx, cz) in [(0, 0), (3, -7), (12, 5)] {
            let chunk = generator.generate_shaped(cx, cz, &Yard);
            for (dx, dz) in [(0, 0), (5, 9), (15, 15)] {
                let (x, z) = (i64::from(cx) * 16 + dx, i64::from(cz) * 16 + dz);
                let top = Yard.height(x, z, generator.surface_height(x, z));
                let block = |y| chunk.get_block(dx as u8, y, dz as u8).unwrap();
                assert_ne!(block(top), p.air);
                assert!((MIN_Y..top).all(|y| block(y) != p.air));
                let logs = [p.oak_log, p.spruce_log];
                assert!((top + 1..200).all(|y| !logs.contains(&block(y))));
            }
        }
    }

    #[test]
    fn new_coasts_buffer_snow_from_sand_without_changing_height_or_removing_beaches() {
        let p = palette();
        for seed in [42, 1337, 0, 84] {
            let generator = NormalGenerator::new(seed, p);
            let original = NormalGenerator::with_version(seed, p, NormalVersion::V1);
            let mut shore = [0; 3];
            let mut snow = 0;
            for z in (-1024..1024).step_by(32) {
                let mut last = p.air;
                for x in -1024..1024 {
                    let c = generator.column(x, z);
                    assert_eq!(c.height, original.surface_height(x, z));
                    let now = generator.terrain(x, c.height, z, c, &Wild);
                    snow += i32::from(now == p.snow);
                    if c.height < NORMAL_SEA_LEVEL {
                        assert_ne!(now, p.snow, "snow underwater at {seed} {x} {z}");
                    } else if let Some(material) = c.shore {
                        shore[material as usize] += 1;
                    }
                    assert!(
                        !((last == p.snow && now == p.sand) || (last == p.sand && now == p.snow)),
                        "abrupt snow/sand boundary at {seed} {x} {z}"
                    );
                    last = now;
                }
            }
            assert!(
                snow > 0 && shore.into_iter().all(|count| count > 0),
                "seed {seed}: {snow}, {shore:?}"
            );
        }
    }

    #[test]
    fn adjacent_shore_chunks_use_the_same_global_columns_in_either_generation_order() {
        let p = palette();
        let generator = NormalGenerator::new(42, p);
        for (x, z) in [(4, -64), (-1, 0), (-42, 17)] {
            let left = generator.generate(x, z);
            let right = generator.generate(x + 1, z);
            assert_eq!(right.to_bytes(), generator.generate(x + 1, z).to_bytes());
            assert_eq!(left.to_bytes(), generator.generate(x, z).to_bytes());
            for (chunk, dx) in [(&left, 15), (&right, 0)] {
                for dz in 0..16 {
                    let wx = 16 * i64::from(chunk.x) + i64::from(dx);
                    let wz = 16 * i64::from(z) + i64::from(dz);
                    let column = generator.column(wx, wz);
                    assert_eq!(
                        chunk.get_block(dx, column.height, dz),
                        Some(generator.terrain(wx, column.height, wz, column, &Wild))
                    );
                }
            }
        }
    }

    #[test]
    fn deterministic_terrain_and_tree_canopies_cross_negative_chunk_edges() {
        let generator = NormalGenerator::new(1337, palette());
        let first = generator.generate(-1, 0);
        assert_eq!(first.to_bytes(), generator.generate(-1, 0).to_bytes());
        let second = generator.generate(0, 0);
        for z in 0..16 {
            let left = generator.surface_height(-1, z);
            let right = generator.surface_height(0, z);
            assert!((left - right).abs() <= 8);
            assert_ne!(first.get_block(15, left, z as u8), Some(palette().air));
            assert_ne!(second.get_block(0, right, z as u8), Some(palette().air));
            assert_eq!(first.get_block(15, MIN_Y, z as u8), Some(palette().bedrock));
        }
        assert!(first.sections()[crate::SECTION_COUNT - 1].uniform_state() == Some(palette().air));
        assert!(first.heap_bytes() < WORLD_HEIGHT * 256 * 4 / 3);
        assert!(
            (-128..=128)
                .step_by(8)
                .any(|x| generator.surface_height(x, 0)
                    != NormalGenerator::new(1338, palette()).surface_height(x, 0))
        );
        let tree = (-50..=0)
            .flat_map(|x| (-50..=50).map(move |z| (x, z)))
            .filter_map(|(x, z)| generator.tree(x, z))
            .find(|tree| tree.x.rem_euclid(16) == 14)
            .expect("bounded region has a crown crossing a negative chunk edge");
        let left_x = tree.x.div_euclid(16) as i32;
        let chunk_z = tree.z.div_euclid(16) as i32;
        let left = generator.generate(left_x, chunk_z);
        let right = generator.generate(left_x + 1, chunk_z);
        let expected = if tree.spruce {
            palette().spruce_leaves
        } else {
            palette().oak_leaves
        };
        let y = tree.ground + tree.height - 1;
        let z = tree.z.rem_euclid(16) as u8;
        assert_eq!(left.get_block(15, y, z), Some(expected));
        assert_eq!(right.get_block(0, y, z), Some(expected));
    }
}
