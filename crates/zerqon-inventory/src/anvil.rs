//! Derive a preview without mutating inventory. Only click_anvil transfers
//! ownership, after checking the exact inputs, revision and level budget.
use crate::{
    AnvilSettings, ComponentValue, ItemCatalog, ItemError, ItemStack, MAX_ENCHANTMENTS, Slot,
    ValidatedPatch,
};
use std::collections::{BTreeMap, HashSet};

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AnvilOffer {
    pub output: ItemStack,
    pub cost: u32,
    pub(crate) inputs: [Slot; 2],
    pub(crate) creative: bool,
    pub(crate) consumed: u8,
}

impl AnvilOffer {
    /// Above 39, the player also needs a server message showing the true price.
    pub fn display_cost(&self) -> i16 {
        self.cost.clamp(1, 39) as i16
    }

    /// Only for the outgoing virtual slot. The price line must never enter
    /// the item transferred to the player, stored on disk or sent to plugins.
    pub fn client_preview(&self, catalog: &ItemCatalog) -> Result<ItemStack, ItemError> {
        if self.creative || self.cost < 40 || catalog.component_id("minecraft:lore").is_none() {
            return Ok(self.output.clone());
        }
        let mut lines = vec![format!("Anvil cost: {} levels", self.cost)];
        if let Some(lore) = catalog.effective_component(&self.output, "minecraft:lore")? {
            // Never replace an inherited rich-text line we cannot re-encode.
            let Some(original) = lore.as_array().filter(|v| v.len() < crate::MAX_LORE_LINES) else {
                return Ok(self.output.clone());
            };
            for line in original {
                let Some(plain) = line.as_str() else {
                    return Ok(self.output.clone());
                };
                lines.push(plain.to_owned());
            }
        }
        if !crate::wire::lore_fits(&lines) {
            return Ok(self.output.clone());
        }
        let mut patch = self.output.patch().clone();
        set(catalog, &mut patch, ComponentValue::Lore(lines))?;
        let preview = ItemStack::new(self.output.item(), self.output.count(), patch)?;
        catalog.validate_stack(&preview)?;
        Ok(preview)
    }
}

pub(crate) fn component<'a>(
    c: &ItemCatalog,
    stack: &'a ItemStack,
    key: &str,
) -> Option<&'a ComponentValue> {
    stack.patch().added().get(&c.component_id(key)?)
}

pub(crate) fn set(
    c: &ItemCatalog,
    patch: &mut ValidatedPatch,
    value: ComponentValue,
) -> Result<(), ItemError> {
    let id = c
        .component_id(value.key())
        .ok_or(ItemError::Invalid("missing item component"))?;
    patch.removed.remove(&id);
    patch.added.insert(id, value);
    Ok(())
}

pub(crate) fn damage(c: &ItemCatalog, stack: &ItemStack) -> u32 {
    match component(c, stack, "minecraft:damage") {
        Some(ComponentValue::Damage(value)) => *value,
        _ => 0,
    }
}

pub(crate) fn max_damage(c: &ItemCatalog, stack: &ItemStack) -> Result<Option<u32>, ItemError> {
    if let Some(id) = c.component_id("minecraft:max_damage") {
        if stack.patch().removed().contains(&id) {
            return Ok(None);
        }
        if let Some(ComponentValue::MaxDamage(value)) = stack.patch().added().get(&id) {
            return Ok(Some(*value));
        }
    }
    Ok(c.item(stack.item())?.max_damage)
}

fn repair_cost(c: &ItemCatalog, stack: &ItemStack) -> u32 {
    match component(c, stack, "minecraft:repair_cost") {
        Some(ComponentValue::RepairCost(value)) => *value,
        _ => 0,
    }
}

pub(crate) fn levels<'a>(
    c: &ItemCatalog,
    stack: &'a ItemStack,
    book: bool,
) -> Option<&'a BTreeMap<String, u8>> {
    let key = if book {
        "minecraft:stored_enchantments"
    } else {
        "minecraft:enchantments"
    };
    match component(c, stack, key)? {
        ComponentValue::StoredEnchantments(values) | ComponentValue::Enchantments(values) => {
            Some(values)
        }
        _ => None,
    }
}

fn merge_enchantments(
    c: &ItemCatalog,
    left: &ItemStack,
    right: &ItemStack,
    patch: &mut ValidatedPatch,
    settings: &AnvilSettings,
    creative: bool,
) -> Result<Option<u32>, ItemError> {
    let left_book = c.item(left.item())?.key == "minecraft:enchanted_book";
    let right_book = c.item(right.item())?.key == "minecraft:enchanted_book";
    let Some(incoming) = levels(c, right, right_book).filter(|map| !map.is_empty()) else {
        return Ok(if right_book { None } else { Some(0) });
    };
    if left.count() != 1 {
        return Ok(None);
    }
    let mut result = levels(c, left, left_book).cloned().unwrap_or_default();
    let rule = |key: &str| {
        c.enchantments
            .rules
            .get(key)
            .ok_or(ItemError::Invalid("unregistered enchantment"))
    };
    let mut present = HashSet::new();
    let mut blocked = HashSet::new();
    for key in result.keys() {
        let def = rule(key)?;
        present.insert(def.id);
        blocked.extend(def.incompatible.iter().copied().filter(|id| *id != def.id));
    }
    let mut cost = 0u32;
    let mut changed = false;
    let mut compatible = false;
    for (name, &level) in incoming {
        let def = rule(name)?;
        if def.custom && !settings.allow_custom_enchantments {
            return Ok(None);
        }
        let conflict = !settings.allow_incompatible_enchantments
            && (blocked.contains(&def.id)
                || def
                    .incompatible
                    .iter()
                    .any(|id| *id != def.id && present.contains(id)));
        if conflict {
            cost = cost.saturating_add(1);
            continue;
        }
        if !left_book && !creative && !def.supported.contains(&left.item()) {
            continue;
        }
        compatible = true;
        let current = result.get(name).copied().unwrap_or(0);
        let mut next = if current == level {
            level.saturating_add(1)
        } else {
            current.max(level)
        };
        next = next.min(def.max_level);
        if settings.max_enchantment_level >= 0 {
            next = next.min(settings.max_enchantment_level as u8)
        }
        if next <= current {
            continue;
        }
        let price = if right_book {
            (def.cost / 2).max(1)
        } else {
            def.cost.max(1)
        };
        cost = cost.saturating_add(u32::from(price) * u32::from(next));
        changed = true;
        result.insert(name.clone(), next);
        present.insert(def.id);
        blocked.extend(def.incompatible.iter().copied().filter(|id| *id != def.id));
    }
    if !changed {
        // A lower or maxed matching enchantment is still a valid durability
        // donor. A book alone would consume an item without improving it.
        return Ok((compatible && !right_book).then_some(0));
    }
    if result.len() > MAX_ENCHANTMENTS
        || (settings.max_enchantments_per_item >= 0
            && result.len() > settings.max_enchantments_per_item as usize)
    {
        return Ok(None);
    }
    set(
        c,
        patch,
        if left_book {
            ComponentValue::StoredEnchantments(result)
        } else {
            ComponentValue::Enchantments(result)
        },
    )?;
    Ok(Some(cost))
}

/// None as a name preserves the existing name. A blank string clears a custom name.
/// Invalid recipes have no preview. Invalid data fails before either input changes.
pub fn prepare_anvil(
    catalog: &ItemCatalog,
    inputs: &[Slot],
    rename: Option<&str>,
    settings: &AnvilSettings,
    creative: bool,
) -> Result<Option<AnvilOffer>, ItemError> {
    settings.validate_limits()?;
    let [base, donor] = inputs else {
        return Err(ItemError::Invalid("expected two anvil inputs"));
    };
    let Some(left) = base else { return Ok(None) };
    catalog.validate_stack(left)?;
    let mut patch = left.patch().clone();
    let mut work = 0u32;
    let mut consumed = 0;
    let prior = repair_cost(catalog, left);
    let mut donor_prior = 0;
    if let Some(right) = donor {
        catalog.validate_stack(right)?;
        donor_prior = repair_cost(catalog, right);
        let maximum = max_damage(catalog, left)?;
        let damaged = damage(catalog, left);
        if let Some(maximum) = maximum
            && catalog
                .enchantments
                .repairs
                .get(&left.item())
                .is_some_and(|m| m.contains(&right.item()))
        {
            let per_piece = (maximum / 4).max(1);
            if damaged == 0 || damaged > maximum {
                return Ok(None);
            }
            let pieces = damaged.div_ceil(per_piece).min(u32::from(right.count()));
            consumed = pieces as u8;
            set(
                catalog,
                &mut patch,
                ComponentValue::Damage(damaged.saturating_sub(per_piece.saturating_mul(pieces))),
            )?;
            work = pieces;
        } else {
            if catalog.item(right.item())?.key != "minecraft:enchanted_book" {
                if left.item() != right.item() {
                    return Ok(None);
                }
                let Some(maximum) = maximum else {
                    return Ok(None);
                };
                let Some(donor_max) = max_damage(catalog, right)? else {
                    return Ok(None);
                };
                let durability = donor_max.saturating_sub(damage(catalog, right));
                let bonus = (u64::from(maximum) * 12 / 100) as u32;
                let remaining = damaged.saturating_sub(durability.saturating_add(bonus));
                if remaining < damaged && damaged <= maximum {
                    set(catalog, &mut patch, ComponentValue::Damage(remaining))?;
                    work = 2;
                }
            }
            let Some(price) =
                merge_enchantments(catalog, left, right, &mut patch, settings, creative)?
            else {
                return Ok(None);
            };
            work = work.saturating_add(price);
            consumed = 1;
        }
        if work == 0 {
            return Ok(None);
        }
    }
    let mut rename_cost = 0;
    if let Some(name) = rename {
        if name.encode_utf16().count() > 50 || name.chars().any(|c| c == '§' || c.is_control()) {
            return Ok(None);
        }
        let existing = component(catalog, left, "minecraft:custom_name");
        if name.trim().is_empty() {
            if existing.is_some()
                && let Some(id) = catalog.component_id("minecraft:custom_name")
            {
                patch.added.remove(&id);
                rename_cost = 1;
            }
        } else if !matches!(existing, Some(ComponentValue::CustomName(old)) if old==name) {
            set(
                catalog,
                &mut patch,
                ComponentValue::CustomName(name.to_owned()),
            )?;
            rename_cost = 1;
        }
    }
    if work == 0 && rename_cost == 0 {
        return Ok(None);
    }
    let mut cost = work.saturating_add(rename_cost);
    if settings.prior_work_penalty {
        cost = cost.saturating_add(prior).saturating_add(donor_prior);
        if work != 0 {
            let next = prior
                .max(donor_prior)
                .saturating_mul(2)
                .saturating_add(1)
                .min(i32::MAX as u32);
            set(catalog, &mut patch, ComponentValue::RepairCost(next))?;
        } else if !settings.remove_too_expensive_limit {
            cost = cost.min(39);
        }
    }
    if !creative
        && ((!settings.remove_too_expensive_limit && cost >= 40)
            || (settings.max_repair_cost >= 0 && cost > settings.max_repair_cost as u32))
    {
        return Ok(None);
    }
    if !settings.preserve_custom_data
        && let Some(id) = catalog.component_id("minecraft:custom_data")
    {
        patch.added.remove(&id);
    }
    let output = ItemStack::new(left.item(), left.count(), patch)?;
    catalog.validate_stack(&output)?;
    Ok(Some(AnvilOffer {
        output,
        cost,
        inputs: [base.clone(), donor.clone()],
        creative,
        consumed,
    }))
}
