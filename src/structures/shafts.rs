//! Abandoned mineshafts: corridors, crossings and stairs around one large room.
use super::{
    halls::{Way, below_sea, inside, piece},
    jigsaw::Piece,
    library::Element,
    raise::{Canvas, at_place},
    sites::Terrain,
    template::{Bounds, Point},
};
use crate::{Result, loot::Dice};
use zerqon_blocks::Direction;
use zerqon_entities::MobKind;

const MAX_PIECES: usize = 1024;

#[derive(Clone, Debug, PartialEq)]
pub(super) enum Part {
    /// With the openings towards its corridors, seen from its lowest corner.
    Room(Vec<Bounds>),
    Corridor {
        sections: i32,
        rails: bool,
        spiders: bool,
    },
    Crossing,
    Stairs,
}

#[derive(Clone, Debug, PartialEq)]
pub(super) struct Shaft {
    pub part: Part,
    /// Dark oak instead of oak.
    pub mesa: bool,
}

struct Tunnel {
    part: Part,
    bounds: Bounds,
    way: Way,
}

struct Mine<'a> {
    dice: &'a mut Dice,
    tunnels: Vec<Tunnel>,
}

impl Mine<'_> {
    fn free(&self, bounds: &Bounds) -> bool {
        let mut tunnels = self.tunnels.iter();
        !tunnels.any(|tunnel| tunnel.bounds.touches(bounds)) && self.tunnels.len() < MAX_PIECES
    }

    fn below(&mut self, limit: i32) -> i32 {
        self.dice.below(limit as u32) as i32
    }

    /// Digs on from a place, and says how large the next part is.
    fn dig(&mut self, at: Point, way: Way, depth: u32) -> Option<Bounds> {
        let start = self.tunnels[0].bounds.min;
        if depth > 8 || (at[0] - start[0]).abs() > 80 || (at[2] - start[2]).abs() > 80 {
            return None;
        }
        let ahead = |wide: [i32; 2], high: [i32; 2], deep: i32| {
            let (min, max) = match way {
                Way::North => ([wide[0], high[0], 1 - deep], [wide[1], high[1], 0]),
                Way::South => ([wide[0], high[0], 0], [wide[1], high[1], deep - 1]),
                Way::West => ([1 - deep, high[0], wide[0]], [0, high[1], wide[1]]),
                Way::East => ([0, high[0], wide[0]], [deep - 1, high[1], wide[1]]),
            };
            Bounds { min, max }.moved(at)
        };
        let (part, bounds) = match self.below(100) {
            80.. => {
                let high = if self.below(4) == 0 { 6 } else { 2 };
                (Part::Crossing, ahead([-1, 3], [0, high], 5))
            }
            70.. => (Part::Stairs, ahead([0, 2], [-5, 2], 9)),
            _ => {
                let longest = self.below(3) + 2;
                let mut lengths = (1..=longest).rev();
                let sections = lengths.find(|part| self.free(&ahead([0, 2], [0, 2], part * 5)))?;
                let rails = self.below(3) == 0;
                let spiders = !rails && self.below(23) == 0;
                let part = Part::Corridor {
                    sections,
                    rails,
                    spiders,
                };
                (part, ahead([0, 2], [0, 2], sections * 5))
            }
        };
        if !self.free(&bounds) {
            return None;
        }
        self.tunnels.push(Tunnel {
            part: part.clone(),
            bounds,
            way,
        });
        self.branch(&part, &bounds, way, depth + 1);
        Some(bounds)
    }

    /// Everything that begins at one part.
    fn branch(&mut self, part: &Part, bounds: &Bounds, way: Way, depth: u32) {
        let ([x0, y0, z0], [x1, _, z1]) = (bounds.min, bounds.max);
        match part {
            Part::Room(_) => {}
            Part::Stairs => {
                let at = match way {
                    Way::North => [x0, y0, z0 - 1],
                    Way::South => [x0, y0, z1 + 1],
                    Way::West => [x0 - 1, y0, z0],
                    Way::East => [x1 + 1, y0, z0],
                };
                self.dig(at, way, depth);
            }
            Part::Crossing => {
                let doors = |y: i32| {
                    [
                        ([x0 + 1, y, z0 - 1], Way::North),
                        ([x0 - 1, y, z0 + 1], Way::West),
                        ([x1 + 1, y, z0 + 1], Way::East),
                        ([x0 + 1, y, z1 + 1], Way::South),
                    ]
                };
                let back = match way {
                    Way::North => Way::South,
                    Way::South => Way::North,
                    Way::West => Way::East,
                    Way::East => Way::West,
                };
                for (at, on) in doors(y0) {
                    if on != back {
                        self.dig(at, on, depth);
                    }
                }
                if bounds.height() > 3 {
                    for (at, on) in doors(y0 + 4) {
                        if self.below(2) == 0 {
                            self.dig(at, on, depth);
                        }
                    }
                }
            }
            Part::Corridor { .. } => {
                let turn = self.below(4);
                let y = y0 - 1 + self.below(3);
                let (at, on) = match (way, turn) {
                    (Way::North, 0 | 1) => ([x0, y, z0 - 1], way),
                    (Way::North, 2) => ([x0 - 1, y, z0], Way::West),
                    (Way::North, _) => ([x1 + 1, y, z0], Way::East),
                    (Way::South, 0 | 1) => ([x0, y, z1 + 1], way),
                    (Way::South, 2) => ([x0 - 1, y, z1 - 3], Way::West),
                    (Way::South, _) => ([x1 + 1, y, z1 - 3], Way::East),
                    (Way::West, 0 | 1) => ([x0 - 1, y, z0], way),
                    (Way::West, 2) => ([x0, y, z0 - 1], Way::North),
                    (Way::West, _) => ([x0, y, z1 + 1], Way::South),
                    (Way::East, 0 | 1) => ([x1 + 1, y, z0], way),
                    (Way::East, 2) => ([x1 - 3, y, z0 - 1], Way::North),
                    (Way::East, _) => ([x1 - 3, y, z1 + 1], Way::South),
                };
                self.dig(at, on, depth);
                if depth >= 8 {
                    return;
                }
                let (from, to) = if way.along_z() { (z0, z1) } else { (x0, x1) };
                for along in (from + 3..=to - 3).step_by(5) {
                    let (at, on) = match (self.below(5), way.along_z()) {
                        (0, true) => ([x0 - 1, y0, along], Way::West),
                        (1, true) => ([x1 + 1, y0, along], Way::East),
                        (0, false) => ([along, y0, z0 - 1], Way::North),
                        (1, false) => ([along, y0, z1 + 1], Way::South),
                        _ => continue,
                    };
                    self.dig(at, on, depth + 1);
                }
            }
        }
    }

    /// The corridors that leave the first room on all of its sides.
    fn open(&mut self, room: &Bounds) -> Vec<Bounds> {
        let ([x0, y0, z0], [x1, _, z1]) = (room.min, room.max);
        let mut doors = Vec::new();
        let higher = (room.height() - 4).max(1);
        for way in Way::ALL {
            let span = if way.along_z() {
                x1 - x0 + 1
            } else {
                z1 - z0 + 1
            };
            let mut along = 0;
            while along < span {
                along += self.below(span);
                if along + 3 > span {
                    break;
                }
                let y = y0 + self.below(higher) + 1;
                let at = match way {
                    Way::North => [x0 + along, y, z0 - 1],
                    Way::South => [x0 + along, y, z1 + 1],
                    Way::West => [x0 - 1, y, z0 + along],
                    Way::East => [x1 + 1, y, z0 + along],
                };
                if let Some(next) = self.dig(at, way, 0) {
                    let mut door = next;
                    let (axis, side) = match way {
                        Way::North => (2, [z0, z0 + 1]),
                        Way::South => (2, [z1 - 1, z1]),
                        Way::West => (0, [x0, x0 + 1]),
                        Way::East => (0, [x1 - 1, x1]),
                    };
                    [door.min[axis], door.max[axis]] = side;
                    doors.push(door.moved(room.min.map(|axis| -axis)));
                }
                along += 4;
            }
        }
        doors
    }
}

pub(super) fn assemble(
    corner: [i32; 2],
    mesa: bool,
    terrain: &dyn Terrain,
    sea: i32,
    dice: &mut Dice,
) -> Vec<Piece> {
    let min = [corner[0] + 2, 50, corner[1] + 2];
    let mut side = |least: i32| least + dice.below(6) as i32;
    let bounds = Bounds {
        min,
        max: [min[0] + side(7), side(54), min[2] + side(7)],
    };
    let first = Tunnel {
        part: Part::Room(Vec::new()),
        bounds,
        way: Way::North,
    };
    let mut mine = Mine {
        dice,
        tunnels: vec![first],
    };
    mine.tunnels[0].part = Part::Room(mine.open(&bounds));
    let whole = mine.tunnels.iter().map(|tunnel| tunnel.bounds);
    let whole = whole.reduce(|all, part| all.join(&part)).unwrap_or(bounds);
    let up = if mesa {
        let center: Point = std::array::from_fn(|axis| {
            whole.min[axis] + (whole.max[axis] - whole.min[axis] + 1) / 2
        });
        let ground = terrain.surface(center[0], center[2]) + 1;
        sea + mine.below((ground - sea).max(0) + 1) - center[1]
    } else {
        below_sea(&whole, sea, terrain.heights()[0], mine.dice)
    };
    let tunnels = mine.tunnels.into_iter().map(|tunnel| {
        let shaft = Shaft {
            part: tunnel.part,
            mesa,
        };
        piece(
            Element::Shaft(shaft),
            tunnel.bounds.moved([0, up, 0]),
            tunnel.way,
        )
    });
    tunnels.collect()
}

/// One part of a mine while it is dug in one chunk.
struct Digger<'c, 'a> {
    canvas: &'c mut Canvas<'a>,
    /// The chunk, from the lowest to the highest layer.
    clip: Bounds,
    bounds: Bounds,
    way: Way,
    planks: &'static str,
    log: &'static str,
    fence: &'static str,
    seed: u64,
}

const AIR: &str = "cave_air";

impl Canvas<'_> {
    /// Digs what one chunk has of this part.
    pub(super) fn dig(
        &mut self,
        shaft: &Shaft,
        piece: &Piece,
        clip: Bounds,
        seed: u64,
    ) -> Result<()> {
        let [planks, log, fence] = if shaft.mesa {
            ["dark_oak_planks", "dark_oak_log", "dark_oak_fence"]
        } else {
            ["oak_planks", "oak_log", "oak_fence"]
        };
        let mut digger = Digger {
            canvas: self,
            clip,
            bounds: piece.bounds,
            way: Way::of(piece),
            planks,
            log,
            fence,
            seed,
        };
        // Nobody digs into a lake.
        if digger.wet() {
            return Ok(());
        }
        match &shaft.part {
            Part::Room(doors) => digger.room(doors),
            Part::Corridor {
                sections,
                rails,
                spiders,
            } => digger.corridor(*sections, *rails, *spiders),
            Part::Crossing => digger.crossing(),
            Part::Stairs => digger.stairs(),
        }
    }
}

impl Digger<'_, '_> {
    fn at(&self, at: Point) -> Point {
        inside(&self.bounds, self.way, at)
    }

    /// What stands there; behind the edge of the chunk everything is air.
    fn seen(&self, at: Point) -> &str {
        let key = self
            .clip
            .contains(at)
            .then(|| self.canvas.key(at))
            .flatten();
        let key = key.unwrap_or("minecraft:air");
        key.strip_prefix("minecraft:").unwrap_or(key)
    }

    fn open(&self, at: Point) -> bool {
        self.seen(at).ends_with("air")
    }

    fn sturdy(&self, at: Point, side: Direction) -> bool {
        self.clip.contains(at) && self.canvas.sturdy(at, side)
    }

    fn luck(&self, at: Point, salt: u64) -> f64 {
        at_place(at, self.seed ^ salt << 32).unit()
    }

    /// Below the ground and in this chunk.
    fn covered(&self, at: Point) -> bool {
        let above = [at[0], at[1] + 1, at[2]];
        self.clip.contains(above)
            && self
                .canvas
                .top(at[0], at[2])
                .is_some_and(|top| above[1] < top)
    }

    fn wet(&self) -> bool {
        let min: Point =
            std::array::from_fn(|axis| (self.bounds.min[axis] - 1).max(self.clip.min[axis]));
        let max: Point =
            std::array::from_fn(|axis| (self.bounds.max[axis] + 1).min(self.clip.max[axis]));
        let shell = Bounds { min, max };
        shell.cells().any(|at| {
            (0..3).any(|axis| at[axis] == min[axis] || at[axis] == max[axis])
                && matches!(self.seen(at), "water" | "lava")
        })
    }

    /// Puts a block, but never through the wood of another part.
    fn set(&mut self, at: Point, block: &str) -> Result<()> {
        if !self.clip.contains(at) {
            return Ok(());
        }
        let seen = self.seen(at);
        if seen == self.planks || seen == self.log || seen == self.fence || seen == "iron_chain" {
            return Ok(());
        }
        self.canvas.put_turned(at, block, self.way)
    }

    fn clear(&mut self, area: Bounds) -> Result<()> {
        area.cells().try_for_each(|at| self.set(at, AIR))
    }

    /// A box in the directions of this part.
    fn area(&self, min: Point, max: Point) -> Bounds {
        let (a, b) = (self.at(min), self.at(max));
        Bounds {
            min: std::array::from_fn(|axis| a[axis].min(b[axis])),
            max: std::array::from_fn(|axis| a[axis].max(b[axis])),
        }
    }

    /// A floor of planks where the ground has a hole.
    fn floor(&mut self, at: Point) -> Result<()> {
        if self.clip.contains(at) && self.covered(at) && !self.sturdy(at, Direction::Up) {
            self.canvas.put(at, self.planks)?;
        }
        Ok(())
    }

    fn room(&mut self, doors: &[Bounds]) -> Result<()> {
        let (min, max) = (self.bounds.min, self.bounds.max);
        self.clear(Bounds {
            min: [min[0], min[1] + 1, min[2]],
            max: [max[0], (min[1] + 3).min(max[1]), max[2]],
        })?;
        for door in doors {
            let mut door = door.moved(min);
            door.min[1] = door.max[1] - 2;
            self.clear(door)?;
        }
        // The ceiling is a dome.
        let low = [min[0], min[1] + 4, min[2]];
        let size: [f64; 3] = std::array::from_fn(|axis| f64::from(max[axis] - low[axis] + 1));
        for at in (Bounds { min: low, max }).cells() {
            let from = |axis: usize| {
                let middle = f64::from(low[axis]) + size[axis] / 2.0;
                (f64::from(at[axis]) - middle) / (size[axis] / 2.0)
            };
            let up = f64::from(at[1] - low[1]) / size[1];
            if from(0).powi(2) + up * up + from(2).powi(2) <= 1.05 {
                self.set(at, AIR)?;
            }
        }
        Ok(())
    }

    fn stairs(&mut self) -> Result<()> {
        self.clear(self.area([0, 5, 0], [2, 7, 1]))?;
        self.clear(self.area([0, 0, 7], [2, 2, 8]))?;
        for step in 0..5 {
            let low = 5 - step - i32::from(step < 4);
            self.clear(self.area([0, low, 2 + step], [2, 7 - step, 2 + step]))?;
        }
        Ok(())
    }

    fn crossing(&mut self) -> Result<()> {
        let ([x0, y0, z0], [x1, y1, z1]) = (self.bounds.min, self.bounds.max);
        let floors = if y1 - y0 + 1 > 3 {
            let middle = Bounds {
                min: [x0 + 1, y0 + 3, z0 + 1],
                max: [x1 - 1, y0 + 3, z1 - 1],
            };
            self.clear(middle)?;
            vec![(y0, y0 + 2), (y1 - 2, y1)]
        } else {
            vec![(y0, y1)]
        };
        for (low, high) in floors {
            self.clear(Bounds {
                min: [x0 + 1, low, z0],
                max: [x1 - 1, high, z1],
            })?;
            self.clear(Bounds {
                min: [x0, low, z0 + 1],
                max: [x1, high, z1 - 1],
            })?;
        }
        for x in [x0 + 1, x1 - 1] {
            for z in [z0 + 1, z1 - 1] {
                if !self.open([x, y1 + 1, z]) {
                    for y in y0..=y1 {
                        self.set([x, y, z], self.planks)?;
                    }
                }
            }
        }
        for x in x0..=x1 {
            for z in z0..=z1 {
                self.floor([x, y0 - 1, z])?;
            }
        }
        Ok(())
    }

    fn corridor(&mut self, sections: i32, rails: bool, spiders: bool) -> Result<()> {
        let last = sections * 5 - 1;
        self.clear(self.area([0, 0, 0], [2, 1, last]))?;
        for at in self.area([0, 2, 0], [2, 2, last]).cells() {
            if self.luck(at, 1) <= 0.8 {
                self.set(at, AIR)?;
            }
        }
        if spiders {
            for at in self.area([0, 0, 0], [2, 1, last]).cells() {
                if self.luck(at, 2) <= 0.6 && self.covered(at) {
                    self.set(at, "cobweb")?;
                }
            }
        }
        for section in 0..sections {
            let z = 2 + section * 5;
            self.support(z)?;
            for (away, chance) in [(1, 0.1), (2, 0.05)] {
                for z in [z - away, z + away] {
                    self.web([0, 2, z], chance)?;
                    self.web([2, 2, z], chance)?;
                }
            }
            for at in [[2, 0, z - 1], [0, 0, z + 1]] {
                let at = self.at(at);
                if self.luck(at, 3) < 0.01 {
                    self.chest(at)?;
                }
            }
            if spiders && section == 0 {
                let middle = self.at([1, 0, z]);
                let step = at_place(middle, self.seed).below(3) as i32;
                let at = self.at([1, 0, z - 1 + step]);
                if self.covered(at) {
                    self.canvas.nest(at, MobKind::CaveSpider)?;
                }
            }
        }
        for x in 0..=2 {
            for z in 0..=last {
                self.floor(self.at([x, -1, z]))?;
            }
        }
        self.footing(2)?;
        if sections > 1 {
            self.footing(last - 2)?;
        }
        if rails {
            for z in 0..=last {
                let (at, below) = (self.at([1, 0, z]), self.at([1, -1, z]));
                let chance = if self.covered(at) { 0.7 } else { 0.9 };
                if self.sturdy(below, Direction::Up) && self.luck(at, 4) < chance {
                    self.set(at, "rail[shape=north_south]")?;
                }
            }
        }
        Ok(())
    }

    /// A minecart with a chest, on a rail of its own.
    fn chest(&mut self, at: Point) -> Result<()> {
        let below = [at[0], at[1] - 1, at[2]];
        if self.clip.contains(at) && self.open(at) && !self.open(below) {
            let along = at_place(at, self.seed ^ 1).below(2) == 0;
            let shape = if along { "north_south" } else { "east_west" };
            self.set(at, &format!("rail[shape={shape}]"))?;
            self.canvas.born.carts.push(super::Wagon {
                at,
                table: "chests/abandoned_mineshaft",
                seed: self.seed,
            });
        }
        Ok(())
    }

    fn web(&mut self, at: Point, chance: f64) -> Result<()> {
        let at = self.at(at);
        if self.covered(at) && self.luck(at, 5) < chance {
            let walls = Direction::ALL
                .into_iter()
                .filter(|side| self.sturdy(beside(at, *side), side.opposite()));
            if walls.count() >= 2 {
                self.set(at, "cobweb")?;
            }
        }
        Ok(())
    }

    fn support(&mut self, z: i32) -> Result<()> {
        if (0..=2).any(|x| self.open(self.at([x, 3, z]))) {
            return Ok(());
        }
        for (x, side) in [(0, "west"), (2, "east")] {
            for y in 0..=1 {
                self.set(self.at([x, y, z]), &format!("{}[{side}=true]", self.fence))?;
            }
        }
        let middle = self.at([1, 2, z]);
        let whole = at_place(middle, self.seed).below(4) != 0;
        for x in 0..=2 {
            if whole || x != 1 {
                self.set(self.at([x, 2, z]), self.planks)?;
            }
        }
        if whole {
            for (z, side) in [(z - 1, "south"), (z + 1, "north")] {
                let at = self.at([1, 2, z]);
                if self.luck(at, 6) < 0.05 {
                    self.set(at, &format!("wall_torch[facing={side}]"))?;
                }
            }
        }
        Ok(())
    }

    /// Pillars below a floor of planks, or chains that hold it.
    fn footing(&mut self, z: i32) -> Result<()> {
        for x in [0, 2] {
            let at = self.at([x, -1, z]);
            if self.seen(at) == self.planks {
                self.hold(at)?;
            }
        }
        Ok(())
    }

    fn hold(&mut self, [x, y, z]: Point) -> Result<()> {
        let (mut down, mut up) = (true, true);
        for far in 1.. {
            if !down && !up {
                break;
            }
            if down {
                let at = [x, y - far, z];
                let open = self.canvas.replaceable(at) && self.seen(at) != "lava";
                if !open && self.sturdy(at, Direction::Up) {
                    for y in y - far + 1..y {
                        self.canvas.put([x, y, z], self.log)?;
                    }
                    return Ok(());
                }
                down = far <= 20 && open && at[1] > self.clip.min[1] + 1;
            }
            if up {
                let at = [x, y + far, z];
                let open = self.canvas.replaceable(at);
                if !open && self.canvas.hangs(at) {
                    self.canvas.put([x, y + 1, z], self.fence)?;
                    for y in y + 2..y + far {
                        self.canvas.put([x, y, z], "iron_chain")?;
                    }
                    return Ok(());
                }
                up = far <= 50 && open && at[1] < self.clip.max[1];
            }
        }
        Ok(())
    }
}

pub(super) fn beside([x, y, z]: Point, side: Direction) -> Point {
    let at = zerqon_blocks::Position::new(x, y, z);
    at.relative(side).map_or([x, y, z], |at| [at.x, at.y, at.z])
}

#[cfg(test)]
mod tests {
    use super::*;

    struct Plain;
    impl Terrain for Plain {
        fn surface(&self, _: i32, _: i32) -> i32 {
            90
        }
        fn floor(&self, _: i32, _: i32) -> i32 {
            90
        }
        fn biome(&self, _: i32, _: i32) -> &str {
            "minecraft:plains"
        }
        fn biomes(&self) -> Vec<&str> {
            vec!["minecraft:plains"]
        }
        fn heights(&self) -> [i32; 2] {
            [-64, 319]
        }
    }

    #[test]
    fn mines_branch_out_below_the_ground() {
        let (mut spiders, mut rails) = (0, 0);
        for seed in 0..80 {
            let pieces = assemble([32, 48], false, &Plain, 63, &mut Dice::new(seed));
            assert!(pieces.len() < MAX_PIECES);
            for (index, piece) in pieces.iter().enumerate() {
                assert!(piece.bounds.max[1] <= 53, "{seed}");
                for other in &pieces[index + 1..] {
                    assert!(!piece.bounds.touches(&other.bounds), "{seed}");
                }
                if let Element::Shaft(Shaft {
                    part:
                        Part::Corridor {
                            rails: r,
                            spiders: s,
                            sections,
                        },
                    ..
                }) = &*piece.element
                {
                    spiders += usize::from(*s);
                    rails += usize::from(*r);
                    let [x, _, z] = std::array::from_fn(|axis| {
                        piece.bounds.max[axis] - piece.bounds.min[axis] + 1
                    });
                    assert_eq!(x.max(z), (sections * 5).max(3));
                }
            }
        }
        assert!(spiders > 5 && rails > 200, "{spiders} {rails}");
    }

    #[test]
    fn mines_of_the_badlands_are_higher() {
        let pieces = assemble([0, 0], true, &Plain, 63, &mut Dice::new(4));
        let whole = pieces.iter().map(|piece| piece.bounds);
        let whole = whole.reduce(|all, part| all.join(&part)).unwrap();
        assert!((40..=110).contains(&whole.max[1]), "{whole:?}");
    }
}
