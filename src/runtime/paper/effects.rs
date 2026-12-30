//! Applies what Bukkit plugins changed during one callback, in their order.
use super::{
    queries::{integer, position, text},
    *,
};
use crate::{
    packets,
    player_inventory::PluginChange,
    player_store::decode_stack,
    players::{EffectChange, PlayerSnapshot, Position},
    rich_text,
    runtime::CommandSource as Source,
};
use bytes::Bytes;
use std::collections::BTreeMap;
use zerqon_protocol::codec::{put_string, put_varint};

pub(super) fn number(value: &Value, name: &str) -> Result<f64> {
    Ok(value[name]
        .as_f64()
        .filter(|number| number.is_finite())
        .ok_or_else(|| format!("Missing {name}"))?)
}
pub(super) fn point(value: &Value) -> Result<[f64; 3]> {
    Ok([
        number(value, "x")?,
        number(value, "y")?,
        number(value, "z")?,
    ])
}
pub(super) fn name<'a>(value: &'a Value, field: &str) -> Option<&'a str> {
    value[field].as_str()
}

fn sound_source(name: &str) -> i32 {
    const SOURCES: [&str; 11] = [
        "master", "music", "record", "weather", "block", "hostile", "neutral", "player", "ambient",
        "voice", "ui",
    ];
    let name = name.trim_end_matches('s');
    SOURCES
        .iter()
        .position(|source| *source == name)
        .map_or(0, |id| id as i32)
}

/// Packets and item changes wait here, so that a client gets one batch and a
/// player record is written once per callback.
#[derive(Default)]
struct Pending {
    packets: BTreeMap<Uuid, Vec<Bytes>>,
    items: BTreeMap<Uuid, PluginChange>,
    /// By world and block, so that a filled chest is stored once.
    containers: BTreeMap<(String, [i32; 3]), BTreeMap<usize, zerqon_inventory::Slot>>,
    /// By world and cell of four blocks. Plugins set the biome of each block.
    biomes: BTreeMap<String, BTreeMap<[i32; 3], Arc<str>>>,
}

impl State {
    pub(in crate::runtime) fn paper_item(&self, value: &Value) -> Result<zerqon_inventory::Slot> {
        let catalog = self.items.as_ref().ok_or("Items are unavailable")?;
        Ok(decode_stack(
            serde_json::from_value(value.clone())?,
            catalog,
        )?)
    }

    pub(super) fn paper_target(&self, action: &Value) -> Result<PlayerSnapshot> {
        let uuid = Uuid::parse_str(text(action, "player")?)?;
        Ok(self
            .players
            .snapshot_of(uuid)?
            .ok_or("Player is not connected")?)
    }

    /// Sets what plugins have painted, one chunk after another.
    async fn paper_paint(
        &self,
        dimension: &str,
        cells: BTreeMap<[i32; 3], Arc<str>>,
    ) -> Result<()> {
        let world = self.paper_world(&json!({ "dimension": dimension }))?;
        for ((x, z), places) in crate::runtime::biomes::by_chunk(cells.keys().copied()) {
            let own = places.into_iter().map(|at| (at, Arc::clone(&cells[&at])));
            world
                .paint(zerqon_world::ChunkKey { x, z }, own.collect())
                .await?;
        }
        Ok(())
    }

    async fn paper_flush(&self, pending: &mut Pending) {
        for (dimension, cells) in std::mem::take(&mut pending.biomes) {
            if let Err(error) = self.paper_paint(&dimension, cells).await {
                tracing::warn!(%error, "Biomes from a plugin were not stored");
            }
        }
        for ((dimension, position), slots) in std::mem::take(&mut pending.containers) {
            let place = json!({ "dimension": dimension });
            let result = match self.paper_world(&place) {
                Ok(world) => world.set_container_slots(self, position, slots).await,
                Err(error) => Err(error),
            };
            match result {
                Ok(true) => {}
                Ok(false) => tracing::warn!(?position, "A plugin filled a block without slots"),
                Err(error) => tracing::warn!(%error, "Items in a container were not stored"),
            }
        }
        for (uuid, packets) in std::mem::take(&mut pending.packets) {
            if let Ok(Some(player)) = self.players.snapshot_of(uuid)
                && let Err(error) =
                    self.players
                        .dispatch_batches(vec![(player.uuid, player.id, packets)])
            {
                tracing::warn!(%error, "Plugin packets were not sent");
            }
        }
        for (uuid, change) in std::mem::take(&mut pending.items) {
            let result = match (self.players.snapshot_of(uuid), &self.inventories) {
                (Ok(Some(player)), Some(inventories)) => {
                    inventories
                        .plugin_change(player.uuid, player.id, change)
                        .await
                }
                _ => Ok(()),
            };
            if let Err(error) = result {
                tracing::warn!(%error, "Items from a plugin were not stored");
            }
        }
    }

    pub(super) async fn apply_effects(self: &Arc<Self>, effects: Vec<Value>) -> Verdict {
        let mut verdict = Verdict::default();
        let mut pending = Pending::default();
        for action in effects {
            let kind = name(&action, "action").unwrap_or_default().to_owned();
            if decide(&mut verdict, &kind, &action) {
                continue;
            }
            let result = match self.paper_packet(&kind, &action, &mut pending) {
                Ok(true) => Ok(()),
                Ok(false) => {
                    // What follows may depend on what was sent and stored before.
                    self.paper_flush(&mut pending).await;
                    self.paper_change(&kind, &action, &mut verdict).await
                }
                Err(error) => Err(error),
            };
            if let Err(error) = result {
                tracing::warn!(action = kind, %error, "Plugin action failed");
            }
        }
        self.paper_flush(&mut pending).await;
        verdict
    }

    /// Actions that only show something to one client, or change its items.
    /// Returns false for all others.
    fn paper_packet(&self, kind: &str, action: &Value, pending: &mut Pending) -> Result<bool> {
        let mut packets: Vec<Bytes> = Vec::new();
        match kind {
            "set_biome" => {
                let world = self.paper_world(action)?;
                let at = position(action)?;
                let name = text(action, "biome")?;
                let data = self.data.as_ref().ok_or("Biomes are unavailable")?;
                data.biome_number(name).ok_or("Unknown biome")?;
                // Bukkit ignores places above and below the world.
                if world.dimension.contains_y(at[1]) {
                    let cells = pending.biomes.entry(text(action, "dimension")?.to_owned());
                    let cell = at.map(|axis| axis.div_euclid(4) * 4);
                    cells.or_default().insert(cell, name.into());
                }
                return Ok(true);
            }
            "send_component" => packets
                .push(rich_text::system_chat(&action["text"], action["overlay"] == true)?.into()),
            "title" => {
                if action.get("fade_in").is_some() {
                    let mut times = vec![117];
                    for field in ["fade_in", "stay", "fade_out"] {
                        times.extend_from_slice(&integer(action, field)?.to_be_bytes());
                    }
                    packets.push(times.into());
                }
                // The title starts the animation, so the subtitle goes first.
                for (field, id) in [("subtitle", 114), ("title", 116)] {
                    if let Some(text) = action.get(field) {
                        packets.push(rich_text::packet(id, text)?.into());
                    }
                }
            }
            "clear_title" => packets.push(vec![14, u8::from(action["reset"] == true)].into()),
            "tab_text" => {
                let mut packet = rich_text::packet(125, &action["header"])?;
                rich_text::encode(&action["footer"], &mut packet)?;
                packets.push(packet.into());
            }
            "boss_bar" | "remove_boss_bar" => packets.extend(boss_bar(kind, action)?),
            "plugin_message" => {
                let mut packet = vec![24];
                put_string(text(action, "channel")?, &mut packet);
                packet.extend(base64_decode(text(action, "data")?)?);
                packets.push(packet.into());
            }
            "update_commands" => {
                let uuid = Uuid::parse_str(text(action, "player")?)?;
                let level = self.player_level(uuid);
                let names = self.command_names(level);
                let names: Vec<_> = names.iter().map(String::as_str).collect();
                packets.push(packets::command_tree(&names, level).into());
            }
            "fake_block" => {
                let [x, y, z] = position(action)?;
                let block = self.block_state(text(action, "block")?)?;
                packets.push(crate::runtime::block_update(x, y, z, block).into());
            }
            "sound" => {
                // Holder id 0 is followed by the name itself, so any sound works.
                let mut packet = vec![119, 0];
                put_string(&namespaced(text(action, "sound")?), &mut packet);
                packet.push(0);
                put_varint(
                    sound_source(name(action, "source").unwrap_or("master")),
                    &mut packet,
                );
                for axis in point(action)? {
                    packet.extend_from_slice(&((axis * 8.0) as i32).to_be_bytes());
                }
                for field in ["volume", "pitch"] {
                    packet.extend_from_slice(&(number(action, field)? as f32).to_be_bytes());
                }
                packet.extend_from_slice(&(Uuid::new_v4().as_u128() as i64).to_be_bytes());
                packets.push(packet.into());
            }
            "stop_sound" => {
                let (source, sound) = (name(action, "source"), name(action, "sound"));
                let mut packet = vec![
                    121,
                    u8::from(source.is_some()) | u8::from(sound.is_some()) << 1,
                ];
                if let Some(source) = source {
                    put_varint(sound_source(source), &mut packet);
                }
                if let Some(sound) = sound {
                    put_string(&namespaced(sound), &mut packet);
                }
                packets.push(packet.into());
            }
            "player_weather" => {
                let rain = action["rain"] == true;
                packets.push(packets::game_event(if rain { 1 } else { 2 }, 0.0).into());
                packets.push(packets::game_event(7, f32::from(u8::from(rain))).into());
            }
            "particle" => packets.push(super::entities::particle(self, action)?.into()),
            "world_event" => packets.push(super::entities::world_event(self, action)?.into()),
            "compass" => {
                let [x, y, z] = position(action)?;
                packets.push(packets::default_spawn(x, y, z).into());
            }
            "set_slot" => {
                let slot = usize::try_from(integer(action, "slot")?)?;
                let item = self.paper_item(&action["item"])?;
                let uuid = Uuid::parse_str(text(action, "player")?)?;
                pending
                    .items
                    .entry(uuid)
                    .or_default()
                    .slots
                    .insert(slot, item);
                return Ok(true);
            }
            "set_ender_slot" => {
                let slot = usize::try_from(integer(action, "slot")?)?;
                let item = self.paper_item(&action["item"])?;
                let uuid = Uuid::parse_str(text(action, "player")?)?;
                pending
                    .items
                    .entry(uuid)
                    .or_default()
                    .ender
                    .insert(slot, item);
                return Ok(true);
            }
            "set_container_slot" => {
                let slot = usize::try_from(integer(action, "slot")?)?;
                let item = self.paper_item(&action["item"])?;
                let place = (text(action, "dimension")?.to_owned(), position(action)?);
                pending
                    .containers
                    .entry(place)
                    .or_default()
                    .insert(slot, item);
                return Ok(true);
            }
            "update_inventory" => {
                // An empty change still sends everything the player holds.
                let uuid = Uuid::parse_str(text(action, "player")?)?;
                pending.items.entry(uuid).or_default();
                return Ok(true);
            }
            "open_book" => {
                // A client opens the book in its hand, so it holds one for a moment.
                let player = self.paper_target(action)?;
                let inventories = self.inventories.as_ref().ok_or("No inventories")?;
                let (_, held) = inventories.plugin_slots(player.uuid)?;
                let catalog = self.items.as_ref().ok_or("Items are unavailable")?;
                let mut book = vec![20, 0, 0, 0, 36 + held];
                let item = self.paper_item(&action["item"])?;
                zerqon_inventory::encode_server_stack(&item, catalog, &mut book)?;
                packets.push(book.into());
                packets.push(vec![59, 0].into());
                pending.items.entry(player.uuid).or_default();
            }
            "player_time" => {
                let uuid = Uuid::parse_str(text(action, "player")?)?;
                let time = action["time"].as_i64().ok_or("Missing time")?;
                self.players
                    .set_time_of(uuid, time, action["relative"] == true);
                let world = self.world.as_ref().ok_or("No world")?;
                packets.push(world.time_packet_of(uuid)?.into());
            }
            "held_slot" => {
                let slot = u8::try_from(integer(action, "slot")?)?;
                let uuid = Uuid::parse_str(text(action, "player")?)?;
                pending.items.entry(uuid).or_default().held = Some(slot.min(8));
                return Ok(true);
            }
            _ => return Ok(false),
        }
        let uuid = Uuid::parse_str(text(action, "player")?)?;
        pending.packets.entry(uuid).or_default().extend(packets);
        Ok(true)
    }

    async fn paper_change(
        self: &Arc<Self>,
        kind: &str,
        action: &Value,
        verdict: &mut Verdict,
    ) -> Result<()> {
        match kind {
            "set_blocks" => self.paper_blocks(action).await?,
            "settle_blocks" => {
                let mut places = Vec::new();
                for at in action["blocks"]
                    .as_array()
                    .ok_or("Missing blocks")?
                    .chunks_exact(3)
                {
                    let mut place = [0; 3];
                    for (axis, value) in at.iter().enumerate() {
                        let value = value.as_i64().ok_or("Invalid block position")?;
                        place[axis] = i32::try_from(value)?;
                    }
                    places.push(place);
                }
                let world = self.paper_world(action)?;
                places.retain(|at| world.dimension.contains_y(at[1]));
                self.settle(world, places, false).await?;
            }
            "teleport_exact" => {
                let player = self.paper_target(action)?;
                let world = self.paper_world(action)?;
                let to = Position {
                    xyz: point(action)?,
                    yaw: number(action, "yaw")? as f32,
                    pitch: (number(action, "pitch")? as f32).clamp(-90.0, 90.0),
                    on_ground: false,
                };
                if !self
                    .players
                    .teleport_in(player.uuid, Some(world.dimension), to)?
                {
                    return Err("Player cannot be teleported right now".into());
                }
            }
            "update_player" => self.paper_update(action).await?,
            "update_attribute" => self.paper_attribute(action).await?,
            "load_advancements" => {
                let entries = serde_json::from_value(action["entries"].clone())?;
                self.add_advancements(entries, action["persist"] == true)
                    .await?;
            }
            "set_spawn_radius" => self.set_spawn_area(integer(action, "radius")?)?,
            "remove_advancement" => self.drop_advancement(text(action, "advancement")?).await?,
            "award_criterion" | "change_recipes" | "change_statistic" => {
                self.paper_journal(kind, action).await?;
            }
            "kick_component" => {
                let player = self.paper_target(action)?;
                self.players
                    .kick_with(player.uuid, rich_text::packet(32, &action["text"])?.into())?;
                let reason = rich_text::plain(&action["text"]);
                tracing::info!(player = player.name, reason, "Kicked by a plugin");
            }
            "damage" => {
                let id = integer(action, "entity")?;
                let amount = number(action, "amount")? as f32;
                if amount <= 0.0 {
                    return Ok(());
                }
                let Some(player) = self.player_by_entity(id)? else {
                    return self.paper_entity_change(kind, action).await;
                };
                let message = format!("{} died", player.name);
                if self.players.damage_now(
                    player.uuid,
                    amount,
                    &message,
                    "minecraft:generic",
                    true,
                )? {
                    self.players.announce_death(&message)?;
                }
            }
            "remove_entity" | "set_velocity" | "teleport_entity" | "entity_effect"
            | "update_entity" => self.paper_entity_change(kind, action).await?,
            "open_menu" | "menu_items" | "menu_property" | "close_menu" | "open_station" => {
                self.paper_menu(kind, action).await?;
            }
            "list_name" => {
                let uuid = Uuid::parse_str(text(action, "player")?)?;
                let name = Some(&action["name"]).filter(|name| !name.is_null());
                self.players.set_list_name(uuid, name)?;
            }
            "hide_player" => {
                let viewer = Uuid::parse_str(text(action, "player")?)?;
                let other = Uuid::parse_str(text(action, "other")?)?;
                self.players.hide(viewer, other, action["hidden"] == true);
            }
            "set_item_entity" => {
                let id = integer(action, "entity")?;
                let stack = self.paper_item(&action["item"])?.ok_or("Missing item")?;
                for dimension in zerqon_world::Dimension::ALL {
                    if let Some(drops) = self.drops_in(dimension)
                        && drops.plugin_set_item(id, stack.clone()).await?
                    {
                        break;
                    }
                }
            }
            "explode" => {
                let dimension = self.paper_world(action)?.dimension;
                let tnt = self.tnt_in(dimension).ok_or("Explosions are disabled")?;
                let blast = crate::tnt::Blast {
                    power: number(action, "power")? as f32,
                    breaks: action["break_blocks"] == true,
                    fire: action["fire"] == true,
                    source: crate::tnt::Source::Plugin,
                };
                let mut entity = Value::Null;
                if let Some(id) = action["entity"].as_i64() {
                    entity = self.paper_entity(dimension, i32::try_from(id)?)?;
                    if entity.is_null() {
                        let mut lit = tnt.plugin_view().await?.into_iter();
                        entity = lit.find(|tnt| tnt["id"] == id).unwrap_or_default();
                    }
                }
                tnt.explode(point(action)?, blast, &entity).await?;
            }
            "lightning" => {
                let dimension = self.paper_world(action)?.dimension;
                self.strike_lightning(dimension, point(action)?, action["effect"] == true)
                    .await?;
            }
            "world_border" => self.paper_border(action).await?,
            "forced_chunks" => self.paper_forced(action).await?,
            "show_sign" => {
                let player = self.paper_target(action)?;
                let world = self.world_in(player.dimension).ok_or("Unknown world")?;
                let at = position(action)?;
                let front = serde_json::from_value(json!({
                    "lines": action["lines"], "color": action["color"], "glowing": action["glowing"],
                }))?;
                self.show_sign(&player, world, at, front).await?;
            }
            "open_sign" => {
                let player = self.paper_target(action)?;
                let world = self.world_in(player.dimension).ok_or("Unknown world")?;
                let at = position(action)?;
                let (block, record) = world.block_record(at).await?;
                let front = action["front"].as_bool().unwrap_or(true);
                self.open_sign(&player, at, block, record.as_deref(), front)?;
            }
            "set_sign" => {
                let dimension = zerqon_world::Dimension::from_key(text(action, "dimension")?)
                    .ok_or("Unknown world")?;
                self.plugin_sign(dimension, position(action)?, action)
                    .await?;
            }
            "generate_tree" => self.paper_tree(action).await?,
            "add_effect" | "remove_effect" => {
                let id = integer(action, "entity")?;
                let effect = namespaced(text(action, "effect")?);
                let effect = crate::player_data::EFFECTS
                    .iter()
                    .position(|known| *known == effect)
                    .ok_or("Unknown effect")? as u8;
                let player = self
                    .player_by_entity(id)?
                    .ok_or("Only players can get effects so far")?;
                let _gameplay = self.gameplay.read().await;
                if kind == "remove_effect" {
                    let change = EffectChange::Clear(Some(effect));
                    self.players
                        .change_effects(player.uuid, player.id, change)?;
                } else {
                    let level = integer(action, "amplifier")?.clamp(0, 255) as u8;
                    let effects = [(effect, level, integer(action, "duration")?.max(-1))];
                    let change = EffectChange::Apply {
                        effects: &effects,
                        strength: 1.0,
                        flags: if action["particles"] == false { 0 } else { 6 },
                    };
                    self.players
                        .change_effects(player.uuid, player.id, change)?;
                }
            }
            "run_command" => {
                let line = text(action, "command")?;
                for reply in self.builtin_command(Source::Console, line).await? {
                    tracing::info!("{reply}");
                }
            }
            "player_command" => {
                let player = self.paper_target(action)?;
                let source = Source::Player {
                    uuid: player.uuid,
                    session_id: player.id,
                    name: &player.name,
                };
                let replies = Box::pin(self.command(source, text(action, "command")?)).await?;
                let packets: Vec<Bytes> = replies
                    .iter()
                    .map(|line| packets::system_chat(line).into())
                    .collect();
                self.players
                    .dispatch_batches(vec![(player.uuid, player.id, packets)])?;
            }
            "register_command" => {
                let command = text(action, "name")?.to_ascii_lowercase();
                self.commands
                    .lock()
                    .map_err(|_| "command lock poisoned")?
                    .insert(command, (PAPER_OWNER.into(), None));
            }
            "unregister_command" => {
                let command = text(action, "name")?.to_ascii_lowercase();
                self.commands
                    .lock()
                    .map_err(|_| "command lock poisoned")?
                    .retain(|name, (owner, _)| *name != command || owner != PAPER_OWNER);
            }
            "subscribe" => {
                self.paper.subscribe(
                    action["events"]
                        .as_array()
                        .into_iter()
                        .flatten()
                        .filter_map(|event| event.as_str().map(str::to_owned))
                        .collect(),
                );
                self.players.ask_plugins(
                    self.paper_wants("entity_damage"),
                    self.paper_wants("player_death"),
                );
            }
            "reply" => verdict.replies.push(text(action, "text")?.to_owned()),
            "suggestions" => verdict.suggestions.extend(
                action["values"]
                    .as_array()
                    .into_iter()
                    .flatten()
                    .filter_map(|value| value.as_str().map(str::to_owned)),
            ),
            "drop_item" | "throw_item" => {
                let stack = self.paper_item(&action["item"])?.ok_or("Missing item")?;
                let key = zerqon_world::DropKey::new(Uuid::new_v4());
                let (dimension, record) = if kind == "throw_item" {
                    let player = self.paper_target(action)?;
                    let (position, uuid) = (player.position, player.uuid);
                    let record = crate::item_drops::thrown_record(key, stack, position, uuid);
                    (player.dimension, record)
                } else {
                    let position = Position {
                        xyz: point(action)?,
                        yaw: 0.0,
                        pitch: 0.0,
                        on_ground: false,
                    };
                    let mut record = crate::item_drops::death_record(key, stack, position);
                    record.position = position.xyz;
                    if action["scatter"] != true {
                        record.velocity = [0.0, 0.2, 0.0];
                    }
                    (self.paper_world(action)?.dimension, record)
                };
                self.paper_items_drop(dimension, vec![record]).await?;
            }
            "ban" | "pardon" => self.paper_ban(kind, action)?,
            "spawn_entity" => {
                let world = self.paper_world(action)?;
                let kind = zerqon_entities::MobKind::from_name(text(action, "entity_type")?)
                    .ok_or("The server does not have this entity yet")?;
                let mobs = self.mobs_in(world.dimension).ok_or("Mobs are disabled")?;
                mobs.summon(kind, point(action)?).await?;
            }
            _ => return Err("The server does not support this action yet".into()),
        }
        Ok(())
    }

    /// Writes any number of blocks, as many at a time as one transaction takes.
    async fn paper_blocks(&self, action: &Value) -> Result<()> {
        let world = self.paper_world(action)?;
        let palette: Vec<u32> = action["palette"]
            .as_array()
            .ok_or("Missing palette")?
            .iter()
            .map(|block| self.block_state(block.as_str().unwrap_or_default()))
            .collect::<Result<_>>()?;
        let mut edits: BTreeMap<[i32; 3], u32> = BTreeMap::new();
        for entry in action["blocks"]
            .as_array()
            .ok_or("Missing blocks")?
            .chunks_exact(4)
        {
            let part = |index: usize| {
                entry[index]
                    .as_i64()
                    .and_then(|number| i32::try_from(number).ok())
                    .ok_or("Invalid block position")
            };
            let [x, y, z] = [part(0)?, part(1)?, part(2)?];
            let block = *palette
                .get(usize::try_from(part(3)?)?)
                .ok_or("Unknown palette entry")?;
            // Bukkit ignores blocks above and below the world.
            if world.dimension.contains_y(y) {
                edits.insert([x, y, z], block);
            }
        }
        world.edit_many(edits).await?;
        Ok(())
    }

    async fn paper_journal(&self, kind: &str, action: &Value) -> Result<()> {
        let uuid = self.paper_target(action)?.uuid;
        match kind {
            "award_criterion" => {
                let tree = self.players.journals.tree();
                let id = text(action, "advancement")?;
                let index = tree.find(id).ok_or("Unknown advancement")?;
                let chosen = std::collections::BTreeSet::from([index]);
                let criterion = Some(text(action, "criterion")?);
                let grant = action["grant"] == true;
                self.change_progress(uuid, &tree, &chosen, criterion, grant)
                    .await?;
            }
            "change_recipes" => {
                let recipes: Vec<String> = serde_json::from_value(action["recipes"].clone())?;
                let recipes = recipes.iter().map(String::as_str);
                if action["give"] == true {
                    self.unlock_recipes(uuid, recipes).await?;
                } else {
                    self.forget_recipes(uuid, recipes)?;
                }
            }
            _ => {
                let (kind, name) = (text(action, "kind")?, text(action, "name")?);
                let value = integer(action, "value")?;
                self.count_number(kind, name).ok_or("Unknown statistic")?;
                self.set_statistic(uuid, kind, name, value)?;
            }
        }
        Ok(())
    }

    async fn paper_attribute(&self, action: &Value) -> Result<()> {
        let player = self.paper_target(action)?;
        let attribute = zerqon_inventory::attribute_id(text(action, "attribute")?)
            .filter(|id| crate::attributes::player_has(*id))
            .ok_or("Players have no such attribute")?;
        let edit = text(action, "edit")?;
        let value = &action["value"];
        let key = (player.uuid, player.id);
        match edit {
            "base" => {
                let base = value.as_f64().ok_or("Missing base value")?;
                self.edit_attributes(key, move |own| own.set_base(attribute, Some(base)))
                    .await?;
            }
            "remove" => {
                let id = value.as_str().ok_or("Missing modifier")?.to_owned();
                self.edit_attributes(key, move |own| own.remove(attribute, &id))
                    .await?;
            }
            _ => {
                let modifier: zerqon_inventory::Modifier = serde_json::from_value(value.clone())?;
                let transient = edit == "add_transient";
                self.edit_attributes(key, move |own| own.add(attribute, modifier, transient))
                    .await?;
            }
        }
        Ok(())
    }

    async fn paper_update(&self, action: &Value) -> Result<()> {
        let player = self.paper_target(action)?;
        let fields = action["fields"].as_object().ok_or("Missing fields")?;
        let mut experience = None;
        for (field, value) in fields {
            match field.as_str() {
                "gamemode" => {
                    let mode = value.as_str().unwrap_or_default();
                    let line = format!("gamemode {mode} {}", player.name);
                    self.builtin_command(Source::Console, &line).await?;
                }
                "level" | "exp" | "total_exp" => {
                    let inventories = self.inventories.as_ref().ok_or("No inventories")?;
                    let current = match experience {
                        Some(total) => total,
                        None => inventories.plugin_experience(player.uuid)?,
                    };
                    let value = value.as_f64().unwrap_or_default().max(0.0);
                    experience = Some(
                        match field.as_str() {
                            "level" => crate::menus::at_level(current, value as u32),
                            "total_exp" => Some(value as u32),
                            _ => {
                                let level = crate::menus::experience_level(current);
                                let base = crate::menus::at_level(0, level).unwrap_or(0);
                                let next = crate::menus::at_level(0, level + 1).unwrap_or(base);
                                Some(base + (f64::from(next - base) * value.min(0.999)) as u32)
                            }
                        }
                        .ok_or("Experience is too high")?,
                    );
                }
                _ => {
                    if !self
                        .players
                        .plugin_update(player.uuid, player.id, field, value)?
                    {
                        tracing::debug!(field, "A plugin changed a value the server does not keep");
                    }
                }
            }
        }
        if let (Some(experience), Some(inventories)) = (experience, &self.inventories) {
            let change = PluginChange {
                experience: Some(experience),
                ..PluginChange::default()
            };
            inventories
                .plugin_change(player.uuid, player.id, change)
                .await?;
        }
        Ok(())
    }

    pub(super) fn player_by_entity(&self, id: i32) -> Result<Option<PlayerSnapshot>> {
        let mut players = self.players.snapshots()?;
        players.retain(|player| player.id == id);
        Ok(players.pop())
    }

    fn paper_ban(&self, kind: &str, action: &Value) -> Result<()> {
        let mut access = self.access.lock().map_err(|_| "Access lists failed")?;
        let source = name(action, "source").unwrap_or("Plugin");
        let expires = action["expires"].as_i64().map(|time| time / 1000);
        let reason = name(action, "reason");
        if let Some(address) = name(action, "address") {
            let address = address.parse()?;
            if kind == "ban" {
                access.ban_ip(address, source, reason)?;
            } else {
                access.pardon_ip(address)?;
            }
            return Ok(());
        }
        let target = text(action, "name")?;
        if kind == "pardon" {
            access.pardon(target)?;
            return Ok(());
        }
        let (uuid, target) = match Uuid::parse_str(target) {
            Ok(uuid) => (uuid, target.to_owned()),
            Err(_) => access
                .known(target)
                .ok_or("This player has never been here")?,
        };
        access.ban_until(uuid, &target, source, reason, expires)?;
        Ok(())
    }
}

/// The owner of all commands that Bukkit plugins registered. The bridge finds
/// the plugin itself and checks its permissions.
pub(in crate::runtime) const PAPER_OWNER: &str = "java:*paper";

fn decide(verdict: &mut Verdict, kind: &str, action: &Value) -> bool {
    match kind {
        "cancel" => verdict.cancelled = true,
        "no_drops" => verdict.no_drops = true,
        "deny_item" => verdict.deny_item = true,
        "replace_command" => verdict.command = name(action, "command").map(str::to_owned),
        "replace_damage" => verdict.damage = action["amount"].as_f64().map(|amount| amount as f32),
        "replace_lines" => verdict.lines = Some(action["lines"].clone()),
        "keep_blocks" => {
            verdict.kept = serde_json::from_value(action["list"].clone()).unwrap_or_default();
        }
        "replace_explosion" => verdict.explosion = Some(action.clone()),
        "replace_death" => verdict.death = Some(action["death"].clone()),
        "replace_announcement" => verdict.announcement = Some(action["text"].clone()),
        _ => return false,
    }
    true
}

fn namespaced(name: &str) -> String {
    if name.contains(':') {
        name.to_owned()
    } else {
        format!("minecraft:{name}")
    }
}

fn boss_bar(kind: &str, action: &Value) -> Result<Vec<Bytes>> {
    const COLORS: [&str; 7] = ["pink", "blue", "red", "green", "yellow", "purple", "white"];
    const STYLES: [&str; 5] = [
        "solid",
        "segmented_6",
        "segmented_10",
        "segmented_12",
        "segmented_20",
    ];
    let bar = Uuid::parse_str(text(action, "bar")?)?;
    if kind == "remove_boss_bar" {
        return Ok(vec![packets::bossbar_remove(bar).into()]);
    }
    let index = |names: &[&str], field| {
        let value = name(action, field).unwrap_or_default();
        names.iter().position(|name| *name == value).unwrap_or(0) as u8
    };
    let flags = action["flags"].as_array().map_or(0, |flags| {
        flags.iter().fold(0, |bits, flag| {
            bits | match flag.as_str() {
                Some("darken_sky" | "darken_screen") => 1,
                Some("play_boss_music") => 2,
                Some("create_fog" | "create_world_fog") => 4,
                _ => 0,
            }
        })
    });
    // Adding a bar that the client already has replaces it.
    let mut packet = vec![9];
    packet.extend_from_slice(bar.as_bytes());
    packet.push(0);
    rich_text::encode(&action["title"], &mut packet)?;
    let progress = number(action, "progress")?.clamp(0.0, 1.0) as f32;
    packet.extend_from_slice(&progress.to_be_bytes());
    packet.extend_from_slice(&[index(&COLORS, "color"), index(&STYLES, "style"), flags]);
    Ok(vec![packet.into()])
}

fn base64_decode(text: &str) -> Result<Vec<u8>> {
    use base64::Engine;
    Ok(base64::engine::general_purpose::STANDARD.decode(text)?)
}
