//! What Bukkit plugins can ask while one of their callbacks runs.
use super::*;
use crate::{player_store::encode_stack, runtime::World, server_queries::block_text};
use std::{collections::BTreeMap, time::Instant};
use zerqon_blocks::StateId;
use zerqon_inventory::Slot;
use zerqon_world::Dimension;

pub(super) fn text<'a>(value: &'a Value, name: &str) -> Result<&'a str> {
    Ok(value[name]
        .as_str()
        .ok_or_else(|| format!("Missing {name}"))?)
}
pub(super) fn integer(value: &Value, name: &str) -> Result<i32> {
    Ok(value[name]
        .as_i64()
        .and_then(|number| i32::try_from(number).ok())
        .ok_or_else(|| format!("Missing {name}"))?)
}
pub(super) fn position(value: &Value) -> Result<[i32; 3]> {
    Ok([
        integer(value, "x")?,
        integer(value, "y")?,
        integer(value, "z")?,
    ])
}

/// Milliseconds since 1970 of a time in a ban list; "forever" is null.
fn milliseconds(time: &str) -> Value {
    crate::access::parse_time(time).map_or(Value::Null, |seconds| json!(seconds * 1000))
}

impl State {
    pub(super) fn paper_world(&self, value: &Value) -> Result<&Arc<World>> {
        let name = text(value, "dimension")?;
        let world = Dimension::from_key(name).and_then(|dimension| self.world_in(dimension));
        Ok(world.ok_or_else(|| format!("Unknown world: {name}"))?)
    }

    fn paper_items(&self, slots: &[Slot]) -> Result<Vec<Value>> {
        let catalog = self.items.as_ref().ok_or("Items are unavailable")?;
        slots
            .iter()
            .map(|slot| Ok(serde_json::to_value(encode_stack(slot, catalog)?)?))
            .collect()
    }

    pub(super) async fn paper_query(&self, query: &Value) -> Result<Value> {
        match text(query, "query")? {
            "online_players" => {
                let mut players = Vec::new();
                for player in self.players.snapshots()? {
                    // Somebody may leave between the two reads.
                    if let Ok(context) = self.player_context(player.uuid, Some(player.id)).await {
                        players.push(context.player);
                    }
                }
                Ok(json!({ "players": players }))
            }
            "worlds" => {
                let mut worlds = self.queries.worlds.to_vec();
                for world in &mut worlds {
                    if let Some(level) = Dimension::from_key(&world.dimension)
                        .and_then(|dimension| self.world_in(dimension))
                    {
                        world.spawn = level.native_spawn();
                    }
                }
                Ok(json!({ "worlds": worlds }))
            }
            "section" => self.paper_section(query).await,
            "player_state" => self.paper_player(query),
            "world_state" => self.paper_world_state(query),
            "biome" => {
                let world = self.paper_world(query)?;
                let biome = world.biome_at(integer(query, "x")?, integer(query, "z")?);
                let name = self.data.as_ref().and_then(|data| data.biome_name(biome));
                Ok(json!({ "biome": name.unwrap_or("minecraft:plains") }))
            }
            "light" => {
                let [sky, block] = self.paper_world(query)?.light_at(position(query)?).await?;
                Ok(json!({ "sky": sky, "block": block }))
            }
            "drops" => {
                let name = text(query, "block")?;
                let blocks = self.blocks.as_ref().ok_or("Blocks are unavailable")?;
                let block = blocks.state(zerqon_blocks::StateId(self.block_state(name)?))?;
                let catalog = self.items.as_ref().ok_or("Items are unavailable")?;
                let tool = match query.get("tool") {
                    Some(tool) => self.paper_item(tool)?,
                    None => None,
                };
                let digger = crate::mining::Digger::STANDING;
                let harvests = crate::mining::profile(block, &tool, catalog, digger)?.harvests;
                let mut drops = Vec::new();
                if harvests || query.get("tool").is_none() {
                    let cause = crate::loot::Cause {
                        items: catalog,
                        block: Some(block),
                        beside: &|_| None,
                        tool: &tool,
                        explosion: None,
                        by_entity: true,
                        scene: Default::default(),
                    };
                    let mut dice = crate::loot::Dice::random();
                    drops = crate::loot::block_drops(blocks, &cause, &mut dice)?;
                }
                let drops: Vec<_> = drops.into_iter().map(Some).collect();
                Ok(json!({ "items": self.paper_items(&drops)? }))
            }
            "entities" => {
                let world = self.paper_world(query)?;
                Ok(json!({ "entities": self.paper_entities(world.dimension).await? }))
            }
            "inventory" => {
                let uuid = Uuid::parse_str(text(query, "uuid")?)?;
                let inventories = self
                    .inventories
                    .as_ref()
                    .ok_or("Inventories are unavailable")?;
                let (slots, held) = inventories.plugin_slots(uuid)?;
                Ok(json!({ "items": self.paper_items(&slots)?, "held": held }))
            }
            "ender_chest" => {
                let uuid = Uuid::parse_str(text(query, "uuid")?)?;
                let inventories = self
                    .inventories
                    .as_ref()
                    .ok_or("Inventories are unavailable")?;
                let slots = inventories.plugin_ender_chest(uuid)?;
                Ok(json!({ "items": self.paper_items(&slots)? }))
            }
            "container" => {
                let world = self.paper_world(query)?;
                let position = position(query)?;
                let [x, y, z] = position;
                let chunk = world.chunk(x.div_euclid(16), z.div_euclid(16)).await?;
                let (x, z) = (x.rem_euclid(16) as u8, z.rem_euclid(16) as u8);
                let kind = chunk
                    .get_block(x, y, z)
                    .and_then(|block| self.data.as_ref()?.container_key(block))
                    .ok_or("This block holds no items")?;
                let slots = match chunk.block_entity(x, y, z) {
                    Some(bytes) => {
                        let catalog = self.items.as_ref().ok_or("Items are unavailable")?;
                        crate::menus::decode_container_state(
                            bytes,
                            world.storage().uuid()?,
                            position,
                            kind,
                            catalog,
                        )?
                        .0
                    }
                    None => vec![None; crate::menus::container_slots(kind)],
                };
                Ok(json!({ "items": self.paper_items(&slots)? }))
            }
            "sign" => {
                let dimension = self.paper_world(query)?.dimension;
                self.sign_view(dimension, position(query)?).await
            }
            "advancements" => Ok(self.paper_advancements()),
            "recipes" => {
                let inventories = self.inventories.as_ref().ok_or("Recipes are unavailable")?;
                let crafting = inventories.crafting();
                let names: Vec<_> = crafting.book.names().collect();
                Ok(json!({ "recipes": names }))
            }
            "journal" => {
                let uuid = Uuid::parse_str(text(query, "uuid")?)?;
                let part = text(query, "part")?.to_owned();
                let id = query["advancement"].as_str().unwrap_or_default().to_owned();
                self.any_journal(uuid, move |journal| match part.as_str() {
                    "statistics" => json!({ "statistics": journal.counts }),
                    "recipes" => json!({ "recipes": journal.recipes.known }),
                    _ => json!({ "criteria": journal.progress.reached(&id) }),
                })
                .await
            }
            "server_info" => self.paper_server(),
            "block_facts" => self.paper_block_facts(),
            "item_facts" => self.paper_item_facts(),
            other => Err(format!("Unknown query: {other}").into()),
        }
    }

    async fn paper_section(&self, query: &Value) -> Result<Value> {
        let world = self.paper_world(query)?;
        let [x, section, z] = position(query)?;
        let blocks = self.blocks.as_ref().ok_or("Blocks are unavailable")?;
        let bottom = section * 16;
        let mut palette = Vec::new();
        let mut known: BTreeMap<u32, usize> = BTreeMap::new();
        let mut runs: Vec<usize> = Vec::new();
        let chunk = if world.dimension.contains_y(bottom) {
            Some(world.chunk(x, z).await?)
        } else {
            None
        };
        for index in 0..4096_i32 {
            let block = chunk
                .as_ref()
                .and_then(|chunk| {
                    chunk.get_block(
                        (index & 15) as u8,
                        bottom + (index >> 8),
                        (index >> 4 & 15) as u8,
                    )
                })
                .unwrap_or(blocks.air().0);
            let entry = match known.get(&block) {
                Some(entry) => *entry,
                None => {
                    palette.push(block_text(blocks.state(StateId(block))?));
                    known.insert(block, palette.len() - 1);
                    palette.len() - 1
                }
            };
            match runs.as_mut_slice() {
                [.., count, last] if *last == entry => *count += 1,
                _ => runs.extend([1, entry]),
            }
        }
        Ok(json!({ "palette": palette, "runs": runs }))
    }

    fn paper_player(&self, query: &Value) -> Result<Value> {
        let uuid = Uuid::parse_str(text(query, "uuid")?)?;
        let mut state = self
            .players
            .plugin_view(uuid)?
            .ok_or("Player is not connected")?;
        if let Some(total) = self
            .inventories
            .as_ref()
            .and_then(|inventories| inventories.plugin_experience(uuid).ok())
        {
            let (level, progress) = crate::menus::experience_bar(total);
            state["level"] = json!(level);
            state["exp"] = json!(progress);
            state["total_exp"] = json!(total);
        }
        if let Some(address) = self
            .addresses
            .lock()
            .ok()
            .and_then(|addresses| addresses.get(&uuid).copied())
        {
            state["address"] = json!(address.to_string());
            state["port"] = json!(0);
        }
        state["view_distance"] = json!(self.properties.view_distance);
        Ok(json!({ "state": state }))
    }

    fn paper_world_state(&self, query: &Value) -> Result<Value> {
        let world = self.paper_world(query)?;
        // The sky is shared, so other worlds show the time of the overworld.
        let sky = self.world.as_ref().unwrap_or(world);
        let mut state = sky.sky_state()?;
        if world.dimension != Dimension::Overworld {
            state["rain"] = json!(false);
            state["thunder"] = json!(false);
        }
        // JSON numbers lose digits of a 64 bit seed in some readers.
        state["seed"] = json!((world.seed as i64).to_string());
        state["difficulty"] = json!(self.players.difficulty().key());
        state["rules"] = self.players.rules.plugin_view();
        state["border"] = world.border_view();
        state["forced"] = world.forced_view();
        Ok(state)
    }

    async fn paper_entities(&self, dimension: Dimension) -> Result<Vec<Value>> {
        let mut entities = Vec::new();
        if let Some(mobs) = self.mobs_in(dimension) {
            entities.extend(mobs.plugin_view()?);
        }
        if let Some(drops) = self.drops_in(dimension) {
            entities.extend(drops.plugin_view().await?);
        }
        if let Some(tnt) = self.tnt_in(dimension) {
            entities.extend(tnt.plugin_view().await?);
        }
        for entity in &mut entities {
            entity["dimension"] = json!(dimension.key());
        }
        Ok(entities)
    }

    fn paper_server(&self) -> Result<Value> {
        let properties = &self.properties;
        let now = Instant::now();
        let (tps, mspt) = {
            let stats = self.stats.lock().map_err(|_| "Tick statistics failed")?;
            let window = |seconds| {
                stats
                    .history
                    .tps(now, std::time::Duration::from_secs(seconds))
                    .min(20.0)
            };
            let mspt = stats
                .history
                .durations(now, std::time::Duration::from_secs(10))
                .map_or(0.0, |durations| durations.average);
            ([window(60), window(300), window(900)], mspt)
        };
        let operators: Vec<_> = self
            .operators
            .lock()
            .map_err(|_| "Operator registry failed")?
            .entries()
            .map(|entry| json!({"uuid": entry.uuid, "name": entry.name}))
            .collect();
        let access = self.access.lock().map_err(|_| "Access lists failed")?;
        let banned: Vec<_> = access
            .banned_players()
            .into_iter()
            .map(|ban| {
                json!({
                    "uuid": ban.uuid, "name": ban.name, "reason": ban.reason, "source": ban.source,
                    "created": milliseconds(&ban.created), "expires": milliseconds(&ban.expires),
                })
            })
            .collect();
        let addresses: Vec<_> = access
            .banned_ips()
            .into_iter()
            .map(|ban| {
                json!({
                    "name": ban.ip, "reason": ban.reason, "source": ban.source,
                    "created": milliseconds(&ban.created), "expires": milliseconds(&ban.expires),
                })
            })
            .collect();
        let banned_addresses: Vec<_> = access.banned_ips().iter().map(|ban| &ban.ip).collect();
        Ok(json!({
            "max_players": properties.max_players,
            "port": properties.port,
            "ip": properties.address,
            "advancements": self.players.journals.version.load(Ordering::Relaxed),
            "view_distance": properties.view_distance,
            "simulation_distance": properties.view_distance,
            "online_mode": properties.online_mode,
            "whitelist": access.whitelist_enabled(),
            "allow_flight": properties.allow_flight,
            "hardcore": false,
            "generate_structures": properties.generate_structures,
            "spawn_protection": self.memory.spawn_area.load(Ordering::Relaxed),
            "default_gamemode": properties.game_mode.name(),
            "motd": properties.motd,
            "tps": tps,
            "mspt": mspt,
            "operators": operators,
            "whitelisted": access.whitelisted(),
            "banned": banned,
            "address_bans": addresses,
            "banned_addresses": banned_addresses,
            "commands": self.command_names(4),
        }))
    }

    fn paper_block_facts(&self) -> Result<Value> {
        let blocks = self.blocks.as_ref().ok_or("Blocks are unavailable")?;
        let none = BTreeMap::new();
        let mut facts = Vec::new();
        for (name, hardness) in crate::mining::hardness() {
            let Ok(id) = blocks.resolve(name, &none) else {
                continue;
            };
            let state = blocks.state(id)?;
            let shape = state.collision().unwrap_or(&[]);
            let collides = !shape.is_empty();
            let full = shape
                .iter()
                .any(|part| part.min == [0.0; 3] && part.max == [1.0; 3]);
            let see_through = ["glass", "leaves", "ice", "barrier", "spawner", "slime"]
                .iter()
                .any(|part| name.contains(part));
            let flags = (u8::from(collides) * 3) | (u8::from(full && !see_through) << 2);
            let resistance = state.blast_resistance();
            let name = name.strip_prefix("minecraft:").unwrap_or(name);
            facts.push(json!([name, flags, hardness, resistance]));
        }
        Ok(json!({ "blocks": facts }))
    }

    fn paper_advancements(&self) -> Value {
        let tree = self.players.journals.tree();
        let icon = |shown: &crate::advancements::Display| {
            let items = self.items.as_ref()?;
            let icon = self.paper_items(&[Some(shown.item(items).ok()?)]);
            icon.ok()?.pop()
        };
        let list = tree.list.iter().map(|one| {
            let display = one.display.as_ref().map(|shown| {
                json!({
                    "title": shown.title, "description": shown.description,
                    "icon": icon(shown), "frame": format!("{:?}", shown.frame).to_uppercase(),
                    "toast": shown.toast, "announce": shown.announces,
                    "hidden": shown.hidden, "background": shown.background,
                })
            });
            let parent = one.parent.map(|parent| &tree.list[parent].id);
            let criteria: Vec<_> = one.criteria.iter().map(|known| &known.name).collect();
            json!({
                "id": one.id, "parent": parent, "display": display,
                "criteria": criteria, "requirements": one.requirements,
            })
        });
        json!({ "advancements": list.collect::<Vec<_>>() })
    }

    fn paper_item_facts(&self) -> Result<Value> {
        let catalog = self.items.as_ref().ok_or("Items are unavailable")?;
        let mut items = serde_json::Map::new();
        for id in 0..catalog.item_count() {
            let id = zerqon_inventory::ItemId(u32::try_from(id)?);
            let item = catalog.item(id)?;
            let one = zerqon_inventory::ItemStack::new(id, 1, Default::default())?;
            let modifiers = catalog.attribute_modifiers(&one);
            items.insert(
                item.key.trim_start_matches("minecraft:").to_owned(),
                json!({
                    "modifiers": modifiers,
                    "stack": item.max_stack,
                    "damage": item.max_damage.unwrap_or(0),
                    "food": catalog.food(id).map_or(0, |food| food.nutrition),
                    "fuel": if catalog.is_cooking_fuel(id) { 200 } else { 0 },
                }),
            );
        }
        let usual = crate::attributes::Sheet::default();
        let attributes: serde_json::Map<_, _> = (0u8..)
            .zip(zerqon_inventory::ATTRIBUTES)
            .filter(|(id, _)| crate::attributes::player_has(*id))
            .map(|(id, (name, _, least, most))| {
                (name.to_owned(), json!([usual.base(id), least, most]))
            })
            .collect();
        Ok(json!({ "items": items, "attributes": attributes }))
    }
}
