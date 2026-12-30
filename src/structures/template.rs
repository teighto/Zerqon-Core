//! One building block of a structure, and how it turns.
use crate::{Result, nbt::Nbt};
use std::{
    collections::{BTreeMap, HashMap},
    sync::{Arc, Mutex},
};
use zerqon_blocks::{Catalog, StateId};

pub(super) type Point = [i32; 3];

/// Quarter turns clockwise, seen from above.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub(crate) struct Turn(pub u8);

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub(crate) enum Mirror {
    #[default]
    None,
    /// Swaps south and north.
    LeftRight,
    /// Swaps west and east.
    FrontBack,
}

pub(super) fn carry([x, y, z]: Point, mirror: Mirror, turn: Turn, [px, pz]: [i32; 2]) -> Point {
    let (x, z) = match mirror {
        Mirror::None => (x, z),
        Mirror::LeftRight => (x, -z),
        Mirror::FrontBack => (-x, z),
    };
    match turn.0 % 4 {
        0 => [x, y, z],
        1 => [px + pz - z, y, pz - px + x],
        2 => [px + px - x, y, pz + pz - z],
        _ => [px - pz + z, y, px + pz - x],
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct Bounds {
    pub min: Point,
    /// The last block, not the one after it.
    pub max: Point,
}

impl Bounds {
    pub(super) fn of(size: Point, at: Point, mirror: Mirror, turn: Turn, pivot: [i32; 2]) -> Self {
        let far = carry(size.map(|side| (side - 1).max(0)), mirror, turn, pivot);
        let near = carry([0; 3], mirror, turn, pivot);
        Self {
            min: std::array::from_fn(|axis| at[axis] + near[axis].min(far[axis])),
            max: std::array::from_fn(|axis| at[axis] + near[axis].max(far[axis])),
        }
    }
    pub(crate) fn contains(&self, at: Point) -> bool {
        (0..3).all(|axis| (self.min[axis]..=self.max[axis]).contains(&at[axis]))
    }
    pub(super) fn touches(&self, other: &Self) -> bool {
        (0..3).all(|axis| self.min[axis] <= other.max[axis] && other.min[axis] <= self.max[axis])
    }
    /// Every block of it.
    pub(super) fn cells(&self) -> impl Iterator<Item = Point> + use<> {
        let ([x0, y0, z0], [x1, y1, z1]) = (self.min, self.max);
        (y0..=y1).flat_map(move |y| (x0..=x1).flat_map(move |x| (z0..=z1).map(move |z| [x, y, z])))
    }
    pub(super) fn holds(&self, other: &Self) -> bool {
        self.contains(other.min) && self.contains(other.max)
    }
    pub(super) fn join(&self, other: &Self) -> Self {
        Self {
            min: std::array::from_fn(|axis| self.min[axis].min(other.min[axis])),
            max: std::array::from_fn(|axis| self.max[axis].max(other.max[axis])),
        }
    }
    pub(super) fn moved(&self, by: Point) -> Self {
        Self {
            min: std::array::from_fn(|axis| self.min[axis] + by[axis]),
            max: std::array::from_fn(|axis| self.max[axis] + by[axis]),
        }
    }
    pub(super) fn height(&self) -> i32 {
        self.max[1] - self.min[1] + 1
    }
    /// Whether any of its columns lies in this chunk.
    pub(super) fn in_chunk(&self, x: i32, z: i32) -> bool {
        self.min[0] <= x * 16 + 15
            && self.max[0] >= x * 16
            && self.min[2] <= z * 16 + 15
            && self.max[2] >= z * 16
    }
}

/// A connection to the next piece.
#[derive(Clone, Debug)]
pub(super) struct Joint {
    pub at: Point,
    pub front: Point,
    pub top: Point,
    pub name: String,
    pub target: String,
    pub pool: String,
    pub rollable: bool,
    /// Which joints of a piece go first, and which pieces.
    pub selection: i32,
    pub placement: i32,
}

#[derive(Clone, Debug)]
pub(super) struct Cell {
    pub at: Point,
    /// A number in the palette.
    pub kind: u16,
    pub data: Option<Arc<Nbt>>,
}

#[derive(Clone, Debug)]
pub(super) struct Being {
    pub at: [f64; 3],
    pub data: Arc<Nbt>,
}

type Palette = Arc<[StateId]>;

#[derive(Debug)]
pub(super) struct Template {
    pub size: Point,
    pub cells: Vec<Cell>,
    /// Different looks of the same shape.
    pub palettes: Vec<Palette>,
    pub joints: Vec<Joint>,
    /// What stands in place of a joint in the end.
    pub finals: HashMap<Point, StateId>,
    /// Structure blocks with a word for the program.
    pub marks: Vec<(Point, String)>,
    pub beings: Vec<Being>,
    turned: Mutex<HashMap<(usize, Mirror, Turn), Palette>>,
}

/// `minecraft:oak_log[axis=x]`
pub(super) fn parse_state(blocks: &Catalog, text: &str) -> Result<StateId> {
    let (name, rest) = text.split_once('[').unwrap_or((text, ""));
    let name = if name.contains(':') {
        name.to_owned()
    } else {
        format!("minecraft:{name}")
    };
    // Some have data behind the state, which no template needs.
    let rest = rest.split_once(']').map_or("", |(inside, _)| inside);
    let name = name.split_once('{').map_or(name.as_str(), |(name, _)| name);
    let properties: BTreeMap<_, _> = rest
        .split(',')
        .filter_map(|pair| pair.split_once('='))
        .map(|(key, value)| (key.trim().to_owned(), value.trim().to_owned()))
        .collect();
    Ok(blocks.resolve(name, &properties)?)
}

fn point(value: Option<&Nbt>) -> Result<Point> {
    let items = value.map(Nbt::items).unwrap_or_default();
    let numbers: Vec<_> = items.iter().filter_map(Nbt::number).collect();
    match numbers[..] {
        [x, y, z] => Ok([x as i32, y as i32, z as i32]),
        _ => Err("a structure has no position".into()),
    }
}

pub(super) fn side(name: &str) -> Point {
    match name {
        "up" => [0, 1, 0],
        "down" => [0, -1, 0],
        "north" => [0, 0, -1],
        "south" => [0, 0, 1],
        "west" => [-1, 0, 0],
        _ => [1, 0, 0],
    }
}

fn side_name(side: Point) -> &'static str {
    match side {
        [0, 1, 0] => "up",
        [0, -1, 0] => "down",
        [0, 0, -1] => "north",
        [0, 0, 1] => "south",
        [-1, 0, 0] => "west",
        _ => "east",
    }
}

impl Template {
    pub(super) fn read(source: &Nbt, blocks: &Catalog) -> Result<Self> {
        let palette = |list: &Nbt| -> Result<Palette> {
            list.items()
                .iter()
                .map(|entry| {
                    let field = |new, old| entry.get(new).or_else(|| entry.get(old));
                    let name = field("id", "Name").and_then(Nbt::text);
                    let properties = field("properties", "Properties").and_then(Nbt::fields);
                    let properties = properties
                        .into_iter()
                        .flatten()
                        .filter_map(|(key, value)| Some((key.clone(), value.text()?.to_owned())))
                        .collect();
                    let name = name.ok_or("a structure block has no name")?;
                    Ok(blocks.resolve(name, &properties)?)
                })
                .collect()
        };
        let palettes = match source.get("palettes") {
            Some(list) => list.items().iter().map(palette).collect::<Result<_>>()?,
            None => vec![palette(
                source.get("palette").ok_or("a structure has no palette")?,
            )?],
        };
        let first: &Palette = palettes.first().ok_or("a structure has no palette")?;
        let mut cells = Vec::new();
        let mut joints = Vec::new();
        let mut finals = HashMap::new();
        let mut marks = Vec::new();
        for entry in source.get("blocks").map(Nbt::items).unwrap_or_default() {
            let at = point(entry.get("pos"))?;
            let kind = entry.get("state").and_then(Nbt::number).unwrap_or(0.0) as u16;
            let state = *first
                .get(usize::from(kind))
                .ok_or("a structure lacks a block")?;
            let state = blocks.state(state)?;
            let data = entry.get("nbt");
            let word = |key: &str| {
                let text = data.and_then(|data| data.get(key)).and_then(Nbt::text);
                text.unwrap_or_default().to_owned()
            };
            match state.key() {
                "minecraft:structure_void" => continue,
                "minecraft:structure_block" => {
                    marks.push((at, word("metadata")));
                    continue;
                }
                "minecraft:jigsaw" => {
                    let facing = state.property("orientation").unwrap_or("north_up");
                    let (front, top) = facing.split_once('_').unwrap_or(("north", "up"));
                    let number = |key: &str| {
                        let value = data.and_then(|data| data.get(key));
                        value.and_then(Nbt::number).unwrap_or(0.0) as i32
                    };
                    let joint = word("joint");
                    joints.push(Joint {
                        at,
                        front: side(front),
                        top: side(top),
                        name: word("name"),
                        target: word("target"),
                        pool: word("pool"),
                        // Upright joints turn freely unless they say otherwise.
                        rollable: joint == "rollable"
                            || joint.is_empty() && matches!(front, "up" | "down"),
                        selection: number("selection_priority"),
                        placement: number("placement_priority"),
                    });
                    let end = word("final_state");
                    let end = if end.is_empty() {
                        "minecraft:air"
                    } else {
                        &end
                    };
                    if end == "minecraft:structure_void" {
                        continue;
                    }
                    finals.insert(at, parse_state(blocks, end)?);
                }
                _ => {}
            }
            cells.push(Cell {
                at,
                kind,
                data: data.map(|data| Arc::new(data.clone())),
            });
        }
        let beings = source.get("entities").map(Nbt::items).unwrap_or_default();
        let beings = beings
            .iter()
            .filter_map(|entry| {
                let at: Vec<_> = entry
                    .get("pos")?
                    .items()
                    .iter()
                    .filter_map(Nbt::number)
                    .collect();
                Some(Being {
                    at: at.try_into().ok()?,
                    data: Arc::new(entry.get("nbt")?.clone()),
                })
            })
            .collect();
        Ok(Self {
            size: point(source.get("size"))?,
            cells,
            palettes,
            joints,
            finals,
            marks,
            beings,
            turned: Mutex::default(),
        })
    }

    /// The palette after a turn.
    pub(super) fn palette(
        &self,
        look: usize,
        mirror: Mirror,
        turn: Turn,
        blocks: &Catalog,
    ) -> Result<Palette> {
        let look = look % self.palettes.len().max(1);
        let mut turned = self.turned.lock().map_err(|_| "palette lock poisoned")?;
        if let Some(palette) = turned.get(&(look, mirror, turn)) {
            return Ok(Arc::clone(palette));
        }
        let palette: Palette = self.palettes[look]
            .iter()
            .map(|state| turn_state(blocks, *state, mirror, turn))
            .collect::<Result<_>>()?;
        turned.insert((look, mirror, turn), Arc::clone(&palette));
        Ok(palette)
    }

    pub(super) fn joints(&self, turn: Turn) -> Vec<Joint> {
        self.joints
            .iter()
            .map(|joint| {
                let around = |at| carry(at, Mirror::None, turn, [0, 0]);
                Joint {
                    at: around(joint.at),
                    front: around(joint.front),
                    top: around(joint.top),
                    ..joint.clone()
                }
            })
            .collect()
    }
}

/// The state that a block has after the building around it was turned.
pub(super) fn turn_state(
    blocks: &Catalog,
    id: StateId,
    mirror: Mirror,
    turn: Turn,
) -> Result<StateId> {
    if mirror == Mirror::None && turn.0 == 0 {
        return Ok(id);
    }
    let state = blocks.state(id)?;
    let around = |name: &str| side_name(carry(side(name), mirror, turn, [0, 0]));
    let old: Vec<(&str, &str)> = state.properties().collect();
    let mut new: Vec<(&str, String)> = Vec::new();
    for &(key, value) in &old {
        match key {
            "north" | "south" | "east" | "west" => new.push((around(key), value.to_owned())),
            "facing" | "horizontal_facing" => new.push((key, around(value).to_owned())),
            "axis" if turn.0 % 2 == 1 => {
                let value = match value {
                    "x" => "z",
                    "z" => "x",
                    other => other,
                };
                new.push((key, value.to_owned()));
            }
            "rotation" => {
                let angle: i32 = value.parse().unwrap_or(0);
                let angle = match mirror {
                    Mirror::None => angle,
                    Mirror::LeftRight => 24 - angle,
                    Mirror::FrontBack => 16 - angle,
                };
                let angle = (angle + i32::from(turn.0) * 4).rem_euclid(16);
                new.push((key, angle.to_string()));
            }
            "orientation" => {
                let (front, top) = value.split_once('_').unwrap_or((value, "up"));
                new.push((key, format!("{}_{}", around(front), around(top))));
            }
            // Only rails have shapes that name directions.
            "shape" if value.contains("north") || value.contains("east") => {
                new.push((key, rail(value, &around)));
            }
            "shape" if mirror != Mirror::None && value != "straight" => {
                new.push((key, other_hand(value)));
            }
            "hinge" if mirror != Mirror::None => new.push((key, other_hand(value))),
            "type" if mirror != Mirror::None && matches!(value, "left" | "right") => {
                new.push((key, other_hand(value)));
            }
            _ => {}
        }
    }
    let new = new.iter().map(|(key, value)| (*key, value.as_str()));
    Ok(blocks.with_properties(id, new)?)
}

fn other_hand(value: &str) -> String {
    if value.contains("left") {
        value.replace("left", "right")
    } else {
        value.replace("right", "left")
    }
}

fn rail(value: &str, around: &impl Fn(&str) -> &'static str) -> String {
    if let Some(high) = value.strip_prefix("ascending_") {
        return format!("ascending_{}", around(high));
    }
    let (first, second) = value.split_once('_').unwrap_or((value, value));
    let sides = [around(first), around(second)];
    for name in [
        "north_south",
        "east_west",
        "south_east",
        "south_west",
        "north_west",
        "north_east",
    ] {
        if sides.iter().all(|side| name.contains(side)) {
            return name.to_owned();
        }
    }
    value.to_owned()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn turned(name: &str, mirror: Mirror, turn: u8) -> String {
        let blocks = Catalog::embedded().unwrap();
        let state = parse_state(&blocks, name).unwrap();
        let state = turn_state(&blocks, state, mirror, Turn(turn)).unwrap();
        let state = blocks.state(state).unwrap();
        let mut out: Vec<_> = state
            .properties()
            .map(|(key, value)| format!("{key}={value}"))
            .collect();
        out.sort();
        out.join(",")
    }

    #[test]
    fn blocks_turn_with_their_building() {
        let none = Mirror::None;
        assert_eq!(turned("oak_log[axis=x]", none, 1), "axis=z");
        assert_eq!(turned("oak_log[axis=y]", none, 1), "axis=y");
        let fence = turned("oak_fence[north=true,east=false]", none, 1);
        assert!(fence.contains("east=true") && fence.contains("north=false"));
        let stairs = "oak_stairs[facing=north,shape=inner_left]";
        assert!(turned(stairs, none, 3).contains("facing=west"));
        let back = turned(stairs, Mirror::LeftRight, 0);
        assert!(back.contains("facing=south") && back.contains("shape=inner_right"));
        assert!(turned("oak_sign[rotation=15]", none, 1).contains("rotation=3"));
        assert!(turned("rail[shape=south_east]", none, 1).contains("shape=south_west"));
        assert!(turned("rail[shape=ascending_east]", none, 2).contains("shape=ascending_west"));
    }

    #[test]
    fn turned_boxes_keep_their_size() {
        for turn in 0..4 {
            let bounds = Bounds::of([3, 5, 7], [10, 60, -4], Mirror::None, Turn(turn), [0, 0]);
            let far = carry([2, 4, 6], Mirror::None, Turn(turn), [0, 0]);
            assert!(bounds.contains([10 + far[0], 60 + far[1], far[2] - 4]));
            let sides = [0, 2].map(|axis| bounds.max[axis] - bounds.min[axis] + 1);
            let wanted = if turn % 2 == 0 { [3, 7] } else { [7, 3] };
            assert_eq!((sides, bounds.height()), (wanted, 5));
        }
    }
}
