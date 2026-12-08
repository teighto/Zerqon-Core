use crate::{MobKind, WorldQuery, physics};
use std::collections::{BTreeMap, VecDeque};

type Cell = [i32; 3];

pub(crate) fn standing(
    world: &impl WorldQuery,
    kind: MobKind,
    scale: f64,
    x: i32,
    z: i32,
    y: f64,
) -> Option<[f64; 3]> {
    if !world.loaded_at(x, z) {
        return None;
    }
    for offset in [1.0, 0.5, 0.0, -0.5, -1.0, -1.5, -2.0] {
        let start = [f64::from(x) + 0.5, y + offset + 0.01, f64::from(z) + 0.5];
        if let Ok(movement) = physics::move_scaled_with_scratch(
            start,
            kind,
            scale,
            [0.0, -0.55, 0.0],
            false,
            world,
            &mut physics::Scratch::default(),
        ) && movement.on_ground
        {
            return Some(movement.position);
        }
    }
    None
}

pub(crate) fn route(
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
    let mut ground = BTreeMap::<Cell, Option<[f64; 3]>>::new();
    let mut stand = |x: i32, z: i32, y: f64| {
        *ground
            .entry([x, (y * 2.0).round() as i32, z])
            .or_insert_with(|| standing(world, kind, scale, x, z, y))
    };
    let mut nodes =
        BTreeMap::<Cell, ([f64; 3], Option<Cell>, f64)>::from([(origin, (start, None, 0.0))]);
    let mut open = vec![origin];
    let mut closed = std::collections::BTreeSet::new();
    let mut best = origin;
    for _ in 0..256 {
        if open.is_empty() {
            break;
        }
        let index = (0..open.len())
            .min_by(|&a, &b| {
                let (pa, _, ca) = nodes[&open[a]];
                let (pb, _, cb) = nodes[&open[b]];
                (ca + distance(pa)).total_cmp(&(cb + distance(pb)))
            })
            .unwrap_or(0);
        let current = open.swap_remove(index);
        if !closed.insert(current) {
            continue;
        }
        let (position, _, cost) = nodes[&current];
        if distance(position) < distance(nodes[&best].0) {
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
                &mut physics::Scratch::default(),
            ) else {
                continue;
            };
            if (movement.position[0] - next[0]).abs() + (movement.position[2] - next[2]).abs()
                > 0.05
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
            if nodes.get(&key).is_some_and(|(_, _, old)| *old <= next_cost) {
                continue;
            }
            if nodes.len() >= 1024 {
                continue;
            }
            nodes.insert(key, (next, Some(current), next_cost));
            open.push(key);
        }
    }
    let mut result = VecDeque::new();
    let mut at = best;
    while at != origin && result.len() < 128 {
        let (position, parent, _) = nodes[&at];
        result.push_front(position);
        let Some(parent) = parent else {
            break;
        };
        at = parent;
    }
    smooth(world, kind, scale, start, result, &mut stand)
}

fn smooth(
    world: &impl WorldQuery,
    kind: MobKind,
    scale: f64,
    start: [f64; 3],
    path: VecDeque<[f64; 3]>,
    stand: &mut impl FnMut(i32, i32, f64) -> Option<[f64; 3]>,
) -> VecDeque<[f64; 3]> {
    if path.len() < 2 {
        return path;
    }
    let points: Vec<_> = path.into_iter().collect();
    let mut result = VecDeque::new();
    let mut from = start;
    let mut index = 0;
    while index < points.len() {
        let mut furthest = index;
        for candidate in (index + 1..points.len()).take(10) {
            if straight(world, kind, scale, from, points[candidate], stand) {
                furthest = candidate;
            } else {
                break;
            }
        }
        result.push_back(points[furthest]);
        from = points[furthest];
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
    physics::move_scaled_with_scratch(
        from,
        kind,
        scale,
        [dx, 0.0, dz],
        false,
        world,
        &mut physics::Scratch::default(),
    )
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
