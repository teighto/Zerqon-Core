use super::{BulkEditConflict, State};
use crate::Result;
use std::collections::BTreeMap;
use std::sync::Arc;
use zerqon_blocks::{Bounds, Catalog, Crop, Position, StateId};
use zerqon_world::{Chunk, Dimension, MIN_Y, WORLD_HEIGHT};

type Pos = [i32; 3];
type Chunks = BTreeMap<(i32, i32), Arc<Chunk>>;
type Edits = BTreeMap<Pos, (u32, u32)>;

struct FarmView<'a> {
    rain: bool,
    dimension: Dimension,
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
                    if Crop::from_block(above).is_some() ||
                        matches!(above,"minecraft:attached_melon_stem"|"minecraft:attached_pumpkin_stem"|"minecraft:torchflower") {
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
            if state.property("half")==Some("upper") {return None;}
            let age = state.property("age")?.parse::<u8>().ok()?;
            if (age>=crop.mature_age() && !matches!(crop,Crop::Melon|Crop::Pumpkin))
                || (crop==Crop::Beetroot && random(rng).is_multiple_of(3))
                || (crop==Crop::Torchflower && random(rng).is_multiple_of(3))
                || !random(rng).is_multiple_of(u64::from(self.growth_chance(pos,crop)?)) {
                return None;
            }
        } else {
            let chance = match key {
                "minecraft:nether_wart"=>10,
                "minecraft:sweet_berry_bush"=>5,
                "minecraft:cactus"|"minecraft:sugar_cane"=>1,
                _=>7,
            };
            if !random(rng).is_multiple_of(chance) {return None;}
        }
        if !matches!(key,"minecraft:nether_wart"|"minecraft:cactus"|"minecraft:sugar_cane") {
            for height in y+1..MIN_Y+WORLD_HEIGHT as i32 {
                let above=self.get([x,height,z])?;
                if zerqon_blocks::light(above.id().0).1>0 { return None; }
            }
        }
        let lookup = |p: Position| {
            let chunk=self.chunks.get(&(p.x.div_euclid(16),p.z.div_euclid(16)))?;
            chunk.get_block(p.x.rem_euclid(16) as u8,p.y,p.z.rem_euclid(16) as u8).map(StateId)
        };
        let bounds=Bounds{
            min:Position::new(-30_000_000,self.dimension.min_y(),-30_000_000),
            max:Position::new(30_000_000,self.dimension.min_y()+self.dimension.height() as i32-1,30_000_000)
        };
        let plan=self.rules.plan_plant_growth(&lookup,bounds,Position::new(x,y,z),random(rng) as u32).ok()?;
        if plan.changes().is_empty(){return None;}
        for &(at,id) in plan.reads(){
            self.reads.insert([at.x,at.y,at.z],(id.0,id.0));
        }
        for change in plan.changes() {
            let at=change.position;
            self.reads.insert([at.x,at.y,at.z],(change.expected.0,change.replacement.0));
        }
        self.reads.get(&pos).map(|&(_,new)|StateId(new))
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
    let Some(rules) = &state.blocks else {
        return Ok(());
    };
    for world in state
        .world
        .iter()
        .chain(state.realms.iter().map(|realm| &realm.world))
    {
        tick_in(world, rules, tick).await?;
    }
    Ok(())
}

async fn tick_in(world: &super::World, rules: &Arc<Catalog>, tick: u64) -> Result<()> {
    let Some(area) = super::cooking::SimulationArea::for_world(world)? else {
        return Ok(());
    };
    let dimension = world.dimension;
    let crops = dimension == Dimension::Overworld;
    let plant = move |name:&str| (crops && (name=="minecraft:farmland" || Catalog::growing_plant(name)))
        || matches!(name,"minecraft:nether_wart"|"minecraft:cactus"|"minecraft:sugar_cane");
    let chunks: Chunks = world
        .cached_chunks()?
        .into_iter()
        .map(|c| ((c.x, c.z), c))
        .collect();
    let rules = Arc::clone(rules);
    let epoch = world.cooking_epoch;
    let raining = crops && world.raining()?;
    let biome = world.generator.normal().zip(world.data.normal);
    let plans = world
        .execute(move || {
            let mut plans = Vec::new();
            for (&(cx, cz), chunk) in &chunks {
                if !area.contains(cx, cz) {
                    continue;
                }
                let mut rng = epoch
                    ^ tick.wrapping_mul(0x9e3779b97f4a7c15)
                    ^ (u64::from(cx as u32) << 32)
                    ^ u64::from(cz as u32);
                let mut edits = Edits::new();
                for (sy, section) in chunk.sections().iter().enumerate() {
                    if !dimension.contains_y(MIN_Y + 16 * sy as i32)
                        || !section.palette().iter().any(|&id| {
                            rules.state(StateId(id)).is_ok_and(|s| {
                                plant(s.key())
                                    || (s.redstone_ore() && s.property("lit") == Some("true"))
                            })
                        })
                    {
                        continue;
                    }
                    // Three random block ticks per section per game tick, batched every ten ticks.
                    for _ in 0..30 {
                        let index = (random(&mut rng) & 4095) as usize;
                        let Some(id) = section.get(index) else {
                            continue;
                        };
                        let cell = rules.state(StateId(id))?;
                        let pos = [
                            cx * 16 + (index % 16) as i32,
                            MIN_Y + (16 * sy + index / 256) as i32,
                            cz * 16 + (index / 16 % 16) as i32,
                        ];
                        if cell.redstone_ore() && cell.property("lit") == Some("true") {
                            let next = rules.with_properties(cell.id(), [("lit", "false")])?;
                            edits.insert(pos, (id, next.0));
                            continue;
                        }
                        if !plant(cell.key()) {
                            continue;
                        }
                        let mut view = FarmView {
                            dimension,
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
                            view.reads.insert(pos,(id,next.0));
                            // Never interleave two growth plans that rely on the same
                            // space. The next random tick can retry the second one.
                            if view.reads.iter().any(|(p,(old,new))| edits.get(p).is_some_and(|(a,b)| a!=b || old!=new)) {
                                continue;
                            }
                            for (position, guard) in view.reads {
                                edits.entry(position).or_insert(guard);
                            }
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
