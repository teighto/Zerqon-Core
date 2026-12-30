//! Food that cooks on campfires.
use super::cooking::SimulationArea;
use super::*;
use crate::holder::Holder;
use std::collections::BTreeMap;
use zerqon_blocks::State as Block;

/// Between these ticks the progress is only in memory.
const SAVE_PERIOD: u64 = 100;
const SLOTS: usize = 4;
/// The server looks at campfires every five ticks, as at furnaces.
const STEP: i32 = 5;

/// The cooked ticks of the food on every campfire that was seen in this run.
#[derive(Default)]
pub(super) struct Hearths(Mutex<BTreeMap<[i32; 3], [Option<i32>; SLOTS]>>);

fn is_campfire(block: Block<'_>) -> bool {
    matches!(
        block.key(),
        "minecraft:campfire" | "minecraft:soul_campfire"
    )
}

/// Moves every food on by some ticks. Returns the slots that are done.
fn advance(
    progress: &mut [Option<i32>; SLOTS],
    holder: &Holder,
    lit: bool,
    ticks: i32,
) -> Vec<usize> {
    let mut done = Vec::new();
    for (slot, food) in holder.slots.iter().enumerate() {
        let (stored, needed) = (holder.numbers[slot], holder.numbers[SLOTS + slot]);
        if food.is_none() {
            progress[slot] = None;
            continue;
        }
        let cooked = progress[slot].get_or_insert(stored);
        if lit {
            *cooked += ticks;
            if *cooked >= needed {
                done.push(slot);
            }
        } else {
            *cooked = (*cooked - 2 * ticks).max(0);
        }
    }
    done
}

impl State {
    pub(super) async fn tick_hearths(&self, tick: u64) -> Result<()> {
        for dimension in Dimension::ALL {
            let (Some(world), Some(items), Some(inventories), Some(drops), Some(rules)) = (
                self.world_in(dimension),
                &self.items,
                &self.inventories,
                self.drops_in(dimension),
                &self.blocks,
            ) else {
                continue;
            };
            let Some(area) = SimulationArea::for_world(world)? else {
                continue;
            };
            let mut fires = Vec::new();
            for chunk in world.cached_chunks()? {
                let mut records = chunk.block_entities().peekable();
                if records.peek().is_none() || !area.contains(chunk.x, chunk.z) {
                    continue;
                }
                for (x, y, z, record) in records {
                    let Some(id) = chunk.get_block(x, y, z) else {
                        continue;
                    };
                    let Ok(block) = rules.state(zerqon_blocks::StateId(id)) else {
                        continue;
                    };
                    if !is_campfire(block) {
                        continue;
                    }
                    let Some(holder) = Holder::read(block.key(), Some(record), items) else {
                        continue;
                    };
                    let at = [chunk.x * 16 + i32::from(x), y, chunk.z * 16 + i32::from(z)];
                    fires.push((at, id, block.property("lit") == Some("true"), holder));
                }
            }
            let mut finished = Vec::new();
            {
                let mut hearths = world.hearths.0.lock().map_err(|_| "campfires poisoned")?;
                hearths.retain(|at, _| fires.iter().any(|(fire, ..)| fire == at));
                for (at, id, lit, holder) in fires {
                    let progress = hearths.entry(at).or_default();
                    let done = advance(progress, &holder, lit, STEP);
                    if !done.is_empty() || tick.is_multiple_of(SAVE_PERIOD) {
                        finished.push((at, id, *progress, done));
                    }
                }
            }
            if finished.is_empty() {
                continue;
            }
            let crafting = inventories.crafting();
            for (at, id, progress, done) in finished {
                let lease = drops.reserve().await?;
                let items = Arc::clone(items);
                let key = rules.state(zerqon_blocks::StateId(id))?.key().to_owned();
                let crafting = Arc::clone(&crafting);
                world
                    .change_record_dropping(at, id, lease, move |record| {
                        let mut holder =
                            Holder::read(&key, record, &items).ok_or("unknown campfire record")?;
                        let mut ready = Vec::new();
                        for (number, cooked) in holder.numbers.iter_mut().zip(progress) {
                            *number = cooked.unwrap_or(0);
                        }
                        for slot in done {
                            holder.numbers[slot] = 0;
                            holder.numbers[SLOTS + slot] = 0;
                            if let Some(food) = holder.slots[slot].take() {
                                let result = crafting.cooking.campfire(&food);
                                ready.push(
                                    result.map_or(food.clone(), |(cooked, _)| cooked.clone()),
                                );
                            }
                        }
                        Ok((holder.encode(&items)?, ready))
                    })
                    .await?;
            }
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn food_cooks_over_a_fire_and_cools_down_without_one() {
        let food =
            zerqon_inventory::ItemStack::new(zerqon_inventory::ItemId(1), 1, Default::default())
                .unwrap();
        let holder = Holder {
            slots: vec![Some(food), None, None, None],
            numbers: vec![5, 0, 0, 0, 8, 0, 0, 0],
            item: None,
        };
        let mut progress = [None; SLOTS];
        assert!(advance(&mut progress, &holder, true, 1).is_empty());
        assert_eq!(progress, [Some(6), None, None, None]);
        assert!(advance(&mut progress, &holder, false, 1).is_empty());
        assert_eq!(progress[0], Some(4));
        let ticks = (0..10).find(|_| advance(&mut progress, &holder, true, 1) == [0]);
        assert_eq!(ticks, Some(3));
    }
}
