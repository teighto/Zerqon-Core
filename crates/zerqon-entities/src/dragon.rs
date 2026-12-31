//! The ender dragon. It flies between 24 points around the middle of the
//! world, spits fire, lands on the fountain and goes there to die.
use super::{EntityChange, Mob, PlayerTarget, Shot, WorldQuery, distance_squared, physics, random};
use std::collections::VecDeque;
use uuid::Uuid;

pub type Point = [f64; 3];
type Node = [i32; 3];
/// The number, the feet and the width and height of a part.
pub type Part = (i32, Point, [f64; 2]);

/// Width and height of the head, the neck, the body, three pieces of the tail
/// and two wings. Clients give them the numbers after that of the dragon.
const PARTS: [[f64; 2]; 8] = [
    [1.0, 1.0],
    [3.0, 3.0],
    [5.0, 3.0],
    [2.0, 2.0],
    [2.0, 2.0],
    [2.0, 2.0],
    [4.0, 2.0],
    [4.0, 2.0],
];
const HEAD: usize = 0;
const NECK: usize = 1;
const BODY: usize = 2;
const WINGS: [usize; 2] = [6, 7];

/// Which points each point leads to, one bit for each.
const ROADS: [u32; 24] = [
    6146, 8197, 8202, 16404, 32808, 32848, 65696, 131_392, 131_712, 263_424, 526_848, 525_313,
    1_581_057, 3_166_214, 2_138_120, 6_373_424, 4_358_208, 12_910_976, 9_044_480, 9_706_496,
    15_216_640, 13_688_832, 11_763_712, 8_257_536,
];

/// How long the body stays in the air, and what it leaves.
pub(super) const DEATH: u8 = 200;
const FIRST_BOUNTY: f32 = 12_000.0;
const BOUNTY: f32 = 500.0;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[repr(u8)]
pub enum Phase {
    Holding,
    Strafing,
    Approach,
    Landing,
    Takeoff,
    Flaming,
    Scanning,
    Attacking,
    Charging,
    Dying,
    Hovering,
}

impl Phase {
    const ALL: [Self; 11] = [
        Self::Holding,
        Self::Strafing,
        Self::Approach,
        Self::Landing,
        Self::Takeoff,
        Self::Flaming,
        Self::Scanning,
        Self::Attacking,
        Self::Charging,
        Self::Dying,
        Self::Hovering,
    ];
    fn of(mob: &Mob) -> Self {
        let number = usize::from(mob.extra.phase);
        Self::ALL.get(number).copied().unwrap_or(Self::Holding)
    }
    fn sits(self) -> bool {
        use Phase::*;
        matches!(self, Flaming | Scanning | Attacking | Hovering)
    }
}

/// What the dragon has to know about its world.
#[derive(Clone, Debug, Default)]
pub struct Den {
    /// The dragon of the fight. Any other one flies alone.
    pub master: Option<Uuid>,
    /// How many crystals stand on the towers.
    pub guards: u32,
    /// Every crystal by its number.
    pub crystals: Vec<(i32, Point)>,
    /// Nobody has killed a dragon here yet.
    pub first: bool,
    /// Whether it breaks blocks, and whether it leaves experience.
    pub breaks: bool,
    pub drops: bool,
}

/// Somebody that the wings and the head may hit.
#[derive(Clone, Copy)]
pub(super) struct Body {
    pub id: i32,
    pub player: bool,
    pub position: Point,
    pub size: [f64; 2],
}

/// What a tick of the dragon does to others.
#[derive(Default)]
pub(super) struct Deeds {
    pub changes: Vec<EntityChange>,
    /// The one who is hit, and how hard.
    pub hits: Vec<(Body, f32)>,
    pub rewards: Vec<(Point, u32)>,
}

#[derive(Clone, Debug)]
struct Path {
    nodes: Vec<Node>,
    next: usize,
}

impl Path {
    fn done(&self) -> bool {
        self.next >= self.nodes.len()
    }
}

/// The flight of one dragon. It starts anew after a restart.
#[derive(Clone, Debug)]
pub(super) struct Flight {
    age: u64,
    path: Option<Path>,
    target: Option<Point>,
    prey: Option<i32>,
    turn: f32,
    /// Height and direction in the last ticks, the newest first.
    trail: VecDeque<(f64, f32)>,
    clock: u32,
    flames: u32,
    charge: u32,
    clockwise: bool,
    first: bool,
    stuck: bool,
    pub bruises: f32,
    crystal: Option<(i32, Point)>,
    nodes: Option<[Node; 24]>,
    parts: [Point; 8],
}

impl Default for Flight {
    fn default() -> Self {
        Self {
            age: 0,
            path: None,
            target: None,
            prey: None,
            turn: 0.0,
            trail: VecDeque::new(),
            clock: 0,
            flames: 0,
            charge: 0,
            clockwise: false,
            first: true,
            stuck: false,
            bruises: 0.0,
            crystal: None,
            nodes: None,
            parts: [[f64::NAN; 3]; 8],
        }
    }
}

/// The surroundings in one tick.
pub(super) struct Sky<'a, W> {
    pub den: &'a Den,
    pub world: &'a W,
    pub players: &'a [PlayerTarget],
    pub bodies: &'a [Body],
}

fn unit(rng: &mut u64) -> f64 {
    (random(rng) >> 11) as f64 / (1u64 << 53) as f64
}

/// One of the numbers below `most`.
fn below(rng: &mut u64, most: u32) -> u32 {
    (random(rng) % u64::from(most.max(1))) as u32
}

fn wrap(angle: f64) -> f64 {
    (angle + 180.0).rem_euclid(360.0) - 180.0
}

fn length(v: Point) -> f64 {
    v.iter().map(|axis| axis * axis).sum::<f64>().sqrt()
}

fn normal(v: Point) -> Point {
    let length = length(v);
    if length < 1e-5 {
        return [0.0; 3];
    }
    v.map(|axis| axis / length)
}

fn dot(a: Point, b: Point) -> f64 {
    a.iter().zip(b).map(|(a, b)| a * b).sum()
}

/// Its body points against the way it looks.
fn heading(yaw: f32) -> Point {
    let (sin, cos) = f64::from(yaw).to_radians().sin_cos();
    [sin, 0.0, -cos]
}

fn far(a: Node, b: Node) -> f64 {
    let gap: Point = std::array::from_fn(|axis| f64::from(a[axis] - b[axis]));
    length(gap)
}

/// The box of a part whose feet are here.
fn bounds(part: usize, at: Point) -> [Point; 2] {
    let [width, height] = PARTS[part];
    let half = width / 2.0;
    [
        [at[0] - half, at[1], at[2] - half],
        [at[0] + half, at[1] + height, at[2] + half],
    ]
}

fn touches([low, high]: [Point; 2], body: &Body) -> bool {
    let half = body.size[0] / 2.0;
    let [x, y, z] = body.position;
    low[0] < x + half
        && high[0] > x - half
        && low[1] < y + body.size[1]
        && high[1] > y
        && low[2] < z + half
        && high[2] > z - half
}

fn grow([low, high]: [Point; 2], by: Point) -> [Point; 2] {
    [
        std::array::from_fn(|axis| low[axis] - by[axis]),
        std::array::from_fn(|axis| high[axis] + by[axis]),
    ]
}

/// The free place on the fountain in the middle.
fn podium(world: &impl WorldQuery) -> Node {
    [0, world.surface_y(0, 0).unwrap_or(0), 0]
}

fn middle([x, y, z]: Node) -> Point {
    [f64::from(x) + 0.5, f64::from(y), f64::from(z) + 0.5]
}

pub(super) fn new_phase(mob: &mut Mob, flight: &mut Flight, phase: Phase) -> bool {
    if Phase::of(mob) == phase {
        return false;
    }
    mob.extra.phase = phase as u8;
    flight.target = None;
    flight.path = None;
    flight.clock = 0;
    match phase {
        Phase::Strafing => {
            flight.charge = 0;
            flight.prey = None;
        }
        Phase::Takeoff => flight.first = true,
        Phase::Flaming => flight.flames += 1,
        _ => {}
    }
    true
}

impl Flight {
    /// Where every part is, with its width and height.
    pub fn parts(&self, mob: &Mob) -> [(Point, [f64; 2]); 8] {
        let parts = if self.parts[HEAD][0].is_nan() {
            self.place(mob)
        } else {
            self.parts
        };
        std::array::from_fn(|part| (parts[part], PARTS[part]))
    }

    fn past(&self, ticks: usize) -> (f64, f32) {
        let last = self.trail.back().copied().unwrap_or_default();
        self.trail.get(ticks).copied().unwrap_or(last)
    }

    fn place(&self, mob: &Mob) -> [Point; 8] {
        let past = |ticks: usize| {
            if self.trail.is_empty() {
                (mob.position[1], mob.yaw)
            } else {
                self.past(ticks)
            }
        };
        let (five, ten) = (past(5), past(10));
        let (rise, level) = ((five.0 - ten.0) * 10.0).to_radians().sin_cos();
        let yaw = f64::from(mob.yaw).to_radians();
        let (sin, cos) = yaw.sin_cos();
        let (look_sin, look_cos) = (yaw - f64::from(self.turn) * 0.01).sin_cos();
        let lift = if Phase::of(mob).sits() {
            -1.0
        } else {
            five.0 - past(0).0
        };
        let ahead = |reach: f64| {
            [
                look_sin * reach * level,
                lift + rise * reach,
                -look_cos * reach * level,
            ]
        };
        let tail = |piece: usize| {
            let old = past(12 + piece * 2);
            let bend = yaw + wrap(f64::from(old.1 - five.1)).to_radians();
            let (bend_sin, bend_cos) = bend.sin_cos();
            let reach = (piece + 1) as f64 * 2.0;
            [
                -(sin * 1.5 + bend_sin * reach) * level,
                old.0 - five.0 - (reach + 1.5) * rise + 1.5,
                (cos * 1.5 + bend_cos * reach) * level,
            ]
        };
        let offsets = [
            ahead(6.5),
            ahead(5.5),
            [sin * 0.5, 0.0, -cos * 0.5],
            tail(0),
            tail(1),
            tail(2),
            [cos * 4.5, 2.0, sin * 4.5],
            [cos * -4.5, 2.0, sin * -4.5],
        ];
        offsets.map(|offset| std::array::from_fn(|axis| mob.position[axis] + offset[axis]))
    }

    fn nodes(&mut self, world: &impl WorldQuery) -> &[Node; 24] {
        self.nodes.get_or_insert_with(|| {
            std::array::from_fn(|index| {
                let (reach, step, count, above) = match index {
                    0..12 => (60.0, index, 12.0, 5),
                    12..20 => (40.0, index - 12, 8.0, 15),
                    _ => (20.0, index - 20, 4.0, 5),
                };
                let angle =
                    2.0 * (-std::f64::consts::PI + std::f64::consts::PI / count * step as f64);
                let x = (reach * angle.cos()).floor() as i32;
                let z = (reach * angle.sin()).floor() as i32;
                [x, (world.surface_y(x, z).unwrap_or(0) + above).max(73), z]
            })
        })
    }

    /// The nearest point. Without crystals it stays on the inner circles.
    fn nearest(&mut self, at: Point, guards: Option<u32>, world: &impl WorldQuery) -> usize {
        let from = if guards.unwrap_or(0) == 0 { 12 } else { 0 };
        let at = at.map(|axis| axis.floor() as i32);
        let nodes = self.nodes(world);
        let mut best = (100.0, 0);
        for (index, node) in nodes.iter().enumerate().skip(from) {
            let gap = far(*node, at);
            if gap < best.0 {
                best = (gap, index);
            }
        }
        best.1
    }

    fn route(
        &mut self,
        (from, to): (usize, usize),
        beyond: Option<Node>,
        guards: Option<u32>,
        world: &impl WorldQuery,
    ) -> Option<Path> {
        let start = if guards.unwrap_or(0) == 0 { 12 } else { 0 };
        let nodes = *self.nodes(world);
        let mut costs = [f64::INFINITY; 24];
        let mut before = [None; 24];
        let mut closed = [false; 24];
        costs[from] = 0.0;
        let mut closest = from;
        let ahead = |index: usize| far(nodes[index], nodes[to]);
        loop {
            let open = (0..24).filter(|&index| !closed[index] && costs[index].is_finite());
            let next =
                open.min_by(|&a, &b| (costs[a] + ahead(a)).total_cmp(&(costs[b] + ahead(b))));
            let Some(here) = next else {
                break;
            };
            if ahead(here) < ahead(closest) {
                closest = here;
            }
            if here == to {
                break;
            }
            closed[here] = true;
            for index in start..24 {
                let cost = costs[here] + far(nodes[here], nodes[index]);
                if ROADS[here] & 1 << index != 0 && !closed[index] && cost < costs[index] {
                    (costs[index], before[index]) = (cost, Some(here));
                }
            }
        }
        if closest == from && to != from {
            return None;
        }
        let mut way: Vec<Node> = beyond.into_iter().collect();
        let mut here = Some(closest);
        while let Some(index) = here {
            way.push(nodes[index]);
            here = before[index];
        }
        way.reverse();
        Some(Path {
            nodes: way,
            next: 0,
        })
    }

    fn follow(&mut self, rng: &mut u64) {
        let Some(path) = self.path.as_mut().filter(|path| !path.done()) else {
            return;
        };
        let [x, y, z] = path.nodes[path.next];
        path.next += 1;
        let y = f64::from(y) + unit(rng) * 20.0;
        self.target = Some([f64::from(x), y, f64::from(z)]);
    }

    fn arrived(&self, mob: &Mob) -> bool {
        let gap = self
            .target
            .map_or(0.0, |target| distance_squared(target, mob.position));
        !(100.0..=22_500.0).contains(&gap)
    }

    /// Goes on around the circle.
    fn circle(
        &mut self,
        mob: &Mob,
        outer: bool,
        guards: Option<u32>,
        (world, rng): (&impl WorldQuery, &mut u64),
    ) {
        if self.path.as_ref().is_none_or(Path::done) {
            let from = self.nearest(mob.position, guards, world);
            let mut to = from as i32;
            if below(rng, 8) == 0 {
                self.clockwise = !self.clockwise;
                to += 6;
            }
            to += if self.clockwise { 1 } else { -1 };
            let to = if outer {
                to.rem_euclid(12)
            } else {
                ((to - 12) & 7) + 12
            };
            self.path = self.route((from, to as usize), None, guards, world);
            if let Some(path) = &mut self.path {
                path.next += 1;
            }
        }
        self.follow(rng);
    }

    /// Turns on a player.
    fn strafe(
        &mut self,
        mob: &mut Mob,
        prey: &PlayerTarget,
        sky: &Sky<'_, impl WorldQuery>,
        rng: &mut u64,
    ) {
        new_phase(mob, self, Phase::Strafing);
        self.prey = Some(prey.id);
        let guards = sky.guards(mob);
        let from = self.nearest(mob.position, guards, sky.world);
        let to = self.nearest(prey.position, guards, sky.world);
        let [x, y, z] = prey.position;
        let gap = (x.floor() - mob.position[0]).hypot(z.floor() - mob.position[2]);
        let above = (0.4 + gap / 80.0 - 1.0).min(10.0);
        let beyond = [x, y + above, z].map(|axis| axis.floor() as i32);
        self.path = self.route((from, to), Some(beyond), guards, sky.world);
        if let Some(path) = &mut self.path {
            path.next += 1;
            self.follow(rng);
        }
    }

    /// One tick of a dragon that lives.
    pub fn live(
        &mut self,
        mob: &mut Mob,
        sky: &Sky<'_, impl WorldQuery>,
        rng: &mut u64,
        deeds: &mut Deeds,
    ) {
        self.age += 1;
        self.heal(mob, sky, rng, deeds);
        mob.yaw = wrap(f64::from(mob.yaw)) as f32;
        let now = (mob.position[1], mob.yaw);
        self.trail.push_front(now);
        self.trail.truncate(64);
        let before = Phase::of(mob);
        self.think(mob, sky, rng, deeds);
        if Phase::of(mob) != before {
            self.think(mob, sky, rng, deeds);
        }
        if Phase::of(mob) != before {
            deeds.changes.push(EntityChange::Look { id: mob.id });
        }
        if !mob.alive() {
            return;
        }
        self.fly(mob);
        mob.head_yaw = mob.yaw;
        self.parts = self.place(mob);
        if mob.hurt_ticks <= 10 {
            self.strike(mob, sky, deeds);
        }
        self.ram(mob, sky, deeds);
    }

    fn heal(
        &mut self,
        mob: &mut Mob,
        sky: &Sky<'_, impl WorldQuery>,
        rng: &mut u64,
        deeds: &mut Deeds,
    ) {
        let there = |id: i32| sky.den.crystals.iter().any(|(other, _)| *other == id);
        if self.crystal.is_some_and(|(id, _)| !there(id)) {
            self.crystal = None;
        }
        if self.crystal.is_some()
            && self.age.is_multiple_of(10)
            && mob.health < mob.maximum_health()
        {
            mob.health = (mob.health + 1.0).min(mob.maximum_health());
            deeds.changes.push(EntityChange::Health {
                id: mob.id,
                health: mob.health,
            });
        }
        if below(rng, 10) == 0 {
            let [width, height] = mob.dimensions();
            let reach = width / 2.0 + 32.0;
            let near = sky.den.crystals.iter().filter(|(_, at)| {
                (at[0] - mob.position[0]).abs() < reach + 1.0
                    && (at[2] - mob.position[2]).abs() < reach + 1.0
                    && at[1] < mob.position[1] + height + 32.0
                    && at[1] + 2.0 > mob.position[1] - 32.0
            });
            let gap = |at: Point| distance_squared(at, mob.position);
            self.crystal = near.min_by(|a, b| gap(a.1).total_cmp(&gap(b.1))).copied();
        }
    }

    fn think(
        &mut self,
        mob: &mut Mob,
        sky: &Sky<'_, impl WorldQuery>,
        rng: &mut u64,
        deeds: &mut Deeds,
    ) {
        let guards = sky.guards(mob);
        let world = sky.world;
        match Phase::of(mob) {
            Phase::Holding => {
                if !self.arrived(mob) {
                    return;
                }
                if self.path.as_ref().is_some_and(Path::done) {
                    let count = guards.unwrap_or(0);
                    if below(rng, count + 3) == 0 {
                        new_phase(mob, self, Phase::Approach);
                        return;
                    }
                    let middle = middle(podium(world));
                    if let Some(prey) = sky.closest(middle, f64::INFINITY, |_| true) {
                        let calm = distance_squared(middle, prey.position) / 512.0 + 2.0;
                        if below(rng, calm.min(1e6) as u32) == 0 || below(rng, count + 2) == 0 {
                            self.strafe(mob, &prey, sky, rng);
                            return;
                        }
                    }
                }
                self.circle(mob, guards.is_some(), guards, (world, rng));
            }
            Phase::Strafing => self.hunt(mob, sky, rng, deeds),
            Phase::Approach => {
                if !self.arrived(mob) {
                    return;
                }
                if self.path.as_ref().is_none_or(Path::done) {
                    let from = self.nearest(mob.position, guards, world);
                    let podium = podium(world);
                    let prey = sky.closest(middle(podium), f64::INFINITY, |_| true);
                    // It comes from the side where nobody stands.
                    let side = match prey {
                        Some(prey) => {
                            let to = normal([prey.position[0], 0.0, prey.position[2]]);
                            [-to[0] * 40.0, 105.0, -to[2] * 40.0]
                        }
                        None => [40.0, f64::from(podium[1]), 0.0],
                    };
                    let to = self.nearest(side, guards, world);
                    self.path = self.route((from, to), Some(podium), guards, world);
                    if let Some(path) = &mut self.path {
                        path.next += 1;
                    }
                }
                self.follow(rng);
                if self.path.as_ref().is_some_and(Path::done) {
                    new_phase(mob, self, Phase::Landing);
                }
            }
            Phase::Landing => {
                let target = *self.target.get_or_insert_with(|| middle(podium(world)));
                if distance_squared(target, mob.position) < 1.0 {
                    self.flames = 0;
                    new_phase(mob, self, Phase::Scanning);
                }
            }
            Phase::Takeoff => {
                let podium = middle(podium(world));
                if self.first || self.path.is_none() {
                    self.first = false;
                    let from = self.nearest(mob.position, guards, world);
                    let steep = (distance_squared(podium, mob.position).sqrt() / 4.0).max(1.0);
                    let level = (6.0 / steep * 7.5).to_radians().cos();
                    // Away from where the head points.
                    let ahead = heading(mob.yaw).map(|axis| axis * level * 40.0);
                    let side = [ahead[0], 105.0, ahead[2]];
                    let to = self.nearest(side, guards, world) as i32;
                    let to = if guards.unwrap_or(0) > 0 {
                        to.rem_euclid(12)
                    } else {
                        ((to - 12) & 7) + 12
                    };
                    self.path = self.route((from, to as usize), None, guards, world);
                    if let Some(path) = &mut self.path {
                        path.next += 1;
                    }
                    self.follow(rng);
                } else if distance_squared(podium, mob.position) >= 100.0 {
                    new_phase(mob, self, Phase::Holding);
                }
            }
            Phase::Flaming => {
                self.clock += 1;
                if self.clock >= 200 {
                    let next = if self.flames >= 4 {
                        Phase::Takeoff
                    } else {
                        Phase::Scanning
                    };
                    new_phase(mob, self, next);
                } else if self.clock == 10 {
                    self.breathe(mob, world, deeds);
                }
            }
            Phase::Scanning => self.scan(mob, sky),
            Phase::Attacking => {
                self.clock += 1;
                if self.clock >= 40 {
                    new_phase(mob, self, Phase::Flaming);
                }
            }
            Phase::Charging => {
                let Some(target) = self.target else {
                    new_phase(mob, self, Phase::Holding);
                    return;
                };
                if self.clock > 0 {
                    self.clock += 1;
                    if self.clock > 10 {
                        new_phase(mob, self, Phase::Holding);
                        return;
                    }
                }
                let gap = distance_squared(target, mob.position);
                if !(100.0..=22_500.0).contains(&gap) {
                    self.clock += 1;
                }
            }
            Phase::Dying => {
                let target = *self.target.get_or_insert_with(|| middle(podium(world)));
                let gap = distance_squared(target, mob.position);
                if (100.0..=22_500.0).contains(&gap) {
                    mob.health = 1.0;
                    return;
                }
                mob.health = 0.0;
                mob.death_ticks = 1;
                deeds.changes.push(EntityChange::Health {
                    id: mob.id,
                    health: 0.0,
                });
                deeds.changes.push(EntityChange::Died { id: mob.id });
            }
            Phase::Hovering => {
                self.target.get_or_insert(mob.position);
            }
        }
    }

    fn hunt(
        &mut self,
        mob: &mut Mob,
        sky: &Sky<'_, impl WorldQuery>,
        rng: &mut u64,
        deeds: &mut Deeds,
    ) {
        let prey = self
            .prey
            .and_then(|id| sky.players.iter().find(|player| player.id == id))
            .filter(|player| player.attackable)
            .copied();
        let Some(prey) = prey else {
            new_phase(mob, self, Phase::Holding);
            return;
        };
        let [x, y, z] = prey.position;
        if self.path.as_ref().is_some_and(Path::done) {
            let gap = (x - mob.position[0]).hypot(z - mob.position[2]);
            self.target = Some([x, y + (0.4 + gap / 80.0 - 1.0).min(10.0), z]);
        }
        if self.arrived(mob) {
            let guards = sky.guards(mob);
            self.circle(mob, guards.unwrap_or(0) > 0, guards, (sky.world, rng));
        }
        if distance_squared(prey.position, mob.position) >= 4096.0 || !sees(mob, &prey, sky.world) {
            self.charge = self.charge.saturating_sub(1);
            return;
        }
        self.charge += 1;
        let to = normal([x - mob.position[0], 0.0, z - mob.position[2]]);
        let angle = dot(heading(mob.yaw), to)
            .clamp(-1.0, 1.0)
            .acos()
            .to_degrees()
            + 0.5;
        if self.charge < 5 || angle >= 10.0 {
            return;
        }
        let head = self.place(mob)[HEAD];
        let ahead = heading(mob.yaw);
        let origin = [head[0] + ahead[0], head[1] + 1.0, head[2] + ahead[2]];
        deeds.changes.push(EntityChange::Shoot {
            shooter: mob.id,
            shot: Shot::DragonFireball,
            origin,
            target: prey.id,
            aim: [x, y + 0.9, z],
        });
        self.charge = 0;
        new_phase(mob, self, Phase::Holding);
    }

    fn scan(&mut self, mob: &mut Mob, sky: &Sky<'_, impl WorldQuery>) {
        self.clock += 1;
        let height = mob.position[1];
        let near = sky.closest(mob.position, 20.0, |player| {
            (player.position[1] - height).abs() <= 10.0 && sees(mob, player, sky.world)
        });
        if let Some(prey) = near {
            if self.clock > 25 {
                new_phase(mob, self, Phase::Attacking);
                return;
            }
            let [x, _, z] = prey.position;
            let to = normal([x - mob.position[0], 0.0, z - mob.position[2]]);
            let angle = dot(heading(mob.yaw), to)
                .clamp(-1.0, 1.0)
                .acos()
                .to_degrees()
                + 0.5;
            if angle > 10.0 {
                let head = self.place(mob)[HEAD];
                let (dx, dz) = (x - head[0], z - head[2]);
                let toward = 180.0 - dx.atan2(dz).to_degrees() - f64::from(mob.yaw);
                let toward = wrap(toward).clamp(-100.0, 100.0);
                let gap = dx.hypot(dz) + 1.0;
                self.turn *= 0.8;
                self.turn += (toward * (0.7 / gap.min(40.0) / gap)) as f32;
                mob.yaw += self.turn;
            }
        } else if self.clock >= 100 {
            let prey = sky.closest(mob.position, 150.0, |player| sees(mob, player, sky.world));
            new_phase(mob, self, Phase::Takeoff);
            if let Some(prey) = prey {
                new_phase(mob, self, Phase::Charging);
                self.target = Some(prey.position);
            }
        }
    }

    /// Leaves a cloud on the ground before its head.
    fn breathe(&self, mob: &Mob, world: &impl WorldQuery, deeds: &mut Deeds) {
        let head = self.parts(mob)[HEAD].0;
        let to = normal([head[0] - mob.position[0], 0.0, head[2] - mob.position[2]]);
        let (x, z) = (head[0] + to[0] * 2.5, head[2] + to[2] * 2.5);
        let top = head[1] + 0.5;
        let (cx, cz) = (x.floor() as i32, z.floor() as i32);
        let mut y = top.floor() as i32;
        while y >= 0 && !world.block_solid(cx, y, cz) {
            y -= 1;
        }
        let y = if y < 0 { top.floor() as i32 } else { y };
        deeds.changes.push(EntityChange::Breath {
            id: mob.id,
            at: [x, f64::from(y + 1), z],
        });
    }

    fn fly(&mut self, mob: &mut Mob) {
        let Some(target) = self.target else {
            return;
        };
        let phase = Phase::of(mob);
        let speed = match phase {
            Phase::Landing => 1.5,
            Phase::Charging | Phase::Dying => 3.0,
            Phase::Hovering => 1.0,
            _ => 0.6,
        };
        let pace = mob.velocity[0].hypot(mob.velocity[2]) + 1.0;
        let agility = match phase {
            Phase::Landing => pace.min(40.0) / pace,
            _ => 0.7 / pace.min(40.0) / pace,
        };
        let [dx, dy, dz]: Point = std::array::from_fn(|axis| target[axis] - mob.position[axis]);
        let gap = dx * dx + dy * dy + dz * dz;
        let flat = dx.hypot(dz);
        let climb = if flat > 0.0 {
            (dy / flat).clamp(-speed, speed)
        } else {
            dy
        };
        mob.velocity[1] += climb * 0.01;
        let to = normal([dx, dy, dz]);
        let [sin, _, back] = heading(mob.yaw);
        let ahead = normal([sin, mob.velocity[1], back]);
        let straight = ((dot(ahead, to) + 0.5) / 1.5).max(0.0);
        if dx.abs() > 1e-5 || dz.abs() > 1e-5 {
            let toward = 180.0 - dx.atan2(dz).to_degrees() - f64::from(mob.yaw);
            let toward = wrap(toward).clamp(-50.0, 50.0);
            self.turn = self.turn * 0.8 + (toward * agility) as f32;
            mob.yaw += self.turn * 0.1;
        }
        let near = 2.0 / (gap + 1.0);
        let push = 0.06 * (straight * near + 1.0 - near);
        let way = heading(mob.yaw);
        mob.velocity[0] += way[0] * push;
        mob.velocity[2] += way[2] * push;
        for axis in &mut mob.velocity {
            *axis = axis.clamp(-4.0, 4.0);
        }
        let slowed = if self.stuck { 0.8 } else { 1.0 };
        for (place, speed) in mob.position.iter_mut().zip(mob.velocity) {
            *place += speed * slowed;
        }
        let drag = 0.8 + 0.15 * (dot(normal(mob.velocity), ahead) + 1.0) / 2.0;
        mob.velocity[0] *= drag;
        mob.velocity[1] *= 0.91;
        mob.velocity[2] *= drag;
        mob.on_ground = false;
    }

    /// The wings throw everybody away, the head and the neck bite.
    fn strike(&self, mob: &Mob, sky: &Sky<'_, impl WorldQuery>, deeds: &mut Deeds) {
        let [low, high] = bounds(BODY, self.parts[BODY]);
        let (x, z) = ((low[0] + high[0]) / 2.0, (low[2] + high[2]) / 2.0);
        for wing in WINGS {
            let mut room = grow(bounds(wing, self.parts[wing]), [4.0, 2.0, 4.0]);
            room.iter_mut().for_each(|corner| corner[1] -= 2.0);
            for body in sky.bodies.iter().filter(|body| touches(room, body)) {
                let (dx, dz) = (body.position[0] - x, body.position[2] - z);
                let gap = (dx * dx + dz * dz).max(0.1);
                if body.player {
                    deeds.changes.push(EntityChange::Shove {
                        player: body.id,
                        push: [dx / gap * 4.0, 0.2, dz / gap * 4.0],
                    });
                }
                if !Phase::of(mob).sits() {
                    deeds.hits.push((*body, 5.0));
                }
            }
        }
        for part in [HEAD, NECK] {
            let room = grow(bounds(part, self.parts[part]), [1.0; 3]);
            for body in sky.bodies.iter().filter(|body| touches(room, body)) {
                deeds.hits.push((*body, 10.0));
            }
        }
    }

    /// Goes through all blocks but the hardest ones.
    fn ram(&mut self, mob: &Mob, sky: &Sky<'_, impl WorldQuery>, deeds: &mut Deeds) {
        self.stuck = false;
        let mut broken = Vec::new();
        for part in [HEAD, NECK, BODY] {
            let [low, high] =
                bounds(part, self.parts[part]).map(|corner| corner.map(|axis| axis.floor() as i32));
            for x in low[0]..=high[0] {
                for y in low[1]..=high[1] {
                    for z in low[2]..=high[2] {
                        match sky.world.breakable(x, y, z) {
                            Some(true) if sky.den.breaks => broken.push([x, y, z]),
                            Some(_) => self.stuck = true,
                            None => {}
                        }
                    }
                }
            }
        }
        if !broken.is_empty() {
            broken.sort_unstable();
            broken.dedup();
            deeds.changes.push(EntityChange::Rammed {
                id: mob.id,
                blocks: broken,
            });
        }
    }

    /// Rises for ten seconds and then falls apart into light. Returns whether
    /// it is gone.
    pub fn die(&mut self, mob: &mut Mob, den: &Den, deeds: &mut Deeds) -> bool {
        let first = den.master == Some(mob.uuid) && den.first;
        let bounty = if first { FIRST_BOUNTY } else { BOUNTY };
        let mut leave = |share: f32| {
            if den.drops {
                let amount = (bounty * share).floor() as u32;
                deeds.rewards.push((mob.position, amount));
            }
        };
        if mob.death_ticks > 150 && mob.death_ticks.is_multiple_of(5) {
            leave(0.08);
        }
        if mob.death_ticks >= DEATH {
            leave(0.2);
            return true;
        }
        mob.position[1] += 0.1;
        for part in &mut self.parts {
            part[1] += 0.1;
        }
        mob.velocity = [0.0; 3];
        false
    }

    /// Somebody destroyed a crystal. Returns whether it was the one that
    /// healed this dragon.
    pub fn bereft(
        &mut self,
        mob: &mut Mob,
        crystal: i32,
        by: Option<&PlayerTarget>,
        sky: &Sky<'_, impl WorldQuery>,
        rng: &mut u64,
    ) -> bool {
        let own = self.crystal.is_some_and(|(id, _)| id == crystal);
        if own {
            self.crystal = None;
        }
        if Phase::of(mob) == Phase::Holding
            && let Some(prey) = by.filter(|prey| prey.attackable)
        {
            self.strafe(mob, prey, sky, rng);
        }
        own
    }
}

impl<W: WorldQuery> Sky<'_, W> {
    /// The crystals on the towers, if this dragon belongs to the fight.
    fn guards(&self, mob: &Mob) -> Option<u32> {
        (self.den.master == Some(mob.uuid)).then_some(self.den.guards)
    }

    fn closest(
        &self,
        to: Point,
        reach: f64,
        fits: impl Fn(&PlayerTarget) -> bool,
    ) -> Option<PlayerTarget> {
        let gap = |player: &PlayerTarget| distance_squared(player.position, to);
        self.players
            .iter()
            .filter(|player| player.attackable && gap(player) <= reach * reach && fits(player))
            .min_by(|a, b| gap(a).total_cmp(&gap(b)))
            .copied()
    }
}

fn sees(mob: &Mob, player: &PlayerTarget, world: &impl WorldQuery) -> bool {
    let [x, y, z] = mob.position;
    let eye = [x, y + mob.dimensions()[1] * 0.85, z];
    let [px, py, pz] = player.position;
    physics::line_clear(eye, [px, py + 1.62, pz], world)
}

/// How much of a hit it feels, and nothing if it does not.
pub(super) fn feels(mob: &Mob, part: usize, amount: f32, (by_player, arrow): (bool, bool)) -> f32 {
    let phase = Phase::of(mob);
    if phase == Phase::Dying || !by_player || arrow && phase.sits() {
        return 0.0;
    }
    let amount = if matches!(part, HEAD | NECK) {
        amount
    } else {
        amount / 4.0 + amount.min(1.0)
    };
    if amount < 0.01 { 0.0 } else { amount }
}

/// Decides after a hit whether it flies away or goes to die. Returns whether
/// it changed its mind.
pub(super) fn endure(mob: &mut Mob, flight: &mut Flight, before: f32) -> bool {
    if !Phase::of(mob).sits() {
        if mob.health > 0.0 {
            return false;
        }
        mob.health = 1.0;
        return new_phase(mob, flight, Phase::Dying);
    }
    flight.bruises += before - mob.health;
    if mob.health > 0.0 && flight.bruises > mob.maximum_health() * 0.25 {
        flight.bruises = 0.0;
        return new_phase(mob, flight, Phase::Takeoff);
    }
    false
}

/// The part that a blow against `part` numbers after the dragon hits.
pub(super) fn part_of(offset: i32) -> Option<usize> {
    let part = usize::try_from(offset.checked_sub(1)?).ok()?;
    (part < PARTS.len()).then_some(part)
}

pub(super) const WHOLE: usize = BODY;
pub(super) const SKULL: usize = HEAD;

/// Whether it sits, so that nothing moves it.
pub(super) fn sits(mob: &Mob) -> bool {
    mob.kind == super::MobKind::EnderDragon && Phase::of(mob).sits()
}
