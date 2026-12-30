use crate::{
    CraftingError, CraftingRecipes, CraftingRemainders, ItemCatalog, ItemError, ItemId, ItemStack,
    Slot,
};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::collections::BTreeMap;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CookingKind {
    Furnace,
    BlastFurnace,
    Smoker,
}
impl CookingKind {
    pub fn from_block(key: &str) -> Option<Self> {
        match key {
            "minecraft:furnace" => Some(Self::Furnace),
            "minecraft:blast_furnace" => Some(Self::BlastFurnace),
            "minecraft:smoker" => Some(Self::Smoker),
            _ => None,
        }
    }
    fn index(self) -> usize {
        match self {
            Self::Furnace => 0,
            Self::BlastFurnace => 1,
            Self::Smoker => 2,
        }
    }
}

#[derive(Clone, Copy, Debug)]
pub struct CookingFuel {
    pub ticks: u32,
    pub speed: f32,
}
struct CookingMatch {
    recipe_id: String,
    output: ItemStack,
    duration: u32,
}

const CAMPFIRE: usize = 3;

#[derive(Default)]
pub struct CookingBook {
    // The last one is for campfires, which have no menu.
    recipes: [CraftingRecipes; 4],
    outputs: [BTreeMap<ItemId, CookingMatch>; 4],
    values: BTreeMap<String, (u32, f32)>,
    fuels: BTreeMap<ItemId, [CookingFuel; 2]>,
}
impl CookingBook {
    pub fn from_json(
        catalog: &ItemCatalog,
        recipes: &BTreeMap<String, Value>,
        tags: &BTreeMap<String, Value>,
        fuels: BTreeMap<ItemId, [CookingFuel; 2]>,
    ) -> Result<Self, CraftingError> {
        let mut lists: [BTreeMap<String, Value>; 4] = std::array::from_fn(|_| BTreeMap::new());
        let mut values = BTreeMap::new();
        for (key, value) in recipes {
            let index = match value["type"].as_str() {
                Some("minecraft:smelting") => 0,
                Some("minecraft:blasting") => 1,
                Some("minecraft:smoking") => 2,
                Some("minecraft:campfire_cooking") => CAMPFIRE,
                _ => continue,
            };
            let time = value
                .get("cookingtime")
                .map_or(Some(200), Value::as_u64)
                .filter(|v| (1..=32767).contains(v))
                .ok_or(ItemError::Invalid("invalid cooking time"))?;
            let xp = value
                .get("experience")
                .map_or(Some(0.0), Value::as_f64)
                .filter(|v| v.is_finite() && (0.0..=1000.0).contains(v))
                .ok_or(ItemError::Invalid("invalid cooking experience"))?;
            let input = value
                .get("ingredient")
                .ok_or(ItemError::Invalid("missing cooking ingredient"))?;
            let output = value
                .get("result")
                .ok_or(ItemError::Invalid("missing cooking result"))?;
            lists[index].insert(key.clone(),json!({"type":"minecraft:crafting_shapeless","ingredients":[input],"result":output}));
            values.insert(key.clone(), (time as u32, xp as f32));
        }
        for (id, variants) in &fuels {
            catalog.item(*id)?;
            if variants.iter().any(|fuel| {
                !(1..=32767).contains(&fuel.ticks)
                    || !fuel.speed.is_finite()
                    || !(0.0..=64.0).contains(&fuel.speed)
            }) {
                return Err(ItemError::Invalid("invalid cooking fuel").into());
            }
        }
        let mut books = Vec::new();
        for list in lists {
            let book = CraftingRecipes::from_json(catalog, &list, tags)?;
            if !book.report().excluded.is_empty() {
                return Err(ItemError::Invalid("unsupported cooking result").into());
            }
            books.push(book);
        }
        let outputs = books
            .iter()
            .map(|book| {
                book.single_input_outputs()
                    .into_iter()
                    .map(|(input, (id, output))| {
                        let duration = values[&id].0;
                        (
                            input,
                            CookingMatch {
                                recipe_id: id,
                                output,
                                duration,
                            },
                        )
                    })
                    .collect()
            })
            .collect::<Vec<_>>()
            .try_into()
            .map_err(|_| ItemError::Invalid("cooking recipe kinds"))?;
        Ok(Self {
            outputs,
            recipes: books
                .try_into()
                .map_err(|_| ItemError::Invalid("cooking recipe kinds"))?,
            values,
            fuels,
        })
    }
    /// What a campfire makes of an item, and in how many ticks.
    pub fn campfire(&self, stack: &ItemStack) -> Option<(&ItemStack, u32)> {
        let found = self.outputs[CAMPFIRE].get(&stack.item())?;
        Some((&found.output, found.duration))
    }
    pub fn recipes(&self, kind: CookingKind) -> &CraftingRecipes {
        &self.recipes[kind.index()]
    }
    pub fn fuel(&self, kind: CookingKind, stack: &ItemStack) -> Option<CookingFuel> {
        self.fuels
            .get(&stack.item())
            .map(|values| values[usize::from(kind != CookingKind::Furnace)])
    }
    pub fn is_fuel(&self, item: ItemId) -> bool {
        self.fuels.contains_key(&item)
    }
}

pub struct CookingContext<'a> {
    pub kind: CookingKind,
    pub book: &'a CookingBook,
    pub catalog: &'a ItemCatalog,
    pub remainders: &'a CraftingRemainders,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CookingProgress {
    pub epoch: u64,
    pub tick: u64,
    pub fuel_left: u32,
    pub fuel_total: u32,
    pub elapsed: u32,
    pub total: u32,
    pub speed: f32,
    pub recipe: Option<String>,
    pub used: BTreeMap<String, u32>,
}
impl Default for CookingProgress {
    fn default() -> Self {
        Self {
            epoch: 0,
            tick: 0,
            fuel_left: 0,
            fuel_total: 0,
            elapsed: 0,
            total: 200,
            speed: 1.0,
            recipe: None,
            used: BTreeMap::new(),
        }
    }
}
impl CookingProgress {
    pub fn validate(&self) -> Result<(), ItemError> {
        if self.fuel_left > self.fuel_total
            || self.fuel_total > 32767
            || self.total == 0
            || self.total > 32767
            || self.elapsed > self.total
            || !self.speed.is_finite()
            || !(0.0..=64.0).contains(&self.speed)
            || self.used.len() > 1024
            || self
                .used
                .iter()
                .any(|(name, count)| name.len() > 256 || *count == 0 || *count > 1_000_000)
            || self.recipe.as_ref().is_some_and(|name| name.len() > 256)
        {
            return Err(ItemError::Invalid("invalid cooking progress"));
        }
        Ok(())
    }
    pub fn reset_input(&mut self) {
        self.elapsed = 0;
        self.recipe = None;
    }
    pub fn advance(
        &mut self,
        slots: &mut [Slot],
        context: &CookingContext<'_>,
        ticks: u32,
    ) -> Result<Vec<ItemStack>, ItemError> {
        self.validate()?;
        if slots.len() != 3 || ticks > 20 {
            return Err(ItemError::Limit("cooking slots or tick interval"));
        }
        for stack in slots.iter().flatten() {
            context.catalog.validate_stack(stack)?;
        }
        let mut drops = Vec::new();
        for _ in 0..ticks {
            self.fuel_left = self.fuel_left.saturating_sub(1);
            let matched = slots[0]
                .as_ref()
                .and_then(|stack| context.book.outputs[context.kind.index()].get(&stack.item()));
            if matched.as_ref().map(|recipe| &recipe.recipe_id) != self.recipe.as_ref() {
                self.elapsed = 0;
                self.recipe = matched.as_ref().map(|recipe| recipe.recipe_id.clone());
            }
            let has_fuel = slots[1].is_some();
            let Some(recipe) = matched else {
                if self.fuel_left > 0 || has_fuel {
                    self.elapsed = 0;
                } else {
                    self.elapsed = self.elapsed.saturating_sub(2);
                }
                continue;
            };
            let duration = recipe.duration;
            let capacity = context.catalog.effective_max_stack(&recipe.output)?.min(64);
            let fits = match &slots[2] {
                None => recipe.output.count() <= capacity,
                Some(output) => {
                    context.catalog.same_kind(output, &recipe.output)?
                        && u16::from(output.count()) + u16::from(recipe.output.count())
                            <= u16::from(capacity)
                }
            };
            if !(self.fuel_left > 0 || has_fuel) {
                self.elapsed = self.elapsed.saturating_sub(2);
                continue;
            }
            if !fits {
                self.elapsed = 0;
                continue;
            }
            if self.fuel_left == 0
                && let Some(stack) = &slots[1]
                && let Some(fuel) = context.book.fuel(context.kind, stack)
            {
                let progress = self.elapsed as f32 / self.total as f32;
                self.fuel_left = fuel.ticks;
                self.fuel_total = fuel.ticks;
                self.speed = fuel.speed;
                self.total = if fuel.speed > 0.0 {
                    (duration as f32 / fuel.speed).ceil() as u32
                } else {
                    duration
                };
                self.total = self.total.clamp(1, 32767);
                self.elapsed = (progress * self.total as f32).ceil() as u32;
                let remainder = context.remainders.get(stack.item()).cloned();
                slots[1] = if stack.count() == 1 {
                    remainder
                } else {
                    if let Some(remainder) = remainder {
                        drops.push(remainder);
                    }
                    Some(stack.with_count(stack.count() - 1)?)
                };
            }
            if self.fuel_left == 0 {
                self.elapsed = 0;
                continue;
            }
            self.total = if self.speed > 0.0 {
                (duration as f32 / self.speed).ceil() as u32
            } else {
                duration
            };
            self.total = self.total.clamp(1, 32767);
            self.elapsed += 1;
            if self.elapsed < self.total {
                continue;
            }
            self.elapsed = 0;
            let input = slots[0]
                .as_ref()
                .ok_or(ItemError::Invalid("missing cooking input"))?
                .clone();
            if context.catalog.item(input.item())?.key == "minecraft:wet_sponge"
                && slots[1].as_ref().is_some_and(|fuel| {
                    context
                        .catalog
                        .item(fuel.item())
                        .is_ok_and(|item| item.key == "minecraft:bucket")
                })
            {
                let water = context
                    .catalog
                    .item_id("minecraft:water_bucket")
                    .ok_or(ItemError::Invalid("water bucket is missing"))?;
                slots[1] = Some(ItemStack::new(water, 1, Default::default())?);
            }
            let count = slots[2].as_ref().map_or(0, ItemStack::count) + recipe.output.count();
            slots[2] = Some(recipe.output.with_count(count)?);
            slots[0] = if input.count() == 1 {
                None
            } else {
                Some(input.with_count(input.count() - 1)?)
            };
            let used = self.used.entry(recipe.recipe_id.clone()).or_default();
            *used = used
                .checked_add(1)
                .filter(|count| *count <= 1_000_000)
                .ok_or(ItemError::Limit("unclaimed furnace experience"))?;
        }
        Ok(drops)
    }
    /// The recipes whose results nobody took yet.
    pub fn unclaimed(&self) -> impl Iterator<Item = &String> {
        self.used.keys()
    }

    pub fn claim_experience(
        &mut self,
        book: &CookingBook,
        mut entropy: u64,
    ) -> Result<u32, ItemError> {
        let mut total = 0u32;
        for (recipe, count) in &self.used {
            let (_, experience) = book
                .values
                .get(recipe)
                .ok_or(ItemError::Invalid("saved cooking recipe is unavailable"))?;
            let value = *count as f32 * experience;
            entropy ^= entropy << 13;
            entropy ^= entropy >> 7;
            entropy ^= entropy << 17;
            let extra = u32::from((entropy >> 40) as f32 / 16_777_216.0 < value.fract());
            total = total
                .checked_add(value.floor() as u32 + extra)
                .ok_or(ItemError::Limit("furnace experience"))?;
        }
        self.used.clear();
        Ok(total)
    }
}
