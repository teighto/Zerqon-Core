//! Ordered registry for the item wire codec and server-side anvil rules.
//! Persistent stacks keep names, so changing the order of custom entries is safe.
use crate::{
    ItemCatalog, ItemError, ItemId,
    catalog::{read_bounded, valid_identifier},
};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::{
    collections::{HashMap, HashSet},
    path::Path,
};

/// 1024 entries still fit a 16 KiB component with 3-byte registry IDs and 2-byte levels.
pub const MAX_ENCHANTMENTS: usize = 1024;

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(default, rename_all = "kebab-case", deny_unknown_fields)]
pub struct AnvilSettings {
    pub remove_too_expensive_limit: bool,
    pub max_repair_cost: i32,
    pub prior_work_penalty: bool,
    pub allow_custom_enchantments: bool,
    pub max_enchantment_level: i32,
    pub max_enchantments_per_item: i32,
    pub allow_incompatible_enchantments: bool,
    pub preserve_custom_data: bool,
    pub custom_enchantments: Vec<CustomEnchantment>,
}

impl Default for AnvilSettings {
    fn default() -> Self {
        Self {
            remove_too_expensive_limit: true,
            max_repair_cost: -1,
            prior_work_penalty: false,
            allow_custom_enchantments: true,
            max_enchantment_level: -1,
            max_enchantments_per_item: -1,
            allow_incompatible_enchantments: false,
            preserve_custom_data: true,
            custom_enchantments: vec![],
        }
    }
}

impl AnvilSettings {
    pub fn validate(&self) -> Result<(), ItemError> {
        self.validate_limits()?;
        validate_custom(&self.custom_enchantments)
    }

    pub(crate) fn validate_limits(&self) -> Result<(), ItemError> {
        if self.max_repair_cost < -1 {
            return Err(ItemError::Invalid(
                "max-repair-cost must be -1 or nonnegative",
            ));
        }
        if !(-1..=255).contains(&self.max_enchantment_level) {
            return Err(ItemError::Invalid(
                "max-enchantment-level must be -1 or 0..255",
            ));
        }
        if !(-1..=MAX_ENCHANTMENTS as i32).contains(&self.max_enchantments_per_item) {
            return Err(ItemError::Invalid(
                "max-enchantments-per-item must be -1 or 0..1024",
            ));
        }
        Ok(())
    }
}

fn one() -> u16 {
    1
}
fn max_level() -> u8 {
    u8::MAX
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "kebab-case", deny_unknown_fields)]
pub struct CustomEnchantment {
    pub id: String,
    #[serde(default)]
    pub description: Option<String>,
    #[serde(default = "one")]
    pub anvil_cost: u16,
    #[serde(default = "max_level")]
    pub max_level: u8,
    pub supported_items: Vec<String>,
    #[serde(default)]
    pub incompatible: Vec<String>,
}

impl CustomEnchantment {
    fn validate(&self) -> Result<(), ItemError> {
        if !valid_identifier(&self.id) || self.id.starts_with("minecraft:") {
            return Err(ItemError::Invalid(
                "custom enchantment requires a non-minecraft namespace",
            ));
        }
        if self.description.as_ref().is_some_and(|s| {
            s.trim().is_empty() || s.len() > 512 || s.chars().any(char::is_control)
        }) {
            return Err(ItemError::Invalid("invalid custom enchantment description"));
        }
        if self.anvil_cost == 0 || self.max_level == 0 {
            return Err(ItemError::Invalid(
                "anvil-cost and max-level must be positive",
            ));
        }
        if self.supported_items.is_empty()
            || self.supported_items.len() > 1024
            || self.incompatible.len() > MAX_ENCHANTMENTS
            || self
                .supported_items
                .iter()
                .chain(&self.incompatible)
                .any(|s| !valid_identifier(s))
            || self.incompatible.contains(&self.id)
        {
            return Err(ItemError::Invalid(
                "invalid custom enchantment supported-items or incompatible list",
            ));
        }
        Ok(())
    }

    /// Unnamed registry-entry NBT, after the optional-data flag. The effect list
    /// stays empty: any gameplay effects are provided separately by plugins.
    pub fn write_network_nbt(&self, out: &mut Vec<u8>) -> Result<(), ItemError> {
        self.validate()?;
        fn header(tag: u8, key: &str, out: &mut Vec<u8>) {
            out.push(tag);
            out.extend_from_slice(&(key.len() as u16).to_be_bytes());
            out.extend_from_slice(key.as_bytes());
        }
        fn int(key: &str, value: i32, out: &mut Vec<u8>) {
            header(3, key, out);
            out.extend_from_slice(&value.to_be_bytes());
        }
        fn list(key: &str, values: &[String], out: &mut Vec<u8>) {
            header(9, key, out);
            out.push(8);
            out.extend_from_slice(&(values.len() as i32).to_be_bytes());
            for value in values {
                out.extend_from_slice(&(value.len() as u16).to_be_bytes());
                out.extend_from_slice(value.as_bytes());
            }
        }
        out.push(10);
        header(8, "description", out);
        crate::wire::write_utf(self.description.as_deref().unwrap_or(&self.id), out)?;
        list("supported_items", &self.supported_items, out);
        if !self.incompatible.is_empty() {
            list("exclusive_set", &self.incompatible, out);
        }
        int("weight", 1, out);
        int("max_level", i32::from(self.max_level), out);
        for (key, base) in [("min_cost", 1), ("max_cost", 51)] {
            header(10, key, out);
            int("base", base, out);
            int("per_level_above_first", 0, out);
            out.push(0);
        }
        int("anvil_cost", i32::from(self.anvil_cost), out);
        list("slots", &["any".into()], out);
        header(10, "effects", out);
        out.extend_from_slice(&[0, 0]);
        Ok(())
    }
}

fn validate_custom(custom: &[CustomEnchantment]) -> Result<(), ItemError> {
    if custom.len() > MAX_ENCHANTMENTS {
        return Err(ItemError::Limit("custom enchantment count"));
    }
    let mut ids = HashSet::new();
    let mut packet = Vec::new();
    for def in custom {
        if !ids.insert(&def.id) {
            return Err(ItemError::Invalid(
                "duplicate custom enchantment identifier",
            ));
        }
        def.write_network_nbt(&mut packet)?;
        if packet.len() > 1_500_000 {
            return Err(ItemError::Limit("custom enchantment registry packet"));
        }
    }
    Ok(())
}

#[derive(Clone, Debug)]
pub(crate) struct Rule {
    pub id: u32,
    pub cost: u16,
    pub max_level: u8,
    pub supported: HashSet<ItemId>,
    pub incompatible: HashSet<u32>,
    pub custom: bool,
}

#[derive(Clone, Debug, Default)]
pub(crate) struct EnchantmentRegistry {
    pub names: Vec<String>,
    pub rules: HashMap<String, Rule>,
    pub repairs: HashMap<ItemId, HashSet<ItemId>>,
    pub min_cost: HashMap<String, (u32, u32)>,
    pub table: Vec<crate::enchanting::TableRule>,
    /// Also those that only loot and trades give.
    pub all: Vec<crate::enchanting::TableRule>,
}

impl ItemCatalog {
    /// Apply /enchant to the selected stack with the registry's level,
    /// item and mutual-exclusion rules. Never remove unrelated components.
    pub fn enchant_held(
        &self,
        stack: &crate::ItemStack,
        name: &str,
        level: u8,
    ) -> Result<crate::ItemStack, crate::ItemError> {
        use crate::{ComponentValue, ItemError, ItemStack, ValidatedPatch};
        let rule = self
            .enchantments
            .rules
            .get(name)
            .ok_or(ItemError::Invalid("unknown enchantment"))?;
        if level == 0 || level > rule.max_level {
            return Err(ItemError::Invalid("invalid enchantment level"));
        }
        if !rule.supported.contains(&stack.item()) {
            return Err(ItemError::Invalid(
                "this item cannot receive the enchantment",
            ));
        }
        let id = self
            .component_id("minecraft:enchantments")
            .ok_or(ItemError::Invalid("missing enchantments component"))?;
        let mut values = crate::anvil::levels(self, stack, false)
            .cloned()
            .unwrap_or_default();
        for key in values.keys().filter(|key| key.as_str() != name) {
            let other = self
                .enchantments
                .rules
                .get(key)
                .ok_or(ItemError::Invalid("unknown existing enchantment"))?;
            if other.incompatible.contains(&rule.id) || rule.incompatible.contains(&other.id) {
                return Err(ItemError::Invalid("incompatible enchantments"));
            }
        }
        values.insert(name.to_owned(), level);
        let mut added = stack.patch().added().clone();
        let mut removed = stack.patch().removed().clone();
        removed.remove(&id);
        added.insert(id, ComponentValue::Enchantments(values));
        let updated = ItemStack::new(
            stack.item(),
            stack.count(),
            ValidatedPatch::new(added, removed, self)?,
        )?;
        self.validate_stack(&updated)?;
        Ok(updated)
    }

    /// Items with the curse of vanishing are destroyed instead of dropped.
    pub fn vanishes_on_death(&self, stack: &crate::ItemStack) -> bool {
        crate::anvil::levels(self, stack, false)
            .is_some_and(|levels| levels.contains_key("minecraft:vanishing_curse"))
    }
    pub fn enchantment_id(&self, name: &str) -> Option<u32> {
        self.enchantments.rules.get(name).map(|rule| rule.id)
    }

    pub fn enchantment_key(&self, id: u32) -> Option<&str> {
        self.enchantments.names.get(id as usize).map(String::as_str)
    }

    /// Append in the exact order used by configuration packets, after builtins.
    /// No registry entries are committed if any identifier fails validation.
    pub fn register_custom_enchantments(
        &mut self,
        custom: &[CustomEnchantment],
    ) -> Result<(), ItemError> {
        validate_custom(custom)?;
        let base = self.enchantments.names.len();
        if base + custom.len() > 65_536 {
            return Err(ItemError::Limit("enchantment registry size"));
        }
        let mut ids = HashMap::new();
        for (i, def) in custom.iter().enumerate() {
            if self.enchantment_id(&def.id).is_some() {
                return Err(ItemError::Invalid(
                    "duplicate enchantment registry identifier",
                ));
            }
            ids.insert(def.id.as_str(), (base + i) as u32);
        }
        let mut pending = Vec::with_capacity(custom.len());
        for def in custom {
            let supported = def
                .supported_items
                .iter()
                .map(|name| {
                    self.item_id(name).ok_or(ItemError::Invalid(
                        "unknown custom enchantment supported item",
                    ))
                })
                .collect::<Result<_, _>>()?;
            let incompatible = def
                .incompatible
                .iter()
                .map(|name| {
                    self.enchantment_id(name)
                        .or_else(|| ids.get(name.as_str()).copied())
                        .ok_or(ItemError::Invalid("unknown incompatible enchantment"))
                })
                .collect::<Result<_, _>>()?;
            pending.push((
                def.id.clone(),
                Rule {
                    id: (base + pending.len()) as u32,
                    cost: def.anvil_cost,
                    max_level: def.max_level,
                    supported,
                    incompatible,
                    custom: true,
                },
            ));
        }
        for (key, rule) in pending {
            self.enchantments.names.push(key.clone());
            self.enchantments.rules.insert(key, rule);
        }
        Ok(())
    }
}

#[derive(Deserialize)]
struct RegistryFile {
    registries: Vec<Registry>,
}
#[derive(Deserialize)]
struct Registry {
    name: String,
    #[serde(default)]
    entries: Vec<Entry>,
    #[serde(default)]
    tags: Vec<Tag>,
}
#[derive(Deserialize)]
struct Tag {
    name: String,
    ids: Vec<u32>,
}
#[derive(Deserialize)]
struct Entry {
    id: String,
    data: Value,
}
#[derive(Deserialize)]
struct Definition {
    anvil_cost: u16,
    max_level: u8,
    supported_items: Value,
    exclusive_set: Option<Value>,
}

type Tags = HashMap<String, Vec<u32>>;

fn resolve(
    value: &Value,
    tags: &Tags,
    lookup: impl Fn(&str) -> Option<u32>,
) -> Result<HashSet<u32>, ItemError> {
    let parse = |v: &Value| {
        v.as_str()
            .and_then(&lookup)
            .ok_or(ItemError::Invalid("unknown enchantment or item reference"))
    };
    if let Some(key) = value.as_str().and_then(|name| name.strip_prefix('#')) {
        let ids = tags
            .get(key)
            .ok_or(ItemError::Invalid("unknown anvil item or enchantment tag"))?;
        Ok(ids.iter().copied().collect())
    } else if let Some(list) = value.as_array() {
        list.iter().map(parse).collect()
    } else {
        Ok([parse(value)?].into())
    }
}

impl EnchantmentRegistry {
    pub fn load(
        dir: &Path,
        catalog: &ItemCatalog,
        repairs: Vec<(ItemId, Value)>,
    ) -> Result<Self, ItemError> {
        let read = |name: &str| -> Result<RegistryFile, ItemError> {
            let bytes = read_bounded(&dir.join(name), 8 * 1024 * 1024)?;
            Ok(serde_json::from_slice(&bytes)?)
        };
        let entries = read("registries-sync.json")?
            .registries
            .into_iter()
            .find(|r| r.name == "minecraft:enchantment")
            .ok_or(ItemError::Invalid("missing enchantment registry"))?
            .entries;
        if entries.len() > 65_536 {
            return Err(ItemError::Limit("enchantment registry size"));
        }
        let mut ids = HashMap::new();
        let mut registry = Self::default();
        for (i, entry) in entries.iter().enumerate() {
            if !valid_identifier(&entry.id) || ids.insert(entry.id.as_str(), i as u32).is_some() {
                return Err(ItemError::Invalid(
                    "invalid or duplicate enchantment identifier",
                ));
            }
            registry.names.push(entry.id.clone());
        }
        let mut item_tags = Tags::new();
        let mut enchantment_tags = Tags::new();
        for r in read("tags-sync.json")?.registries {
            let tags = match r.name.as_str() {
                "minecraft:item" => &mut item_tags,
                "minecraft:enchantment" => &mut enchantment_tags,
                _ => continue,
            };
            for tag in r.tags {
                if tags.insert(tag.name, tag.ids).is_some() {
                    return Err(ItemError::Invalid("duplicate anvil registry tag"));
                }
            }
        }
        let items = |value: &Value| -> Result<HashSet<ItemId>, ItemError> {
            let group = resolve(value, &item_tags, |name| {
                catalog.item_id(name).map(|id| id.0)
            })?;
            group
                .into_iter()
                .map(|n| catalog.item(ItemId(n)).map(|d| d.id))
                .collect()
        };
        for (id, mats) in repairs {
            registry.repairs.insert(id, items(&mats)?);
        }
        for (i, entry) in entries.iter().enumerate() {
            let def: Definition = serde_json::from_value(entry.data.clone())?;
            if let Some(price) = entry.data.get("min_cost") {
                let part = |key: &str| {
                    price[key]
                        .as_u64()
                        .and_then(|n| u16::try_from(n).ok())
                        .map(u32::from)
                        .ok_or(ItemError::Invalid("invalid enchantment cost"))
                };
                registry.min_cost.insert(
                    entry.id.clone(),
                    (part("base")?, part("per_level_above_first")?),
                );
            }
            if def.max_level == 0 {
                return Err(ItemError::Invalid("invalid enchantment max_level"));
            }
            let incompatible = def
                .exclusive_set
                .map(|v| resolve(&v, &enchantment_tags, |key| ids.get(key).copied()))
                .transpose()?
                .unwrap_or_default();
            if incompatible.iter().any(|id| *id as usize >= entries.len()) {
                return Err(ItemError::Invalid("unknown exclusive enchantment"));
            }
            registry.rules.insert(
                entry.id.clone(),
                Rule {
                    id: i as u32,
                    cost: def.anvil_cost,
                    max_level: def.max_level,
                    supported: items(&def.supported_items)?,
                    incompatible,
                    custom: !entry.id.starts_with("minecraft:"),
                },
            );
        }
        let number = |value: &Value| {
            value
                .as_u64()
                .and_then(|v| u16::try_from(v).ok())
                .map(u32::from)
                .ok_or(ItemError::Invalid("invalid enchanting table rule"))
        };
        for entry in &entries {
            let data = &entry.data;
            if data.get("max_cost").is_none() || !registry.min_cost.contains_key(&entry.id) {
                continue;
            }
            let primary = data
                .get("primary_items")
                .unwrap_or(&data["supported_items"]);
            registry.all.push(crate::enchanting::TableRule {
                key: entry.id.clone(),
                weight: number(&data["weight"])?,
                primary: items(primary)?,
                max_cost: (
                    number(&data["max_cost"]["base"])?,
                    number(&data["max_cost"]["per_level_above_first"])?,
                ),
            });
        }
        if let Some(table) = enchantment_tags.get("minecraft:in_enchanting_table") {
            if table.len() > 1024 {
                return Err(ItemError::Limit("enchanting table rules"));
            }
            for &id in table {
                let entry = entries
                    .get(id as usize)
                    .ok_or(ItemError::Invalid("unknown table enchantment"))?;
                let rule = registry.all.iter().find(|rule| rule.key == entry.id);
                let rule = rule.ok_or(ItemError::Invalid("missing enchanting cost"))?;
                registry.table.push(rule.clone());
            }
        }
        Ok(registry)
    }
}
