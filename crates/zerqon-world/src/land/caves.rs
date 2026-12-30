//! What is below the surface: the biomes of the caves, geodes and pools of lava.
use super::climate::{LandBiome as B, Strata};
use super::ground::{Dice, Material as M};
use super::{Canvas, LandGenerator, REACH};
use crate::normal::hash;
use crate::{MIN_Y, NORMAL_SEA_LEVEL};

/// Lava fills the caves below this layer.
const LAVA: i32 = -54;

const SIDES: [[i64; 2]; 4] = [[0, -1], [0, 1], [-1, 0], [1, 0]];

/// Free blocks above each other, from the first to the last.
#[derive(Clone, Copy)]
struct Gap {
    x: i64,
    z: i64,
    low: i32,
    high: i32,
}

impl Gap {
    fn tall(self) -> i32 {
        self.high - self.low + 1
    }
}

/// Rock that hangs from a ceiling or stands on a floor.
struct Drip {
    block: M,
    /// The point, what is above it, the middle and the base: first down, then up.
    parts: [[M; 4]; 2],
    tall: i32,
}

const DRIPSTONE: Drip = Drip {
    block: M::DripstoneBlock,
    parts: [
        [M::DripTip, M::DripFrustum, M::DripMiddle, M::DripBase],
        [M::DropTip, M::DropFrustum, M::DropMiddle, M::DropBase],
    ],
    tall: 6,
};
const SULFUR: Drip = Drip {
    block: M::Sulfur,
    parts: [
        [M::SpikeTip, M::SpikeFrustum, M::SpikeMiddle, M::SpikeBase],
        [M::SpurTip, M::SpurFrustum, M::SpurMiddle, M::SpurBase],
    ],
    tall: 4,
};

/// The kinds of rock in which the plants and the stones of the caves take hold.
const ROCK: [M; 10] = [
    M::Stone,
    M::Deepslate,
    M::Granite,
    M::Diorite,
    M::Andesite,
    M::Tuff,
    M::Calcite,
    M::Sulfur,
    M::Cinnabar,
    M::DripstoneBlock,
];

impl Canvas<'_> {
    pub(super) fn caves(&mut self) {
        // The biomes change every four blocks, as clients see them.
        let strata: Vec<Strata> = (0..16)
            .map(|index| {
                let x = self.origin[0] + index % 4 * 4;
                let z = self.origin[1] + index / 4 * 4;
                self.land.strata(x, z)
            })
            .collect();
        self.bands(&strata);
        self.geodes();
        self.lakes();
        let gaps = self.gaps();
        for &gap in &gaps {
            let [x, z] = [gap.x - self.origin[0], gap.z - self.origin[1]].map(|at| at as usize / 4);
            let own = strata[z * 4 + x].cave((gap.low + gap.high) / 2);
            match own {
                Some(B::LushCaves) => self.lush(gap),
                Some(B::DripstoneCaves) => self.drip(gap, &DRIPSTONE),
                Some(B::SulfurCaves) => self.drip(gap, &SULFUR),
                Some(B::DeepDark) => self.sculk(gap),
                _ => {}
            }
        }
        for gap in gaps {
            self.lichen(gap);
        }
    }

    fn luck(&self, x: i64, y: i32, z: i64, salt: u64) -> Dice {
        Dice(hash(
            self.land.seed ^ (0x6361_7665 + salt),
            x,
            i64::from(y),
            z,
        ))
    }

    fn any(&self, x: i64, y: i32, z: i64, kinds: &[M]) -> bool {
        let state = self.get(x, y, z);
        state.is_some_and(|state| {
            let palette = &self.land.palette;
            kinds.iter().any(|&kind| palette.block(kind) == state)
        })
    }

    fn air(&self, x: i64, y: i32, z: i64) -> bool {
        self.any(x, y, z, &[M::Air])
    }

    /// Everything open under a roof of rock.
    fn gaps(&self) -> Vec<Gap> {
        let mut gaps = Vec::new();
        for index in 0..256_i64 {
            let x = self.origin[0] + index % 16;
            let z = self.origin[1] + index / 16;
            let Some(column) = self.column(x, z) else {
                continue;
            };
            let mut low = None;
            for y in MIN_Y + 1..=column.height {
                match (self.air(x, y, z), low) {
                    (true, None) => low = Some(y),
                    (false, Some(first)) => {
                        // Buildings and lava have nothing to hold on to.
                        let high = y - 1;
                        if self.any(x, first - 1, z, &ROCK) && self.any(x, y, z, &ROCK) {
                            let low = first;
                            gaps.push(Gap { x, z, low, high });
                        }
                        low = None;
                    }
                    _ => {}
                }
            }
        }
        gaps
    }

    /// The yellow and red walls of sulfur caves.
    fn bands(&mut self, strata: &[Strata]) {
        for index in 0..256_i64 {
            let own = &strata[(index / 16 / 4 * 4 + index % 16 / 4) as usize];
            if !own.has(B::SulfurCaves) {
                continue;
            }
            let x = self.origin[0] + index % 16;
            let z = self.origin[1] + index / 16;
            let Some(column) = self.column(x, z) else {
                continue;
            };
            for y in MIN_Y + 5..column.height - 12 {
                if own.cave(y) != Some(B::SulfurCaves) || !self.any(x, y, z, &ROCK) {
                    continue;
                }
                let place = [x as f64 / 21.0, f64::from(y) / 7.0, z as f64 / 21.0];
                let band = self.land.noise3(place[0], place[1], place[2], 71);
                match band {
                    band if (0.0..0.4).contains(&band) => self.put(x, y, z, M::Sulfur),
                    band if band >= 0.4 || (-0.4..-0.1).contains(&band) => {
                        self.put(x, y, z, M::Cinnabar);
                    }
                    _ => {}
                }
            }
        }
    }

    /// Turns rock into something else, down from a floor or up from a ceiling.
    fn crust_of(&mut self, x: i64, y: i32, z: i64, way: i32, thick: i32, kind: M) {
        for step in 0..thick {
            if self.any(x, y + way * step, z, &ROCK) {
                self.put(x, y + way * step, z, kind);
            }
        }
    }

    fn drip(&mut self, gap: Gap, kind: &Drip) {
        let Gap { x, z, low, high } = gap;
        let middle = f64::from(low + high) / 2.0;
        // Clusters are thickest in their middle.
        let cluster = self
            .land
            .noise3(x as f64 / 8.0, middle / 11.0, z as f64 / 8.0, 72);
        let mut dice = self.luck(x, low, z, 1);
        let lone = dice.chance(0.035);
        if cluster < 0.0 && !lone || low <= LAVA {
            return;
        }
        let thick = 2 + dice.below(3);
        self.crust_of(x, low - 1, z, -1, if lone { 1 } else { thick }, kind.block);
        self.crust_of(x, high + 1, z, 1, if lone { 1 } else { thick }, kind.block);
        let chance = 0.12 + 0.75 * cluster.max(0.0);
        if gap.tall() > 24 || !lone && !dice.chance(chance) {
            return;
        }
        let tallest = f64::from(kind.tall) * (0.45 + 0.9 * cluster.max(0.0));
        let long = 1 + (dice.unit() * tallest) as i32;
        let hanging = long.min((gap.tall() - 1) / 2);
        let standing = (long - 1 + dice.below(3)).clamp(0, (gap.tall() - 1 - hanging).max(0));
        self.spear([x, z], high, -1, hanging, &kind.parts[0]);
        self.spear([x, z], low, 1, standing, &kind.parts[1]);
    }

    fn spear(&mut self, [x, z]: [i64; 2], base: i32, way: i32, long: i32, parts: &[M; 4]) {
        for step in 0..long {
            let part = match (long - 1 - step, step) {
                (0, _) => parts[0],
                (1, _) => parts[1],
                (_, 0) => parts[3],
                _ => parts[2],
            };
            self.put(x, base + way * step, z, part);
        }
    }

    fn lush(&mut self, gap: Gap) {
        let Gap { x, z, low, high } = gap;
        let noise = |canvas: &Self, y: i32, scale: f64, salt| {
            let at = [x as f64 / scale, f64::from(y) / 9.0, z as f64 / scale];
            canvas.land.noise3(at[0], at[1], at[2], salt)
        };
        let mut dice = self.luck(x, low, z, 2);
        if noise(self, high, 9.0, 73) > -0.35 {
            let thick = 1 + dice.below(2);
            self.crust_of(x, high + 1, z, 1, thick, M::Moss);
            match dice.unit() {
                roll if roll < 0.012 => self.put(x, high, z, M::SporeBlossom),
                roll if roll < 0.13 => {
                    let long = match dice.below(15) {
                        0..=1 => dice.below(20),
                        2..=4 => dice.below(3),
                        _ => dice.below(7),
                    };
                    let long = (long + 1).min(gap.tall() - 1);
                    for step in 0..long {
                        let berries = dice.below(5) == 0;
                        let part = match (step == long - 1, berries) {
                            (true, true) => M::CaveVinesBerries,
                            (true, false) => M::CaveVines,
                            (false, true) => M::CaveVinesPlantBerries,
                            (false, false) => M::CaveVinesPlant,
                        };
                        self.put(x, high - step, z, part);
                    }
                }
                _ => {}
            }
        }
        if low <= LAVA + 1 {
            return;
        }
        if noise(self, low, 11.0, 74) > 0.3 {
            self.crust_of(x, low - 1, z, -1, 3, M::Clay);
            let wet = noise(self, low, 11.0, 74) > 0.42 && self.walled(x, low - 1, z);
            if wet {
                self.put(x, low - 1, z, M::Water);
            }
            // Pools are open, so only their edge has plants.
            if !wet && dice.chance(0.1) {
                self.dripleaf(gap, &mut dice);
            }
            return;
        }
        if noise(self, low, 9.0, 75) < -0.45 {
            return;
        }
        self.crust_of(x, low - 1, z, -1, 1, M::Moss);
        if !self.air(x, low, z) || !self.any(x, low - 1, z, &[M::Moss]) || !dice.chance(0.6) {
            return;
        }
        let plant = match dice.below(96) {
            0..=3 => M::FloweringAzalea,
            4..=10 => M::Azalea,
            11..=35 => M::MossCarpet,
            36..=85 => M::ShortGrass,
            _ if self.air(x, low + 1, z) => {
                self.put(x, low + 1, z, M::TallGrassTop);
                M::TallGrass
            }
            _ => M::ShortGrass,
        };
        self.put(x, low, z, plant);
    }

    /// Whether water would stay in this place.
    fn walled(&self, x: i64, y: i32, z: i64) -> bool {
        const HOLDS: [M; 4] = [M::Water, M::Clay, M::Moss, M::Dirt];
        let holds = |x, y, z| self.any(x, y, z, &ROCK) || self.any(x, y, z, &HOLDS);
        holds(x, y - 1, z)
            && !self.any(x, y - 1, z, &[M::Water])
            && SIDES.iter().all(|[dx, dz]| holds(x + dx, y, z + dz))
    }

    fn dripleaf(&mut self, gap: Gap, dice: &mut Dice) {
        const LEAVES: [[M; 2]; 4] = [
            [M::DripleafNorth, M::DripleafStemNorth],
            [M::DripleafSouth, M::DripleafStemSouth],
            [M::DripleafWest, M::DripleafStemWest],
            [M::DripleafEast, M::DripleafStemEast],
        ];
        let Gap { x, z, low, .. } = gap;
        if !self.any(x, low - 1, z, &[M::Clay]) || gap.tall() < 3 {
            return;
        }
        if dice.below(5) == 0 {
            self.put(x, low, z, M::SmallDripleaf);
            self.put(x, low + 1, z, M::SmallDripleafTop);
            return;
        }
        let [head, stem] = LEAVES[dice.below(4) as usize];
        let long = if dice.below(3) == 0 { 0 } else { dice.below(5) };
        let long = long.min(gap.tall() - 2);
        for step in 0..long {
            self.put(x, low + step, z, stem);
        }
        self.put(x, low + long, z, head);
    }

    fn sculk(&mut self, gap: Gap) {
        let Gap { x, z, low, high } = gap;
        let grows = |canvas: &Self, y: i32| {
            let at = [x as f64 / 12.0, f64::from(y) / 10.0, z as f64 / 12.0];
            canvas.land.noise3(at[0], at[1], at[2], 76)
        };
        let mut dice = self.luck(x, low, z, 3);
        let floor = grows(self, low);
        if floor > 0.05 && low > LAVA + 1 {
            self.crust_of(x, low - 1, z, -1, 1, M::Sculk);
            let place = match dice.unit() {
                roll if roll < 0.004 => Some(M::SculkShrieker),
                roll if roll < 0.02 => Some(M::SculkSensor),
                roll if roll < 0.024 => Some(M::SculkCatalyst),
                _ => None,
            };
            if let Some(place) = place {
                self.put(x, low, z, place);
            }
        } else if floor > -0.06 && low > LAVA + 1 && self.any(x, low - 1, z, &ROCK) {
            self.put(x, low, z, M::SculkVeinDown);
        }
        if grows(self, high) > 0.15 {
            self.crust_of(x, high + 1, z, 1, 1, M::Sculk);
        }
        for y in low..=high {
            if grows(self, y) < 0.12 {
                continue;
            }
            for [dx, dz] in SIDES {
                self.crust_of(x + dx, y, z + dz, 1, 1, M::Sculk);
            }
        }
    }

    fn lichen(&mut self, gap: Gap) {
        const WALLS: [M; 4] = [M::LichenNorth, M::LichenSouth, M::LichenWest, M::LichenEast];
        let Gap { x, z, low, high } = gap;
        let mut dice = self.luck(x, low, z, 4);
        if dice.chance(0.02) && self.air(x, high, z) && self.any(x, high + 1, z, &ROCK) {
            self.put(x, high, z, M::LichenUp);
        }
        let y = low + dice.below(gap.tall());
        if !dice.chance(0.05) || !self.air(x, y, z) {
            return;
        }
        for ([dx, dz], kind) in SIDES.into_iter().zip(WALLS) {
            if self.any(x + dx, y, z + dz, &ROCK) {
                self.put(x, y, z, kind);
                return;
            }
        }
    }

    fn geodes(&mut self) {
        for from in self.around() {
            let mut dice = self.luck(from[0], 0, from[1], 5);
            if dice.below(24) != 0 {
                continue;
            }
            let middle = [
                from[0] + i64::from(dice.below(16)),
                i64::from(MIN_Y + 6 + dice.below(89)),
                from[1] + i64::from(dice.below(16)),
            ];
            let salt = dice.next();
            let size = 5.6 + dice.unit() * 1.6;
            // A crack leads out of most of them.
            let turn = dice.unit() * std::f64::consts::TAU;
            let rise = dice.unit() * 1.4 - 0.7;
            let crack = dice.chance(0.95).then(|| {
                let flat = (1.0 - rise * rise).sqrt();
                [turn.cos() * flat, rise, turn.sin() * flat]
            });
            self.geode(middle, size, crack, salt);
        }
    }

    fn geode(&mut self, middle: [i64; 3], size: f64, crack: Option<[f64; 3]>, salt: u64) {
        const CLUSTERS: [[M; 2]; 6] = [
            [M::ClusterUp, M::BudUp],
            [M::ClusterDown, M::BudDown],
            [M::ClusterSouth, M::BudSouth],
            [M::ClusterNorth, M::BudNorth],
            [M::ClusterEast, M::BudEast],
            [M::ClusterWest, M::BudWest],
        ];
        const FROM: [[i64; 3]; 6] = [
            [0, -1, 0],
            [0, 1, 0],
            [0, 0, -1],
            [0, 0, 1],
            [-1, 0, 0],
            [1, 0, 0],
        ];
        let layer = |canvas: &Self, at: [i64; 3]| {
            let way: [f64; 3] = std::array::from_fn(|axis| (at[axis] - middle[axis]) as f64);
            let far = way.iter().map(|axis| axis * axis).sum::<f64>().sqrt();
            if far > size + 2.0 {
                return None;
            }
            let [x, y, z] = at.map(|axis| axis as f64 / 4.0);
            let ragged = far + 1.1 * canvas.land.noise3(x, y, z, 77);
            if let Some(crack) = crack {
                let along: f64 = (0..3).map(|axis| way[axis] * crack[axis]).sum();
                let aside = (far * far - along * along).max(0.0).sqrt();
                if along > 0.0 && aside < 1.6 && ragged < size {
                    return Some(M::Air);
                }
            }
            let budding = hash(salt, at[0], at[1], at[2]).is_multiple_of(12);
            match size - ragged {
                inside if inside < 0.0 => None,
                inside if inside < 1.25 => Some(M::SmoothBasalt),
                inside if inside < 2.3 => Some(M::Calcite),
                inside if inside < 3.35 && budding => Some(M::BuddingAmethyst),
                inside if inside < 3.35 => Some(M::Amethyst),
                _ => Some(M::Air),
            }
        };
        let reach = size.ceil() as i64 + 1;
        if (0..2).any(|axis| {
            let at = middle[axis * 2] - self.origin[axis];
            at < -reach || at > 15 + reach
        }) {
            return;
        }
        for x in middle[0] - reach..=middle[0] + reach {
            for z in middle[2] - reach..=middle[2] + reach {
                let Some(column) = self.column(x, z) else {
                    continue;
                };
                for y in middle[1] - reach..=middle[1] + reach {
                    let at = [x, y, z];
                    let height = y as i32;
                    let deep = height > MIN_Y + 4 && height < column.height - 6;
                    if !deep
                        || self.shaping.solid(x, height, z)
                        || self.index(x, height, z).is_none()
                    {
                        continue;
                    }
                    let Some(kind) = layer(self, at) else {
                        continue;
                    };
                    self.put(x, height, z, kind);
                    if kind != M::Air {
                        continue;
                    }
                    let mut dice = Dice(hash(salt ^ 1, x, y, z));
                    let side = dice.below(6) as usize;
                    let wall = std::array::from_fn(|axis| at[axis] + FROM[side][axis]);
                    if layer(self, wall) == Some(M::BuddingAmethyst) {
                        let [cluster, bud] = CLUSTERS[side];
                        let kind = if dice.below(2) == 0 { cluster } else { bud };
                        self.put(x, height, z, kind);
                    }
                }
            }
        }
    }

    /// Lava under the ground, and now and then on it.
    fn lakes(&mut self) {
        for from in self.around() {
            let mut dice = self.luck(from[0], 0, from[1], 6);
            let deep = dice.below(9) == 0;
            let open = dice.below(200) == 0;
            for (wanted, open) in [(deep, false), (open, true)] {
                let [x, z] = from.map(|at| at + i64::from(dice.below(16)));
                let level = dice.below(200);
                let size = [
                    3.0 + dice.unit() * 2.5,
                    1.8 + dice.unit() * 1.4,
                    3.0 + dice.unit() * 2.5,
                ];
                if !wanted {
                    continue;
                }
                let height = self.land.surface_height(x, z);
                let y = if open {
                    // Only on dry and even land, away from buildings.
                    let even = (-7..=7_i64).step_by(7).all(|dx| {
                        (-7..=7_i64).step_by(7).all(|dz| {
                            let [x, z] = [x + dx, z + dz];
                            let own = self.land.surface_height(x, z);
                            own.abs_diff(height) <= 1
                                && self.shaping.height(x, z, own) == own
                                && !self.shaping.clear(x, z)
                        })
                    });
                    if height <= NORMAL_SEA_LEVEL || !even {
                        continue;
                    }
                    self.pools.push([x, z]);
                    height
                } else if level < height - 12 {
                    level
                } else {
                    continue;
                };
                self.lake([x, i64::from(y), z], size);
            }
        }
    }

    fn lake(&mut self, middle: [i64; 3], size: [f64; 3]) {
        const SOFT: [M; 6] = [M::Air, M::Dirt, M::Grass, M::Gravel, M::CoarseDirt, M::Sand];
        let reach = (REACH - 2).min(7);
        for dx in -reach..=reach {
            for dz in -reach..=reach {
                let [x, z] = [middle[0] + dx, middle[2] + dz];
                for dy in -5..=4_i64 {
                    let y = (middle[1] + dy) as i32;
                    if self.index(x, y, z).is_none() || y < MIN_Y + 5 || self.shaping.solid(x, y, z)
                    {
                        continue;
                    }
                    let place = [x, i64::from(y), z].map(|axis| axis as f64 / 3.5);
                    let ragged = 0.25 * self.land.noise3(place[0], place[1], place[2], 78);
                    let far: f64 = [dx, dy, dz]
                        .iter()
                        .zip(size)
                        .map(|(&way, size)| (way as f64 / size).powi(2))
                        .sum();
                    let far = far.sqrt() + ragged;
                    if far < 1.0 {
                        self.put(x, y, z, if dy < 0 { M::Lava } else { M::Air });
                    } else if far < 1.6 && dy < 0 && self.any(x, y, z, &SOFT) {
                        // Nothing burns or flows out of it.
                        self.put(x, y, z, M::Stone);
                    }
                }
            }
        }
    }
}

/// A room with a spawner that lies beside a cave.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Dungeon {
    /// The corners of its walls. The lowest layer is the floor, the highest the roof.
    pub min: [i32; 3],
    pub max: [i32; 3],
    pub seed: u64,
}

impl LandGenerator {
    /// The rooms that reach into a chunk.
    pub fn dungeons(&self, chunk_x: i32, chunk_z: i32) -> Vec<Dungeon> {
        let low = [chunk_x * 16, chunk_z * 16];
        let near = (-1..=1).flat_map(|dx| (-1..=1).map(move |dz| [chunk_x + dx, chunk_z + dz]));
        near.flat_map(|chunk| self.tries(chunk))
            .filter(|room| {
                room.min[0] <= low[0] + 15
                    && room.max[0] >= low[0]
                    && room.min[2] <= low[1] + 15
                    && room.max[2] >= low[1]
            })
            .filter(|room| self.has_room(room))
            .collect()
    }

    /// Where a chunk looks for the place of a room. None of them overlap.
    fn tries(&self, chunk: [i32; 2]) -> Vec<Dungeon> {
        let from = chunk.map(|axis| i64::from(axis) * 16);
        let mut dice = Dice(hash(self.seed ^ 0x6475_6e67, from[0], 0, from[1]));
        let mut rooms: Vec<Dungeon> = Vec::new();
        for _ in 0..24 {
            let [x, z] = [dice.below(16), dice.below(16)];
            let y = dice.below(150) - 52;
            let half = [2 + dice.below(2), 2 + dice.below(2)];
            let seed = dice.next();
            let middle = [chunk[0] * 16 + x, chunk[1] * 16 + z];
            let room = Dungeon {
                min: [middle[0] - half[0] - 1, y - 1, middle[1] - half[1] - 1],
                max: [middle[0] + half[0] + 1, y + 4, middle[1] + half[1] + 1],
                seed,
            };
            let apart = rooms.iter().all(|other| {
                (0..3).any(|axis| {
                    room.min[axis] > other.max[axis] || room.max[axis] < other.min[axis]
                })
            });
            if apart {
                rooms.push(room);
            }
        }
        rooms
    }

    /// A room needs a floor, a roof and one to five entrances.
    fn has_room(&self, room: &Dungeon) -> bool {
        let (min, max) = (room.min, room.max);
        if min[1] < LAVA + 1 {
            return false;
        }
        let corners = [
            [min[0], min[2]],
            [min[0], max[2]],
            [max[0], min[2]],
            [max[0], max[2]],
        ];
        let height = |[x, z]: [i32; 2]| self.surface_height(i64::from(x), i64::from(z));
        if corners
            .into_iter()
            .any(|corner| height(corner) < max[1] + 6)
        {
            return false;
        }
        let open = |x: i32, y: i32, z: i32| self.cave(i64::from(x), y, i64::from(z));
        let edge = |x: i32, z: i32| x == min[0] || x == max[0] || z == min[2] || z == max[2];
        let ground = || (min[0]..=max[0]).flat_map(move |x| (min[2]..=max[2]).map(move |z| (x, z)));
        let floor = min[1] + 1;
        let doors = ground()
            .filter(|&(x, z)| edge(x, z) && open(x, floor, z) && open(x, floor + 1, z))
            .take(6)
            .count();
        (1..=5).contains(&doors)
            && ground().all(|(x, z)| !open(x, min[1], z) && !open(x, max[1], z))
    }
}
