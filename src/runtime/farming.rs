use super::{BulkEditConflict, State};
use crate::Result;
use std::collections::BTreeMap;
use std::sync::Arc;
use zerqon_blocks::{Catalog, Crop, StateId};
use zerqon_world::{Chunk, MIN_Y, WORLD_HEIGHT};

type Pos = [i32; 3];
type Chunks = BTreeMap<(i32, i32), Arc<Chunk>>;
type Edits = BTreeMap<Pos, (u32, u32)>;

struct FarmView<'a> {
    rain: bool,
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
                if y + 1 < MIN_Y + WORLD_HEIGHT as i32
                    && Crop::from_block(self.get([x, y + 1, z])?.key()).is_some()
                {
                    return None;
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
        let crop = Crop::from_block(state.key())?;
        let age = state.property("age")?.parse::<u8>().ok()?;
        if age >= crop.mature_age() || crop == Crop::Beetroot && random(rng).is_multiple_of(3) {
            return None;
        }
        if self.get([x, y - 1, z])?.key() != "minecraft:farmland"
            || !random(rng).is_multiple_of(u64::from(self.growth_chance(pos, crop)?))
        {
            return None;
        }
        for height in y + 1..MIN_Y + WORLD_HEIGHT as i32 {
            if !self.get([x, height, z])?.is_air() {
                return None;
            }
        }
        self.rules
            .with_properties(state.id(), [("age", (age + 1).to_string().as_str())])
            .ok()
    }
}
fn random(state: &mut u64) -> u64 {
    *state = state.wrapping_add(0x9e3779b97f4a7c15);
    let mut value = *state;
    value = (value ^ (value >> 30)).wrapping_mul(0xbf58476d1ce4e5b9);
    value = (value ^ (value >> 27)).wrapping_mul(0x94d049bb133111eb);
    value ^ (value >> 31)
}

pub async fn tick(state: &State, tick: u64) -> Result<()> {
    let (Some(world), Some(rules)) = (&state.world, &state.blocks) else {
        return Ok(());
    };
    let players = state.players.snapshots()?;
    if players.is_empty() {
        return Ok(());
    }
    let centers: Vec<_> = players
        .into_iter()
        .map(|p| crate::world_view::center(p.position.xyz[0], p.position.xyz[2]))
        .collect();
    let radius = i32::from(state.properties.view_distance);
    let chunks: Chunks = world
        .cached_chunks()?
        .into_iter()
        .map(|c| ((c.x, c.z), c))
        .collect();
    let rules = Arc::clone(rules);
    let epoch = world.cooking_epoch;
    let raining = world.raining()?;
    let biome = world.generator.normal().zip(world.data.normal);
    let plans = world
        .execute(move || {
            let mut plans = Vec::new();
            for (&(cx, cz), chunk) in &chunks {
                if !centers
                    .iter()
                    .any(|(x, z)| (cx - x).abs() <= radius && (cz - z).abs() <= radius)
                {
                    continue;
                }
                let mut rng = epoch
                    ^ tick.wrapping_mul(0x9e3779b97f4a7c15)
                    ^ (u64::from(cx as u32) << 32)
                    ^ u64::from(cz as u32);
                let mut edits = Edits::new();
                for (sy, section) in chunk.sections().iter().enumerate() {
                    if !section.palette().iter().any(|&id| {
                        rules.state(StateId(id)).is_ok_and(|s| {
                            s.key() == "minecraft:farmland" || Crop::from_block(s.key()).is_some()
                        })
                    }) {
                        continue;
                    }
                    // Three random block ticks per section per game tick, batched every ten ticks.
                    for _ in 0..30 {
                        let index = (random(&mut rng) & 4095) as usize;
                        let Some(id) = section.get(index) else {
                            continue;
                        };
                        let cell = rules.state(StateId(id))?;
                        if cell.key() != "minecraft:farmland"
                            && Crop::from_block(cell.key()).is_none()
                        {
                            continue;
                        }
                        let pos = [
                            cx * 16 + (index % 16) as i32,
                            MIN_Y + (16 * sy + index / 256) as i32,
                            cz * 16 + (index / 16 % 16) as i32,
                        ];
                        let mut view = FarmView {
                            rain: raining
                                && biome.is_none_or(|(generator, palette)| {
                                    let biome =
                                        generator.biome_at(i64::from(pos[0]), i64::from(pos[2]));
                                    biome != palette.desert && biome != palette.snowy_plains
                                }),
                            chunks: &chunks,
                            rules: &rules,
                            reads: Edits::new(),
                        };
                        if let Some(next) = view.updated(pos, &mut rng) {
                            for (position, guard) in view.reads {
                                edits.entry(position).or_insert(guard);
                            }
                            edits.insert(pos, (id, next.0));
                        }
                    }
                }
                if !edits.is_empty() {
                    plans.push(edits);
                }
            }
            Ok(plans)
        })
        .await?;
    for edits in plans {
        let guarded = edits
            .into_iter()
            .map(|(pos, (old, new))| (pos, old, new))
            .collect();
        match world.edit_blocks_if(guarded).await {
            Err(error) if error.downcast_ref::<BulkEditConflict>().is_some() => {}
            other => {
                other?;
            }
        }
    }
    Ok(())
}
