use crate::{
    Result,
    players::Position,
    runtime::{State, World},
};
use std::{collections::BTreeSet, path::PathBuf, sync::Mutex};
use zerqon_world::{Dimension, END_SPAWN};

const FILE: &str = "portals.json";
const MAX_PORTALS: usize = 4096;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PortalKind {
    Nether,
    End,
    Gateway,
}

impl PortalKind {
    pub fn of_block(key: &str) -> Option<Self> {
        match key {
            "minecraft:nether_portal" => Some(Self::Nether),
            "minecraft:end_portal" => Some(Self::End),
            "minecraft:end_gateway" => Some(Self::Gateway),
            _ => None,
        }
    }
}

/// Known nether portal locations of one world, so travel links back to existing portals.
pub struct PortalIndex {
    path: PathBuf,
    entries: Mutex<BTreeSet<[i32; 3]>>,
}

impl PortalIndex {
    pub fn open(root: &std::path::Path) -> Self {
        let path = root.join(FILE);
        let entries = std::fs::read(&path)
            .ok()
            .and_then(|bytes| serde_json::from_slice::<Vec<[i32; 3]>>(&bytes).ok())
            .unwrap_or_default()
            .into_iter()
            .take(MAX_PORTALS)
            .collect();
        Self {
            path,
            entries: Mutex::new(entries),
        }
    }

    pub fn record(&self, position: [i32; 3]) -> Result<()> {
        let snapshot = {
            let mut entries = self.entries.lock().map_err(|_| "portal index poisoned")?;
            if entries.iter().any(|known| distance2(*known, position) <= 9) {
                return Ok(());
            }
            if entries.len() >= MAX_PORTALS {
                return Ok(());
            }
            entries.insert(position);
            entries.iter().copied().collect::<Vec<_>>()
        };
        self.save(&snapshot)
    }

    fn forget(&self, position: [i32; 3]) -> Result<()> {
        let snapshot = {
            let mut entries = self.entries.lock().map_err(|_| "portal index poisoned")?;
            if !entries.remove(&position) {
                return Ok(());
            }
            entries.iter().copied().collect::<Vec<_>>()
        };
        self.save(&snapshot)
    }

    fn nearest(&self, target: [i32; 3], radius: i32) -> Result<Vec<[i32; 3]>> {
        let entries = self.entries.lock().map_err(|_| "portal index poisoned")?;
        let mut found: Vec<_> = entries
            .iter()
            .copied()
            .filter(|p| (p[0] - target[0]).abs() <= radius && (p[2] - target[2]).abs() <= radius)
            .collect();
        found.sort_by_key(|p| distance2(*p, target));
        Ok(found)
    }

    fn save(&self, entries: &[[i32; 3]]) -> Result<()> {
        let bytes = serde_json::to_vec(entries)?;
        let temporary = self.path.with_extension("json.tmp");
        std::fs::write(&temporary, bytes)?;
        std::fs::rename(&temporary, &self.path)?;
        Ok(())
    }
}

fn distance2(a: [i32; 3], b: [i32; 3]) -> i64 {
    (0..3).map(|i| i64::from(a[i] - b[i]).pow(2)).sum()
}

fn arrival(corner: [i32; 3], axis_x: bool) -> Position {
    let [x, y, z] = corner;
    Position {
        xyz: if axis_x {
            [f64::from(x) + 1.0, f64::from(y), f64::from(z) + 0.5]
        } else {
            [f64::from(x) + 0.5, f64::from(y), f64::from(z) + 1.0]
        },
        yaw: if axis_x { 0.0 } else { 90.0 },
        pitch: 0.0,
        on_ground: true,
    }
}

fn block_state(state: &State, key: &str, properties: &[(&str, &str)]) -> Result<u32> {
    let blocks = state.blocks.as_ref().ok_or("block catalog unavailable")?;
    let id = blocks.resolve(
        key,
        &properties
            .iter()
            .map(|(k, v)| ((*k).to_owned(), (*v).to_owned()))
            .collect::<std::collections::BTreeMap<_, _>>(),
    )?;
    Ok(id.0)
}

fn key_of(state: &State, id: u32) -> Result<String> {
    let blocks = state.blocks.as_ref().ok_or("block catalog unavailable")?;
    Ok(blocks.state(zerqon_blocks::StateId(id))?.key().to_owned())
}

/// The bottom-most interior corner of the portal containing `position`.
pub async fn corner_of(
    state: &State,
    world: &World,
    position: [i32; 3],
) -> Result<Option<([i32; 3], bool)>> {
    let [x, y, z] = position;
    let mut probe = Vec::new();
    for dy in -22..=1 {
        for d in -22..=0 {
            probe.push([x + d, y + dy, z]);
            probe.push([x, y + dy, z + d]);
        }
    }
    probe.retain(|p| world.dimension.contains_y(p[1]));
    let values = world.read_blocks(probe.clone()).await?;
    let blocks = state.blocks.as_ref().ok_or("block catalog unavailable")?;
    let is_portal = |p: [i32; 3]| {
        probe
            .iter()
            .position(|q| *q == p)
            .and_then(|i| blocks.state(zerqon_blocks::StateId(values[i])).ok())
            .is_some_and(|s| s.key() == "minecraft:nether_portal")
    };
    if !is_portal(position) {
        return Ok(None);
    }
    let axis_x = probe
        .iter()
        .position(|q| *q == position)
        .and_then(|i| blocks.state(zerqon_blocks::StateId(values[i])).ok())
        .and_then(|s| s.property("axis").map(|a| a == "x"))
        .unwrap_or(true);
    let mut corner = position;
    while is_portal([corner[0], corner[1] - 1, corner[2]]) {
        corner[1] -= 1;
    }
    loop {
        let next = if axis_x {
            [corner[0] - 1, corner[1], corner[2]]
        } else {
            [corner[0], corner[1], corner[2] - 1]
        };
        if !is_portal(next) {
            break;
        }
        corner = next;
    }
    Ok(Some((corner, axis_x)))
}

/// Where a player standing in a portal at `position` in `from` should arrive.
pub async fn destination(
    state: &State,
    from: Dimension,
    kind: PortalKind,
    position: Position,
    respawn: (Dimension, Position),
) -> Result<Option<(Dimension, Position)>> {
    match kind {
        PortalKind::Gateway => {
            let exit = crate::gateways::passage(state, from, position).await?;
            Ok(exit.map(|exit| (from, exit)))
        }
        PortalKind::End => match from {
            Dimension::End => Ok(Some(respawn)),
            _ => {
                let Some(end) = state.world_in(Dimension::End) else {
                    return Ok(None);
                };
                end_platform(state, end).await?;
                let [x, y, z] = END_SPAWN;
                Ok(Some((
                    Dimension::End,
                    Position {
                        xyz: [f64::from(x) + 0.5, f64::from(y), f64::from(z) + 0.5],
                        yaw: 90.0,
                        pitch: 0.0,
                        on_ground: true,
                    },
                )))
            }
        },
        PortalKind::Nether => {
            let to = match from {
                Dimension::Overworld => Dimension::Nether,
                Dimension::Nether => Dimension::Overworld,
                Dimension::End => return Ok(None),
            };
            let (Some(source), Some(target)) = (state.world_in(from), state.world_in(to)) else {
                return Ok(None);
            };
            let block = position.xyz.map(|v| v.floor() as i32);
            if let Some((corner, _)) = corner_of(state, source, block).await? {
                source.portals.record(corner)?;
            }
            let scale = from.coordinate_scale() / to.coordinate_scale();
            let limit = 29_999_000.0;
            let tx = (position.xyz[0] * scale).clamp(-limit, limit).floor() as i32;
            let tz = (position.xyz[2] * scale).clamp(-limit, limit).floor() as i32;
            let ty = (position.xyz[1].floor() as i32).clamp(to.min_y() + 2, to.min_y() + 120);
            let radius = if to == Dimension::Nether { 16 } else { 128 };
            for candidate in target.portals.nearest([tx, ty, tz], radius)? {
                match corner_of(state, target, candidate).await? {
                    Some((corner, axis_x)) => return Ok(Some((to, arrival(corner, axis_x)))),
                    None => target.portals.forget(candidate)?,
                }
            }
            let corner = build_portal(state, target, to, [tx, ty, tz]).await?;
            target.portals.record(corner)?;
            Ok(Some((to, arrival(corner, true))))
        }
    }
}

async fn end_platform(state: &State, end: &World) -> Result<()> {
    let obsidian = block_state(state, "minecraft:obsidian", &[])?;
    let air = block_state(state, "minecraft:air", &[])?;
    let [x, y, z] = END_SPAWN;
    let mut edits = Vec::new();
    for dx in -2..=2 {
        for dz in -2..=2 {
            edits.push(([x + dx, y - 1, z + dz], obsidian));
            for dy in 0..3 {
                edits.push(([x + dx, y + dy, z + dz], air));
            }
        }
    }
    end.edit_blocks(edits).await?;
    Ok(())
}

async fn build_portal(
    state: &State,
    world: &World,
    dimension: Dimension,
    target: [i32; 3],
) -> Result<[i32; 3]> {
    let air = block_state(state, "minecraft:air", &[])?;
    let obsidian = block_state(state, "minecraft:obsidian", &[])?;
    let portal = block_state(state, "minecraft:nether_portal", &[("axis", "x")])?;
    let (low, high) = match dimension {
        Dimension::Nether => (zerqon_world::NETHER_LAVA_LEVEL + 1, 118),
        _ => (dimension.min_y() + 8, 200),
    };
    let mut columns = Vec::new();
    for radius in 0_i32..=8 {
        for dx in -radius..=radius {
            for dz in -radius..=radius {
                if dx.abs().max(dz.abs()) == radius && (dx + dz) % 2 == 0 {
                    columns.push((target[0] + dx, target[2] + dz));
                }
            }
        }
    }
    let mut positions = Vec::new();
    for &(x, z) in &columns {
        for y in low - 1..=high + 4 {
            positions.push([x, y, z]);
            positions.push([x + 1, y, z]);
        }
    }
    let values = world.read_blocks(positions.clone()).await?;
    let lookup: std::collections::HashMap<[i32; 3], u32> =
        positions.into_iter().zip(values).collect();
    let solid = |p: [i32; 3]| -> bool {
        lookup.get(&p).is_some_and(|id| {
            key_of(state, *id).is_ok_and(|key| {
                !matches!(
                    key.as_str(),
                    "minecraft:air"
                        | "minecraft:cave_air"
                        | "minecraft:water"
                        | "minecraft:lava"
                        | "minecraft:fire"
                ) && !key.ends_with("_leaves")
            })
        })
    };
    let empty = |p: [i32; 3]| lookup.get(&p).is_some_and(|id| *id == air);
    let mut chosen = None;
    'search: for &(x, z) in &columns {
        let ys: Vec<i32> = if dimension == Dimension::Nether {
            (low..=high).collect()
        } else {
            (low..=high).rev().collect()
        };
        for y in ys {
            if solid([x, y - 1, z])
                && solid([x + 1, y - 1, z])
                && (0..4).all(|dy| empty([x, y + dy, z]) && empty([x + 1, y + dy, z]))
            {
                chosen = Some([x, y, z]);
                break 'search;
            }
        }
    }
    let fallback = chosen.is_none();
    let [x, y, z] = chosen.unwrap_or([target[0], target[1].clamp(low + 1, high - 4), target[2]]);
    let mut edits = Vec::new();
    if fallback {
        for dx in -1..=2 {
            for dz in -1..=1 {
                edits.push(([x + dx, y - 1, z + dz], obsidian));
                for dy in 0..4 {
                    edits.push(([x + dx, y + dy, z + dz], air));
                }
            }
        }
    }
    for dx in -1..=2 {
        edits.push(([x + dx, y - 1, z], obsidian));
        edits.push(([x + dx, y + 3, z], obsidian));
    }
    for dy in 0..3 {
        edits.push(([x - 1, y + dy, z], obsidian));
        edits.push(([x + 2, y + dy, z], obsidian));
        edits.push(([x, y + dy, z], portal));
        edits.push(([x + 1, y + dy, z], portal));
    }
    let mut seen = std::collections::HashMap::new();
    for (position, value) in edits {
        seen.insert(position, value);
    }
    world.edit_blocks(seen.into_iter().collect()).await?;
    Ok([x, y, z])
}
