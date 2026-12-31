//! The End as the official server makes it: the same islands, biomes, towers and
//! chorus plants for the same seed.
use crate::{Chunk, MIN_Y, SECTION_VOLUME, WORLD_HEIGHT, dimensions::EndPalette};
use sha2::Digest as _;
use std::{
    cell::RefCell,
    collections::{BTreeMap, HashMap},
    rc::Rc,
    sync::Arc,
};

/// The land lies below this layer.
const HEIGHT: usize = 128;
/// The density is known in the corners of cells of this size.
const WIDE: i32 = 8;
const TALL: i32 = 4;
const LAYERS: usize = HEIGHT / TALL as usize + 1;
/// What a chorus plant reaches to every side.
const SPREAD: i32 = 8;

/// Java's generator of chance, over bits of its own or those of Xoroshiro.
enum Chance {
    Legacy(i64),
    Mixed(u64, u64),
}

impl Chance {
    const MASK: i64 = (1 << 48) - 1;

    fn legacy(seed: u64) -> Self {
        Self::Legacy((seed as i64 ^ 0x5_DEEC_E66D) & Self::MASK)
    }

    fn mixed(seed: u64) -> Self {
        let mix = |value: u64| {
            let value = (value ^ value >> 30).wrapping_mul(0xBF58_476D_1CE4_E5B9);
            let value = (value ^ value >> 27).wrapping_mul(0x94D0_49BB_1331_11EB);
            value ^ value >> 31
        };
        let low = seed ^ 0x6A09_E667_F3BC_C909;
        let high = low.wrapping_add(0x9E37_79B9_7F4A_7C15);
        Self::Mixed(mix(low), mix(high))
    }

    /// The chance of one kind of decoration in one chunk.
    fn decoration(seed: u64, [x, z]: [i32; 2], index: u64, step: u64) -> Self {
        let mut first = Self::mixed(seed);
        let (a, b) = (first.long() | 1, first.long() | 1);
        let [x, z] = [x, z].map(|axis| i64::from(axis * 16));
        let place = x.wrapping_mul(a).wrapping_add(z.wrapping_mul(b)) as u64 ^ seed;
        Self::mixed(place.wrapping_add(index).wrapping_add(10_000 * step))
    }

    fn bits(&mut self, count: u32) -> i32 {
        match self {
            Self::Legacy(state) => {
                *state = state.wrapping_mul(0x5_DEEC_E66D).wrapping_add(0xB) & Self::MASK;
                (*state >> (48 - count)) as i32
            }
            Self::Mixed(low, high) => {
                let (a, mut b) = (*low, *high);
                let out = a.wrapping_add(b).rotate_left(17).wrapping_add(a);
                b ^= a;
                *low = a.rotate_left(49) ^ b ^ b << 21;
                *high = b.rotate_left(28);
                (out >> (64 - count)) as i32
            }
        }
    }

    fn long(&mut self) -> i64 {
        (i64::from(self.bits(32)) << 32).wrapping_add(i64::from(self.bits(32)))
    }

    fn below(&mut self, bound: i32) -> i32 {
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
        self.bits(24) as f32 * (1.0 / (1 << 24) as f32)
    }

    fn double(&mut self) -> f64 {
        let high = i64::from(self.bits(26)) << 27;
        (high + i64::from(self.bits(27))) as f64 * (1.0 / (1_i64 << 53) as f64)
    }
}

const GRADIENTS: [[f32; 3]; 16] = [
    [1.0, 1.0, 0.0],
    [-1.0, 1.0, 0.0],
    [1.0, -1.0, 0.0],
    [-1.0, -1.0, 0.0],
    [1.0, 0.0, 1.0],
    [-1.0, 0.0, 1.0],
    [1.0, 0.0, -1.0],
    [-1.0, 0.0, -1.0],
    [0.0, 1.0, 1.0],
    [0.0, -1.0, 1.0],
    [0.0, 1.0, -1.0],
    [0.0, -1.0, -1.0],
    [1.0, 1.0, 0.0],
    [0.0, -1.0, 1.0],
    [-1.0, 1.0, 0.0],
    [0.0, -1.0, -1.0],
];

fn lerp(part: f32, from: f32, to: f32) -> f32 {
    from + part * (to - from)
}

fn smoothstep(part: f32) -> f32 {
    part * part * part * (part * (part * 6.0 - 15.0) + 10.0)
}

fn wrap(value: f64) -> f64 {
    const ROUND: f64 = 33_554_432.0;
    if (-ROUND / 2.0..ROUND / 2.0).contains(&value) {
        return value;
    }
    value - (value / ROUND + 0.5).floor() * ROUND
}

#[derive(Debug)]
struct Lattice {
    order: [u8; 256],
    offset: [f64; 3],
}

impl Lattice {
    fn new(chance: &mut Chance) -> Self {
        let offset = std::array::from_fn(|_| chance.double() * 256.0);
        let mut order = std::array::from_fn(|index| index as u8);
        for index in 0..256 {
            let other = index + chance.below(256 - index as i32) as usize;
            order.swap(index, other);
        }
        Self { order, offset }
    }

    fn at(&self, index: i32) -> i32 {
        i32::from(self.order[(index & 255) as usize])
    }

    fn gradient(&self, index: i32) -> [f32; 3] {
        GRADIENTS[(self.at(index) & 15) as usize]
    }

    /// Simplex noise in the plane, which says where islands are.
    fn simplex(&self, x: f64, z: f64) -> f32 {
        let root = 3.0_f64.sqrt();
        let (skew, back) = (0.5 * (root - 1.0), (3.0 - root) / 6.0);
        let slope = (x + z) * skew;
        let (i, j) = ((x + slope).floor() as i32, (z + slope).floor() as i32);
        let shift = f64::from(i + j) * back;
        let (x0, z0) = (x - (f64::from(i) - shift), z - (f64::from(j) - shift));
        let (di, dj) = if x0 > z0 { (1, 0) } else { (0, 1) };
        let (x1, z1) = (x0 - f64::from(di) + back, z0 - f64::from(dj) + back);
        let (x2, z2) = (x0 - 1.0 + 2.0 * back, z0 - 1.0 + 2.0 * back);
        let (i, j) = (i & 255, j & 255);
        let corner = |index: i32, x: f64, z: f64| {
            let left = 0.5 - x * x - z * z;
            if left < 0.0 {
                return 0.0;
            }
            let [gx, gy, _] = GRADIENTS[(index % 12) as usize].map(f64::from);
            let left = left * left;
            left * left * (gx * x + gy * z)
        };
        let sum = corner(self.at(i + self.at(j)), x0, z0)
            + corner(self.at(i + di + self.at(j + dj)), x1, z1)
            + corner(self.at(i + 1 + self.at(j + 1)), x2, z2);
        (70.0 * sum) as f32
    }
}

/// One octave whose vertical steps are smeared over `fudge`.
#[derive(Debug)]
struct Octave {
    lattice: Lattice,
    fudge: f64,
    frequency: f64,
    amplitude: f32,
}

impl Octave {
    fn stack(chance: &mut Chance, count: i32, fudge: f64, total: f64) -> Vec<Self> {
        let mut amplitude = total / (2.0_f64.powi(count) - 1.0);
        let mut frequency = 1.0;
        (0..count)
            .map(|_| {
                let octave = Self {
                    lattice: Lattice::new(chance),
                    fudge: fudge * frequency,
                    frequency,
                    amplitude: amplitude as f32,
                };
                frequency /= 2.0;
                amplitude *= 2.0;
                octave
            })
            .collect()
    }

    /// Adds this octave to a column of corners.
    fn add(&self, sum: &mut [f32; LAYERS], [x, z]: [i32; 2], wide: f64, tall: f64) {
        let lattice = &self.lattice;
        let [ox, oy, oz] = lattice.offset;
        let (wide, tall) = (wide * self.frequency, tall * self.frequency);
        let across = |at: i32, offset: f64| {
            let at = wrap(f64::from(at) * wide) + offset;
            let cell = at.floor();
            (cell as i32, (at - cell) as f32)
        };
        let ((cx, fx), (cz, fz)) = (across(x, ox), across(z, oz));
        let (sx, sz) = (smoothstep(fx), smoothstep(fz));
        let (west, east) = (lattice.at(cx), lattice.at(cx + 1));
        let mut last = None;
        let mut flat = [0.0_f32; 8];
        let mut rise = [0.0_f32; 8];
        for (layer, sum) in sum.iter_mut().enumerate() {
            let raw = (layer as i32 * TALL) as f64 * tall;
            let y = wrap(raw) + oy;
            let floor = y.floor();
            let cy = floor as i32;
            let part = y - floor;
            let sy = smoothstep(part as f32);
            if last != Some(cy) {
                last = Some(cy);
                let below = [lattice.at(west + cy), lattice.at(east + cy)];
                let above = [lattice.at(west + cy + 1), lattice.at(east + cy + 1)];
                for corner in 0..8 {
                    let [dx, dy, dz] = [corner & 1, corner >> 1 & 1, corner >> 2];
                    let row = if dy == 0 { below[dx] } else { above[dx] };
                    let [gx, gy, gz] = lattice.gradient(row + cz + dz as i32);
                    flat[corner] = gx * (fx - dx as f32) + gz * (fz - dz as f32);
                    rise[corner] = gy;
                }
            }
            let smear = if raw >= 0.0 && raw < part { raw } else { part };
            let smear = (smear / self.fudge + f64::from(1.0e-7_f32)).floor() * self.fudge;
            let fy = (part - smear) as f32;
            let value =
                |corner: usize| flat[corner] + rise[corner] * (fy - (corner >> 1 & 1) as f32);
            let plane = |corner: usize| {
                lerp(
                    sy,
                    lerp(sx, value(corner), value(corner + 1)),
                    lerp(sx, value(corner + 2), value(corner + 3)),
                )
            };
            *sum += self.amplitude * lerp(sz, plane(0), plane(4));
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum EndBiome {
    Middle,
    Highlands,
    Midlands,
    Barrens,
    SmallIslands,
}

/// The solid blocks of one chunk without any plants, a bit for each layer.
type Ground = [u128; 256];

/// Whether a building stands in a column, so that no plant begins there.
pub type Taken<'a> = &'a dyn Fn(i32, i32) -> bool;

pub struct EndLand {
    seed: u64,
    palette: EndPalette,
    islands: Lattice,
    low: Vec<Octave>,
    high: Vec<Octave>,
    main: Vec<Octave>,
    /// Blurs the borders between biomes.
    blur: i64,
}

impl std::fmt::Debug for EndLand {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "EndLand({})", self.seed as i64)
    }
}

/// A tower of the middle island.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Spike {
    pub center: [i32; 2],
    pub radius: i32,
    pub height: i32,
}

/// The bare land around a chunk, made as far as somebody asks for it.
struct Survey<'a> {
    land: &'a EndLand,
    known: RefCell<HashMap<[i32; 2], Rc<Ground>>>,
}

impl Survey<'_> {
    fn chunk(&self, at: [i32; 2]) -> Rc<Ground> {
        if let Some(ground) = self.known.borrow().get(&at) {
            return Rc::clone(ground);
        }
        let ground = Rc::new(self.land.ground(at));
        self.known.borrow_mut().insert(at, Rc::clone(&ground));
        ground
    }

    fn column(&self, x: i32, z: i32) -> u128 {
        let ground = self.chunk([x.div_euclid(16), z.div_euclid(16)]);
        ground[(z.rem_euclid(16) * 16 + x.rem_euclid(16)) as usize]
    }

    fn solid(&self, [x, y, z]: [i32; 3]) -> bool {
        (0..HEIGHT as i32).contains(&y) && self.column(x, z) >> y & 1 == 1
    }

    /// The first free layer, or zero above the void.
    fn top(&self, x: i32, z: i32) -> i32 {
        (u128::BITS - self.column(x, z).leading_zeros()) as i32
    }
}

/// Everything that was put into the air, by its place.
type Growth = BTreeMap<[i32; 3], Part>;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Part {
    Stem,
    Flower,
    Stone,
    Block(u32),
}

const SIDES: [[i32; 2]; 4] = [[0, -1], [1, 0], [0, 1], [-1, 0]];

impl EndLand {
    pub fn new(seed: u64, palette: EndPalette) -> Self {
        let mut chance = Chance::legacy(seed);
        for _ in 0..17_292 {
            chance.bits(32);
        }
        let islands = Lattice::new(&mut chance);
        let mut chance = Chance::legacy(seed);
        let smear = 684.412 * 0.25 * 4.0;
        let whole = 0.999_984_741_210_937_5;
        let digest = sha2::Sha256::digest(seed.to_le_bytes());
        let blur = digest[..8].try_into().expect("a digest has 32 bytes");
        Self {
            seed,
            palette,
            islands,
            blur: i64::from_le_bytes(blur),
            low: Octave::stack(&mut chance, 16, smear, whole),
            high: Octave::stack(&mut chance, 16, smear, whole),
            main: Octave::stack(&mut chance, 8, smear / 160.0, 12.75),
        }
    }

    /// How far a place is inside of an island.
    fn island(&self, x: i32, z: i32) -> f32 {
        let middle = 100.0 - (x as f32 * x as f32 + z as f32 * z as f32).sqrt();
        let middle = (middle.clamp(-100.0, 80.0) - 8.0) * 0.007_812_5;
        let (x, z) = (x / 8, z / 8);
        let ([hx, hz], [rx, rz]) = ([x / 2, z / 2], [x % 2, z % 2]);
        let mut best = -100.0_f32;
        for dx in -12..=12 {
            for dz in -12..=12 {
                let (cx, cz) = (i64::from(hx + dx), i64::from(hz + dz));
                if cx * cx + cz * cz <= 4096 || self.islands.simplex(cx as f64, cz as f64) >= -0.9 {
                    continue;
                }
                let kind = (cx as f32).abs() * 3439.0 + (cz as f32).abs() * 147.0;
                let steep = kind % 13.0 + 9.0;
                let (ax, az) = ((rx - dx * 2) as f32, (rz - dz * 2) as f32);
                let height = 100.0 - (ax * ax + az * az).sqrt() * steep;
                best = best.max(height.clamp(-100.0, 80.0));
            }
        }
        middle.max((best - 8.0) / 128.0)
    }

    pub fn kind_at(&self, x: i32, z: i32) -> EndBiome {
        let [cx, cz] = [x, z].map(|axis| axis.div_euclid(16));
        if i64::from(cx).pow(2) + i64::from(cz).pow(2) <= 4096 {
            return EndBiome::Middle;
        }
        match self.island((cx * 2 + 1) * 8, (cz * 2 + 1) * 8) {
            height if height > 0.25 => EndBiome::Highlands,
            height if height >= -0.0625 => EndBiome::Midlands,
            height if height < -0.21875 => EndBiome::SmallIslands,
            _ => EndBiome::Barrens,
        }
    }

    /// The biome that decorations find at a block. The borders between biomes
    /// are uneven for them.
    fn felt_at(&self, at: [i32; 3]) -> EndBiome {
        let [x, y, z] = at.map(|axis| axis - 2);
        let mut best = (f64::INFINITY, [0; 2]);
        for corner in 0..8 {
            let far = [corner >> 2 & 1, corner >> 1 & 1, corner & 1];
            let cell = [(x >> 2) + far[0], (y >> 2) + far[1], (z >> 2) + far[2]];
            let mut state = self.blur;
            let mut mix = |salt: i64| {
                let factor = state
                    .wrapping_mul(6_364_136_223_846_793_005)
                    .wrapping_add(1_442_695_040_888_963_407);
                state = state.wrapping_mul(factor).wrapping_add(salt);
                ((state >> 24).rem_euclid(1024) as f64 / 1024.0 - 0.5) * 0.9
            };
            let mut shift = 0.0;
            for axis in cell.into_iter().chain(cell) {
                shift = mix(i64::from(axis));
            }
            let shifts = [shift, mix(self.blur), mix(self.blur)];
            let offset = [x, y, z].map(|axis| f64::from(axis & 3) / 4.0);
            let way = |axis: usize| (offset[axis] - f64::from(far[axis]) + shifts[axis]).powi(2);
            let distance = way(2) + way(1) + way(0);
            if distance < best.0 {
                best = (distance, [cell[0], cell[2]]);
            }
        }
        let [x, z] = best.1.map(|cell| cell * 4);
        self.kind_at(x, z)
    }

    /// Whether decorations of a biome may start in this chunk.
    fn grows(&self, [x, z]: [i32; 2], kind: EndBiome) -> bool {
        (-1..=1).any(|dx| (-1..=1).any(|dz| self.kind_at((x + dx) * 16, (z + dz) * 16) == kind))
    }

    pub fn biome_at(&self, x: i64, z: i64) -> i32 {
        let p = &self.palette;
        match self.kind_at(x as i32, z as i32) {
            EndBiome::Middle => p.the_end,
            EndBiome::Highlands => p.end_highlands,
            EndBiome::Midlands => p.end_midlands,
            EndBiome::Barrens => p.end_barrens,
            EndBiome::SmallIslands => p.small_end_islands,
        }
    }

    /// The density in the corners of the cells of one column.
    fn density(&self, x: i32, z: i32) -> [f32; LAYERS] {
        let scale = 684.412 * 0.25;
        let sum = |octaves: &[Octave], wide: f64, tall: f64| {
            let mut sum = [0.0; LAYERS];
            for octave in octaves {
                octave.add(&mut sum, [x, z], wide, tall);
            }
            sum
        };
        let main = sum(&self.main, scale / 80.0, scale / 160.0);
        let part = main.map(|value| (value + 0.5).clamp(0.0, 1.0));
        let needed = |octaves: &[Octave], idle: f32| {
            if part.iter().all(|part| *part == idle) {
                [0.0; LAYERS]
            } else {
                sum(octaves, scale, scale)
            }
        };
        let (low, high) = (needed(&self.low, 1.0), needed(&self.high, 0.0));
        let island = self.island(x, z);
        std::array::from_fn(|layer| {
            let y = layer as i32 * TALL;
            let between = |part: f32, from: f32, to: f32| match part {
                0.0 => from,
                1.0 => to,
                _ => lerp(part, from, to),
            };
            let base = between(part[layer], low[layer], high[layer]);
            let up = 1.0 + (y.clamp(56, 312) - 56) as f32 * (-1.0 / 256.0);
            let value = between(up, -23.4375, island + base);
            let down = (y.clamp(4, 32) - 4) as f32 * (1.0 / 28.0);
            between(down, -0.234_375, value) * 0.64
        })
    }

    fn ground(&self, [chunk_x, chunk_z]: [i32; 2]) -> Ground {
        let corners: [[f32; LAYERS]; 9] = std::array::from_fn(|index| {
            let (x, z) = ((index % 3) as i32, (index / 3) as i32);
            self.density(chunk_x * 16 + x * WIDE, chunk_z * 16 + z * WIDE)
        });
        let mut ground = [0; 256];
        for z in 0..16_usize {
            for x in 0..16_usize {
                let corner = z / 8 * 3 + x / 8;
                let [px, pz] = [x, z].map(|axis| (axis % 8) as f32 * (1.0 / WIDE as f32));
                let level = |layer: usize| {
                    let at = |corner: usize| corners[corner][layer];
                    let west = lerp(pz, at(corner), at(corner + 3));
                    let east = lerp(pz, at(corner + 1), at(corner + 4));
                    lerp(px, west, east)
                };
                let mut column = 0_u128;
                let mut low = level(0);
                for layer in 0..LAYERS - 1 {
                    let high = level(layer + 1);
                    let step = (high - low) * (1.0 / TALL as f32);
                    let mut value = low;
                    for up in 0..TALL as usize {
                        // Squeezing it later never changes its sign.
                        if value > 0.0 {
                            column |= 1 << (layer * TALL as usize + up);
                        }
                        value += step;
                    }
                    low = high;
                }
                ground[z * 16 + x] = column;
            }
        }
        ground
    }

    /// The highest block of the bare land.
    pub fn surface_at(&self, x: i64, z: i64) -> Option<i32> {
        let (x, z) = (x as i32, z as i32);
        let survey = self.survey();
        Some(survey.top(x, z) - 1).filter(|y| *y >= 0)
    }

    fn survey(&self) -> Survey<'_> {
        Survey {
            land: self,
            known: RefCell::default(),
        }
    }

    /// The towers around the portal.
    pub fn spikes(&self) -> [Spike; 10] {
        let mut chance = Chance::legacy((Chance::legacy(self.seed).long() & 65_535) as u64);
        let mut order: [i32; 10] = std::array::from_fn(|index| index as i32);
        for left in (2..=10).rev() {
            order.swap(left - 1, chance.below(left as i32) as usize);
        }
        std::array::from_fn(|index| {
            use std::f64::consts::PI;
            let angle = 2.0 * (-PI + PI / 10.0 * index as f64);
            Spike {
                center: [angle.cos(), angle.sin()].map(|axis| (42.0 * axis).floor() as i32),
                radius: 2 + order[index] / 3,
                height: 76 + order[index] * 3,
            }
        })
    }

    /// The small islands that belong to one chunk.
    fn small_islands(&self, chunk: [i32; 2], growth: &mut Growth) {
        if !self.grows(chunk, EndBiome::SmallIslands) {
            return;
        }
        let mut chance = Chance::decoration(self.seed, chunk, 0, 0);
        if chance.float() >= 1.0 / 14.0 {
            return;
        }
        let count = if chance.below(4) < 3 { 1 } else { 2 };
        for _ in 0..count {
            let x = chunk[0] * 16 + chance.below(16);
            let z = chunk[1] * 16 + chance.below(16);
            let y = 55 + chance.below(16);
            if self.felt_at([x, y, z]) != EndBiome::SmallIslands {
                continue;
            }
            let mut size = chance.below(3) as f32 + 4.0;
            let mut down = 0;
            while size > 0.5 {
                let span = (-size).floor() as i32..=size.ceil() as i32;
                for dx in span.clone() {
                    for dz in span.clone() {
                        if (dx * dx + dz * dz) as f32 <= (size + 1.0) * (size + 1.0) {
                            growth.insert([x + dx, y - down, z + dz], Part::Stone);
                        }
                    }
                }
                size -= chance.below(2) as f32 + 0.5;
                down += 1;
            }
        }
    }

    /// The gateway back to the middle that one chunk may have.
    fn way_back(&self, chunk: [i32; 2], survey: &Survey<'_>) -> Option<[i32; 3]> {
        let mut chance = Chance::decoration(self.seed, chunk, GATEWAY, 4);
        if chance.float() >= 1.0 / 700.0 {
            return None;
        }
        let x = chunk[0] * 16 + chance.below(16);
        let z = chunk[1] * 16 + chance.below(16);
        let top = survey.top(x, z);
        if top <= 0 {
            return None;
        }
        let y = top + 3 + chance.below(7);
        (self.felt_at([x, y, z]) == EndBiome::Highlands).then_some([x, y, z])
    }

    fn plants(&self, chunk: [i32; 2], survey: &Survey<'_>, taken: Taken<'_>, growth: &mut Growth) {
        let mut chance = Chance::decoration(self.seed, chunk, 0, 9);
        let mut own = Growth::new();
        for _ in 0..chance.below(5) {
            let x = chunk[0] * 16 + chance.below(16);
            let z = chunk[1] * 16 + chance.below(16);
            let y = survey.top(x, z);
            // A plant that is there already lies above the ground.
            let grown = own.keys().any(|at| at[0] == x && at[2] == z && at[1] >= y);
            let home = |y| self.felt_at([x, y, z]) == EndBiome::Highlands;
            if y <= 0 || grown || taken(x, z) || !home(y) {
                continue;
            }
            let mut garden = Garden {
                survey,
                growth: &mut own,
                chance: &mut chance,
                root: [x, z],
            };
            garden.growth.insert([x, y, z], Part::Stem);
            garden.grow([x, y, z], 0);
        }
        growth.extend(own);
    }

    pub fn generate(&self, chunk_x: i32, chunk_z: i32) -> Chunk {
        self.generate_beside(chunk_x, chunk_z, &|_, _| false)
    }

    pub fn generate_beside(&self, chunk_x: i32, chunk_z: i32, taken: Taken<'_>) -> Chunk {
        let p = &self.palette;
        let survey = self.survey();
        let ground = survey.chunk([chunk_x, chunk_z]);
        let mut blocks = vec![p.air; WORLD_HEIGHT * 256];
        let index = |x: usize, y: usize, z: usize| (y + -MIN_Y as usize) * 256 + z * 16 + x;
        for (column, solid) in ground.iter().enumerate() {
            let mut left = *solid;
            while left != 0 {
                let y = left.trailing_zeros() as usize;
                blocks[index(column % 16, y, column / 16)] = p.end_stone;
                left &= left - 1;
            }
        }
        let mut growth = Growth::new();
        let around = (-1..=1).flat_map(|x| (-1..=1).map(move |z| [chunk_x + x, chunk_z + z]));
        for chunk in around {
            self.small_islands(chunk, &mut growth);
            if self.grows(chunk, EndBiome::Highlands) {
                self.plants(chunk, &survey, taken, &mut growth);
                if let Some(gate) = self.way_back(chunk, &survey) {
                    for (at, state) in gate_blocks(gate, p) {
                        growth.insert(at, Part::Block(state));
                    }
                }
            }
        }
        let [x0, z0] = [chunk_x * 16, chunk_z * 16];
        for (&[x, y, z], part) in &growth {
            let (lx, lz) = (x - x0, z - z0);
            if !(0..16).contains(&lx) || !(0..16).contains(&lz) || !(0..256).contains(&y) {
                continue;
            }
            let state = match part {
                Part::Stone => p.end_stone,
                Part::Flower => p.dead_flower,
                Part::Block(state) => *state,
                Part::Stem => {
                    let near = |[dx, dy, dz]: [i32; 3]| {
                        let at = [x + dx, y + dy, z + dz];
                        let plant = growth.get(&at);
                        matches!(plant, Some(Part::Stem | Part::Flower))
                            || dy < 0 && survey.solid(at)
                    };
                    // Down, east, north, south, up and west, as in the names.
                    let sides = [
                        [0, -1, 0],
                        [1, 0, 0],
                        [0, 0, -1],
                        [0, 0, 1],
                        [0, 1, 0],
                        [-1, 0, 0],
                    ];
                    let bits = sides.iter().enumerate();
                    let bits =
                        bits.fold(0, |sum, (bit, side)| sum | usize::from(near(*side)) << bit);
                    p.chorus_plant[bits]
                }
            };
            blocks[index(lx as usize, y as usize, lz as usize)] = state;
        }
        let mut put = |[x, y, z]: [i32; 3], state: u32| {
            let (lx, lz) = (x - x0, z - z0);
            if (0..16).contains(&lx) && (0..16).contains(&lz) {
                blocks[index(lx as usize, y as usize, lz as usize)] = state;
            }
        };
        if chunk_x.abs().max(chunk_z.abs()) <= 4 {
            for spike in self.spikes() {
                let ([x, z], radius) = (spike.center, spike.radius);
                for dx in -radius..=radius {
                    for dz in -radius..=radius {
                        let round = dx * dx + dz * dz <= radius * radius + 1;
                        for y in 0..=spike.height + 10 {
                            if round && y < spike.height {
                                put([x + dx, y, z + dz], p.obsidian);
                            } else if y > 65 {
                                put([x + dx, y, z + dz], p.air);
                            }
                        }
                    }
                }
                put([x, spike.height, z], p.bedrock);
            }
        }
        let [x, y, z] = crate::END_SPAWN;
        for dx in -2..=2 {
            for dz in -2..=2 {
                put([x + dx, y - 1, z + dz], p.obsidian);
                for up in 0..3 {
                    put([x + dx, y + up, z + dz], p.air);
                }
            }
        }
        debug_assert_eq!(blocks.len() % SECTION_VOLUME, 0);
        crate::dimensions::finish(chunk_x, chunk_z, &blocks, p.air)
    }

    /// The gateways of a chunk that lead back to the middle.
    pub fn gateway_in(&self, chunk_x: i32, chunk_z: i32) -> Option<[i32; 3]> {
        if !self.grows([chunk_x, chunk_z], EndBiome::Highlands) {
            return None;
        }
        self.way_back([chunk_x, chunk_z], &self.survey())
    }
}

/// The place of the returning gateways among the decorations of their step.
const GATEWAY: u64 = 0;

fn gate_blocks([x, y, z]: [i32; 3], p: &EndPalette) -> Vec<([i32; 3], u32)> {
    let mut blocks = Vec::new();
    for dx in -1..=1_i32 {
        for dy in -2..=2_i32 {
            for dz in -1..=1_i32 {
                let post = dx == 0 && dz == 0;
                let state = match dy.abs() {
                    0 if post => p.end_gateway,
                    2 if post => p.bedrock,
                    1 if dx == 0 || dz == 0 => p.bedrock,
                    _ => p.air,
                };
                blocks.push(([x + dx, y + dy, z + dz], state));
            }
        }
    }
    blocks
}

/// The End of a world, made by the program that made its first chunks.
#[derive(Clone, Debug)]
pub enum EndWorld {
    Simple(Box<crate::EndGenerator>),
    Land(Arc<EndLand>),
}

impl EndWorld {
    pub fn biome_at(&self, x: i64, z: i64) -> i32 {
        match self {
            Self::Simple(end) => end.biome_at(x, z),
            Self::Land(end) => end.biome_at(x, z),
        }
    }
    pub fn surface_at(&self, x: i64, z: i64) -> Option<i32> {
        match self {
            Self::Simple(end) => end.surface_at(x, z),
            Self::Land(end) => end.surface_at(x, z),
        }
    }
    pub fn generate_beside(&self, x: i32, z: i32, taken: Taken<'_>) -> Chunk {
        match self {
            Self::Simple(end) => end.generate(x, z),
            Self::Land(end) => end.generate_beside(x, z, taken),
        }
    }
    pub fn gateway_in(&self, x: i32, z: i32) -> Option<[i32; 3]> {
        match self {
            Self::Simple(_) => None,
            Self::Land(end) => end.gateway_in(x, z),
        }
    }
}

struct Garden<'a, 'b> {
    survey: &'a Survey<'b>,
    growth: &'a mut Growth,
    chance: &'a mut Chance,
    root: [i32; 2],
}

impl Garden<'_, '_> {
    fn free(&self, at: [i32; 3]) -> bool {
        !self.growth.contains_key(&at) && !self.survey.solid(at)
    }

    fn alone(&self, [x, y, z]: [i32; 3], but: Option<usize>) -> bool {
        let mut sides = SIDES.iter().enumerate();
        sides.all(|(side, [dx, dz])| but == Some(side) || self.free([x + dx, y, z + dz]))
    }

    fn grow(&mut self, [x, y, z]: [i32; 3], depth: i32) {
        let height = self.chance.below(4) + 1 + i32::from(depth == 0);
        for up in 1..=height {
            let at = [x, y + up, z];
            if !self.alone(at, None) {
                return;
            }
            self.growth.insert(at, Part::Stem);
        }
        let mut branched = false;
        if depth < 4 {
            let count = self.chance.below(4) + i32::from(depth == 0);
            for _ in 0..count {
                let side = self.chance.below(4) as usize;
                let [dx, dz] = SIDES[side];
                let at = [x + dx, y + height, z + dz];
                if (at[0] - self.root[0]).abs() >= SPREAD
                    || (at[2] - self.root[1]).abs() >= SPREAD
                    || !self.free(at)
                    || !self.free([at[0], at[1] - 1, at[2]])
                    || !self.alone(at, Some((side + 2) % 4))
                {
                    continue;
                }
                branched = true;
                self.growth.insert(at, Part::Stem);
                self.grow(at, depth + 1);
            }
        }
        if !branched {
            self.growth.insert([x, y + height, z], Part::Flower);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::dimensions::tests::end;

    // All expected values come from an official world with this seed.
    const SEED: u64 = 12345;

    fn land() -> EndLand {
        EndLand::new(SEED, end())
    }

    fn block(land: &EndLand, [x, y, z]: [i32; 3]) -> u32 {
        let chunk = land.generate(x.div_euclid(16), z.div_euclid(16));
        let [x, z] = [x, z].map(|axis| axis.rem_euclid(16) as u8);
        chunk.get_block(x, y, z).unwrap()
    }

    /// The highest, the lowest and the number of the stones in a column.
    fn column(land: &EndLand, x: i32, z: i32) -> Option<(i32, i32, usize)> {
        let chunk = land.generate(x.div_euclid(16), z.div_euclid(16));
        let [x, z] = [x, z].map(|axis| axis.rem_euclid(16) as u8);
        let stones: Vec<_> = (0..256)
            .filter(|y| chunk.get_block(x, *y, z) == Some(land.palette.end_stone))
            .collect();
        Some((*stones.last()?, stones[0], stones.len()))
    }

    #[test]
    fn islands_have_their_official_shape() {
        let land = land();
        for (x, z, expected) in [
            (3, 60, Some((61, 15, 47))),
            (-70, -5, Some((58, 20, 39))),
            (40, -80, Some((58, 20, 39))),
            (-33, 77, Some((60, 14, 47))),
            (90, 90, None),
            (1030, 5, None),
            (1200, 200, Some((56, 34, 23))),
            (1111, 222, Some((60, 17, 44))),
            (2000, -200, Some((56, 47, 10))),
            (2100, -300, Some((60, 16, 45))),
        ] {
            assert_eq!(column(&land, x, z), expected, "{x} {z}");
        }
    }

    #[test]
    fn decorations_feel_uneven_borders() {
        // A small island whose middle lies in a chunk of the midlands.
        let land = land();
        assert_eq!(land.kind_at(1950, -288), EndBiome::Midlands);
        assert_eq!(land.felt_at([1950, 69, -288]), EndBiome::SmallIslands);
        assert_eq!(column(&land, 1950, -288), Some((69, 37, 10)));
        assert_eq!(column(&land, 1956, -289), Some((69, 56, 2)));
    }

    #[test]
    fn towers_stand_where_the_seed_wants_them() {
        let spikes = land().spikes().map(|s| (s.center, s.radius, s.height));
        assert_eq!(
            spikes,
            [
                ([42, 0], 4, 97),
                ([33, 24], 5, 103),
                ([12, 39], 3, 91),
                ([-13, 39], 2, 76),
                ([-34, 24], 4, 94),
                ([-42, -1], 4, 100),
                ([-34, -25], 2, 79),
                ([-13, -40], 3, 88),
                ([12, -40], 3, 85),
                ([33, -25], 2, 82),
            ]
        );
    }

    #[test]
    fn chorus_grows_across_the_borders_of_chunks() {
        let land = land();
        let p = land.palette;
        let part = |id: u32| id == p.dead_flower || p.chorus_plant.contains(&id);
        let mut plants = 0;
        for x in 64..72 {
            for z in 8..14 {
                let chunk = land.generate(x, z);
                for y in 1..200 {
                    for cell in 0..256 {
                        let (dx, dz) = (cell % 16, cell / 16);
                        let id = chunk.get_block(dx as u8, y, dz as u8).unwrap();
                        let Some(sides) = p.chorus_plant.iter().position(|own| *own == id) else {
                            continue;
                        };
                        plants += 1;
                        // Each arm to the east ends at another part, even
                        // when that part lies in the next chunk.
                        if dx == 15 && sides & 2 != 0 {
                            let next = [x * 16 + dx + 1, y, z * 16 + dz];
                            assert!(part(block(&land, next)), "{next:?}");
                        }
                    }
                }
            }
        }
        assert!(plants > 100, "{plants}");
    }
}
