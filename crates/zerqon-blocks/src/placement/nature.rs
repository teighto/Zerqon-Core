//! What blocks do without anybody: fire spreads, leaves fall, vines and
//! bamboo grow, copper rusts, ice melts and snow piles up.
use super::*;
use std::collections::{BTreeSet, VecDeque};

const ODDS: &[u8] = include_bytes!("../../assets/fire-odds-26.3.bin");
const KINDS: usize = ODDS[0] as usize;
const _: () = assert!(ODDS.len() == 1 + 3 * KINDS + crate::LIGHT.len());
/// Copper looks at the blocks this many steps away.
const RUST_RANGE: i32 = 4;
/// Leaves fall when no log is this near.
const LEAF_RANGE: u8 = 6;
const RUSTING: [&str; 15] = [
    "copper_block",
    "cut_copper",
    "chiseled_copper",
    "copper_grate",
    "copper_bulb",
    "copper_door",
    "copper_trapdoor",
    "cut_copper_slab",
    "cut_copper_stairs",
    "copper_bars",
    "copper_chain",
    "copper_lantern",
    "lightning_rod",
    "copper_chest",
    "copper_golem_statue",
];

/// Facts about a place that its blocks do not tell.
pub trait Surroundings {
    /// Sky light at noon and block light.
    fn light(&self, at: Position) -> Option<[u8; 2]>;
    /// It rains right here.
    fn rain(&self, at: Position) -> bool;
}

/// Facts about the world and the biome.
#[derive(Clone, Copy, Debug, Default)]
pub struct Climate {
    /// How much of the sky light the night takes.
    pub dim: u8,
    pub sky: bool,
    pub vines: bool,
    /// Water boils away, as in the Nether.
    pub evaporates: bool,
    /// Fires burn out sooner.
    pub damp: bool,
    /// Bedrock burns forever.
    pub end: bool,
    pub difficulty: u8,
    /// Whether these flowers are open now; unknown where time stands still.
    pub eyeblossoms: Option<bool>,
    pub fire_spreads: bool,
}

/// What a column of the world gets from the sky.
#[derive(Clone, Copy, Debug)]
pub struct Weather {
    pub raining: bool,
    /// The biome has rain or snow at all.
    pub wet: bool,
    /// Rain falls as snow and water freezes.
    pub cold: bool,
    pub snow_layers: u8,
}

#[derive(Debug)]
pub struct Outcome {
    pub plan: EditPlan,
    /// Blocks that leave what they drop.
    pub drops: Vec<(Position, StateId)>,
    /// TNT that caught fire.
    pub primed: Vec<Position>,
    /// Effects of the client by their number.
    pub events: Vec<(i32, Position)>,
    pub sounds: Vec<(&'static str, Position)>,
}

/// How easily a block catches fire and burns away, and whether lava lights it.
fn odds(state: State<'_>) -> [u8; 3] {
    let kind = usize::from(ODDS[1 + 3 * KINDS + state.id().0 as usize]);
    std::array::from_fn(|index| ODDS[1 + 3 * kind + index])
}

fn short(state: State<'_>) -> &str {
    state.key().trim_start_matches("minecraft:")
}

/// The stage of copper: 0 is new and 3 is fully rusted.
fn rust(key: &str) -> Option<u8> {
    let key = key.trim_start_matches("minecraft:");
    for (stage, prefix) in [(1, "exposed_"), (2, "weathered_"), (3, "oxidized_")] {
        if let Some(rest) = key.strip_prefix(prefix) {
            return (rest == "copper" || RUSTING.contains(&rest)).then_some(stage);
        }
    }
    RUSTING.contains(&key).then_some(0)
}

fn rusted(key: &str) -> Option<String> {
    let name = key.trim_start_matches("minecraft:");
    Some(match rust(name)? {
        0 if name == "copper_block" => "minecraft:exposed_copper".into(),
        0 => format!("minecraft:exposed_{name}"),
        1 => format!("minecraft:weathered_{}", name.strip_prefix("exposed_")?),
        2 => format!("minecraft:oxidized_{}", name.strip_prefix("weathered_")?),
        _ => return None,
    })
}

fn offset(at: Position, [x, y, z]: [i32; 3]) -> Position {
    Position::new(at.x + x, at.y + y, at.z + z)
}

fn beside(at: Position, side: Direction) -> Position {
    offset(at, side.offset())
}

impl State<'_> {
    /// Whether the block may change by itself, apart from crops and fire.
    pub fn changes_by_itself(self) -> bool {
        let count = |name: &str| self.property(name).and_then(|v| v.parse::<u8>().ok());
        match short(self) {
            "grass_block"
            | "mycelium"
            | "crimson_nylium"
            | "warped_nylium"
            | "vine"
            | "ice"
            | "snow"
            | "brown_mushroom"
            | "red_mushroom"
            | "bamboo_sapling"
            | "budding_amethyst"
            | "lava"
            | "open_eyeblossom"
            | "closed_eyeblossom"
            | "potted_open_eyeblossom"
            | "potted_closed_eyeblossom" => true,
            "kelp" | "twisting_vines" | "weeping_vines" | "cave_vines" => {
                count("age").is_some_and(|age| age < 25)
            }
            "bamboo" => self.property("stage") == Some("0"),
            "chorus_flower" => count("age").is_some_and(|age| age < 5),
            "cocoa" => count("age").is_some_and(|age| age < 2),
            "mangrove_propagule" => {
                self.property("hanging") == Some("true") && count("age").is_some_and(|age| age < 4)
            }
            "pointed_dripstone" => self.property("vertical_direction") == Some("down"),
            key if key.ends_with("_leaves") => self.property("persistent") == Some("false"),
            key if key.contains("copper") || key.contains("lightning_rod") => {
                rust(key).is_some_and(|stage| stage < 3)
                    && !(key.ends_with("_door") && self.property("half") == Some("upper"))
                    && !(key.ends_with("_chest") && self.property("type") == Some("right"))
            }
            _ => false,
        }
    }

    /// Rain and snow stop at this block.
    pub fn stops_rain(self) -> bool {
        self.has_fluid() || (self.solid() && !matches!(short(self), "cobweb" | "bamboo_sapling"))
    }

    pub fn is_fire(self) -> bool {
        self.key() == "minecraft:fire"
    }
}

struct Tick<'r, 'a, V, S, D> {
    reads: Reads<'a, V>,
    around: &'r S,
    climate: Climate,
    /// A number below the given one.
    dice: &'r mut D,
    touched: Vec<Position>,
    drops: Vec<(Position, StateId)>,
    primed: Vec<Position>,
    events: Vec<(i32, Position)>,
    sounds: Vec<(&'static str, Position)>,
}

impl Catalog {
    /// One random tick of a block.
    pub fn plan_random_tick(
        &self,
        view: &impl BlockView,
        around: &impl Surroundings,
        climate: Climate,
        bounds: Bounds,
        at: Position,
        dice: &mut impl FnMut(u32) -> u32,
    ) -> Result<Outcome, BuildError> {
        let mut tick = Tick::new(self, view, around, climate, bounds, dice);
        tick.random(at)?;
        tick.finish()
    }

    /// Fire looks around: it dies, burns blocks away and jumps further.
    pub fn plan_fire_tick(
        &self,
        view: &impl BlockView,
        around: &impl Surroundings,
        climate: Climate,
        bounds: Bounds,
        at: Position,
        dice: &mut impl FnMut(u32) -> u32,
    ) -> Result<Outcome, BuildError> {
        let mut tick = Tick::new(self, view, around, climate, bounds, dice);
        tick.fire(at)?;
        tick.finish()
    }

    /// Rain, snow and frost on the first free cell above a column.
    pub fn plan_weather(
        &self,
        view: &impl BlockView,
        around: &impl Surroundings,
        weather: Weather,
        bounds: Bounds,
        top: Position,
        dice: &mut impl FnMut(u32) -> u32,
    ) -> Result<Outcome, BuildError> {
        let climate = Climate::default();
        let mut tick = Tick::new(self, view, around, climate, bounds, dice);
        tick.weather(top, weather)?;
        tick.finish()
    }

    /// Whether a place has at least this much light, from the sky or a lamp.
    pub fn bright(
        &self,
        view: &impl BlockView,
        around: &impl Surroundings,
        climate: Climate,
        bounds: Bounds,
        at: Position,
        least: u8,
    ) -> Result<bool, BuildError> {
        let mut dice = |_| 0;
        Tick::new(self, view, around, climate, bounds, &mut dice).bright(at, least, climate.dim)
    }
}

impl<'r, 'a, V: BlockView, S: Surroundings, D: FnMut(u32) -> u32> Tick<'r, 'a, V, S, D> {
    fn new(
        catalog: &'a Catalog,
        view: &'a V,
        around: &'r S,
        climate: Climate,
        bounds: Bounds,
        dice: &'r mut D,
    ) -> Self {
        Self {
            reads: Reads::new(catalog, view, bounds),
            around,
            climate,
            dice,
            touched: Vec::new(),
            drops: Vec::new(),
            primed: Vec::new(),
            events: Vec::new(),
            sounds: Vec::new(),
        }
    }

    fn finish(mut self) -> Result<Outcome, BuildError> {
        for at in std::mem::take(&mut self.touched) {
            vanilla::settle(&mut self.reads, at)?;
        }
        Ok(Outcome {
            plan: self.reads.finish(),
            drops: self.drops,
            primed: self.primed,
            events: self.events,
            sounds: self.sounds,
        })
    }

    fn roll(&mut self, below: u32) -> u32 {
        (self.dice)(below)
    }

    /// True this often, from 0 to 1.
    fn chance(&mut self, share: f32) -> bool {
        const STEPS: u32 = 1 << 24;
        (self.roll(STEPS) as f32) < share * STEPS as f32
    }

    /// Looks without making the plan depend on this block.
    fn peek(&self, at: Position) -> Result<State<'a>, BuildError> {
        let catalog = self.reads.catalog;
        if at.y < self.reads.bounds.min.y || at.y > self.reads.bounds.max.y {
            return Ok(catalog.state(catalog.air())?);
        }
        let id = match self.reads.changes.get(&at) {
            Some(id) => *id,
            None => self
                .reads
                .view
                .state_at(at)
                .ok_or(BuildError::Missing(at))?,
        };
        Ok(catalog.state(id)?)
    }

    fn set(&mut self, at: Position, state: StateId) -> Result<(), BuildError> {
        if !self.reads.bounds.contains(at) {
            return Ok(());
        }
        self.reads.set(at, state)?;
        self.touched.push(at);
        Ok(())
    }

    fn make(&self, key: &str, properties: &[(&str, &str)]) -> Result<StateId, BuildError> {
        let properties = properties
            .iter()
            .map(|(name, value)| ((*name).to_owned(), (*value).to_owned()))
            .collect();
        let key = format!("minecraft:{key}");
        Ok(self.reads.catalog.resolve(&key, &properties)?)
    }

    fn with(&self, state: State<'_>, name: &str, value: &str) -> Result<StateId, BuildError> {
        Ok(self
            .reads
            .catalog
            .with_properties(state.id(), [(name, value)])?)
    }

    fn age(state: State<'_>) -> u8 {
        state
            .property("age")
            .and_then(|age| age.parse().ok())
            .unwrap_or(0)
    }

    /// What stays when the block goes: its water or nothing.
    fn emptied(&self, state: State<'_>) -> Result<StateId, BuildError> {
        if state.property("waterlogged") == Some("true") {
            self.make("water", &[("level", "0")])
        } else {
            Ok(self.reads.catalog.air())
        }
    }

    fn water(state: State<'_>) -> Option<u8> {
        match short(state) {
            "water" => state.property("level")?.parse().ok(),
            "kelp" | "kelp_plant" | "seagrass" | "tall_seagrass" | "bubble_column" => Some(0),
            _ => (state.property("waterlogged") == Some("true")).then_some(0),
        }
    }

    fn open_sky(&self, at: Position) -> Result<bool, BuildError> {
        for y in at.y..=self.reads.bounds.max.y {
            let state = self.peek(Position::new(at.x, y, at.z))?;
            if crate::light(state.id().0).1 > 0 {
                return Ok(false);
            }
        }
        Ok(true)
    }

    /// Whether a lamp could be near enough. Most places have none, and the
    /// exact light of a chunk takes far longer to find.
    fn lamp_near(&self, at: Position, least: u8) -> Result<bool, BuildError> {
        let reach = 15 - i32::from(least);
        for x in -reach..=reach {
            for y in -(reach - x.abs())..=reach - x.abs() {
                let left = reach - x.abs() - y.abs();
                for z in -left..=left {
                    let state = self.peek(offset(at, [x, y, z]))?;
                    let emitted = i32::from(crate::light(state.id().0).0);
                    if emitted - x.abs() - y.abs() - z.abs() >= i32::from(least) {
                        return Ok(true);
                    }
                }
            }
        }
        Ok(false)
    }

    fn lamplit(&self, at: Position, least: u8) -> Result<bool, BuildError> {
        if !self.lamp_near(at, least)? {
            return Ok(false);
        }
        let [_, block] = self.around.light(at).ok_or(BuildError::Missing(at))?;
        Ok(block >= least)
    }

    /// Enough light, of which the night or a storm takes `dim` of the sky.
    fn bright(&self, at: Position, least: u8, dim: u8) -> Result<bool, BuildError> {
        let day = 15 - dim.min(15);
        if self.climate.sky && day >= least {
            if self.open_sky(at)? {
                return Ok(true);
            }
            let [sky, block] = self.around.light(at).ok_or(BuildError::Missing(at))?;
            return Ok(sky.saturating_sub(dim).max(block) >= least);
        }
        self.lamplit(at, least)
    }

    fn random(&mut self, at: Position) -> Result<(), BuildError> {
        let state = self.reads.get(at)?;
        match short(state) {
            "grass_block" | "mycelium" => self.spread_ground(at, state),
            "crimson_nylium" | "warped_nylium" => {
                if self.covered(at, state)? {
                    let bare = self.make("netherrack", &[])?;
                    self.set(at, bare)?;
                }
                Ok(())
            }
            "vine" => self.vine(at, state),
            "kelp" | "twisting_vines" | "weeping_vines" | "cave_vines" => self.head(at, state),
            "bamboo" | "bamboo_sapling" => self.bamboo(at, state),
            "chorus_flower" => self.chorus(at, state),
            "cocoa" => {
                let age = Self::age(state);
                if age < 2 && self.roll(5) == 0 {
                    let next = self.with(state, "age", &(age + 1).to_string())?;
                    self.set(at, next)?;
                }
                Ok(())
            }
            "mangrove_propagule" => {
                let age = Self::age(state);
                if state.property("hanging") == Some("true") && age < 4 {
                    let next = self.with(state, "age", &(age + 1).to_string())?;
                    self.set(at, next)?;
                }
                Ok(())
            }
            "brown_mushroom" | "red_mushroom" => self.mushroom(at, state),
            "budding_amethyst" => self.amethyst(at),
            "ice" => {
                let dampening = crate::light(state.id().0).1;
                if self.lamplit(at, 12 - dampening.min(11))? {
                    let left = if self.climate.evaporates {
                        self.reads.catalog.air()
                    } else {
                        self.make("water", &[("level", "0")])?
                    };
                    self.set(at, left)?;
                }
                Ok(())
            }
            "snow" => {
                if self.lamplit(at, 12)? {
                    self.drops.push((at, state.id()));
                    self.set(at, self.reads.catalog.air())?;
                }
                Ok(())
            }
            "open_eyeblossom"
            | "closed_eyeblossom"
            | "potted_open_eyeblossom"
            | "potted_closed_eyeblossom" => self.eyeblossom(at, state),
            "pointed_dripstone" => self.dripstone(at, state),
            "lava" => self.lava(at),
            key if key.ends_with("_leaves") => self.leaves(at, state),
            key if rust(key).is_some() => self.copper(at, state),
            _ => Ok(()),
        }
    }

    /// Nothing can live under this block.
    fn covered(&self, at: Position, ground: State<'_>) -> Result<bool, BuildError> {
        const UP: u8 = 1 << 5;
        let above = self.peek(beside(at, Direction::Up))?;
        if short(above) == "snow" && above.property("layers") == Some("1") {
            return Ok(false);
        }
        let level = Self::water(above).or_else(|| {
            let lava = short(above) == "lava";
            above.property("level").filter(|_| lava)?.parse().ok()
        });
        if level.is_some_and(|level| level == 0 || level >= 8) {
            return Ok(true);
        }
        let profile = |state: State<'_>| crate::light_profile(state.id().0);
        Ok(crate::light(above.id().0).1 >= 15
            || crate::light_barriers(profile(ground), profile(above)) & UP != 0)
    }

    fn spread_ground(&mut self, at: Position, state: State<'a>) -> Result<(), BuildError> {
        if self.covered(at, state)? {
            let dirt = self.make("dirt", &[])?;
            return self.set(at, dirt);
        }
        let mut lit = None;
        for _ in 0..4 {
            let x = self.roll(3) as i32 - 1;
            let y = self.roll(5) as i32 - 3;
            let z = self.roll(3) as i32 - 1;
            let target = offset(at, [x, y, z]);
            if self.peek(target)?.key() != "minecraft:dirt" {
                continue;
            }
            let above = self.peek(beside(target, Direction::Up))?;
            if Self::water(above).is_some() || self.covered(target, state)? {
                continue;
            }
            // Light is dear, so it is the last thing to ask for.
            let lit = match lit {
                Some(lit) => lit,
                None => *lit.insert(self.bright(beside(at, Direction::Up), 9, self.climate.dim)?),
            };
            if !lit {
                return Ok(());
            }
            let snowy = if above.snow_cover() { "true" } else { "false" };
            let next = self.with(state, "snowy", snowy)?;
            self.set(target, next)?;
        }
        Ok(())
    }

    fn leaves(&mut self, at: Position, state: State<'a>) -> Result<(), BuildError> {
        if state.property("persistent") != Some("false") {
            return Ok(());
        }
        let mut seen = BTreeSet::from([at]);
        let mut next = VecDeque::from([(at, 0)]);
        while let Some((from, steps)) = next.pop_front() {
            for side in Direction::ALL {
                let to = beside(from, side);
                let found = self.peek(to)?;
                if found.tagged("logs") {
                    return Ok(());
                }
                if steps + 1 < LEAF_RANGE && found.tagged("leaves") && seen.insert(to) {
                    next.push_back((to, steps + 1));
                }
            }
        }
        self.drops.push((at, state.id()));
        let left = self.emptied(state)?;
        self.set(at, left)
    }

    /// At most four other plants of a kind stand around this one.
    fn has_room(&self, at: Position, key: &str) -> Result<bool, BuildError> {
        let mut count = 0;
        for x in -4..=4 {
            for y in -1..=1 {
                for z in -4..=4 {
                    count += u8::from(self.peek(offset(at, [x, y, z]))?.key() == key);
                }
            }
        }
        Ok(count <= 4)
    }

    /// The block beside `at` can carry a vine.
    fn carries(&self, at: Position, side: Direction) -> Result<bool, BuildError> {
        Ok(self.peek(beside(at, side))?.holds_vine(side.opposite()))
    }

    fn hangs(state: State<'_>) -> bool {
        Direction::HORIZONTAL
            .iter()
            .any(|side| state.property(side.name()) == Some("true"))
    }

    fn vine(&mut self, at: Position, state: State<'a>) -> Result<(), BuildError> {
        if !self.climate.vines || self.roll(4) != 0 {
            return Ok(());
        }
        let on = |side: Direction| state.property(side.name()) == Some("true");
        let side = Direction::ALL[self.roll(6) as usize];
        if side.horizontal() && !on(side) {
            if !self.has_room(at, "minecraft:vine")? {
                return Ok(());
            }
            let next = beside(at, side);
            if !self.peek(next)?.is_air() {
                if self.carries(at, side)? {
                    let more = self.with(state, side.name(), "true")?;
                    self.set(at, more)?;
                }
                return Ok(());
            }
            let left = side.counter_clockwise().unwrap_or(side);
            let right = left.opposite();
            for turn in [right, left] {
                if on(turn) && self.carries(next, turn)? {
                    let vine = self.make("vine", &[(turn.name(), "true")])?;
                    return self.set(next, vine);
                }
            }
            for turn in [right, left] {
                let corner = beside(next, turn);
                // Around the corner of the block that carries this vine.
                if on(turn)
                    && self.peek(corner)?.is_air()
                    && self.peek(beside(at, turn))?.holds_vine(side)
                {
                    let vine = self.make("vine", &[(side.opposite().name(), "true")])?;
                    return self.set(corner, vine);
                }
            }
            if self.chance(0.05) && self.carries(next, Direction::Up)? {
                let vine = self.make("vine", &[("up", "true")])?;
                self.set(next, vine)?;
            }
            return Ok(());
        }
        let above = beside(at, Direction::Up);
        if side == Direction::Up && at.y < self.reads.bounds.max.y {
            if self.carries(at, Direction::Up)? {
                let more = self.with(state, "up", "true")?;
                return self.set(at, more);
            }
            if self.peek(above)?.is_air() {
                if !self.has_room(at, "minecraft:vine")? {
                    return Ok(());
                }
                let mut next = state;
                for side in Direction::HORIZONTAL {
                    if self.roll(2) == 0 || !self.carries(above, side)? {
                        let less = self.with(next, side.name(), "false")?;
                        next = self.reads.catalog.state(less)?;
                    }
                }
                if Self::hangs(next) {
                    self.set(above, next.id())?;
                }
                return Ok(());
            }
        }
        if at.y > self.reads.bounds.min.y {
            let below = beside(at, Direction::Down);
            let old = self.peek(below)?;
            if !old.is_air() && short(old) != "vine" {
                return Ok(());
            }
            let start = if old.is_air() {
                self.make("vine", &[])?
            } else {
                old.id()
            };
            let mut next = self.reads.catalog.state(start)?;
            for side in Direction::HORIZONTAL {
                if self.roll(2) == 0 && on(side) {
                    let more = self.with(next, side.name(), "true")?;
                    next = self.reads.catalog.state(more)?;
                }
            }
            if next.id() != start && Self::hangs(next) {
                self.set(below, next.id())?;
            }
        }
        Ok(())
    }

    /// The tip of a plant that grows in one line.
    fn head(&mut self, at: Position, state: State<'a>) -> Result<(), BuildError> {
        let key = short(state);
        let (share, side) = match key {
            "kelp" => (0.14, Direction::Up),
            "twisting_vines" => (0.1, Direction::Up),
            _ => (0.1, Direction::Down),
        };
        let age = Self::age(state);
        if age >= 25 || !self.chance(share) {
            return Ok(());
        }
        let next = beside(at, side);
        let free = self.peek(next)?;
        if !(if key == "kelp" {
            short(free) == "water"
        } else {
            free.is_air()
        }) {
            return Ok(());
        }
        let age = (age + 1).to_string();
        let tip = if key == "cave_vines" {
            let berries = if self.chance(0.11) { "true" } else { "false" };
            self.make(key, &[("age", &age), ("berries", berries)])?
        } else {
            self.make(key, &[("age", &age)])?
        };
        self.set(next, tip)
    }

    fn bamboo(&mut self, at: Position, state: State<'a>) -> Result<(), BuildError> {
        let above = beside(at, Direction::Up);
        if self.roll(3) != 0 || !self.peek(above)?.is_air() || !self.bright(above, 9, 0)? {
            return Ok(());
        }
        if short(state) == "bamboo_sapling" {
            let stalk = self.make("bamboo", &[("leaves", "small")])?;
            return self.set(above, stalk);
        }
        let mut height = 1;
        while height < 16 && short(self.peek(offset(at, [0, -height, 0]))?) == "bamboo" {
            height += 1;
        }
        if state.property("stage") != Some("0") || height >= 16 {
            return Ok(());
        }
        let below = self.peek(offset(at, [0, -1, 0]))?;
        let lower = self.peek(offset(at, [0, -2, 0]))?;
        let leafy =
            |state: State<'_>| short(state) == "bamboo" && state.property("leaves") != Some("none");
        let leaves = if !leafy(below) {
            "small"
        } else {
            if short(lower) == "bamboo" {
                let small = self.with(below, "leaves", "small")?;
                self.set(offset(at, [0, -1, 0]), small)?;
                let bare = self.with(lower, "leaves", "none")?;
                self.set(offset(at, [0, -2, 0]), bare)?;
            }
            "large"
        };
        let thick = Self::age(state) == 1 || short(lower) == "bamboo";
        let done = (height >= 11 && self.chance(0.25)) || height == 15;
        let stalk = self.make(
            "bamboo",
            &[
                ("age", if thick { "1" } else { "0" }),
                ("leaves", leaves),
                ("stage", if done { "1" } else { "0" }),
            ],
        )?;
        self.set(above, stalk)
    }

    fn mushroom(&mut self, at: Position, state: State<'a>) -> Result<(), BuildError> {
        if self.roll(25) != 0 || !self.has_room(at, state.key())? {
            return Ok(());
        }
        let mut from = at;
        let mut to = self.near(at);
        for _ in 0..4 {
            if self.can_sprout(to, state)? {
                from = to;
            }
            to = self.near(from);
        }
        if self.can_sprout(to, state)? {
            self.set(to, state.id())?;
        }
        Ok(())
    }

    fn near(&mut self, at: Position) -> Position {
        let x = self.roll(3) as i32 - 1;
        let y = self.roll(2) as i32 - self.roll(2) as i32;
        let z = self.roll(3) as i32 - 1;
        offset(at, [x, y, z])
    }

    fn can_sprout(&mut self, at: Position, state: State<'_>) -> Result<bool, BuildError> {
        if !self.reads.bounds.contains(at)
            || !self.peek(at)?.is_air()
            || !vanilla::survives(&mut self.reads, at, state.id())?
        {
            return Ok(false);
        }
        let ground = self.peek(beside(at, Direction::Down))?;
        if ground.tagged("overrides_mushroom_light_requirement") {
            return Ok(true);
        }
        let [sky, block] = self.around.light(at).ok_or(BuildError::Missing(at))?;
        Ok(sky.max(block) < 13)
    }

    fn amethyst(&mut self, at: Position) -> Result<(), BuildError> {
        if self.roll(5) != 0 {
            return Ok(());
        }
        let side = Direction::ALL[self.roll(6) as usize];
        let bud = beside(at, side);
        let old = self.peek(bud)?;
        let turned = old.property("facing") == Some(side.name());
        let key = match short(old) {
            "small_amethyst_bud" if turned => "medium_amethyst_bud",
            "medium_amethyst_bud" if turned => "large_amethyst_bud",
            "large_amethyst_bud" if turned => "amethyst_cluster",
            "water" if old.property("level") == Some("0") => "small_amethyst_bud",
            _ if old.is_air() => "small_amethyst_bud",
            _ => return Ok(()),
        };
        let wet = if Self::water(old) == Some(0) {
            "true"
        } else {
            "false"
        };
        let next = self.make(key, &[("facing", side.name()), ("waterlogged", wet)])?;
        self.set(bud, next)
    }

    fn eyeblossom(&mut self, at: Position, state: State<'a>) -> Result<(), BuildError> {
        let key = short(state);
        let open = key.ends_with("open_eyeblossom");
        let Some(wanted) = self.climate.eyeblossoms.filter(|wanted| *wanted != open) else {
            return Ok(());
        };
        let next = if wanted {
            key.replace("closed", "open")
        } else {
            key.replace("open", "closed")
        };
        let next = self.make(&next, &[])?;
        self.sounds.push((
            if wanted {
                "minecraft:block.eyeblossom.open_long"
            } else {
                "minecraft:block.eyeblossom.close_long"
            },
            at,
        ));
        self.set(at, next)
    }

    fn copper(&mut self, at: Position, state: State<'a>) -> Result<(), BuildError> {
        let (Some(stage), Some(next)) = (rust(state.key()), rusted(state.key())) else {
            return Ok(());
        };
        if !state.changes_by_itself() || !self.chance(0.056_888_89) {
            return Ok(());
        }
        let (mut same, mut older) = (0_u8, 0_u8);
        for x in -RUST_RANGE..=RUST_RANGE {
            for y in -(RUST_RANGE - x.abs())..=RUST_RANGE - x.abs() {
                let left = RUST_RANGE - x.abs() - y.abs();
                for z in -left..=left {
                    if (x, y, z) == (0, 0, 0) {
                        continue;
                    }
                    let found = self.peek(offset(at, [x, y, z]))?;
                    match rust(found.key()) {
                        Some(other) if other < stage => return Ok(()),
                        Some(other) if other > stage => older += 1,
                        Some(_) => same += 1,
                        None => {}
                    }
                }
            }
        }
        let share = f32::from(older + 1) / f32::from(older + same + 1);
        if !self.chance(share * share * if stage == 0 { 0.75 } else { 1.0 }) {
            return Ok(());
        }
        let as_next = |state: State<'_>| {
            let properties = state
                .properties()
                .map(|(name, value)| (name.to_owned(), value.to_owned()))
                .collect();
            self.reads.catalog.resolve(&next, &properties)
        };
        let new = as_next(state)?;
        let door = state.key().ends_with("_copper_door") || state.key() == "minecraft:copper_door";
        let above = beside(at, Direction::Up);
        let upper = self.peek(above)?;
        let upper = if door && upper.key() == state.key() {
            Some(as_next(upper)?)
        } else {
            None
        };
        // Both halves of a chest rust together.
        let other = if state.key().ends_with("copper_chest") {
            super::vanilla::chest_side(state).map(|side| beside(at, side))
        } else {
            None
        };
        let other = match other {
            Some(place) => {
                let half = self.peek(place)?;
                (half.key() == state.key())
                    .then(|| Ok::<_, BuildError>((place, as_next(half)?)))
                    .transpose()?
            }
            None => None,
        };
        self.set(at, new)?;
        if let Some(upper) = upper {
            self.set(above, upper)?;
        }
        if let Some((place, half)) = other {
            self.set(place, half)?;
        }
        Ok(())
    }

    fn chorus(&mut self, at: Position, state: State<'a>) -> Result<(), BuildError> {
        let above = beside(at, Direction::Up);
        let age = Self::age(state);
        if !self.peek(above)?.is_air() || above.y > self.reads.bounds.max.y || age >= 5 {
            return Ok(());
        }
        let (mut up, mut grounded) = (false, false);
        let below = self.peek(offset(at, [0, -1, 0]))?;
        if below.tagged("supports_chorus_flower") {
            up = true;
        } else if short(below) == "chorus_plant" {
            let mut height = 1;
            for depth in 0..4 {
                let lower = self.peek(offset(at, [0, -(height + 1), 0]))?;
                if short(lower) != "chorus_plant" {
                    grounded = lower.tagged("supports_chorus_flower");
                    break;
                }
                height = depth + 2;
            }
            up = height < 2 || height <= self.roll(if grounded { 5 } else { 4 }) as i32;
        } else if below.is_air() {
            up = true;
        }
        if up && self.lonely(above, None)? && self.peek(offset(at, [0, 2, 0]))?.is_air() {
            self.chorus_stem(at)?;
            return self.chorus_flower(above, age);
        }
        if age < 4 {
            let mut tries = self.roll(4);
            if grounded {
                tries += 1;
            }
            let mut grew = false;
            for _ in 0..tries {
                let side = Direction::HORIZONTAL[self.roll(4) as usize];
                let next = beside(at, side);
                if self.peek(next)?.is_air()
                    && self.peek(beside(next, Direction::Down))?.is_air()
                    && self.lonely(next, Some(side.opposite()))?
                {
                    self.chorus_flower(next, age + 1)?;
                    grew = true;
                }
            }
            if grew {
                return self.chorus_stem(at);
            }
        }
        let dead = self.make("chorus_flower", &[("age", "5")])?;
        self.events.push((1034, at));
        self.set(at, dead)
    }

    fn chorus_flower(&mut self, at: Position, age: u8) -> Result<(), BuildError> {
        let flower = self.make("chorus_flower", &[("age", &age.to_string())])?;
        self.events.push((1033, at));
        self.set(at, flower)
    }

    fn chorus_stem(&mut self, at: Position) -> Result<(), BuildError> {
        let mut sides = Vec::new();
        for side in Direction::ALL {
            let next = self.peek(beside(at, side))?;
            if matches!(short(next), "chorus_plant" | "chorus_flower")
                || (side == Direction::Down && next.tagged("supports_chorus_plant"))
            {
                sides.push((side.name(), "true"));
            }
        }
        let stem = self.make("chorus_plant", &sides)?;
        self.set(at, stem)
    }

    fn lonely(&self, at: Position, except: Option<Direction>) -> Result<bool, BuildError> {
        for side in Direction::HORIZONTAL {
            if Some(side) != except && !self.peek(beside(at, side))?.is_air() {
                return Ok(false);
            }
        }
        Ok(true)
    }

    fn dripstone(&mut self, at: Position, state: State<'a>) -> Result<(), BuildError> {
        const WATER: f32 = 0.175_781_25;
        const LAVA: f32 = 0.058_593_75;
        let up = |steps| offset(at, [0, steps, 0]);
        let dripstone = |state: State<'_>| short(state) == "pointed_dripstone";
        let root = self.peek(up(1))?;
        if state.property("vertical_direction") != Some("down") || dripstone(root) {
            return Ok(());
        }
        let source = self.peek(up(2))?;
        let mud = short(root) == "mud" && !self.climate.evaporates;
        let water = mud || Self::water(source) == Some(0);
        let lava = !water && short(source) == "lava" && source.property("level") == Some("0");
        if (water && self.chance(WATER)) || (lava && self.chance(LAVA)) {
            self.drip(at, water, mud)?;
        }
        if !self.chance(0.011_377_778)
            || short(root) != "dripstone_block"
            || short(source) != "water"
            || source.property("level") != Some("0")
        {
            return Ok(());
        }
        let Some(tip) = self.drip_tip(at, 7)? else {
            return Ok(());
        };
        if self.peek(tip)?.property("waterlogged") == Some("true")
            || !self.can_lengthen(tip, Direction::Down)?
        {
            return Ok(());
        }
        if self.roll(2) == 0 {
            return self.lengthen(tip, Direction::Down);
        }
        for depth in 1..=10 {
            let place = offset(tip, [0, -depth, 0]);
            let found = self.peek(place)?;
            if found.has_fluid() {
                return Ok(());
            }
            if self.free_tip(found, "up") && self.can_lengthen(place, Direction::Up)? {
                return self.lengthen(place, Direction::Up);
            }
            let ground = beside(place, Direction::Down);
            let below = self.peek(ground)?;
            if found.is_air()
                && Self::water(below).is_none()
                && (below.sturdy(Direction::Up)
                    || (dripstone(below) && below.property("vertical_direction") == Some("up")))
            {
                return self.lengthen(ground, Direction::Up);
            }
            if !Self::lets_drops_through(found) {
                return Ok(());
            }
        }
        Ok(())
    }

    fn lets_drops_through(state: State<'_>) -> bool {
        state.is_air()
            || (!state.has_fluid()
                && state
                    .collision()
                    .is_ok_and(|boxes: &[Aabb]| boxes.is_empty()))
    }

    /// The end of a stalactite, if it is a tip that has not met another one.
    fn drip_tip(&self, at: Position, most: i32) -> Result<Option<Position>, BuildError> {
        for depth in 0..most {
            let place = offset(at, [0, -depth, 0]);
            let state = self.peek(place)?;
            if short(state) != "pointed_dripstone" {
                return Ok(None);
            }
            if self.free_tip(state, "down") {
                return Ok(Some(place));
            }
        }
        Ok(None)
    }

    fn free_tip(&self, state: State<'_>, points: &str) -> bool {
        short(state) == "pointed_dripstone"
            && state.property("vertical_direction") == Some(points)
            && state.property("thickness") == Some("tip")
    }

    fn can_lengthen(&self, tip: Position, side: Direction) -> Result<bool, BuildError> {
        let next = self.peek(beside(tip, side))?;
        Ok(!next.has_fluid() && (next.is_air() || self.free_tip(next, side.opposite().name())))
    }

    fn lengthen(&mut self, tip: Position, side: Direction) -> Result<(), BuildError> {
        let place = beside(tip, side);
        let next = self.peek(place)?;
        if self.free_tip(next, side.opposite().name()) {
            let met = self.with(next, "thickness", "tip_merge")?;
            self.set(place, met)?;
            let here = self.peek(tip)?;
            if self.free_tip(here, side.name()) {
                let met = self.with(here, "thickness", "tip_merge")?;
                self.set(tip, met)?;
            }
            return Ok(());
        }
        let wet = match short(next) {
            "water" => "true",
            _ if next.is_air() => "false",
            _ => return Ok(()),
        };
        let new = self.make(
            "pointed_dripstone",
            &[
                ("vertical_direction", side.name()),
                ("thickness", "tip"),
                ("waterlogged", wet),
            ],
        )?;
        self.set(place, new)
    }

    /// A drop falls: it dries mud or fills a cauldron.
    fn drip(&mut self, at: Position, water: bool, mud: bool) -> Result<(), BuildError> {
        let Some(tip) = self.drip_tip(at, 11)? else {
            return Ok(());
        };
        if mud {
            let clay = self.make("clay", &[])?;
            self.events.push((1504, tip));
            return self.set(offset(at, [0, 1, 0]), clay);
        }
        for depth in 1..=11 {
            let place = offset(tip, [0, -depth, 0]);
            let found = self.peek(place)?;
            let next = match short(found) {
                "cauldron" if water => self.make("water_cauldron", &[("level", "1")])?,
                "cauldron" => self.make("lava_cauldron", &[])?,
                "water_cauldron" if water => match found.property("level") {
                    Some("1") => self.with(found, "level", "2")?,
                    Some("2") => self.with(found, "level", "3")?,
                    _ => return Ok(()),
                },
                _ if Self::lets_drops_through(found) => continue,
                _ => return Ok(()),
            };
            self.events.push((1504, tip));
            self.events.push((if water { 1047 } else { 1046 }, place));
            return self.set(place, next);
        }
        Ok(())
    }

    fn fuel(&self, at: Position) -> Result<u8, BuildError> {
        let mut most = 0;
        for side in Direction::ALL {
            most = most.max(odds(self.peek(beside(at, side))?)[0]);
        }
        Ok(most)
    }

    fn light_fire(&mut self, at: Position, age: u8) -> Result<(), BuildError> {
        if !self.reads.bounds.contains(at) {
            return Ok(());
        }
        let Some(fire) = fire_state(&mut self.reads, at)? else {
            return self.set(at, self.reads.catalog.air());
        };
        let fire = self.reads.catalog.state(fire)?;
        let fire = if fire.is_fire() {
            self.with(fire, "age", &age.to_string())?
        } else {
            fire.id()
        };
        self.set(at, fire)
    }

    fn lava(&mut self, at: Position) -> Result<(), BuildError> {
        if !self.climate.fire_spreads {
            return Ok(());
        }
        let climbs = self.roll(3);
        let mut place = at;
        for _ in 0..climbs {
            place = offset(place, [self.roll(3) as i32 - 1, 1, self.roll(3) as i32 - 1]);
            let found = self.peek(place)?;
            if found.is_air() {
                for side in Direction::ALL {
                    if odds(self.peek(beside(place, side))?)[2] != 0 {
                        return self.light_fire(place, 0);
                    }
                }
            } else if found.solid() {
                return Ok(());
            }
        }
        if climbs == 0 {
            for _ in 0..3 {
                let ground = offset(at, [self.roll(3) as i32 - 1, 0, self.roll(3) as i32 - 1]);
                let above = beside(ground, Direction::Up);
                if self.peek(above)?.is_air() && odds(self.peek(ground)?)[2] != 0 {
                    self.light_fire(above, 0)?;
                }
            }
        }
        Ok(())
    }

    fn rain_near(&self, at: Position) -> bool {
        self.around.rain(at)
            || Direction::HORIZONTAL
                .iter()
                .any(|side| self.around.rain(beside(at, *side)))
    }

    fn fire(&mut self, at: Position) -> Result<(), BuildError> {
        let state = self.reads.get(at)?;
        if !state.is_fire() || !self.climate.fire_spreads {
            return Ok(());
        }
        let air = self.reads.catalog.air();
        let below = self.reads.get(beside(at, Direction::Down))?;
        let floor = below.sturdy(Direction::Up);
        if !floor && self.fuel(at)? == 0 {
            return self.set(at, air);
        }
        let eternal = matches!(short(below), "netherrack" | "magma_block")
            || (self.climate.end && short(below) == "bedrock");
        let mut age = Self::age(state);
        if !eternal && self.rain_near(at) && self.chance(0.2 + f32::from(age) * 0.03) {
            return self.set(at, air);
        }
        let older = (age + (self.roll(3) / 2) as u8).min(15);
        if older != age {
            let next = self.with(state, "age", &older.to_string())?;
            // Neighbours do not care about the age.
            self.reads.set(at, next)?;
        }
        if !eternal {
            if self.fuel(at)? == 0 {
                if !floor || age > 3 {
                    self.set(at, air)?;
                }
                return Ok(());
            }
            if age == 15 && self.roll(4) == 0 && odds(below)[0] == 0 {
                return self.set(at, air);
            }
        }
        age = older;
        let damp = if self.climate.damp { 50 } else { 0 };
        for side in [
            Direction::East,
            Direction::West,
            Direction::Down,
            Direction::Up,
            Direction::North,
            Direction::South,
        ] {
            let range = if side.horizontal() { 300 } else { 250 };
            self.burn(beside(at, side), range - damp, age)?;
        }
        for x in -1..=1 {
            for z in -1..=1 {
                for y in -1..=4_i32 {
                    if (x, y, z) == (0, 0, 0) {
                        continue;
                    }
                    let place = offset(at, [x, y, z]);
                    if !self.peek(place)?.is_air() {
                        continue;
                    }
                    let fuel = u32::from(self.fuel(place)?);
                    if fuel == 0 {
                        continue;
                    }
                    let range = 100 + 100 * (y - 1).max(0) as u32;
                    let mut share = (fuel + 40 + 7 * u32::from(self.climate.difficulty))
                        / (u32::from(age) + 30);
                    if self.climate.damp {
                        share /= 2;
                    }
                    if share > 0 && self.roll(range) <= share && !self.rain_near(place) {
                        let age = age + (self.roll(5) / 4) as u8;
                        self.light_fire(place, age.min(15))?;
                    }
                }
            }
        }
        Ok(())
    }

    /// A block beside fire may burn away or turn into fire.
    fn burn(&mut self, at: Position, range: u32, age: u8) -> Result<(), BuildError> {
        let state = self.peek(at)?;
        if self.roll(range) >= u32::from(odds(state)[1]) || !self.reads.bounds.contains(at) {
            return Ok(());
        }
        if self.roll(u32::from(age) + 10) < 5 && !self.around.rain(at) {
            let age = age + (self.roll(5) / 4) as u8;
            self.light_fire(at, age.min(15))?;
        } else {
            self.set(at, self.reads.catalog.air())?;
        }
        if short(state) == "tnt" {
            self.primed.push(at);
        }
        Ok(())
    }

    fn weather(&mut self, top: Position, weather: Weather) -> Result<(), BuildError> {
        let ground = beside(top, Direction::Down);
        let below = self.peek(ground)?;
        if weather.cold && short(below) == "water" && below.property("level") == Some("0") {
            let mut surrounded = true;
            for side in Direction::HORIZONTAL {
                surrounded &= Self::water(self.peek(beside(ground, side))?).is_some();
            }
            if !surrounded && !self.lamplit(ground, 10)? {
                let ice = self.make("ice", &[])?;
                return self.set(ground, ice);
            }
        }
        if !weather.raining || !weather.wet {
            return Ok(());
        }
        if weather.cold && weather.snow_layers > 0 {
            let old = self.peek(top)?;
            let layers = old
                .property("layers")
                .filter(|_| short(old) == "snow")
                .and_then(|layers| layers.parse::<u8>().ok());
            if (old.is_air() || layers.is_some())
                && layers.unwrap_or(0) < weather.snow_layers.min(8)
                && self.reads.bounds.contains(top)
            {
                let layers = (layers.unwrap_or(0) + 1).to_string();
                let snow = self.make("snow", &[("layers", &layers)])?;
                if vanilla::survives(&mut self.reads, top, snow)? && !self.lamplit(top, 10)? {
                    self.set(top, snow)?;
                }
            }
        }
        let (kind, share) = if weather.cold {
            ("powder_snow_cauldron", 0.1)
        } else {
            ("water_cauldron", 0.05)
        };
        let key = short(below);
        if (key == "cauldron" || key == kind) && self.chance(share) {
            let level = match below.property("level") {
                None => "1",
                Some("1") => "2",
                Some("2") => "3",
                _ => return Ok(()),
            };
            let next = self.make(kind, &[("level", level)])?;
            self.set(ground, next)?;
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::{cell::RefCell, sync::OnceLock};

    fn catalog() -> &'static Catalog {
        static CATALOG: OnceLock<Catalog> = OnceLock::new();
        CATALOG.get_or_init(|| Catalog::embedded().unwrap())
    }

    /// A small world of named blocks with noon or lamp light everywhere.
    struct Field {
        blocks: RefCell<BTreeMap<Position, StateId>>,
        light: [u8; 2],
        rain: bool,
        seed: u64,
        climate: Climate,
    }

    impl Surroundings for Field {
        fn light(&self, _: Position) -> Option<[u8; 2]> {
            Some(self.light)
        }
        fn rain(&self, _: Position) -> bool {
            self.rain
        }
    }

    fn id(text: &str) -> StateId {
        let (key, rest) = text.split_once('[').unwrap_or((text, ""));
        let properties = rest
            .trim_end_matches(']')
            .split(',')
            .filter_map(|part| part.split_once('='))
            .map(|(name, value)| (name.to_owned(), value.to_owned()))
            .collect();
        catalog()
            .resolve(&format!("minecraft:{key}"), &properties)
            .unwrap()
    }

    fn at(x: i32, y: i32, z: i32) -> Position {
        Position::new(x, y, z)
    }

    impl Field {
        fn new(blocks: &[(Position, &str)]) -> Self {
            Self {
                blocks: RefCell::new(blocks.iter().map(|(at, name)| (*at, id(name))).collect()),
                light: [15, 0],
                rain: false,
                seed: 7,
                climate: Climate {
                    sky: true,
                    vines: true,
                    fire_spreads: true,
                    difficulty: 2,
                    ..Climate::default()
                },
            }
        }

        fn key(&self, place: Position) -> String {
            let id = self.blocks.borrow().get(&place).copied();
            let state = catalog().state(id.unwrap_or(catalog().air())).unwrap();
            state.key().trim_start_matches("minecraft:").to_owned()
        }

        fn property(&self, place: Position, name: &str) -> String {
            let id = self.blocks.borrow()[&place];
            let state = catalog().state(id).unwrap();
            state.property(name).unwrap().to_owned()
        }

        fn run(&mut self, place: Position, weather: Option<Weather>) -> Outcome {
            let mut seed = self.seed;
            let mut dice = |below: u32| {
                seed = seed.wrapping_mul(6_364_136_223_846_793_005).wrapping_add(1);
                ((seed >> 33) % u64::from(below)) as u32
            };
            let view = |at: Position| {
                let known = self.blocks.borrow().get(&at).copied();
                Some(known.unwrap_or(catalog().air()))
            };
            let (climate, bounds) = (self.climate, Bounds::default());
            let fire = catalog().state(view(place).unwrap()).unwrap().is_fire();
            let outcome = match weather {
                Some(weather) => {
                    catalog().plan_weather(&view, self, weather, bounds, place, &mut dice)
                }
                None if fire => {
                    catalog().plan_fire_tick(&view, self, climate, bounds, place, &mut dice)
                }
                None => catalog().plan_random_tick(&view, self, climate, bounds, place, &mut dice),
            }
            .unwrap();
            for change in outcome.plan.changes() {
                self.blocks
                    .borrow_mut()
                    .insert(change.position, change.replacement);
            }
            self.seed = seed;
            outcome
        }

        fn many(&mut self, place: Position, times: usize) -> Vec<Outcome> {
            (0..times).map(|_| self.run(place, None)).collect()
        }
    }

    #[test]
    fn copper_has_four_stages_of_every_kind() {
        for kind in RUSTING {
            let mut key = format!("minecraft:{kind}");
            for stage in 0..3 {
                assert_eq!(rust(&key), Some(stage), "{key}");
                key = rusted(&key).unwrap();
                catalog().resolve(&key, &BTreeMap::new()).unwrap();
            }
            assert_eq!(rust(&key), Some(3));
            assert_eq!(rusted(&key), None);
        }
        for clean in ["waxed_copper_block", "raw_copper_block", "copper_ore"] {
            assert_eq!(rust(clean), None, "{clean}");
        }
        let mut field = Field::new(&[
            (at(0, 0, 0), "stone"),
            (at(0, 1, 0), "copper_door[half=lower,facing=east]"),
            (at(0, 2, 0), "copper_door[half=upper,facing=east]"),
        ]);
        field.many(at(0, 1, 0), 200);
        assert_ne!(field.key(at(0, 1, 0)), "copper_door");
        assert_eq!(field.key(at(0, 1, 0)), field.key(at(0, 2, 0)));
        assert_eq!(field.property(at(0, 2, 0), "half"), "upper");
        let mut field = Field::new(&[
            (at(0, 0, 0), "copper_chest[type=left,facing=north]"),
            (at(1, 0, 0), "copper_chest[type=right,facing=north]"),
        ]);
        assert!(
            field
                .many(at(1, 0, 0), 200)
                .iter()
                .all(|out| out.plan.changes().is_empty())
        );
        field.many(at(0, 0, 0), 200);
        assert_ne!(field.key(at(0, 0, 0)), "copper_chest");
        assert_eq!(field.key(at(0, 0, 0)), field.key(at(1, 0, 0)));
        assert_eq!(field.property(at(1, 0, 0), "type"), "right");
        // A less rusted neighbour holds the others back.
        let mut field = Field::new(&[
            (at(0, 0, 0), "exposed_copper"),
            (at(3, 0, 0), "copper_block"),
        ]);
        field.many(at(0, 0, 0), 500);
        assert_eq!(field.key(at(0, 0, 0)), "exposed_copper");
    }

    #[test]
    fn grass_spreads_to_dirt_and_dies_in_the_dark() {
        let mut field = Field::new(&[(at(0, 0, 0), "grass_block"), (at(1, 0, 0), "dirt")]);
        field.many(at(0, 0, 0), 100);
        assert_eq!(field.key(at(1, 0, 0)), "grass_block");
        let mut night = Field::new(&[(at(0, 0, 0), "grass_block"), (at(1, 0, 0), "dirt")]);
        night.climate.dim = 11;
        night.many(at(0, 0, 0), 100);
        assert_eq!(night.key(at(1, 0, 0)), "dirt");
        for (cover, left) in [
            ("stone", "dirt"),
            ("water", "dirt"),
            ("stone_slab[type=bottom]", "dirt"),
            ("glass", "grass_block"),
            ("snow[layers=1]", "grass_block"),
        ] {
            let mut field = Field::new(&[(at(0, 0, 0), "grass_block"), (at(0, 1, 0), cover)]);
            field.many(at(0, 0, 0), 5);
            assert_eq!(field.key(at(0, 0, 0)), left, "{cover}");
        }
    }

    #[test]
    fn leaves_fall_without_a_log_nearby() {
        let leaf = "oak_leaves[persistent=false,distance=1]";
        let row: Vec<_> = (0..8).map(|x| (at(x, 0, 0), leaf)).collect();
        let mut field = Field::new(&row);
        field
            .blocks
            .borrow_mut()
            .insert(at(-1, 0, 0), id("oak_log"));
        // Six steps from the log still hold.
        assert!(field.run(at(5, 0, 0), None).drops.is_empty());
        assert_eq!(field.run(at(6, 0, 0), None).drops.len(), 1);
        assert_eq!(field.key(at(6, 0, 0)), "air");
        let kept = [(at(0, 0, 0), "oak_leaves[persistent=true]")];
        let mut kept = Field::new(&kept);
        assert!(kept.run(at(0, 0, 0), None).drops.is_empty());
    }

    #[test]
    fn fire_eats_wood_lights_tnt_and_goes_out() {
        let mut blocks = vec![(at(0, 0, 0), "netherrack"), (at(0, 1, 0), "fire")];
        blocks.extend((1..5).map(|x| (at(x, 1, 0), "oak_planks")));
        blocks.push((at(0, 1, 1), "tnt"));
        let mut field = Field::new(&blocks);
        let mut primed = 0;
        for _ in 0..4000 {
            let fires: Vec<_> = (-3..9)
                .flat_map(|x| (0..8).flat_map(move |y| (-3..4).map(move |z| at(x, y, z))))
                .filter(|place| field.key(*place) == "fire")
                .collect();
            for place in &fires {
                primed += field.run(*place, None).primed.len();
            }
        }
        assert_eq!(primed, 1);
        for x in 1..3 {
            assert_ne!(field.key(at(x, 1, 0)), "oak_planks", "{x}");
        }
        // On netherrack it stays even in the rain.
        let hell = [(at(0, 0, 0), "netherrack"), (at(0, 1, 0), "fire")];
        let mut field = Field::new(&hell);
        field.rain = true;
        field.many(at(0, 1, 0), 300);
        assert_eq!(field.key(at(0, 1, 0)), "fire");
        // The rule that stops fires stops everything about them.
        let mut still = Field::new(&[(at(0, 0, 0), "oak_planks"), (at(0, 1, 0), "fire")]);
        still.climate.fire_spreads = false;
        still.many(at(0, 1, 0), 300);
        assert_eq!(still.key(at(0, 1, 0)), "fire");
        assert_eq!(still.key(at(0, 0, 0)), "oak_planks");
    }

    #[test]
    fn lava_lights_what_burns_around_it() {
        let mut field = Field::new(&[(at(0, 0, 0), "lava"), (at(1, 0, 0), "oak_planks")]);
        field.many(at(0, 0, 0), 300);
        let lit = (-2..3)
            .flat_map(|x| (1..4).flat_map(move |y| (-2..3).map(move |z| at(x, y, z))))
            .any(|place| field.key(place) == "fire");
        assert!(lit);
    }

    #[test]
    fn plants_grow_by_themselves() {
        let mut vine = vec![(at(0, 5, 0), "vine[north=true]")];
        vine.extend((0..8).map(|y| (at(0, y, -1), "stone")));
        let mut field = Field::new(&vine);
        field.many(at(0, 5, 0), 400);
        assert_eq!(field.key(at(0, 4, 0)), "vine");
        assert_eq!(field.property(at(0, 4, 0), "north"), "true");
        let mut stopped = Field::new(&vine);
        stopped.climate.vines = false;
        stopped.many(at(0, 5, 0), 400);
        assert_eq!(stopped.key(at(0, 4, 0)), "air");

        let mut field = Field::new(&[(at(0, 0, 0), "dirt"), (at(0, 1, 0), "bamboo_sapling")]);
        for _ in 0..2000 {
            let top = (1..20)
                .rev()
                .find(|y| field.key(at(0, *y, 0)) != "air")
                .unwrap();
            field.run(at(0, top, 0), None);
        }
        let height = (1..20)
            .filter(|y| field.key(at(0, *y, 0)) == "bamboo")
            .count();
        assert!((12..=16).contains(&height), "{height}");
        assert_eq!(field.key(at(0, 1, 0)), "bamboo");

        let sea: Vec<_> = (1..6).map(|y| (at(0, y, 0), "water")).collect();
        let mut field = Field::new(&sea);
        for (y, block) in [(0, "stone"), (1, "kelp[age=3]")] {
            field.blocks.borrow_mut().insert(at(0, y, 0), id(block));
        }
        field.many(at(0, 1, 0), 60);
        assert_eq!(field.key(at(0, 1, 0)), "kelp_plant");
        assert_eq!(field.property(at(0, 2, 0), "age"), "4");

        let mut field = Field::new(&[(at(0, 0, 0), "end_stone"), (at(0, 1, 0), "chorus_flower")]);
        let grown = field.run(at(0, 1, 0), None);
        assert_eq!(grown.events, [(1033, at(0, 2, 0))]);
        assert_eq!(field.key(at(0, 1, 0)), "chorus_plant");
        assert_eq!(field.property(at(0, 1, 0), "up"), "true");

        let mut field = Field::new(&[(at(0, 0, 0), "budding_amethyst")]);
        field.many(at(0, 0, 0), 600);
        for side in Direction::ALL {
            assert_eq!(field.key(beside(at(0, 0, 0), side)), "amethyst_cluster");
        }
    }

    #[test]
    fn mushrooms_need_darkness_and_room() {
        let mut floor: Vec<_> = (-9..10)
            .flat_map(|x| (-9..10).map(move |z| (at(x, 0, z), "stone")))
            .collect();
        floor.push((at(0, 1, 0), "brown_mushroom"));
        let count = |field: &Field| {
            (-9..10)
                .flat_map(|x| (-9..10).map(move |z| at(x, 1, z)))
                .filter(|place| field.key(*place) == "brown_mushroom")
                .count()
        };
        let mut day = Field::new(&floor);
        day.many(at(0, 1, 0), 500);
        assert_eq!(count(&day), 1);
        let mut cave = Field::new(&floor);
        cave.light = [0, 0];
        cave.many(at(0, 1, 0), 2000);
        assert!((4..=7).contains(&count(&cave)), "{}", count(&cave));
    }

    #[test]
    fn dripstone_fills_cauldrons_and_grows() {
        let mut blocks = vec![
            (at(0, 9, 0), "water"),
            (at(0, 8, 0), "dripstone_block"),
            (
                at(0, 7, 0),
                "pointed_dripstone[vertical_direction=down,thickness=tip]",
            ),
            (at(0, 3, 0), "cauldron"),
        ];
        let mut field = Field::new(&blocks);
        field.many(at(0, 7, 0), 100);
        assert_eq!(field.key(at(0, 3, 0)), "water_cauldron");
        assert_eq!(field.property(at(0, 3, 0), "level"), "3");
        blocks[3] = (at(0, 3, 0), "stone");
        let mut field = Field::new(&blocks);
        field.many(at(0, 7, 0), 3000);
        assert_eq!(field.key(at(0, 6, 0)), "pointed_dripstone");
        assert_eq!(field.key(at(0, 4, 0)), "pointed_dripstone");
        assert_eq!(field.property(at(0, 4, 0), "vertical_direction"), "up");
    }

    #[test]
    fn frost_snow_and_rain_change_the_surface() {
        let snowfall = Weather {
            raining: true,
            wet: true,
            cold: true,
            snow_layers: 2,
        };
        let mut field = Field::new(&[(at(0, 0, 0), "stone")]);
        for _ in 0..5 {
            field.run(at(0, 1, 0), Some(snowfall));
        }
        assert_eq!(field.property(at(0, 1, 0), "layers"), "2");
        let clear = Weather {
            raining: false,
            ..snowfall
        };
        let mut lake = Field::new(&[(at(0, 0, 0), "water"), (at(1, 0, 0), "stone")]);
        lake.run(at(0, 1, 0), Some(clear));
        assert_eq!(lake.key(at(0, 0, 0)), "ice");
        // A torch keeps the water open and melts the ice again.
        lake.blocks.borrow_mut().insert(at(1, 1, 0), id("torch"));
        lake.light = [15, 13];
        lake.many(at(0, 0, 0), 3);
        assert_eq!(lake.key(at(0, 0, 0)), "water");
        lake.run(at(0, 1, 0), Some(clear));
        assert_eq!(lake.key(at(0, 0, 0)), "water");
        let rain = Weather {
            cold: false,
            ..snowfall
        };
        let mut pot = Field::new(&[(at(0, 0, 0), "cauldron")]);
        for _ in 0..200 {
            pot.run(at(0, 1, 0), Some(rain));
        }
        assert_eq!(pot.property(at(0, 0, 0), "level"), "3");
    }
}
