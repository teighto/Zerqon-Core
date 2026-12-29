//! Brewing recipes in the 26.3 data pack match the bottle item, its
//! potion component and the reagent item. Outputs are full stack templates.
use crate::{
    ComponentValue, CookingProgress, CraftingRemainders, ItemCatalog, ItemError, ItemId, ItemStack,
    PotionContents, Slot, ValidatedPatch, anvil::component,
};
use serde_json::Value;
use std::collections::{BTreeMap, BTreeSet};

const TIME: u32 = 400;
const USES: u32 = 20;

#[derive(Default)]
pub struct BrewingBook {
    pub(crate) inputs: BTreeSet<ItemId>,
    pub(crate) reagents: BTreeSet<ItemId>,
    output: BTreeMap<(ItemId, u8, ItemId), (String, ItemStack)>,
}

impl BrewingBook {
    pub(crate) fn from_json(
        c: &ItemCatalog,
        recipes: &BTreeMap<String, Value>,
    ) -> Result<Self, ItemError> {
        let mut book = Self::default();
        let item = |v: &Value| {
            v.as_str()
                .and_then(|key| c.item_id(key))
                .filter(|id| id.0 != 0)
                .ok_or(ItemError::Invalid("unknown brewing item"))
        };
        let potion = |v: &Value| {
            v.as_str()
                .and_then(|key| c.potion_names.get(key))
                .copied()
                .ok_or(ItemError::Invalid("unknown brewing potion"))
        };
        for (name, recipe) in recipes
            .iter()
            .filter(|(_, r)| r["type"] == "minecraft:brewing")
        {
            if book.output.len() >= 4096 {
                return Err(ItemError::Limit("brewing recipes"));
            }
            let input = item(&recipe["input"]["item"])?;
            let base = potion(&recipe["input"]["potion_contents"]["potions"])?;
            let reagent = item(&recipe["reagent"]["item"])?;
            let replacement = item(&recipe["output"]["id"])?;
            let effect =
                potion(&recipe["output"]["components"]["minecraft:potion_contents"]["potion"])?;
            let id = c
                .component_id("minecraft:potion_contents")
                .ok_or(ItemError::Invalid("missing potion component"))?;
            let contents = ComponentValue::PotionContents(PotionContents {
                potion: Some(effect),
                color: None,
                effects: Vec::new(),
                custom_name: None,
            });
            let patch = ValidatedPatch::new([(id, contents)].into(), Default::default(), c)?;
            let result = ItemStack::new(replacement, 1, patch)?;
            c.validate_stack(&result)?;
            if book
                .output
                .insert((input, base, reagent), (name.clone(), result))
                .is_some()
            {
                return Err(ItemError::Invalid("duplicate brewing recipe"));
            }
            book.inputs.insert(input);
            book.reagents.insert(reagent);
        }
        Ok(book)
    }

    pub fn recipe_ids(&self) -> impl Iterator<Item = &str> {
        self.output.values().map(|(name, _)| name.as_str())
    }

    pub fn initial() -> CookingProgress {
        CookingProgress {
            total: TIME,
            fuel_total: USES,
            ..Default::default()
        }
    }

    pub fn validate(progress: &CookingProgress) -> Result<(), ItemError> {
        progress.validate()?;
        if progress.total != TIME
            || progress.fuel_total != USES
            || progress.elapsed >= TIME
            || (progress.recipe.is_none() && progress.elapsed != 0)
            || !progress.used.is_empty()
        {
            return Err(ItemError::Invalid("invalid brewing progress"));
        }
        Ok(())
    }

    pub(crate) fn accepts(&self, c: &ItemCatalog, index: usize, stack: &ItemStack) -> bool {
        let id = stack.item();
        match index {
            0..=2 => self.inputs.contains(&id) || Some(id) == c.item_id("minecraft:glass_bottle"),
            3 => self.reagents.contains(&id),
            4 => Some(id) == c.item_id("minecraft:blaze_powder"),
            _ => false,
        }
    }

    fn outcome(&self, c: &ItemCatalog, slot: &Slot, reagent: ItemId) -> Option<&ItemStack> {
        let bottle = slot.as_ref()?;
        let ComponentValue::PotionContents(contents) =
            component(c, bottle, "minecraft:potion_contents")?
        else {
            return None;
        };
        self.output
            .get(&(bottle.item(), contents.potion?, reagent))
            .map(|(_, result)| result)
    }

    /// Cancel immediately on removal/swap, including when a second player
    /// re-inserts the reagent before the next simulator tick.
    pub fn invalidate(
        &self,
        c: &ItemCatalog,
        slots: &[Slot],
        progress: &mut CookingProgress,
    ) -> Result<(), ItemError> {
        if slots.len() != 5 {
            return Err(ItemError::Invalid("brewing slot count"));
        }
        if let Some(name) = &progress.recipe {
            let valid = slots[3].as_ref().is_some_and(|item| {
                Some(item.item()) == c.item_id(name)
                    && slots[..3]
                        .iter()
                        .any(|bottle| self.outcome(c, bottle, item.item()).is_some())
            });
            if !valid {
                progress.reset_input();
            }
        }
        Ok(())
    }

    pub fn advance(
        &self,
        c: &ItemCatalog,
        slots: &mut [Slot],
        progress: &mut CookingProgress,
        remainders: &CraftingRemainders,
        ticks: u32,
    ) -> Result<Vec<ItemStack>, ItemError> {
        Self::validate(progress)?;
        if slots.len() != 5 || ticks > 20 {
            return Err(ItemError::Limit("brewing slots or ticks"));
        }
        if slots[..3]
            .iter()
            .flatten()
            .any(|bottle| bottle.count() != 1)
        {
            return Err(ItemError::Invalid("brewing bottle count"));
        }
        let mut drops = Vec::new();
        for _ in 0..ticks {
            if progress.fuel_left == 0
                && let Some(fuel) = &slots[4]
                && self.accepts(c, 4, fuel)
            {
                slots[4] = if fuel.count() == 1 {
                    None
                } else {
                    Some(fuel.with_count(fuel.count() - 1)?)
                };
                progress.fuel_left = USES;
            }
            self.invalidate(c, slots, progress)?;
            let Some(reagent) = slots[3].clone() else {
                continue;
            };
            if progress.recipe.is_none() {
                if progress.fuel_left > 0
                    && slots[..3]
                        .iter()
                        .any(|slot| self.outcome(c, slot, reagent.item()).is_some())
                {
                    progress.fuel_left -= 1;
                    progress.recipe = Some(c.item(reagent.item())?.key.clone());
                }
                continue;
            }
            progress.elapsed += 1;
            if progress.elapsed < TIME {
                continue;
            }
            for bottle in &mut slots[..3] {
                if let Some(output) = self.outcome(c, bottle, reagent.item()) {
                    *bottle = Some(output.clone());
                }
            }
            let remainder = remainders.get(reagent.item()).cloned();
            slots[3] = if reagent.count() == 1 {
                remainder
            } else {
                drops.extend(remainder);
                Some(reagent.with_count(reagent.count() - 1)?)
            };
            progress.reset_input();
        }
        Ok(drops)
    }
}
