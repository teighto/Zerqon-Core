//! Laying out the ingredients of a recipe with the recipe book.
use super::*;
use crate::{BookRecipe, ItemId};

/// What came of a click in the recipe book.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Placing {
    Done,
    /// Something is missing: the client shows where it belongs.
    Ghost,
}

impl PlayerInventory {
    /// Fills the crafting grid or the furnace. `menu` is an open table or furnace.
    pub fn place_recipe(
        &mut self,
        menu: Option<MenuSlots<'_>>,
        catalog: &ItemCatalog,
        recipe: &BookRecipe,
        all: bool,
        policy: InventoryPolicy,
        recipes: &CraftingRecipes,
    ) -> Result<(Placing, InventoryEffects), InventoryError> {
        if !policy.can_interact {
            return Err(InventoryError::InteractionDenied);
        }
        let Some(MenuSlots {
            contents,
            view,
            layout,
        }) = menu
        else {
            let mut next = self.clone();
            next.access = SlotAccess::PersonalCrafting;
            let grid: Vec<_> = (1..5).collect();
            let done = next.lay_out(catalog, recipe, all, policy, (&grid, &grid, 2))?;
            next.access = self.access;
            next.update_crafting(catalog, recipes)?;
            return Ok((done.0, self.commit(next, done.1)));
        };
        let mut projected = self.project_menu(contents, layout, view)?;
        let (inputs, clear, width) = match layout {
            MenuLayout::Crafting => ((1..10).collect(), (1..10).collect(), 3),
            MenuLayout::Cooking => (vec![0], vec![0, 2], 1),
            _ => return Err(InventoryError::WrongContainer),
        };
        let (placing, drops) =
            projected.lay_out(catalog, recipe, all, policy, (&inputs, &clear, width))?;
        let mut candidate = self.clone();
        candidate.accept_menu(&projected);
        let first = usize::from(layout == MenuLayout::Crafting);
        contents.clone_from_slice(&projected.slots[first..first + contents.len()]);
        view.drag = None;
        Ok((placing, self.commit(candidate, drops)))
    }

    fn lay_out(
        &mut self,
        catalog: &ItemCatalog,
        recipe: &BookRecipe,
        all: bool,
        policy: InventoryPolicy,
        (inputs, clear, width): (&[usize], &[usize], usize),
    ) -> Result<(Placing, Vec<ItemStack>), InventoryError> {
        self.validate_real_contents(catalog)?;
        self.drag = None;
        let mut drops = Vec::new();
        let mut cleared = self.clone();
        for &slot in clear {
            if let Some(stack) = cleared.slots[slot].take() {
                if !policy.creative && cleared.clone().insert_player_stack(catalog, &stack)? != 0 {
                    return Ok((Placing::Done, drops));
                }
                cleared.return_to_inventory(
                    catalog,
                    stack,
                    policy,
                    &mut drops,
                    ReturnSource::Closing,
                )?;
            }
        }
        let places = recipe
            .pattern
            .places(width, width)
            .filter(|_| recipe.crafted == (width > 1))
            .ok_or(InventoryError::WrongContainer)?;
        // Damaged, enchanted and named items are never used up by the book.
        let mut stock = BTreeMap::<ItemId, u32>::new();
        for stack in cleared
            .main_slots()
            .filter_map(|slot| plain(catalog, &cleared.slots[slot]))
        {
            *stock.entry(stack.item()).or_default() += u32::from(stack.count());
        }
        let needs: Vec<_> = places.iter().map(|(_, need)| need.as_slice()).collect();
        let most = (1..=99)
            .rev()
            .find(|amount| choose(&needs, &stock, *amount).is_some());
        let Some(most) = most else {
            *self = cleared;
            return Ok((Placing::Ghost, drops));
        };
        let laid: Vec<_> = inputs.iter().map(|slot| &self.slots[*slot]).collect();
        let fits = places.iter().all(|(place, need)| {
            laid[*place]
                .as_ref()
                .is_some_and(|stack| need.contains(&stack.item()))
        }) && laid.iter().filter(|slot| slot.is_some()).count() == places.len();
        let mut amount = if all { most } else { 1 };
        if fits {
            let mut least = u32::MAX;
            for stack in laid.iter().copied().flatten() {
                let limit = u32::from(catalog.effective_max_stack(stack)?);
                let count = u32::from(stack.count());
                if most.min(limit) < count + 1 {
                    return Ok((Placing::Done, Vec::new()));
                }
                least = least.min(count);
            }
            if !all {
                amount = least + 1;
            }
        }
        let Some(mut chosen) = choose(&needs, &stock, amount) else {
            return Ok((Placing::Done, Vec::new()));
        };
        let mut limit = amount;
        for item in &chosen {
            let single = ItemStack::new(*item, 1, Default::default())?;
            limit = limit.min(u32::from(catalog.effective_max_stack(&single)?));
        }
        if limit != amount {
            match choose(&needs, &stock, limit) {
                Some(fewer) => chosen = fewer,
                None => return Ok((Placing::Done, Vec::new())),
            }
        }
        *self = cleared;
        for ((place, _), item) in places.iter().zip(chosen) {
            self.fetch(catalog, inputs[*place], item, limit)?;
        }
        Ok((Placing::Done, drops))
    }

    /// The hotbar and then the rest, as the original searches.
    fn main_slots(&self) -> impl Iterator<Item = usize> + use<> {
        let (main, hotbar) = (self.access.main(), self.access.hotbar());
        (hotbar..hotbar + 9).chain(main..main + 27)
    }

    fn fetch(
        &mut self,
        catalog: &ItemCatalog,
        target: usize,
        item: ItemId,
        mut wanted: u32,
    ) -> Result<(), InventoryError> {
        for slot in self.main_slots() {
            if wanted == 0 {
                break;
            }
            let Some(stack) = plain(catalog, &self.slots[slot]) else {
                continue;
            };
            let laid = &self.slots[target];
            if stack.item() != item
                || matches!(laid, Some(laid) if !catalog.same_kind(laid, stack)?)
            {
                continue;
            }
            let taken = wanted.min(u32::from(stack.count())) as u8;
            let before = laid.as_ref().map_or(0, ItemStack::count);
            let (filled, left) = (
                stack.with_count(before + taken)?,
                quantity(stack, stack.count() - taken)?,
            );
            self.slots[target] = Some(filled);
            self.slots[slot] = left;
            wanted -= u32::from(taken);
        }
        Ok(())
    }
}

/// The stack, unless it is damaged, enchanted or named.
fn plain<'a>(catalog: &ItemCatalog, slot: &'a Slot) -> Option<&'a ItemStack> {
    let stack = slot.as_ref()?;
    let added = stack.patch().added();
    let marked = ["minecraft:enchantments", "minecraft:custom_name"]
        .iter()
        .filter_map(|name| catalog.component_id(name))
        .any(|id| added.contains_key(&id));
    let worn = catalog
        .component_id("minecraft:damage")
        .and_then(|id| added.get(&id))
        .is_some_and(|value| value.to_json() != 0);
    (!marked && !worn).then_some(stack)
}

/// One item for each ingredient, so that `amount` of each are in stock.
fn choose(needs: &[&[ItemId]], stock: &BTreeMap<ItemId, u32>, amount: u32) -> Option<Vec<ItemId>> {
    let mut taken: Vec<(ItemId, usize)> = Vec::new();
    for need in 0..needs.len() {
        let mut tried = Vec::new();
        if !assign(need, needs, stock, amount, &mut taken, &mut tried) {
            return None;
        }
    }
    taken.sort_by_key(|(_, need)| *need);
    Some(taken.into_iter().map(|(item, _)| item).collect())
}

fn assign(
    need: usize,
    needs: &[&[ItemId]],
    stock: &BTreeMap<ItemId, u32>,
    amount: u32,
    taken: &mut Vec<(ItemId, usize)>,
    tried: &mut Vec<ItemId>,
) -> bool {
    for (&item, &count) in stock {
        if tried.contains(&item) || !needs[need].contains(&item) || count < amount {
            continue;
        }
        tried.push(item);
        let holders: Vec<_> = taken
            .iter()
            .filter(|(used, _)| *used == item)
            .map(|(_, holder)| *holder)
            .collect();
        if (holders.len() as u32 + 1) * amount <= count {
            taken.push((item, need));
            return true;
        }
        // Another ingredient may be content with something else.
        for holder in holders {
            if assign(holder, needs, stock, amount, taken, tried) {
                let place = taken
                    .iter()
                    .position(|entry| *entry == (item, holder))
                    .unwrap_or_default();
                taken[place] = (item, need);
                return true;
            }
        }
    }
    false
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn scarce_items_go_to_the_ingredients_that_need_them() {
        let (oak, birch) = (ItemId(1), ItemId(2));
        let any: &[ItemId] = &[oak, birch];
        let only: &[ItemId] = &[oak];
        let stock = BTreeMap::from([(oak, 1), (birch, 1)]);
        assert_eq!(choose(&[any, only], &stock, 1), Some(vec![birch, oak]));
        assert_eq!(choose(&[any, any, only], &stock, 1), None);
        let stock = BTreeMap::from([(oak, 5), (birch, 4)]);
        assert_eq!(choose(&[any, only], &stock, 4), Some(vec![birch, oak]));
        assert_eq!(choose(&[any, only], &stock, 5), None);
        assert_eq!(choose(&[only, only], &stock, 2), Some(vec![oak, oak]));
    }
}
