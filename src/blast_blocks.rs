//! What an explosion does to blocks: which ones its rays reach and what they
//! leave, by the same steps as `ServerExplosion` in the original.
use crate::{Result, game_data::GameData, loot::Dice, runtime::World};
use std::{
    collections::{BTreeMap, BTreeSet},
    sync::Arc,
};
use zerqon_blocks::{Catalog, Position, StateId};
use zerqon_inventory::{ItemCatalog, ItemStack};
use zerqon_world::{Chunk, MIN_Y, WORLD_HEIGHT};

/// Beyond this power an explosion hurts more, but breaks no more blocks. The
/// whole crater then fits into one change of the world.
const MAX_BREAKING_POWER: f32 = 13.0;
/// Rays start at the shell of a cube with this many cells along an edge.
const RAYS: i32 = 16;
const STEP: f64 = 0.3_f32 as f64;
/// Stacks of an explosion are never larger, whatever the item allows.
const MAX_MERGED: u8 = 16;

/// Air lets a ray go this far in blocks. Every other block shortens it.
fn reach(power: f32) -> i32 {
    (f64::from(power.min(MAX_BREAKING_POWER)) * 1.3 / 0.225 * STEP).ceil() as i32 + 1
}

/// The cells that the rays of an explosion come through. `cost` is what a
/// cell takes from a ray; none ends the ray.
fn hit_cells(
    center: [f64; 3],
    power: f32,
    dice: &mut Dice,
    cost: impl Fn([i32; 3]) -> Option<f32>,
) -> Vec<[i32; 3]> {
    let power = power.min(MAX_BREAKING_POWER);
    let reach = reach(power);
    let side = (reach * 2 + 1) as usize;
    let middle = center.map(|axis| axis.floor() as i32);
    // Most cells are crossed by many rays, so each is looked up only once.
    let mut costs: Vec<Option<Option<f32>>> = vec![None; side * side * side];
    let mut hit = vec![false; costs.len()];
    let mut cells = Vec::new();
    for x in 0..RAYS {
        for y in 0..RAYS {
            for z in 0..RAYS {
                if ![x, y, z].iter().any(|axis| [0, RAYS - 1].contains(axis)) {
                    continue;
                }
                let toward =
                    [x, y, z].map(|axis| f64::from(axis as f32 / (RAYS - 1) as f32 * 2.0 - 1.0));
                let length = toward.iter().map(|axis| axis * axis).sum::<f64>().sqrt();
                let mut left = power * (0.7 + dice.unit() as f32 * 0.6);
                let mut at = center;
                while left > 0.0 {
                    let cell = at.map(|axis| axis.floor() as i32);
                    let offset: [i32; 3] =
                        std::array::from_fn(|axis| cell[axis] - middle[axis] + reach);
                    if offset.iter().any(|axis| !(0..side as i32).contains(axis)) {
                        break;
                    }
                    let [i, j, k] = offset.map(|axis| axis as usize);
                    let index = (i * side + j) * side + k;
                    let Some(taken) = *costs[index].get_or_insert_with(|| cost(cell)) else {
                        break;
                    };
                    left -= taken;
                    if left > 0.0 && !std::mem::replace(&mut hit[index], true) {
                        cells.push(cell);
                    }
                    for axis in 0..3 {
                        at[axis] += toward[axis] / length * STEP;
                    }
                    left -= 0.225_000_01;
                }
            }
        }
    }
    cells
}

/// The terrain around an explosion at one moment.
pub(crate) struct Area {
    chunks: BTreeMap<(i32, i32), Arc<Chunk>>,
    blocks: Arc<Catalog>,
    data: Arc<GameData>,
    items: Option<Arc<ItemCatalog>>,
}

pub(crate) struct Terms {
    pub center: [f64; 3],
    pub power: f32,
    pub fire: bool,
    /// Items survive with a chance of one to this number.
    pub decay: Option<f32>,
    pub drops: bool,
    /// Keeps chests whole, when there is no room for more items in the world.
    pub spare_containers: bool,
    /// Keeps rails and what they lie on.
    pub spare_rails: bool,
}

/// The cells that an explosion reaches.
pub(crate) struct Hit {
    cells: Vec<[i32; 3]>,
    /// Those of them that hold a block. Plugins may change this list.
    pub broken: BTreeSet<Position>,
}

/// What becomes of the blocks.
#[derive(Default)]
pub(crate) struct Ruins {
    pub edits: Vec<([i32; 3], u32, u32)>,
    /// TNT that the explosion lights.
    pub lit: Vec<[i32; 3]>,
    pub items: Vec<([i32; 3], ItemStack)>,
    /// Every cell that the rays reached, air as well.
    pub reached: usize,
    /// A plugin stopped the explosion. Players do not see or hear it.
    pub silent: bool,
}

impl Area {
    pub async fn load(
        world: &World,
        blocks: Arc<Catalog>,
        data: Arc<GameData>,
        items: Option<Arc<ItemCatalog>>,
        center: [f64; 3],
        power: f32,
    ) -> Result<Self> {
        // Two more blocks show what the blocks at the edge stand on.
        let reach = f64::from(reach(power) + 2);
        let range = |axis: usize| {
            ((center[axis] - reach).floor() as i32).div_euclid(16)
                ..=((center[axis] + reach).floor() as i32).div_euclid(16)
        };
        let mut chunks = BTreeMap::new();
        for x in range(0) {
            for z in range(2) {
                match world.chunk(x, z).await {
                    Ok(chunk) => {
                        chunks.insert((x, z), chunk);
                    }
                    Err(error) if World::missing_imported_chunk(error.as_ref()) => {}
                    Err(error) => return Err(error),
                }
            }
        }
        Ok(Self {
            chunks,
            blocks,
            data,
            items,
        })
    }

    fn chunk(&self, [x, _, z]: [i32; 3]) -> Option<&Chunk> {
        self.chunks
            .get(&(x.div_euclid(16), z.div_euclid(16)))
            .map(Arc::as_ref)
    }

    fn block(&self, at: [i32; 3]) -> Option<u32> {
        self.chunk(at)?.get_block(
            at[0].rem_euclid(16) as u8,
            at[1],
            at[2].rem_euclid(16) as u8,
        )
    }

    fn cost(&self, at: [i32; 3]) -> Option<f32> {
        if at[0].unsigned_abs() >= 30_000_000
            || at[2].unsigned_abs() >= 30_000_000
            || !(MIN_Y..MIN_Y + WORLD_HEIGHT as i32).contains(&at[1])
        {
            return None;
        }
        let state = self.blocks.state(StateId(self.block(at)?)).ok()?;
        if state.is_air() {
            return Some(0.0);
        }
        let fluid = if state.has_fluid() { 100.0 } else { 0.0 };
        Some((state.blast_resistance().max(fluid) + 0.3) * 0.3)
    }

    pub fn hit(&self, terms: &Terms, dice: &mut Dice) -> Hit {
        let cells = hit_cells(terms.center, terms.power, dice, |at| self.cost(at));
        let broken = cells
            .iter()
            .filter(|at| self.breakable(**at, terms))
            .map(|[x, y, z]| Position::new(*x, *y, *z))
            .collect();
        Hit { cells, broken }
    }

    fn rail(&self, at: [i32; 3]) -> bool {
        let state = self.block(at).map(|id| self.blocks.state(StateId(id)));
        state.is_some_and(|state| state.is_ok_and(|state| state.tagged("rails")))
    }

    fn breakable(&self, at: [i32; 3], terms: &Terms) -> bool {
        self.block(at).is_some_and(|state| {
            !self.data.is_air(state)
                && !(terms.spare_containers && self.data.container_key(state).is_some())
                && !(terms.spare_rails && (self.rail(at) || self.rail([at[0], at[1] + 1, at[2]])))
        })
    }

    pub fn ruin(&self, hit: Hit, terms: &Terms, dice: &mut Dice) -> Result<Ruins> {
        let Hit { cells, mut broken } = hit;
        broken.retain(|at| self.breakable([at.x, at.y, at.z], terms));
        let mut ruins = Ruins {
            reached: cells.len(),
            ..Ruins::default()
        };
        // Unknown terrain stays as it is and holds up what stands on it.
        let unknown = self.blocks.resolve("minecraft:bedrock", &BTreeMap::new())?;
        let before = |at: Position| Some(self.block([at.x, at.y, at.z]).map_or(unknown, StateId));
        let plan = self.blocks.plan_blast(&before, &broken)?;
        let after: BTreeMap<_, _> = plan
            .changes()
            .iter()
            .map(|change| (change.position, change.replacement))
            .collect();
        let mut merged: Vec<([i32; 3], ItemStack)> = Vec::new();
        for change in plan.changes() {
            let at = [change.position.x, change.position.y, change.position.z];
            ruins
                .edits
                .push((at, change.expected.0, change.replacement.0));
            let state = self.blocks.state(change.expected)?;
            let left = self.blocks.state(change.replacement)?;
            let own = broken.contains(&change.position);
            if own && state.key() == "minecraft:tnt" {
                ruins.lit.push(at);
                continue;
            }
            // Fences and the like only change their shape.
            let gone = left.is_air() || left.has_fluid() && left.key() == "minecraft:water";
            let Some(items) = self.items.as_deref().filter(|_| terms.drops && gone) else {
                continue;
            };
            let beside = |offset: [i32; 3]| {
                let [x, y, z] = std::array::from_fn(|axis| at[axis] + offset[axis]);
                let position = Position::new(x, y, z);
                let now = after
                    .get(&position)
                    .copied()
                    .filter(|_| !own)
                    .or_else(|| before(position))?;
                self.blocks.state(now).ok()
            };
            let cause = crate::loot::Cause {
                items,
                block: Some(state),
                beside: &beside,
                tool: &None,
                explosion: terms.decay.filter(|_| own),
                by_entity: false,
                scene: Default::default(),
            };
            let kept = crate::decor::keeps_item(state.key())
                .then(|| {
                    let record = self.chunk(at)?.block_entity(
                        at[0].rem_euclid(16) as u8,
                        at[1],
                        at[2].rem_euclid(16) as u8,
                    )?;
                    crate::decor::Decor::item(record, items)
                })
                .flatten();
            if crate::menus::storage_kind(state.key()) == Some(crate::menus::SHULKER_BOX) {
                continue; // falls together with its items, see `BulkDrops::spill`
            }
            for mut stack in crate::loot::block_drops(&self.blocks, &cause, dice)? {
                if let Some(kept) = kept.as_ref().filter(|kept| kept.item() == stack.item()) {
                    stack = kept.clone();
                }
                if own {
                    merge(&mut merged, stack, at, items)?;
                } else {
                    ruins.items.push((at, stack));
                }
            }
        }
        ruins.items.append(&mut merged);
        if terms.fire {
            self.set_alight(&cells, &after, &mut ruins, dice)?;
        }
        Ok(ruins)
    }

    /// Every third cell of air above a full block catches fire.
    fn set_alight(
        &self,
        cells: &[[i32; 3]],
        after: &BTreeMap<Position, StateId>,
        ruins: &mut Ruins,
        dice: &mut Dice,
    ) -> Result<()> {
        let now = |[x, y, z]: [i32; 3]| {
            let id = after
                .get(&Position::new(x, y, z))
                .copied()
                .or_else(|| self.block([x, y, z]).map(StateId))?;
            self.blocks.state(id).ok()
        };
        for &at in cells {
            let below = [at[0], at[1] - 1, at[2]];
            if dice.below(3) != 0 || !now(at).is_some_and(|state| state.is_air()) {
                continue;
            }
            let Some(floor) = now(below).filter(|floor| floor.solid_render()) else {
                continue;
            };
            let flame = match floor.key() {
                "minecraft:soul_sand" | "minecraft:soul_soil" => "minecraft:soul_fire",
                _ => "minecraft:fire",
            };
            let flame = self.blocks.resolve(flame, &BTreeMap::new())?.0;
            if let Some(edit) = ruins.edits.iter_mut().find(|edit| edit.0 == at) {
                edit.2 = flame;
            } else if let Some(air) = self.block(at) {
                ruins.edits.push((at, air, flame));
            }
        }
        Ok(())
    }
}

/// Adds to stacks of the same kind that lie somewhere in the crater.
fn merge(
    stacks: &mut Vec<([i32; 3], ItemStack)>,
    mut stack: ItemStack,
    at: [i32; 3],
    items: &ItemCatalog,
) -> Result<()> {
    let limit = items.item(stack.item())?.max_stack;
    for (_, other) in stacks.iter_mut() {
        let total = u32::from(other.count()) + u32::from(stack.count());
        if !other.same_kind(&stack) || total > u32::from(limit) {
            continue;
        }
        let moved = MAX_MERGED.saturating_sub(other.count()).min(stack.count());
        if moved == 0 {
            continue;
        }
        *other = other.with_count(other.count() + moved)?;
        if moved == stack.count() {
            return Ok(());
        }
        stack = stack.with_count(stack.count() - moved)?;
    }
    stacks.push((at, stack));
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn crater(power: f32, cost: impl Fn([i32; 3]) -> Option<f32>) -> BTreeSet<[i32; 3]> {
        hit_cells([0.5, 64.5, 0.5], power, &mut Dice::new(7), cost)
            .into_iter()
            .collect()
    }

    #[test]
    fn stone_dirt_and_obsidian_resist_by_their_own_strength() {
        let cost = |resistance: f32| Some((resistance + 0.3) * 0.3);
        let air = crater(4.0, |_| Some(0.0));
        let dirt = crater(4.0, |_| cost(0.5));
        let stone = crater(4.0, |_| cost(6.0));
        let obsidian = crater(4.0, |_| cost(1200.0));
        assert!(air.len() > dirt.len() && dirt.len() > stone.len() && stone.len() > obsidian.len());
        assert!(obsidian.is_empty());
        // The strongest ray passes 4 * 1.3 / 0.225 steps of air.
        assert!(air.contains(&[0, 70, 0]) && !air.contains(&[0, 72, 0]));
        assert!(stone.iter().all(|cell| (cell[1] - 64).abs() <= 1));
    }

    #[test]
    fn a_wall_shelters_what_lies_behind_it_and_the_edge_of_the_world_ends_rays() {
        let wall = crater(4.0, |[x, ..]| Some(if x == 2 { 360.0 } else { 0.0 }));
        assert!(wall.iter().all(|cell| cell[0] < 2));
        assert!(wall.iter().any(|cell| cell[0] < -4));
        let floor = crater(4.0, |[_, y, _]| (y >= 63).then_some(0.0));
        assert!(floor.iter().all(|cell| cell[1] >= 63));
        assert!(crater(0.0, |_| Some(0.0)).is_empty());
        let strongest = crater(1000.0, |_| Some(0.0));
        assert!(strongest.iter().flatten().all(|axis| axis.abs() < 100));
    }

    #[test]
    #[ignore = "requires official 26.3 data"]
    fn small_stacks_grow_to_sixteen() {
        let items = crate::test_support::items();
        let dirt = items.item_id("minecraft:dirt").unwrap();
        let mut stacks = Vec::new();
        for x in 0..20 {
            let one = ItemStack::new(dirt, 1, Default::default()).unwrap();
            merge(&mut stacks, one, [x, 0, 0], &items).unwrap();
        }
        let counts: Vec<_> = stacks
            .iter()
            .map(|(at, stack)| (at[0], stack.count()))
            .collect();
        assert_eq!(counts, [(0, 16), (16, 4)]);
    }
}
