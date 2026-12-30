//! /loot, and the small commands that turn, swing and sparkle.
use super::{
    data::Target,
    items::slots,
    select::{Entity, View, block_place, eye_height, look, namespaced, place},
    *,
};
use crate::{
    entity_packets, item_drops, item_text,
    loot::{Cause, Dice, Scene},
    nbt::Nbt,
    snbt,
};
use serde_json::json;
use zerqon_blocks::StateId;
use zerqon_inventory::{Hand, ItemStack, Slot};

/// The stacks of one roll and the table they come from.
struct Haul {
    stacks: Vec<ItemStack>,
    table: Option<String>,
}

impl State {
    pub(super) async fn loot_command(
        &self,
        source: CommandSource<'_>,
        command: &Builtin,
        args: &[String],
    ) -> Result<Vec<String>> {
        let words: Vec<&str> = args.iter().map(String::as_str).collect();
        // The slot count may be left out, so look for the word of the source.
        let from = match words.as_slice() {
            ["give", _, ..] => 2,
            ["insert" | "spawn", _, _, _, ..] => 4,
            ["replace", "entity", _, _, rest @ ..] => {
                4 + usize::from(rest.first().is_some_and(|word| word.parse::<i32>().is_ok()))
            }
            ["replace", "block", _, _, _, _, rest @ ..] => {
                6 + usize::from(rest.first().is_some_and(|word| word.parse::<i32>().is_ok()))
            }
            _ => return usage(command),
        };
        let haul = self.haul(source, command, &args[from..]).await?;
        let stacks = &haul.stacks;
        match words[0] {
            "give" => {
                let players = self.select_players(source, words[1]).await?;
                let inventories = self.inventories.as_ref().ok_or("Inventory unavailable")?;
                for player in &players {
                    let mut left = Vec::new();
                    for stack in stacks {
                        let count = u32::from(stack.count());
                        let rest = inventories
                            .give_stack(player.uuid, player.id, stack.with_count(1)?, count)
                            .await?;
                        if rest > 0 {
                            left.push(stack.with_count(rest as u8)?);
                        }
                    }
                    self.lay_down(player.dimension, player.position.xyz, left)
                        .await?;
                }
            }
            "spawn" => {
                let frame = self.frame(source)?;
                let at = place(&frame, &args[1..4])?;
                self.lay_down(frame.dimension, at, stacks.clone()).await?;
            }
            "insert" => {
                let frame = self.frame(source)?;
                let target = Target::Block(frame.dimension, block_place(&frame, &args[1..4])?);
                self.insert_stacks(&target, stacks).await?;
            }
            _ => {
                let entity = words[1] == "entity";
                let (first, count) = if entity { (3, 4) } else { (5, 6) };
                let slot = words[first];
                let count = match from - count {
                    0 => stacks.len(),
                    _ => usize::try_from(words[count].parse::<i32>()?)?,
                };
                let targets: Vec<_> = if entity {
                    let found = self.select_entities(source, words[2]).await?;
                    let boxed = found.into_iter().map(Box::new);
                    boxed.map(Target::Entity).collect()
                } else {
                    let frame = self.frame(source)?;
                    let at = block_place(&frame, &args[2..5])?;
                    vec![Target::Block(frame.dimension, at)]
                };
                for target in &targets {
                    let selected = self.selected_slot(target)?;
                    let start = slots(slot, selected)?[0];
                    for index in 0..count {
                        let stack = stacks.get(index).cloned();
                        self.put_stack(target, &format!("container.{}", start + index), stack)
                            .await?;
                    }
                }
            }
        }
        outcome(stacks.len());
        let from = haul
            .table
            .map_or_else(String::new, |table| format!(" from loot table {table}"));
        Ok(vec![match stacks.as_slice() {
            [stack] => {
                let catalog = self.items.as_ref().ok_or("Items are unavailable")?;
                let name = &catalog.item(stack.item())?.key;
                format!("Dropped {} {}{from}", stack.count(), gameplay::title(name))
            }
            _ => format!("Dropped {} items{from}", stacks.len()),
        }])
    }

    fn selected_slot(&self, target: &Target) -> Result<usize> {
        Ok(match target {
            Target::Entity(entity) if entity.is_player() => {
                let inventories = self.inventories.as_ref().ok_or("Inventory unavailable")?;
                usize::from(inventories.plugin_slots(entity.uuid)?.1)
            }
            _ => 0,
        })
    }

    /// Items that lie at a place, without a throw.
    pub(super) async fn lay_down(
        &self,
        dimension: Dimension,
        xyz: [f64; 3],
        stacks: Vec<ItemStack>,
    ) -> Result<()> {
        if stacks.is_empty() {
            return Ok(());
        }
        let at = crate::players::Position {
            xyz,
            yaw: 0.0,
            pitch: 0.0,
            on_ground: false,
        };
        let records = stacks.into_iter().map(|stack| {
            let key = zerqon_world::DropKey::new(uuid::Uuid::new_v4());
            let mut record = item_drops::death_record(key, stack, at);
            record.position = xyz;
            record.velocity = [0.0, 0.2, 0.0];
            record
        });
        self.paper_items_drop(dimension, records.collect()).await
    }

    /// Adds to the stacks that a container holds, then fills empty slots.
    async fn insert_stacks(&self, target: &Target, stacks: &[ItemStack]) -> Result<()> {
        let Target::Block(dimension, at) = target else {
            return Err("Expected a block".into());
        };
        let catalog = self.items.as_ref().ok_or("Items are unavailable")?;
        let held = self.stacks_at(target, "container.*").await?;
        let mut now = held.clone();
        for stack in stacks {
            let most = catalog.effective_max_stack(stack)?;
            let mut left = stack.count();
            for slot in now.values_mut().flatten() {
                if left > 0 && slot.same_kind(stack) && slot.count() < most {
                    let more = left.min(most - slot.count());
                    *slot = slot.with_count(slot.count() + more)?;
                    left -= more;
                }
            }
            if left > 0
                && let Some(slot) = now.values_mut().find(|slot| slot.is_none())
            {
                *slot = Some(stack.with_count(left)?);
            }
        }
        now.retain(|slot, stack| held.get(slot) != Some(stack));
        if !now.is_empty() {
            let world = self.world_in(*dimension).ok_or("World unavailable")?;
            world.set_container_slots(self, *at, now).await?;
        }
        Ok(())
    }

    async fn haul(
        &self,
        source: CommandSource<'_>,
        command: &Builtin,
        args: &[String],
    ) -> Result<Haul> {
        let items = self.items.as_deref().ok_or("Items are unavailable")?;
        let frame = self.frame(source)?;
        let words: Vec<&str> = args.iter().map(String::as_str).collect();
        // Everything that has to wait comes first: a roll cannot be paused.
        let victim = match words.as_slice() {
            ["kill", target] => Some(self.select_entity(source, target).await?),
            _ => None,
        };
        let mined = match words.as_slice() {
            ["mine", _, _, _, ..] => {
                let at = block_place(&frame, &args[1..4])?;
                let world = self.world_in(frame.dimension).ok_or("World unavailable")?;
                let found = world.read_many([at]).await?;
                found.get(&at).copied()
            }
            _ => None,
        };
        let mut dice = Dice::random();
        let known = |name: &str| -> Result<String> {
            let name = namespaced(name);
            let short = name.trim_start_matches("minecraft:").to_owned();
            if crate::loot::names_of_tables().any(|table| table == short) {
                Ok(short)
            } else {
                Err(format!("Can't find element '{name}' of type 'minecraft:loot_table'").into())
            }
        };
        let book = self.inventories.as_ref().map(|all| all.crafting());
        let smelt = book.as_ref().map(|book| &book.cooking);
        let biome = |at: [i32; 3]| {
            let world = self.world_in(frame.dimension)?;
            self.data
                .as_deref()?
                .biome_name(world.biome_at(at[0], at[2]))
        };
        let tool = |words: &[&str]| -> Result<Slot> {
            match words {
                [] => Ok(None),
                [hand @ ("mainhand" | "offhand")] => {
                    let holder = frame.entity.as_ref().filter(|entity| entity.is_player());
                    let holder = holder.ok_or("Entity can't hold any items")?;
                    let inventories = self.inventories.as_ref().ok_or("Inventory unavailable")?;
                    let (all, selected) = inventories.plugin_slots(holder.uuid)?;
                    let slot = if *hand == "offhand" {
                        40
                    } else {
                        selected.into()
                    };
                    Ok(all.get(slot).cloned().flatten())
                }
                [item] => Ok(Some(item_text::parse(item, items)?)),
                _ => usage(command).map(|_| None),
            }
        };
        let none: Slot = None;
        let mut cause = Cause {
            items,
            block: None,
            beside: &|_| None,
            tool: &none,
            explosion: None,
            by_entity: frame.entity.is_some(),
            scene: Scene {
                smelt,
                ..Scene::default()
            },
        };
        match words.as_slice() {
            ["loot", table] => {
                let table = known(table)?;
                cause.scene.biome = biome(frame.xyz.map(|v| v.floor() as i32));
                Ok(Haul {
                    stacks: crate::loot::roll(&table, &cause, &mut dice)?,
                    table: Some(format!("minecraft:{table}")),
                })
            }
            ["fish", table, _, _, _, rest @ ..] => {
                let table = known(table)?;
                let at = block_place(&frame, &args[2..5])?;
                let tool = tool(rest)?;
                cause.tool = &tool;
                cause.scene.biome = biome(at);
                if let Some(tool) = &tool {
                    let luck = crate::loot::level(items, tool, "minecraft:luck_of_the_sea")?;
                    cause.scene.luck = f64::from(luck);
                }
                Ok(Haul {
                    stacks: crate::loot::roll(&table, &cause, &mut dice)?,
                    table: Some(format!("minecraft:{table}")),
                })
            }
            ["kill", _] => {
                let target = victim.ok_or("No entity was found")?;
                let nothing = || format!("Entity {} has no loot table", target.name);
                let mobs = self.mobs_in(target.dimension).ok_or_else(nothing)?;
                let (kind, mut death) = mobs.death_of(target.id)?.ok_or_else(nothing)?;
                death.by_player = frame.entity.as_ref().is_some_and(Entity::is_player);
                cause.scene.victim = Some((kind, death));
                let table = format!(
                    "entities/{}",
                    kind.identifier().trim_start_matches("minecraft:")
                );
                Ok(Haul {
                    stacks: crate::loot::roll(&table, &cause, &mut dice)?,
                    table: Some(format!("minecraft:{table}")),
                })
            }
            ["mine", _, _, _, rest @ ..] => {
                let tool = tool(rest)?;
                let blocks = self.blocks.as_ref().ok_or("Blocks are unavailable")?;
                let state = mined.ok_or("That position is not loaded")?;
                cause.block = Some(blocks.state(StateId(state))?);
                cause.tool = &tool;
                Ok(Haul {
                    stacks: crate::loot::block_drops(blocks, &cause, &mut dice)?,
                    table: None,
                })
            }
            _ => usage(command).map(|_| Haul {
                stacks: Vec::new(),
                table: None,
            }),
        }
    }

    /// `/rotate <target> <yaw> <pitch>` or `/rotate <target> facing ...`.
    pub(super) async fn rotate_command(
        &self,
        source: CommandSource<'_>,
        command: &Builtin,
        args: &[String],
    ) -> Result<Vec<String>> {
        let [target, rest @ ..] = args else {
            return usage(command);
        };
        let frame = self.frame(source)?;
        let subject = self.select_entity(source, target).await?;
        let Some(view) = self.view(source, &frame, rest).await? else {
            return usage(command);
        };
        let turn = match view {
            View::Keep => return usage(command),
            View::Turn(turn) => turn,
            View::Face(point) => {
                let mut from = subject.xyz;
                from[1] += eye_height(&subject);
                look(from, point)
            }
        };
        self.move_entity(&subject, subject.dimension, subject.xyz, turn)
            .await?;
        Ok(vec![format!("Rotated {}", subject.name)])
    }

    pub(super) async fn swing_command(
        &self,
        source: CommandSource<'_>,
        command: &Builtin,
        args: &[String],
    ) -> Result<Vec<String>> {
        let (target, hand) = match args {
            [] => ("@s", Hand::Main),
            [target] => (target.as_str(), Hand::Main),
            [target, hand] if hand == "mainhand" => (target.as_str(), Hand::Main),
            [target, hand] if hand == "offhand" => (target.as_str(), Hand::Off),
            _ => return usage(command),
        };
        let mut swung = Vec::new();
        for entity in self.select_entities(source, target).await? {
            if entity.is_player() {
                self.players.swing(entity.uuid, entity.id, hand, false)?;
            } else if !self
                .mobs_in(entity.dimension)
                .is_some_and(|mobs| mobs.contains(entity.id))
            {
                continue;
            }
            let packet = Bytes::from(entity_packets::swing_hand(entity.id, hand));
            // Other players already know of a swing by a player.
            let batches = self.players.snapshots_in(entity.dimension)?;
            let batches = batches
                .into_iter()
                .filter(|viewer| !entity.is_player() || viewer.id == entity.id)
                .map(|viewer| (viewer.uuid, viewer.id, vec![packet.clone()]))
                .collect();
            self.players.dispatch_batches(batches)?;
            swung.push(entity.name);
        }
        outcome(swung.len());
        Ok(vec![match swung.as_slice() {
            [] => return Err("No living entities were found to swing".into()),
            [name] => format!("Made {name} swing an arm"),
            all => format!("Made {} entities swing their arms", all.len()),
        }])
    }

    pub(super) async fn particle_command(
        &self,
        source: CommandSource<'_>,
        command: &Builtin,
        args: &[String],
    ) -> Result<Vec<String>> {
        let Some((particle, rest)) = args.split_first() else {
            return usage(command);
        };
        let frame = self.frame(source)?;
        let (at, rest) = match rest.split_at_checked(3) {
            Some((at, rest)) => (place(&frame, at)?, rest),
            None if rest.is_empty() => (frame.xyz, rest),
            None => return usage(command),
        };
        let mut spread = [0.0; 5];
        let rest = match rest.split_at_checked(5) {
            Some((numbers, rest)) => {
                for (value, word) in spread.iter_mut().zip(numbers) {
                    *value = word.parse::<f64>()?;
                }
                rest
            }
            None if rest.is_empty() => rest,
            None => return usage(command),
        };
        let force = match rest.first().map(String::as_str) {
            None | Some("normal") => false,
            Some("force") => true,
            _ => return usage(command),
        };
        let viewers = match rest {
            [_, viewers] => self.select_players(source, viewers).await?,
            [] | [_] => self.players.snapshots_in(frame.dimension)?,
            _ => return usage(command),
        };
        let [dx, dy, dz, speed, count] = spread;
        if !(0.0..=16_384.0).contains(&count) || speed < 0.0 {
            return usage(command);
        }
        let (name, options) = match particle.find('{') {
            Some(at) => (&particle[..at], Some(snbt::parse(&particle[at..])?)),
            None => (particle.as_str(), None),
        };
        let name = namespaced(name);
        let action = json!({
            "particle": name, "force": force, "x": at[0], "y": at[1], "z": at[2],
            "dx": dx, "dy": dy, "dz": dz, "speed": speed, "count": count as i32,
            "data": particle_options(&name, options.as_ref())?,
        });
        let packet = Bytes::from(crate::runtime::paper::particle(self, &action)?);
        let reach: f64 = if force { 512.0 } else { 32.0 };
        let batches: Vec<_> = viewers
            .into_iter()
            .filter(|viewer| {
                viewer.dimension == frame.dimension
                    && select::distance_squared(viewer.position.xyz, at) <= reach.powi(2)
            })
            .map(|viewer| (viewer.uuid, viewer.id, vec![packet.clone()]))
            .collect();
        if batches.is_empty() {
            return Err("The particle was not visible for anybody".into());
        }
        outcome(batches.len());
        self.players.dispatch_batches(batches)?;
        Ok(vec![format!(
            "Displaying particle {}",
            gameplay::title(&name)
        )])
    }
}

/// Turns the options in braces into what the packet writer reads.
fn particle_options(name: &str, options: Option<&Nbt>) -> Result<serde_json::Value> {
    let empty = Nbt::Compound(Default::default());
    let options = options.unwrap_or(&empty).json();
    let need = |field: &str| -> Result<&serde_json::Value> {
        let value = &options[field];
        if value.is_null() {
            return Err(format!("No key {field} in the options of {name}").into());
        }
        Ok(value)
    };
    let color = |value: &serde_json::Value| -> Result<i64> {
        if let Some(parts) = value.as_array() {
            let part = |index: usize| parts.get(index).and_then(serde_json::Value::as_f64);
            let mut color = 0_i64;
            // Red, green and blue from 0 to 1; a fourth part is the opacity.
            for index in 0..3 {
                let part = part(index).ok_or("A color has three numbers")?;
                color = color << 8 | (part.clamp(0.0, 1.0) * 255.0).round() as i64;
            }
            let opacity = part(3).unwrap_or(1.0).clamp(0.0, 1.0) * 255.0;
            return Ok(i64::from(
                ((opacity.round() as i64) << 24 | color) as u32 as i32,
            ));
        }
        Ok(value.as_i64().ok_or("A color is a number or three parts")?)
    };
    Ok(match name.trim_start_matches("minecraft:") {
        "block" | "block_marker" | "falling_dust" | "dust_pillar" | "block_crumble" => {
            let state = need("block_state")?;
            let block = match state.as_str() {
                Some(name) => name.to_owned(),
                None => {
                    let name = state["Name"].as_str().ok_or("A block state has a Name")?;
                    let properties: Vec<_> = state["Properties"]
                        .as_object()
                        .into_iter()
                        .flatten()
                        .map(|(name, value)| match value.as_str() {
                            Some(value) => format!("{name}={value}"),
                            None => format!("{name}={value}"),
                        })
                        .collect();
                    format!("{name}[{}]", properties.join(","))
                }
            };
            json!({ "block": block })
        }
        "dust" => json!({"color": color(need("color")?)?, "scale": need("scale")?}),
        "dust_color_transition" => json!({
            "color": color(need("from_color")?)?,
            "to_color": color(need("to_color")?)?,
            "scale": need("scale")?,
        }),
        "entity_effect" | "tinted_leaves" | "flash" => json!({"color": color(need("color")?)?}),
        "effect" | "instant_effect" => match &options["color"] {
            serde_json::Value::Null => json!({"color": -1}),
            value => json!({"color": color(value)?}),
        },
        "item" => {
            let item = need("item")?;
            let id = item.as_str().or_else(|| item["id"].as_str());
            json!({"item": {"id": namespaced(id.ok_or("An item has an id")?), "count": 1}})
        }
        "sculk_charge" => json!({"value": need("roll")?}),
        "shriek" => json!({"value": need("delay")?}),
        "dragon_breath" => json!({"value": options["power"].as_f64().unwrap_or(1.0)}),
        "vibration" => {
            let to = need("destination")?;
            json!({"block_target": to["pos"], "duration": need("arrival_in_ticks")?})
        }
        "trail" => json!({
            "target": need("target")?,
            "color": color(need("color")?)?,
            "duration": need("duration")?,
        }),
        _ => json!({}),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn particle_options_follow_the_command_syntax() {
        let read =
            |name: &str, text: &str| particle_options(name, Some(&snbt::parse(text).unwrap()));
        let dust = read("minecraft:dust", "{color:[1.0,0.0,0.5],scale:2.0}").unwrap();
        assert_eq!(dust["color"], 0xffff_0080_u32 as i32);
        assert_eq!(dust["scale"], 2.0);
        let block = "{block_state:{Name:\"stone_slab\",Properties:{type:\"top\"}}}";
        let block = read("minecraft:block", block).unwrap();
        assert_eq!(block["block"], "stone_slab[type=top]");
        assert!(particle_options("minecraft:dust", None).is_err());
        assert_eq!(
            particle_options("minecraft:flame", None).unwrap(),
            json!({})
        );
    }
}
