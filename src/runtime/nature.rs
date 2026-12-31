//! Blocks that change by themselves around players: plants, leaves, fire,
//! rust, frost and snow.
use super::farming::{self, Chunks, Edits, Pos, random};
use super::{BulkEditConflict, State, World, bulk::BulkDrops, noise::Noise, rules::Rule};
use crate::{Result, climate::Biome, lighting, server_queries::block_text};
use std::cell::RefCell;
use std::collections::{BTreeMap, BTreeSet};
use std::sync::{Arc, OnceLock};
use zerqon_blocks::{Bounds, Catalog, Climate, Outcome, Position, StateId, Surroundings, Weather};
use zerqon_world::{Chunk, Dimension, MIN_Y};

/// Game ticks between two looks at the world.
const STEP: u32 = 10;
/// Fire acts every 30 to 39 ticks, so this many of the looks count.
const FIRE_PAUSE: u64 = 35;
/// The light of a chunk is costly. What finds no light waits for its next turn.
const MAX_LIGHTS: usize = 16;
/// Chunks that one worker handles at a time.
const JOB: usize = 512;

/// The inside of a portal is at most this high, and one more is its frame.
const MAX_PORTAL: i32 = 22;

const CHANGES: u8 = 1;
const STOPS_RAIN: u8 = 2;
const FIRE: u8 = 4;
const FARMED: u8 = 8;
const LIT_ORE: u8 = 16;
const PORTAL: u8 = 32;

/// What each block state can do. The catalog of blocks never changes.
fn traits(rules: &Catalog) -> &'static [u8] {
    static TRAITS: OnceLock<Vec<u8>> = OnceLock::new();
    TRAITS.get_or_init(|| {
        let states = 0..rules.state_count() as u32;
        let traits = states.map(|id| {
            let Ok(state) = rules.state(StateId(id)) else {
                return 0;
            };
            let key = state.key();
            let mut traits = 0;
            for (has, mark) in [
                (state.changes_by_itself(), CHANGES),
                (state.stops_rain(), STOPS_RAIN),
                (state.is_fire(), FIRE),
                (farming::farmed(key), FARMED),
                (
                    state.redstone_ore() && state.property("lit") == Some("true"),
                    LIT_ORE,
                ),
                (key == "minecraft:nether_portal", PORTAL),
            ] {
                if has {
                    traits |= mark;
                }
            }
            traits
        });
        traits.collect()
    })
}

/// Something that happened to a few blocks at once.
struct Happening {
    at: Pos,
    /// The block that caused it.
    source: u32,
    edits: Edits,
    drops: Vec<(Pos, u32)>,
    primed: Vec<Pos>,
    events: Vec<(i32, Pos)>,
    sounds: Vec<(&'static str, Pos)>,
}

impl Happening {
    fn new(at: Pos, source: u32, edits: Edits) -> Self {
        Self {
            at,
            source,
            edits,
            drops: Vec::new(),
            primed: Vec::new(),
            events: Vec::new(),
            sounds: Vec::new(),
        }
    }

    fn of(at: Pos, source: u32, outcome: Outcome) -> Self {
        let place = |at: Position| [at.x, at.y, at.z];
        let mut edits: Edits = outcome
            .plan
            .reads()
            .iter()
            .map(|&(at, id)| (place(at), (id.0, id.0)))
            .collect();
        for change in outcome.plan.changes() {
            edits.insert(
                place(change.position),
                (change.expected.0, change.replacement.0),
            );
        }
        Self {
            drops: outcome
                .drops
                .into_iter()
                .map(|(at, id)| (place(at), id.0))
                .collect(),
            primed: outcome.primed.into_iter().map(place).collect(),
            events: outcome
                .events
                .into_iter()
                .map(|(event, at)| (event, place(at)))
                .collect(),
            sounds: outcome
                .sounds
                .into_iter()
                .map(|(sound, at)| (sound, place(at)))
                .collect(),
            ..Self::new(at, source, edits)
        }
    }

    fn changes(&self) -> bool {
        self.edits.values().any(|(old, new)| old != new)
    }

    /// Whether it relies on blocks that another one changes, or the other
    /// way round.
    fn clashes(&self, edits: &Edits) -> bool {
        self.edits
            .iter()
            .any(|(at, (old, new))| edits.get(at).is_some_and(|(a, b)| a != b || old != new))
    }
}

/// The world as one look at it finds it.
struct Scene {
    dimension: Dimension,
    chunks: Chunks,
    rules: Arc<Catalog>,
    traits: &'static [u8],
    biomes: Vec<Biome>,
    world: Arc<World>,
    raining: bool,
    dim: u8,
    vines: bool,
    difficulty: u8,
    eyeblossoms: Option<bool>,
    snow_layers: u8,
    /// How far from players fire spreads, and where they are.
    fire_radius: i32,
    players: Vec<[f64; 3]>,
    speed: u32,
    tick: u64,
    seed: u64,
}

/// A part of the scene with the light that was needed so far.
pub(super) struct Part<'a> {
    scene: &'a Scene,
    lights: RefCell<BTreeMap<(i32, i32), lighting::ChunkLight>>,
}

impl Scene {
    fn get(&self, [x, y, z]: Pos) -> Option<u32> {
        let chunk = self.chunks.get(&(x.div_euclid(16), z.div_euclid(16)))?;
        chunk.get_block(x.rem_euclid(16) as u8, y, z.rem_euclid(16) as u8)
    }

    fn has(&self, id: u32, mark: u8) -> bool {
        self.traits
            .get(id as usize)
            .is_some_and(|traits| traits & mark != 0)
    }

    fn biome(&self, x: i32, z: i32) -> Biome {
        let id = self.world.biome_at(x, z);
        let known = usize::try_from(id).ok().and_then(|id| self.biomes.get(id));
        known.copied().unwrap_or(Biome::of("plains"))
    }

    fn bounds(&self) -> Bounds {
        let low = self.dimension.min_y();
        let high = low + self.dimension.height() as i32 - 1;
        Bounds {
            min: Position::new(-30_000_000, low, -30_000_000),
            max: Position::new(30_000_000, high, 30_000_000),
        }
    }

    /// The first cell of a column that rain reaches the bottom of.
    fn top(&self, chunk: &Chunk, x: u8, z: u8) -> i32 {
        for (index, section) in chunk.sections().iter().enumerate().rev() {
            if !section.palette().iter().any(|&id| self.has(id, STOPS_RAIN)) {
                continue;
            }
            for y in (0..16).rev() {
                let at = y * 256 + usize::from(z) * 16 + usize::from(x);
                if section.get(at).is_some_and(|id| self.has(id, STOPS_RAIN)) {
                    return MIN_Y + (16 * index + y) as i32 + 1;
                }
            }
        }
        self.dimension.min_y()
    }

    fn climate(&self, [x, y, z]: Pos) -> Climate {
        let near = |player: &[f64; 3]| {
            let from = [x, y, z].map(|axis| f64::from(axis) + 0.5);
            let far: f64 = (0..3).map(|axis| (player[axis] - from[axis]).powi(2)).sum();
            far <= f64::from(self.fire_radius).powi(2)
        };
        Climate {
            dim: self.dim,
            sky: self.dimension.has_skylight(),
            vines: self.vines,
            evaporates: self.dimension == Dimension::Nether,
            damp: self.biome(x, z).damp,
            end: self.dimension == Dimension::End,
            difficulty: self.difficulty,
            eyeblossoms: self.eyeblossoms,
            fire_spreads: match self.fire_radius {
                0 => false,
                radius if radius < 0 => true,
                _ => self.players.iter().any(near),
            },
        }
    }
}

impl Surroundings for Part<'_> {
    fn light(&self, at: Position) -> Option<[u8; 2]> {
        let column = (at.x.div_euclid(16), at.z.div_euclid(16));
        let mut lights = self.lights.borrow_mut();
        if !lights.contains_key(&column) {
            if lights.len() >= MAX_LIGHTS {
                return None;
            }
            let grid = super::relight::neighborhood(column.0, column.1, |x, z| {
                Ok(self.scene.chunks.get(&(x, z)).cloned())
            })
            .ok()?;
            lights.insert(column, lighting::compute(&grid, self.scene.dimension));
        }
        Some(lights[&column].at(self.scene.dimension, [at.x, at.y, at.z]))
    }

    fn rain(&self, at: Position) -> bool {
        if !self.scene.raining || !self.scene.biome(at.x, at.z).rains(at.y) {
            return false;
        }
        let column = (at.x.div_euclid(16), at.z.div_euclid(16));
        let Some(chunk) = self.scene.chunks.get(&column) else {
            return false;
        };
        let [x, z] = [at.x, at.z].map(|axis| axis.rem_euclid(16) as u8);
        self.scene.top(chunk, x, z) <= at.y
    }
}

impl Part<'_> {
    /// Plants of the field need this much light, by day and by night.
    pub(super) fn bright(&self, [x, y, z]: Pos, least: u8, night: bool) -> bool {
        let scene = self.scene;
        let view = |at: Position| scene.get([at.x, at.y, at.z]).map(StateId);
        let mut climate = scene.climate([x, y, z]);
        if !night {
            climate.dim = 0;
        }
        let at = Position::new(x, y, z);
        scene
            .rules
            .bright(&view, self, climate, scene.bounds(), at, least)
            .unwrap_or(false)
    }

    fn look(&self, (cx, cz): (i32, i32), chunk: &Chunk) -> Result<(Vec<Happening>, Vec<Pos>)> {
        let scene = self.scene;
        let mut seed = scene.seed
            ^ scene.tick.wrapping_mul(0x9e37_79b9_7f4a_7c15)
            ^ (u64::from(cx as u32) << 32)
            ^ u64::from(cz as u32);
        // The numbers of one look must not repeat those of the last one.
        let mut seed = random(&mut seed);
        let mut found: Vec<Happening> = Vec::new();
        let mut taken = Edits::new();
        let mut portals = Vec::new();
        // Two plans never rely on the same space; the later one gets another
        // chance soon.
        let mut keep = |happening: Happening| {
            if !happening.changes() || happening.clashes(&taken) {
                return;
            }
            for (at, guard) in &happening.edits {
                taken.entry(*at).or_insert(*guard);
            }
            found.push(happening);
        };
        let tries = STEP * scene.speed;
        for (index, section) in chunk.sections().iter().enumerate() {
            let low = MIN_Y + 16 * index as i32;
            if !scene.dimension.contains_y(low) {
                continue;
            }
            let traits = section.palette().iter().fold(0, |all, &id| {
                all | scene.traits.get(id as usize).unwrap_or(&0)
            });
            let place = |cell: usize| {
                [
                    cx * 16 + (cell % 16) as i32,
                    low + (cell / 256) as i32,
                    cz * 16 + (cell / 16 % 16) as i32,
                ]
            };
            if traits & FIRE != 0 {
                for cell in 0..4096 {
                    let Some(id) = section.get(cell).filter(|id| scene.has(*id, FIRE)) else {
                        continue;
                    };
                    if random(&mut seed) % FIRE_PAUSE < u64::from(STEP) {
                        let at = place(cell);
                        if let Some(outcome) = self.plan(at, &mut seed, true) {
                            keep(Happening::of(at, id, outcome));
                        }
                    }
                }
            }
            if traits & (CHANGES | FARMED | LIT_ORE | PORTAL) == 0 {
                continue;
            }
            for _ in 0..tries {
                let cell = (random(&mut seed) & 4095) as usize;
                let Some(id) = section.get(cell) else {
                    continue;
                };
                let at = place(cell);
                if scene.has(id, CHANGES) {
                    if let Some(outcome) = self.plan(at, &mut seed, false) {
                        keep(Happening::of(at, id, outcome));
                    }
                } else if scene.has(id, FARMED) {
                    let rain = scene.raining && scene.biome(at[0], at[2]).rains(at[1]);
                    let grown = farming::grow(
                        &scene.chunks,
                        &scene.rules,
                        self,
                        (scene.bounds(), rain),
                        at,
                        &mut seed,
                    );
                    if let Some(edits) = grown {
                        keep(Happening::new(at, id, edits));
                    }
                } else if scene.has(id, LIT_ORE) {
                    let next = scene
                        .rules
                        .with_properties(StateId(id), [("lit", "false")])?;
                    keep(Happening::new(at, id, [(at, (id, next.0))].into()));
                } else if scene.has(id, PORTAL)
                    && random(&mut seed) % 2000 < u64::from(scene.difficulty)
                {
                    portals.push(at);
                }
            }
        }
        if scene.dimension == Dimension::Overworld {
            for _ in 0..tries {
                if random(&mut seed).is_multiple_of(48)
                    && let Some((at, outcome)) = self.weather((cx, cz), chunk, &mut seed)
                {
                    let ground = [at[0], at[1] - 1, at[2]];
                    let source = scene.get(ground).unwrap_or(0);
                    keep(Happening::of(ground, source, outcome));
                }
            }
        }
        Ok((found, portals))
    }

    fn plan(&self, [x, y, z]: Pos, seed: &mut u64, fire: bool) -> Option<Outcome> {
        let scene = self.scene;
        let view = |at: Position| scene.get([at.x, at.y, at.z]).map(StateId);
        let mut dice = |below: u32| (random(seed) % u64::from(below.max(1))) as u32;
        let (climate, bounds) = (scene.climate([x, y, z]), scene.bounds());
        let at = Position::new(x, y, z);
        // A chunk that is not there yet is no reason to complain.
        if fire {
            scene
                .rules
                .plan_fire_tick(&view, self, climate, bounds, at, &mut dice)
        } else {
            scene
                .rules
                .plan_random_tick(&view, self, climate, bounds, at, &mut dice)
        }
        .ok()
    }

    fn weather(
        &self,
        (cx, cz): (i32, i32),
        chunk: &Chunk,
        seed: &mut u64,
    ) -> Option<(Pos, Outcome)> {
        let scene = self.scene;
        let cell = random(seed);
        let [x, z] = [cell & 15, cell >> 4 & 15].map(|axis| axis as u8);
        let at = [
            cx * 16 + i32::from(x),
            scene.top(chunk, x, z),
            cz * 16 + i32::from(z),
        ];
        let biome = scene.biome(at[0], at[2]);
        let cold = biome.cold(at[1]);
        if !cold && !(scene.raining && biome.wet) {
            return None;
        }
        let weather = Weather {
            raining: scene.raining,
            wet: biome.wet,
            cold,
            snow_layers: scene.snow_layers,
        };
        let view = |at: Position| scene.get([at.x, at.y, at.z]).map(StateId);
        let mut dice = |below: u32| (random(seed) % u64::from(below.max(1))) as u32;
        let top = Position::new(at[0], at[1], at[2]);
        let outcome =
            scene
                .rules
                .plan_weather(&view, self, weather, scene.bounds(), top, &mut dice);
        Some((at, outcome.ok()?))
    }
}

pub(crate) async fn tick(state: &State, tick: u64) -> Result<()> {
    let Some(rules) = &state.blocks else {
        return Ok(());
    };
    for world in state
        .world
        .iter()
        .chain(state.realms.iter().map(|realm| &realm.world))
    {
        state.nature_in(world, rules, tick).await?;
    }
    Ok(())
}

impl State {
    async fn nature_in(&self, world: &Arc<World>, rules: &Arc<Catalog>, tick: u64) -> Result<()> {
        let Some(area) = super::cooking::SimulationArea::for_world(world)? else {
            return Ok(());
        };
        let game = world.players.rules();
        let overworld = world.dimension == Dimension::Overworld;
        let speed = game.get(Rule::RandomTicks).clamp(0, 1000) as u32;
        let scene = Arc::new(Scene {
            dimension: world.dimension,
            chunks: world
                .cached_chunks()?
                .into_iter()
                .map(|chunk| ((chunk.x, chunk.z), chunk))
                .collect(),
            rules: Arc::clone(rules),
            traits: traits(rules),
            biomes: world.data.biome_names().map(Biome::of).collect(),
            world: Arc::clone(world),
            raining: overworld && world.raining()?,
            dim: world.sky_dim()?,
            vines: game.enabled(Rule::SpreadVines),
            difficulty: self.players.difficulty().id(),
            eyeblossoms: if overworld {
                Some(world.eyeblossoms_open()?)
            } else {
                None
            },
            snow_layers: game.get(Rule::SnowLayers).clamp(0, 8) as u8,
            fire_radius: game.get(Rule::FireRadius),
            players: self
                .players
                .snapshots_in(world.dimension)?
                .iter()
                .map(|player| player.position.xyz)
                .collect(),
            speed,
            tick,
            seed: world.cooking_epoch,
        });
        let near: Vec<_> = scene
            .chunks
            .keys()
            .copied()
            .filter(|&(x, z)| area.contains(x, z))
            .collect();
        let mut jobs = tokio::task::JoinSet::new();
        for part in near.chunks(JOB) {
            let (world, scene, part) = (Arc::clone(world), Arc::clone(&scene), part.to_vec());
            let job = move || {
                let worker = Part {
                    scene: &scene,
                    lights: RefCell::default(),
                };
                let mut chunks = Vec::new();
                for at in part {
                    let (found, portals) = worker.look(at, &scene.chunks[&at])?;
                    if !found.is_empty() || !portals.is_empty() {
                        chunks.push((found, portals));
                    }
                }
                Ok(chunks)
            };
            jobs.spawn(async move { world.execute(job).await });
        }
        while let Some(chunks) = jobs.join_next().await {
            for (mut found, portals) in chunks?? {
                self.nature_events(world, rules, &mut found).await?;
                self.apply_nature(world, found).await?;
                for portal in portals {
                    self.portal_visitor(world, portal).await?;
                }
            }
        }
        Ok(())
    }

    /// Lets plugins keep some of the blocks as they are.
    async fn nature_events(
        &self,
        world: &World,
        rules: &Catalog,
        found: &mut Vec<Happening>,
    ) -> Result<()> {
        if found.is_empty() || !self.paper_wants("nature") {
            return Ok(());
        }
        let text = |id: u32| -> Result<String> { Ok(block_text(rules.state(StateId(id))?)) };
        let mut list = Vec::new();
        for happening in found.iter() {
            let mut changes = Vec::new();
            for (at, (old, new)) in &happening.edits {
                if old != new {
                    changes.push(serde_json::json!({
                        "at": at, "from": text(*old)?, "to": text(*new)?,
                    }));
                }
            }
            list.push(serde_json::json!({
                "at": happening.at, "source": text(happening.source)?, "changes": changes,
            }));
        }
        let verdict = self
            .paper_asks(serde_json::json!({
                "event": "nature", "dimension": world.dimension.key(), "list": list,
            }))
            .await;
        let kept: BTreeSet<usize> = verdict.kept.into_iter().collect();
        let mut index = 0..;
        found.retain(|_| index.next().is_none_or(|index| !kept.contains(&index)));
        Ok(())
    }

    async fn apply_nature(&self, world: &Arc<World>, found: Vec<Happening>) -> Result<()> {
        if found.is_empty() {
            return Ok(());
        }
        let mut edits = Edits::new();
        let (mut fallen, mut primed, mut noises) = (Vec::new(), Vec::new(), Vec::new());
        let loot = world.players.rules().enabled(Rule::BlockDrops);
        for happening in found {
            for (at, guard) in happening.edits {
                edits.entry(at).or_insert(guard);
            }
            if loot {
                for (at, id) in happening.drops {
                    fallen.extend(self.leavings(id)?.into_iter().map(|stack| (at, stack)));
                }
            }
            primed.extend(happening.primed);
            for (event, at) in happening.events {
                noises.push(Noise::effect(at, event, 0, None));
            }
            for (sound, at) in happening.sounds {
                noises.push(Noise::sound(
                    sound,
                    super::noise::BLOCK_SOUNDS,
                    at,
                    [1.0, 1.0],
                    None,
                ));
            }
        }
        let mut drops = None;
        if !fallen.is_empty()
            && let Some(service) = self.drops_in(world.dimension)
        {
            let mut lease = service.reserve().await?;
            let mut writes = Vec::new();
            for (at, stack) in fallen {
                let key = zerqon_world::DropKey::new(uuid::Uuid::new_v4());
                match lease.stage(key, crate::item_drops::mined_record(key, stack, at)) {
                    Ok(write) => writes.push(write),
                    Err(error) if error.is::<crate::item_drops::ItemsFull>() => break,
                    Err(error) => return Err(error),
                }
            }
            drops = Some(BulkDrops {
                lease,
                writes,
                spill: None,
                lossy: true,
            });
        }
        let mut ignition = None;
        if !primed.is_empty()
            && world.players.rules().enabled(Rule::TntExplodes)
            && let Some(tnt) = self.tnt_in(world.dimension)
        {
            let mut tnt = tnt.reserve_ignition().await?;
            if !tnt.has_room(primed.len()) {
                return Ok(());
            }
            for at in primed {
                tnt.stage(at)?;
            }
            ignition = Some(tnt);
        }
        let edits = edits
            .into_iter()
            .map(|(at, (old, new))| (at, old, new))
            .collect();
        match world.edit_blocks_with_drops_if(edits, drops).await {
            Err(error) if error.is::<BulkEditConflict>() => return Ok(()),
            result => result?,
        };
        if let Some(tnt) = ignition {
            tnt.publish()?;
        }
        world.make_noise(&noises)
    }

    /// What a block leaves when it falls apart by itself.
    fn leavings(&self, id: u32) -> Result<Vec<zerqon_inventory::ItemStack>> {
        let (Some(blocks), Some(items)) = (&self.blocks, &self.items) else {
            return Ok(Vec::new());
        };
        let cause = crate::loot::Cause {
            items,
            block: Some(blocks.state(StateId(id))?),
            beside: &|_| None,
            tool: &None,
            explosion: None,
            by_entity: false,
            scene: Default::default(),
        };
        crate::loot::block_drops(blocks, &cause, &mut crate::loot::Dice::random())
    }

    /// Now and then a zombified piglin steps out of a portal.
    async fn portal_visitor(&self, world: &Arc<World>, [x, y, z]: Pos) -> Result<()> {
        let rules = world.players.rules();
        if world.dimension != Dimension::Overworld
            || !rules.enabled(Rule::SpawnMobs)
            || !rules.enabled(Rule::SpawnMonsters)
        {
            return Ok(());
        }
        let (Some(blocks), Some(mobs)) = (&self.blocks, self.mobs_in(world.dimension)) else {
            return Ok(());
        };
        // Down to the frame, where it can stand.
        let column: Vec<_> = (0..MAX_PORTAL)
            .map(|step| [x, y - step, z])
            .filter(|at| world.dimension.contains_y(at[1]))
            .collect();
        let states = world.read_blocks(column.clone()).await?;
        let foot = column.iter().zip(states).find(|(_, id)| {
            blocks
                .state(StateId(*id))
                .is_ok_and(|state| state.key() != "minecraft:nether_portal")
        });
        if let Some(([x, y, z], id)) = foot
            && blocks.state(StateId(id))?.solid_render()
        {
            let at = [
                f64::from(*x) + 0.5,
                f64::from(*y) + 1.0,
                f64::from(*z) + 0.5,
            ];
            let kind = zerqon_entities::MobKind::ZombifiedPiglin;
            // The world may already hold as many mobs as it can.
            if let Err(error) = mobs.summon(kind, at).await {
                tracing::debug!(%error, "Nobody came out of the portal");
            }
        }
        Ok(())
    }
}
