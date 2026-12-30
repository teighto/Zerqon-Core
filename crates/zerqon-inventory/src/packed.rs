//! Items inside of other items, such as the contents of a shulker box.
use crate::{ComponentValue, ItemCatalog, ItemError, ItemStack, Slot, ValidatedPatch};
use std::collections::{BTreeMap, BTreeSet};

/// The most slots that an item may hold.
pub const MAX_PACKED: usize = 256;
/// How many boxes may stand in each other. Players never get past two.
const MAX_DEPTH: usize = 8;

/// An item that names everything by key and needs no registry to be read.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PackedItem {
    pub item: String,
    pub count: u8,
    pub added: BTreeMap<String, ComponentValue>,
    pub removed: BTreeSet<String>,
}

impl PackedItem {
    pub fn pack(stack: &ItemStack, catalog: &ItemCatalog) -> Result<Self, ItemError> {
        let patch = stack.patch();
        let removed = patch.removed().iter();
        Ok(Self {
            item: catalog.item(stack.item())?.key.clone(),
            count: stack.count(),
            added: patch
                .added()
                .values()
                .map(|value| (value.key().to_owned(), value.clone()))
                .collect(),
            removed: removed
                .map(|id| Ok(catalog.component(*id)?.key.clone()))
                .collect::<Result<_, ItemError>>()?,
        })
    }

    pub fn unpack(&self, catalog: &ItemCatalog) -> Result<ItemStack, ItemError> {
        let id = |key: &String| {
            catalog
                .component_id(key)
                .ok_or(ItemError::Invalid("unknown component of a packed item"))
        };
        let added = self.added.iter();
        let patch = ValidatedPatch::new(
            added
                .map(|(key, value)| Ok((id(key)?, value.clone())))
                .collect::<Result<_, ItemError>>()?,
            self.removed.iter().map(id).collect::<Result<_, _>>()?,
            catalog,
        )?;
        let item = catalog
            .item_id(&self.item)
            .ok_or(ItemError::Invalid("unknown packed item"))?;
        let stack = ItemStack::new(item, self.count, patch)?;
        catalog.validate_stack(&stack)?;
        Ok(stack)
    }

    /// Keys instead of numbers, so that it also suits plugins.
    pub fn to_json(&self) -> serde_json::Value {
        let components: serde_json::Map<_, _> = self
            .added
            .iter()
            .map(|(key, value)| (key.clone(), value.to_json()))
            .chain(
                self.removed
                    .iter()
                    .map(|key| (format!("!{key}"), serde_json::json!({}))),
            )
            .collect();
        serde_json::json!({"id": self.item, "count": self.count, "components": components})
    }

    /// Checks the item without building it.
    fn valid(&self, catalog: &ItemCatalog, depth: usize) -> bool {
        let Some(item) = catalog
            .item_id(&self.item)
            .and_then(|id| catalog.item(id).ok())
        else {
            return false;
        };
        let size = "minecraft:max_stack_size";
        let maximum = match self.added.get(size) {
            Some(ComponentValue::MaxStackSize(most)) => *most,
            _ if self.removed.contains(size) => 1,
            _ => item.max_stack,
        };
        let known = |key: &String| {
            catalog.component_id(key).is_some() && crate::catalog::supported_component(key)
        };
        item.key != "minecraft:air"
            && (1..=maximum).contains(&self.count)
            && self.removed.iter().all(known)
            && self.added.iter().all(|(key, value)| {
                known(key)
                    && key == value.key()
                    && !self.removed.contains(key)
                    && match value {
                        ComponentValue::Container(slots) => fits(slots, catalog, depth + 1),
                        ComponentValue::PotDecorations(sides) => sides.valid(catalog, depth + 1),
                        ComponentValue::Bundle(items) => {
                            items.len() <= MAX_PACKED
                                && depth < MAX_DEPTH
                                && items.iter().all(|item| item.valid(catalog, depth + 1))
                        }
                        value => crate::catalog::validate_value(catalog, value).is_ok(),
                    }
            })
    }
}

fn fits(slots: &[Option<PackedItem>], catalog: &ItemCatalog, depth: usize) -> bool {
    slots.len() <= MAX_PACKED
        && depth <= MAX_DEPTH
        && slots.last().is_none_or(Option::is_some)
        && slots
            .iter()
            .flatten()
            .all(|item| item.valid(catalog, depth))
}

pub(crate) fn valid_container(slots: &[Option<PackedItem>], catalog: &ItemCatalog) -> bool {
    fits(slots, catalog, 1)
}

pub(crate) fn valid_bundle(items: &[PackedItem], catalog: &ItemCatalog) -> bool {
    items.len() <= MAX_PACKED && items.iter().all(|item| item.valid(catalog, 1))
}

/// What the sides of a decorated pot show: back, left, right and front.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct PotDecorations(pub [Option<PackedItem>; 4]);

impl PotDecorations {
    pub const SIDES: [&str; 4] = ["back", "left", "right", "front"];

    /// The sides that show something.
    pub fn sides(&self) -> impl Iterator<Item = (&'static str, &PackedItem)> {
        Self::SIDES
            .into_iter()
            .zip(&self.0)
            .filter_map(|(side, item)| Some((side, item.as_ref()?)))
    }

    pub(crate) fn valid(&self, catalog: &ItemCatalog, depth: usize) -> bool {
        depth <= MAX_DEPTH
            && self
                .0
                .iter()
                .flatten()
                .all(|item| item.valid(catalog, depth))
    }
}

/// The contents of a box, without the empty slots at its end.
pub fn pack_slots(
    slots: &[Slot],
    catalog: &ItemCatalog,
) -> Result<Vec<Option<PackedItem>>, ItemError> {
    let used = slots.iter().rposition(Option::is_some).map_or(0, |i| i + 1);
    slots[..used]
        .iter()
        .map(|slot| {
            slot.as_ref()
                .map(|stack| PackedItem::pack(stack, catalog))
                .transpose()
        })
        .collect()
}

pub(crate) fn too_deep(depth: usize) -> bool {
    depth > MAX_DEPTH
}

impl ItemCatalog {
    /// Shulker boxes fit into no box and no bundle.
    pub fn fits_inside(&self, stack: &ItemStack) -> bool {
        self.item(stack.item())
            .is_ok_and(|item| !item.key.ends_with("shulker_box"))
    }
}
