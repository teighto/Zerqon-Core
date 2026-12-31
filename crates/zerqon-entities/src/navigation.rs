use crate::{MobKind, WorldQuery, physics};
use std::cmp::Ordering;
use std::collections::{BinaryHeap, HashMap, VecDeque};

type Cell = [i32; 3];

#[cfg(test)]
mod tests {
    use super::*;

    struct Barriers;
    impl WorldQuery for Barriers {
        fn block_solid(&self, x: i32, y: i32, z: i32) -> bool {
            y < 64 || (y < 67 && (x == -8 || (x == 8 && z.abs() < 5)))
        }

        fn surface_y(&self, _: i32, _: i32) -> Option<i32> {
            Some(64)
        }
    }

    #[test]
    fn pathfinder_can_descend_three_blocks_but_not_four() {
        struct Ledge(i32);
        impl WorldQuery for Ledge {
            fn block_solid(&self, x: i32, y: i32, _: i32) -> bool {
                y < self.surface_y(x, 0).unwrap()
            }
            fn surface_y(&self, x: i32, _: i32) -> Option<i32> {
                Some(if x <= 0 { 64 } else { 64 - self.0 })
            }
        }
        for depth in [3, 4] {
            let goal = [4.5, 64. - f64::from(depth), 0.5];
            let path = route(
                &mut Search::default(),
                &Ledge(depth),
                MobKind::Zombie,
                1.,
                [0.5, 64., 0.5],
                goal,
            );
            assert_eq!(path.back() == Some(&goal), depth == 3);
        }
    }

    #[test]
    #[ignore = "manual release timing of ground routes in synthetic terrain"]
    fn measure_ground_routes() {
        let start = [0.5, 64.0, 0.5];
        for (case, goal) in [
            ("straight", [0.5, 64., 16.5]),
            ("detour", [16.5, 64., 0.5]),
            ("unreachable", [-16.5, 64., 0.5]),
        ] {
            let mut timings = Vec::new();
            let mut search = Search::default();
            for _ in 0..100 {
                let begin = std::time::Instant::now();
                let path = route(&mut search, &Barriers, MobKind::Zombie, 1., start, goal);
                timings.push(begin.elapsed().as_secs_f64() * 1e6);
                assert_eq!(path.back() == Some(&goal), case != "unreachable");
                assert!(!path.is_empty() && path.iter().all(|node| node[0] > -8.));
            }
            timings.sort_by(f64::total_cmp);
            println!(
                "path={case} p50_us={:.2} p95_us={:.2} p99_us={:.2}",
                timings[49], timings[94], timings[98]
            );
        }
    }
}

#[derive(Default)]
pub(crate) struct Search {
    ground: HashMap<Cell, Option<[f64; 3]>>,
    nodes: HashMap<Cell, Node>,
    open: BinaryHeap<Candidate>,
    support: physics::Scratch,
    motion: physics::Scratch,
}

struct Node {
    position: [f64; 3],
    parent: Option<Cell>,
    cost: f64,
    closed: bool,
}

struct Candidate {
    key: Cell,
    estimate: f64,
    remaining: f64,
}

impl Ord for Candidate {
    fn cmp(&self, other: &Self) -> Ordering {
        // BinaryHeap pops the greatest element. Prefer low f, then low h.
        other
            .estimate
            .total_cmp(&self.estimate)
            .then_with(|| other.remaining.total_cmp(&self.remaining))
            .then_with(|| other.key.cmp(&self.key))
    }
}

impl PartialOrd for Candidate {
    fn partial_cmp(&self, other: &Self) -> Option<Ordering> {
        Some(self.cmp(other))
    }
}

impl PartialEq for Candidate {
    fn eq(&self, other: &Self) -> bool {
        self.cmp(other) == Ordering::Equal
    }
}

impl Eq for Candidate {}

pub(crate) fn standing(
    world: &impl WorldQuery,
    kind: MobKind,
    scale: f64,
    x: i32,
    z: i32,
    y: f64,
    scratch: &mut physics::Scratch,
) -> Option<[f64; 3]> {
    if !world.loaded_at(x, z) {
        return None;
    }
    for offset in [0.0, 0.5, 1.0, -0.5, -1.0, -1.5, -2.0, -2.5] {
        let start = [f64::from(x) + 0.5, y + offset + 0.01, f64::from(z) + 0.5];
        if let Ok(movement) = physics::move_scaled_with_scratch(
            start,
            kind,
            scale,
            [0.0, -0.55, 0.0],
            false,
            world,
            scratch,
        ) && movement.on_ground
        {
            return (!world.hazardous_ground(x, movement.position[1].floor() as i32, z))
                .then_some(movement.position);
        }
    }
    None
}

pub(crate) fn route(
    search: &mut Search,
    world: &impl WorldQuery,
    kind: MobKind,
    scale: f64,
    start: [f64; 3],
    goal: [f64; 3],
) -> VecDeque<[f64; 3]> {
    let cell = |p: [f64; 3]| {
        [
            p[0].floor() as i32,
            (p[1] * 2.0).round() as i32,
            p[2].floor() as i32,
        ]
    };
    let origin = cell(start);
    let distance = |p: [f64; 3]| {
        let dx = (p[0] - goal[0]).abs();
        let dz = (p[2] - goal[2]).abs();
        dx.max(dz) + (std::f64::consts::SQRT_2 - 1.0) * dx.min(dz) + (p[1] - goal[1]).abs() * 0.5
    };
    // Keep allocation capacity, never terrain or routes from a previous query.
    let Search {
        ground,
        nodes,
        open,
        support,
        motion,
    } = search;
    ground.clear();
    nodes.clear();
    open.clear();
    let mut stand = |x: i32, z: i32, y: f64| {
        *ground
            .entry([x, (y * 2.0).round() as i32, z])
            .or_insert_with(|| standing(world, kind, scale, x, z, y, support))
    };
    nodes.insert(
        origin,
        Node {
            position: start,
            parent: None,
            cost: 0.,
            closed: false,
        },
    );
    open.push(Candidate {
        key: origin,
        estimate: distance(start),
        remaining: distance(start),
    });
    let mut best = origin;
    let mut expanded = 0;
    while let Some(candidate) = open.pop() {
        if expanded == 256 {
            break;
        }
        let current = candidate.key;
        let Some(node) = nodes.get_mut(&current) else {
            continue;
        };
        if node.closed || candidate.estimate > node.cost + distance(node.position) {
            continue;
        }
        node.closed = true;
        expanded += 1;
        let (position, cost) = (node.position, node.cost);
        if distance(position) < distance(nodes[&best].position) {
            best = current;
        }
        if distance(position) < 0.8 {
            best = current;
            break;
        }
        for (dx, dz) in [
            (1, 0),
            (-1, 0),
            (0, 1),
            (0, -1),
            (1, 1),
            (1, -1),
            (-1, 1),
            (-1, -1),
        ] {
            let (x, z) = (current[0] + dx, current[2] + dz);
            if (x - origin[0]).abs().max((z - origin[2]).abs()) > 24 {
                continue;
            }
            let diagonal = dx != 0 && dz != 0;
            if diagonal {
                let level =
                    |p: Option<[f64; 3]>| p.is_some_and(|p| (p[1] - position[1]).abs() < 0.01);
                if !level(stand(current[0] + dx, current[2], position[1]))
                    || !level(stand(current[0], current[2] + dz, position[1]))
                {
                    continue;
                }
            }
            let Some(next) = stand(x, z, position[1]) else {
                continue;
            };
            if next[1] - position[1] > 1.01
                || position[1] - next[1] > 3.01
                || (diagonal && (next[1] - position[1]).abs() > 0.01)
            {
                continue;
            }
            let key = cell(next);
            let step = if diagonal {
                std::f64::consts::SQRT_2
            } else {
                1.0
            };
            let next_cost = cost
                + step
                + (next[1] - position[1]).abs() * 0.5
                + f64::from(u8::from(position[1] - next[1] > 1.01)) * 2.0;
            match nodes.get(&key) {
                Some(old) if old.closed || old.cost <= next_cost => continue,
                None if nodes.len() >= 1024 => continue,
                _ => {}
            }
            if world.water_at(x, next[1].floor() as i32, z)
                && !world.water_at(current[0], position[1].floor() as i32, current[2])
            {
                continue;
            }
            let lift = (next[1] - position[1]).max(0.0);
            let raised = [position[0], position[1] + lift, position[2]];
            let Ok(movement) = physics::move_scaled_with_scratch(
                raised,
                kind,
                scale,
                [next[0] - position[0], 0.0, next[2] - position[2]],
                false,
                world,
                motion,
            ) else {
                continue;
            };
            if (movement.position[0] - next[0]).abs() + (movement.position[2] - next[2]).abs()
                > 0.05
            {
                continue;
            }
            nodes.insert(
                key,
                Node {
                    position: next,
                    parent: Some(current),
                    cost: next_cost,
                    closed: false,
                },
            );
            let remaining = distance(next);
            open.push(Candidate {
                key,
                estimate: next_cost + remaining,
                remaining,
            });
        }
    }
    let mut result = VecDeque::new();
    let mut at = best;
    while at != origin {
        let node = &nodes[&at];
        result.push_front(node.position);
        let Some(parent) = node.parent else {
            break;
        };
        at = parent;
    }
    result.truncate(128);
    smooth(world, kind, scale, start, result, &mut stand, motion)
}

fn smooth(
    world: &impl WorldQuery,
    kind: MobKind,
    scale: f64,
    start: [f64; 3],
    path: VecDeque<[f64; 3]>,
    stand: &mut impl FnMut(i32, i32, f64) -> Option<[f64; 3]>,
    motion: &mut physics::Scratch,
) -> VecDeque<[f64; 3]> {
    if path.len() < 2 {
        return path;
    }
    let mut result = VecDeque::new();
    let mut from = start;
    let mut index = 0;
    while index < path.len() {
        let mut furthest = index;
        for candidate in (index + 1..path.len().min(index + 11)).rev() {
            if straight(world, kind, scale, from, path[candidate], stand, motion) {
                furthest = candidate;
                break;
            }
        }
        result.push_back(path[furthest]);
        from = path[furthest];
        index = furthest + 1;
    }
    result
}

fn straight(
    world: &impl WorldQuery,
    kind: MobKind,
    scale: f64,
    from: [f64; 3],
    to: [f64; 3],
    stand: &mut impl FnMut(i32, i32, f64) -> Option<[f64; 3]>,
    motion: &mut physics::Scratch,
) -> bool {
    if (to[1] - from[1]).abs() > 0.01 {
        return false;
    }
    let dx = to[0] - from[0];
    let dz = to[2] - from[2];
    let length = dx.hypot(dz);
    let samples = (length * 3.0).ceil() as usize;
    let half = kind.dimensions()[0] * scale / 2.0;
    for step in 1..=samples {
        let t = step as f64 / samples as f64;
        let x = from[0] + dx * t;
        let z = from[2] + dz * t;
        for (ox, oz) in [(-half, -half), (half, -half), (-half, half), (half, half)] {
            let floor_x = (x + ox * 0.9).floor() as i32;
            let floor_z = (z + oz * 0.9).floor() as i32;
            if !stand(floor_x, floor_z, from[1]).is_some_and(|p| (p[1] - from[1]).abs() < 0.01) {
                return false;
            }
            if world.water_at(floor_x, from[1].floor() as i32, floor_z) {
                return false;
            }
        }
    }
    physics::move_scaled_with_scratch(from, kind, scale, [dx, 0.0, dz], false, world, motion)
        .is_ok_and(|movement| {
            (movement.position[0] - to[0]).abs() + (movement.position[2] - to[2]).abs() < 0.05
        })
}

#[derive(Default, Clone, Debug, PartialEq, serde::Serialize, serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Brain {
    pub partner: Option<i32>,
    pub courtship: u16,
    #[serde(rename = "path_bits", with = "path_bits")]
    pub path: VecDeque<[f64; 3]>,
    pub next_path: u64,
    pub goal: Option<[i32; 3]>,
    pub panic_until: u64,
    #[serde(rename = "flee_from_bits", with = "crate::array_bits")]
    pub flee_from: [f64; 3],
    pub rest_until: u64,
    #[serde(default)]
    pub target: Option<i32>,
    #[serde(default)]
    pub look_player: Option<i32>,
    #[serde(default)]
    pub look_until: u64,
    #[serde(default)]
    pub look_yaw: f32,
    #[serde(default)]
    pub ambient: i32,
    /// Another mob that it is after, and until when.
    #[serde(default)]
    pub grudge: Option<i32>,
    #[serde(default)]
    pub grudge_until: u64,
    /// Where it flies or swims to.
    #[serde(default)]
    pub hover: Option<[f64; 3]>,
    #[serde(default)]
    pub hover_until: u64,
    /// Ticks without air.
    #[serde(default)]
    pub breath: u16,
    /// Where the holder of its lead was a tick ago.
    #[serde(skip)]
    pub tether: Option<[f64; 3]>,
    #[serde(default)]
    pub beam: u16,
    #[serde(default)]
    pub volley: u8,
    #[serde(default)]
    pub walked: f32,
    #[serde(default)]
    pub see_time: i32,
    #[serde(default)]
    pub swelling: bool,
    #[serde(default)]
    pub anger_target: Option<i32>,
    #[serde(default)]
    pub anger_until: u64,
    #[serde(default)]
    pub teleport_time: u8,
}

mod path_bits {
    use serde::{
        Deserialize, Deserializer, Serialize, Serializer,
        de::{Error, SeqAccess, Visitor},
    };
    use std::collections::VecDeque;

    #[derive(Serialize, Deserialize)]
    #[serde(deny_unknown_fields)]
    struct Path {
        version: u8,
        start: [u64; 3],
        #[serde(deserialize_with = "steps")]
        steps: Vec<Step>,
    }
    #[derive(Serialize, Deserialize)]
    #[serde(untagged)]
    enum Step {
        Compact(u16),
        Exact([u64; 3]),
    }

    fn steps<'de, D: Deserializer<'de>>(deserializer: D) -> Result<Vec<Step>, D::Error> {
        struct Steps;
        impl<'de> Visitor<'de> for Steps {
            type Value = Vec<Step>;
            fn expecting(&self, f: &mut std::fmt::Formatter) -> std::fmt::Result {
                f.write_str("at most 127 navigation steps")
            }
            fn visit_seq<A: SeqAccess<'de>>(self, mut input: A) -> Result<Self::Value, A::Error> {
                let mut result = Vec::new();
                while let Some(step) = input.next_element()? {
                    if result.len() == 127 {
                        return Err(A::Error::custom("navigation path exceeds 128 points"));
                    }
                    result.push(step);
                }
                Ok(result)
            }
        }
        deserializer.deserialize_seq(Steps)
    }

    fn expand(previous: [f64; 3], code: u16) -> Option<[f64; 3]> {
        let height = i32::from(code & 255) - 128;
        if code > 1023 || !(-128..=64).contains(&height) {
            return None;
        }
        let (dx, dz) = match code >> 8 {
            0 => (1.0, 0.0),
            1 => (-1.0, 0.0),
            2 => (0.0, 1.0),
            _ => (0.0, -1.0),
        };
        Some([
            previous[0] + dx,
            previous[1] + f64::from(height) / 64.0,
            previous[2] + dz,
        ])
    }

    pub fn serialize<S: Serializer>(
        path: &VecDeque<[f64; 3]>,
        serializer: S,
    ) -> Result<S::Ok, S::Error> {
        if path.len() > 128 {
            return Err(serde::ser::Error::custom(
                "navigation path exceeds 128 points",
            ));
        }
        let Some(&first) = path.front() else {
            return Option::<Path>::None.serialize(serializer);
        };
        let mut previous = first;
        let mut steps = Vec::with_capacity(path.len() - 1);
        for &point in path.iter().skip(1) {
            let direction = match (point[0] - previous[0], point[2] - previous[2]) {
                (1.0, 0.0) => Some(0),
                (-1.0, 0.0) => Some(1),
                (0.0, 1.0) => Some(2),
                (0.0, -1.0) => Some(3),
                _ => None,
            };
            let height = ((point[1] - previous[1]) * 64.0).round();
            let code = direction
                .filter(|_| (-128.0..=64.0).contains(&height))
                .map(|direction| (direction << 8) | ((height as i32 + 128) as u16));
            steps.push(
                match code.filter(|code| {
                    expand(previous, *code).is_some_and(|restored| {
                        restored.map(f64::to_bits) == point.map(f64::to_bits)
                    })
                }) {
                    Some(code) => Step::Compact(code),
                    None => Step::Exact(point.map(f64::to_bits)),
                },
            );
            previous = point;
        }
        Some(Path {
            version: 1,
            start: first.map(f64::to_bits),
            steps,
        })
        .serialize(serializer)
    }

    pub fn deserialize<'de, D: Deserializer<'de>>(
        deserializer: D,
    ) -> Result<VecDeque<[f64; 3]>, D::Error> {
        let Some(path) = Option::<Path>::deserialize(deserializer)? else {
            return Ok(VecDeque::new());
        };
        if path.version != 1 {
            return Err(D::Error::custom("unsupported navigation path encoding"));
        }
        let mut previous = path.start.map(f64::from_bits);
        let mut result = VecDeque::from([previous]);
        for step in path.steps {
            previous = match step {
                Step::Compact(code) => expand(previous, code)
                    .ok_or_else(|| D::Error::custom("invalid navigation step"))?,
                Step::Exact(bits) => bits.map(f64::from_bits),
            };
            result.push_back(previous);
        }
        Ok(result)
    }
}
