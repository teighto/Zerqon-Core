//! Blocks that hold items without the menu of a container: campfires,
//! jukeboxes, lecterns, chiseled bookshelves, wooden shelves and pots.
use crate::{
    Result,
    decor::Decor,
    game_data::GameData,
    player_store::{decode_stack, encode_stack},
};
use zerqon_blocks::{Catalog, State, StateId};
use zerqon_inventory::{ComponentValue, ItemCatalog, ItemStack, Slot};

/// The items of one block, with the few numbers that belong to them.
#[derive(Clone, Debug, PartialEq)]
pub(crate) struct Holder {
    pub slots: Vec<Slot>,
    /// Campfires: the cooked and the needed ticks of every slot. Lecterns: the
    /// open page. Chiseled bookshelves: the slot used last, or -1.
    pub numbers: Vec<i32>,
    /// The item of a pot with its sherds.
    pub item: Slot,
}

/// Whether hoppers and droppers reach the items of this block.
pub(crate) fn piped(key: &str) -> bool {
    capacity(key).is_some() && key != "minecraft:lectern" && !key.ends_with("campfire")
}

/// Everything in the record of such a block, whichever it is.
pub(crate) fn contents(record: &[u8], items: &ItemCatalog) -> Vec<ItemStack> {
    let Some(Decor::Holder { slots, .. }) = Decor::read(record) else {
        return Vec::new();
    };
    slots
        .into_iter()
        .filter_map(|slot| decode_stack(slot, items).ok()?)
        .collect()
}

/// How many items a block holds this way.
pub(crate) fn capacity(key: &str) -> Option<usize> {
    match key {
        "minecraft:campfire" | "minecraft:soul_campfire" => Some(4),
        "minecraft:jukebox" | "minecraft:lectern" | "minecraft:decorated_pot" => Some(1),
        "minecraft:chiseled_bookshelf" => Some(6),
        key if key.ends_with("_shelf") => Some(3),
        _ => None,
    }
}

impl Holder {
    pub fn empty(key: &str) -> Option<Self> {
        let size = capacity(key)?;
        let numbers = match key {
            "minecraft:campfire" | "minecraft:soul_campfire" => vec![0; 2 * size],
            "minecraft:lectern" => vec![0],
            "minecraft:chiseled_bookshelf" => vec![-1],
            _ => Vec::new(),
        };
        Some(Self {
            slots: vec![None; size],
            numbers,
            item: None,
        })
    }

    /// Reads the record of a block, which is empty until the first item.
    pub fn read(key: &str, record: Option<&[u8]>, items: &ItemCatalog) -> Option<Self> {
        let empty = Self::empty(key)?;
        let Some(Decor::Holder {
            slots,
            numbers,
            item,
        }) = record.and_then(Decor::read)
        else {
            return Some(empty);
        };
        let slots: Vec<_> = slots
            .into_iter()
            .map(|slot| decode_stack(slot, items))
            .collect::<std::result::Result<_, _>>()
            .ok()?;
        let fits = slots.len() == empty.slots.len() && numbers.len() == empty.numbers.len();
        let item = decode_stack(item, items).ok()?;
        fits.then_some(Self {
            slots,
            numbers,
            item,
        })
    }

    pub fn encode(&self, items: &ItemCatalog) -> Result<Vec<u8>> {
        let slots = self
            .slots
            .iter()
            .map(|slot| encode_stack(slot, items))
            .collect::<std::result::Result<_, _>>()?;
        Decor::Holder {
            slots,
            numbers: self.numbers.clone(),
            item: encode_stack(&self.item, items)?,
        }
        .encode()
    }

    /// What a comparator reads from the block.
    pub fn signal(&self, key: &str, items: &ItemCatalog, data: &GameData) -> u8 {
        let first = self.slots[0].as_ref();
        match key {
            "minecraft:jukebox" => first
                .and_then(|disc| song(disc, items))
                .and_then(|name| data.song(&name))
                .map_or(0, |song| song.signal),
            "minecraft:lectern" => first.map_or(0, |book| {
                let last = pages(book).saturating_sub(1);
                let read = if last > 0 {
                    self.numbers[0] as f32 / last as f32
                } else {
                    1.0
                };
                (read * 14.0).floor() as u8 + 1
            }),
            "minecraft:chiseled_bookshelf" => (self.numbers[0] + 1).clamp(0, 6) as u8,
            "minecraft:decorated_pot" => first.map_or(0, |stack| {
                let most = items.effective_max_stack(stack).unwrap_or(1).max(1);
                (stack.count() as f32 / most as f32 * 14.0).floor() as u8 + 1
            }),
            key if key.ends_with("_shelf") => (0..3)
                .filter(|&index| self.slots[index].is_some())
                .map(|index| 1 << index)
                .sum(),
            _ => 0,
        }
    }

    /// The block with the properties that show these items.
    pub fn shown(&self, rules: &Catalog, state: State<'_>) -> Result<StateId> {
        let flag = |on: bool| if on { "true" } else { "false" };
        let held = flag(self.slots[0].is_some());
        Ok(match state.key() {
            "minecraft:jukebox" => rules.with_properties(state.id(), [("has_record", held)])?,
            "minecraft:lectern" => rules.with_properties(state.id(), [("has_book", held)])?,
            "minecraft:chiseled_bookshelf" => {
                let names: Vec<_> = (0..6).map(|at| format!("slot_{at}_occupied")).collect();
                let values = names
                    .iter()
                    .zip(&self.slots)
                    .map(|(name, slot)| (name.as_str(), flag(slot.is_some())));
                rules.with_properties(state.id(), values)?
            }
            _ => state.id(),
        })
    }
}

/// The song on a disc.
pub(crate) fn song(disc: &ItemStack, items: &ItemCatalog) -> Option<String> {
    let name = items
        .effective_component(disc, "minecraft:jukebox_playable")
        .ok()??;
    Some(name.as_str()?.to_owned())
}

pub(crate) fn pages(book: &ItemStack) -> usize {
    book.patch()
        .added()
        .values()
        .find_map(|value| match value {
            ComponentValue::WrittenBook(book) => Some(book.pages.len()),
            ComponentValue::WritableBook(book) => Some(book.pages.len()),
            _ => None,
        })
        .unwrap_or(0)
}

/// Whether an item belongs on a chiseled bookshelf.
pub(crate) fn shelved(name: &str) -> bool {
    matches!(
        name.trim_start_matches("minecraft:"),
        "book" | "written_book" | "enchanted_book" | "writable_book" | "knowledge_book"
    )
}
