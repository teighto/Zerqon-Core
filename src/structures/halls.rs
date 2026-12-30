//! Strongholds and nether fortresses: rooms that lead to further rooms.
use super::{
    jigsaw::Piece,
    library::Element,
    template::{Bounds, Mirror, Point, Turn},
};
use crate::loot::Dice;
use std::sync::Arc;

/// The most rooms of one building.
const MAX_ROOMS: usize = 1024;

/// The side to which a room leads away from its entrance.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Way {
    North,
    South,
    West,
    East,
}

impl Way {
    pub(super) const ALL: [Self; 4] = [Self::North, Self::South, Self::West, Self::East];

    pub(super) fn any(dice: &mut Dice) -> Self {
        Self::ALL[dice.below(4) as usize]
    }

    pub(super) fn along_z(self) -> bool {
        matches!(self, Self::North | Self::South)
    }

    /// How blocks turn that were drawn towards the south.
    pub(super) fn look(self) -> (Mirror, Turn) {
        match self {
            Self::North => (Mirror::None, Turn(0)),
            Self::South => (Mirror::LeftRight, Turn(0)),
            Self::West => (Mirror::LeftRight, Turn(1)),
            Self::East => (Mirror::None, Turn(1)),
        }
    }

    pub(super) fn of(piece: &Piece) -> Self {
        match (piece.mirror, piece.turn.0) {
            (Mirror::LeftRight, 0) => Self::South,
            (Mirror::LeftRight, _) => Self::West,
            (_, 1) => Self::East,
            _ => Self::North,
        }
    }
}

/// The box of a room whose entrance is at this place.
pub(super) fn oriented(
    [x, y, z]: Point,
    [ox, oy, oz]: Point,
    [wide, high, deep]: Point,
    way: Way,
) -> Bounds {
    let (low, high) = (y + oy, y + oy + high - 1);
    let (min, max) = match way {
        Way::North => (
            [x + ox, low, z - deep + 1 + oz],
            [x + ox + wide - 1, high, z + oz],
        ),
        Way::South => (
            [x + ox, low, z + oz],
            [x + ox + wide - 1, high, z + oz + deep - 1],
        ),
        Way::West => (
            [x - deep + 1 + oz, low, z + ox],
            [x + oz, high, z + ox + wide - 1],
        ),
        Way::East => (
            [x + oz, low, z + ox],
            [x + oz + deep - 1, high, z + ox + wide - 1],
        ),
    };
    Bounds { min, max }
}

/// A place inside a piece that was drawn, in the world.
pub(super) fn inside(bounds: &Bounds, way: Way, [x, y, z]: Point) -> Point {
    let y = bounds.min[1] + y;
    match way {
        Way::North => [bounds.min[0] + x, y, bounds.max[2] - z],
        Way::South => [bounds.min[0] + x, y, bounds.min[2] + z],
        Way::West => [bounds.max[0] - z, y, bounds.min[2] + x],
        Way::East => [bounds.min[0] + z, y, bounds.min[2] + x],
    }
}

/// One piece with an element that the program draws itself.
pub(super) fn piece(element: Element, bounds: Bounds, way: Way) -> Piece {
    let (mirror, turn) = way.look();
    Piece {
        element: Arc::new(element),
        at: bounds.min,
        turn,
        mirror,
        pivot: [0, 0],
        bounds,
        ground: 1,
        waterlog: false,
        look: 0,
    }
}

/// Where a building has another door.
#[derive(Clone, Copy, Debug)]
enum Exit {
    /// So many blocks aside, so many up.
    Ahead(i32, i32),
    /// So many blocks up, so many along.
    Left(i32, i32),
    Right(i32, i32),
}

impl Exit {
    fn of(self, bounds: &Bounds, way: Way) -> (Point, Way) {
        let ([x0, y, z0], [x1, _, z1]) = (bounds.min, bounds.max);
        match self {
            Self::Ahead(aside, up) => {
                let at = match way {
                    Way::North => [x0 + aside, y + up, z0 - 1],
                    Way::South => [x0 + aside, y + up, z1 + 1],
                    Way::West => [x0 - 1, y + up, z0 + aside],
                    Way::East => [x1 + 1, y + up, z0 + aside],
                };
                (at, way)
            }
            Self::Left(up, along) if way.along_z() => ([x0 - 1, y + up, z0 + along], Way::West),
            Self::Left(up, along) => ([x0 + along, y + up, z0 - 1], Way::North),
            Self::Right(up, along) if way.along_z() => ([x1 + 1, y + up, z0 + along], Way::East),
            Self::Right(up, along) => ([x0 + along, y + up, z1 + 1], Way::South),
        }
    }
}

/// How often a kind of room appears, and the box that it needs.
#[derive(Clone, Copy, Debug)]
struct Kind {
    name: &'static str,
    weight: u32,
    /// Zero for any number of them.
    most: u32,
    /// Whether it may follow itself.
    again: bool,
    /// Only so many rooms away from the beginning.
    after: u32,
    offset: Point,
    size: Point,
}

const fn kind(name: &'static str, [weight, most]: [u32; 2], offset: Point, size: Point) -> Kind {
    Kind {
        name,
        weight,
        most,
        again: false,
        after: 0,
        offset,
        size,
    }
}

const STRONGHOLD: [Kind; 11] = [
    kind("stronghold/straight", [40, 0], [-1, -1, 0], [5, 5, 7]),
    kind("stronghold/prison", [5, 5], [-1, -1, 0], [9, 5, 11]),
    kind("stronghold/left_turn", [20, 0], [-1, -1, 0], [5, 5, 5]),
    kind("stronghold/right_turn", [20, 0], [-1, -1, 0], [5, 5, 5]),
    kind("stronghold/room", [10, 6], [-4, -1, 0], [11, 7, 11]),
    kind("stronghold/stairs", [5, 5], [-1, -7, 0], [5, 11, 8]),
    kind("stronghold/spiral", [5, 5], [-1, -7, 0], [5, 11, 5]),
    kind("stronghold/crossing", [5, 4], [-4, -3, 0], [10, 9, 11]),
    kind("stronghold/store", [5, 4], [-1, -1, 0], [5, 5, 7]),
    Kind {
        after: 4,
        ..kind(TALL_LIBRARY, [10, 2], [-4, -1, 0], [14, 11, 15])
    },
    Kind {
        after: 5,
        ..kind(PORTAL, [20, 1], [-4, -1, 0], [11, 8, 16])
    },
];
const TALL_LIBRARY: &str = "stronghold/tall_library";
pub(super) const PORTAL: &str = "stronghold/portal";
pub(super) const FILLER: &str = "stronghold/filler";
pub(super) const BROKEN_END: &str = "fortress/end";
pub(super) const DOORS: [&str; 4] = ["open", "wood", "bars", "iron"];

const BRIDGES: [Kind; 6] = [
    Kind {
        again: true,
        ..kind("fortress/bridge", [30, 0], [-1, -3, 0], [5, 10, 19])
    },
    kind(
        "fortress/bridge_crossing",
        [10, 4],
        [-8, -3, 0],
        [19, 10, 19],
    ),
    kind("fortress/room", [10, 4], [-2, 0, 0], [7, 9, 7]),
    kind("fortress/stairs_room", [10, 3], [-2, 0, 0], [7, 11, 7]),
    kind("fortress/throne", [5, 2], [-2, 0, 0], [7, 8, 9]),
    kind("fortress/entrance", [5, 1], [-5, -3, 0], [13, 14, 13]),
];
const CASTLE: [Kind; 7] = [
    Kind {
        again: true,
        ..kind("fortress/corridor", [25, 0], [-1, 0, 0], [5, 7, 5])
    },
    kind("fortress/corridor_crossing", [15, 5], [-1, 0, 0], [5, 7, 5]),
    kind("fortress/corridor_right", [5, 10], [-1, 0, 0], [5, 7, 5]),
    kind("fortress/corridor_left", [5, 10], [-1, 0, 0], [5, 7, 5]),
    Kind {
        again: true,
        ..kind(
            "fortress/corridor_stairs",
            [10, 3],
            [-1, -7, 0],
            [5, 14, 10],
        )
    },
    kind("fortress/balcony", [7, 2], [-3, 0, 0], [9, 7, 9]),
    kind("fortress/wart_room", [5, 2], [-5, -3, 0], [13, 14, 13]),
];

#[derive(Clone, Debug)]
struct Room {
    name: &'static str,
    way: Way,
    bounds: Bounds,
    depth: u32,
    flags: Vec<&'static str>,
}

/// A building that still grows.
struct Halls<'a> {
    dice: &'a mut Dice,
    rooms: Vec<Room>,
    /// The kinds that are left, with how many of them stand already.
    left: Vec<Vec<(Kind, u32)>>,
    last: &'static str,
    /// Rooms whose doors nobody has opened yet.
    open: Vec<usize>,
}

impl<'a> Halls<'a> {
    fn new(dice: &'a mut Dice, kinds: &[&[Kind]], first: Room) -> Self {
        let kinds = kinds
            .iter()
            .map(|kinds| kinds.iter().map(|kind| (*kind, 0)).collect());
        Self {
            dice,
            rooms: vec![first],
            left: kinds.collect(),
            last: "",
            open: Vec::new(),
        }
    }

    fn free(&self, bounds: &Bounds) -> bool {
        !self.rooms.iter().any(|room| room.bounds.touches(bounds))
    }

    fn near_start(&self, at: Point) -> bool {
        let start = self.rooms[0].bounds.min;
        (at[0] - start[0]).abs() <= 112 && (at[2] - start[2]).abs() <= 112
    }

    /// The box of a kind, if it fits there.
    fn fits(&self, kind: &Kind, at: Point, way: Way) -> Option<Bounds> {
        let mut bounds = oriented(at, kind.offset, kind.size, way);
        if kind.name == TALL_LIBRARY && !self.free(&bounds) {
            bounds.max[1] -= 5;
        }
        (bounds.min[1] > 10 && self.free(&bounds)).then_some(bounds)
    }

    fn unfinished(&self, list: usize) -> bool {
        let mut left = self.left[list].iter();
        left.any(|(kind, stand)| kind.most > 0 && *stand < kind.most)
    }

    /// Chooses the next room by chance.
    fn choose(&mut self, list: usize, at: Point, way: Way, depth: u32) -> Option<Room> {
        let total: u32 = self.left[list].iter().map(|(kind, _)| kind.weight).sum();
        for _ in 0..5 {
            let mut luck = i64::from(self.dice.below(total));
            for index in 0..self.left[list].len() {
                let (kind, stand) = self.left[list][index];
                luck -= i64::from(kind.weight);
                if luck >= 0 {
                    continue;
                }
                if depth <= kind.after || self.last == kind.name && !kind.again {
                    break;
                }
                let Some(bounds) = self.fits(&kind, at, way) else {
                    continue;
                };
                self.last = kind.name;
                self.left[list][index].1 += 1;
                if kind.most > 0 && stand + 1 >= kind.most {
                    self.left[list].remove(index);
                }
                return Some(self.furnish(kind.name, bounds, way, depth));
            }
        }
        None
    }

    fn lucky(&mut self, one_in: u32) -> bool {
        self.dice.below(one_in) == 0
    }

    /// Decides what is special about a room.
    fn furnish(&mut self, name: &'static str, bounds: Bounds, way: Way, depth: u32) -> Room {
        let mut flags = Vec::new();
        if name.starts_with("stronghold") && name != PORTAL {
            flags.push(DOORS[self.dice.below(5).saturating_sub(1) as usize]);
        }
        let mut name = name;
        // Rooms are drawn from the south to the north and from the west to the east.
        let straight = matches!(way, Way::North | Way::East);
        match name {
            "stronghold/straight" => {
                flags.extend(self.lucky(2).then_some("left"));
                flags.extend(self.lucky(2).then_some("right"));
            }
            "stronghold/crossing" => {
                flags.extend(self.lucky(2).then_some("left"));
                flags.extend(self.lucky(2).then_some("left_high"));
                flags.extend(self.lucky(2).then_some("right"));
                flags.extend((!self.lucky(3)).then_some("right_high"));
            }
            "stronghold/room" => {
                let kinds = ["pillar", "fountain", "store"];
                flags.extend(kinds.get(self.dice.below(5) as usize));
            }
            "stronghold/left_turn" => flags.push(if straight { "left" } else { "right" }),
            "stronghold/right_turn" => flags.push(if straight { "right" } else { "left" }),
            "fortress/corridor_left" | "fortress/corridor_right" => {
                flags.extend(self.lucky(3).then_some("chest"));
            }
            TALL_LIBRARY if bounds.height() < 11 => name = "stronghold/library",
            _ => {}
        }
        Room {
            name,
            way,
            bounds,
            depth,
            flags,
        }
    }

    /// The doors of a room, and whether a castle lies behind them.
    fn exits(&mut self, room: &Room) -> Vec<(Exit, bool)> {
        use Exit::{Ahead, Left, Right};
        let has = |flag: &str| room.flags.contains(&flag);
        let far = matches!(room.way, Way::West | Way::North);
        let plain = |exits: &[Exit]| exits.iter().map(|exit| (*exit, false)).collect();
        let castle = |exits: &[Exit]| exits.iter().map(|exit| (*exit, true)).collect();
        match room.name {
            "stronghold/straight" => {
                let mut exits = vec![Ahead(1, 1)];
                exits.extend(has("left").then_some(Left(1, 2)));
                exits.extend(has("right").then_some(Right(1, 2)));
                plain(&exits)
            }
            "stronghold/prison" | "stronghold/stairs" | "stronghold/spiral"
            | "stronghold/store" => plain(&[Ahead(1, 1)]),
            "stronghold/left_turn" | "stronghold/right_turn" if has("left") => plain(&[Left(1, 1)]),
            "stronghold/left_turn" | "stronghold/right_turn" => plain(&[Right(1, 1)]),
            "stronghold/room" => plain(&[Ahead(4, 1), Left(1, 4), Right(1, 4)]),
            "stronghold/crossing" => {
                let (low, high) = if far { (5, 3) } else { (3, 5) };
                let mut exits = vec![Ahead(5, 1)];
                exits.extend(has("left").then_some(Left(low, 1)));
                exits.extend(has("left_high").then_some(Left(high, 7)));
                exits.extend(has("right").then_some(Right(low, 1)));
                exits.extend(has("right_high").then_some(Right(high, 7)));
                plain(&exits)
            }
            "fortress/bridge" => plain(&[Ahead(1, 3)]),
            "fortress/bridge_crossing" => plain(&[Ahead(8, 3), Left(3, 8), Right(3, 8)]),
            "fortress/room" => plain(&[Ahead(2, 0), Left(0, 2), Right(0, 2)]),
            "fortress/stairs_room" => plain(&[Right(6, 2)]),
            "fortress/entrance" => castle(&[Ahead(5, 3)]),
            "fortress/corridor" | "fortress/corridor_stairs" => castle(&[Ahead(1, 0)]),
            "fortress/corridor_crossing" => castle(&[Ahead(1, 0), Left(0, 1), Right(0, 1)]),
            "fortress/corridor_right" => castle(&[Right(0, 1)]),
            "fortress/corridor_left" => castle(&[Left(0, 1)]),
            "fortress/balcony" => {
                let along = if far { 5 } else { 1 };
                let (left, right) = (!self.lucky(8), !self.lucky(8));
                vec![(Left(0, along), left), (Right(0, along), right)]
            }
            "fortress/wart_room" => castle(&[Ahead(5, 3), Ahead(5, 11)]),
            _ => Vec::new(),
        }
    }

    /// Opens every door until nothing is left to add.
    fn grow(&mut self, mut next: impl FnMut(&mut Self, Point, Way, u32, bool) -> Option<Room>) {
        self.open.push(0);
        while !self.open.is_empty() && self.rooms.len() < MAX_ROOMS {
            let index = self.dice.below(self.open.len() as u32) as usize;
            let index = self.open.remove(index);
            let room = self.rooms[index].clone();
            for (exit, castle) in self.exits(&room) {
                let (at, way) = exit.of(&room.bounds, room.way);
                if let Some(room) = next(self, at, way, room.depth, castle) {
                    self.open.push(self.rooms.len());
                    self.rooms.push(room);
                }
            }
        }
    }

    fn whole(&self) -> Bounds {
        let bounds = self.rooms.iter().map(|room| room.bounds);
        bounds
            .reduce(|all, room| all.join(&room))
            .unwrap_or(self.rooms[0].bounds)
    }

    fn pieces(self, up: i32) -> Vec<Piece> {
        let rooms = self.rooms.into_iter().map(|room| {
            let element = Element::Drawn(room.name, room.flags.into());
            piece(element, room.bounds.moved([0, up, 0]), room.way)
        });
        rooms.collect()
    }
}

/// How far a building sinks so that it lies below the sea.
pub(super) fn below_sea(whole: &Bounds, sea: i32, bottom: i32, dice: &mut Dice) -> i32 {
    let highest = sea - 10;
    let mut top = whole.height() + bottom + 1;
    if top < highest {
        top += dice.below((highest - top) as u32) as i32;
    }
    top - whole.max[1]
}

/// A corridor that ends at a wall, if there is room for one.
fn filler(halls: &Halls<'_>, at: Point, way: Way) -> Option<Bounds> {
    let long = |steps: i32| oriented(at, [-1, -1, 0], [5, 5, steps], way);
    let bounds = long(4);
    let other = halls
        .rooms
        .iter()
        .find(|room| room.bounds.touches(&bounds))?;
    if other.bounds.min[1] != bounds.min[1] {
        return None;
    }
    let steps = (1..=2)
        .rev()
        .find(|steps| !other.bounds.touches(&long(*steps)))?;
    Some(long(steps + 1))
}

pub(super) fn stronghold(corner: [i32; 2], sea: i32, bottom: i32, dice: &mut Dice) -> Vec<Piece> {
    for _ in 0..200 {
        let way = Way::any(dice);
        let at = [corner[0] + 2, 64, corner[1] + 2];
        let first = Room {
            name: "stronghold/spiral",
            way,
            // It turns around its corner.
            bounds: Bounds {
                min: at,
                max: [at[0] + 4, at[1] + 10, at[2] + 4],
            },
            depth: 0,
            flags: vec![DOORS[0]],
        };
        let mut halls = Halls::new(dice, &[&STRONGHOLD], first);
        // The first stairs lead to a crossing.
        let mut imposed = Some(STRONGHOLD[7]);
        halls.grow(|halls, at, way, depth, _| {
            if depth > 50 || !halls.near_start(at) || !halls.unfinished(0) {
                return None;
            }
            let depth = depth + 1;
            if let Some(kind) = imposed.take()
                && let Some(bounds) = halls.fits(&kind, at, way)
            {
                return Some(halls.furnish(kind.name, bounds, way, depth));
            }
            if let Some(room) = halls.choose(0, at, way, depth) {
                return Some(room);
            }
            let bounds = filler(halls, at, way).filter(|bounds| bounds.min[1] > 1)?;
            Some(Room {
                name: FILLER,
                way,
                bounds,
                depth,
                flags: Vec::new(),
            })
        });
        if halls.rooms.iter().any(|room| room.name == PORTAL) {
            let up = below_sea(&halls.whole(), sea, bottom, halls.dice);
            return halls.pieces(up);
        }
    }
    Vec::new()
}

pub(super) fn fortress(corner: [i32; 2], dice: &mut Dice) -> Vec<Piece> {
    let way = Way::any(dice);
    let at = [corner[0] + 2, 64, corner[1] + 2];
    let first = Room {
        name: "fortress/bridge_crossing",
        way,
        bounds: Bounds {
            min: at,
            max: [at[0] + 18, at[1] + 9, at[2] + 18],
        },
        depth: 0,
        flags: Vec::new(),
    };
    let mut halls = Halls::new(dice, &[&BRIDGES, &CASTLE], first);
    halls.grow(|halls, at, way, depth, castle| {
        if !halls.near_start(at) {
            return None;
        }
        let (list, depth) = (usize::from(castle), depth + 1);
        if depth <= 30
            && halls.unfinished(list)
            && let Some(room) = halls.choose(list, at, way, depth)
        {
            return Some(room);
        }
        let bounds = oriented(at, [-1, -3, 0], [5, 10, 8], way);
        (bounds.min[1] > 10 && halls.free(&bounds)).then_some(Room {
            name: BROKEN_END,
            way,
            bounds,
            depth,
            flags: Vec::new(),
        })
    });
    let whole = halls.whole();
    let room = 70 - 48 + 1 - whole.height();
    let low = 48
        + if room > 1 {
            halls.dice.below(room as u32) as i32
        } else {
            0
        };
    halls.pieces(low - whole.min[1])
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Only a short corridor may reach into the wall of another room.
    fn apart(pieces: &[Piece]) -> bool {
        let filler = |piece: &&Piece| !matches!(&*piece.element, Element::Drawn(FILLER, _));
        let pieces: Vec<_> = pieces.iter().filter(filler).collect();
        pieces.iter().enumerate().all(|(index, piece)| {
            let mut others = pieces[index + 1..].iter();
            others.all(|other| !piece.bounds.touches(&other.bounds))
        })
    }

    fn names(pieces: &[Piece]) -> Vec<&'static str> {
        let names = pieces.iter().filter_map(|piece| match &*piece.element {
            Element::Drawn(name, _) => Some(*name),
            _ => None,
        });
        names.collect()
    }

    #[test]
    fn every_stronghold_has_one_portal_below_the_sea() {
        for seed in 0..60 {
            let pieces = stronghold([160, -320], 63, -64, &mut Dice::new(seed));
            let names = names(&pieces);
            assert!(pieces.len() > 10 && apart(&pieces), "{seed}");
            let portals = names.iter().filter(|name| **name == PORTAL).count();
            assert_eq!(portals, 1, "{seed}");
            assert!(names.iter().filter(|name| name.contains("library")).count() <= 2);
            for piece in &pieces {
                assert!(
                    piece.bounds.min[1] > -64 && piece.bounds.max[1] <= 53,
                    "{seed}"
                );
            }
        }
    }

    #[test]
    fn fortresses_grow_out_of_a_crossing() {
        let mut thrones = 0;
        for seed in 0..60 {
            let pieces = fortress([0, 0], &mut Dice::new(seed));
            let names = names(&pieces);
            assert_eq!(names[0], "fortress/bridge_crossing");
            assert!(pieces.len() > 5 && apart(&pieces), "{seed}");
            assert!(pieces.iter().all(|piece| piece.bounds.min[1] >= 48));
            thrones += names
                .iter()
                .filter(|name| **name == "fortress/throne")
                .count();
        }
        assert!(thrones > 20, "{thrones}");
    }

    #[test]
    fn rooms_lead_away_from_their_entrance() {
        for way in Way::ALL {
            let bounds = oriented([100, 60, 200], [-1, -1, 0], [5, 5, 7], way);
            // The entrance itself is one aside and one up.
            assert_eq!(inside(&bounds, way, [1, 1, 0]), [100, 60, 200], "{way:?}");
            let room = piece(Element::Empty, bounds, way);
            assert_eq!(Way::of(&room), way);
            let (at, on) = Exit::Ahead(1, 1).of(&bounds, way);
            assert_eq!(on, way);
            assert_eq!(at, inside(&bounds, way, [1, 1, 7]));
        }
    }
}
