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
    /// How strong the enchantments of an item become for some levels.
    fn strength(&mut self, cost: u32, value: u16) -> u32 {
        let range = u32::from(value) / 4 + 1;
        let raw = cost + 1 + self.below(range) + self.below(range);
        let variance = (self.float() + self.float() - 1.) * 0.15;
        (raw as f32 + raw as f32 * variance).round().max(1.) as u32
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
        let Some(value) = self.enchantable(stack)? else {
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
            let strength = rng.strength(cost, value);
            let mut chosen = self.choose(
                self.enchantments.table.iter(),
                stack.item(),
                book,
                strength,
                &mut rng,
            )?;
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

    fn enchantable(&self, stack: &ItemStack) -> Result<Option<u16>, ItemError> {
        Ok(self
            .effective_component(stack, "minecraft:enchantable")?
            .and_then(|v| v["value"].as_u64())
            .and_then(|n| u16::try_from(n).ok())
            .filter(|v| *v != 0))
    }

    /// Picks enchantments that fit the item and each other.
    fn choose<'a>(
        &'a self,
        rules: impl Iterator<Item = &'a TableRule>,
        item: ItemId,
        book: bool,
        mut strength: u32,
        rng: &mut Rolls,
    ) -> Result<Vec<(&'a str, u32, u8)>, ItemError> {
        let mut pool = Vec::new();
        for entry in rules {
            if entry.weight == 0 || (!book && !entry.primary.contains(&item)) {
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
        Ok(chosen)
    }

    /// The same item with one more component.
    pub fn with_component(
        &self,
        stack: &ItemStack,
        value: ComponentValue,
    ) -> Result<ItemStack, ItemError> {
        let mut patch = stack.patch().clone();
        set(self, &mut patch, value)?;
        let output = ItemStack::new(stack.item(), stack.count(), patch)?;
        self.validate_stack(&output)?;
        Ok(output)
    }

    /// Adds enchantments; a book becomes an enchanted book.
    pub fn with_enchantments(
        &self,
        stack: &ItemStack,
        added: impl IntoIterator<Item = (String, u8)>,
    ) -> Result<ItemStack, ItemError> {
        let key = &self.item(stack.item())?.key;
        let book = matches!(key.as_str(), "minecraft:book" | "minecraft:enchanted_book");
        let mut spells = levels(self, stack, book).cloned().unwrap_or_default();
        spells.extend(added);
        if spells.is_empty() {
            return Ok(stack.clone());
        }
        if !book {
            return self.with_component(stack, ComponentValue::Enchantments(spells));
        }
        let item = self
            .item_id("minecraft:enchanted_book")
            .ok_or(ItemError::Invalid("missing enchanted book"))?;
        let book = ItemStack::new(item, stack.count(), stack.patch().clone())?;
        self.with_component(&book, ComponentValue::StoredEnchantments(spells))
    }

    /// Enchants loot like a table would for this many levels.
    pub fn enchant_with_levels(
        &self,
        stack: &ItemStack,
        cost: u32,
        options: &[String],
        seed: i32,
    ) -> Result<ItemStack, ItemError> {
        let Some(value) = self.enchantable(stack)? else {
            return Ok(stack.clone());
        };
        let mut rng = Rolls::new(seed);
        let strength = rng.strength(cost, value);
        let book = self.item(stack.item())?.key == "minecraft:book";
        let rules = self.enchantments.all.iter();
        let rules = rules.filter(|rule| options.contains(&rule.key));
        let chosen = self.choose(rules, stack.item(), book, strength, &mut rng)?;
        let chosen = chosen.into_iter();
        self.with_enchantments(
            stack,
            chosen.map(|(name, _, level)| (name.to_owned(), level)),
        )
    }

    /// What a stack is enchanted with, or what a book keeps.
    pub fn enchantments_on(&self, stack: &ItemStack) -> Vec<(String, u8)> {
        [false, true]
            .into_iter()
            .filter_map(|book| crate::anvil::levels(self, stack, book))
            .flatten()
            .map(|(name, level)| (name.clone(), *level))
            .collect()
    }

    /// Gives loot one of these enchantments, on any of its levels.
    pub fn enchant_randomly(
        &self,
        stack: &ItemStack,
        options: &[String],
        seed: i32,
    ) -> Result<ItemStack, ItemError> {
        let book = self.item(stack.item())?.key == "minecraft:book";
        let fitting: Vec<_> = options
            .iter()
            .filter_map(|key| Some((key, self.enchantments.rules.get(key)?)))
            .filter(|(_, rule)| book || rule.supported.contains(&stack.item()))
            .collect();
        if fitting.is_empty() {
            return Ok(stack.clone());
        }
        let mut rng = Rolls::new(seed);
        let (key, rule) = fitting[rng.below(fitting.len() as u32) as usize];
        let level = 1 + rng.below(u32::from(rule.max_level)) as u8;
        self.with_enchantments(stack, [(key.clone(), level)])
    }
}
