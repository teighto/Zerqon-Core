mod anvil;
mod attributes;
mod brewing;
mod catalog;
mod cooking;
mod crafting;
mod enchanting;
mod enchantments;
mod food;
mod inventory;
mod market;
mod packed;
mod potions;
mod rich;
mod stonecutting;
mod types;
mod variants;
mod wire;
mod workstations;

pub use anvil::*;
pub use attributes::*;
pub use brewing::BrewingBook;
pub use catalog::{ArmorDef, ComponentDef, EquipSlot, ItemCatalog, ItemDef};
pub use cooking::*;
pub use crafting::*;
pub use enchanting::TableOffer;
pub use enchantments::*;
pub use food::Food;
pub use inventory::*;
pub use market::{Deal, Market};
pub use packed::{MAX_PACKED, PackedItem, PotDecorations, pack_slots};
pub use potions::{EFFECT_NAMES, EffectDetails, PotionContents, PotionEffect};
pub use rich::{
    Bits, HeadProfile, HeadProperty, ModelData, WritableBook, WrittenBook, as_object, decode_text,
    encode_text,
};
pub use stonecutting::StonecuttingBook;
pub use types::*;
pub use variants::{
    ArmorTrim, BannerLayer, DYE_NAMES, FireworkExplosion, Fireworks, StewEffect, TooltipDisplay,
};
pub use wire::*;
pub use workstations::{Workstation, WorkstationBook};

#[derive(Debug, thiserror::Error)]
pub enum ItemError {
    #[error("invalid inventory data: {0}")]
    Invalid(&'static str),
    #[error("inventory resource limit exceeded: {0}")]
    Limit(&'static str),
    #[error("unsupported item component: {0}")]
    UnsupportedComponent(String),
    #[error("unknown item ID: {0}")]
    UnknownItem(u32),
    #[error("unknown component ID: {0}")]
    UnknownComponent(u32),
    #[error(transparent)]
    Wire(#[from] zerqon_protocol::codec::Error),
    #[error(transparent)]
    Io(#[from] std::io::Error),
    #[error(transparent)]
    Json(#[from] serde_json::Error),
}
