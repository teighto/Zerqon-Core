//! Windows that a Bukkit plugin opened.
//!
//! The Java side decides what a click does. The server only shows the window,
//! so an item can never leave it by a client's word alone.
use super::{
    queries::{integer, text},
    *,
};
use crate::{menus::property_packet, rich_text};
use bytes::Bytes;
use zerqon_inventory::{Slot, encode_content_body};
use zerqon_protocol::codec::{get_varint, put_varint};

/// Plugin windows have ids of their own, above those of the server's menus.
const FIRST_ID: i32 = 100;

#[derive(Clone)]
pub(super) struct Window {
    session: i32,
    /// The number the Java side gave it.
    menu: i32,
    items: Vec<Slot>,
    cursor: Slot,
    revision: u16,
}

type Windows = HashMap<Uuid, Window>;

impl Paper {
    fn windows(&self) -> std::sync::MutexGuard<'_, Windows> {
        self.windows
            .lock()
            .unwrap_or_else(|error| error.into_inner())
    }
}

impl State {
    /// A message that a mod of the client sent to a plugin.
    pub(crate) async fn paper_message(
        &self,
        uuid: Uuid,
        session: i32,
        mut body: &[u8],
    ) -> Result<()> {
        use base64::Engine as _;
        let channel = zerqon_protocol::codec::get_string(&mut body, 32_767)?;
        let data = base64::engine::general_purpose::STANDARD.encode(body);
        let event = json!({"channel": channel, "data": data});
        if let Err(error) = self
            .paper_player_event(uuid, session, "plugin_message", event)
            .await
        {
            tracing::warn!(%error, "Bukkit plugins did not get a client message");
        }
        Ok(())
    }

    fn paper_slots(&self, items: &Value) -> Result<Vec<Slot>> {
        items
            .as_array()
            .filter(|items| items.len() <= 90)
            .ok_or("Missing menu items")?
            .iter()
            .map(|item| self.paper_item(item))
            .collect()
    }

    /// The whole window as the client sees it: its slots, then the backpack
    /// and the hotbar.
    fn paper_window(&self, uuid: Uuid, window: &Window) -> Result<Bytes> {
        let inventories = self.inventories.as_ref().ok_or("No inventories")?;
        let catalog = self.items.as_ref().ok_or("Items are unavailable")?;
        let (own, _) = inventories.plugin_slots(uuid)?;
        let mut items = window.items.clone();
        items.extend_from_slice(&own[9..36]);
        items.extend_from_slice(&own[..9]);
        let mut packet = vec![18];
        packet.extend(encode_content_body(
            FIRST_ID + window.menu,
            window.revision,
            &items,
            &window.cursor,
            catalog,
        )?);
        Ok(packet.into())
    }

    pub(super) async fn paper_menu(&self, kind: &str, action: &Value) -> Result<()> {
        let player = self.paper_target(action)?;
        let send = |packets: Vec<Bytes>| {
            self.players
                .dispatch_batches(vec![(player.uuid, player.id, packets)])
        };
        match kind {
            "open_menu" => {
                self.close_own_menu(player.uuid, player.id).await?;
                let menu = integer(action, "menu")?;
                let kind = text(action, "kind")?;
                let menu_type = self
                    .data
                    .as_ref()
                    .and_then(|data| data.menu_type(&format!("minecraft:{kind}")))
                    .ok_or("Unknown kind of menu")?;
                let window = Window {
                    session: player.id,
                    menu,
                    items: self.paper_slots(&action["items"])?,
                    cursor: None,
                    revision: 0,
                };
                let mut open = vec![60];
                put_varint(FIRST_ID + menu, &mut open);
                put_varint(menu_type, &mut open);
                rich_text::encode(&action["title"], &mut open)?;
                let contents = self.paper_window(player.uuid, &window)?;
                self.paper.windows().insert(player.uuid, window);
                send(vec![open.into(), contents])?;
            }
            "menu_items" => {
                let items = self.paper_slots(&action["items"])?;
                let cursor = self.paper_item(&action["cursor"])?;
                let window = {
                    let mut windows = self.paper.windows();
                    let window = windows
                        .get_mut(&player.uuid)
                        .filter(|window| action["menu"] == json!(window.menu));
                    // The player may have closed it meanwhile.
                    let Some(window) = window else {
                        return Ok(());
                    };
                    window.items = items;
                    window.cursor = cursor;
                    window.revision = (window.revision + 1) & 0x7fff;
                    window.clone()
                };
                send(vec![self.paper_window(player.uuid, &window)?])?;
            }
            "menu_property" => {
                let id = FIRST_ID + integer(action, "menu")?;
                let (property, value) = (integer(action, "property")?, integer(action, "value")?);
                let packet = property_packet(id, property.try_into()?, value.try_into()?);
                send(vec![packet.into()])?;
            }
            "close_menu" => {
                if let Some(id) = self.paper_forget_menu(player.uuid, player.id) {
                    send(vec![crate::menus::close_packet(id).into()])?;
                } else {
                    self.close_own_menu(player.uuid, player.id).await?;
                }
            }
            "open_station" => {
                self.paper_forget_menu(player.uuid, player.id);
                let block = format!("minecraft:{}", text(action, "kind")?);
                let open = super::super::mixed::ItemAction::OpenStation { block };
                super::super::mixed::edit_item(self, player.uuid, player.id, None, open).await?;
            }
            _ => return Err("Unknown menu action".into()),
        }
        Ok(())
    }

    async fn close_own_menu(&self, uuid: Uuid, session: i32) -> Result<()> {
        let close = super::super::mixed::ItemAction::CloseCurrent;
        super::super::mixed::edit_item(self, uuid, session, None, close).await
    }

    /// Returns the id the client knew the window by.
    fn paper_forget_menu(&self, uuid: Uuid, session: i32) -> Option<i32> {
        let mut windows = self.paper.windows();
        windows
            .get(&uuid)
            .is_some_and(|window| window.session == session)
            .then(|| windows.remove(&uuid))?
            .map(|window| FIRST_ID + window.menu)
    }

    /// The server closes a plugin's window: its player died or went away.
    pub(in crate::runtime) async fn paper_close_menu(&self, uuid: Uuid, session: i32) {
        let Some(id) = self.paper_forget_menu(uuid, session) else {
            return;
        };
        let close = crate::menus::close_packet(id).into();
        if let Err(error) = self
            .players
            .dispatch_batches(vec![(uuid, session, vec![close])])
        {
            tracing::debug!(%error, "The client of a closed menu is gone");
        }
        let event = json!({"menu": id - FIRST_ID});
        if let Err(error) = self
            .paper_player_event(uuid, session, "menu_close", event)
            .await
        {
            tracing::debug!(%error, "Plugins did not hear that a menu closed");
        }
    }

    /// Handles a click or close in a plugin's window. Returns false if the
    /// packet belongs to a menu of the server.
    pub(crate) async fn paper_menu_packet(
        &self,
        uuid: Uuid,
        session: i32,
        id: i32,
        mut body: &[u8],
    ) -> Result<bool> {
        if !self.paper_active() || !matches!(id, 17..=19) {
            return Ok(false);
        }
        let container = get_varint(&mut body)?;
        let menu = container - FIRST_ID;
        let open = self
            .paper
            .windows()
            .get(&uuid)
            .is_some_and(|window| window.session == session && window.menu == menu);
        if !open {
            // A late click in a window that is gone already.
            return Ok(container > FIRST_ID);
        }
        let (name, event) = match id {
            18 => {
                get_varint(&mut body)?;
                let [high, low, button, rest @ ..] = body else {
                    return Err("Incomplete menu click".into());
                };
                let slot = i16::from_be_bytes([*high, *low]);
                let button = *button as i8;
                let mode = get_varint(&mut &rest[..])?;
                let event = json!({"menu": menu, "slot": slot, "button": button, "mode": mode});
                ("menu_click", event)
            }
            19 => {
                self.paper_forget_menu(uuid, session);
                ("menu_close", json!({"menu": menu}))
            }
            _ => return Ok(true),
        };
        if let Err(error) = self.paper_player_event(uuid, session, name, event).await {
            tracing::warn!(%error, "Bukkit plugins did not get a menu click");
        }
        Ok(true)
    }
}
