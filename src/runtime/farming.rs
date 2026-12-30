//! Farmland and the plants of the field.
use super::nature::Part;
use std::collections::BTreeMap;
use std::sync::Arc;
use zerqon_blocks::{Bounds, Catalog, Crop, Position, StateId};
use zerqon_world::{Chunk, MIN_Y, WORLD_HEIGHT};

pub(super) type Pos = [i32; 3];
pub(super) type Chunks = BTreeMap<(i32, i32), Arc<Chunk>>;
pub(super) type Edits = BTreeMap<Pos, (u32, u32)>;

struct FarmView<'a> {
    rain: bool,
    bounds: Bounds,
    light: &'a Part<'a>,
    chunks: &'a Chunks,
    rules: &'a Catalog,
    reads: Edits,
}
impl<'a> FarmView<'a> {
    fn get(&mut self, [x, y, z]: Pos) -> Option<zerqon_blocks::State<'a>> {
        let chunk = self.chunks.get(&(x.div_euclid(16), z.div_euclid(16)))?;
        let id = chunk.get_block(x.rem_euclid(16) as u8, y, z.rem_euclid(16) as u8)?;
        self.reads.entry([x, y, z]).or_insert((id, id));
        self.rules.state(StateId(id)).ok()
    }
    fn water_near(&mut self, [x, y, z]: Pos) -> Option<bool> {
        let mut complete = true;
        for dx in -4..=4 {
            for dz in -4..=4 {
                for dy in 0..=1 {
                    if y + dy >= MIN_Y + WORLD_HEIGHT as i32 {
                        continue;
                    }
                    match self.get([x + dx, y + dy, z + dz]) {
                        Some(state)
                            if state.key() == "minecraft:water"
                                || state.property("waterlogged") == Some("true") =>
                        {
                            return Some(true);
                        }
                        None => complete = false,
                        _ => {}
                    }
                }
            }
        }
        complete.then_some(false)
    }
    fn growth_chance(&mut self, [x, y, z]: Pos, crop: Crop) -> Option<u32> {
        let mut speed = 1.0f32;
        let (mut row, mut column, mut diagonal) = (false, false, false);
        for dx in -1..=1 {
            for dz in -1..=1 {
                let soil = self.get([x + dx, y - 1, z + dz])?;
                if soil.key() == "minecraft:farmland" {
                    let weight = if soil.property("moisture") == Some("0") {
                        1.0
                    } else {
                        3.0
                    };
                    speed += if dx == 0 && dz == 0 {
                        weight
                    } else {
                        weight / 4.0
                    };
                }
                if (dx != 0 || dz != 0) && self.get([x + dx, y, z + dz])?.key() == crop.block() {
                    if dx == 0 {
                        row = true;
                    } else if dz == 0 {
                        column = true;
                    } else {
                        diagonal = true;
                    }
                }
            }
        }
        if row && column || diagonal {
            speed /= 2.0;
        }
        Some((25.0 / speed) as u32 + 1)
    }
    fn updated(&mut self, pos: Pos, rng: &mut u64) -> Option<StateId> {
        let [x, y, z] = pos;
        let state = self.get(pos)?;
        if state.key() == "minecraft:farmland" {
            let moisture = state.property("moisture")?.parse::<u8>().ok()?;
            let wet_by_rain = self.rain
                && (y + 1..MIN_Y + WORLD_HEIGHT as i32).all(|height| {
                    self.get([x, height, z])
                        .is_some_and(|s| s.is_air() || Crop::from_block(s.key()).is_some())
                });
            let next = if wet_by_rain || self.water_near(pos)? {
                7
            } else if moisture > 0 {
                moisture - 1
            } else {
                if y + 1 < MIN_Y + WORLD_HEIGHT as i32 {
                    let above = self.get([x, y + 1, z])?.key();
                    if Crop::from_block(above).is_some()
                        || matches!(
                            above,
                            "minecraft:attached_melon_stem"
                                | "minecraft:attached_pumpkin_stem"
                                | "minecraft:torchflower"
                        )
                    {
                        return None;
                    }
                }
                return self.rules.resolve("minecraft:dirt", &BTreeMap::new()).ok();
            };
            if next == moisture {
                return None;
            }
            return self
                .rules
                .with_properties(state.id(), [("moisture", next.to_string().as_str())])
                .ok();
        }
        let key = state.key();
        if let Some(crop) = Crop::from_block(key) {
            if state.property("half") == Some("upper") {
                return None;
            }
            let age = state.property("age")?.parse::<u8>().ok()?;
            if (age >= crop.mature_age() && !matches!(crop, Crop::Melon | Crop::Pumpkin))
                || (crop == Crop::Beetroot && random(rng).is_multiple_of(3))
                || (crop == Crop::Torchflower && random(rng).is_multiple_of(3))
                || !random(rng).is_multiple_of(u64::from(self.growth_chance(pos, crop)?))
            {
                return None;
            }
        } else {
            let chance = match key {
                "minecraft:nether_wart" => 10,
                "minecraft:sweet_berry_bush" => 5,
                "minecraft:cactus" | "minecraft:sugar_cane" => 1,
                _ => 7,
            };
            if !random(rng).is_multiple_of(chance) {
                return None;
            }
        }
        if !matches!(
            key,
            "minecraft:nether_wart" | "minecraft:cactus" | "minecraft:sugar_cane"
        ) {
            // Crops look at their own light and also grow at night. A sapling
            // sleeps then, unless a lamp is near.
            let sapling = key.ends_with("sapling") || key == "minecraft:mangrove_propagule";
            let crop = Crop::from_block(key).is_some();
            let place = [x, y + i32::from(!crop), z];
            if !self.light.bright(place, 9, sapling) {
                return None;
            }
        }
        let lookup = |p: Position| {
            let chunk = self.chunks.get(&(p.x.div_euclid(16), p.z.div_euclid(16)))?;
            chunk
                .get_block(p.x.rem_euclid(16) as u8, p.y, p.z.rem_euclid(16) as u8)
                .map(StateId)
        };
        let plan = self
            .rules
            .plan_plant_growth(
                &lookup,
                self.bounds,
                Position::new(x, y, z),
                random(rng) as u32,
            )
            .ok()?;
        if plan.changes().is_empty() {
            return None;
        }
        for &(at, id) in plan.reads() {
            self.reads.insert([at.x, at.y, at.z], (id.0, id.0));
        }
        for change in plan.changes() {
            let at = change.position;
            self.reads.insert(
                [at.x, at.y, at.z],
                (change.expected.0, change.replacement.0),
            );
        }
        self.reads.get(&pos).map(|&(_, new)| StateId(new))
    }
}
pub(super) fn random(state: &mut u64) -> u64 {
    *state = state.wrapping_add(0x9e3779b97f4a7c15);
    let mut value = *state;
    value = (value ^ (value >> 30)).wrapping_mul(0xbf58476d1ce4e5b9);
    value = (value ^ (value >> 27)).wrapping_mul(0x94d049bb133111eb);
    value ^ (value >> 31)
}

/// Whether this code makes a block grow.
pub(super) fn farmed(key: &str) -> bool {
    Catalog::growing_plant(key)
        || matches!(
            key,
            "minecraft:farmland"
                | "minecraft:nether_wart"
                | "minecraft:cactus"
                | "minecraft:sugar_cane"
        )
}

/// One random tick of farmland or a plant, with everything it relied on.
pub(super) fn grow<'a>(
    chunks: &'a Chunks,
    rules: &'a Catalog,
    light: &'a Part<'a>,
    (bounds, rain): (Bounds, bool),
    at: Pos,
    rng: &mut u64,
) -> Option<Edits> {
    let mut view = FarmView {
        rain,
        bounds,
        light,
        chunks,
        rules,
        reads: Edits::new(),
    };
    let old = view.get(at)?.id().0;
    let next = view.updated(at, rng)?;
    view.reads.insert(at, (old, next.0));
    Some(view.reads)
}
