//! Bundles: what fits into them and what clicks with them do.
use super::*;
use crate::{ComponentValue, PackedItem, anvil::component};

/// What others hear when a player handles a bundle.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Rustle {
    Insert,
    InsertFail,
    RemoveOne,
}

/// A part of a bundle, always in lowest terms.
#[derive(Clone, Copy)]
struct Part {
    of: u64,
    parts: u64,
}

impl Part {
    fn new(of: u64, parts: u64) -> Option<Self> {
        let (mut a, mut b) = (of, parts);
        while b != 0 {
            (a, b) = (b, a % b);
        }
        (a != 0).then(|| Self {
            of: of / a,
            parts: parts / a,
        })
    }

    fn plus(self, other: Self) -> Option<Self> {
        let left = self.of.checked_mul(other.parts)?;
        let right = other.of.checked_mul(self.parts)?;
        Self::new(
            left.checked_add(right)?,
            self.parts.checked_mul(other.parts)?,
        )
    }

    fn times(self, count: u8) -> Option<Self> {
        Self::new(self.of.checked_mul(u64::from(count))?, self.parts)
    }
}

/// How much of a bundle one such item takes; none if that is not countable.
fn weight(catalog: &ItemCatalog, item: &PackedItem) -> Option<Part> {
    match item.added.get("minecraft:bundle_contents") {
        Some(ComponentValue::Bundle(items)) => filled(catalog, items)?.plus(Part::new(1, 16)?),
        _ if is_bundle(&item.item) => Part::new(1, 16),
        _ => {
            let most = item.unpack(catalog).ok()?.with_count(1).ok()?;
            Part::new(1, u64::from(catalog.effective_max_stack(&most).ok()?))
        }
    }
}

fn filled(catalog: &ItemCatalog, items: &[PackedItem]) -> Option<Part> {
    items
        .iter()
        .try_fold(Part { of: 0, parts: 1 }, |sum, item| {
            sum.plus(weight(catalog, item)?.times(item.count)?)
        })
}

fn is_bundle(key: &str) -> bool {
    key == "minecraft:bundle" || key.ends_with("_bundle")
}

impl ItemCatalog {
    pub fn is_bundle(&self, stack: &ItemStack) -> bool {
        self.item(stack.item())
            .is_ok_and(|item| is_bundle(&item.key))
    }

    /// The items in a bundle, the last one that was put in first.
    pub fn bundled<'a>(&self, bundle: &'a ItemStack) -> &'a [PackedItem] {
        match component(self, bundle, "minecraft:bundle_contents") {
            Some(ComponentValue::Bundle(items)) => items,
            _ => &[],
        }
    }

    fn refilled(&self, bundle: &ItemStack, items: Vec<PackedItem>) -> Result<ItemStack, ItemError> {
        let mut patch = bundle.patch().clone();
        let value = ComponentValue::Bundle(items);
        if matches!(&value, ComponentValue::Bundle(items) if items.is_empty()) {
            if let Some(id) = self.component_id(value.key()) {
                patch.added.remove(&id);
            }
        } else {
            crate::anvil::set(self, &mut patch, value)?;
        }
        let bundle = ItemStack::new(bundle.item(), bundle.count(), patch)?;
        self.validate_stack(&bundle)?;
        Ok(bundle)
    }

    /// Puts as much of the stack into the bundle as fits.
    pub fn bundle_insert(
        &self,
        bundle: &ItemStack,
        stack: &ItemStack,
    ) -> Result<(ItemStack, u8), ItemError> {
        let nothing = Ok((bundle.clone(), 0));
        if !self.fits_inside(stack) {
            return nothing;
        }
        let mut items = self.bundled(bundle).to_vec();
        let mut packed = PackedItem::pack(stack, self)?;
        let (Some(full), Some(each)) = (filled(self, &items), weight(self, &packed)) else {
            return nothing;
        };
        // The free part divided by the weight of one item.
        let free = full.parts.saturating_sub(full.of);
        let most = u128::from(free) * u128::from(each.parts)
            / (u128::from(full.parts) * u128::from(each.of)).max(1);
        let amount = most.min(u128::from(stack.count())) as u8;
        if amount == 0 {
            return nothing;
        }
        packed.count = amount;
        let single = self.effective_max_stack(stack)? == 1;
        let same = |item: &PackedItem| {
            !single
                && item.item == packed.item
                && item.added == packed.added
                && item.removed == packed.removed
        };
        if let Some(index) = items.iter().position(same) {
            packed.count = packed.count.saturating_add(items.remove(index).count);
        }
        items.insert(0, packed);
        Ok((self.refilled(bundle, items)?, amount))
    }

    /// Takes the chosen stack out of the bundle, or the newest one.
    pub fn bundle_take(
        &self,
        bundle: &ItemStack,
        chosen: usize,
    ) -> Result<Option<(ItemStack, ItemStack)>, ItemError> {
        let mut items = self.bundled(bundle).to_vec();
        if items.is_empty() {
            return Ok(None);
        }
        let index = if chosen < items.len() { chosen } else { 0 };
        let taken = items.remove(index).unpack(self)?;
        Ok(Some((self.refilled(bundle, items)?, taken)))
    }
}

fn inserted(amount: u8) -> Rustle {
    if amount == 0 {
        Rustle::InsertFail
    } else {
        Rustle::Insert
    }
}

impl PlayerInventory {
    pub fn take_rustle(&mut self) -> Option<Rustle> {
        self.rustle.take()
    }

    /// Takes one stack out of the bundle in a hand.
    pub fn empty_bundle(
        &mut self,
        catalog: &ItemCatalog,
        hand: crate::Hand,
        policy: InventoryPolicy,
    ) -> Result<Option<InventoryEffects>, InventoryError> {
        if !policy.can_interact {
            return Err(InventoryError::InteractionDenied);
        }
        let slot = match hand {
            crate::Hand::Main => 36 + usize::from(self.selected),
            crate::Hand::Off => 45,
        };
        let Some((bundle, taken)) = self.slots[slot]
            .as_ref()
            .map(|stack| catalog.bundle_take(stack, usize::MAX))
            .transpose()?
            .flatten()
        else {
            return Ok(None);
        };
        let mut next = self.clone();
        next.slots[slot] = Some(bundle);
        Ok(Some(self.commit(next, vec![taken])))
    }

    /// The item of a bundle that the player scrolled to. It may be chosen by a
    /// menu slot, and the same choice again takes it back.
    pub fn choose_from_bundle(&mut self, slot: i32, item: i32) {
        let choice = usize::try_from(slot).ok().zip(usize::try_from(item).ok());
        self.chosen = choice.filter(|choice| self.chosen != Some(*choice));
    }

    /// A click with a bundle or on one. Tells whether it was one of these.
    pub(super) fn bundle_click(
        &mut self,
        catalog: &ItemCatalog,
        index: usize,
        button: i8,
        access: SlotAccess,
    ) -> Result<bool, InventoryError> {
        let chosen = self.chosen.take().filter(|(slot, _)| *slot == index);
        let chosen = chosen.map_or(0, |(_, item)| item);
        if let Some(bundle) = self.cursor.clone().filter(|stack| catalog.is_bundle(stack)) {
            match (&self.slots[index], button) {
                (Some(stack), 0) => {
                    let (bundle, amount) = catalog.bundle_insert(&bundle, stack)?;
                    self.slots[index] = quantity(stack, stack.count() - amount)?;
                    self.cursor = Some(bundle);
                    self.rustle = Some(inserted(amount));
                    return Ok(true);
                }
                (None, 1) => {
                    if let Some((mut bundle, taken)) = catalog.bundle_take(&bundle, usize::MAX)? {
                        let put = slot_limit(catalog, access, index, &taken)?.min(taken.count());
                        self.slots[index] = quantity(&taken, put)?;
                        if let Some(rest) = quantity(&taken, taken.count() - put)? {
                            bundle = catalog.bundle_insert(&bundle, &rest)?.0;
                        } else {
                            self.rustle = Some(Rustle::RemoveOne);
                        }
                        self.cursor = Some(bundle);
                    }
                    return Ok(true);
                }
                _ => {}
            }
        }
        let Some(bundle) = self.slots[index]
            .clone()
            .filter(|stack| stack.count() == 1 && catalog.is_bundle(stack))
        else {
            return Ok(false);
        };
        match (&self.cursor, button) {
            (Some(stack), 0) => {
                let (bundle, amount) = catalog.bundle_insert(&bundle, stack)?;
                self.cursor = quantity(stack, stack.count() - amount)?;
                self.slots[index] = Some(bundle);
                self.rustle = Some(inserted(amount));
                Ok(true)
            }
            (None, 1) => {
                if let Some((bundle, taken)) = catalog.bundle_take(&bundle, chosen)? {
                    self.slots[index] = Some(bundle);
                    self.cursor = Some(taken);
                    self.rustle = Some(Rustle::RemoveOne);
                }
                Ok(true)
            }
            _ => Ok(false),
        }
    }
}
