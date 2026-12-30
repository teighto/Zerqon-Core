//! The shapes of trees. They know nothing about the world around them, so the
//! same shape grows out of a sapling and stands in new land.
use crate::Direction;
use std::collections::{BTreeMap, VecDeque};

/// Leaves further away than this from a log would fall at once.
const FAR: u8 = 6;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub enum Tree {
    Oak,
    FancyOak,
    SwampOak,
    Birch,
    TallBirch,
    Spruce,
    Pine,
    MegaSpruce,
    MegaPine,
    Jungle,
    /// The one of a sapling has neither vines nor cocoa.
    PlainJungle,
    MegaJungle,
    JungleBush,
    Acacia,
    DarkOak,
    PaleOak,
    Cherry,
    Mangrove,
    RedPoplar,
    OrangePoplar,
    YellowPoplar,
    /// Grows over lush caves.
    Azalea,
    RedMushroom,
    BrownMushroom,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub enum Axis {
    X,
    Y,
    Z,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Part {
    Log(Axis),
    /// With the distance to the nearest log.
    Leaves(u8),
    /// Leaves with flowers, where a tree has them.
    Bloom(u8),
    /// Hangs on the block at this side.
    Vine(Direction),
    /// Grows on the block at this side, with its age.
    Cocoa(Direction, u8),
    /// Whether it is the end of the strand.
    Moss(bool),
    Root,
    Stem,
    /// Which faces show the skin: down, up, north, south, west, east.
    Cap([bool; 6]),
}

/// Everything of a tree, from the block where its trunk starts.
pub type Shape = Vec<([i32; 3], Part)>;

impl Part {
    /// How many different parts there are.
    pub const COUNT: usize = 99;

    /// The number of this part among all of them.
    pub fn index(self) -> usize {
        match self {
            Self::Log(axis) => axis as usize,
            Self::Leaves(far) => 3 + usize::from(far.clamp(1, FAR) - 1),
            Self::Vine(face) => 9 + usize::from(face.id().saturating_sub(2)),
            Self::Cocoa(face, age) => {
                13 + usize::from(face.id().saturating_sub(2)) * 3 + usize::from(age.min(2))
            }
            Self::Moss(end) => 25 + usize::from(end),
            Self::Root => 27,
            Self::Stem => 28,
            Self::Cap(faces) => {
                let bits = faces.iter().enumerate();
                29 + bits.map(|(bit, &on)| usize::from(on) << bit).sum::<usize>()
            }
            Self::Bloom(far) => 93 + usize::from(far.clamp(1, FAR) - 1),
        }
    }

    pub fn all() -> impl Iterator<Item = Self> {
        let sides = Direction::HORIZONTAL;
        let logs = [Axis::X, Axis::Y, Axis::Z].map(Self::Log).into_iter();
        let leaves = (1..=FAR).map(Self::Leaves);
        let vines = sides.map(Self::Vine).into_iter();
        let cocoa = sides
            .into_iter()
            .flat_map(|face| (0..3).map(move |age| Self::Cocoa(face, age)));
        let rest = [Self::Moss(false), Self::Moss(true), Self::Root, Self::Stem];
        let caps = (0..64).map(|bits| Self::Cap(std::array::from_fn(|bit| bits >> bit & 1 == 1)));
        logs.chain(leaves)
            .chain(vines)
            .chain(cocoa)
            .chain(rest)
            .chain(caps)
            .chain((1..=FAR).map(Self::Bloom))
    }
}

impl Tree {
    pub const ALL: [Self; 24] = [
        Self::Oak,
        Self::FancyOak,
        Self::SwampOak,
        Self::Birch,
        Self::TallBirch,
        Self::Spruce,
        Self::Pine,
        Self::MegaSpruce,
        Self::MegaPine,
        Self::Jungle,
        Self::PlainJungle,
        Self::MegaJungle,
        Self::JungleBush,
        Self::Acacia,
        Self::DarkOak,
        Self::PaleOak,
        Self::Cherry,
        Self::Mangrove,
        Self::RedPoplar,
        Self::OrangePoplar,
        Self::YellowPoplar,
        Self::Azalea,
        Self::RedMushroom,
        Self::BrownMushroom,
    ];

    /// The plant that needs the same ground.
    pub fn sapling(self) -> &'static str {
        match self {
            Self::Oak | Self::FancyOak | Self::SwampOak => "minecraft:oak_sapling",
            Self::Birch | Self::TallBirch => "minecraft:birch_sapling",
            Self::Spruce | Self::Pine | Self::MegaSpruce | Self::MegaPine => {
                "minecraft:spruce_sapling"
            }
            Self::Jungle | Self::PlainJungle | Self::MegaJungle | Self::JungleBush => {
                "minecraft:jungle_sapling"
            }
            Self::Acacia => "minecraft:acacia_sapling",
            Self::DarkOak => "minecraft:dark_oak_sapling",
            Self::PaleOak => "minecraft:pale_oak_sapling",
            Self::Cherry => "minecraft:cherry_sapling",
            Self::Mangrove => "minecraft:mangrove_propagule",
            Self::RedPoplar | Self::OrangePoplar | Self::YellowPoplar => "minecraft:poplar_sapling",
            Self::Azalea => "minecraft:azalea",
            Self::RedMushroom => "minecraft:red_mushroom",
            Self::BrownMushroom => "minecraft:brown_mushroom",
        }
    }

    /// The block of a part and those of its properties that differ from the usual ones.
    pub fn block(self, part: Part) -> (&'static str, Vec<(&'static str, &'static str)>) {
        let flag = |on: bool| if on { "true" } else { "false" };
        let (log, leaves) = match self {
            Self::Birch | Self::TallBirch => ("minecraft:birch_log", "minecraft:birch_leaves"),
            Self::Spruce | Self::Pine | Self::MegaSpruce | Self::MegaPine => {
                ("minecraft:spruce_log", "minecraft:spruce_leaves")
            }
            Self::Jungle | Self::PlainJungle | Self::MegaJungle => {
                ("minecraft:jungle_log", "minecraft:jungle_leaves")
            }
            Self::JungleBush => ("minecraft:jungle_log", "minecraft:oak_leaves"),
            Self::Acacia => ("minecraft:acacia_log", "minecraft:acacia_leaves"),
            Self::DarkOak => ("minecraft:dark_oak_log", "minecraft:dark_oak_leaves"),
            Self::PaleOak => ("minecraft:pale_oak_log", "minecraft:pale_oak_leaves"),
            Self::Cherry => ("minecraft:cherry_log", "minecraft:cherry_leaves"),
            Self::Mangrove => ("minecraft:mangrove_log", "minecraft:mangrove_leaves"),
            Self::RedPoplar => ("minecraft:poplar_log", "minecraft:red_poplar_leaves"),
            Self::OrangePoplar => ("minecraft:poplar_log", "minecraft:orange_poplar_leaves"),
            Self::YellowPoplar => ("minecraft:poplar_log", "minecraft:yellow_poplar_leaves"),
            Self::Azalea => ("minecraft:oak_log", "minecraft:azalea_leaves"),
            _ => ("minecraft:oak_log", "minecraft:oak_leaves"),
        };
        match part {
            Part::Log(axis) => {
                let axis = match axis {
                    Axis::X => "x",
                    Axis::Y => "y",
                    Axis::Z => "z",
                };
                (log, vec![("axis", axis)])
            }
            Part::Leaves(far) | Part::Bloom(far) => {
                let leaves = match (self, part) {
                    (Self::Azalea, Part::Bloom(_)) => "minecraft:flowering_azalea_leaves",
                    _ => leaves,
                };
                const NUMBERS: [&str; FAR as usize] = ["1", "2", "3", "4", "5", "6"];
                let far = NUMBERS[usize::from(far.clamp(1, FAR) - 1)];
                (leaves, vec![("distance", far)])
            }
            Part::Vine(face) => ("minecraft:vine", vec![(face.name(), "true")]),
            Part::Cocoa(face, age) => {
                let age = ["0", "1", "2"][usize::from(age.min(2))];
                (
                    "minecraft:cocoa",
                    vec![("facing", face.name()), ("age", age)],
                )
            }
            Part::Moss(end) => ("minecraft:pale_hanging_moss", vec![("tip", flag(end))]),
            Part::Root => ("minecraft:mangrove_roots", Vec::new()),
            Part::Stem => (
                "minecraft:mushroom_stem",
                vec![("down", "false"), ("up", "false")],
            ),
            Part::Cap(faces) => {
                let block = if self == Self::RedMushroom {
                    "minecraft:red_mushroom_block"
                } else {
                    "minecraft:brown_mushroom_block"
                };
                let faces = Direction::ALL.into_iter().zip(faces);
                (
                    block,
                    faces.map(|(face, on)| (face.name(), flag(on))).collect(),
                )
            }
        }
    }

    /// Whether its trunk is two blocks wide. It starts at the lower corner.
    pub fn wide(self) -> bool {
        matches!(
            self,
            Self::MegaSpruce | Self::MegaPine | Self::MegaJungle | Self::DarkOak | Self::PaleOak
        )
    }

    /// How far a shape can reach to each side.
    pub const REACH: i32 = 9;

    pub fn shape(self, seed: u64) -> Shape {
        let mut plan = Plan {
            dice: Dice(seed),
            logs: BTreeMap::new(),
            leaves: BTreeMap::new(),
            extra: BTreeMap::new(),
        };
        plan.grow(self);
        let mut blooms = Dice(plan.dice.next());
        let mut shape = plan.finish();
        if self == Self::Azalea {
            for (_, part) in &mut shape {
                if let Part::Leaves(far) = *part
                    && blooms.below(4) == 0
                {
                    *part = Part::Bloom(far);
                }
            }
        }
        shape
    }
}

struct Dice(u64);

impl Dice {
    fn next(&mut self) -> u64 {
        self.0 = self.0.wrapping_add(0x9e37_79b9_7f4a_7c15);
        let mut value = self.0;
        value = (value ^ (value >> 30)).wrapping_mul(0xbf58_476d_1ce4_e5b9);
        value = (value ^ (value >> 27)).wrapping_mul(0x94d0_49bb_1331_11eb);
        value ^ (value >> 31)
    }
    /// From zero up to this number, without it.
    fn below(&mut self, limit: i32) -> i32 {
        (self.next() % limit.max(1) as u64) as i32
    }
    fn unit(&mut self) -> f64 {
        (self.next() >> 11) as f64 / (1_u64 << 53) as f64
    }
    fn chance(&mut self, chance: f64) -> bool {
        self.unit() < chance
    }
    fn side(&mut self) -> Direction {
        Direction::HORIZONTAL[self.below(4) as usize]
    }
}

type Spot = [i32; 3];

fn offset(face: Direction) -> Spot {
    match face {
        Direction::Down => [0, -1, 0],
        Direction::Up => [0, 1, 0],
        Direction::North => [0, 0, -1],
        Direction::South => [0, 0, 1],
        Direction::West => [-1, 0, 0],
        Direction::East => [1, 0, 0],
    }
}

fn beside(at: Spot, face: Direction, steps: i32) -> Spot {
    let step = offset(face);
    std::array::from_fn(|axis| at[axis] + step[axis] * steps)
}

fn axis(face: Direction) -> Axis {
    match face {
        Direction::Down | Direction::Up => Axis::Y,
        Direction::North | Direction::South => Axis::Z,
        Direction::West | Direction::East => Axis::X,
    }
}

/// Whether a leaf is left out: its distances from the middle, the row and the radius.
type Skip<'a> = &'a mut dyn FnMut(&mut Dice, i32, i32, i32) -> bool;

struct Plan {
    dice: Dice,
    logs: BTreeMap<Spot, Part>,
    leaves: BTreeMap<Spot, u8>,
    extra: BTreeMap<Spot, Part>,
}

impl Plan {
    fn finish(self) -> Shape {
        let Self {
            logs,
            mut leaves,
            extra,
            ..
        } = self;
        // The nearest log decides whether a leaf stays.
        leaves.retain(|at, _| !logs.contains_key(at));
        let wood = logs
            .iter()
            .filter(|(_, part)| matches!(part, Part::Log(_) | Part::Stem));
        let mut queue: VecDeque<(Spot, u8)> = wood.map(|(&at, _)| (at, 0)).collect();
        while let Some((at, distance)) = queue.pop_front() {
            if distance >= FAR {
                continue;
            }
            for face in Direction::ALL {
                let next = beside(at, face, 1);
                if let Some(known) = leaves.get_mut(&next)
                    && *known > distance + 1
                {
                    *known = distance + 1;
                    queue.push_back((next, distance + 1));
                }
            }
        }
        leaves.retain(|_, distance| *distance <= FAR);
        let holds = |at: Spot, face: Direction| {
            let next = beside(at, face, 1);
            logs.contains_key(&next) || leaves.contains_key(&next)
        };
        let extra = extra.into_iter().filter(|(at, part)| {
            !logs.contains_key(at)
                && !leaves.contains_key(at)
                && match part {
                    Part::Cocoa(face, _) => logs.contains_key(&beside(*at, *face, 1)),
                    _ => true,
                }
        });
        let mut shape: Shape = Vec::new();
        let mut hanging = BTreeMap::new();
        for (at, part) in extra {
            match part {
                Part::Vine(_) | Part::Moss(_) => {
                    hanging.insert(at, part);
                }
                part => shape.push((at, part)),
            }
        }
        // Strands hang from their upper end, so that one is looked at first.
        let mut tops: Vec<_> = hanging.keys().copied().collect();
        tops.sort_by_key(|at| std::cmp::Reverse(at[1]));
        let mut kept: BTreeMap<Spot, Part> = BTreeMap::new();
        for at in tops {
            let above = beside(at, Direction::Up, 1);
            let stays = match hanging[&at] {
                Part::Vine(face) => holds(at, face) || kept.get(&above) == Some(&Part::Vine(face)),
                _ => holds(at, Direction::Up) || kept.contains_key(&above),
            };
            if stays {
                kept.insert(at, hanging[&at]);
            }
        }
        for (&at, &part) in &kept {
            let part = match part {
                Part::Moss(_) => Part::Moss(!kept.contains_key(&beside(at, Direction::Down, 1))),
                part => part,
            };
            shape.push((at, part));
        }
        shape.extend(leaves.into_iter().map(|(at, far)| (at, Part::Leaves(far))));
        shape.extend(logs);
        shape
    }

    fn log(&mut self, at: Spot, along: Axis) {
        self.logs.insert(at, Part::Log(along));
    }

    fn trunk(&mut self, height: i32, wide: bool) {
        let side = i32::from(wide);
        for y in 0..height {
            for x in 0..=side {
                for z in 0..=side {
                    self.log([x, y, z], Axis::Y);
                }
            }
        }
    }

    /// One row of leaves around a place, or around the four of a wide trunk.
    fn row(&mut self, [x, y, z]: Spot, radius: i32, wide: bool, skip: Skip<'_>) {
        if radius < 0 {
            return;
        }
        let side = i32::from(wide);
        let far = |step: i32| {
            if wide {
                step.abs().min((step - 1).abs())
            } else {
                step.abs()
            }
        };
        for dx in -radius..=radius + side {
            for dz in -radius..=radius + side {
                if !skip(&mut self.dice, far(dx), far(dz), radius) {
                    self.leaves.insert([x + dx, y, z + dz], u8::MAX);
                }
            }
        }
    }

    /// The round crown of most trees. It ends one block above the trunk.
    fn blob(&mut self, top: Spot, radius: i32, rows: i32) {
        for down in 0..=rows {
            let own = (radius - 1 + down / 2).max(0);
            let at = beside(top, Direction::Down, down);
            self.row(at, own, false, &mut |dice, dx, dz, radius| {
                dx == radius && dz == radius && (dice.below(2) == 0 || down == 0)
            });
        }
    }

    fn grow(&mut self, tree: Tree) {
        match tree {
            Tree::Oak => self.simple(4, 2, 2),
            Tree::Birch => self.simple(5, 2, 2),
            Tree::TallBirch => {
                let more = self.dice.below(7);
                self.simple(5 + more, 2, 2);
            }
            Tree::SwampOak => {
                self.simple(5, 3, 3);
                self.leaf_vines(0.25);
            }
            Tree::PlainJungle => self.simple(4, 8, 2),
            Tree::Jungle => {
                self.simple(4, 8, 2);
                self.cocoa();
                self.trunk_vines();
                self.leaf_vines(0.25);
            }
            Tree::JungleBush => {
                self.trunk(1, false);
                for (y, radius) in [(2, 0), (1, 1), (0, 2)] {
                    self.row([0, y, 0], radius, false, &mut |dice, dx, dz, radius| {
                        dx == radius && dz == radius && radius > 0 && dice.below(2) == 0
                    });
                }
            }
            Tree::FancyOak => self.fancy(),
            Tree::Spruce => self.spruce(),
            Tree::Pine => self.pine(),
            Tree::MegaSpruce => {
                let crown = 13 + self.dice.below(5);
                self.giant(crown);
            }
            Tree::MegaPine => {
                let crown = 3 + self.dice.below(5);
                self.giant(crown);
            }
            Tree::MegaJungle => self.mega_jungle(),
            Tree::Acacia => self.acacia(),
            Tree::DarkOak => self.dark_oak(),
            Tree::PaleOak => {
                self.dark_oak();
                self.moss();
            }
            Tree::Cherry => self.cherry(),
            Tree::Azalea => self.azalea(),
            Tree::Mangrove => self.mangrove(),
            Tree::RedPoplar | Tree::OrangePoplar | Tree::YellowPoplar => self.poplar(),
            Tree::RedMushroom => self.mushroom(true),
            Tree::BrownMushroom => self.mushroom(false),
        }
    }

    fn simple(&mut self, base: i32, random: i32, radius: i32) {
        let height = base + self.dice.below(random + 1);
        self.trunk(height, false);
        self.blob([0, height, 0], radius, 3);
    }

    fn spruce(&mut self) {
        let height = 5 + self.dice.below(3) + self.dice.below(2);
        let bare = 1 + self.dice.below(2);
        let widest = 2 + self.dice.below(2);
        let raised = self.dice.below(3);
        self.trunk(height, false);
        let (mut radius, mut limit, mut next) = (self.dice.below(2), 1, 0);
        for y in (-(height - bare).max(4)..=raised).rev() {
            self.row([0, height + y, 0], radius, false, &mut |_, dx, dz, own| {
                own > 0 && dx == own && dz == own
            });
            if radius >= limit {
                radius = next;
                next = 1;
                limit = (limit + 1).min(widest);
            } else {
                radius += 1;
            }
        }
    }

    fn pine(&mut self) {
        let height = 6 + self.dice.below(5);
        let rows = 3 + self.dice.below(2);
        let widest = 1 + self.dice.below(height - rows + 1);
        self.trunk(height, false);
        let mut radius = 0;
        for y in (1 - rows..=1).rev() {
            self.row([0, height + y, 0], radius, false, &mut |_, dx, dz, own| {
                own > 0 && dx == own && dz == own
            });
            if radius >= 1 && y == 2 - rows {
                radius -= 1;
            } else if radius < widest {
                radius += 1;
            }
        }
    }

    fn giant(&mut self, crown: i32) {
        let height = 13 + self.dice.below(3) + self.dice.below(15);
        self.trunk(height, true);
        let mut last = 0;
        for y in height - crown..=height {
            let down = height - y;
            let own = (f64::from(down) / f64::from(crown) * 3.5).floor() as i32;
            let wider = down > 0 && own == last && y % 2 == 0;
            self.row(
                [0, y, 0],
                own + i32::from(wider),
                true,
                &mut |_, dx, dz, own| dx + dz >= 7 || dx * dx + dz * dz > own * own,
            );
            last = own;
        }
    }

    fn mega_jungle(&mut self) {
        let height = 10 + self.dice.below(3) + self.dice.below(20);
        self.trunk(height, true);
        let mut round = |_: &mut Dice, dx: i32, dz: i32, own: i32| {
            dx + dz >= 7 || dx * dx + dz * dz > own * own
        };
        for down in 0..=2 {
            self.row([0, height - down, 0], 3 + down, true, &mut round);
        }
        let mut at = height - 2 - self.dice.below(4);
        while at > height / 2 {
            let angle = self.dice.unit() * std::f64::consts::TAU;
            let (mut x, mut z) = (0, 0);
            for step in 0..5 {
                x = (1.5 + angle.cos() * f64::from(step)) as i32;
                z = (1.5 + angle.sin() * f64::from(step)) as i32;
                self.log([x, at - 3 + step / 2, z], Axis::Y);
            }
            for down in 0..=1 + self.dice.below(2) {
                self.row([x, at - down, z], 1 + down, false, &mut round);
            }
            at -= 2 + self.dice.below(4);
        }
        self.trunk_vines();
        self.leaf_vines(0.25);
    }

    fn acacia(&mut self) {
        let height = 5 + self.dice.below(3) + self.dice.below(3);
        let lean = self.dice.side();
        let bend = height - self.dice.below(4) - 1;
        let mut left = 3 - self.dice.below(3);
        let mut at = [0, 0, 0];
        for y in 0..height {
            if y >= bend && left > 0 {
                at = beside(at, lean, 1);
                left -= 1;
            }
            at[1] = y;
            self.log(at, Axis::Y);
        }
        self.umbrella([at[0], height, at[2]], 3);
        let other = self.dice.side();
        if other == lean {
            return;
        }
        let mut at = [0, 0, 0];
        let mut top = None;
        let mut left = 1 + self.dice.below(3);
        let mut y = bend - self.dice.below(2) - 1;
        while y < height && left > 0 {
            if y >= 1 {
                at = beside(at, other, 1);
                at[1] = y;
                self.log(at, Axis::Y);
                top = Some(y + 1);
            }
            left -= 1;
            y += 1;
        }
        if let Some(y) = top {
            self.umbrella([at[0], y, at[2]], 2);
        }
    }

    /// The flat crown of an acacia.
    fn umbrella(&mut self, top: Spot, radius: i32) {
        let below = beside(top, Direction::Down, 1);
        self.row(below, radius, false, &mut |_, dx, dz, own| {
            own > 0 && dx == own && dz == own
        });
        self.row(top, radius - 1, false, &mut |_, dx, dz, _| {
            (dx > 1 || dz > 1) && dx != 0 && dz != 0
        });
    }

    fn dark_oak(&mut self) {
        let height = 6 + self.dice.below(3) + self.dice.below(2);
        let lean = self.dice.side();
        let bend = height - self.dice.below(4);
        let mut left = 2 - self.dice.below(3);
        let mut at = [0, 0, 0];
        for y in 0..height {
            if y >= bend && left > 0 {
                at = beside(at, lean, 1);
                left -= 1;
            }
            for x in 0..=1 {
                for z in 0..=1 {
                    self.log([at[0] + x, y, at[2] + z], Axis::Y);
                }
            }
        }
        let top = height - 1;
        let corner = |_: &mut Dice, dx: i32, dz: i32, own: i32| dx == own && dz == own;
        let middle = [at[0], top, at[2]];
        self.row(
            beside(middle, Direction::Down, 1),
            2,
            true,
            &mut |_, _, _, _| false,
        );
        self.row(middle, 3, true, &mut { corner });
        self.row(
            beside(middle, Direction::Up, 1),
            2,
            true,
            &mut |_, dx, dz, own| dx + dz > own * 2 - 2,
        );
        if self.dice.below(2) == 0 {
            self.row(
                beside(middle, Direction::Up, 2),
                0,
                true,
                &mut |_, _, _, _| false,
            );
        }
        // Short trunks beside the main one hold the wide crown.
        for x in -1..=2 {
            for z in -1..=2 {
                let outside = !(0..=1).contains(&x) || !(0..=1).contains(&z);
                if !outside || self.dice.below(3) > 0 {
                    continue;
                }
                for down in 0..2 + self.dice.below(3) {
                    self.log([x, top - down - 1, z], Axis::Y);
                }
                self.row([x, top - 1, z], 2, false, &mut { corner });
                self.row([x, top, z], 1, false, &mut |_, _, _, _| false);
            }
        }
    }

    fn azalea(&mut self) {
        let height = 4 + self.dice.below(3);
        let lean = self.dice.side();
        let mut at = [0, 0, 0];
        let mut crowns = Vec::new();
        for y in 0..height {
            at[1] = y;
            if y + 1 == height && self.dice.below(2) == 0 {
                at = beside(at, lean, 1);
            }
            self.log(at, Axis::Y);
            if y >= 3 {
                crowns.push(at);
            }
        }
        for _ in 0..1 + self.dice.below(2) {
            at = beside(at, lean, 1);
            self.log(at, Axis::Y);
            crowns.push(at);
        }
        for crown in crowns {
            for _ in 0..50 {
                let mut spread = |limit: i32| self.dice.below(limit) - self.dice.below(limit);
                let leaf = [
                    crown[0] + spread(3),
                    crown[1] + spread(2),
                    crown[2] + spread(3),
                ];
                if leaf[1] > 0 {
                    self.leaves.insert(leaf, u8::MAX);
                }
            }
        }
    }

    fn cherry(&mut self) {
        let height = 7 + self.dice.below(2);
        let count = 1 + self.dice.below(3);
        let mut first = (height - 1 - 3 - self.dice.below(2)).max(0);
        let second = (height - 1 - 3 - self.dice.below(2)).max(0);
        if second >= first {
            first += 1;
        }
        let top = match count {
            3 => height,
            2 => first.max(second) + 1,
            _ => first + 1,
        };
        self.trunk(top, false);
        if count == 3 {
            self.blossom([0, top, 0]);
        }
        let side = self.dice.side();
        self.branch(side, first, height, first < top - 1);
        if count >= 2 {
            self.branch(side.opposite(), second, height, second < top - 1);
        }
    }

    fn branch(&mut self, side: Direction, start: i32, height: i32, middle: bool) {
        let end = height - 1 - self.dice.below(2);
        let longer = middle || end < start;
        let length = 2 + self.dice.below(3) + i32::from(longer);
        let mut target = beside([0, 0, 0], side, length);
        target[1] = end;
        let mut at = [0, start, 0];
        for _ in 0..if longer { 2 } else { 1 } {
            at = beside(at, side, 1);
            self.log(at, axis(side));
        }
        let rise = if end > at[1] {
            Direction::Up
        } else {
            Direction::Down
        };
        loop {
            let across = (target[0] - at[0]).abs() + (target[2] - at[2]).abs();
            let up = (target[1] - at[1]).abs();
            if across + up == 0 {
                break;
            }
            let vertical = self.dice.chance(f64::from(up) / f64::from(across + up));
            let step = if vertical { rise } else { side };
            at = beside(at, step, 1);
            self.log(at, axis(step));
        }
        self.blossom(beside(target, Direction::Up, 1));
    }

    fn blossom(&mut self, top: Spot) {
        let mut round = |dice: &mut Dice, dx: i32, dz: i32, own: i32| {
            let corner = dx == own && dz == own;
            if own > 2 {
                corner || dx + dz > own * 2 - 2 && dice.chance(0.25)
            } else {
                corner && dice.chance(0.25)
            }
        };
        self.row(beside(top, Direction::Up, 2), 1, false, &mut round);
        self.row(beside(top, Direction::Up, 1), 2, false, &mut round);
        self.row(top, 3, false, &mut round);
        let mut holes = |dice: &mut Dice, dx: i32, dz: i32, own: i32| {
            (dx == own || dz == own) && dice.chance(0.25) || round(dice, dx, dz, own)
        };
        self.row(beside(top, Direction::Down, 1), 3, false, &mut holes);
        self.row(beside(top, Direction::Down, 2), 2, false, &mut round);
        // A few leaves hang below the edge.
        for dx in -3_i32..=3 {
            for dz in -3_i32..=3 {
                let edge = dx.abs().max(dz.abs()) == 3;
                let above = [top[0] + dx, top[1] - 1, top[2] + dz];
                if !edge || !self.leaves.contains_key(&above) || !self.dice.chance(0.1667) {
                    continue;
                }
                let below = beside(above, Direction::Down, 1);
                self.leaves.insert(below, u8::MAX);
                if self.dice.chance(0.3333) {
                    let end = beside(below, Direction::Down, 1);
                    self.leaves.insert(end, u8::MAX);
                }
            }
        }
    }

    fn mangrove(&mut self) {
        // The trunk starts above the ground, on its roots.
        let raised = 1 + self.dice.below(3);
        let height = 3 + self.dice.below(2) + self.dice.below(5);
        for y in raised..raised + height {
            self.log([0, y, 0], Axis::Y);
        }
        for side in Direction::HORIZONTAL {
            let mut at = [0, raised, 0];
            for _ in 0..2 {
                at = beside(at, side, 1);
                self.logs.entry(at).or_insert(Part::Root);
                let down = 1 + self.dice.below(2);
                for _ in 0..down {
                    at = beside(at, Direction::Down, 1);
                    self.logs.entry(at).or_insert(Part::Root);
                }
            }
            while at[1] > -4 {
                at = beside(at, Direction::Down, 1);
                self.logs.entry(at).or_insert(Part::Root);
            }
        }
        let top = raised + height;
        let mut ends = vec![[0, top, 0]];
        for side in Direction::HORIZONTAL {
            if self.dice.below(2) == 0 {
                continue;
            }
            let mut at = [0, top - 1 - self.dice.below(2), 0];
            for _ in 0..1 + self.dice.below(4) {
                at = beside(at, side, 1);
                at[1] += self.dice.below(2);
                self.log(at, Axis::Y);
            }
            ends.push(beside(at, Direction::Up, 1));
        }
        for end in ends {
            for _ in 0..70 {
                let spread: Spot = std::array::from_fn(|axis| {
                    let limit = if axis == 1 { 2 } else { 3 };
                    self.dice.below(limit) - self.dice.below(limit)
                });
                let at = std::array::from_fn(|axis| end[axis] + spread[axis]);
                self.leaves.insert(at, u8::MAX);
            }
        }
        self.leaf_vines(0.125);
    }

    fn poplar(&mut self) {
        let height = 7 + self.dice.below(5);
        let base = height - 4;
        self.trunk(height, false);
        let mut sides = Direction::HORIZONTAL;
        for index in (1..4).rev() {
            sides.swap(index, self.dice.below(index as i32 + 1) as usize);
        }
        for &side in &sides[..1 + self.dice.below(4) as usize] {
            self.log(beside([0, base - 1, 0], side, 1), axis(side));
        }
        let widest = match self.dice.below(12) {
            0..=4 => 4,
            5..=9 => 5,
            10 => 6,
            _ => 7,
        };
        let rows = 5 + self.dice.below(2);
        // Two opposite corners stand out a little.
        let turned = self.dice.below(2) == 0;
        let rhombus = |plan: &mut Self, y: i32, radius: i32| {
            for dx in -radius..=radius {
                for dz in -radius..=radius {
                    let out = (dx * dz > 0) == turned && dx * dz != 0;
                    let hole = i32::from(plan.dice.chance(0.15));
                    if dx.abs() + dz.abs() <= radius + i32::from(out) - hole {
                        plan.leaves.insert([dx, base + y, dz], u8::MAX);
                    }
                }
            }
        };
        rhombus(self, rows - 1, widest - 2);
        rhombus(self, rows - 2, widest - 1);
        rhombus(self, rows - 3, widest - 1);
        for y in 1..=rows - 4 {
            rhombus(self, y, widest);
        }
        rhombus(self, 0, widest - 1);
        rhombus(self, -1, (widest - 2).clamp(1, 2));
        for far in 1..=widest - 4 {
            for side in Direction::HORIZONTAL {
                self.log(beside([0, base + rows - 4, 0], side, far), axis(side));
            }
        }
    }

    fn fancy(&mut self) {
        let height = 3 + self.dice.below(12) + 2;
        let trunk = (f64::from(height) * 0.618).floor() as i32;
        let half = f64::from(height) / 2.0;
        let mut ends = vec![([0, height - 5, 0], trunk)];
        for y in (0..=height - 5).rev() {
            if f64::from(y) < f64::from(height) * 0.3 {
                continue;
            }
            let from = half - f64::from(y);
            let width = if from == 0.0 {
                half
            } else if from.abs() >= half {
                0.0
            } else {
                (half * half - from * from).sqrt()
            } * 0.5;
            let far = width * (self.dice.unit() + 0.328);
            let angle = self.dice.unit() * std::f64::consts::TAU;
            let x = (far * angle.sin() + 0.5).floor() as i32;
            let z = (far * angle.cos() + 0.5).floor() as i32;
            let across = f64::from(x * x + z * z).sqrt();
            let base = (f64::from(y - 1) - across * 0.381).floor() as i32;
            ends.push(([x, y - 1, z], base.min(trunk)));
        }
        self.trunk(trunk + 1, false);
        let limit = f64::from(height) * 0.2;
        for (end, base) in ends {
            if f64::from(base) < limit {
                continue;
            }
            if [0, base, 0] != end {
                self.limb([0, base, 0], end);
            }
            for up in 0..=4 {
                let radius = if (1..4).contains(&up) { 3 } else { 2 };
                let at = beside(end, Direction::Up, up);
                self.row(at, radius, false, &mut |_, dx, dz, own| {
                    let square = |step: i32| (f64::from(step) + 0.5).powi(2);
                    square(dx) + square(dz) > f64::from(own * own)
                });
            }
        }
    }

    fn limb(&mut self, from: Spot, to: Spot) {
        let way: Spot = std::array::from_fn(|axis| to[axis] - from[axis]);
        let steps = way.iter().map(|step| step.abs()).max().unwrap_or(0).max(1);
        for step in 0..=steps {
            let part = f64::from(step) / f64::from(steps);
            let at: Spot = std::array::from_fn(|axis| {
                from[axis] + (0.5 + f64::from(way[axis]) * part).floor() as i32
            });
            let (x, z) = ((at[0] - from[0]).abs(), (at[2] - from[2]).abs());
            let along = match x.max(z) {
                0 => Axis::Y,
                most if most == x => Axis::X,
                _ => Axis::Z,
            };
            self.log(at, along);
        }
    }

    fn mushroom(&mut self, red: bool) {
        let mut height = 4 + self.dice.below(3);
        if self.dice.below(12) == 0 {
            height *= 2;
        }
        for y in 0..height {
            self.logs.insert([0, y, 0], Part::Stem);
        }
        if red {
            for y in height - 3..=height {
                let own: i32 = if y < height { 2 } else { 1 };
                for dx in -own..=own {
                    for dz in -own..=own {
                        let (x, z) = (dx.abs() == own, dz.abs() == own);
                        if y < height && x == z {
                            continue;
                        }
                        let faces = [false, y >= height - 1, dz < 0, dz > 0, dx < 0, dx > 0];
                        self.logs.insert([dx, y, dz], Part::Cap(faces));
                    }
                }
            }
            return;
        }
        for dx in -3_i32..=3 {
            for dz in -3_i32..=3 {
                if dx.abs() == 3 && dz.abs() == 3 {
                    continue;
                }
                let near = |a: i32, b: i32| a == -3 || b.abs() == 3 && a == -2;
                let faces = [
                    false,
                    true,
                    near(dz, dx),
                    near(-dz, dx),
                    near(dx, dz),
                    near(-dx, dz),
                ];
                self.logs.insert([dx, height, dz], Part::Cap(faces));
            }
        }
    }

    fn trunk_vines(&mut self) {
        let logs: Vec<_> = self.logs.keys().copied().collect();
        for at in logs {
            for side in Direction::HORIZONTAL {
                let spot = beside(at, side, 1);
                if self.dice.below(3) > 0 && !self.taken(spot) {
                    self.extra.insert(spot, Part::Vine(side.opposite()));
                }
            }
        }
    }

    fn leaf_vines(&mut self, chance: f64) {
        let leaves: Vec<_> = self.leaves.keys().copied().collect();
        for at in leaves {
            for side in Direction::HORIZONTAL {
                let mut spot = beside(at, side, 1);
                if self.taken(spot) || !self.dice.chance(chance) {
                    continue;
                }
                for _ in 0..5 {
                    if self.taken(spot) {
                        break;
                    }
                    self.extra.insert(spot, Part::Vine(side.opposite()));
                    spot = beside(spot, Direction::Down, 1);
                }
            }
        }
    }

    fn cocoa(&mut self) {
        if !self.dice.chance(0.2) {
            return;
        }
        for y in 0..=2 {
            for side in Direction::HORIZONTAL {
                if self.dice.chance(0.25) {
                    let age = self.dice.below(3) as u8;
                    let spot = beside([0, y, 0], side, 1);
                    self.extra.insert(spot, Part::Cocoa(side.opposite(), age));
                }
            }
        }
    }

    /// Pale strands below the crown.
    fn moss(&mut self) {
        let leaves: Vec<_> = self.leaves.keys().copied().collect();
        for at in leaves {
            let mut spot = beside(at, Direction::Down, 1);
            if self.taken(spot) || !self.dice.chance(0.15) {
                continue;
            }
            loop {
                self.extra.insert(spot, Part::Moss(true));
                spot = beside(spot, Direction::Down, 1);
                if self.taken(spot) || self.dice.below(2) == 0 || spot[1] < 1 {
                    break;
                }
            }
        }
    }

    fn taken(&self, at: Spot) -> bool {
        self.logs.contains_key(&at) || self.leaves.contains_key(&at) || self.extra.contains_key(&at)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_tree_holds_together() {
        for tree in Tree::ALL {
            for seed in 0..200 {
                let shape = tree.shape(seed);
                assert_eq!(shape, tree.shape(seed), "{tree:?} {seed}");
                let parts: BTreeMap<Spot, Part> = shape.iter().copied().collect();
                assert_eq!(parts.len(), shape.len(), "{tree:?} {seed} overlaps itself");
                for (&[x, y, z], part) in &parts {
                    let side = Tree::REACH + i32::from(tree.wide());
                    assert!(
                        (-Tree::REACH..=side).contains(&x) && (-Tree::REACH..=side).contains(&z),
                        "{tree:?} {seed} reaches {x} {z}"
                    );
                    assert!((-5..=40).contains(&y), "{tree:?} {seed} at {y}");
                    // A leaf has a log or a leaf nearer to one beside it.
                    if let Part::Leaves(far) | Part::Bloom(far) = *part {
                        assert!((1..=FAR).contains(&far));
                        let near = Direction::ALL.iter().any(|&face| {
                            match parts.get(&beside([x, y, z], face, 1)) {
                                Some(Part::Log(_) | Part::Stem) => far == 1,
                                Some(Part::Leaves(other) | Part::Bloom(other)) => other + 1 == far,
                                _ => false,
                            }
                        });
                        assert!(near, "{tree:?} {seed}: loose leaf at {x} {y} {z}");
                    }
                }
                let crown = shape
                    .iter()
                    .filter(|(_, part)| matches!(part, Part::Leaves(_) | Part::Cap(_)));
                assert!(crown.count() >= 9, "{tree:?} {seed} is bare");
                if tree != Tree::Mangrove {
                    assert!(matches!(
                        parts.get(&[0, 0, 0]),
                        Some(Part::Log(Axis::Y) | Part::Stem)
                    ));
                }
            }
        }
    }

    #[test]
    fn every_part_has_a_number_and_a_block() {
        let catalog = crate::Catalog::embedded().unwrap();
        for (index, part) in Part::all().enumerate() {
            assert_eq!(part.index(), index, "{part:?}");
        }
        assert_eq!(Part::all().count(), Part::COUNT);
        for (index, tree) in Tree::ALL.into_iter().enumerate() {
            assert_eq!(tree as usize, index);
            for part in Part::all() {
                let (key, properties) = tree.block(part);
                let properties = properties
                    .into_iter()
                    .map(|(name, value)| (name.to_owned(), value.to_owned()))
                    .collect();
                catalog.resolve(key, &properties).unwrap();
            }
        }
    }

    #[test]
    fn vines_and_moss_have_something_to_hang_on() {
        for tree in [
            Tree::SwampOak,
            Tree::Jungle,
            Tree::MegaJungle,
            Tree::PaleOak,
            Tree::Mangrove,
        ] {
            let mut seen = 0;
            for seed in 0..60 {
                let parts: BTreeMap<Spot, Part> = tree.shape(seed).into_iter().collect();
                for (&at, part) in &parts {
                    let above = parts.get(&beside(at, Direction::Up, 1));
                    match part {
                        Part::Vine(face) => {
                            seen += 1;
                            let wall = parts.get(&beside(at, *face, 1));
                            assert!(
                                matches!(wall, Some(Part::Log(_) | Part::Leaves(_) | Part::Root))
                                    || above == Some(part)
                            );
                        }
                        Part::Moss(end) => {
                            seen += 1;
                            assert!(above.is_some());
                            let below = parts.get(&beside(at, Direction::Down, 1));
                            assert_eq!(*end, !matches!(below, Some(Part::Moss(_))));
                        }
                        _ => {}
                    }
                }
            }
            assert!(seen > 0, "{tree:?}");
        }
    }
}
