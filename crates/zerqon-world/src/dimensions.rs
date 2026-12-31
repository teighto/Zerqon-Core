use crate::normal::{hash, lerp, smooth, value_noise};
use crate::{Chunk, MIN_Y, SECTION_VOLUME, Section, WORLD_HEIGHT};
use serde::{Deserialize, Serialize};

#[derive(
    Clone, Copy, Debug, Default, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize,
)]
#[serde(rename_all = "snake_case")]
pub enum Dimension {
    #[default]
    Overworld,
    Nether,
    End,
}

impl Dimension {
    pub const ALL: [Self; 3] = [Self::Overworld, Self::Nether, Self::End];

    pub fn key(self) -> &'static str {
        match self {
            Self::Overworld => "minecraft:overworld",
            Self::Nether => "minecraft:the_nether",
            Self::End => "minecraft:the_end",
        }
    }
    pub fn from_key(key: &str) -> Option<Self> {
        let key = key.strip_prefix("minecraft:").unwrap_or(key);
        match key {
            "overworld" => Some(Self::Overworld),
            "the_nether" | "nether" => Some(Self::Nether),
            "the_end" | "end" => Some(Self::End),
            _ => None,
        }
    }
    pub fn index(self) -> usize {
        self as usize
    }
    pub fn min_y(self) -> i32 {
        match self {
            Self::Overworld => MIN_Y,
            Self::Nether | Self::End => 0,
        }
    }
    pub fn height(self) -> usize {
        match self {
            Self::Overworld => WORLD_HEIGHT,
            Self::Nether | Self::End => 256,
        }
    }
    pub fn first_section(self) -> usize {
        ((self.min_y() - MIN_Y) / 16) as usize
    }
    pub fn section_count(self) -> usize {
        self.height() / 16
    }
    pub fn contains_y(self, y: i32) -> bool {
        (self.min_y()..self.min_y() + self.height() as i32).contains(&y)
    }
    pub fn has_skylight(self) -> bool {
        self != Self::Nether
    }
    pub fn folder_suffix(self) -> &'static str {
        match self {
            Self::Overworld => "",
            Self::Nether => "_nether",
            Self::End => "_the_end",
        }
    }
    pub fn coordinate_scale(self) -> f64 {
        if self == Self::Nether { 8.0 } else { 1.0 }
    }
}

#[derive(Clone, Copy, Debug)]
pub struct NetherPalette {
    pub air: u32,
    pub bedrock: u32,
    pub netherrack: u32,
    pub lava: u32,
    pub soul_sand: u32,
    pub soul_soil: u32,
    pub gravel: u32,
    pub glowstone: u32,
    pub magma: u32,
    pub quartz_ore: u32,
    pub gold_ore: u32,
    pub ancient_debris: u32,
    pub basalt: u32,
    pub blackstone: u32,
    pub crimson_nylium: u32,
    pub warped_nylium: u32,
    pub crimson_stem: u32,
    pub warped_stem: u32,
    pub nether_wart_block: u32,
    pub warped_wart_block: u32,
    pub shroomlight: u32,
    pub crimson_roots: u32,
    pub warped_roots: u32,
    pub crimson_fungus: u32,
    pub warped_fungus: u32,
    pub nether_wastes: i32,
    pub soul_sand_valley: i32,
    pub crimson_forest: i32,
    pub warped_forest: i32,
    pub basalt_deltas: i32,
}

#[derive(Clone, Copy, Debug)]
pub struct EndPalette {
    pub air: u32,
    pub bedrock: u32,
    pub end_stone: u32,
    pub obsidian: u32,
    pub end_portal: u32,
    pub end_gateway: u32,
    /// By the sides it reaches to: down, east, north, south, up and west.
    pub chorus_plant: [u32; 64],
    /// A chorus flower that grows no more.
    pub dead_flower: u32,
    pub the_end: i32,
    pub end_highlands: i32,
    pub end_midlands: i32,
    pub end_barrens: i32,
    pub small_end_islands: i32,
}

pub const NETHER_LAVA_LEVEL: i32 = 31;
pub const NETHER_CEILING: i32 = 127;
pub const END_SPAWN: [i32; 3] = [100, 49, 0];

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum NetherBiome {
    Wastes,
    SoulSandValley,
    Crimson,
    Warped,
    Basalt,
}

#[derive(Clone, Copy, Debug)]
pub struct NetherGenerator {
    seed: u64,
    palette: NetherPalette,
}

const GRID_XZ: usize = 4;
const GRID_Y: usize = 8;
const GRID_W: usize = 16 / GRID_XZ + 1;
const GRID_H: usize = 128 / GRID_Y + 1;

impl NetherGenerator {
    pub fn new(seed: u64, palette: NetherPalette) -> Self {
        Self {
            seed: seed ^ 0x6e65_7468_6572,
            palette,
        }
    }

    pub fn biome_at(&self, x: i64, z: i64) -> i32 {
        let p = self.palette;
        match self.biome(x, z) {
            NetherBiome::Wastes => p.nether_wastes,
            NetherBiome::SoulSandValley => p.soul_sand_valley,
            NetherBiome::Crimson => p.crimson_forest,
            NetherBiome::Warped => p.warped_forest,
            NetherBiome::Basalt => p.basalt_deltas,
        }
    }

    fn biome(&self, x: i64, z: i64) -> NetherBiome {
        let a = self.noise(x as f64 / 230.0, 0.0, z as f64 / 230.0, 40);
        let b = self.noise(x as f64 / 190.0, 0.0, z as f64 / 190.0, 41);
        if a > 0.32 {
            NetherBiome::SoulSandValley
        } else if a < -0.32 {
            NetherBiome::Crimson
        } else if b > 0.3 {
            NetherBiome::Warped
        } else if b < -0.36 {
            NetherBiome::Basalt
        } else {
            NetherBiome::Wastes
        }
    }

    fn noise(&self, x: f64, y: f64, z: f64, salt: u64) -> f64 {
        value_noise(self.seed, salt, x, y, z)
    }

    fn density(&self, x: f64, y: f64, z: f64) -> f64 {
        let mut value = self.noise(x / 86.0, y / 42.0, z / 86.0, 1) * 0.62
            + self.noise(x / 31.0, y / 21.0, z / 31.0, 2) * 0.3
            + self.noise(x / 11.0, y / 9.0, z / 11.0, 3) * 0.12;
        if y < 26.0 {
            value += (26.0 - y) / 26.0 * 0.9;
        }
        if y > 96.0 {
            value += (y - 96.0) / 31.0 * 0.95;
        }
        value - 0.04
    }

    fn solid_grid(&self, origin_x: i64, origin_z: i64) -> Vec<f64> {
        let mut grid = vec![0.0; GRID_W * GRID_W * GRID_H];
        for gx in 0..GRID_W {
            for gz in 0..GRID_W {
                for gy in 0..GRID_H {
                    grid[(gx * GRID_W + gz) * GRID_H + gy] = self.density(
                        (origin_x + (gx * GRID_XZ) as i64) as f64,
                        (gy * GRID_Y) as f64,
                        (origin_z + (gz * GRID_XZ) as i64) as f64,
                    );
                }
            }
        }
        grid
    }

    fn sample(grid: &[f64], lx: usize, y: usize, lz: usize) -> f64 {
        let (gx, tx) = (lx / GRID_XZ, (lx % GRID_XZ) as f64 / GRID_XZ as f64);
        let (gz, tz) = (lz / GRID_XZ, (lz % GRID_XZ) as f64 / GRID_XZ as f64);
        let (gy, ty) = (y / GRID_Y, (y % GRID_Y) as f64 / GRID_Y as f64);
        let at = |x: usize, z: usize, y: usize| grid[(x * GRID_W + z) * GRID_H + y];
        let corner = |y: usize| {
            lerp(
                lerp(at(gx, gz, y), at(gx + 1, gz, y), tx),
                lerp(at(gx, gz + 1, y), at(gx + 1, gz + 1, y), tx),
                tz,
            )
        };
        lerp(corner(gy), corner(gy + 1), ty)
    }

    fn solid_at(&self, x: i64, y: i32, z: i64) -> bool {
        if !(0..=NETHER_CEILING).contains(&y) {
            return false;
        }
        if y == 0 || y == NETHER_CEILING {
            return true;
        }
        let gx = x.div_euclid(GRID_XZ as i64) * GRID_XZ as i64;
        let gz = z.div_euclid(GRID_XZ as i64) * GRID_XZ as i64;
        let gy = (y as usize / GRID_Y) * GRID_Y;
        let corner = |dx: i64, dy: usize, dz: i64| {
            self.density((gx + dx) as f64, (gy + dy) as f64, (gz + dz) as f64)
        };
        let tx = (x - gx) as f64 / GRID_XZ as f64;
        let tz = (z - gz) as f64 / GRID_XZ as f64;
        let ty = (y as usize - gy) as f64 / GRID_Y as f64;
        let step = GRID_XZ as i64;
        let layer = |dy| {
            lerp(
                lerp(corner(0, dy, 0), corner(step, dy, 0), tx),
                lerp(corner(0, dy, step), corner(step, dy, step), tx),
                tz,
            )
        };
        lerp(layer(0), layer(GRID_Y), ty) > 0.0
    }

    /// Lowest open floor above the lava sea in a column, used for vegetation and portals.
    pub fn floor_at(&self, x: i64, z: i64) -> Option<i32> {
        (NETHER_LAVA_LEVEL + 1..NETHER_CEILING - 4).find(|&y| {
            self.solid_at(x, y - 1, z) && !self.solid_at(x, y, z) && !self.solid_at(x, y + 1, z)
        })
    }

    pub fn generate(&self, chunk_x: i32, chunk_z: i32) -> Chunk {
        let p = self.palette;
        let origin_x = i64::from(chunk_x) * 16;
        let origin_z = i64::from(chunk_z) * 16;
        let grid = self.solid_grid(origin_x, origin_z);
        let mut blocks = vec![p.air; WORLD_HEIGHT * 256];
        let index = |lx: usize, y: i32, lz: usize| (y - MIN_Y) as usize * 256 + lz * 16 + lx;
        for lz in 0..16 {
            for lx in 0..16 {
                let x = origin_x + lx as i64;
                let z = origin_z + lz as i64;
                let biome = self.biome(x, z);
                let mut solid = [false; 128];
                for (y, cell) in solid.iter_mut().enumerate() {
                    *cell = y == 0
                        || y == NETHER_CEILING as usize
                        || Self::sample(&grid, lx, y, lz) > 0.0;
                }
                for y in 0..=NETHER_CEILING {
                    let i = index(lx, y, lz);
                    let yi = y as usize;
                    if self.bedrock(x, y, z) {
                        blocks[i] = p.bedrock;
                        continue;
                    }
                    if !solid[yi] {
                        blocks[i] = if y <= NETHER_LAVA_LEVEL {
                            p.lava
                        } else {
                            p.air
                        };
                        continue;
                    }
                    let open_above = yi + 1 < 128 && !solid[yi + 1];
                    let depth = (1..=3)
                        .take_while(|d| yi + d < 128 && solid[yi + d])
                        .count();
                    blocks[i] = self.ground(x, y, z, biome, open_above, depth);
                }
            }
        }
        self.decorate(&mut blocks, origin_x, origin_z);
        finish(chunk_x, chunk_z, &blocks, p.air)
    }

    fn bedrock(&self, x: i64, y: i32, z: i64) -> bool {
        if y == 0 || y == NETHER_CEILING {
            return true;
        }
        let roll = hash(self.seed ^ 77, x, i64::from(y), z) % 5;
        ((1..=4).contains(&y) && roll >= y as u64)
            || ((123..=126).contains(&y) && roll >= (127 - y) as u64)
    }

    fn ground(
        &self,
        x: i64,
        y: i32,
        z: i64,
        biome: NetherBiome,
        open_above: bool,
        depth: usize,
    ) -> u32 {
        let p = self.palette;
        let near_lava = (NETHER_LAVA_LEVEL - 3..=NETHER_LAVA_LEVEL + 3).contains(&y);
        let patch = self.noise(x as f64 / 9.0, f64::from(y) / 6.0, z as f64 / 9.0, 30);
        if open_above && y < 110 {
            match biome {
                NetherBiome::Crimson => return p.crimson_nylium,
                NetherBiome::Warped => return p.warped_nylium,
                NetherBiome::SoulSandValley => {
                    return if patch > 0.0 {
                        p.soul_sand
                    } else {
                        p.soul_soil
                    };
                }
                NetherBiome::Basalt => {
                    return if patch > 0.15 { p.blackstone } else { p.basalt };
                }
                NetherBiome::Wastes if near_lava && patch > 0.35 => return p.gravel,
                NetherBiome::Wastes if near_lava && patch < -0.4 => return p.soul_sand,
                NetherBiome::Wastes => {}
            }
        }
        if biome == NetherBiome::SoulSandValley && depth < 3 && y < 110 {
            return p.soul_soil;
        }
        if biome == NetherBiome::Basalt && depth < 3 {
            return if patch > 0.0 { p.basalt } else { p.blackstone };
        }
        if near_lava && hash(self.seed ^ 31, x, i64::from(y), z).is_multiple_of(23) {
            return p.magma;
        }
        if (8..=22).contains(&y) && hash(self.seed ^ 32, x, i64::from(y), z).is_multiple_of(1900) {
            return p.ancient_debris;
        }
        if let Some(ore) = self.ore(x, y, z) {
            return ore;
        }
        p.netherrack
    }

    fn ore(&self, x: i64, y: i32, z: i64) -> Option<u32> {
        let y = i64::from(y);
        for cell_x in (x - 2).div_euclid(7)..=(x + 2).div_euclid(7) {
            for cell_y in (y - 2).div_euclid(7)..=(y + 2).div_euclid(7) {
                for cell_z in (z - 2).div_euclid(7)..=(z + 2).div_euclid(7) {
                    let cell = hash(self.seed ^ 33, cell_x, cell_y, cell_z);
                    let ore = match cell % 100 {
                        0..=13 => self.palette.quartz_ore,
                        14..=19 => self.palette.gold_ore,
                        _ => continue,
                    };
                    let dx = x - (cell_x * 7 + ((cell >> 16) % 7) as i64);
                    let dy = y - (cell_y * 7 + ((cell >> 20) % 7) as i64);
                    let dz = z - (cell_z * 7 + ((cell >> 24) % 7) as i64);
                    if dx * dx + dy * dy + dz * dz <= 3 {
                        return Some(ore);
                    }
                }
            }
        }
        None
    }

    fn decorate(&self, blocks: &mut [u32], origin_x: i64, origin_z: i64) {
        let p = self.palette;
        let at = |lx: usize, y: i32, lz: usize| (y - MIN_Y) as usize * 256 + lz * 16 + lx;
        for lz in 0..16 {
            for lx in 0..16 {
                let x = origin_x + lx as i64;
                let z = origin_z + lz as i64;
                for y in (NETHER_LAVA_LEVEL + 1)..NETHER_CEILING - 1 {
                    let here = at(lx, y, lz);
                    if blocks[here] != p.air {
                        continue;
                    }
                    let below = blocks[at(lx, y - 1, lz)];
                    let roll = hash(self.seed ^ 50, x, i64::from(y), z) % 100;
                    if below == p.crimson_nylium {
                        blocks[here] = match roll {
                            0..=11 => p.crimson_roots,
                            12..=14 => p.crimson_fungus,
                            _ => p.air,
                        };
                    } else if below == p.warped_nylium {
                        blocks[here] = match roll {
                            0..=11 => p.warped_roots,
                            12..=14 => p.warped_fungus,
                            _ => p.air,
                        };
                    }
                }
            }
        }
        self.glowstone_clusters(blocks, origin_x, origin_z);
        for cell_x in (origin_x - 4).div_euclid(8)..=(origin_x + 20).div_euclid(8) {
            for cell_z in (origin_z - 4).div_euclid(8)..=(origin_z + 20).div_euclid(8) {
                self.huge_fungus(blocks, origin_x, origin_z, cell_x, cell_z);
            }
        }
    }

    fn glowstone_clusters(&self, blocks: &mut [u32], origin_x: i64, origin_z: i64) {
        const CELL: i64 = 19;
        const RADIUS: i64 = 3;
        // Generate the entire cluster from world coordinates before clipping.
        // The inset keeps clusters from adjacent cells from joining into walls.
        let cells = |origin: i64| {
            (origin - RADIUS).div_euclid(CELL)..=(origin + 15 + RADIUS).div_euclid(CELL)
        };
        for cx in cells(origin_x) {
            for cz in cells(origin_z) {
                let seed = hash(self.seed ^ 60, cx, 0, cz);
                if seed % 100 >= 65 {
                    continue;
                }
                let x = cx * CELL + 4 + ((seed >> 8) % 11) as i64;
                let z = cz * CELL + 4 + ((seed >> 16) % 11) as i64;
                if !(origin_x - RADIUS..=origin_x + 15 + RADIUS).contains(&x)
                    || !(origin_z - RADIUS..=origin_z + 15 + RADIUS).contains(&z)
                {
                    continue;
                }
                let Some(y) = (43..=121).rev().find(|&y| !self.solid_at(x, y, z)) else {
                    continue;
                };
                // A solid cap four blocks deep at this height is netherrack,
                // except where a vein replaces the attachment point.
                if !(1..=4).all(|dy| self.solid_at(x, y + dy, z))
                    || self.ore(x, y + 1, z).is_some()
                    || (1..=2).any(|dy| self.solid_at(x, y - dy, z))
                {
                    continue;
                }
                let limit = 5 + ((seed >> 24) % 12) as usize;
                let mut cluster = Vec::with_capacity(limit);
                cluster.push((x, y, z));
                for attempt in 0..64 {
                    if cluster.len() == limit {
                        break;
                    }
                    let roll = hash(seed ^ 61, x, attempt, z);
                    let parent = (roll % cluster.len() as u64) as usize;
                    let (mut bx, mut by, mut bz) = cluster[parent];
                    match (roll >> 32) % 7 {
                        0 => bx -= 1,
                        1 => bx += 1,
                        2 => bz -= 1,
                        3 => bz += 1,
                        _ => by -= 1,
                    }
                    if by < y - 5
                        || (bx - x).pow(2) + (bz - z).pow(2) > RADIUS * RADIUS
                        || cluster.contains(&(bx, by, bz))
                        || self.solid_at(bx, by, bz)
                        || self.solid_at(bx, by - 1, bz)
                    {
                        continue;
                    }
                    cluster.push((bx, by, bz));
                }
                for (bx, by, bz) in cluster {
                    let (lx, lz) = (bx - origin_x, bz - origin_z);
                    if (0..16).contains(&lx) && (0..16).contains(&lz) {
                        let index = (by - MIN_Y) as usize * 256 + lz as usize * 16 + lx as usize;
                        if blocks[index] == self.palette.air {
                            blocks[index] = self.palette.glowstone;
                        }
                    }
                }
            }
        }
    }

    fn huge_fungus(
        &self,
        blocks: &mut [u32],
        origin_x: i64,
        origin_z: i64,
        cell_x: i64,
        cell_z: i64,
    ) {
        let p = self.palette;
        let bits = hash(self.seed ^ 70, cell_x, 0, cell_z);
        if bits % 100 >= 45 {
            return;
        }
        let x = cell_x * 8 + 1 + ((bits >> 8) % 6) as i64;
        let z = cell_z * 8 + 1 + ((bits >> 16) % 6) as i64;
        let (stem, cap) = match self.biome(x, z) {
            NetherBiome::Crimson => (p.crimson_stem, p.nether_wart_block),
            NetherBiome::Warped => (p.warped_stem, p.warped_wart_block),
            _ => return,
        };
        let Some(floor) = self.floor_at(x, z) else {
            return;
        };
        let height = 4 + ((bits >> 24) % 6) as i32;
        if (1..=height + 2).any(|dy| self.solid_at(x, floor + dy, z)) {
            return;
        }
        let mut put = |bx: i64, y: i32, bz: i64, state: u32, force: bool| {
            let lx = bx - origin_x;
            let lz = bz - origin_z;
            if !(0..16).contains(&lx) || !(0..16).contains(&lz) || !(1..NETHER_CEILING).contains(&y)
            {
                return;
            }
            let i = (y - MIN_Y) as usize * 256 + lz as usize * 16 + lx as usize;
            let current = blocks[i];
            if (force && current != p.glowstone)
                || current == p.air
                || current == p.crimson_roots
                || current == p.warped_roots
                || current == p.crimson_fungus
                || current == p.warped_fungus
            {
                blocks[i] = state;
            }
        };
        for dy in 0..height {
            put(x, floor + dy, z, stem, true);
        }
        let top = floor + height;
        for layer in 0..3 {
            let radius: i64 = if layer == 0 { 1 } else { 2 };
            let y = top - layer;
            for dx in -radius..=radius {
                for dz in -radius..=radius {
                    if dx.abs() == radius && dz.abs() == radius && radius > 1 {
                        continue;
                    }
                    if layer > 0 && dx.abs() < radius && dz.abs() < radius {
                        continue;
                    }
                    let roll = hash(self.seed ^ 71, x + dx, i64::from(y), z + dz) % 12;
                    put(
                        x + dx,
                        y,
                        z + dz,
                        if roll == 0 { p.shroomlight } else { cap },
                        false,
                    );
                }
            }
        }
    }
}

#[derive(Clone, Copy, Debug)]
pub struct EndGenerator {
    seed: u64,
    palette: EndPalette,
}

impl EndGenerator {
    pub fn new(seed: u64, palette: EndPalette) -> Self {
        Self {
            seed: seed ^ 0x0065_6e64,
            palette,
        }
    }

    pub fn biome_at(&self, x: i64, z: i64) -> i32 {
        if x * x + z * z <= 1024 * 1024 {
            self.palette.the_end
        } else {
            self.palette.end_highlands
        }
    }

    fn noise(&self, x: f64, y: f64, z: f64, salt: u64) -> f64 {
        value_noise(self.seed, salt, x, y, z)
    }

    fn main_island(&self, x: i64, y: i32, z: i64) -> bool {
        let d = ((x * x + z * z) as f64).sqrt();
        let radius = 92.0 + self.noise(x as f64 / 40.0, 0.0, z as f64 / 40.0, 1) * 14.0;
        if d >= radius {
            return false;
        }
        let t = 1.0 - (d / radius).powi(2);
        let top = 58.0 + t * 6.0 + self.noise(x as f64 / 24.0, 0.0, z as f64 / 24.0, 2) * 2.5;
        let bottom =
            60.0 - t.powf(0.6) * 46.0 + self.noise(x as f64 / 14.0, 0.0, z as f64 / 14.0, 3) * 5.0;
        (bottom..=top).contains(&f64::from(y))
    }

    fn outer_island(&self, x: i64, y: i32, z: i64) -> bool {
        const CELL: i64 = 56;
        for cell_x in (x - 40).div_euclid(CELL)..=(x + 40).div_euclid(CELL) {
            for cell_z in (z - 40).div_euclid(CELL)..=(z + 40).div_euclid(CELL) {
                let cx = cell_x * CELL + CELL / 2;
                let cz = cell_z * CELL + CELL / 2;
                if cx * cx + cz * cz < 1000 * 1000 {
                    continue;
                }
                let bits = hash(self.seed ^ 5, cell_x, 0, cell_z);
                if bits % 100 >= 45 {
                    continue;
                }
                let ix = cx + ((bits >> 8) % 24) as i64 - 12;
                let iz = cz + ((bits >> 16) % 24) as i64 - 12;
                let radius = 12.0 + ((bits >> 24) % 22) as f64;
                let height = 48.0 + ((bits >> 32) % 24) as f64;
                let d = (((x - ix).pow(2) + (z - iz).pow(2)) as f64).sqrt()
                    + self.noise(x as f64 / 9.0, 0.0, z as f64 / 9.0, 6) * 4.0;
                if d >= radius {
                    continue;
                }
                let t = 1.0 - (d / radius).powi(2);
                let top = height + t * 3.0;
                let bottom = height - smooth(t) * radius * 0.7;
                if (bottom..=top).contains(&f64::from(y)) {
                    return true;
                }
            }
        }
        false
    }

    pub fn surface_at(&self, x: i64, z: i64) -> Option<i32> {
        (1..200)
            .rev()
            .find(|&y| self.main_island(x, y, z) || self.outer_island(x, y, z))
    }

    fn pillars(&self) -> [(i64, i64, i64, i32); 10] {
        let mut heights: [i32; 10] = std::array::from_fn(|i| 76 + 3 * i as i32);
        for i in (1..10).rev() {
            let j = (hash(self.seed ^ 9, i as i64, 0, 0) % (i as u64 + 1)) as usize;
            heights.swap(i, j);
        }
        std::array::from_fn(|i| {
            let angle = 2.0 * (-std::f64::consts::PI + std::f64::consts::PI / 10.0 * i as f64);
            let x = (42.0 * angle.cos()).floor() as i64;
            let z = (42.0 * angle.sin()).floor() as i64;
            let radius = 2 + (heights[i] - 76) as i64 / 9;
            (x, z, radius, heights[i])
        })
    }

    pub fn generate(&self, chunk_x: i32, chunk_z: i32) -> Chunk {
        let p = self.palette;
        let origin_x = i64::from(chunk_x) * 16;
        let origin_z = i64::from(chunk_z) * 16;
        let mut blocks = vec![p.air; WORLD_HEIGHT * 256];
        let index =
            |lx: i64, y: i32, lz: i64| (y - MIN_Y) as usize * 256 + lz as usize * 16 + lx as usize;
        let near_center = origin_x.abs().max(origin_z.abs()) < 160;
        let outer = (origin_x.abs() + 16).max(origin_z.abs() + 16) > 900;
        if near_center || outer {
            for lz in 0..16 {
                for lx in 0..16 {
                    let x = origin_x + lx;
                    let z = origin_z + lz;
                    for y in 1..120 {
                        if (near_center && self.main_island(x, y, z))
                            || (outer && self.outer_island(x, y, z))
                        {
                            blocks[index(lx, y, lz)] = p.end_stone;
                        }
                    }
                }
            }
        }
        let mut put = |x: i64, y: i32, z: i64, state: u32| {
            let lx = x - origin_x;
            let lz = z - origin_z;
            if (0..16).contains(&lx) && (0..16).contains(&lz) && (0..256).contains(&y) {
                blocks[index(lx, y, lz)] = state;
            }
        };
        if near_center {
            for (px, pz, radius, height) in self.pillars() {
                for x in px - radius..=px + radius {
                    for z in pz - radius..=pz + radius {
                        if (x - px).pow(2) + (z - pz).pow(2) <= radius * radius + 1 {
                            for y in 40..=height {
                                put(x, y, z, p.obsidian);
                            }
                        }
                    }
                }
                put(px, height + 1, pz, p.bedrock);
            }
            let base = self.surface_at(0, 0).unwrap_or(60);
            for x in -4_i64..=4 {
                for z in -4_i64..=4 {
                    let d = x * x + z * z;
                    if d <= 12 {
                        put(x, base, z, p.bedrock);
                    }
                    if (6..=12).contains(&d) {
                        put(x, base + 1, z, p.bedrock);
                    } else if d < 6 {
                        put(x, base + 1, z, p.end_portal);
                    }
                    if d <= 12 {
                        for y in base + 2..base + 5 {
                            put(x, y, z, p.air);
                        }
                    }
                }
            }
            for y in base..base + 4 {
                put(0, y, 0, p.bedrock);
            }
        }
        let [sx, sy, sz] = END_SPAWN;
        let (sx, sz) = (i64::from(sx), i64::from(sz));
        for x in sx - 2..=sx + 2 {
            for z in sz - 2..=sz + 2 {
                put(x, sy - 1, z, p.obsidian);
                for y in sy..sy + 3 {
                    put(x, y, z, p.air);
                }
            }
        }
        finish(chunk_x, chunk_z, &blocks, p.air)
    }
}

pub(crate) fn finish(chunk_x: i32, chunk_z: i32, blocks: &[u32], air: u32) -> Chunk {
    let sections = std::array::from_fn(|section| {
        let offset = section * SECTION_VOLUME;
        let states = &blocks[offset..offset + SECTION_VOLUME];
        if states.iter().all(|&state| state == air) {
            Section::uniform(air)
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

#[cfg(test)]
pub(crate) mod tests {
    use super::*;

    fn nether() -> NetherPalette {
        NetherPalette {
            air: 0,
            bedrock: 1,
            netherrack: 2,
            lava: 3,
            soul_sand: 4,
            soul_soil: 5,
            gravel: 6,
            glowstone: 7,
            magma: 8,
            quartz_ore: 9,
            gold_ore: 10,
            ancient_debris: 11,
            basalt: 12,
            blackstone: 13,
            crimson_nylium: 14,
            warped_nylium: 15,
            crimson_stem: 16,
            warped_stem: 17,
            nether_wart_block: 18,
            warped_wart_block: 19,
            shroomlight: 20,
            crimson_roots: 21,
            warped_roots: 22,
            crimson_fungus: 23,
            warped_fungus: 24,
            nether_wastes: 0,
            soul_sand_valley: 1,
            crimson_forest: 2,
            warped_forest: 3,
            basalt_deltas: 4,
        }
    }

    pub(crate) fn end() -> EndPalette {
        EndPalette {
            air: 0,
            bedrock: 1,
            end_stone: 2,
            obsidian: 3,
            end_portal: 4,
            end_gateway: 5,
            chorus_plant: std::array::from_fn(|sides| 100 + sides as u32),
            dead_flower: 6,
            the_end: 0,
            end_highlands: 1,
            end_midlands: 2,
            end_barrens: 3,
            small_end_islands: 4,
        }
    }

    #[test]
    fn dimension_layout_matches_vanilla_dimension_types() {
        assert_eq!(Dimension::Overworld.first_section(), 0);
        assert_eq!(Dimension::Overworld.section_count(), 24);
        assert_eq!(Dimension::Nether.first_section(), 4);
        assert_eq!(Dimension::Nether.section_count(), 16);
        assert_eq!(Dimension::End.min_y(), 0);
        assert!(!Dimension::Nether.has_skylight());
        for dimension in Dimension::ALL {
            assert_eq!(Dimension::from_key(dimension.key()), Some(dimension));
        }
        assert_eq!(Dimension::from_key("nether"), Some(Dimension::Nether));
    }

    #[test]
    fn nether_has_bedrock_shell_caverns_and_a_lava_sea() {
        let generator = NetherGenerator::new(7, nether());
        let chunk = generator.generate(0, 0);
        assert_eq!(chunk.to_bytes(), generator.generate(0, 0).to_bytes());
        let mut solid = 0;
        let mut open = 0;
        for x in 0..16 {
            for z in 0..16 {
                assert_eq!(chunk.get_block(x, 0, z), Some(1));
                assert_eq!(chunk.get_block(x, NETHER_CEILING, z), Some(1));
                assert_eq!(chunk.get_block(x, 200, z), Some(0));
                assert_eq!(chunk.get_block(x, -10, z), Some(0));
                for y in 32..100 {
                    match chunk.get_block(x, y, z) {
                        Some(0) => open += 1,
                        _ => solid += 1,
                    }
                }
            }
        }
        let total = f64::from(solid + open);
        assert!(f64::from(open) / total > 0.15, "open {open} solid {solid}");
        assert!(f64::from(solid) / total > 0.2, "open {open} solid {solid}");
        let seas = (-8..8)
            .flat_map(|cx| (-8..8).map(move |cz| (cx, cz)))
            .any(|(cx, cz)| {
                let chunk = generator.generate(cx, cz);
                chunk.get_block(8, NETHER_LAVA_LEVEL, 8) == Some(3)
            });
        assert!(seas, "lava sea is missing in a 16x16 chunk area");
    }

    #[test]
    fn nether_generation_matches_point_queries_across_chunk_edges() {
        let generator = NetherGenerator::new(99, nether());
        let left = generator.generate(-1, 3);
        let right = generator.generate(0, 3);
        for z in 0..16_u8 {
            for y in 5..120 {
                let wz = 48 + i64::from(z);
                let expect = |x: i64, chunk: &Chunk, lx: u8| {
                    let state = chunk.get_block(lx, y, z).unwrap();
                    let solid = generator.solid_at(x, y, wz);
                    (state, solid)
                };
                let (state, solid) = expect(-1, &left, 15);
                if !solid {
                    assert!(
                        matches!(state, 0 | 3 | 7 | 21..=24 | 16..=20),
                        "{state} at -1 {y} {wz}"
                    );
                }
                let (state, solid) = expect(0, &right, 0);
                if !solid {
                    assert!(
                        matches!(state, 0 | 3 | 7 | 21..=24 | 16..=20),
                        "{state} at 0 {y} {wz}"
                    );
                }
            }
        }
    }

    #[test]
    fn end_has_main_island_pillars_exit_portal_and_spawn_platform() {
        let generator = EndGenerator::new(3, end());
        let center = generator.generate(0, 0);
        let top = generator.surface_at(1, 1).unwrap();
        assert!((50..80).contains(&top), "{top}");
        assert!((0..16).any(|x| (0..16).any(|z| center.get_block(x, 0, z) == Some(0))));
        let portal =
            (0..4).any(|x| (0..4).any(|z| (40..90).any(|y| center.get_block(x, y, z) == Some(4))));
        assert!(portal);
        let [sx, sy, sz] = END_SPAWN;
        let spawn = generator.generate(sx.div_euclid(16), sz.div_euclid(16));
        let (lx, lz) = (sx.rem_euclid(16) as u8, sz.rem_euclid(16) as u8);
        assert_eq!(spawn.get_block(lx, sy - 1, lz), Some(3));
        assert_eq!(spawn.get_block(lx, sy, lz), Some(0));
        assert_eq!(spawn.get_block(lx, sy + 1, lz), Some(0));
        let pillars = generator.pillars();
        let (px, pz, _, height) = pillars[0];
        let chunk = generator.generate(px.div_euclid(16) as i32, pz.div_euclid(16) as i32);
        let (lx, lz) = (px.rem_euclid(16) as u8, pz.rem_euclid(16) as u8);
        assert_eq!(chunk.get_block(lx, height, lz), Some(3));
        assert_eq!(chunk.get_block(lx, height + 1, lz), Some(1));
        let void = generator.generate(30, 0);
        assert!(void.sections().iter().all(|s| s.uniform_state() == Some(0)));
        let far = (0..40).any(|i| generator.surface_at(1200 + i * 13, i * 7).is_some());
        assert!(far, "outer islands are missing");
    }
}
