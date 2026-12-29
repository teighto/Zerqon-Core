//! Enchanting table offers are determined by the saved player seed, shelf
//! count and input. Both packet construction and button handling use this path.
use crate::{
    ComponentValue, ItemCatalog, ItemError, ItemId, ItemStack, Slot,
    anvil::{levels, set},
};
use std::collections::{BTreeMap, HashSet};

#[derive(Clone, Debug)]
pub(crate) struct TableRule {
    pub key: String,
    pub primary: HashSet<ItemId>,
    pub weight: u32,
    pub max_cost: (u32, u32),
}

pub struct TableOffer {
    pub cost: u8,
    pub clue_id: i16,
    pub clue_level: u8,
    pub output: ItemStack,
}

// The Java edition uses the 48-bit java.util.Random sequence for enchanting.
struct Rolls(u64);
impl Rolls {
    const MASK: u64 = (1 << 48) - 1;
    fn new(seed: i32) -> Self {
        Self((seed as u64 ^ 0x5deece66d) & Self::MASK)
    }
    fn bits(&mut self, n: u32) -> u32 {
        self.0 = self.0.wrapping_mul(0x5deece66d).wrapping_add(11) & Self::MASK;
        (self.0 >> (48 - n)) as u32
    }
    fn below(&mut self, n: u32) -> u32 {
        if n.is_power_of_two() {
            return ((u64::from(n) * u64::from(self.bits(31))) >> 31) as u32;
        }
        loop {
            let value = self.bits(31);
            let result = value % n;
            if value - result + n - 1 <= i32::MAX as u32 {
                return result;
            }
        }
    }
    fn float(&mut self) -> f32 {
        self.bits(24) as f32 / 16_777_216.
    }
}

impl ItemCatalog {
    pub fn enchanting_offers(
        &self,
        slot: &Slot,
        power: u8,
        seed: i32,
    ) -> Result<[Option<TableOffer>; 3], ItemError> {
        let mut offers = [None, None, None];
        let Some(stack) = slot else { return Ok(offers) };
        if stack.count() != 1
            || levels(self, stack, false).is_some_and(|v| !v.is_empty())
            || levels(self, stack, true).is_some_and(|v| !v.is_empty())
        {
            return Ok(offers);
        }
        let Some(value) = self
            .effective_component(stack, "minecraft:enchantable")?
            .and_then(|v| v["value"].as_u64())
            .and_then(|n| u16::try_from(n).ok())
            .filter(|v| *v != 0)
        else {
            return Ok(offers);
        };
        let book = self.item(stack.item())?.key == "minecraft:book";
        let shelves = u32::from(power.min(15));
        let mut costs = Rolls::new(seed);
        for (index, offer) in offers.iter_mut().enumerate() {
            let base = costs.below(8) + 1 + (shelves >> 1) + costs.below(shelves + 1);
            let cost = match index {
                0 => (base / 3).max(1),
                1 => base * 2 / 3 + 1,
                _ => base.max(2 * shelves),
            };
            if cost <= index as u32 {
                continue;
            }
            let mut rng = Rolls::new(seed.wrapping_add(index as i32));
            let range = u32::from(value) / 4 + 1;
            let raw = cost + 1 + rng.below(range) + rng.below(range);
            let variance = (rng.float() + rng.float() - 1.) * 0.15;
            let mut strength = (raw as f32 + raw as f32 * variance).round().max(1.) as u32;
            let mut pool = Vec::new();
            for entry in &self.enchantments.table {
                if entry.weight == 0 || (!book && !entry.primary.contains(&stack.item())) {
                    continue;
                }
                let rule = &self.enchantments.rules[&entry.key];
                let min = self.enchantments.min_cost[&entry.key];
                let max = entry.max_cost;
                let level = (1..=rule.max_level).rev().find(|&level| {
                    let offset = u32::from(level - 1);
                    (min.0 + min.1 * offset..=max.0 + max.1 * offset).contains(&strength)
                });
                if let Some(level) = level {
                    pool.push((entry, rule, level));
                }
            }
            let mut chosen = Vec::new();
            while !pool.is_empty() {
                let mut roll = rng.below(pool.iter().map(|(entry, _, _)| entry.weight).sum());
                let &(entry, rule, level) = pool
                    .iter()
                    .find(|(entry, _, _)| {
                        if roll < entry.weight {
                            true
                        } else {
                            roll -= entry.weight;
                            false
                        }
                    })
                    .ok_or(ItemError::Invalid("invalid enchanting weights"))?;
                chosen.push((entry.key.as_str(), rule.id, level));
                if chosen.len() > 1 {
                    strength /= 2;
                }
                if rng.below(50) > strength {
                    break;
                }
                pool.retain(|(_, next, _)| {
                    next.id != rule.id
                        && !rule.incompatible.contains(&next.id)
                        && !next.incompatible.contains(&rule.id)
                });
            }
            if chosen.is_empty() {
                continue;
            }
            if book && chosen.len() > 1 {
                chosen.remove(rng.below(chosen.len() as u32) as usize);
            }
            let (_, id, level) = chosen[rng.below(chosen.len() as u32) as usize];
            let spells = chosen
                .into_iter()
                .map(|(name, _, level)| (name.to_owned(), level))
                .collect::<BTreeMap<_, _>>();
            let mut patch = stack.patch().clone();
            let result = if book {
                set(self, &mut patch, ComponentValue::StoredEnchantments(spells))?;
                self.item_id("minecraft:enchanted_book")
                    .ok_or(ItemError::Invalid("missing enchanted book"))?
            } else {
                set(self, &mut patch, ComponentValue::Enchantments(spells))?;
                stack.item()
            };
            let output = ItemStack::new(result, 1, patch)?;
            self.validate_stack(&output)?;
            *offer = Some(TableOffer {
                cost: cost as u8,
                clue_id: i16::try_from(id).map_err(|_| ItemError::Limit("enchanting clue id"))?,
                clue_level: level,
                output,
            });
        }
        Ok(offers)
    }
}
