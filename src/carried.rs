//! What a block with slots leaves in its item, and what the item gives back
//! when somebody places it again.
use crate::{Result, menus};
use uuid::Uuid;
use zerqon_inventory::{
    ComponentValue, ItemCatalog, ItemStack, PackedItem, Slot, ValidatedPatch, pack_slots,
};

/// The item of a broken block with its name and, for a shulker box, its items.
pub(crate) fn taken(
    stack: ItemStack,
    block: &str,
    record: &[u8],
    (world, at): (Uuid, [i32; 3]),
    catalog: &ItemCatalog,
) -> Result<ItemStack> {
    let mut kept = Vec::new();
    kept.extend(menus::Kept::of(record).name.map(named));
    if menus::storage_kind(block) == Some(menus::SHULKER_BOX) {
        let (slots, _) = menus::decode_container_state(record, world, at, block, catalog)?;
        let packed = pack_slots(&slots, catalog)?;
        if !packed.is_empty() {
            kept.push(ComponentValue::Container(packed));
        }
    }
    if kept.is_empty() {
        return Ok(stack);
    }
    let mut added = stack.patch().added().clone();
    for value in kept {
        let id = catalog
            .component_id(value.key())
            .ok_or("Unknown item component")?;
        added.insert(id, value);
    }
    let patch = ValidatedPatch::new(added, stack.patch().removed().clone(), catalog)?;
    Ok(ItemStack::new(stack.item(), stack.count(), patch)?)
}

/// The record of a block that was just placed.
pub(crate) fn placed(
    stack: &ItemStack,
    block: &str,
    (world, at): (Uuid, [i32; 3]),
    catalog: &ItemCatalog,
) -> Result<Vec<u8>> {
    let mut slots: Vec<Slot> = vec![None; menus::container_slots(block)];
    let mut name = None;
    for value in stack.patch().added().values() {
        match value {
            ComponentValue::Container(packed) => {
                for (slot, item) in slots.iter_mut().zip(packed) {
                    *slot = item
                        .as_ref()
                        .map(|item: &PackedItem| item.unpack(catalog))
                        .transpose()?;
                }
            }
            ComponentValue::CustomName(text) => name = Some(text.as_str().into()),
            ComponentValue::RichName(_) => name = Some(value.to_json()),
            _ => {}
        }
    }
    let progress = menus::fresh_progress(block);
    let kept = menus::Kept { name, closed: 0 };
    menus::encode_container_state(world, at, block, &slots, progress.as_ref(), kept, catalog)
}

fn named(name: serde_json::Value) -> ComponentValue {
    match name {
        serde_json::Value::String(text) => ComponentValue::CustomName(text),
        rich => ComponentValue::RichName(rich.to_string()),
    }
}
