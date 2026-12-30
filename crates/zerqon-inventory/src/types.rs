use crate::{
    BannerLayer, FireworkExplosion, Fireworks, ItemCatalog, ItemError, StewEffect, TooltipDisplay,
};
use std::{
    collections::{BTreeMap, BTreeSet},
    num::NonZeroU8,
    sync::Arc,
};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct ItemId(pub u32);
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct ComponentId(pub u32);
pub const MAX_LORE_LINES: usize = 256;

/// Bounded, non-recursive projectile templates carried inside a charged crossbow.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ArrowAmmo {
    Normal,
    Spectral,
    Tipped(crate::PotionContents),
    Rocket(Fireworks),
}

impl ArrowAmmo {
    pub fn key(&self) -> &'static str {
        match self {
            Self::Normal => "minecraft:arrow",
            Self::Spectral => "minecraft:spectral_arrow",
            Self::Tipped(_) => "minecraft:tipped_arrow",
            Self::Rocket(_) => "minecraft:firework_rocket",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ComponentValue {
    MaxStackSize(u8),
    MaxDamage(u32),
    Damage(u32),
    RepairCost(u32),
    Unbreakable,
    CustomName(String),
    ItemName(String),
    Lore(Vec<String>),
    ItemModel(String),
    Rarity(u8),
    EnchantmentGlint(bool),
    PotionContents(crate::PotionContents),
    ChargedProjectiles(Vec<ArrowAmmo>),
    Fireworks(Fireworks),
    FireworkExplosion(FireworkExplosion),
    PaintingVariant(String),
    BannerPatterns(Vec<BannerLayer>),
    Trim(crate::ArmorTrim),
    TooltipDisplay(TooltipDisplay),
    TranslatedItemName(String),
    OminousBottleAmplifier(u8),
    SuspiciousStewEffects(Vec<StewEffect>),
    Enchantments(BTreeMap<String, u8>),
    StoredEnchantments(BTreeMap<String, u8>),
    /// Validated unnamed NBT compound, including its type byte.
    CustomData(Vec<u8>),
    /// Validated unnamed NBT compound from a captured mob.
    BucketEntityData(Vec<u8>),
    BlockState(BTreeMap<String, String>),
    /// Styled text, kept as the JSON of a text component.
    RichName(String),
    RichItemName(String),
    RichLore(Vec<String>),
    /// 0xRRGGBB, the color of leather armor.
    DyedColor(i32),
    CustomModelData(crate::ModelData),
    Profile(crate::HeadProfile),
    WrittenBook(crate::WrittenBook),
    WritableBook(crate::WritableBook),
    /// The slots of a box; the last one is never empty.
    Container(Vec<Option<crate::PackedItem>>),
    Bundle(Vec<crate::PackedItem>),
    /// The dye of a shield under its patterns.
    BaseColor(u8),
    PotDecorations(Box<crate::PotDecorations>),
    AttributeModifiers(Vec<crate::ItemModifier>),
}

/// Stored text is checked before it becomes part of an item.
fn text_json(text: &str) -> serde_json::Value {
    serde_json::from_str(text).unwrap_or_default()
}

impl ComponentValue {
    pub fn to_json(&self) -> serde_json::Value {
        match self {
            Self::MaxStackSize(value) => serde_json::json!(value),
            Self::MaxDamage(value) | Self::Damage(value) | Self::RepairCost(value) => {
                serde_json::json!(value)
            }
            Self::Unbreakable => serde_json::json!({}),
            Self::CustomName(value) | Self::ItemName(value) | Self::ItemModel(value) => {
                serde_json::json!(value)
            }
            Self::Rarity(value) => serde_json::json!(match value {
                0 => "common",
                1 => "uncommon",
                2 => "rare",
                3 => "epic",
                _ => "invalid",
            }),
            Self::EnchantmentGlint(value) => serde_json::json!(value),
            Self::PotionContents(value) => serde_json::json!(value),
            Self::ChargedProjectiles(value) => serde_json::json!(value),
            Self::Fireworks(value) => serde_json::json!(value),
            Self::FireworkExplosion(value) => serde_json::json!(value),
            Self::PaintingVariant(value) => serde_json::json!(value),
            Self::BannerPatterns(value) => serde_json::json!(value),
            Self::Trim(value) => serde_json::json!(value),
            Self::TooltipDisplay(value) => serde_json::json!(value),
            Self::TranslatedItemName(value) => serde_json::json!({"translate":value}),
            Self::OminousBottleAmplifier(value) => serde_json::json!(value),
            Self::SuspiciousStewEffects(value) => serde_json::json!(value),
            Self::Enchantments(values) | Self::StoredEnchantments(values) => {
                serde_json::json!(values)
            }
            Self::CustomData(bytes) | Self::BucketEntityData(bytes) => serde_json::json!(bytes),
            Self::Lore(lines) => serde_json::json!(lines),
            Self::BlockState(value) => serde_json::json!(value),
            Self::RichName(text) | Self::RichItemName(text) => text_json(text),
            Self::RichLore(lines) => lines.iter().map(|line| text_json(line)).collect(),
            Self::DyedColor(color) => serde_json::json!(color),
            Self::CustomModelData(value) => serde_json::json!(value),
            Self::Profile(value) => serde_json::json!(value),
            Self::WrittenBook(value) => serde_json::json!(value),
            Self::WritableBook(value) => serde_json::json!(value),
            Self::Container(slots) => slots
                .iter()
                .enumerate()
                .filter_map(|(slot, item)| {
                    let item = item.as_ref()?.to_json();
                    Some(serde_json::json!({"slot": slot, "item": item}))
                })
                .collect(),
            Self::Bundle(items) => items.iter().map(crate::PackedItem::to_json).collect(),
            Self::BaseColor(color) => serde_json::json!(crate::DYE_NAMES[usize::from(*color)]),
            Self::AttributeModifiers(values) => serde_json::json!(values),
            Self::PotDecorations(value) => value
                .sides()
                .map(|(side, item)| (side.to_owned(), item.to_json()))
                .collect(),
        }
    }
    pub fn key(&self) -> &'static str {
        match self {
            Self::MaxStackSize(_) => "minecraft:max_stack_size",
            Self::MaxDamage(_) => "minecraft:max_damage",
            Self::Damage(_) => "minecraft:damage",
            Self::RepairCost(_) => "minecraft:repair_cost",
            Self::Unbreakable => "minecraft:unbreakable",
            Self::CustomName(_) => "minecraft:custom_name",
            Self::ItemName(_) => "minecraft:item_name",
            Self::Lore(_) => "minecraft:lore",
            Self::ItemModel(_) => "minecraft:item_model",
            Self::Rarity(_) => "minecraft:rarity",
            Self::EnchantmentGlint(_) => "minecraft:enchantment_glint_override",
            Self::PotionContents(_) => "minecraft:potion_contents",
            Self::ChargedProjectiles(_) => "minecraft:charged_projectiles",
            Self::Fireworks(_) => "minecraft:fireworks",
            Self::FireworkExplosion(_) => "minecraft:firework_explosion",
            Self::PaintingVariant(_) => "minecraft:painting/variant",
            Self::BannerPatterns(_) => "minecraft:banner_patterns",
            Self::Trim(_) => "minecraft:trim",
            Self::TooltipDisplay(_) => "minecraft:tooltip_display",
            Self::TranslatedItemName(_) => "minecraft:item_name",
            Self::OminousBottleAmplifier(_) => "minecraft:ominous_bottle_amplifier",
            Self::SuspiciousStewEffects(_) => "minecraft:suspicious_stew_effects",
            Self::Enchantments(_) => "minecraft:enchantments",
            Self::StoredEnchantments(_) => "minecraft:stored_enchantments",
            Self::CustomData(_) => "minecraft:custom_data",
            Self::BucketEntityData(_) => "minecraft:bucket_entity_data",
            Self::BlockState(_) => "minecraft:block_state",
            Self::RichName(_) => "minecraft:custom_name",
            Self::RichItemName(_) => "minecraft:item_name",
            Self::RichLore(_) => "minecraft:lore",
            Self::DyedColor(_) => "minecraft:dyed_color",
            Self::CustomModelData(_) => "minecraft:custom_model_data",
            Self::Profile(_) => "minecraft:profile",
            Self::WrittenBook(_) => "minecraft:written_book_content",
            Self::WritableBook(_) => "minecraft:writable_book_content",
            Self::Container(_) => "minecraft:container",
            Self::Bundle(_) => "minecraft:bundle_contents",
            Self::BaseColor(_) => "minecraft:base_color",
            Self::PotDecorations(_) => "minecraft:pot_decorations",
            Self::AttributeModifiers(_) => "minecraft:attribute_modifiers",
        }
    }
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ValidatedPatch {
    pub(crate) added: BTreeMap<ComponentId, ComponentValue>,
    pub(crate) removed: BTreeSet<ComponentId>,
}
impl ValidatedPatch {
    pub fn new(
        added: BTreeMap<ComponentId, ComponentValue>,
        removed: BTreeSet<ComponentId>,
        catalog: &ItemCatalog,
    ) -> Result<Self, ItemError> {
        let patch = Self { added, removed };
        catalog.validate_patch(&patch)?;
        Ok(patch)
    }
    pub fn added(&self) -> &BTreeMap<ComponentId, ComponentValue> {
        &self.added
    }
    pub fn removed(&self) -> &BTreeSet<ComponentId> {
        &self.removed
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ItemStack {
    item: ItemId,
    count: NonZeroU8,
    patch: Arc<ValidatedPatch>,
}
impl ItemStack {
    pub fn new(item: ItemId, count: u8, patch: ValidatedPatch) -> Result<Self, ItemError> {
        if count > 99 {
            return Err(ItemError::Invalid("count must be 1..99"));
        }
        let count = NonZeroU8::new(count)
            .ok_or(ItemError::Invalid("nonempty stack requires positive count"))?;
        Ok(Self {
            item,
            count,
            patch: Arc::new(patch),
        })
    }
    pub fn item(&self) -> ItemId {
        self.item
    }
    pub fn count(&self) -> u8 {
        self.count.get()
    }
    pub fn patch(&self) -> &ValidatedPatch {
        &self.patch
    }
    pub fn with_count(&self, count: u8) -> Result<Self, ItemError> {
        if !(1..=99).contains(&count) {
            return Err(ItemError::Invalid("count must be 1..99"));
        }
        let count = NonZeroU8::new(count)
            .ok_or(ItemError::Invalid("nonempty stack requires positive count"))?;
        Ok(Self {
            item: self.item,
            count,
            patch: Arc::clone(&self.patch),
        })
    }
    pub fn same_kind(&self, other: &Self) -> bool {
        self.item == other.item && self.patch == other.patch
    }
}
pub type Slot = Option<ItemStack>;

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum HashedStack {
    Empty,
    Item {
        item: ItemId,
        count: u8,
        added: BTreeMap<ComponentId, i32>,
        removed: BTreeSet<ComponentId>,
    },
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ClickMode {
    Pickup,
    QuickMove,
    Swap,
    Clone,
    Throw,
    QuickCraft,
    PickupAll,
}
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ClickRequest {
    pub container_id: i32,
    pub state_id: i32,
    pub slot: i16,
    pub button: i8,
    pub mode: ClickMode,
    pub changed_slots: Vec<(i16, HashedStack)>,
    pub carried: HashedStack,
}
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CreativeSlotRequest {
    pub slot: i16,
    pub stack: Slot,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Hand {
    Main,
    Off,
}
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Face {
    Down,
    Up,
    North,
    South,
    West,
    East,
}
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct BlockPosition {
    pub x: i32,
    pub y: i32,
    pub z: i32,
}
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PlayerAction {
    StartDestroyBlock,
    ChangeDestroyDirection,
    AbortDestroyBlock,
    StopDestroyBlock,
    DropAllItems,
    DropItem,
    ReleaseUseItem,
    SwapItemWithOffhand,
    Stab,
}
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PlayerActionRequest {
    pub action: PlayerAction,
    pub block: BlockPosition,
    pub face: Face,
    pub sequence: u32,
}
#[derive(Debug, Clone, PartialEq)]
pub struct UseOnRequest {
    pub hand: Hand,
    pub block: BlockPosition,
    pub face: Face,
    pub hit: [f32; 3],
    pub inside: bool,
    pub world_border_hit: bool,
    pub sequence: u32,
}

#[derive(Debug, Clone, Copy)]
pub struct DecodeLimits {
    pub max_packet_bytes: usize,
    pub max_components: usize,
    pub max_component_bytes: usize,
    pub max_text_bytes: usize,
}
impl Default for DecodeLimits {
    fn default() -> Self {
        Self {
            max_packet_bytes: 65_536,
            max_components: 256,
            max_component_bytes: 16_384,
            max_text_bytes: 4096,
        }
    }
}
