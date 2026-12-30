//! Puts pieces together at their joints, as the official game does it.
use super::{
    library::{Element, Height, Jigsaw, Library, plain},
    sites::Terrain,
    template::{Bounds, Joint, Mirror, Point, Turn, carry},
};
use crate::{Result, loot::Dice};
use serde_json::Value;
use std::{
    collections::{BTreeMap, HashMap, VecDeque},
    sync::Arc,
};

/// The most pieces of one structure.
const MAX_PIECES: usize = 1024;

#[derive(Clone, Debug)]
pub(crate) struct Piece {
    pub(super) element: Arc<Element>,
    pub at: Point,
    pub turn: Turn,
    pub mirror: Mirror,
    pub pivot: [i32; 2],
    pub bounds: Bounds,
    /// How far the ground lies above its lowest layer.
    pub ground: i32,
    pub waterlog: bool,
    /// Which of several palettes it has.
    pub look: usize,
}

/// Free room: a box without the boxes that already stand in it.
struct Room {
    whole: Bounds,
    taken: Vec<Bounds>,
}

impl Room {
    fn fits(&self, piece: &Bounds) -> bool {
        self.whole.holds(piece) && !self.taken.iter().any(|taken| taken.touches(piece))
    }
}

struct Open {
    piece: usize,
    room: usize,
    depth: u32,
}

fn shuffle<T>(list: &mut [T], dice: &mut Dice) {
    for index in (1..list.len()).rev() {
        list.swap(index, dice.below(index as u32 + 1) as usize);
    }
}

fn turns(dice: &mut Dice) -> [Turn; 4] {
    let mut turns = [0, 1, 2, 3].map(Turn);
    shuffle(&mut turns, dice);
    turns
}

fn add(a: Point, b: Point) -> Point {
    std::array::from_fn(|axis| a[axis] + b[axis])
}

/// The pools that stand for others in this one structure.
fn aliases(list: &[Value], dice: &mut Dice) -> HashMap<String, String> {
    let mut out = HashMap::new();
    let name = |value: &Value| plain(value.as_str().unwrap_or_default()).to_owned();
    for entry in list {
        match plain(entry["type"].as_str().unwrap_or_default()) {
            "direct" => {
                out.insert(name(&entry["alias"]), name(&entry["target"]));
            }
            "random" => {
                if let Some(target) = weighted(&entry["targets"], dice) {
                    out.insert(name(&entry["alias"]), name(target));
                }
            }
            "random_group" => {
                if let Some(group) = weighted(&entry["groups"], dice).and_then(Value::as_array) {
                    out.extend(aliases(group, dice));
                }
            }
            _ => {}
        }
    }
    out
}

fn weighted<'a>(list: &'a Value, dice: &mut Dice) -> Option<&'a Value> {
    let list = list.as_array()?;
    let weight = |entry: &Value| entry["weight"].as_u64().unwrap_or(1) as u32;
    let mut left = dice.below(list.iter().map(weight).sum());
    for entry in list {
        if left < weight(entry) {
            return entry.get("data");
        }
        left -= weight(entry);
    }
    None
}

impl Library {
    /// The joints of an element, the important ones first.
    fn joints(&self, element: &Element, turn: Turn, dice: &mut Dice) -> Result<Vec<Joint>> {
        let mut joints = match element {
            Element::Empty | Element::Drawn(..) | Element::Shaft(_) | Element::Treasure => {
                Vec::new()
            }
            Element::Single { location, .. } => self.template(location)?.joints(turn),
            Element::List(elements, _) => match elements.first() {
                Some(first) => return self.joints(first, turn, dice),
                None => Vec::new(),
            },
            // It hangs at one joint that looks down.
            Element::Feature(..) => vec![Joint {
                at: [0; 3],
                front: [0, -1, 0],
                top: carry([0, 0, 1], Mirror::None, turn, [0, 0]),
                name: "minecraft:bottom".into(),
                target: "minecraft:empty".into(),
                pool: "empty".into(),
                rollable: true,
                selection: 0,
                placement: 0,
            }],
        };
        shuffle(&mut joints, dice);
        joints.sort_by_key(|joint| std::cmp::Reverse(joint.selection));
        Ok(joints)
    }

    pub(super) fn bounds(&self, element: &Element, at: Point, turn: Turn) -> Result<Bounds> {
        Ok(Bounds::of(
            self.size(element)?,
            at,
            Mirror::None,
            turn,
            [0, 0],
        ))
    }

    /// Plans a structure that begins in the corner of a chunk or, with a
    /// place, exactly there.
    pub(super) fn assemble(
        &self,
        plan: &Jigsaw,
        corner: [i32; 2],
        place: Option<Point>,
        terrain: &dyn Terrain,
        dice: &mut Dice,
    ) -> Result<Vec<Piece>> {
        let aliases = aliases(&plan.aliases, dice);
        let named = |name: &str| {
            let name = plain(name);
            aliases.get(name).map_or(name, String::as_str).to_owned()
        };
        let y = match plan.height {
            Height::Constant(y) => y,
            Height::Between(low, high) => low + dice.below((high - low + 1).max(1) as u32) as i32,
        };
        let [x, y, z] = place.unwrap_or([corner[0], y, corner[1]]);
        let turn = Turn(dice.below(4) as u8);
        let Some(pool) = self.pool(&named(&plan.pool)) else {
            return Err(format!("Unknown template pool {}", plan.pool).into());
        };
        if pool.elements.is_empty() {
            return Ok(Vec::new());
        }
        let element = &pool.elements[dice.below(pool.elements.len() as u32) as usize];
        if matches!(**element, Element::Empty) {
            return Ok(Vec::new());
        }
        // One joint may have to stand at the place instead of the corner.
        let shift = match &plan.start {
            Some(name) => {
                let joints = self.joints(element, turn, dice)?;
                let Some(joint) = joints.iter().find(|joint| joint.name == *name) else {
                    return Ok(Vec::new());
                };
                joint.at
            }
            None => [0; 3],
        };
        let mut at = [x - shift[0], y - shift[1], z - shift[2]];
        let bounds = self.bounds(element, at, turn)?;
        let center = [0, 2].map(|axis| (bounds.min[axis] + bounds.max[axis]) / 2);
        if plan.projected && place.is_none() {
            let up = y + terrain.surface(center[0], center[1]) + 1 - (bounds.min[1] + 1);
            at[1] += up;
        }
        let bounds = self.bounds(element, at, turn)?;
        let middle = bounds.min[1] + 1;
        let reach = plan.reach;
        let [low, high] = terrain.heights();
        if plan.padding > 0
            && (bounds.min[1] < low + plan.padding || bounds.max[1] > high - plan.padding)
        {
            return Ok(Vec::new());
        }
        let mut pieces = vec![Piece {
            element: Arc::clone(element),
            at,
            turn,
            mirror: Mirror::None,
            pivot: [0, 0],
            bounds,
            ground: 1,
            waterlog: plan.waterlog,
            look: 0,
        }];
        if plan.size == 0 {
            return Ok(pieces);
        }
        let mut rooms = vec![Room {
            whole: Bounds {
                min: [
                    center[0] - reach,
                    (middle - reach).max(low + plan.padding),
                    center[1] - reach,
                ],
                max: [
                    center[0] + reach,
                    (middle + reach).min(high - plan.padding),
                    center[1] + reach,
                ],
            },
            taken: vec![bounds],
        }];
        // Pieces behind important joints go on first.
        let mut open = BTreeMap::<std::cmp::Reverse<i32>, VecDeque<Open>>::new();
        open.entry(std::cmp::Reverse(0))
            .or_default()
            .push_back(Open {
                piece: 0,
                room: 0,
                depth: 0,
            });
        while let Some(mut entry) = open.first_entry() {
            let Some(next) = entry.get_mut().pop_front() else {
                entry.remove();
                continue;
            };
            for (piece, room, priority) in
                self.grow(plan, &next, &named, &mut pieces, &mut rooms, terrain, dice)?
            {
                if next.depth < plan.size {
                    let queue = open.entry(std::cmp::Reverse(priority)).or_default();
                    queue.push_back(Open {
                        piece,
                        room,
                        depth: next.depth + 1,
                    });
                }
            }
            if pieces.len() >= MAX_PIECES {
                break;
            }
        }
        Ok(pieces)
    }

    /// Adds a piece to every joint of one piece that has room.
    #[allow(clippy::too_many_arguments)]
    fn grow(
        &self,
        plan: &Jigsaw,
        open: &Open,
        named: &impl Fn(&str) -> String,
        pieces: &mut Vec<Piece>,
        rooms: &mut Vec<Room>,
        terrain: &dyn Terrain,
        dice: &mut Dice,
    ) -> Result<Vec<(usize, usize, i32)>> {
        let base = pieces[open.piece].clone();
        let mut inner = None;
        let mut added = Vec::new();
        'joints: for joint in self.joints(&base.element, base.turn, dice)? {
            let from = add(base.at, joint.at);
            let to = add(from, joint.front);
            let above = from[1] - base.bounds.min[1];
            let mut surface = None;
            let Some(pool) = self.pool(&named(&joint.pool)) else {
                continue;
            };
            let fallback = self.pool(&named(&pool.fallback));
            let room = if base.bounds.contains(to) {
                *inner.get_or_insert_with(|| {
                    rooms.push(Room {
                        whole: base.bounds,
                        taken: Vec::new(),
                    });
                    rooms.len() - 1
                })
            } else {
                open.room
            };
            let mut choice = Vec::new();
            if open.depth != plan.size {
                choice.extend(&pool.elements);
                shuffle(&mut choice, dice);
            }
            if let Some(fallback) = fallback {
                let start = choice.len();
                choice.extend(&fallback.elements);
                shuffle(&mut choice[start..], dice);
            }
            // The same element failed already in all its turns.
            let mut failed: Vec<*const Element> = Vec::new();
            for element in choice {
                if matches!(**element, Element::Empty) {
                    break;
                }
                if failed.contains(&Arc::as_ptr(element)) {
                    continue;
                }
                for turn in turns(dice) {
                    let others = self.joints(element, turn, dice)?;
                    let loose = self.bounds(element, [0; 3], turn)?;
                    let mut taller = 0;
                    if plan.expansion && loose.height() <= 16 {
                        for other in &others {
                            if loose.contains(add(other.at, other.front))
                                && let Some(pool) = self.pool(&named(&other.pool))
                            {
                                taller = taller.max(self.tallest(pool)?);
                                if let Some(next) = self.pool(&named(&pool.fallback)) {
                                    taller = taller.max(self.tallest(next)?);
                                }
                            }
                        }
                    }
                    for other in &others {
                        if other.front != joint.front.map(|axis| -axis)
                            || !(joint.rollable || joint.top == other.top)
                            || joint.target != other.name
                        {
                            continue;
                        }
                        let mut at: Point = std::array::from_fn(|axis| to[axis] - other.at[axis]);
                        let lift = above - other.at[1] + joint.front[1];
                        let bottom = if base.element.rigid() && element.rigid() {
                            base.bounds.min[1] + lift
                        } else {
                            let ground = *surface
                                .get_or_insert_with(|| terrain.surface(from[0], from[2]) + 1);
                            ground - other.at[1]
                        };
                        let bounds = self.bounds(element, at, turn)?;
                        let up = bottom - bounds.min[1];
                        at[1] += up;
                        let mut bounds = bounds.moved([0, up, 0]);
                        if taller > 0 {
                            let height = (taller + 1).max(bounds.max[1] - bounds.min[1]);
                            bounds.max[1] = bounds.max[1].max(bounds.min[1] + height);
                        }
                        if !rooms[room].fits(&bounds) {
                            continue;
                        }
                        rooms[room].taken.push(bounds);
                        pieces.push(Piece {
                            element: Arc::clone(element),
                            at,
                            turn,
                            mirror: Mirror::None,
                            pivot: [0, 0],
                            bounds,
                            ground: if element.rigid() {
                                base.ground - lift
                            } else {
                                1
                            },
                            waterlog: plan.waterlog,
                            look: 0,
                        });
                        added.push((pieces.len() - 1, room, joint.placement));
                        if pieces.len() >= MAX_PIECES {
                            return Ok(added);
                        }
                        continue 'joints;
                    }
                }
                failed.push(Arc::as_ptr(element));
            }
        }
        Ok(added)
    }
}
