//! How vanilla blocks are placed, what they stand on and how they react to a
//! neighbor. Each rule is named after the vanilla class that declares it.
use super::*;
use std::{
    collections::{HashMap, HashSet},
    io::Read,
    sync::OnceLock,
};

const ASSET: &[u8] = include_bytes!("../../assets/support-26.3.zlib");
/// Changes that one edit can cause in its surroundings.
const MAX_REACTIONS: usize = 1024;

pub(super) struct Family {
    #[cfg(test)]
    key: &'static str,
    place: &'static str,
    survive: &'static str,
    shape: &'static str,
    ground: &'static str,
    instrument: &'static str,
    resistance: f32,
    sound: PlaceSound,
}

/// What everybody hears when a block is placed.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct PlaceSound {
    pub name: &'static str,
    pub volume: f32,
    pub pitch: f32,
}

struct Facts {
    states: Vec<u32>,
    blocks: Vec<Family>,
    tags: HashMap<&'static str, HashSet<&'static str>>,
}

fn facts() -> &'static Facts {
    static FACTS: OnceLock<Facts> = OnceLock::new();
    FACTS.get_or_init(|| {
        let mut bytes = Vec::new();
        flate2::read::ZlibDecoder::new(ASSET)
            .read_to_end(&mut bytes)
            .expect("embedded support data");
        let text = bytes.split_off(crate::LIGHT.len() * 4);
        let text: &'static str = Box::leak(
            String::from_utf8(text)
                .expect("embedded text")
                .into_boxed_str(),
        );
        let (blocks, tags) = text.split_once("\n\n").expect("blocks and tags");
        Facts {
            states: bytes
                .chunks_exact(4)
                .map(|value| u32::from_le_bytes([value[0], value[1], value[2], value[3]]))
                .collect(),
            blocks: blocks
                .lines()
                .map(|line| {
                    let mut words = line.split(' ');
                    let mut next = || words.next().expect("block facts");
                    let _key = next();
                    Family {
                        #[cfg(test)]
                        key: _key,
                        place: next(),
                        survive: next(),
                        shape: next(),
                        ground: next(),
                        instrument: next(),
                        resistance: next().parse().expect("explosion resistance"),
                        sound: PlaceSound {
                            name: next(),
                            volume: next().parse().expect("sound volume"),
                            pitch: next().parse().expect("sound pitch"),
                        },
                    }
                })
                .collect(),
            tags: tags
                .lines()
                .map(|line| {
                    let mut words = line.split_whitespace();
                    (words.next().expect("tag name"), words.collect())
                })
                .collect(),
        }
    })
}

/// Whether the embedded facts describe the same blocks as the catalog.
#[cfg(test)]
fn matches_catalog(catalog: &Catalog) -> bool {
    (0..catalog.state_count() as u32).all(|id| {
        catalog
            .state(StateId(id))
            .is_ok_and(|state| state.family().key == short(state))
    })
}

#[cfg(test)]
#[test]
fn support_facts_describe_the_blocks_of_the_catalog() {
    assert!(matches_catalog(&Catalog::embedded().unwrap()));
}

fn short(state: State<'_>) -> &str {
    state.key().trim_start_matches("minecraft:")
}

fn flag(value: bool) -> &'static str {
    if value { "true" } else { "false" }
}

impl State<'_> {
    fn family(self) -> &'static Family {
        &facts().blocks[self.block_index()]
    }
    fn fact(self, bit: usize) -> bool {
        facts().states[self.id().0 as usize] >> bit & 1 != 0
    }
    /// The whole face can hold something.
    pub fn sturdy(self, side: Direction) -> bool {
        self.fact(side as usize)
    }
    /// The middle of the face can hold something.
    pub fn sturdy_center(self, side: Direction) -> bool {
        !(side == Direction::Down && self.tagged("unstable_bottom_center"))
            && self.fact(6 + side as usize)
    }
    /// The rim of the face can hold something.
    fn sturdy_rim(self, side: Direction) -> bool {
        self.fact(12 + side as usize)
    }
    fn face_full(self, side: Direction) -> bool {
        self.fact(18 + side as usize)
    }
    pub(super) fn covers_top(self) -> bool {
        self.face_full(Direction::Up)
    }
    /// Whether frames and paintings hold on to it.
    pub fn solid(self) -> bool {
        self.fact(24)
    }
    pub fn solid_render(self) -> bool {
        self.fact(25)
    }
    /// How much of an explosion the block takes away.
    pub fn blast_resistance(self) -> f32 {
        self.family().resistance
    }
    pub fn place_sound(self) -> PlaceSound {
        self.family().sound
    }
    /// Whether a vanilla block tag, without its namespace, has this block.
    /// Only the tags of the embedded facts are known.
    pub fn tagged(self, tag: &str) -> bool {
        facts()
            .tags
            .get(tag)
            .is_some_and(|blocks| blocks.contains(short(self)))
    }
    fn is_on(self, name: &str) -> bool {
        self.property(name) == Some("true")
    }
    fn side(self, name: &str) -> Option<Direction> {
        self.property(name).and_then(Direction::parse)
    }
    fn count(self, name: &str) -> u8 {
        self.property(name)
            .and_then(|value| value.parse().ok())
            .unwrap_or(0)
    }
    /// Water in this cell: whether it is a source.
    pub fn water(self) -> Option<bool> {
        match short(self) {
            "water" => Some(self.property("level") == Some("0")),
            "kelp" | "kelp_plant" | "seagrass" | "tall_seagrass" | "bubble_column" => Some(true),
            _ => self.is_on("waterlogged").then_some(true),
        }
    }
    /// A source, or a column of falling water.
    fn full_water(self) -> bool {
        self.water() == Some(true) || (self.water().is_some() && self.count("level") >= 8)
    }
    /// The attachment rule of vines, lichen and moss.
    pub(super) fn holds_vine(self, side: Direction) -> bool {
        self.sturdy(side) || self.face_full(side)
    }
}

fn clockwise(side: Direction) -> Direction {
    side.counter_clockwise().map_or(side, Direction::opposite)
}

fn counter_clockwise(side: Direction) -> Direction {
    side.counter_clockwise().unwrap_or(side)
}

fn step(at: Position, side: Direction) -> Result<Position, BuildError> {
    at.relative(side).ok_or(BuildError::OutOfBounds)
}

/// A click that was resolved to the cell which it changes.
pub(super) struct Context {
    pub at: Position,
    /// The clicked block itself gives way.
    pub replacing: bool,
    pub face: Direction,
    /// The hit, measured from the changed cell.
    pub hit: [f64; 3],
    pub look: [f32; 2],
    pub secondary: bool,
    pub item: u32,
    /// Stands in for the random source of the world.
    pub roll: u32,
}

impl Context {
    fn horizontal(&self) -> Direction {
        facing(self.look[0])
    }

    /// The sixteen directions of signs, banners and heads.
    fn segment(&self, turn: f32) -> String {
        (((f64::from(self.look[0] + turn) * 16.0 / 360.0 + 0.5).floor() as i64).rem_euclid(16))
            .to_string()
    }

    fn nearest(&self) -> [Direction; 6] {
        let pitch = f64::from(self.look[1]).to_radians();
        let yaw = f64::from(-self.look[0]).to_radians();
        let x = if yaw.sin() > 0.0 {
            Direction::East
        } else {
            Direction::West
        };
        let y = if pitch.sin() < 0.0 {
            Direction::Up
        } else {
            Direction::Down
        };
        let z = if yaw.cos() > 0.0 {
            Direction::South
        } else {
            Direction::North
        };
        let (wide, high, deep) = (yaw.sin().abs(), pitch.sin().abs(), yaw.cos().abs());
        let (across, along) = (wide * pitch.cos(), deep * pitch.cos());
        let [a, b, c] = if wide > deep {
            if high > across {
                [y, x, z]
            } else if along > high {
                [x, z, y]
            } else {
                [x, y, z]
            }
        } else if high > along {
            [y, z, x]
        } else if across > high {
            [z, x, y]
        } else {
            [z, y, x]
        };
        [a, b, c, c.opposite(), b.opposite(), a.opposite()]
    }

    /// The sides that a block can lean on, the clicked one first.
    fn looking(&self) -> Vec<Direction> {
        let nearest = self.nearest();
        if self.replacing {
            return nearest.into();
        }
        let first = self.face.opposite();
        std::iter::once(first)
            .chain(nearest.into_iter().filter(|side| *side != first))
            .collect()
    }

    fn upper_half(&self) -> bool {
        self.face == Direction::Down || (self.face != Direction::Up && self.hit[1] > 0.5)
    }
}

pub(super) fn facing(yaw: f32) -> Direction {
    match ((f64::from(yaw) / 90.0 + 0.5).floor() as i64).rem_euclid(4) {
        0 => Direction::South,
        1 => Direction::West,
        2 => Direction::North,
        _ => Direction::East,
    }
}

/// Whether a click with this item replaces the block instead of leaning on it.
pub(super) fn gives_way(state: State<'_>, ctx: &Context) -> bool {
    let same = state.item() == ctx.item;
    let common = state.replaceable() && !same;
    match state.family().place {
        "Candle" => !ctx.secondary && same && state.count("candles") < 4,
        "SeaPickle" => (!ctx.secondary && same && state.count("pickles") < 4) || common,
        "TurtleEgg" => (!ctx.secondary && same && state.count("eggs") < 4) || common,
        "FlowerBed" => (!ctx.secondary && same && state.count("flower_amount") < 4) || common,
        "LeafLitter" => (!ctx.secondary && same && state.count("segment_amount") < 4) || common,
        "Multiface" => !same || Direction::ALL.iter().any(|side| !state.is_on(side.name())),
        "Vine" if same => {
            Direction::ALL
                .iter()
                .filter(|side| state.is_on(side.name()))
                .count()
                < 5
        }
        "Scaffolding" => same,
        "PitcherCrop" => false,
        "Slab" => {
            if !same || state.property("type") == Some("double") {
                return false;
            }
            if !ctx.replacing {
                return true;
            }
            let above = ctx.hit[1] > 0.5;
            if state.property("type") == Some("bottom") {
                ctx.face == Direction::Up || (ctx.face.horizontal() && above)
            } else {
                ctx.face == Direction::Down || (ctx.face.horizontal() && !above)
            }
        }
        "SnowLayer" => {
            let layers = state.count("layers");
            if same && layers < 8 {
                !ctx.replacing || ctx.face == Direction::Up
            } else {
                layers == 1
            }
        }
        _ => common,
    }
}

fn wall_variant(key: &str) -> Option<String> {
    [
        ("_hanging_sign", "_wall_hanging_sign"),
        ("_sign", "_wall_sign"),
        ("_banner", "_wall_banner"),
        ("_skull", "_wall_skull"),
        ("_head", "_wall_head"),
        ("_coral_fan", "_coral_wall_fan"),
        ("torch", "wall_torch"),
    ]
    .into_iter()
    .find_map(|(end, wall)| Some(format!("{}{wall}", key.strip_suffix(end)?)))
    .filter(|_| key != "minecraft:piston_head")
}

/// The block that an item leaves here, or `None` if it does not fit.
pub(super) fn place<V: BlockView>(
    reads: &mut Reads<'_, V>,
    ctx: &Context,
    default: StateId,
) -> Result<Option<StateId>, BuildError> {
    let block = reads.catalog.state(default)?;
    let wall = if block.family().place == "Door" {
        None
    } else {
        wall_variant(block.key())
    };
    let Some(wall) = wall else {
        let Some(id) = state_here(reads, ctx, default)? else {
            return Ok(None);
        };
        let fits = block.family().place == "Scaffolding" || survives(reads, ctx.at, id)?;
        return Ok(fits.then_some(id));
    };
    let hanging = block.key().ends_with("_hanging_sign");
    let attachment = if hanging {
        Direction::Up
    } else {
        Direction::Down
    };
    let wall = reads.catalog.resolve(&wall, &BTreeMap::new())?;
    let on_wall = state_here(reads, ctx, wall)?;
    for side in ctx.looking() {
        if side == attachment.opposite() {
            continue;
        }
        let candidate = if side == attachment {
            state_here(reads, ctx, default)?
        } else {
            on_wall
        };
        if let Some(id) = candidate
            && survives(reads, ctx.at, id)?
            && (side == attachment || !hanging || hangs_on_wall(reads, ctx.at, id)?)
        {
            return Ok(Some(id));
        }
    }
    Ok(None)
}

/// A hanging sign on a bracket needs a wall, or another such sign, beside it.
fn hangs_on_wall<V: BlockView>(
    reads: &mut Reads<'_, V>,
    at: Position,
    id: StateId,
) -> Result<bool, BuildError> {
    let facing = reads
        .catalog
        .state(id)?
        .side("facing")
        .ok_or(Error::Properties)?;
    for side in [clockwise(facing), counter_clockwise(facing)] {
        let beside = reads.get(step(at, side)?)?;
        if if beside.tagged("wall_hanging_signs") {
            beside.side("facing").map(Direction::axis) == Some(facing.axis())
        } else {
            beside.sturdy(side.opposite())
        } {
            return Ok(true);
        }
    }
    Ok(false)
}

fn state_here<V: BlockView>(
    reads: &mut Reads<'_, V>,
    ctx: &Context,
    default: StateId,
) -> Result<Option<StateId>, BuildError> {
    let catalog = reads.catalog;
    let block = catalog.state(default)?;
    let family = block.family().place;
    if family == "-" {
        return Ok(Some(default));
    }
    let at = ctx.at;
    let previous = reads.get(at)?;
    let ahead = ctx.horizontal();
    let with =
        |properties: &[(&str, &str)]| catalog.with_properties(default, properties.iter().copied());
    let turned = |side: Direction| with(&[("facing", side.name())]);
    // One more of the same in this cell.
    let stacked = |property: &str| {
        let count = (previous.count(property) + 1).min(if property == "layers" { 8 } else { 4 });
        catalog.with_properties(previous.id(), [(property, count.to_string().as_str())])
    };
    let again = previous.key() == block.key();
    let mut id = match family {
        "AbstractBed" => {
            let head = step(at, ahead)?;
            if !reads.bounds.contains(head) || !gives_way(reads.get(head)?, ctx) {
                return Ok(None);
            }
            turned(ahead)?
        }
        "AbstractFurnace" | "Beehive" | "CarvedPumpkin" | "ChiseledBookShelf"
        | "CopperGolemStatue" | "Diode" | "DriedGhast" | "EndPortalFrame" | "EnderChest"
        | "GlazedTerracotta" | "Lectern" | "Loom" | "Repeater" | "Shelf" | "Stonecutter"
        | "Vault" => turned(ahead.opposite())?,
        "CalibratedSculkSensor" | "DecoratedPot" => turned(ahead)?,
        "Campfire" => {
            let below = reads.get(step(at, Direction::Down)?)?;
            with(&[
                ("facing", ahead.name()),
                ("lit", flag(previous.water() != Some(true))),
                ("signal_fire", flag(short(below) == "hay_block")),
            ])?
        }
        "Barrel" | "Command" | "Dispenser" | "PistonBase" => turned(ctx.nearest()[0].opposite())?,
        "Observer" => turned(ctx.nearest()[0])?,
        "AmethystCluster" | "LightningRod" | "ShulkerBox" => turned(ctx.face)?,
        "EndRod" => {
            let behind = reads.get(step(at, ctx.face.opposite())?)?;
            let mirrored = behind.key() == block.key() && behind.side("facing") == Some(ctx.face);
            turned(if mirrored {
                ctx.face.opposite()
            } else {
                ctx.face
            })?
        }
        "Hopper" => turned(if ctx.face.horizontal() {
            ctx.face.opposite()
        } else {
            Direction::Down
        })?,
        "Anvil" => turned(clockwise(ahead))?,
        "RotatedPillar" | "Chain" | "InfestedRotatedPillar" | "CreakingHeart" => {
            let id = with(&[("axis", ctx.face.axis())])?;
            if family == "CreakingHeart" {
                creaking_heart(reads, at, id)?
            } else {
                id
            }
        }
        "Crafter" => {
            let front = ctx.nearest()[0].opposite();
            let top = match front {
                Direction::Down => ahead.opposite(),
                Direction::Up => ahead,
                _ => Direction::Up,
            };
            with(&[("orientation", &format!("{}_{}", front.name(), top.name()))])?
        }
        "Jigsaw" => {
            let top = if ctx.face.horizontal() {
                Direction::Up
            } else {
                ahead.opposite()
            };
            with(&[(
                "orientation",
                &format!("{}_{}", ctx.face.name(), top.name()),
            )])?
        }
        "Bell" => return bell(reads, ctx, default),
        "BigDripleaf" => {
            let below = reads.get(step(at, Direction::Down)?)?;
            let side = below
                .side("facing")
                .filter(|_| matches!(short(below), "big_dripleaf" | "big_dripleaf_stem"));
            turned(side.unwrap_or(ahead.opposite()))?
        }
        "Chest" | "CopperChest" => chest_state(reads, ctx, default)?,
        "ChorusPlant" => {
            let mut id = default;
            for side in Direction::ALL {
                let neighbor = reads.get(step(at, side)?)?;
                id = catalog
                    .with_properties(id, [(side.name(), flag(joins_chorus(neighbor, side)))])?;
            }
            id
        }
        "Cocoa" => {
            for side in ctx.looking() {
                let id = if side.horizontal() {
                    turned(side)?
                } else {
                    continue;
                };
                if survives(reads, at, id)? {
                    return Ok(Some(id));
                }
            }
            return Ok(None);
        }
        "ConcretePowder" => {
            if previous.water().is_some() || touches_water(reads, at)? {
                hardened(reads, block)?
            } else {
                default
            }
        }
        "BaseCoralWallFan" | "Ladder" | "RedstoneWallTorch" | "ShelfMushroom" | "TripWireHook"
        | "WallBanner" | "WallHangingSign" | "WallSign" | "WallSkull" | "WallTorch" => {
            if family == "Ladder" && !ctx.replacing {
                let behind = reads.get(step(at, ctx.face.opposite())?)?;
                if behind.key() == block.key() && behind.side("facing") == Some(ctx.face) {
                    return Ok(None);
                }
            }
            let mut found = None;
            for side in ctx.looking() {
                if !side.horizontal()
                    || (family == "WallHangingSign" && side.axis() == ctx.face.axis())
                {
                    continue;
                }
                let id = turned(side.opposite())?;
                let fits = match family {
                    "WallSkull" => !gives_way(reads.get(step(at, side)?)?, ctx),
                    "WallHangingSign" => hangs_on_wall(reads, at, id)?,
                    _ => survives(reads, at, id)?,
                };
                if fits {
                    found = Some(id);
                    break;
                }
            }
            match found {
                Some(id) => id,
                None => return Ok(None),
            }
        }
        "StandingSign" | "Banner" => with(&[("rotation", &ctx.segment(180.0))])?,
        "Skull" => with(&[("rotation", &ctx.segment(0.0))])?,
        "CeilingHangingSign" => {
            let above = reads.get(step(at, Direction::Up)?)?;
            let mut attached = !above.face_full(Direction::Down) || ctx.secondary;
            if above.tagged("all_hanging_signs") && !ctx.secondary {
                let axis = above.side("facing").map(Direction::axis).or_else(|| {
                    match above.property("rotation") {
                        Some("0" | "8") => Some("z"),
                        Some("4" | "12") => Some("x"),
                        _ => None,
                    }
                });
                if axis == Some(ahead.axis()) {
                    attached = false;
                }
            }
            let rotation = if attached {
                ctx.segment(180.0)
            } else {
                match ahead.opposite() {
                    Direction::South => "0",
                    Direction::West => "4",
                    Direction::North => "8",
                    _ => "12",
                }
                .into()
            };
            with(&[("attached", flag(attached)), ("rotation", &rotation)])?
        }
        "Door" => match door_state(reads, ctx, default)? {
            Some(id) => id,
            None => return Ok(None),
        },
        "DoublePlant" | "SmallDripleaf" => {
            let above = step(at, Direction::Up)?;
            if !reads.bounds.contains(above) || !gives_way(reads.get(above)?, ctx) {
                return Ok(None);
            }
            if family == "SmallDripleaf" {
                turned(ahead.opposite())?
            } else {
                default
            }
        }
        "FaceAttachedHorizontalDirectional" => {
            for side in ctx.looking() {
                let id = match side {
                    Direction::Up => with(&[("face", "ceiling"), ("facing", ahead.name())])?,
                    Direction::Down => with(&[("face", "floor"), ("facing", ahead.name())])?,
                    _ => with(&[("face", "wall"), ("facing", side.opposite().name())])?,
                };
                if survives(reads, at, id)? {
                    return Ok(Some(id));
                }
            }
            return Ok(None);
        }
        "Farmland" | "Path" => {
            if survives(reads, at, default)? {
                default
            } else {
                catalog.resolve("minecraft:dirt", &BTreeMap::new())?
            }
        }
        "Fence" | "IronBars" => fence_state(reads, at, default)?,
        "FenceGate" => {
            let id = turned(ahead)?;
            let mut walled = false;
            for side in [clockwise(ahead), counter_clockwise(ahead)] {
                walled |= reads.get(step(at, side)?)?.tagged("walls");
            }
            catalog.with_properties(id, [("in_wall", flag(walled))])?
        }
        "TripWire" => {
            let mut id = default;
            for side in Direction::HORIZONTAL {
                let neighbor = reads.get(step(at, side)?)?;
                id = catalog
                    .with_properties(id, [(side.name(), flag(joins_string(neighbor, side)))])?;
            }
            id
        }
        "Wall" => wall_state(reads, at, default)?,
        "HugeMushroom" => {
            let mut id = default;
            for side in Direction::ALL {
                let same = reads.get(step(at, side)?)?.key() == block.key();
                id = catalog.with_properties(id, [(side.name(), flag(!same))])?;
            }
            id
        }
        "FlowerBed" | "LeafLitter" => {
            let property = if family == "FlowerBed" {
                "flower_amount"
            } else {
                "segment_amount"
            };
            if again {
                stacked(property)?
            } else {
                turned(ahead.opposite())?
            }
        }
        "Candle" if again => stacked("candles")?,
        "SeaPickle" if again => return Ok(Some(stacked("pickles")?)),
        "TurtleEgg" if again => stacked("eggs")?,
        "SnowLayer" if again => stacked("layers")?,
        "GrowingPlantHead" | "GrowingPlant" | "Kelp" => {
            if family == "Kelp" && !previous.full_water() {
                return Ok(None);
            }
            match growing_plant(block) {
                Some((head, body, up)) => {
                    let ahead = reads.get(step(at, up)?)?;
                    if short(ahead) == head || short(ahead) == body {
                        catalog.resolve(&format!("minecraft:{body}"), &BTreeMap::new())?
                    } else {
                        with(&[("age", &(ctx.roll % 25).to_string())])?
                    }
                }
                None => default,
            }
        }
        "Seagrass" if !previous.full_water() => return Ok(None),
        "Lantern" => {
            for side in ctx.looking() {
                if side.horizontal() {
                    continue;
                }
                let id = with(&[("hanging", flag(side == Direction::Up))])?;
                if survives(reads, at, id)? {
                    return Ok(Some(drenched(catalog, id, previous.water() == Some(true))?));
                }
            }
            return Ok(None);
        }
        "Leaves" => leaf_distance(reads, at, with(&[("persistent", "true")])?)?,
        "MangrovePropagule" => with(&[("age", "4")])?,
        "MossyCarpet" => moss_sides(reads, at, default, true)?,
        "Multiface" => {
            let base = if again { previous.id() } else { default };
            for side in ctx.looking() {
                if catalog.state(base)?.is_on(side.name())
                    || !reads.get(step(at, side)?)?.holds_vine(side.opposite())
                {
                    continue;
                }
                let id = catalog.with_properties(base, [(side.name(), "true")])?;
                let wet = again && previous.is_on("waterlogged") || previous.water() == Some(true);
                return Ok(Some(drenched(catalog, id, wet)?));
            }
            return Ok(None);
        }
        "Vine" => {
            let base = if again { previous.id() } else { default };
            for side in ctx.looking() {
                if side == Direction::Down
                    || catalog.state(base)?.is_on(side.name())
                    || !vine_holds(reads, at, block.key(), side)?
                {
                    continue;
                }
                return Ok(Some(
                    catalog.with_properties(base, [(side.name(), "true")])?,
                ));
            }
            return Ok(again.then_some(base));
        }
        "Note" => note_state(reads, at, default)?,
        "PotentSulfur" => sulfur_state(reads, at, default)?,
        // The circuit gives the wire its real connections afterwards.
        "RedstoneWire" => with(&Direction::HORIZONTAL.map(|side| (side.name(), "side")))?,
        "BaseRail" => with(&[(
            "shape",
            if ahead.axis() == "x" {
                "east_west"
            } else {
                "north_south"
            },
        )])?,
        "Scaffolding" => {
            let distance = scaffold_distance(reads, at)?;
            let bottom = scaffold_bottom(reads, at, distance)?;
            with(&[
                ("distance", &distance.to_string()),
                ("bottom", flag(bottom)),
            ])?
        }
        "Slab" => {
            if again {
                return Ok(Some(catalog.with_properties(
                    previous.id(),
                    [("type", "double"), ("waterlogged", "false")],
                )?));
            }
            with(&[("type", if ctx.upper_half() { "top" } else { "bottom" })])?
        }
        "Snowy" => {
            let above = reads.get(step(at, Direction::Up)?)?;
            with(&[("snowy", flag(above.snow_cover()))])?
        }
        "Speleothem" => {
            let look = if ctx.look[1] < 0.0 {
                Direction::Up
            } else {
                Direction::Down
            };
            let tip = look.opposite();
            let tip = if speleothem_holds(reads, at, block, tip)? {
                tip
            } else if speleothem_holds(reads, at, block, look)? {
                look
            } else {
                return Ok(None);
            };
            let thickness = speleothem_thickness(reads, at, block, tip, !ctx.secondary)?;
            with(&[("vertical_direction", tip.name()), ("thickness", thickness)])?
        }
        "Stair" => {
            let half = if ctx.upper_half() { "top" } else { "bottom" };
            let id = with(&[("facing", ahead.name()), ("half", half)])?;
            stairs(reads, at, id)?
        }
        "TrapDoor" => {
            if !ctx.replacing && ctx.face.horizontal() {
                let half = if ctx.hit[1] > 0.5 { "top" } else { "bottom" };
                with(&[("facing", ctx.face.name()), ("half", half)])?
            } else {
                let half = if ctx.face == Direction::Up {
                    "bottom"
                } else {
                    "top"
                };
                with(&[("facing", ahead.opposite().name()), ("half", half)])?
            }
        }
        "BambooStalk" => {
            if previous.has_fluid() {
                return Ok(None);
            }
            let below = reads.get(step(at, Direction::Down)?)?;
            if !below.tagged("supports_bamboo") {
                return Ok(None);
            }
            match short(below) {
                "bamboo_sapling" => with(&[("age", "0")])?,
                "bamboo" => with(&[("age", if below.count("age") > 0 { "1" } else { "0" })])?,
                _ => {
                    let above = reads.get(step(at, Direction::Up)?)?;
                    if short(above) == "bamboo" {
                        with(&[("age", above.property("age").unwrap_or("0"))])?
                    } else {
                        catalog.resolve("minecraft:bamboo_sapling", &BTreeMap::new())?
                    }
                }
            }
        }
        _ => default,
    };
    if family.contains("Coral") {
        id = drenched(catalog, id, previous.full_water())?;
    } else {
        id = drenched(catalog, id, previous.water() == Some(true))?;
    }
    Ok(Some(id))
}

fn drenched(catalog: &Catalog, id: StateId, wet: bool) -> Result<StateId, BuildError> {
    Ok(if catalog.state(id)?.property("waterlogged").is_some() {
        catalog.with_properties(id, [("waterlogged", flag(wet))])?
    } else {
        id
    })
}

/// Other halves and joints that appear together with a placed block.
pub(super) fn after_place<V: BlockView>(
    reads: &mut Reads<'_, V>,
    ctx: &Context,
    id: StateId,
) -> Result<(), BuildError> {
    let catalog = reads.catalog;
    let state = catalog.state(id)?;
    let above = step(ctx.at, Direction::Up)?;
    match state.family().place {
        "AbstractBed" => {
            let head = step(ctx.at, state.side("facing").ok_or(Error::Properties)?)?;
            reads.set(head, catalog.with_properties(id, [("part", "head")])?)?;
        }
        "Door" => reads.set(above, catalog.with_properties(id, [("half", "upper")])?)?,
        "DoublePlant" | "SmallDripleaf" => {
            let upper = catalog.with_properties(id, [("half", "upper")])?;
            let wet = reads.get(above)?.water() == Some(true);
            reads.set(above, drenched(catalog, upper, wet)?)?;
        }
        "BaseRail" => {
            let shape = state.property("shape").ok_or(Error::Properties)?;
            Rail::load(reads, ctx.at)?
                .ok_or(BuildError::Invalid)?
                .place(reads, shape, false)?;
        }
        "MossyCarpet" if gives_way(reads.get(above)?, ctx) => {
            let top = catalog.resolve(
                state.key(),
                &BTreeMap::from([("bottom".into(), "false".into())]),
            )?;
            let mut top = moss_sides(reads, above, top, true)?;
            for (index, side) in Direction::HORIZONTAL.into_iter().enumerate() {
                if ctx.roll >> index & 1 == 0 {
                    top = catalog.with_properties(top, [(side.name(), "none")])?;
                }
            }
            if Direction::HORIZONTAL.iter().any(|side| {
                catalog
                    .state(top)
                    .is_ok_and(|top| top.property(side.name()) != Some("none"))
            }) {
                reads.set(above, top)?;
            }
        }
        _ => {}
    }
    Ok(())
}

/// Whether the block could stay here.
pub(super) fn survives<V: BlockView>(
    reads: &mut Reads<'_, V>,
    at: Position,
    id: StateId,
) -> Result<bool, BuildError> {
    let state = reads.catalog.state(id)?;
    let family = state.family();
    let facing = state.side("facing");
    let below = step(at, Direction::Down)?;
    Ok(match family.survive {
        "-" | "Grindstone" => true,
        "AmethystCluster" | "Ladder" | "RedstoneWallTorch" | "ShelfMushroom" | "TripWireHook"
        | "WallTorch" | "BaseCoralWallFan" => {
            let side = facing.ok_or(Error::Properties)?;
            reads.get(step(at, side.opposite())?)?.sturdy(side)
        }
        "WallBanner" | "WallSign" => {
            let side = facing.ok_or(Error::Properties)?;
            reads.get(step(at, side.opposite())?)?.solid()
        }
        "Banner" | "Cake" | "CandleCake" | "StandingSign" => reads.get(below)?.solid(),
        "BambooSapling" | "BambooStalk" => reads.get(below)?.tagged("supports_bamboo"),
        "BaseCoralPlantType" | "Door" | "LeafLitter" => {
            if family.survive == "Door" && state.property("half") == Some("upper") {
                reads.get(below)?.key() == state.key()
            } else {
                reads.get(below)?.sturdy(Direction::Up)
            }
        }
        "BasePressurePlate" => {
            let ground = reads.get(below)?;
            ground.sturdy_rim(Direction::Up) || ground.sturdy_center(Direction::Up)
        }
        "BaseRail" => {
            if !reads.get(below)?.sturdy_rim(Direction::Up) {
                return Ok(false);
            }
            match state
                .property("shape")
                .and_then(|shape| shape.strip_prefix("ascending_"))
                .and_then(Direction::parse)
            {
                Some(side) => reads.get(step(at, side)?)?.sturdy_rim(Direction::Up),
                None => true,
            }
        }
        "BaseTorch" | "Candle" => reads.get(below)?.sturdy_center(Direction::Up),
        "Bell" => match bell_support(state)? {
            Direction::Up => reads
                .get(step(at, Direction::Up)?)?
                .sturdy_center(Direction::Down),
            side => reads.get(step(at, side)?)?.sturdy(side.opposite()),
        },
        "BigDripleaf" => {
            let ground = reads.get(below)?;
            matches!(short(ground), "big_dripleaf" | "big_dripleaf_stem")
                || ground.tagged("supports_big_dripleaf")
        }
        "BigDripleafStem" => {
            let ground = reads.get(below)?;
            let above = reads.get(step(at, Direction::Up)?)?;
            (short(ground) == "big_dripleaf_stem" || ground.tagged("supports_big_dripleaf"))
                && matches!(short(above), "big_dripleaf" | "big_dripleaf_stem")
        }
        "Cactus" => {
            for side in Direction::HORIZONTAL {
                let beside = reads.get(step(at, side)?)?;
                if beside.solid() || short(beside) == "lava" {
                    return Ok(false);
                }
            }
            let ground = reads.get(below)?;
            let above = reads.get(step(at, Direction::Up)?)?;
            (short(ground) == "cactus" || ground.tagged("supports_cactus"))
                && !matches!(short(above), "water" | "lava")
        }
        "Carpet" => !reads.get(below)?.is_air(),
        "CeilingHangingSign" => reads
            .get(step(at, Direction::Up)?)?
            .fact(6 + Direction::Down as usize),
        "ChorusFlower" => {
            let ground = reads.get(below)?;
            if short(ground) == "chorus_plant" || ground.tagged("supports_chorus_flower") {
                return Ok(true);
            }
            let mut plants = 0;
            for side in Direction::HORIZONTAL {
                let beside = reads.get(step(at, side)?)?;
                if short(beside) == "chorus_plant" {
                    plants += 1;
                } else if !beside.is_air() {
                    return Ok(false);
                }
            }
            ground.is_air() && plants == 1
        }
        "ChorusPlant" => {
            let holds = |state: State<'_>| {
                short(state) == "chorus_plant" || state.tagged("supports_chorus_plant")
            };
            let ground = reads.get(below)?;
            let enclosed = !ground.is_air() && !reads.get(step(at, Direction::Up)?)?.is_air();
            for side in Direction::HORIZONTAL {
                let beside = step(at, side)?;
                if short(reads.get(beside)?) == "chorus_plant" {
                    if enclosed {
                        return Ok(false);
                    }
                    if holds(reads.get(step(beside, Direction::Down)?)?) {
                        return Ok(true);
                    }
                }
            }
            holds(ground)
        }
        "Cocoa" => reads
            .get(step(at, facing.ok_or(Error::Properties)?)?)?
            .tagged("supports_cocoa"),
        "Diode" => reads.get(below)?.sturdy_rim(Direction::Up),
        "DoublePlant" | "PitcherCrop" | "SmallDripleaf" => {
            let ground = reads.get(below)?;
            if state.property("half") == Some("upper") {
                ground.key() == state.key() && ground.property("half") == Some("lower")
            } else {
                grows_on(reads, at, state, ground)?
            }
        }
        "TallSeagrass" => {
            let ground = reads.get(below)?;
            if state.property("half") == Some("upper") {
                ground.key() == state.key() && ground.property("half") == Some("lower")
            } else {
                grows_on(reads, at, state, ground)? && reads.get(at)?.full_water()
            }
        }
        "FaceAttachedHorizontalDirectional" => {
            let side = attached_side(state)?;
            reads.get(step(at, side)?)?.sturdy(side.opposite())
        }
        "Farmland" | "Path" => {
            let above = reads.get(step(at, Direction::Up)?)?;
            !above.solid()
                || above.key().ends_with("_fence_gate")
                || short(above) == "moving_piston"
        }
        "Fire" | "SoulFire" => fire_state(reads, at)?.is_some(),
        "GrowingPlant" => {
            let (head, body, up) = growing_plant(state).ok_or(Error::Properties)?;
            let root = reads.get(step(at, up.opposite())?)?;
            if head == "kelp" && short(root) == "magma_block" {
                return Ok(false);
            }
            short(root) == head || short(root) == body || root.sturdy(up)
        }
        "HangingMoss" => {
            let above = reads.get(step(at, Direction::Up)?)?;
            above.holds_vine(Direction::Down) || short(above) == "pale_hanging_moss"
        }
        "HangingRoots" => reads.get(step(at, Direction::Up)?)?.sturdy(Direction::Down),
        "Lantern" => {
            let side = if state.is_on("hanging") {
                Direction::Up
            } else {
                Direction::Down
            };
            reads.get(step(at, side)?)?.sturdy_center(side.opposite())
        }
        "MangrovePropagule" if state.is_on("hanging") => reads
            .get(step(at, Direction::Up)?)?
            .tagged("supports_hanging_mangrove_propagule"),
        "MossyCarpet" => {
            let ground = reads.get(below)?;
            if state.is_on("bottom") {
                !ground.is_air()
            } else {
                ground.key() == state.key() && ground.is_on("bottom")
            }
        }
        "Multiface" => {
            let mut held = false;
            for side in Direction::ALL {
                if state.is_on(side.name()) {
                    if !reads.get(step(at, side)?)?.holds_vine(side.opposite()) {
                        return Ok(false);
                    }
                    held = true;
                }
            }
            held
        }
        "Mushroom" => {
            let ground = reads.get(below)?;
            ground.tagged("overrides_mushroom_light_requirement") || ground.solid_render()
        }
        "PistonHead" => {
            let side = facing.ok_or(Error::Properties)?.opposite();
            let base = reads.get(step(at, side)?)?;
            state.matches_piston_head(base)
                || base.matches_piston_head(state)
                || short(base) == "moving_piston"
        }
        "RedstoneWire" => {
            let ground = reads.get(below)?;
            ground.sturdy(Direction::Up) || short(ground) == "hopper"
        }
        "Scaffolding" => scaffold_distance(reads, at)? < 7,
        "SeaPickle" => {
            let ground = reads.get(below)?;
            grows_on(reads, at, state, ground)?
        }
        "SnowLayer" => supports_snow(reads.get(below)?),
        "Speleothem" => {
            let tip = state.side("vertical_direction").ok_or(Error::Properties)?;
            speleothem_holds(reads, at, state, tip)?
        }
        "SporeBlossom" => {
            reads
                .get(step(at, Direction::Up)?)?
                .sturdy_center(Direction::Down)
                && reads.get(at)?.water().is_none()
        }
        "SugarCane" => {
            let ground = reads.get(below)?;
            if short(ground) == "sugar_cane" {
                return Ok(true);
            }
            if ground.tagged("supports_sugar_cane") {
                for side in Direction::HORIZONTAL {
                    let beside = reads.get(step(below, side)?)?;
                    if beside.water().is_some() || beside.tagged("supports_sugar_cane_adjacently") {
                        return Ok(true);
                    }
                }
            }
            false
        }
        "Vine" => {
            let updated = vine_state(reads, at, state)?;
            Direction::ALL.iter().any(|side| {
                reads
                    .catalog
                    .state(updated)
                    .is_ok_and(|vine| vine.is_on(side.name()))
            })
        }
        _ => {
            let ground = reads.get(below)?;
            grows_on(reads, at, state, ground)?
        }
    })
}

/// The ground that a plant accepts under it.
fn grows_on<V: BlockView>(
    reads: &mut Reads<'_, V>,
    at: Position,
    plant: State<'_>,
    ground: State<'_>,
) -> Result<bool, BuildError> {
    let tag = match plant.family().ground {
        "Vegetation" => "supports_vegetation",
        "Azalea" => "supports_azalea",
        "DryVegetation" => "supports_dry_vegetation",
        "NetherSprouts" => "supports_nether_sprouts",
        "NetherWart" => "supports_nether_wart",
        "WitherRose" => "supports_wither_rose",
        "MangrovePropagule" => "supports_mangrove_propagule",
        "Crop" | "PitcherCrop" => "supports_crops",
        "Stem" => "supports_stem_crops",
        "AttachedStem" if short(plant).contains("melon") => "supports_melon_stem",
        "AttachedStem" => "supports_pumpkin_stem",
        "NetherFungus" if short(plant).starts_with("crimson") => "supports_crimson_fungus",
        "NetherFungus" => "supports_warped_fungus",
        "NetherRoots" if short(plant).starts_with("crimson") => "supports_crimson_roots",
        "NetherRoots" => "supports_warped_roots",
        "CactusFlower" => {
            return Ok(ground.tagged("support_override_cactus_flower")
                || ground.sturdy_center(Direction::Up));
        }
        "LilyPad" | "Frogspawn" => {
            let dry = !reads.get(at)?.has_fluid();
            let floats = ground.water() == Some(true)
                || (plant.family().ground == "LilyPad" && ground.tagged("supports_lily_pad"));
            return Ok(dry && floats);
        }
        "SeaPickle" => return Ok(ground.fact(26) || ground.sturdy(Direction::Up)),
        "Seagrass" | "TallSeagrass" => {
            return Ok(ground.sturdy(Direction::Up) && !ground.tagged("cannot_support_seagrass"));
        }
        "SmallDripleaf" => {
            return Ok(ground.tagged("supports_small_dripleaf")
                || (reads.get(at)?.water() == Some(true) && ground.tagged("supports_vegetation")));
        }
        _ => return Ok(true),
    };
    Ok(ground.tagged(tag))
}

/// What a block becomes when the neighbor on `side` changes. Blocks that
/// vanilla removes one tick later are removed at once.
pub(super) fn react<V: BlockView>(
    reads: &mut Reads<'_, V>,
    at: Position,
    state: State<'_>,
    side: Direction,
    neighbor: State<'_>,
) -> Result<StateId, BuildError> {
    let catalog = reads.catalog;
    let id = state.id();
    let facing = state.side("facing");
    let gone = if state.water() == Some(true) {
        catalog.resolve("minecraft:water", &BTreeMap::new())?
    } else {
        catalog.air()
    };
    // Loses its hold only through these sides; `true` is any of them.
    let loses = match state.family().shape {
        "AmethystCluster" | "BaseCoralWallFan" | "CoralWallFan" | "Ladder" | "PistonHead"
        | "RedstoneWallTorch" | "ShelfMushroom" | "TripWireHook" | "WallBanner" | "WallSign"
        | "WallTorch" => facing == Some(side.opposite()),
        "Banner" | "BaseCoralPlantType" | "BasePressurePlate" | "BaseTorch" | "Cake"
        | "CandleCake" | "Comparator" | "CoralFan" | "CoralPlant" | "Repeater" | "RedstoneWire"
        | "SeaPickle" | "StandingSign" => side == Direction::Down,
        "CeilingHangingSign" | "HangingRoots" | "SporeBlossom" => side == Direction::Up,
        "BambooSapling" | "BambooStalk" | "BaseRail" | "Cactus" | "Carpet" | "ChorusPlant"
        | "Frogspawn" | "HangingMoss" | "MossyCarpet" | "Seagrass" | "SnowLayer" | "SugarCane"
        | "Vegetation" | "AttachedStem" => true,
        "ChorusFlower" => side != Direction::Up,
        "BigDripleaf" => side == Direction::Down,
        "BigDripleafStem" => !side.horizontal(),
        "Cocoa" => facing == Some(side),
        "FaceAttachedHorizontalDirectional" => attached_side(state)? == side,
        "Farmland" | "Path" => side == Direction::Up,
        "GrowingPlantHead" | "GrowingPlantBody" => {
            growing_plant(state).is_some_and(|(_, _, up)| up.opposite() == side)
        }
        "Lantern" => {
            side == if state.is_on("hanging") {
                Direction::Up
            } else {
                Direction::Down
            }
        }
        "MangrovePropagule" => side == Direction::Up || !state.is_on("hanging"),
        "Speleothem" => state.side("vertical_direction") == Some(side.opposite()),
        "PitcherCrop" | "DoublePlant" | "SmallDripleaf" | "Door" => {
            let upper = state.property("half") == Some("upper");
            let single = state.family().shape == "PitcherCrop" && state.count("age") < 3;
            if !single
                && side
                    == if upper {
                        Direction::Down
                    } else {
                        Direction::Up
                    }
            {
                let paired = neighbor.key() == state.key()
                    && neighbor.property("half") != state.property("half");
                return Ok(if !paired {
                    gone
                } else if state.family().shape == "Door" {
                    catalog.with_properties(
                        neighbor.id(),
                        [("half", if upper { "upper" } else { "lower" })],
                    )?
                } else {
                    id
                });
            }
            !upper && (side == Direction::Down || state.family().shape != "Door")
        }
        _ => false,
    };
    if loses && !survives(reads, at, id)? {
        return Ok(if matches!(state.family().shape, "Farmland" | "Path") {
            catalog.resolve("minecraft:dirt", &BTreeMap::new())?
        } else {
            gone
        });
    }
    let named = |value: &str| catalog.with_properties(id, [(side.name(), value)]);
    Ok(match state.family().shape {
        "AbstractBed" => {
            let ahead = facing.ok_or(Error::Properties)?;
            let foot = state.property("part") == Some("foot");
            if side != if foot { ahead } else { ahead.opposite() } {
                id
            } else if neighbor.key() == state.key()
                && neighbor.property("part") != state.property("part")
            {
                let occupied = flag(neighbor.is_on("occupied"));
                catalog.with_properties(id, [("occupied", occupied)])?
            } else {
                gone
            }
        }
        "AttachedStem" => {
            let melon = short(state).contains("melon");
            let fruit = if melon { "melon" } else { "pumpkin" };
            if facing == Some(side) && short(neighbor) != fruit {
                catalog.resolve(
                    &format!("minecraft:{fruit}_stem"),
                    &BTreeMap::from([("age".into(), "7".into())]),
                )?
            } else {
                id
            }
        }
        "BambooSapling" if side == Direction::Up && short(neighbor) == "bamboo" => {
            catalog.resolve("minecraft:bamboo", &BTreeMap::new())?
        }
        "BambooStalk"
            if side == Direction::Up
                && short(neighbor) == "bamboo"
                && neighbor.count("age") > state.count("age") =>
        {
            catalog.with_properties(id, [("age", "1")])?
        }
        "Bell" => {
            let support = bell_support(state)?;
            let attachment = state.property("attachment").ok_or(Error::Properties)?;
            if side == support && attachment != "double_wall" && !survives(reads, at, id)? {
                return Ok(gone);
            }
            let ahead = facing.ok_or(Error::Properties)?;
            if side.axis() != ahead.axis() {
                id
            } else if attachment == "double_wall" && !neighbor.sturdy(side.opposite()) {
                catalog
                    .with_properties(id, [("attachment", "single_wall"), ("facing", side.name())])?
            } else if attachment == "single_wall"
                && support.opposite() == side
                && neighbor.sturdy(ahead)
            {
                catalog.with_properties(id, [("attachment", "double_wall")])?
            } else {
                id
            }
        }
        "BigDripleaf" if side == Direction::Up && short(neighbor) == "big_dripleaf" => catalog
            .resolve(
                "minecraft:big_dripleaf_stem",
                &["facing", "waterlogged"]
                    .into_iter()
                    .filter_map(|name| Some((name.into(), state.property(name)?.into())))
                    .collect(),
            )?,
        "Campfire" if side == Direction::Down => {
            catalog.with_properties(id, [("signal_fire", flag(short(neighbor) == "hay_block"))])?
        }
        "Chest" | "CopperChest" => chest_joint(catalog, state, side, neighbor)?,
        "ChorusPlant" => named(flag(joins_chorus(neighbor, side)))?,
        "ConcretePowder" if touches_water(reads, at)? => hardened(reads, state)?,
        "CreakingHeart" => creaking_heart(reads, at, id)?,
        "Fence" | "IronBars" if side.horizontal() => fence_state(reads, at, id)?,
        "FenceGate" if side.axis() == facing.map(clockwise).ok_or(Error::Properties)?.axis() => {
            let walled =
                neighbor.tagged("walls") || reads.get(step(at, side.opposite())?)?.tagged("walls");
            catalog.with_properties(id, [("in_wall", flag(walled))])?
        }
        "Fire" | "SoulFire" => fire_state(reads, at)?.unwrap_or(gone),
        "GrowingPlantHead" => match growing_plant(state) {
            Some((head, body, up))
                if side == up && (short(neighbor) == head || short(neighbor) == body) =>
            {
                grown(catalog, body, state, None)?
            }
            _ => id,
        },
        "GrowingPlantBody" => match growing_plant(state) {
            Some((head, body, up))
                if side == up && short(neighbor) != head && short(neighbor) != body =>
            {
                grown(catalog, head, state, Some(at))?
            }
            _ => id,
        },
        "HangingMoss" => {
            let below = reads.get(step(at, Direction::Down)?)?;
            catalog.with_properties(id, [("tip", flag(below.key() != state.key()))])?
        }
        "HugeMushroom" if neighbor.key() == state.key() => named("false")?,
        "MossyCarpet" => {
            let updated = moss_sides(reads, at, id, false)?;
            let moss = catalog.state(updated)?;
            let held = moss.is_on("bottom")
                || Direction::HORIZONTAL
                    .iter()
                    .any(|side| moss.property(side.name()) != Some("none"));
            if held { updated } else { gone }
        }
        "Multiface" => {
            if state.is_on(side.name()) && !neighbor.holds_vine(side.opposite()) {
                let left = named("false")?;
                let rest = catalog.state(left)?;
                if Direction::ALL.iter().any(|side| rest.is_on(side.name())) {
                    left
                } else {
                    gone
                }
            } else {
                id
            }
        }
        "NetherPortal" => {
            let along = side.axis() == state.property("axis").unwrap_or("x");
            let framed = matches!(short(neighbor), "nether_portal" | "obsidian");
            if (along || !side.horizontal()) && !framed {
                gone
            } else {
                id
            }
        }
        "Note" if !side.horizontal() => note_state(reads, at, id)?,
        "PotentSulfur" => sulfur_state(reads, at, id)?,
        "Scaffolding" => {
            let distance = scaffold_distance(reads, at)?;
            if distance >= 7 {
                return Ok(gone);
            }
            let bottom = scaffold_bottom(reads, at, distance)?;
            catalog.with_properties(
                id,
                [
                    ("distance", distance.to_string().as_str()),
                    ("bottom", flag(bottom)),
                ],
            )?
        }
        "Snowy" if side == Direction::Up => {
            catalog.with_properties(id, [("snowy", flag(neighbor.snow_cover()))])?
        }
        "Speleothem" if !side.horizontal() => {
            let tip = state.side("vertical_direction").ok_or(Error::Properties)?;
            let merge = state.property("thickness") == Some("tip_merge");
            let thickness = speleothem_thickness(reads, at, state, tip, merge)?;
            catalog.with_properties(id, [("thickness", thickness)])?
        }
        "Stair" if side.horizontal() => stairs(reads, at, id)?,
        "TripWire" if side.horizontal() => named(flag(joins_string(neighbor, side)))?,
        "Vine" if side != Direction::Down => {
            let updated = vine_state(reads, at, state)?;
            let vine = catalog.state(updated)?;
            if Direction::ALL.iter().any(|side| vine.is_on(side.name())) {
                updated
            } else {
                gone
            }
        }
        "Wall" if side != Direction::Down => wall_update(reads, at, state, side, neighbor)?,
        _ => id,
    })
}

const ORDER: [Direction; 6] = [
    Direction::West,
    Direction::East,
    Direction::North,
    Direction::South,
    Direction::Down,
    Direction::Up,
];

/// Gives a block the shape that its neighbours ask for. A command may still
/// put it where it could not stay.
pub(super) fn adapt<V: BlockView>(
    reads: &mut Reads<'_, V>,
    at: Position,
) -> Result<(), BuildError> {
    let before = reads.get(at)?;
    let mut state = before;
    for side in ORDER {
        if state.is_air() {
            return Ok(());
        }
        let Some(beside) = at.relative(side).filter(|at| reads.bounds.contains(*at)) else {
            continue;
        };
        let neighbor = reads.get(beside)?;
        let next = react(reads, at, state, side, neighbor)?;
        state = reads.catalog.state(next)?;
    }
    if state.id() != before.id() && !state.is_air() {
        reads.set(at, state.id())?;
    }
    Ok(())
}

/// Let everything around a changed cell react, and what reacts in turn.
pub(super) fn settle<V: BlockView>(
    reads: &mut Reads<'_, V>,
    start: Position,
) -> Result<(), BuildError> {
    let mut pending = VecDeque::from([start]);
    let mut reactions = 0;
    while let Some(at) = pending.pop_front() {
        for side in ORDER {
            let Some(beside) = at.relative(side).filter(|at| reads.bounds.contains(*at)) else {
                continue;
            };
            let state = reads.get(beside)?;
            if state.is_air() {
                continue;
            }
            let changed = reads.get(at)?;
            let next = react(reads, beside, state, side.opposite(), changed)?;
            if next != state.id() {
                reactions += 1;
                if reactions > MAX_REACTIONS {
                    return Ok(());
                }
                reads.set(beside, next)?;
                pending.push_back(beside);
            }
        }
    }
    Ok(())
}

/// Head, body and direction of growth.
fn growing_plant(state: State<'_>) -> Option<(&'static str, &'static str, Direction)> {
    Some(match short(state) {
        "kelp" | "kelp_plant" => ("kelp", "kelp_plant", Direction::Up),
        "twisting_vines" | "twisting_vines_plant" => {
            ("twisting_vines", "twisting_vines_plant", Direction::Up)
        }
        "weeping_vines" | "weeping_vines_plant" => {
            ("weeping_vines", "weeping_vines_plant", Direction::Down)
        }
        "cave_vines" | "cave_vines_plant" => ("cave_vines", "cave_vines_plant", Direction::Down),
        _ => return None,
    })
}

/// A head turned into a body or back; glow berries stay where they are.
fn grown(
    catalog: &Catalog,
    key: &str,
    from: State<'_>,
    tip: Option<Position>,
) -> Result<StateId, BuildError> {
    let mut properties = BTreeMap::new();
    if let Some(berries) = from.property("berries") {
        properties.insert("berries".into(), berries.into());
    }
    if let Some(at) = tip {
        let age = (at.x ^ at.y.wrapping_mul(31) ^ at.z.wrapping_mul(17)).rem_euclid(25);
        properties.insert("age".into(), age.to_string());
    }
    Ok(catalog.resolve(&format!("minecraft:{key}"), &properties)?)
}

fn attached_side(state: State<'_>) -> Result<Direction, BuildError> {
    Ok(match state.property("face") {
        Some("ceiling") => Direction::Up,
        Some("floor") => Direction::Down,
        _ => state.side("facing").ok_or(Error::Properties)?.opposite(),
    })
}

fn bell_support(state: State<'_>) -> Result<Direction, BuildError> {
    Ok(match state.property("attachment") {
        Some("ceiling") => Direction::Up,
        Some("floor") => Direction::Down,
        _ => state.side("facing").ok_or(Error::Properties)?,
    })
}

fn bell<V: BlockView>(
    reads: &mut Reads<'_, V>,
    ctx: &Context,
    default: StateId,
) -> Result<Option<StateId>, BuildError> {
    let catalog = reads.catalog;
    let with = |attachment: &str, facing: Direction| {
        catalog.with_properties(
            default,
            [("attachment", attachment), ("facing", facing.name())],
        )
    };
    if !ctx.face.horizontal() {
        let attachment = if ctx.face == Direction::Down {
            "ceiling"
        } else {
            "floor"
        };
        let id = with(attachment, ctx.horizontal())?;
        return Ok(survives(reads, ctx.at, id)?.then_some(id));
    }
    let behind = ctx.face.opposite();
    let held = reads.get(step(ctx.at, behind)?)?.sturdy(ctx.face)
        && reads.get(step(ctx.at, ctx.face)?)?.sturdy(behind);
    let id = with(if held { "double_wall" } else { "single_wall" }, behind)?;
    if survives(reads, ctx.at, id)? {
        return Ok(Some(id));
    }
    let floor = reads
        .get(step(ctx.at, Direction::Down)?)?
        .sturdy(Direction::Up);
    let id = with(if floor { "floor" } else { "ceiling" }, behind)?;
    Ok(survives(reads, ctx.at, id)?.then_some(id))
}

fn joins_chorus(neighbor: State<'_>, side: Direction) -> bool {
    matches!(short(neighbor), "chorus_plant" | "chorus_flower")
        || (side == Direction::Down && neighbor.tagged("supports_chorus_plant"))
}

fn joins_string(neighbor: State<'_>, side: Direction) -> bool {
    match short(neighbor) {
        "tripwire_hook" => neighbor.side("facing") == Some(side.opposite()),
        key => key == "tripwire",
    }
}

fn touches_water<V: BlockView>(reads: &mut Reads<'_, V>, at: Position) -> Result<bool, BuildError> {
    for side in Direction::ALL {
        let neighbor = reads.get(step(at, side)?)?;
        if side != Direction::Down
            && neighbor.water().is_some()
            && !neighbor.sturdy(side.opposite())
        {
            return Ok(true);
        }
    }
    Ok(false)
}

fn hardened<V>(reads: &Reads<'_, V>, powder: State<'_>) -> Result<StateId, BuildError> {
    let key = powder.key().trim_end_matches("_powder");
    Ok(reads.catalog.resolve(key, &BTreeMap::new())?)
}

fn creaking_heart<V: BlockView>(
    reads: &mut Reads<'_, V>,
    at: Position,
    id: StateId,
) -> Result<StateId, BuildError> {
    let state = reads.catalog.state(id)?;
    if state.property("creaking_heart_state") != Some("uprooted") {
        return Ok(id);
    }
    let axis = state.property("axis").ok_or(Error::Properties)?;
    for side in Direction::ALL
        .into_iter()
        .filter(|side| side.axis() == axis)
    {
        let log = reads.get(step(at, side)?)?;
        if !matches!(
            short(log),
            "pale_oak_log" | "pale_oak_wood" | "stripped_pale_oak_log" | "stripped_pale_oak_wood"
        ) || log.property("axis") != Some(axis)
        {
            return Ok(id);
        }
    }
    Ok(reads
        .catalog
        .with_properties(id, [("creaking_heart_state", "dormant")])?)
}

/// Copper chests of any age pair up; the pair takes the younger look.
fn chest_pairs(state: State<'_>, other: State<'_>) -> bool {
    let copper = |state: State<'_>| short(state).ends_with("copper_chest");
    state.key() == other.key() || (copper(state) && copper(other))
}

/// The other half of a double chest.
pub(super) fn chest_side(state: State<'_>) -> Option<Direction> {
    let facing = state.side("facing")?;
    match state.property("type")? {
        "left" => Some(clockwise(facing)),
        "right" => Some(counter_clockwise(facing)),
        _ => None,
    }
}

fn younger_chest(catalog: &Catalog, id: StateId, other: State<'_>) -> Result<StateId, BuildError> {
    let age = |key: &str| {
        ["exposed", "weathered", "oxidized"]
            .iter()
            .position(|name| key.contains(name))
            .map_or(0, |index| index + 1)
    };
    let state = catalog.state(id)?;
    let (mine, theirs) = (short(state), short(other));
    if !mine.ends_with("copper_chest") || mine == theirs {
        return Ok(id);
    }
    // A waxed half loses its wax next to one without it.
    let waxed = mine.starts_with("waxed_") && theirs.starts_with("waxed_");
    let key = if age(mine) > age(theirs) {
        theirs
    } else {
        mine
    };
    let key = key.trim_start_matches("waxed_");
    let key = format!("minecraft:{}{key}", if waxed { "waxed_" } else { "" });
    let properties = state
        .properties()
        .map(|(name, value)| (name.to_owned(), value.to_owned()))
        .collect();
    Ok(catalog.resolve(&key, &properties)?)
}

fn chest_state<V: BlockView>(
    reads: &mut Reads<'_, V>,
    ctx: &Context,
    default: StateId,
) -> Result<StateId, BuildError> {
    let catalog = reads.catalog;
    let block = catalog.state(default)?;
    let mut partner = |side: Direction| -> Result<Option<Direction>, BuildError> {
        let other = reads.get(step(ctx.at, side)?)?;
        Ok(other
            .side("facing")
            .filter(|_| chest_pairs(block, other) && other.property("type") == Some("single")))
    };
    let mut facing = ctx.horizontal().opposite();
    let mut kind = "single";
    if ctx.face.horizontal() && ctx.secondary {
        if let Some(other) = partner(ctx.face.opposite())?
            && other.axis() != ctx.face.axis()
        {
            facing = other;
            kind = if counter_clockwise(facing) == ctx.face.opposite() {
                "right"
            } else {
                "left"
            };
        }
    } else if !ctx.secondary {
        if partner(clockwise(facing))? == Some(facing) {
            kind = "left";
        } else if partner(counter_clockwise(facing))? == Some(facing) {
            kind = "right";
        }
    }
    let id = catalog.with_properties(default, [("facing", facing.name()), ("type", kind)])?;
    match chest_side(catalog.state(id)?) {
        Some(side) => {
            let other = reads.get(step(ctx.at, side)?)?;
            younger_chest(catalog, id, other)
        }
        None => Ok(id),
    }
}

fn chest_joint(
    catalog: &Catalog,
    state: State<'_>,
    side: Direction,
    neighbor: State<'_>,
) -> Result<StateId, BuildError> {
    if chest_pairs(state, neighbor) && side.horizontal() {
        let id = if state.property("type") == Some("single")
            && neighbor.property("facing") == state.property("facing")
            && chest_side(neighbor) == Some(side.opposite())
        {
            let kind = if neighbor.property("type") == Some("left") {
                "right"
            } else {
                "left"
            };
            catalog.with_properties(state.id(), [("type", kind)])?
        } else {
            state.id()
        };
        return if chest_side(catalog.state(id)?) == Some(side) {
            younger_chest(catalog, id, neighbor)
        } else {
            Ok(id)
        };
    }
    if chest_side(state) == Some(side) {
        return Ok(catalog.with_properties(state.id(), [("type", "single")])?);
    }
    Ok(state.id())
}

fn door_state<V: BlockView>(
    reads: &mut Reads<'_, V>,
    ctx: &Context,
    default: StateId,
) -> Result<Option<StateId>, BuildError> {
    let above = step(ctx.at, Direction::Up)?;
    if !reads.bounds.contains(above) || !gives_way(reads.get(above)?, ctx) {
        return Ok(None);
    }
    let ahead = ctx.horizontal();
    let mut look = |side: Direction| -> Result<(i32, bool), BuildError> {
        let low = step(ctx.at, side)?;
        let lower = reads.get(low)?;
        let upper = reads.get(step(low, Direction::Up)?)?;
        Ok((
            i32::from(lower.fact(27)) + i32::from(upper.fact(27)),
            door(lower.key()) && lower.property("half") == Some("lower"),
        ))
    };
    let (left, left_door) = look(counter_clockwise(ahead))?;
    let (right, right_door) = look(clockwise(ahead))?;
    let right_hinge = if (left_door && !right_door) || right > left {
        true
    } else if (right_door && !left_door) || right < left {
        false
    } else {
        let [x, _, z] = ctx.hit;
        match ahead {
            Direction::West => z < 0.5,
            Direction::East => z > 0.5,
            Direction::North => x > 0.5,
            _ => x < 0.5,
        }
    };
    Ok(Some(reads.catalog.with_properties(
        default,
        [
            ("facing", ahead.name()),
            ("hinge", if right_hinge { "right" } else { "left" }),
        ],
    )?))
}

pub(super) fn leaf_distance<V: BlockView>(
    reads: &mut Reads<'_, V>,
    at: Position,
    id: StateId,
) -> Result<StateId, BuildError> {
    let mut distance = 7;
    for side in Direction::ALL {
        let neighbor = reads.get(step(at, side)?)?;
        if neighbor.tagged("logs") {
            distance = 1;
        } else if neighbor.property("distance").is_some() && neighbor.tagged("leaves") {
            distance = distance.min(neighbor.count("distance") + 1);
        }
    }
    Ok(reads
        .catalog
        .with_properties(id, [("distance", distance.to_string().as_str())])?)
}

fn moss_sides<V: BlockView>(
    reads: &mut Reads<'_, V>,
    at: Position,
    id: StateId,
    fresh: bool,
) -> Result<StateId, BuildError> {
    let catalog = reads.catalog;
    let state = catalog.state(id)?;
    let base = state.is_on("bottom");
    let above = reads.get(step(at, Direction::Up)?)?;
    let below = reads.get(step(at, Direction::Down)?)?;
    let mut id = id;
    for side in Direction::HORIZONTAL {
        let held = reads.get(step(at, side)?)?.holds_vine(side.opposite());
        let mut value = if !held {
            "none"
        } else if fresh || base {
            "low"
        } else {
            state.property(side.name()).ok_or(Error::Properties)?
        };
        if value == "low" {
            if above.key() == state.key()
                && above.property(side.name()) != Some("none")
                && !above.is_on("bottom")
            {
                value = "tall";
            }
            if !base && below.key() == state.key() && below.property(side.name()) == Some("none") {
                value = "none";
            }
        }
        id = catalog.with_properties(id, [(side.name(), value)])?;
    }
    Ok(id)
}

fn vine_holds<V: BlockView>(
    reads: &mut Reads<'_, V>,
    at: Position,
    key: &str,
    side: Direction,
) -> Result<bool, BuildError> {
    if reads.get(step(at, side)?)?.holds_vine(side.opposite()) {
        return Ok(true);
    }
    let above = reads.get(step(at, Direction::Up)?)?;
    Ok(side.horizontal() && above.key() == key && above.is_on(side.name()))
}

fn vine_state<V: BlockView>(
    reads: &mut Reads<'_, V>,
    at: Position,
    vine: State<'_>,
) -> Result<StateId, BuildError> {
    let mut id = vine.id();
    // Vanilla looks at the top of the block above, not at its underside.
    let above = reads.get(step(at, Direction::Up)?)?;
    if vine.is_on("up") && !above.holds_vine(Direction::Up) {
        id = reads.catalog.with_properties(id, [("up", "false")])?;
    }
    for side in Direction::HORIZONTAL {
        if vine.is_on(side.name()) && !vine_holds(reads, at, vine.key(), side)? {
            id = reads
                .catalog
                .with_properties(id, [(side.name(), "false")])?;
        }
    }
    Ok(id)
}

fn note_state<V: BlockView>(
    reads: &mut Reads<'_, V>,
    at: Position,
    id: StateId,
) -> Result<StateId, BuildError> {
    // Heads sound from above the note block, every other block from below.
    let head = |name: &str| {
        matches!(
            name,
            "zombie"
                | "skeleton"
                | "creeper"
                | "dragon"
                | "wither_skeleton"
                | "piglin"
                | "custom_head"
        )
    };
    let above = reads.get(step(at, Direction::Up)?)?.family().instrument;
    let below = reads.get(step(at, Direction::Down)?)?.family().instrument;
    let sound = if head(above) {
        above
    } else if head(below) {
        "harp"
    } else {
        below
    };
    Ok(reads.catalog.with_properties(id, [("instrument", sound)])?)
}

fn sulfur_state<V: BlockView>(
    reads: &mut Reads<'_, V>,
    at: Position,
    id: StateId,
) -> Result<StateId, BuildError> {
    let below = reads.get(step(at, Direction::Down)?)?;
    let source = below.property("level").is_none_or(|level| level == "0");
    let now = reads.catalog.state(id)?.property("potent_sulfur_state");
    let state = if reads.get(step(at, Direction::Up)?)?.water() != Some(true) {
        "dry"
    } else if below.tagged("causes_continuous_geyser_eruptions") && source {
        "continuous"
    } else if below.tagged("causes_periodic_geyser_eruptions") && source {
        if now == Some("erupting") {
            "erupting"
        } else {
            "dormant"
        }
    } else {
        "wet"
    };
    Ok(reads
        .catalog
        .with_properties(id, [("potent_sulfur_state", state)])?)
}

fn scaffold_distance<V: BlockView>(
    reads: &mut Reads<'_, V>,
    at: Position,
) -> Result<u8, BuildError> {
    let below = reads.get(step(at, Direction::Down)?)?;
    let mut distance = 7;
    if short(below) == "scaffolding" {
        distance = below.count("distance");
    } else if below.sturdy(Direction::Up) {
        return Ok(0);
    }
    for side in Direction::HORIZONTAL {
        let beside = reads.get(step(at, side)?)?;
        if short(beside) == "scaffolding" {
            distance = distance.min(beside.count("distance") + 1);
        }
    }
    Ok(distance)
}

fn scaffold_bottom<V: BlockView>(
    reads: &mut Reads<'_, V>,
    at: Position,
    distance: u8,
) -> Result<bool, BuildError> {
    Ok(distance > 0 && short(reads.get(step(at, Direction::Down)?)?) != "scaffolding")
}

/// The cell that a scaffold is built on to when one is clicked.
pub(super) fn scaffold_target<V: BlockView>(
    reads: &mut Reads<'_, V>,
    ctx: &Context,
) -> Result<Option<(Position, Direction)>, BuildError> {
    if short(reads.get(ctx.at)?) != "scaffolding" {
        return Ok((scaffold_distance(reads, ctx.at)? < 7).then_some((ctx.at, ctx.face)));
    }
    let side = if ctx.secondary {
        ctx.face
    } else if ctx.face == Direction::Up {
        ctx.horizontal()
    } else {
        Direction::Up
    };
    let mut at = step(ctx.at, side)?;
    let mut reach = 0;
    while reach < 7 && reads.bounds.contains(at) {
        let state = reads.get(at)?;
        if short(state) != "scaffolding" {
            return Ok(gives_way(state, ctx).then_some((at, side)));
        }
        at = step(at, side)?;
        reach += i32::from(side.horizontal());
    }
    Ok(None)
}

fn is_speleothem(state: State<'_>, tip: Direction) -> bool {
    matches!(short(state), "pointed_dripstone" | "sulfur_spike")
        && state.side("vertical_direction") == Some(tip)
}

fn speleothem_holds<V: BlockView>(
    reads: &mut Reads<'_, V>,
    at: Position,
    block: State<'_>,
    tip: Direction,
) -> Result<bool, BuildError> {
    let root = reads.get(step(at, tip.opposite())?)?;
    Ok(root.sturdy(tip) || (is_speleothem(root, tip) && root.key() == block.key()))
}

fn speleothem_thickness<V: BlockView>(
    reads: &mut Reads<'_, V>,
    at: Position,
    block: State<'_>,
    tip: Direction,
    merge: bool,
) -> Result<&'static str, BuildError> {
    let ahead = reads.get(step(at, tip)?)?;
    if is_speleothem(ahead, tip.opposite()) && ahead.key() == block.key() {
        let merged = merge || ahead.property("thickness") == Some("tip_merge");
        return Ok(if merged { "tip_merge" } else { "tip" });
    }
    if !is_speleothem(ahead, tip) {
        return Ok("tip");
    }
    if matches!(ahead.property("thickness"), Some("tip" | "tip_merge")) {
        return Ok("frustum");
    }
    let root = reads.get(step(at, tip.opposite())?)?;
    Ok(if is_speleothem(root, tip) {
        "middle"
    } else {
        "base"
    })
}

fn joins_wall(neighbor: State<'_>, side: Direction) -> bool {
    let gate = neighbor.key().ends_with("_fence_gate")
        && neighbor.side("facing").map(Direction::axis) != Some(side.axis());
    neighbor.tagged("walls")
        || pane(neighbor.key())
        || gate
        || (!never_joins(neighbor) && neighbor.sturdy(side.opposite()))
}

/// Full blocks that fences, panes and walls still ignore.
pub(super) fn never_joins(state: State<'_>) -> bool {
    state.key().ends_with("_leaves")
        || state.key().ends_with("shulker_box")
        || matches!(
            short(state),
            "barrier" | "carved_pumpkin" | "jack_o_lantern" | "melon" | "pumpkin"
        )
}

/// Whether the block above lies on this part of a wall, in pixels.
fn wall_covered(above: State<'_>, area: [f64; 4]) -> bool {
    let Ok(boxes) = above.collision() else {
        return false;
    };
    let [x0, z0, x1, z1] = area.map(|value| value / 16.0);
    let step = 1.0 / 16.0;
    let mut x = x0 + step / 2.0;
    while x < x1 {
        let mut z = z0 + step / 2.0;
        while z < z1 {
            if !boxes.iter().any(|shape| {
                shape.min[1] <= 0.0
                    && shape.max[1] > 0.0
                    && (shape.min[0]..=shape.max[0]).contains(&x)
                    && (shape.min[2]..=shape.max[2]).contains(&z)
            }) {
                return false;
            }
            z += step;
        }
        x += step;
    }
    true
}

fn wall_shape(
    catalog: &Catalog,
    id: StateId,
    joined: [bool; 4],
    above: State<'_>,
) -> Result<StateId, BuildError> {
    const AREAS: [[f64; 4]; 4] = [
        [7.0, 0.0, 9.0, 9.0],
        [7.0, 7.0, 9.0, 16.0],
        [0.0, 7.0, 9.0, 9.0],
        [7.0, 7.0, 16.0, 9.0],
    ];
    let sides: [&str; 4] = std::array::from_fn(|index| {
        if !joined[index] {
            "none"
        } else if wall_covered(above, AREAS[index]) {
            "tall"
        } else {
            "low"
        }
    });
    let [north, south, west, east] = sides;
    let none = sides.map(|side| side == "none");
    let uneven = none == [true; 4] || none[0] != none[1] || none[2] != none[3];
    let post = if uneven || (above.tagged("walls") && above.is_on("up")) {
        true
    } else if (north == "tall" && south == "tall") || (east == "tall" && west == "tall") {
        false
    } else {
        above.tagged("wall_post_override") || wall_covered(above, [7.0, 7.0, 9.0, 9.0])
    };
    Ok(catalog.with_properties(
        id,
        [
            ("north", north),
            ("south", south),
            ("west", west),
            ("east", east),
            ("up", flag(post)),
        ],
    )?)
}

fn wall_state<V: BlockView>(
    reads: &mut Reads<'_, V>,
    at: Position,
    id: StateId,
) -> Result<StateId, BuildError> {
    let mut joined = [false; 4];
    for (index, side) in Direction::HORIZONTAL.into_iter().enumerate() {
        joined[index] = joins_wall(reads.get(step(at, side)?)?, side);
    }
    let above = reads.get(step(at, Direction::Up)?)?;
    wall_shape(reads.catalog, id, joined, above)
}

fn wall_update<V: BlockView>(
    reads: &mut Reads<'_, V>,
    at: Position,
    state: State<'_>,
    side: Direction,
    neighbor: State<'_>,
) -> Result<StateId, BuildError> {
    let joined = Direction::HORIZONTAL.map(|direction| {
        if direction == side {
            joins_wall(neighbor, side)
        } else {
            state.property(direction.name()) != Some("none")
        }
    });
    let above = reads.get(step(at, Direction::Up)?)?;
    wall_shape(reads.catalog, state.id(), joined, above)
}

/// Only plain rails with exactly three neighbors turn.
pub(super) fn turn_rail<V: BlockView>(
    reads: &mut Reads<'_, V>,
    at: Position,
    powered: bool,
) -> Result<(), BuildError> {
    let Some(rail) = Rail::load(reads, at)?.filter(|rail| !rail.straight) else {
        return Ok(());
    };
    let mut neighbors = 0;
    for side in Direction::HORIZONTAL {
        neighbors += usize::from(Rail::near(reads, step(at, side)?)?.is_some());
    }
    if neighbors != 3 {
        return Ok(());
    }
    let shape = reads.get(at)?.property("shape").ok_or(Error::Properties)?;
    let shape = shape.to_owned();
    rail.place(reads, &shape, powered)
}

/// One rail and the cells that it leads to.
struct Rail {
    at: Position,
    state: StateId,
    straight: bool,
    ends: Vec<Position>,
}

impl Rail {
    fn load<V: BlockView>(
        reads: &mut Reads<'_, V>,
        at: Position,
    ) -> Result<Option<Self>, BuildError> {
        let state = reads.get(at)?;
        if !state.tagged("rails") {
            return Ok(None);
        }
        let shape = state.property("shape").ok_or(Error::Properties)?;
        Ok(Some(Self {
            at,
            state: state.id(),
            straight: short(state) != "rail",
            ends: Self::ends(at, shape)?,
        }))
    }

    fn ends(at: Position, shape: &str) -> Result<Vec<Position>, BuildError> {
        if let Some(side) = shape.strip_prefix("ascending_").and_then(Direction::parse) {
            return Ok(vec![
                step(at, side.opposite())?,
                step(step(at, side)?, Direction::Up)?,
            ]);
        }
        shape
            .split('_')
            .filter_map(Direction::parse)
            .map(|side| step(at, side))
            .collect()
    }

    /// The rail in this column, one step up or down included.
    fn near<V: BlockView>(
        reads: &mut Reads<'_, V>,
        at: Position,
    ) -> Result<Option<Self>, BuildError> {
        for at in [at, step(at, Direction::Up)?, step(at, Direction::Down)?] {
            if let Some(rail) = Self::load(reads, at)? {
                return Ok(Some(rail));
            }
        }
        Ok(None)
    }

    fn leads_to(&self, at: Position) -> bool {
        self.ends.iter().any(|end| end.x == at.x && end.z == at.z)
    }

    fn accepts(&self, other: &Self) -> bool {
        self.leads_to(other.at) || self.ends.len() != 2
    }

    /// Forget ends without a rail that leads back.
    fn prune<V: BlockView>(&mut self, reads: &mut Reads<'_, V>) -> Result<(), BuildError> {
        let mut kept = Vec::new();
        for end in &self.ends {
            if let Some(rail) = Self::near(reads, *end)?
                && rail.leads_to(self.at)
            {
                kept.push(rail.at);
            }
        }
        self.ends = kept;
        Ok(())
    }

    fn open_to<V: BlockView>(
        &self,
        reads: &mut Reads<'_, V>,
        side: Direction,
    ) -> Result<bool, BuildError> {
        let Some(mut rail) = Self::near(reads, step(self.at, side)?)? else {
            return Ok(false);
        };
        rail.prune(reads)?;
        Ok(rail.accepts(self))
    }

    /// Lift a straight shape towards a rail one step higher.
    fn raised<V: BlockView>(
        &self,
        reads: &mut Reads<'_, V>,
        shape: &'static str,
    ) -> Result<&'static str, BuildError> {
        let candidates: &[(Direction, &'static str)] = match shape {
            "north_south" => &[
                (Direction::North, "ascending_north"),
                (Direction::South, "ascending_south"),
            ],
            "east_west" => &[
                (Direction::East, "ascending_east"),
                (Direction::West, "ascending_west"),
            ],
            _ => &[],
        };
        let mut shape = shape;
        for (side, raised) in candidates {
            let above = step(step(self.at, *side)?, Direction::Up)?;
            if reads.get(above)?.tagged("rails") {
                shape = raised;
            }
        }
        Ok(shape)
    }

    fn write<V: BlockView>(
        &mut self,
        reads: &mut Reads<'_, V>,
        shape: &str,
    ) -> Result<(), BuildError> {
        self.state = reads
            .catalog
            .with_properties(self.state, [("shape", shape)])?;
        reads.set(self.at, self.state)
    }

    fn connect<V: BlockView>(
        &mut self,
        reads: &mut Reads<'_, V>,
        other: Position,
    ) -> Result<(), BuildError> {
        self.ends.push(other);
        let mut open = [false; 4];
        for (index, side) in Direction::HORIZONTAL.into_iter().enumerate() {
            open[index] = self.leads_to(step(self.at, side)?);
        }
        let [north, south, west, east] = open;
        let mut shape = if west || east {
            "east_west"
        } else {
            "north_south"
        };
        if !self.straight {
            shape = match open {
                [false, true, false, true] => "south_east",
                [false, true, true, false] => "south_west",
                [true, false, true, false] => "north_west",
                [true, false, false, true] => "north_east",
                _ => shape,
            };
        }
        let _ = (north, south);
        let shape = self.raised(reads, shape)?;
        self.write(reads, shape)
    }

    fn place<V: BlockView>(
        mut self,
        reads: &mut Reads<'_, V>,
        shape: &str,
        powered: bool,
    ) -> Result<(), BuildError> {
        let mut open = [false; 4];
        for (index, side) in Direction::HORIZONTAL.into_iter().enumerate() {
            open[index] = self.open_to(reads, side)?;
        }
        let [north, south, west, east] = open;
        let (along, across) = (north || south, west || east);
        let initial = if shape == "east_west" {
            "east_west"
        } else {
            "north_south"
        };
        let mut shape = match (along, across) {
            (true, false) => "north_south",
            (false, true) => "east_west",
            _ => initial,
        };
        if !self.straight && along && across {
            shape = if powered && north && west {
                "north_west"
            } else if powered && north && east {
                "north_east"
            } else if powered && south && west {
                "south_west"
            } else if south && east {
                "south_east"
            } else if south && west {
                "south_west"
            } else if north && east {
                "north_east"
            } else {
                "north_west"
            };
        }
        let shape = self.raised(reads, shape)?;
        self.ends = Self::ends(self.at, shape)?;
        self.write(reads, shape)?;
        for end in self.ends.clone() {
            if let Some(mut rail) = Self::near(reads, end)? {
                rail.prune(reads)?;
                if rail.accepts(&self) {
                    rail.connect(reads, self.at)?;
                }
            }
        }
        Ok(())
    }
}
