//! Reading from lecterns and writing into books.
use super::*;
use crate::{holder::Holder, player_inventory::PluginChange};
use bytes::Bytes;
use zerqon_inventory::{
    BlockPosition, ComponentValue, Hand, ItemStack, PlayerAction, PlayerActionRequest,
    ValidatedPatch, WritableBook, WrittenBook,
};
use zerqon_protocol::codec::{get_string, get_varint, put_varint, take};

/// Lecterns have no item menu on the server. Their window has a number that
/// other menus never get.
const WINDOW: i32 = 111;
const MAX_PAGES: i32 = 100;
const LECTERN: &str = "minecraft:lectern";

/// Which lectern everybody reads from.
#[derive(Default)]
pub struct Readers(Mutex<HashMap<Uuid, (Dimension, [i32; 3])>>);

fn book_window(menu: i32, book: &ItemStack, items: &ItemCatalog, page: i32) -> Result<Vec<Bytes>> {
    let mut open = vec![60];
    put_varint(WINDOW, &mut open);
    put_varint(menu, &mut open);
    let title = serde_json::json!({"translate": "container.lectern"});
    zerqon_inventory::encode_text(&title, &mut open)?;
    let mut content = vec![18];
    put_varint(WINDOW, &mut content);
    content.extend_from_slice(&[0, 1]);
    zerqon_inventory::encode_server_stack(&Some(book.clone()), items, &mut content)?;
    content.push(0);
    let page = crate::menus::property_packet(WINDOW, 0, page as i16);
    Ok(vec![open.into(), content.into(), page.into()])
}

impl State {
    /// Opens the book on a lectern. The answer is false if there is none.
    pub(super) async fn read_lectern(
        &self,
        uuid: Uuid,
        id: i32,
        inventory: &InventoryHandle,
        at: [i32; 3],
    ) -> Result<bool> {
        let dimension = self.dimension_of(uuid);
        let (Some(world), Some(items)) = (self.world_in(dimension), &self.items) else {
            return Ok(false);
        };
        let (_, record) = world.block_record(at).await?;
        let Some(holder) = Holder::read(LECTERN, record.as_deref(), items) else {
            return Ok(false);
        };
        let Some(book) = &holder.slots[0] else {
            return Ok(false);
        };
        self.close_inventory(uuid, id, inventory).await?;
        let menu = world.data.menu_type(LECTERN).ok_or("missing menu")?;
        let packets = book_window(menu, book, items, holder.numbers[0])?;
        let online: Vec<_> = self.players.snapshots()?.iter().map(|p| p.uuid).collect();
        let mut readers = self.readers.0.lock().map_err(|_| "readers poisoned")?;
        readers.retain(|reader, _| online.contains(reader));
        readers.insert(uuid, (dimension, at));
        drop(readers);
        self.players.dispatch_batches(vec![(uuid, id, packets)])?;
        Ok(true)
    }

    /// Whether a click or the end of a menu belongs to a lectern.
    pub(crate) async fn lectern_packet(
        &self,
        uuid: Uuid,
        id: i32,
        inventory: &InventoryHandle,
        packet: i32,
        mut body: &[u8],
        can_interact: bool,
    ) -> Result<bool> {
        if !matches!(packet, 17..=19) || get_varint(&mut body)? != WINDOW {
            return Ok(false);
        }
        let place = {
            let mut readers = self.readers.0.lock().map_err(|_| "readers poisoned")?;
            if packet == 19 {
                readers.remove(&uuid);
                return Ok(true);
            }
            readers.get(&uuid).copied()
        };
        let Some((dimension, at)) = place.filter(|_| packet == 17 && can_interact) else {
            return Ok(true);
        };
        let button = get_varint(&mut body)?;
        let player = self.players.snapshot_of(uuid)?;
        let near = player.is_some_and(|player| {
            player.dimension == dimension && crate::menus::in_range(at, player.position.xyz)
        });
        if !near {
            self.stop_reading(dimension, at, Some(uuid))?;
            return Ok(true);
        }
        if button == 3 {
            let request = PlayerActionRequest {
                action: PlayerAction::StartDestroyBlock,
                block: BlockPosition {
                    x: at[0],
                    y: at[1],
                    z: at[2],
                },
                face: zerqon_inventory::Face::Up,
                sequence: 0,
            };
            self.edit_block(uuid, id, inventory, BlockInteraction::TakeBook(request))
                .await?;
            self.stop_reading(dimension, at, None)?;
            return Ok(true);
        }
        let step = move |page: i32| match button {
            1 => page - 1,
            2 => page + 1,
            page if page >= 100 => page - 100,
            _ => page,
        };
        self.turn_page(dimension, at, step).await?;
        Ok(true)
    }

    async fn turn_page(
        &self,
        dimension: Dimension,
        at: [i32; 3],
        step: impl Fn(i32) -> i32 + Send + 'static,
    ) -> Result<()> {
        let (Some(world), Some(items), Some(rules)) =
            (self.world_in(dimension), &self.items, &self.blocks)
        else {
            return Ok(());
        };
        let (id, record) = world.block_record(at).await?;
        let block = rules.state(zerqon_blocks::StateId(id))?;
        let turned = |record: Option<&[u8]>, items: &ItemCatalog| {
            let mut holder = Holder::read(LECTERN, record, items)?;
            let pages = crate::holder::pages(holder.slots[0].as_ref()?) as i32;
            let page = step(holder.numbers[0]).clamp(0, (pages - 1).max(0));
            let changed = std::mem::replace(&mut holder.numbers[0], page) != page;
            changed.then_some((holder, page))
        };
        if block.key() != LECTERN {
            return Ok(());
        }
        let Some((_, page)) = turned(record.as_deref(), items) else {
            return Ok(());
        };
        let catalog = Arc::clone(items);
        let change = move |record: Option<&[u8]>| {
            let mut holder =
                Holder::read(LECTERN, record, &catalog).ok_or("unknown lectern record")?;
            holder.numbers[0] = page;
            holder.encode(&catalog)
        };
        if !world.change_record(at, id, change).await? {
            return Ok(());
        }
        let on = rules.with_properties(block.id(), [("powered", "true")])?;
        match world.edit_blocks_if(vec![(at, id, on.0)]).await {
            // The book was taken meanwhile.
            Err(error) if error.is::<BulkEditConflict>() => return Ok(()),
            result => {
                result?;
            }
        }
        world.make_noise(&[noise::Noise::effect(at, 1043, 0, None)])?;
        let packet: Bytes = crate::menus::property_packet(WINDOW, 0, page as i16).into();
        for reader in self.readers_of(dimension, at)? {
            self.players.send_to(reader, packet.clone())?;
        }
        Ok(())
    }

    fn readers_of(&self, dimension: Dimension, at: [i32; 3]) -> Result<Vec<Uuid>> {
        let readers = self.readers.0.lock().map_err(|_| "readers poisoned")?;
        let place = (dimension, at);
        Ok(readers
            .iter()
            .filter(|(_, reads)| **reads == place)
            .map(|(uuid, _)| *uuid)
            .collect())
    }

    /// Closes the book for one reader or for all of them.
    fn stop_reading(&self, dimension: Dimension, at: [i32; 3], only: Option<Uuid>) -> Result<()> {
        for reader in self.readers_of(dimension, at)? {
            if only.is_some_and(|only| only != reader) {
                continue;
            }
            let mut readers = self.readers.0.lock().map_err(|_| "readers poisoned")?;
            readers.remove(&reader);
            drop(readers);
            let packet = crate::menus::close_packet(WINDOW);
            self.players.send_to(reader, packet.into())?;
        }
        Ok(())
    }

    /// The client opens a signed book only when the server says so.
    pub(crate) fn open_written_book(
        &self,
        uuid: Uuid,
        hand: Hand,
        book: &ItemStack,
    ) -> Result<bool> {
        let written = book
            .patch()
            .added()
            .values()
            .any(|value| matches!(value, ComponentValue::WrittenBook(_)));
        if written {
            self.players
                .send_to(uuid, vec![59, u8::from(hand == Hand::Off)].into())?;
        }
        Ok(written)
    }

    /// A player finished writing in a book with quill, or signs it.
    pub(crate) async fn book_written(&self, uuid: Uuid, id: i32, mut body: &[u8]) -> Result<()> {
        let slot = get_varint(&mut body)?;
        let slot = usize::try_from(slot)
            .ok()
            .filter(|slot| matches!(slot, 0..=8 | 40))
            .ok_or("invalid book slot")?;
        let count = get_varint(&mut body)?;
        if !(0..=MAX_PAGES).contains(&count) {
            return Err("invalid number of book pages".into());
        }
        let mut pages = Vec::new();
        for _ in 0..count {
            pages.push(get_string(&mut body, 1024)?.to_owned());
        }
        let title = match take(&mut body, 1)?[0] {
            0 => None,
            1 => Some(get_string(&mut body, 32)?.to_owned()),
            _ => return Err("invalid book title".into()),
        };
        if !body.is_empty() {
            return Err("invalid book packet".into());
        }
        let (Some(inventories), Some(items)) = (&self.inventories, &self.items) else {
            return Ok(());
        };
        let (slots, _) = inventories.plugin_slots(uuid)?;
        let Some(Some(old)) = slots.get(slot) else {
            return Ok(());
        };
        if items
            .effective_component(old, "minecraft:writable_book_content")?
            .is_none()
        {
            return Ok(());
        }
        let mut added = old.patch().added().clone();
        added.retain(|_, value| !matches!(value, ComponentValue::WritableBook(_)));
        let removed = old.patch().removed().clone();
        let (name, value) = match title {
            None => (
                "minecraft:writable_book",
                ComponentValue::WritableBook(WritableBook { pages }),
            ),
            Some(title) => {
                let author = self
                    .players
                    .snapshot_of(uuid)?
                    .ok_or("the writer left")?
                    .name;
                let pages = pages
                    .into_iter()
                    .map(|page| serde_json::Value::String(page).to_string())
                    .collect();
                let book = WrittenBook {
                    title,
                    author,
                    generation: 0,
                    pages,
                };
                ("minecraft:written_book", ComponentValue::WrittenBook(book))
            }
        };
        let component = items.component_id(value.key()).ok_or("missing component")?;
        added.insert(component, value);
        let patch = ValidatedPatch::new(added, removed, items)?;
        let item = items.item_id(name).ok_or("missing book")?;
        let book = ItemStack::new(item, old.count(), patch)?;
        let change = PluginChange {
            slots: [(slot, Some(book))].into(),
            ..PluginChange::default()
        };
        inventories.plugin_change(uuid, id, change).await?;
        Ok(())
    }
}
