//! The gateways between the main island of the End and those far away.
use crate::{
    Result,
    players::Position,
    runtime::{Noise, State, World},
};
use std::{
    collections::BTreeMap,
    path::{Path, PathBuf},
    sync::{Arc, Mutex},
};
use zerqon_blocks::{Catalog, StateId};
use zerqon_world::{Chunk, Dimension};

const FILE: &str = "gateways.json";
const MAX_GATES: usize = 65_536;
/// A gateway leads this far away from the middle of the world.
const FAR: f64 = 1024.0;
const TOP: i32 = 255;

type Cell = [i32; 3];
type Land = BTreeMap<(i32, i32), Arc<Chunk>>;

/// Where the gateways of a world lead.
pub struct Gates {
    path: PathBuf,
    known: Mutex<BTreeMap<Cell, Cell>>,
}

impl Gates {
    pub fn open(root: &Path) -> Self {
        let path = root.join(FILE);
        let known = std::fs::read(&path)
            .ok()
            .and_then(|bytes| serde_json::from_slice::<Vec<(Cell, Cell)>>(&bytes).ok())
            .unwrap_or_default()
            .into_iter()
            .take(MAX_GATES)
            .collect();
        Self {
            path,
            known: Mutex::new(known),
        }
    }

    fn exit(&self, gate: Cell) -> Result<Option<Cell>> {
        let known = self.known.lock().map_err(|_| "gateways poisoned")?;
        Ok(known.get(&gate).copied())
    }

    fn join(&self, here: Cell, there: Cell) -> Result<()> {
        let list: Vec<_> = {
            let mut known = self.known.lock().map_err(|_| "gateways poisoned")?;
            if known.len() + 2 > MAX_GATES {
                return Ok(());
            }
            known.insert(here, there);
            known.insert(there, here);
            known.iter().map(|(from, to)| (*from, *to)).collect()
        };
        let temporary = self.path.with_extension("json.tmp");
        std::fs::write(&temporary, serde_json::to_vec(&list)?)?;
        std::fs::rename(&temporary, &self.path)?;
        Ok(())
    }
}

/// The blocks of a gateway around its middle.
pub(crate) fn frame([x, y, z]: Cell, gate: u32, bedrock: u32, air: u32) -> Vec<(Cell, u32)> {
    let mut edits = Vec::new();
    for dx in -1..=1_i32 {
        for dy in -2..=2_i32 {
            for dz in -1..=1_i32 {
                let end = dy.abs() == 2;
                let post = dx == 0 && dz == 0;
                let block = match dy {
                    0 if post => gate,
                    0 => air,
                    _ if end && post => bedrock,
                    _ if !end && (dx == 0 || dz == 0) => bedrock,
                    _ => air,
                };
                edits.push(([x + dx, y + dy, z + dz], block));
            }
        }
    }
    edits
}

fn full(blocks: &Catalog, land: &Land, [x, y, z]: Cell) -> Option<bool> {
    let chunk = land.get(&(x.div_euclid(16), z.div_euclid(16)))?;
    let id = chunk.get_block(x.rem_euclid(16) as u8, y, z.rem_euclid(16) as u8)?;
    let block = blocks.state(StateId(id)).ok()?;
    let whole = matches!(
        block.collision(),
        Ok([shape]) if shape.min == [0.0; 3] && shape.max == [1.0; 3]
    );
    Some(whole && !block.is_air())
}

fn bedrock(blocks: &Catalog, land: &Land, [x, y, z]: Cell) -> bool {
    let chunk = land.get(&(x.div_euclid(16), z.div_euclid(16)));
    let id =
        chunk.and_then(|chunk| chunk.get_block(x.rem_euclid(16) as u8, y, z.rem_euclid(16) as u8));
    id.and_then(|id| blocks.state(StateId(id)).ok())
        .is_some_and(|block| block.key() == "minecraft:bedrock")
}

/// The highest whole block around a place. Without `all` neither the column
/// of the place itself nor bedrock counts.
fn highest(blocks: &Catalog, land: &Land, [x, y, z]: Cell, radius: i32, all: bool) -> Cell {
    let mut best: Option<Cell> = None;
    for dx in -radius..=radius {
        for dz in -radius..=radius {
            if dx == 0 && dz == 0 && !all {
                continue;
            }
            let floor = best.map_or(0, |[_, y, _]| y + 1);
            let found = (floor..=TOP)
                .rev()
                .map(|y| [x + dx, y, z + dz])
                .find(|&at| {
                    full(blocks, land, at) == Some(true) && (all || !bedrock(blocks, land, at))
                });
            best = found.or(best);
        }
    }
    best.unwrap_or([x, y, z])
}

/// The ground of this chunk that is closest to the middle of the world.
fn landing(blocks: &Catalog, chunk: &Arc<Chunk>) -> Option<Cell> {
    let land = Land::from([((chunk.x, chunk.z), Arc::clone(chunk))]);
    let mut best: Option<(i64, Cell)> = None;
    for x in 0..16 {
        for z in 0..16 {
            for y in 30..TOP - 2 {
                let id = chunk.get_block(x as u8, y, z as u8)?;
                if blocks.state(StateId(id)).ok()?.key() != "minecraft:end_stone" {
                    continue;
                }
                let at = [chunk.x * 16 + x, y, chunk.z * 16 + z];
                let open = |up: i32| full(blocks, &land, [at[0], y + up, at[2]]) == Some(false);
                let away: i64 = at.iter().map(|&axis| i64::from(axis).pow(2)).sum();
                if open(1) && open(2) && best.is_none_or(|(least, _)| away < least) {
                    best = Some((away, at));
                }
            }
        }
    }
    best.map(|(_, at)| at)
}

fn barren(chunk: &Chunk) -> bool {
    (0..16).all(|x| {
        (0..16).all(|z| (0..=TOP).all(|y| chunk.get_block(x, y, z).is_none_or(|id| id == 0)))
    })
}

/// A small island, as in the original.
fn island([x, y, z]: Cell, stone: u32) -> Vec<(Cell, u32)> {
    let mut dice = crate::loot::Dice::random();
    let mut size = (dice.unit() * 3.0).floor().min(2.0) + 4.0;
    let mut edits = Vec::new();
    let mut down = 0;
    while size > 0.5 {
        for dx in -(size.floor() as i32)..=size.ceil() as i32 {
            for dz in -(size.floor() as i32)..=size.ceil() as i32 {
                if f64::from(dx * dx + dz * dz) <= (size + 1.0).powi(2) {
                    edits.push(([x + dx, y + down, z + dz], stone));
                }
            }
        }
        size -= (dice.unit() * 2.0).floor().min(1.0) + 0.5;
        down -= 1;
    }
    edits
}

async fn land_around(world: &World, [x, _, z]: Cell, radius: i32) -> Result<Land> {
    let mut land = Land::new();
    for cx in (x - radius).div_euclid(16)..=(x + radius).div_euclid(16) {
        for cz in (z - radius).div_euclid(16)..=(z + radius).div_euclid(16) {
            land.insert((cx, cz), world.chunk(cx, cz).await?);
        }
    }
    Ok(land)
}

/// Finds the other end of a gateway, or builds it.
async fn other_end(
    state: &State,
    world: &Arc<World>,
    blocks: &Arc<Catalog>,
    gate: Cell,
) -> Result<Cell> {
    let length = f64::from(gate[0]).hypot(f64::from(gate[2])).max(1e-4);
    let way = [f64::from(gate[0]) / length, f64::from(gate[2]) / length];
    let column = |step: f64| way.map(|axis| ((axis * step) / 16.0).floor() as i32);
    let look = async |step: f64| -> Result<Arc<Chunk>> {
        let [x, z] = column(step);
        world.chunk(x, z).await
    };
    let mut step = FAR;
    let mut chunk = look(step).await?;
    for _ in 0..15 {
        if barren(&chunk) {
            break;
        }
        step -= 16.0;
        chunk = look(step).await?;
    }
    for _ in 0..15 {
        if !barren(&chunk) {
            break;
        }
        step += 16.0;
        chunk = look(step).await?;
    }
    let block = |name: &str| -> Result<u32> {
        Ok(blocks
            .resolve(&format!("minecraft:{name}"), &BTreeMap::new())?
            .0)
    };
    let ground = match landing(blocks, &chunk) {
        Some(ground) => ground,
        None => {
            let [x, z] = way.map(|axis| (axis * step + 0.5).floor() as i32);
            let at = [x, 75, z];
            state.build(world, island(at, block("end_stone")?)).await?;
            at
        }
    };
    let land = land_around(world, ground, 16).await?;
    let [x, y, z] = highest(blocks, &land, ground, 16, true);
    let there = [x, y + 10, z];
    let edits = frame(
        there,
        block("end_gateway")?,
        block("bedrock")?,
        block("air")?,
    );
    state.build(world, edits).await?;
    world.gates.join(gate, there)?;
    Ok(there)
}

/// Where somebody comes out who steps into the gateway at one of these cells.
pub(crate) async fn passage(
    state: &State,
    dimension: Dimension,
    from: Position,
) -> Result<Option<Position>> {
    let (Some(world), Some(blocks)) = (state.world_in(dimension), &state.blocks) else {
        return Ok(None);
    };
    let [x, y, z] = from.xyz.map(|axis| axis.floor() as i32);
    let cells = vec![[x, y, z], [x, y + 1, z]];
    let states = world.read_blocks(cells.clone()).await?;
    let mut gate = None;
    for (cell, id) in cells.into_iter().zip(states) {
        if blocks.state(StateId(id))?.key() == "minecraft:end_gateway" {
            gate = gate.or(Some(cell));
        }
    }
    let Some(gate) = gate else {
        return Ok(None);
    };
    let known = world.gates.exit(gate)?;
    if known.is_none() && world.natural_gateway(gate) {
        // It leads exactly there, as in the original.
        return Ok(Some(Position {
            xyz: [100.5, 50.0, 0.5],
            ..from
        }));
    }
    let exit = match known {
        Some(exit) => exit,
        None if dimension == Dimension::End => other_end(state, world, blocks, gate).await?,
        None => return Ok(None),
    };
    let kind = state
        .data
        .as_ref()
        .and_then(|data| data.block_type("minecraft:end_gateway"));
    if let Some(kind) = kind {
        // Both ends light up.
        let light = [gate, exit].map(|at| Noise::acted(at, kind, [1, 0]));
        world.make_noise(&light)?;
    }
    let around = [exit[0], exit[1] + 2, exit[2]];
    let land = land_around(world, around, 5).await?;
    let [x, y, z] = highest(blocks, &land, around, 5, false);
    Ok(Some(Position {
        xyz: [f64::from(x) + 0.5, f64::from(y) + 1.0, f64::from(z) + 0.5],
        ..from
    }))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_gateway_has_two_points_of_bedrock() {
        let blocks: BTreeMap<_, _> = frame([0, 75, 0], 2, 1, 0).into_iter().collect();
        assert_eq!(blocks.len(), 45);
        assert_eq!(blocks[&[0, 75, 0]], 2);
        assert_eq!(blocks.values().filter(|block| **block == 1).count(), 12);
        assert!(blocks[&[0, 77, 0]] == 1 && blocks[&[0, 73, 0]] == 1);
        assert!(blocks[&[1, 77, 0]] == 0 && blocks[&[1, 76, 1]] == 0);
    }

    #[test]
    fn both_ends_know_each_other_after_a_restart() {
        let directory = tempfile::tempdir().unwrap();
        let gates = Gates::open(directory.path());
        gates.join([96, 75, 0], [1000, 80, 3]).unwrap();
        let gates = Gates::open(directory.path());
        assert_eq!(gates.exit([96, 75, 0]).unwrap(), Some([1000, 80, 3]));
        assert_eq!(gates.exit([1000, 80, 3]).unwrap(), Some([96, 75, 0]));
        assert_eq!(gates.exit([0, 0, 0]).unwrap(), None);
    }
}
