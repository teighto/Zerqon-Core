//! Server-owned recipes for player-input menus. The result is a pure
//! projection of the real input stacks and never belongs to the menu.
use crate::{
    ArmorTrim, BannerLayer, ComponentValue, ItemCatalog, ItemError, ItemId, ItemStack, Slot,
    anvil::{component, damage, levels, max_damage, set},
};
use serde_json::Value;
use std::collections::{BTreeMap, BTreeSet};
use zerqon_protocol::codec::{put_string, put_varint};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Workstation {
    Enchanting,
    Smithing,
    Grindstone,
    Loom,
    Beacon,
    /// A villager, not a block.
    Merchant,
}

impl Workstation {
    pub fn from_block(key: &str) -> Option<Self> {
        match key {
            "minecraft:enchanting_table" => Some(Self::Enchanting),
            "minecraft:smithing_table" => Some(Self::Smithing),
            "minecraft:grindstone" => Some(Self::Grindstone),
            "minecraft:loom" => Some(Self::Loom),
            "minecraft:beacon" => Some(Self::Beacon),
            _ => None,
        }
    }
    pub fn block(self) -> &'static str {
        match self {
            Self::Enchanting => "minecraft:enchanting_table",
            Self::Smithing => "minecraft:smithing_table",
            Self::Grindstone => "minecraft:grindstone",
            Self::Loom => "minecraft:loom",
            Self::Beacon => "minecraft:beacon",
            Self::Merchant => "minecraft:merchant",
        }
    }
    pub fn inputs(self) -> usize {
        match self {
            Self::Beacon => 1,
            Self::Grindstone | Self::Enchanting | Self::Merchant => 2,
            Self::Smithing | Self::Loom => 3,
        }
    }

    pub fn has_result(self) -> bool {
        !matches!(self, Self::Enchanting | Self::Beacon)
    }

    pub(crate) fn top(self) -> usize {
        self.inputs() + usize::from(self.has_result())
    }
}

enum SmithingOutput {
    Upgrade(ItemId),
    Pattern(String),
}

struct Recipe {
    name: String,
    inputs: [BTreeSet<ItemId>; 3],
    output: SmithingOutput,
}

#[derive(Default)]
pub struct WorkstationBook {
    pub brewing: crate::BrewingBook,
    smithing: Vec<Recipe>,
    ingredients: [BTreeSet<ItemId>; 3],
    patterns: BTreeMap<String, Vec<String>>,
    power_providers: BTreeSet<i32>,
    power_transmitters: BTreeSet<i32>,
}

fn ingredient(
    c: &ItemCatalog,
    tags: &BTreeMap<String, Value>,
    value: &Value,
) -> Result<BTreeSet<ItemId>, ItemError> {
    let id = |name: &str| {
        c.item_id(name)
            .filter(|id| id.0 != 0)
            .ok_or(ItemError::Invalid("unknown smithing ingredient"))
    };
    let name = value
        .as_str()
        .ok_or(ItemError::Invalid("invalid smithing ingredient"))?;
    if let Some(tag) = name.strip_prefix('#') {
        let members = tags
            .get(tag)
            .and_then(|v| v["values"].as_array())
            .filter(|list| !list.is_empty() && list.len() <= 4096)
            .ok_or(ItemError::Invalid("missing smithing tag"))?;
        members
            .iter()
            .map(|member| {
                id(member
                    .as_str()
                    .ok_or(ItemError::Invalid("invalid smithing tag entry"))?)
            })
            .collect()
    } else {
        Ok([id(name)?].into())
    }
}

impl WorkstationBook {
    pub fn from_json(
        c: &ItemCatalog,
        recipes: &BTreeMap<String, Value>,
        tags: &BTreeMap<String, Value>,
        sync: &Value,
    ) -> Result<Self, ItemError> {
        let mut book = Self {
            brewing: crate::BrewingBook::from_json(c, recipes)?,
            ..Self::default()
        };
        for (name, recipe) in recipes {
            let output = match recipe["type"].as_str() {
                Some("minecraft:smithing_transform") => {
                    let result = &recipe["result"];
                    let item = result["id"]
                        .as_str()
                        .and_then(|name| c.item_id(name))
                        .filter(|id| {
                            id.0 != 0
                                && result.get("components").is_none()
                                && result.get("count").is_none_or(|v| v.as_u64() == Some(1))
                        })
                        .ok_or(ItemError::Invalid("unsupported smithing output"))?;
                    SmithingOutput::Upgrade(item)
                }
                Some("minecraft:smithing_trim") => {
                    let name = recipe["pattern"]
                        .as_str()
                        .ok_or(ItemError::Invalid("missing trim pattern"))?;
                    if !c
                        .decorations
                        .trim_patterns
                        .iter()
                        .any(|entry| entry == name)
                    {
                        return Err(ItemError::Invalid("unregistered trim pattern"));
                    }
                    SmithingOutput::Pattern(name.to_owned())
                }
                _ => continue,
            };
            if book.smithing.len() >= 1024 {
                return Err(ItemError::Limit("smithing recipes"));
            }
            let inputs = [
                ingredient(c, tags, &recipe["template"])?,
                ingredient(c, tags, &recipe["base"])?,
                ingredient(c, tags, &recipe["addition"])?,
            ];
            for (dest, source) in book.ingredients.iter_mut().zip(&inputs) {
                dest.extend(source);
            }
            book.smithing.push(Recipe {
                name: name.clone(),
                inputs,
                output,
            });
        }
        for registry in sync["registries"].as_array().into_iter().flatten() {
            if registry["name"] == "minecraft:block" {
                for tag in registry["tags"].as_array().into_iter().flatten() {
                    let target = match tag["name"].as_str() {
                        Some("minecraft:enchantment_power_provider") => &mut book.power_providers,
                        Some("minecraft:enchantment_power_transmitter") => {
                            &mut book.power_transmitters
                        }
                        _ => continue,
                    };
                    for id in tag["ids"]
                        .as_array()
                        .ok_or(ItemError::Invalid("invalid bookshelf tag"))?
                    {
                        let number = id
                            .as_u64()
                            .and_then(|n| i32::try_from(n).ok())
                            .ok_or(ItemError::Invalid("invalid bookshelf tag id"))?;
                        target.insert(number);
                    }
                }
            }
            if registry["name"] != "minecraft:banner_pattern" {
                continue;
            }
            for tag in registry["tags"].as_array().into_iter().flatten() {
                let name = tag["name"]
                    .as_str()
                    .ok_or(ItemError::Invalid("missing pattern tag"))?;
                let ids = tag["ids"]
                    .as_array()
                    .filter(|ids| ids.len() <= 1024)
                    .ok_or(ItemError::Invalid("invalid pattern tag"))?;
                let patterns = ids
                    .iter()
                    .map(|id| {
                        id.as_u64()
                            .and_then(|id| usize::try_from(id).ok())
                            .and_then(|index| c.decorations.banners.get(index))
                            .cloned()
                            .ok_or(ItemError::Invalid("invalid pattern index"))
                    })
                    .collect::<Result<_, _>>()?;
                if book.patterns.insert(name.to_owned(), patterns).is_some() {
                    return Err(ItemError::Invalid("duplicate pattern tag"));
                }
            }
        }
        Ok(book)
    }

    pub fn smithing_recipe_ids(&self) -> impl Iterator<Item = &str> {
        self.smithing.iter().map(|recipe| recipe.name.as_str())
    }

    pub fn provides_power(&self, id: i32) -> bool {
        self.power_providers.contains(&id)
    }

    pub fn transmits_power(&self, id: i32) -> bool {
        self.power_transmitters.contains(&id)
    }

    pub(crate) fn properties(&self, out: &mut Vec<u8>) {
        put_varint(5, out);
        for (key, items) in [
            "minecraft:smithing_template",
            "minecraft:smithing_base",
            "minecraft:smithing_addition",
        ]
        .into_iter()
        .zip(&self.ingredients)
        .chain([
            ("minecraft:brewing_input", &self.brewing.inputs),
            ("minecraft:brewing_reagent", &self.brewing.reagents),
        ]) {
            put_string(key, out);
            put_varint(items.len() as i32, out);
            for item in items {
                put_varint(item.0 as i32, out);
            }
        }
    }

    pub(crate) fn accepts(
        &self,
        c: &ItemCatalog,
        kind: Workstation,
        slot: usize,
        item: &ItemStack,
    ) -> Result<bool, ItemError> {
        Ok(match kind {
            Workstation::Enchanting => {
                let lapis = c.item(item.item())?.key == "minecraft:lapis_lazuli";
                (slot == 1) == lapis
            }
            Workstation::Beacon => matches!(
                c.item(item.item())?.key.as_str(),
                "minecraft:netherite_ingot"
                    | "minecraft:emerald"
                    | "minecraft:diamond"
                    | "minecraft:gold_ingot"
                    | "minecraft:iron_ingot"
            ),
            Workstation::Merchant => true,
            Workstation::Smithing => self.ingredients[slot].contains(&item.item()),
            Workstation::Grindstone => {
                let book = c.item(item.item())?.key == "minecraft:enchanted_book";
                (max_damage(c, item)?.is_some()
                    && c.effective_component(item, "minecraft:damage")?.is_some()
                    && c.effective_component(item, "minecraft:unbreakable")?
                        .is_none())
                    || levels(c, item, book).is_some_and(|levels| !levels.is_empty())
            }
            Workstation::Loom => match slot {
                0 => dye(&c.item(item.item())?.key, "_banner").is_some(),
                1 => dye(&c.item(item.item())?.key, "_dye").is_some(),
                2 => !self.patterns_for(c, Some(item))?.is_empty(),
                _ => false,
            },
        })
    }

    fn patterns_for(
        &self,
        c: &ItemCatalog,
        template: Option<&ItemStack>,
    ) -> Result<&[String], ItemError> {
        let tag = match template {
            None => "minecraft:no_item_required".to_owned(),
            Some(template) => {
                let value =
                    c.effective_component(template, "minecraft:provides_banner_patterns")?;
                let Some(tag) = value
                    .as_ref()
                    .and_then(|v| v.as_str())
                    .and_then(|s| s.strip_prefix('#'))
                else {
                    return Ok(&[]);
                };
                tag.to_owned()
            }
        };
        Ok(self.patterns.get(&tag).map_or(&[], Vec::as_slice))
    }
    /// The recipe for what lies in a smithing table.
    pub(crate) fn smithing_recipe(&self, slots: &[Slot]) -> Option<&str> {
        let [Some(template), Some(base), Some(addition)] = slots else {
            return None;
        };
        let fits = |row: &&Recipe| {
            let mut pairs = row.inputs.iter().zip([template, base, addition]);
            pairs.all(|(ids, item)| ids.contains(&item.item()))
        };
        self.smithing.iter().find(fits).map(|row| row.name.as_str())
    }

    pub fn loom_options(&self, c: &ItemCatalog, slots: &[Slot]) -> Result<usize, ItemError> {
        let [Some(banner), Some(_), template] = slots else {
            return Ok(0);
        };
        if matches!(component(c,banner,"minecraft:banner_patterns"),Some(ComponentValue::BannerPatterns(layers)) if layers.len()>=6)
        {
            return Ok(0);
        }
        Ok(self.patterns_for(c, template.as_ref())?.len())
    }
    pub fn preview(
        &self,
        c: &ItemCatalog,
        kind: Workstation,
        slots: &[Slot],
        selected: Option<usize>,
    ) -> Result<Slot, ItemError> {
        Ok(self.result(c, kind, slots, selected)?.map(|(item, _)| item))
    }
    pub(crate) fn result(
        &self,
        c: &ItemCatalog,
        kind: Workstation,
        slots: &[Slot],
        selected: Option<usize>,
    ) -> Result<Option<(ItemStack, u32)>, ItemError> {
        if slots.len() != kind.inputs() {
            return Err(ItemError::Invalid("wrong workstation size"));
        }
        for (index, input) in slots.iter().enumerate() {
            if let Some(stack) = input
                && !self.accepts(c, kind, index, stack)?
            {
                return Ok(None);
            }
        }
        let output = match kind {
            Workstation::Enchanting | Workstation::Beacon | Workstation::Merchant => {
                return Ok(None);
            }
            Workstation::Grindstone => return grind(c, slots),
            Workstation::Smithing => {
                let [Some(template), Some(base), Some(addition)] = slots else {
                    return Ok(None);
                };
                let Some(recipe) = self.smithing.iter().find(|row| {
                    row.inputs
                        .iter()
                        .zip([template, base, addition])
                        .all(|(ids, item)| ids.contains(&item.item()))
                }) else {
                    return Ok(None);
                };
                let mut patch = base.patch().clone();
                let result = match &recipe.output {
                    SmithingOutput::Upgrade(item) => *item,
                    SmithingOutput::Pattern(pattern) => {
                        let Some(value) =
                            c.effective_component(addition, "minecraft:provides_trim_material")?
                        else {
                            return Ok(None);
                        };
                        let Some(material) = value.as_str() else {
                            return Ok(None);
                        };
                        let trim = ComponentValue::Trim(ArmorTrim {
                            material: material.to_owned(),
                            pattern: pattern.clone(),
                        });
                        if component(c, base, "minecraft:trim") == Some(&trim) {
                            return Ok(None);
                        }
                        set(c, &mut patch, trim)?;
                        base.item()
                    }
                };
                ItemStack::new(result, 1, patch)?
            }
            Workstation::Loom => {
                let [Some(banner), Some(color), template] = slots else {
                    return Ok(None);
                };
                let options = self.loom_options(c, slots)?;
                let Some(index) = selected.filter(|&index| index < options) else {
                    return Ok(None);
                };
                let Some(pattern) = self.patterns_for(c, template.as_ref())?.get(index) else {
                    return Ok(None);
                };
                let mut layers = match component(c, banner, "minecraft:banner_patterns") {
                    Some(ComponentValue::BannerPatterns(layers)) => layers.clone(),
                    _ => Vec::new(),
                };
                let color = dye(&c.item(color.item())?.key, "_dye")
                    .ok_or(ItemError::Invalid("unknown dye"))?;
                layers.push(BannerLayer {
                    pattern: pattern.clone(),
                    color,
                });
                let mut patch = banner.patch().clone();
                set(c, &mut patch, ComponentValue::BannerPatterns(layers))?;
                ItemStack::new(banner.item(), 1, patch)?
            }
        };
        c.validate_stack(&output)?;
        Ok(Some((output, 0)))
    }
}

pub(crate) fn dye(name: &str, suffix: &str) -> Option<u8> {
    let color = name.strip_prefix("minecraft:")?.strip_suffix(suffix)?;
    crate::DYE_NAMES
        .iter()
        .position(|key| *key == color)
        .map(|index| index as u8)
}

fn grind(c: &ItemCatalog, slots: &[Slot]) -> Result<Option<(ItemStack, u32)>, ItemError> {
    let mut inputs = slots.iter().flatten();
    let Some(first) = inputs.next() else {
        return Ok(None);
    };
    if slots
        .iter()
        .flatten()
        .any(|item| item.count() != 1 || item.item() != first.item())
    {
        return Ok(None);
    }
    let book = c.item(first.item())?.key == "minecraft:enchanted_book";
    let mut patch = first.patch().clone();
    let mut count = 1;
    if let Some(second) = inputs.next() {
        if let (Some(a), Some(b)) = (max_damage(c, first)?, max_damage(c, second)?)
            && component(c, first, "minecraft:unbreakable").is_none()
        {
            let max = a.max(b);
            let life = a
                .saturating_sub(damage(c, first))
                .saturating_add(b.saturating_sub(damage(c, second)))
                .saturating_add(max / 20);
            if a != max {
                set(c, &mut patch, ComponentValue::MaxDamage(max))?;
            }
            set(
                c,
                &mut patch,
                ComponentValue::Damage(max.saturating_sub(life)),
            )?;
        } else if c.effective_max_stack(first)? >= 2 && c.same_kind(first, second)? {
            count = 2;
        } else {
            return Ok(None);
        }
    } else if levels(c, first, book).is_none_or(BTreeMap::is_empty) {
        return Ok(None);
    }
    let mut xp = 0_u32;
    let mut curses = BTreeMap::new();
    for (name, &level) in slots
        .iter()
        .flatten()
        .filter_map(|s| levels(c, s, book))
        .flatten()
    {
        if matches!(
            name.as_str(),
            "minecraft:binding_curse" | "minecraft:vanishing_curse"
        ) {
            curses.entry(name.clone()).or_insert(level);
        } else {
            let (base, scale) = c.enchantments.min_cost.get(name).copied().unwrap_or((1, 0));
            xp = xp.saturating_add(
                base.saturating_add(scale.saturating_mul(u32::from(level.saturating_sub(1)))),
            );
        }
    }
    // Every item has an empty list and a zero cost by default. The original
    // game stores no component for them.
    let mut reset = |key: &str| {
        if let Some(id) = c.component_id(key) {
            patch.added.remove(&id);
            patch.removed.remove(&id);
        }
    };
    if curses.is_empty() {
        reset("minecraft:repair_cost");
        reset(if book {
            "minecraft:stored_enchantments"
        } else {
            "minecraft:enchantments"
        });
    } else {
        let cost = (1u32 << curses.len()) - 1;
        set(c, &mut patch, ComponentValue::RepairCost(cost))?;
    }
    let item = if curses.is_empty() {
        if book {
            c.item_id("minecraft:book")
                .ok_or(ItemError::Invalid("missing book"))?
        } else {
            first.item()
        }
    } else {
        set(
            c,
            &mut patch,
            if book {
                ComponentValue::StoredEnchantments(curses)
            } else {
                ComponentValue::Enchantments(curses)
            },
        )?;
        first.item()
    };
    let output = ItemStack::new(item, count, patch)?;
    c.validate_stack(&output)?;
    Ok(Some((output, xp)))
}
