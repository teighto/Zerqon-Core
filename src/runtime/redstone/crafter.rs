//! Crafters. Each signal makes one item from the nine slots, which goes into
//! the container in front or falls out.
use super::{
    dispense::ejected,
    hopper::{Transfer, minus_one},
    *,
};
use crate::{crafting_data::CraftingData, holder, menus, runtime::stripe};
use zerqon_inventory::{ItemCatalog, ItemStack};
use zerqon_world::ChunkKey;

const SOUND_CRAFT: i32 = 1049;
const SOUND_REFUSE: i32 = 1050;
const PARTICLES: i32 = 2010;
/// A result and what each of nine ingredients leaves behind.
const MOST_STACKS: usize = 10;

struct Made {
    /// Whether something fell out instead of going into a container.
    fell: bool,
    face: Direction,
    old: u32,
}

/// `down_north` points down, with its top to the north.
fn front(state: zerqon_blocks::State<'_>) -> Option<Direction> {
    Direction::parse(state.property("orientation")?.split('_').next()?)
}

impl World {
    pub(super) async fn craft(self: &Arc<Self>, state: &State, pos: Pos) -> Result<()> {
        let (Some(items), Some(inventories), Some(drops), Some(blocks)) = (
            state.items.clone(),
            state.inventories.as_ref(),
            state.drops_in(self.dimension),
            self.redstone.rules.get().cloned(),
        ) else {
            return Ok(());
        };
        let data = inventories.crafting();
        let lease = drops.reserve().await?;
        let gameplay = Arc::clone(&self.gameplay).write_owned().await;
        let world = Arc::clone(self);
        let rules = Arc::clone(&blocks);
        let made = self
            .execute(move || {
                let _gameplay = gameplay;
                world.craft_once(pos, &rules, &items, &data, lease)
            })
            .await?;
        let Some(made) = made else {
            return self.show(pos, &[(SOUND_REFUSE, 0)]);
        };
        let lit = blocks.with_properties(StateId(made.old), [("crafting", "true")])?;
        match self.edit_blocks_if(vec![(pos, made.old, lit.0)]).await {
            Err(error) if error.is::<BulkEditConflict>() => {}
            result => {
                result?;
            }
        }
        if made.fell {
            let side = Direction::ALL.iter().position(|side| *side == made.face);
            self.show(
                pos,
                &[
                    (SOUND_CRAFT, 0),
                    (PARTICLES, side.unwrap_or_default() as i32),
                ],
            )?;
        }
        Ok(())
    }

    fn craft_once(
        &self,
        pos: Pos,
        blocks: &Catalog,
        items: &ItemCatalog,
        data: &CraftingData,
        mut lease: crate::item_drops::DropLease,
    ) -> Result<Option<Made>> {
        self.check_available()?;
        let [x, y, z] = pos;
        let loaded = self.chunk_index()?;
        let keys: BTreeSet<_> = [(-2, -2), (-2, 2), (2, -2), (2, 2)]
            .into_iter()
            .map(|(dx, dz)| [x + dx, y, z + dz])
            .filter(|at| loaded.contains_key(&column(*at)))
            .map(menus::chunk_key)
            .collect();
        drop(loaded);
        let stripes: BTreeSet<_> = keys.iter().map(|key| stripe(key.x, key.z)).collect();
        let _locks = stripes
            .iter()
            .map(|&i| self.stripes[i].lock().map_err(|_| "chunk lock poisoned"))
            .collect::<std::result::Result<Vec<_>, _>>()?;
        let keys: Vec<ChunkKey> = keys.into_iter().collect();
        let mut drop_keys: Vec<_> = (0..MOST_STACKS)
            .map(|_| DropKey::new(Uuid::new_v4()))
            .collect();
        let reads = self.store.snapshot_domain(&keys, &[], &drop_keys)?;
        let chunks: BTreeMap<_, _> = reads
            .chunks
            .iter()
            .filter_map(|read| Some((read.key(), read.chunk()?.clone())))
            .collect();
        let mut transfer = Transfer::new(self.store.uuid()?, blocks, items, &data.cooking, &chunks);
        let Some(block) = transfer
            .state(pos)
            .filter(|state| state.redstone_part() == Some(Part::Crafter))
        else {
            return Ok(None);
        };
        let face = front(block).ok_or("a crafter without a front")?;
        if transfer.open(pos)?.is_empty() {
            return Ok(None);
        }
        let grid = transfer.containers[&pos].slots.clone();
        let Some(found) = data.table_recipes.find_match_grid(&grid, 3, items)? else {
            return Ok(None);
        };
        let mut results = vec![found.output.clone()];
        let made = zerqon_inventory::Made {
            recipe: found.recipe_id.clone(),
            special: found.special,
            output: found.output.clone(),
            times: 1,
            used: grid.iter().flatten().cloned().collect(),
        };
        let own = transfer.containers.get_mut(&pos).expect("opened crafter");
        for &index in &found.consumed_slots {
            let Some(input) = grid[index].as_ref() else {
                continue;
            };
            let left = found.kept.get(&index);
            results.extend(left.or_else(|| data.remainders.get(input.item())).cloned());
            own.slots[index] = minus_one(input)?;
        }
        own.dirty = true;
        let ahead = step(pos, face);
        let targets = match transfer.state(ahead) {
            Some(state) if menus::container_block(state.key()) || holder::piped(state.key()) => {
                transfer.open(ahead)?
            }
            _ => Vec::new(),
        };
        let mut writes = Vec::new();
        for stack in results {
            let Some(rest) = put_all(&mut transfer, &targets, face, stack)? else {
                continue;
            };
            let key = drop_keys.pop().ok_or("too many results of one craft")?;
            // Without room for the result nothing is spent.
            writes.push(lease.stage(key, ejected(key, rest, pos, face))?);
        }
        self.store_containers(transfer, &reads, &writes, |revision| {
            lease.publish_new(revision)
        })?;
        let deed = crate::deeds::Deed::Automated(made);
        self.players
            .tell_near(self.dimension, pos, [17.5; 3], &deed)?;
        Ok(Some(Made {
            fell: !writes.is_empty(),
            face,
            old: block.id().0,
        }))
    }
}

/// Puts a stack into the containers and returns what does not fit.
fn put_all(
    transfer: &mut Transfer<'_>,
    targets: &[Pos],
    face: Direction,
    stack: ItemStack,
) -> Result<Option<ItemStack>> {
    if targets.is_empty() {
        return Ok(Some(stack));
    }
    let mut left = Some(stack);
    while let Some(stack) = &left {
        if !transfer.insert_whole(targets, face, stack)? {
            break;
        }
        left = minus_one(stack)?;
    }
    Ok(left)
}
