use crate::{ComponentId, ComponentValue, ItemError, ItemId, ItemStack, ValidatedPatch};
use serde::Deserialize;
use std::{
    collections::{BTreeMap, HashMap, HashSet},
    io::Read,
    path::Path,
};

#[derive(Debug, Clone)]
pub struct ItemDef {
    pub id: ItemId,
    pub key: String,
    pub max_stack: u8,
    pub max_damage: Option<u32>,
}
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum EquipSlot {
    Head,
    Chest,
    Legs,
    Feet,
}

impl EquipSlot {
    pub const fn index(self) -> usize {
        match self {
            Self::Head => 5,
            Self::Chest => 6,
            Self::Legs => 7,
            Self::Feet => 8,
        }
    }
    pub fn from_index(index: usize) -> Option<Self> {
        match index {
            5 => Some(Self::Head),
            6 => Some(Self::Chest),
            7 => Some(Self::Legs),
            8 => Some(Self::Feet),
            _ => None,
        }
    }
    fn parse(text: &str) -> Option<Self> {
        match text {
            "head" => Some(Self::Head),
            "chest" => Some(Self::Chest),
            "legs" => Some(Self::Legs),
            "feet" => Some(Self::Feet),
            _ => None,
        }
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct ArmorDef {
    pub slot: EquipSlot,
    pub defense: f32,
    pub toughness: f32,
    pub knockback_resistance: f32,
    pub wears: bool,
    pub swappable: bool,
    pub equip_sound: Option<String>,
}

fn armor_from_components(
    components: &serde_json::Map<String, serde_json::Value>,
) -> Option<ArmorDef> {
    let equippable = components.get("minecraft:equippable")?;
    let slot = EquipSlot::parse(equippable.get("slot")?.as_str()?)?;
    let slot_name = equippable.get("slot")?.as_str()?;
    let mut armor = ArmorDef {
        slot,
        defense: 0.0,
        toughness: 0.0,
        knockback_resistance: 0.0,
        wears: equippable
            .get("damage_on_hurt")
            .and_then(serde_json::Value::as_bool)
            .unwrap_or(true),
        swappable: equippable
            .get("swappable")
            .and_then(serde_json::Value::as_bool)
            .unwrap_or(true),
        equip_sound: equippable
            .get("equip_sound")
            .and_then(serde_json::Value::as_str)
            .map(str::to_owned),
    };
    for modifier in components
        .get("minecraft:attribute_modifiers")
        .and_then(serde_json::Value::as_array)
        .into_iter()
        .flatten()
    {
        let applies = modifier
            .get("slot")
            .and_then(serde_json::Value::as_str)
            .is_none_or(|slot| matches!(slot, "any" | "armor") || slot == slot_name);
        if !applies
            || modifier
                .get("operation")
                .and_then(serde_json::Value::as_str)
                != Some("add_value")
        {
            continue;
        }
        let amount = modifier
            .get("amount")
            .and_then(serde_json::Value::as_f64)
            .filter(|value| value.is_finite() && value.abs() <= 1024.0)
            .unwrap_or(0.0) as f32;
        match modifier.get("type").and_then(serde_json::Value::as_str) {
            Some("minecraft:armor") => armor.defense += amount,
            Some("minecraft:armor_toughness") => armor.toughness += amount,
            Some("minecraft:knockback_resistance") => armor.knockback_resistance += amount,
            _ => {}
        }
    }
    Some(armor)
}

#[derive(Debug, Clone)]
pub struct ComponentDef {
    pub id: ComponentId,
    pub key: String,
}
#[derive(Debug, Clone)]
pub struct ItemCatalog {
    pub(crate) enchantments: crate::enchantments::EnchantmentRegistry,
    pub(crate) decorations: crate::variants::Decorations,
    pub(crate) potion_names: HashMap<String, u8>,
    items: HashMap<ItemId, ItemDef>,
    item_names: HashMap<String, ItemId>,
    components: HashMap<ComponentId, ComponentDef>,
    component_names: HashMap<String, ComponentId>,
    armor: HashMap<ItemId, ArmorDef>,
    weapon_wear: HashMap<ItemId, u32>,
    cooking_fuel: HashSet<ItemId>,
    food: HashMap<ItemId, crate::Food>,
    defaults: HashMap<ItemId, BTreeMap<ComponentId, serde_json::Value>>,
    modifiers: HashMap<ItemId, Vec<crate::ItemModifier>>,
}
impl ItemCatalog {
    pub fn load(directory: &Path) -> Result<Self, ItemError> {
        #[derive(Deserialize)]
        struct Identity {
            version: String,
            protocol: i32,
        }
        #[derive(Deserialize)]
        struct Entry {
            protocol_id: u32,
        }
        #[derive(Deserialize)]
        struct Registry {
            entries: BTreeMap<String, Entry>,
        }
        #[derive(Deserialize)]
        struct Registries {
            #[serde(rename = "minecraft:potion", default)]
            potions: Option<Registry>,
            #[serde(rename = "minecraft:item")]
            items: Registry,
            #[serde(rename = "minecraft:data_component_type")]
            components: Registry,
        }
        #[derive(Deserialize)]
        struct Defaults {
            components: serde_json::Map<String, serde_json::Value>,
        }
        let identity: Identity =
            serde_json::from_slice(&read_bounded(&directory.join("prepared.json"), 16_384)?)?;
        if identity.version != "26.3" || identity.protocol != 777 {
            return Err(ItemError::Invalid(
                "expected Minecraft 26.3 protocol 777 item data",
            ));
        }
        let registries: Registries = serde_json::from_slice(&read_bounded(
            &directory.join("generated/reports/registries.json"),
            8 * 1024 * 1024,
        )?)?;
        if registries.items.entries.len() > 65_536 || registries.components.entries.len() > 1024 {
            return Err(ItemError::Limit("registry entries"));
        }
        let mut total_bytes = 0usize;
        let mut items = Vec::new();
        let mut armor = HashMap::new();
        let mut weapon_wear = HashMap::new();
        let mut cooking_fuel = HashSet::new();
        let mut foods = Vec::new();
        let mut item_defaults = HashMap::new();
        let mut repairs = Vec::new();
        for (key, entry) in registries.items.entries {
            if !valid_identifier(&key) {
                return Err(ItemError::Invalid("invalid item registry key"));
            }
            let (namespace, path) = key
                .split_once(':')
                .ok_or(ItemError::Invalid("item key needs namespace"))?;
            if matches!(namespace, "." | "..") {
                return Err(ItemError::Invalid("item namespace is not a directory name"));
            }
            let file = directory
                .join("generated/reports")
                .join(namespace)
                .join("components/item")
                .join(format!("{path}.json"));
            let bytes = read_bounded(&file, 1_048_576)?;
            total_bytes = total_bytes
                .checked_add(bytes.len())
                .ok_or(ItemError::Limit("item defaults bytes"))?;
            if total_bytes > 32 * 1024 * 1024 {
                return Err(ItemError::Limit("item defaults bytes"));
            }
            let defaults: Defaults = serde_json::from_slice(&bytes)?;
            let max_stack = match defaults.components.get("minecraft:max_stack_size") {
                None => 1,
                Some(value) => value
                    .as_u64()
                    .filter(|value| (1..=99).contains(value))
                    .ok_or(ItemError::Invalid("invalid default max stack size"))?
                    as u8,
            };
            let max_damage = defaults
                .components
                .get("minecraft:max_damage")
                .map(|value| {
                    value
                        .as_u64()
                        .filter(|value| (1..=i32::MAX as u64).contains(value))
                        .map(|value| value as u32)
                        .ok_or(ItemError::Invalid("invalid default max damage"))
                })
                .transpose()?;
            let id = ItemId(entry.protocol_id);
            if let Some(repairable) = defaults.components.get("minecraft:repairable") {
                repairs.push((
                    id,
                    repairable
                        .get("items")
                        .ok_or(ItemError::Invalid("invalid repair material"))?
                        .clone(),
                ));
            }
            if let Some((food, remainder)) =
                crate::food::from_components(&key, &defaults.components)?
            {
                foods.push((id, food, remainder));
            }
            if defaults.components.contains_key("minecraft:cooking_fuel") {
                cooking_fuel.insert(id);
            }
            if let Some(weapon) = defaults.components.get("minecraft:weapon") {
                let wear = weapon
                    .get("item_damage_per_attack")
                    .and_then(serde_json::Value::as_u64)
                    .unwrap_or(1)
                    .min(64) as u32;
                if wear > 0 && max_damage.is_some() {
                    weapon_wear.insert(id, wear);
                }
            }
            if let Some(definition) = armor_from_components(&defaults.components) {
                armor.insert(id, definition);
            }
            item_defaults.insert(
                id,
                defaults
                    .components
                    .into_iter()
                    // Blocks and workstations read these properties. They remain
                    // read-only and cannot be patched by a creative packet.
                    .filter(|(key, _)| {
                        supported_component(key)
                            || matches!(
                                key.as_str(),
                                "minecraft:enchantable"
                                    | "minecraft:blocks_attacks"
                                    | "minecraft:compostable"
                                    | "minecraft:jukebox_playable"
                                    | "minecraft:tool"
                                    | "minecraft:provides_banner_patterns"
                                    | "minecraft:provides_trim_material"
                            )
                    })
                    .collect::<BTreeMap<_, _>>(),
            );
            items.push(ItemDef {
                id,
                key,
                max_stack,
                max_damage,
            });
        }
        let components = registries
            .components
            .entries
            .into_iter()
            .map(|(key, entry)| ComponentDef {
                id: ComponentId(entry.protocol_id),
                key,
            })
            .collect();
        let mut catalog = Self::from_definitions(items, components)?;
        if let Some(potions) = registries.potions {
            let mut seen = HashSet::new();
            for (name, entry) in potions.entries {
                if entry.protocol_id >= 46
                    || !seen.insert(entry.protocol_id)
                    || !valid_identifier(&name)
                {
                    return Err(ItemError::Invalid("invalid potion registry"));
                }
                catalog.potion_names.insert(name, entry.protocol_id as u8);
            }
        }
        if catalog.component_id("minecraft:painting/variant").is_some()
            || catalog.component_id("minecraft:banner_patterns").is_some()
            || catalog.component_id("minecraft:trim").is_some()
        {
            catalog.decorations = crate::variants::Decorations::load(directory)?;
        }
        if catalog.component_id("minecraft:enchantments").is_some() || !repairs.is_empty() {
            catalog.enchantments =
                crate::enchantments::EnchantmentRegistry::load(directory, &catalog, repairs)?;
        }
        catalog.armor = armor;
        catalog.weapon_wear = weapon_wear;
        catalog.cooking_fuel = cooking_fuel;
        for (id, mut food, remainder) in foods {
            food.remainder = remainder
                .map(|key| {
                    catalog
                        .item_id(&key)
                        .ok_or(ItemError::Invalid("unknown food remainder"))
                })
                .transpose()?;
            catalog.food.insert(id, food);
        }
        for (item, values) in item_defaults {
            let defaults = values
                .into_iter()
                .map(|(key, value)| {
                    Ok((
                        catalog.component_id(&key).ok_or(ItemError::Invalid(
                            "default component missing from registry",
                        ))?,
                        value,
                    ))
                })
                .collect::<Result<_, ItemError>>()?;
            if let Some(modifiers) = catalog
                .component_id("minecraft:attribute_modifiers")
                .and_then(|id| BTreeMap::get(&defaults, &id))
            {
                let modifiers = Vec::deserialize(modifiers)?;
                catalog.modifiers.insert(item, modifiers);
            }
            catalog.defaults.insert(item, defaults);
        }
        Ok(catalog)
    }

    pub fn from_definitions(
        items: Vec<ItemDef>,
        components: Vec<ComponentDef>,
    ) -> Result<Self, ItemError> {
        if items.is_empty() || items.len() > 65_536 || components.len() > 1024 {
            return Err(ItemError::Limit("registry entries"));
        }
        let mut result = Self {
            enchantments: Default::default(),
            decorations: Default::default(),
            potion_names: Default::default(),
            items: HashMap::new(),
            item_names: HashMap::new(),
            components: HashMap::new(),
            component_names: HashMap::new(),
            armor: HashMap::new(),
            weapon_wear: HashMap::new(),
            cooking_fuel: HashSet::new(),
            food: HashMap::new(),
            defaults: HashMap::new(),
            modifiers: HashMap::new(),
        };
        for item in items {
            if item.id.0 > 65_535
                || !valid_identifier(&item.key)
                || !(1..=99).contains(&item.max_stack)
                || item.max_damage.is_some_and(|damage| {
                    damage == 0 || damage > i32::MAX as u32 || item.max_stack > 1
                })
            {
                return Err(ItemError::Invalid("invalid item definition"));
            }
            if result.items.contains_key(&item.id) || result.item_names.contains_key(&item.key) {
                return Err(ItemError::Invalid("duplicate item definition"));
            }
            result.item_names.insert(item.key.clone(), item.id);
            result.items.insert(item.id, item);
        }
        for component in components {
            if component.id.0 > 65_535 || !valid_identifier(&component.key) {
                return Err(ItemError::Invalid("invalid component definition"));
            }
            if result.components.contains_key(&component.id)
                || result.component_names.contains_key(&component.key)
            {
                return Err(ItemError::Invalid("duplicate component definition"));
            }
            result
                .component_names
                .insert(component.key.clone(), component.id);
            result.components.insert(component.id, component);
        }
        for item in result.items.values() {
            let mut defaults = BTreeMap::new();
            if let Some(id) = result.component_id("minecraft:max_stack_size") {
                defaults.insert(id, serde_json::json!(item.max_stack));
            }
            if let (Some(id), Some(damage)) =
                (result.component_id("minecraft:max_damage"), item.max_damage)
            {
                defaults.insert(id, serde_json::json!(damage));
            }
            result.defaults.insert(item.id, defaults);
        }
        Ok(result)
    }

    pub fn item(&self, id: ItemId) -> Result<&ItemDef, ItemError> {
        self.items.get(&id).ok_or(ItemError::UnknownItem(id.0))
    }
    pub fn item_id(&self, key: &str) -> Option<ItemId> {
        self.item_names.get(key).copied()
    }
    pub fn component(&self, id: ComponentId) -> Result<&ComponentDef, ItemError> {
        self.components
            .get(&id)
            .ok_or(ItemError::UnknownComponent(id.0))
    }
    pub fn component_id(&self, key: &str) -> Option<ComponentId> {
        self.component_names.get(key).copied()
    }
    pub fn item_count(&self) -> usize {
        self.items.len()
    }
    pub fn is_cooking_fuel(&self, item: ItemId) -> bool {
        self.cooking_fuel.contains(&item)
    }
    pub fn food(&self, item: ItemId) -> Option<&crate::Food> {
        self.food.get(&item)
    }
    pub fn component_count(&self) -> usize {
        self.components.len()
    }

    /// What a stack changes about whoever holds or wears it.
    pub fn attribute_modifiers<'a>(&'a self, stack: &'a ItemStack) -> &'a [crate::ItemModifier] {
        let own = self.component_id("minecraft:attribute_modifiers");
        if let Some(id) = own {
            if let Some(ComponentValue::AttributeModifiers(values)) = stack.patch().added.get(&id) {
                return values;
            }
            if stack.patch().removed.contains(&id) {
                return &[];
            }
        }
        self.modifiers.get(&stack.item()).map_or(&[], Vec::as_slice)
    }

    pub fn effective_component(
        &self,
        stack: &ItemStack,
        key: &str,
    ) -> Result<Option<serde_json::Value>, ItemError> {
        self.validate_stack(stack)?;
        let Some(id) = self.component_id(key) else {
            return Ok(None);
        };
        if stack.patch().removed.contains(&id) {
            return Ok(None);
        }
        Ok(stack
            .patch()
            .added
            .get(&id)
            .map(ComponentValue::to_json)
            .or_else(|| {
                self.defaults
                    .get(&stack.item())
                    .and_then(|defaults| defaults.get(&id))
                    .cloned()
            }))
    }

    pub fn validate_stack(&self, stack: &ItemStack) -> Result<(), ItemError> {
        let item = self.item(stack.item())?;
        if item.key == "minecraft:air" {
            return Err(ItemError::Invalid("nonempty air stack"));
        }
        self.validate_patch(stack.patch())?;
        let maximum = self.effective_max_stack(stack)?;
        if stack.count() > maximum {
            return Err(ItemError::Invalid("stack count exceeds effective maximum"));
        }
        let max_damage = match self.component_id("minecraft:max_damage") {
            Some(id) if stack.patch().removed.contains(&id) => None,
            Some(id) => match stack.patch().added.get(&id) {
                Some(ComponentValue::MaxDamage(value)) => Some(*value),
                _ => item.max_damage,
            },
            None => item.max_damage,
        };
        if max_damage.is_some() && maximum > 1 {
            return Err(ItemError::Invalid(
                "item cannot be damageable and stackable",
            ));
        }
        Ok(())
    }

    pub fn effective_max_stack(&self, stack: &ItemStack) -> Result<u8, ItemError> {
        let item = self.item(stack.item())?;
        match self.component_id("minecraft:max_stack_size") {
            Some(id) if stack.patch().removed.contains(&id) => Ok(1),
            Some(id) => match stack.patch().added.get(&id) {
                Some(ComponentValue::MaxStackSize(value)) => Ok(*value),
                _ => Ok(item.max_stack),
            },
            None => Ok(item.max_stack),
        }
    }

    /// Durability a landed hit costs, from the item's `minecraft:weapon` component.
    pub fn weapon_wear(&self, item: ItemId) -> Option<u32> {
        self.weapon_wear.get(&item).copied()
    }

    pub fn armor(&self, item: ItemId) -> Option<&ArmorDef> {
        self.armor.get(&item)
    }
    pub fn set_armor(&mut self, item: ItemId, armor: ArmorDef) {
        self.armor.insert(item, armor);
    }

    pub fn same_kind(&self, left: &ItemStack, right: &ItemStack) -> Result<bool, ItemError> {
        self.validate_stack(left)?;
        self.validate_stack(right)?;
        if left.item() != right.item() {
            return Ok(false);
        }
        if left.same_kind(right) {
            return Ok(true);
        }
        let ids: std::collections::BTreeSet<_> = left
            .patch()
            .added
            .keys()
            .chain(&left.patch().removed)
            .chain(right.patch().added.keys())
            .chain(&right.patch().removed)
            .copied()
            .collect();
        for id in ids {
            let value = |stack: &ItemStack| {
                if stack.patch().removed.contains(&id) {
                    None
                } else if let Some(value) = stack.patch().added.get(&id) {
                    Some(value.to_json())
                } else {
                    self.defaults
                        .get(&stack.item())
                        .and_then(|defaults| defaults.get(&id))
                        .cloned()
                }
            };
            if value(left) != value(right) {
                return Ok(false);
            }
        }
        Ok(true)
    }

    pub(crate) fn validate_patch(&self, patch: &ValidatedPatch) -> Result<(), ItemError> {
        if patch.added.len() + patch.removed.len() > self.component_count().min(256) {
            return Err(ItemError::Limit("item component count"));
        }
        for (id, value) in &patch.added {
            let definition = self.component(*id)?;
            if !supported_component(&definition.key) {
                return Err(ItemError::UnsupportedComponent(definition.key.clone()));
            }
            if definition.key != value.key() || patch.removed.contains(id) {
                return Err(ItemError::Invalid(
                    "component type mismatch or add/remove overlap",
                ));
            }
            validate_value(self, value)?;
            if let ComponentValue::Enchantments(enchantments)
            | ComponentValue::StoredEnchantments(enchantments) = value
                && enchantments
                    .keys()
                    .any(|key| self.enchantment_id(key).is_none())
            {
                return Err(ItemError::Invalid("unregistered enchantment"));
            }
        }
        for id in &patch.removed {
            let definition = self.component(*id)?;
            // No builtin item has an inherited custom data compound to remove.
            if definition.key == "minecraft:custom_data" || !supported_component(&definition.key) {
                return Err(ItemError::UnsupportedComponent(definition.key.clone()));
            }
        }
        Ok(())
    }
}

pub(crate) fn supported_component(key: &str) -> bool {
    matches!(
        key,
        "minecraft:max_stack_size"
            | "minecraft:max_damage"
            | "minecraft:damage"
            | "minecraft:repair_cost"
            | "minecraft:unbreakable"
            | "minecraft:custom_name"
            | "minecraft:lore"
            | "minecraft:item_name"
            | "minecraft:item_model"
            | "minecraft:rarity"
            | "minecraft:enchantment_glint_override"
            | "minecraft:enchantments"
            | "minecraft:stored_enchantments"
            | "minecraft:custom_data"
            | "minecraft:bucket_entity_data"
            | "minecraft:potion_contents"
            | "minecraft:charged_projectiles"
            | "minecraft:fireworks"
            | "minecraft:firework_explosion"
            | "minecraft:painting/variant"
            | "minecraft:banner_patterns"
            | "minecraft:trim"
            | "minecraft:tooltip_display"
            | "minecraft:ominous_bottle_amplifier"
            | "minecraft:suspicious_stew_effects"
            | "minecraft:block_state"
            | "minecraft:dyed_color"
            | "minecraft:custom_model_data"
            | "minecraft:profile"
            | "minecraft:written_book_content"
            | "minecraft:writable_book_content"
            | "minecraft:container"
            | "minecraft:bundle_contents"
            | "minecraft:base_color"
            | "minecraft:pot_decorations"
            | "minecraft:attribute_modifiers"
    )
}

pub(crate) fn valid_identifier(key: &str) -> bool {
    let Some((namespace, path)) = key.split_once(':') else {
        return false;
    };
    !namespace.is_empty()
        && !path.is_empty()
        && key.len() <= 256
        && namespace.bytes().all(|byte| {
            byte.is_ascii_lowercase() || byte.is_ascii_digit() || b"_.-".contains(&byte)
        })
        && path.bytes().all(|byte| {
            byte.is_ascii_lowercase() || byte.is_ascii_digit() || b"/_.-".contains(&byte)
        })
        && path.split('/').all(|part| !matches!(part, "" | "." | ".."))
}

pub(crate) fn validate_value(
    catalog: &ItemCatalog,
    value: &ComponentValue,
) -> Result<(), ItemError> {
    let valid = match value {
        ComponentValue::MaxStackSize(value) => (1..=99).contains(value),
        ComponentValue::MaxDamage(value) => (1..=i32::MAX as u32).contains(value),
        ComponentValue::Damage(value) | ComponentValue::RepairCost(value) => {
            *value <= i32::MAX as u32
        }
        ComponentValue::CustomName(value) | ComponentValue::ItemName(value) => value.len() <= 4096,
        ComponentValue::Lore(lines) => crate::wire::lore_fits(lines),
        ComponentValue::RichName(text) | ComponentValue::RichItemName(text) => {
            crate::rich::valid_text(text)
        }
        ComponentValue::RichLore(lines) => {
            lines.len() <= crate::MAX_LORE_LINES
                && lines.iter().map(String::len).sum::<usize>() <= crate::rich::MAX_COMPONENT_BYTES
                && lines.iter().all(|line| crate::rich::valid_text(line))
        }
        ComponentValue::DyedColor(color) => (0..=0xff_ffff).contains(color),
        ComponentValue::CustomModelData(value) => value.valid(),
        ComponentValue::Profile(value) => value.valid(),
        ComponentValue::WrittenBook(value) => value.valid(),
        ComponentValue::WritableBook(value) => value.valid(),
        ComponentValue::Container(slots) => crate::packed::valid_container(slots, catalog),
        ComponentValue::Bundle(items) => crate::packed::valid_bundle(items, catalog),
        ComponentValue::BaseColor(color) => *color < 16,
        ComponentValue::PotDecorations(sides) => sides.valid(catalog, 1),
        ComponentValue::AttributeModifiers(values) => {
            values.len() <= crate::MAX_MODIFIERS && values.iter().all(crate::ItemModifier::valid)
        }
        ComponentValue::ItemModel(value) => valid_identifier(value),
        ComponentValue::Rarity(value) => *value <= 3,
        ComponentValue::PotionContents(value) => value.valid(),
        ComponentValue::ChargedProjectiles(arrows) => {
            arrows.len() <= 3
                && arrows.iter().all(|arrow| match arrow {
                    crate::ArrowAmmo::Tipped(potion) => potion.valid(),
                    crate::ArrowAmmo::Rocket(rocket) => rocket.valid(),
                    _ => true,
                })
        }
        ComponentValue::Fireworks(value) => value.valid(),
        ComponentValue::FireworkExplosion(value) => value.valid(),
        ComponentValue::OminousBottleAmplifier(value) => *value <= 4,
        ComponentValue::SuspiciousStewEffects(values) => {
            values.len() <= crate::variants::MAX_EFFECTS
                && values
                    .iter()
                    .all(|effect| effect.id < 40 && effect.duration >= 0)
        }
        ComponentValue::PaintingVariant(value) => catalog.decorations.paintings.contains(value),
        ComponentValue::Trim(trim) => {
            catalog.decorations.trim_materials.contains(&trim.material)
                && catalog.decorations.trim_patterns.contains(&trim.pattern)
        }
        ComponentValue::BannerPatterns(values) => {
            values.len() <= crate::variants::MAX_LAYERS
                && values.iter().all(|layer| {
                    layer.color < 16 && catalog.decorations.banners.contains(&layer.pattern)
                })
        }
        ComponentValue::TooltipDisplay(value) => {
            let mut seen = HashSet::new();
            value.hidden_components.len() <= crate::variants::MAX_HIDDEN
                && value
                    .hidden_components
                    .iter()
                    .all(|name| seen.insert(name) && catalog.component_id(name).is_some())
        }
        ComponentValue::TranslatedItemName(value) => {
            !value.is_empty()
                && value.len() <= 256
                && value
                    .bytes()
                    .all(|c| c.is_ascii_alphanumeric() || b"_.-/".contains(&c))
        }
        ComponentValue::Unbreakable | ComponentValue::EnchantmentGlint(_) => true,
        ComponentValue::Enchantments(values) | ComponentValue::StoredEnchantments(values) => {
            values.len() <= crate::MAX_ENCHANTMENTS && values.values().all(|v| *v > 0)
        }
        ComponentValue::CustomData(bytes) | ComponentValue::BucketEntityData(bytes) => {
            crate::wire::validate_custom_data(bytes)?;
            true
        }
        ComponentValue::BlockState(values) => {
            values.len() <= 32
                && values.iter().all(|(name, value)| {
                    !name.is_empty()
                        && name.len() <= 64
                        && value.len() <= 64
                        && !value.is_empty()
                        && name.is_ascii()
                        && value.is_ascii()
                })
        }
    };
    if valid {
        Ok(())
    } else {
        Err(ItemError::Invalid(
            "component value outside supported domain",
        ))
    }
}

pub(crate) fn read_bounded(path: &Path, limit: usize) -> Result<Vec<u8>, ItemError> {
    let file = std::fs::File::open(path)?;
    let mut bytes = Vec::new();
    file.take(limit as u64 + 1).read_to_end(&mut bytes)?;
    if bytes.len() > limit {
        return Err(ItemError::Limit("game data file"));
    }
    Ok(bytes)
}
