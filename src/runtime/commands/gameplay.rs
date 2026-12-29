use super::*;
use crate::{
    entity_packets, packets,
    players::{EffectChange, PlayerSnapshot},
};
use bytes::Bytes;
use uuid::Uuid;
use zerqon_protocol::codec::{put_string, put_varint};

fn key(name: &str) -> String {
    if name.contains(':') {
        name.to_owned()
    } else {
        format!("minecraft:{name}")
    }
}

fn effect(name: &str) -> Result<u8> {
    let id = key(name);
    Ok(crate::player_data::EFFECTS
        .iter()
        .position(|&s| s == id)
        .ok_or("Unknown effect")? as u8)
}

fn source_id(label: &str) -> Result<u8> {
    let labels = [
        "master", "music", "record", "weather", "block", "hostile", "neutral", "player", "ambient",
        "voice",
    ];
    Ok(labels
        .iter()
        .position(|&s| s == label)
        .ok_or("Unknown sound category")? as u8)
}

fn number(v: &str, base: f64) -> Result<f64> {
    let n = match v.strip_prefix('~') {
        Some("") => base,
        Some(delta) => base + delta.parse::<f64>()?,
        None => v.parse::<f64>()?,
    };
    if !n.is_finite() || n.abs() > 30_000_000. {
        return Err("Number outside the allowed range".into());
    }
    Ok(n)
}

fn coordinate(args: &[String], origin: [f64; 3]) -> Result<[f64; 3]> {
    let [x, y, z] = args else {
        return Err("Expected three coordinates".into());
    };
    Ok([
        number(x, origin[0])?,
        number(y, origin[1])?,
        number(z, origin[2])?,
    ])
}

/// Only plain text and presentation attributes are accepted. Never turn
/// arbitrary input into binary NBT, click actions or a command to execute.
fn component(raw: &str, out: &mut Vec<u8>) -> Result<()> {
    if raw.starts_with('{') {
        let json: serde_json::Value = serde_json::from_str(raw)?;
        let map = json.as_object().ok_or("Expected a text component")?;
        if !map.contains_key("text") {
            return Err("A text component needs text".into());
        }
        out.push(10);
        for (k, v) in map {
            let tag = match k.as_str() {
                "text" | "color" => 8,
                "bold" | "italic" | "underlined" | "strikethrough" | "obfuscated" => 1,
                _ => return Err("Unsupported text style".into()),
            };
            out.push(tag);
            out.extend_from_slice(&(k.len() as u16).to_be_bytes());
            out.extend_from_slice(k.as_bytes());
            if tag == 1 {
                out.push(v.as_bool().ok_or("Expected true or false")? as u8);
            } else {
                let s = v.as_str().ok_or("Expected a string")?;
                if k == "color"
                    && !matches!(
                        s,
                        "black"
                            | "dark_blue"
                            | "dark_green"
                            | "dark_aqua"
                            | "dark_red"
                            | "dark_purple"
                            | "gold"
                            | "gray"
                            | "dark_gray"
                            | "blue"
                            | "green"
                            | "aqua"
                            | "red"
                            | "light_purple"
                            | "yellow"
                            | "white"
                    )
                    && !(s.len() == 7
                        && s.starts_with('#')
                        && s[1..].bytes().all(|c| c.is_ascii_hexdigit()))
                {
                    return Err("Unknown color".into());
                }
                let at = out.len();
                packets::text_component(s, out);
                out.remove(at);
            }
        }
        out.push(0);
    } else if raw.starts_with('"') {
        packets::text_component(&serde_json::from_str::<String>(raw)?, out)
    } else {
        packets::text_component(raw, out)
    }
    Ok(())
}

fn text_packet(name: &str, args: &[String]) -> Result<Bytes> {
    let mut packet = Vec::new();
    if name == "tellraw" {
        packet.push(124);
        component(&args.join(" "), &mut packet)?;
        packet.push(0);
    } else {
        let (action, values) = args.split_first().ok_or("Expected a title action")?;
        match action.as_str() {
            "clear" | "reset" if values.is_empty() => {
                packet.extend_from_slice(&[14, u8::from(action == "reset")])
            }
            "times" if values.len() == 3 => {
                packet.push(117);
                for raw in values {
                    let n = raw.parse::<u32>()?;
                    packet.extend_from_slice(&i32::try_from(n)?.to_be_bytes());
                }
            }
            "title" | "subtitle" | "actionbar" if !values.is_empty() => {
                packet.push(match action.as_str() {
                    "title" => 116,
                    "subtitle" => 114,
                    _ => 89,
                });
                component(&values.join(" "), &mut packet)?;
            }
            _ => return Err("Expected title, subtitle, actionbar, times, clear or reset".into()),
        }
    }
    Ok(packet.into())
}

fn particle_id(name: &str) -> Result<i32> {
    Ok(match name.strip_prefix("minecraft:").unwrap_or(name) {
        "angry_villager" => 0,
        "ash" => 94,
        "bubble" => 3,
        "campfire_cosy_smoke" => 87,
        "cloud" => 11,
        "crit" => 13,
        "damage_indicator" => 14,
        "electric_spark" => 113,
        "enchant" => 26,
        "enchanted_hit" => 25,
        "end_rod" => 27,
        "explosion" => 30,
        "explosion_emitter" => 29,
        "flame" => 39,
        "glow" => 110,
        "happy_villager" => 53,
        "heart" => 55,
        "large_smoke" => 65,
        "lava" => 66,
        "note" => 68,
        "poof" => 69,
        "portal" => 70,
        "rain" => 71,
        "reverse_portal" => 101,
        "smoke" => 72,
        "snowflake" => 104,
        "soul" => 51,
        "soul_fire_flame" => 50,
        "spit" => 75,
        "splash" => 80,
        "sweep_attack" => 77,
        "totem_of_undying" => 78,
        "underwater" => 79,
        "wax_off" => 112,
        "wax_on" => 111,
        "white_ash" => 102,
        "witch" => 81,
        _ => return Err("Unknown or parameterized particle".into()),
    })
}

impl State {
    pub(super) async fn world_settings_command(
        &self,
        source: CommandSource<'_>,
        command: &Builtin,
        args: &[String],
    ) -> Result<Vec<String>> {
        use crate::runtime::rules::{Edit, Rule};
        let world = self.world.as_ref().ok_or("World unavailable")?;
        if command.name == "gamerule" {
            if !(1..=2).contains(&args.len()) {
                return usage(command);
            }
            let rule = Rule::from_name(&args[0]).ok_or("Unknown game rule")?;
            if let Some(raw) = args.get(1) {
                let value = rule.parse(raw)?;
                world.save_rule(Edit::Value(rule, value)).await?;
                if matches!(rule, Rule::Time) {
                    world.players.broadcast(world.time_packet()?.into())?;
                }
            }
            let message = format!(
                "{} = {}",
                rule.key(),
                rule.display(self.players.rules.get(rule))
            );
            return Ok(vec![message]);
        }
        let world_spawn = command.name == "setworldspawn";
        let (dim, origin) = self.command_origin(source)?;
        if dim != Dimension::Overworld {
            return Err("Use this command in the Overworld".into());
        }
        let parameters = if world_spawn {
            args
        } else {
            args.get(1..).unwrap_or_default()
        };
        if !(matches!(parameters.len(), 0 | 3) || world_spawn && parameters.len() == 4) {
            return usage(command);
        }
        let pos = if parameters.is_empty() {
            origin
        } else {
            coordinate(&parameters[..3], origin)?
        };
        let position = pos.map(|x| x.floor() as i32);
        let [x, y, z] = position;
        if !dim.contains_y(y) {
            return Err("Spawn is outside the world height".into());
        }
        world.chunk(x.div_euclid(16), z.div_euclid(16)).await?;
        if world_spawn {
            let yaw = parameters
                .get(3)
                .map_or(Ok(0.), |angle| number(angle, 0.))? as f32;
            world
                .save_rule(Edit::Spawn(zerqon_world::SpawnPoint {
                    dimension: dim.key().into(),
                    position,
                    yaw,
                    pitch: 0.,
                }))
                .await?;
            world
                .players
                .broadcast(packets::world_spawn(dim.key(), position, [yaw, 0.]).into())?;
            Ok(vec![format!("Set world spawn to {x}, {y}, {z}")])
        } else {
            let players = self.select_players(source, args.first().map_or("@s", String::as_str))?;
            let inventory = self.inventories.as_ref().ok_or("Inventory unavailable")?;
            for p in &players {
                inventory.set_spawnpoint(p.uuid, p.id, position).await?;
            }
            Ok(vec![format!(
                "Set spawn point to {x}, {y}, {z} for {} player(s)",
                players.len()
            )])
        }
    }

    fn command_origin(&self, source: CommandSource<'_>) -> Result<(Dimension, [f64; 3])> {
        if matches!(source, CommandSource::Console) {
            let spawn = self.world.as_ref().ok_or("World unavailable")?.spawn();
            return Ok((Dimension::Overworld, spawn.position.map(f64::from)));
        }
        let p = self.source_player(source)?;
        Ok((p.dimension, p.position.xyz))
    }

    pub(super) fn select_players(
        &self,
        source: CommandSource<'_>,
        name: &str,
    ) -> Result<Vec<PlayerSnapshot>> {
        let list = match name {
            "@s" => vec![self.source_player(source)?],
            "@a" => self.players.snapshots()?,
            "@p" | "@r" => {
                let (dimension, origin) = self.command_origin(source)?;
                let mut players = self.players.snapshots_in(dimension)?;
                if players.is_empty() {
                    return Err("No players found".into());
                }
                let index = if name == "@r" {
                    Uuid::new_v4().as_u128() as usize % players.len()
                } else {
                    let distance = |p: &PlayerSnapshot| {
                        p.position
                            .xyz
                            .iter()
                            .zip(origin)
                            .map(|(a, b)| (a - b).powi(2))
                            .sum::<f64>()
                    };
                    players
                        .iter()
                        .enumerate()
                        .min_by(|(_, a), (_, b)| distance(a).total_cmp(&distance(b)))
                        .map_or(0, |(i, _)| i)
                };
                vec![players.swap_remove(index)]
            }
            _ => vec![self.online_player(name)?],
        };
        if list.is_empty() {
            return Err("No players found".into());
        }
        Ok(list)
    }

    fn send_gameplay(&self, targets: Vec<PlayerSnapshot>, packet: Bytes) -> Result<Vec<String>> {
        let count = targets.len();
        self.players.dispatch_batches(
            targets
                .into_iter()
                .map(|p| (p.uuid, p.id, vec![packet.clone()]))
                .collect(),
        )?;
        Ok(vec![format!("Sent to {count} player(s)")])
    }

    pub(super) async fn gameplay_command(
        &self,
        source: CommandSource<'_>,
        command: &Builtin,
        args: &[String],
    ) -> Result<Vec<String>> {
        let name = command.name;
        let arg = |i: usize| args.get(i).map(String::as_str);
        let inventory = || self.inventories.as_ref().ok_or("Inventory unavailable");
        match name {
            "xp" | "experience" => {
                let (Some(action), Some(target)) = (arg(0), arg(1)) else {
                    return usage(command);
                };
                let (value, unit) = match action {
                    "add" | "set" if (3..=4).contains(&args.len()) => {
                        (args[2].parse::<i32>()?, arg(3).unwrap_or("points"))
                    }
                    "query" if args.len() == 3 => (0, args[2].as_str()),
                    _ => return usage(command),
                };
                if !matches!(unit, "levels" | "points") || action == "set" && value < 0 {
                    return usage(command);
                }
                let players = self.select_players(source, target)?;
                if action == "query" && players.len() != 1 {
                    return usage(command);
                }
                let n = players.len();
                let mut reply = String::new();
                for p in players {
                    let total = if action == "set" && unit == "levels" {
                        inventory()?.set_levels(p.uuid, p.id, value as u32).await?;
                        value as u32
                    } else {
                        inventory()?
                            .experience_command(p.uuid, p.id, action, unit == "levels", value)
                            .await?
                    };
                    if n == 1 {
                        reply = match action {
                            "query" => format!("{} has {total} {unit}", p.name),
                            "add" => format!("Added {value} {unit} to {}", p.name),
                            _ => format!("Set {} to {value} {unit}", p.name),
                        }
                    }
                }
                Ok(vec![if n == 1 {
                    reply
                } else {
                    format!("Changed experience for {n} players")
                }])
            }
            "effect" => {
                let target = arg(1).unwrap_or("@s");
                let effects;
                let operation = match arg(0) {
                    Some("clear") if args.len() <= 3 => {
                        EffectChange::Clear(arg(2).map(effect).transpose()?)
                    }
                    Some("give") if (3..=6).contains(&args.len()) => {
                        let kind = effect(&args[2])?;
                        let ticks = match arg(3) {
                            Some("infinite") => -1,
                            Some(raw) => {
                                let seconds = raw.parse::<i32>()?;
                                if !(1..=1_000_000).contains(&seconds) {
                                    return usage(command);
                                }
                                seconds * 20
                            }
                            None => 600,
                        };
                        let level = arg(4).unwrap_or("0").parse::<u8>()?;
                        let hide = arg(5).unwrap_or("false").parse::<bool>()?;
                        effects = [(kind, level, ticks)];
                        EffectChange::Apply {
                            effects: &effects,
                            strength: 1.0,
                            hide,
                        }
                    }
                    _ => return usage(command),
                };
                let _guard = self.gameplay.read().await;
                let mut changed = 0;
                for p in self.select_players(source, target)? {
                    changed += usize::from(self.players.change_effects(p.uuid, p.id, operation)?);
                }
                Ok(vec![format!("Updated effects for {changed} player(s)")])
            }
            "enchant" if (2..=3).contains(&args.len()) => {
                let enchantment = key(&args[1]);
                let level = arg(2).unwrap_or("1").parse::<u8>()?;
                let mut changed = 0;
                for p in self.select_players(source, &args[0])? {
                    inventory()?
                        .enchant_main_hand(p.uuid, p.id, enchantment.clone(), level)
                        .await?;
                    changed += 1;
                }
                Ok(vec![format!("Enchanted {changed} item(s)")])
            }
            "damage" if (2..=3).contains(&args.len()) => {
                let amount = args[1].parse::<f32>()?;
                if !amount.is_finite() || amount <= 0.0 {
                    return usage(command);
                }
                let kind = key(arg(2).unwrap_or("generic"));
                if !entity_packets::registries().is_some_and(|r| r.damage_types.contains_key(&kind))
                {
                    return Err("Unknown damage type".into());
                }
                let _guard = self.gameplay.read().await;
                let victims = self.select_players(source, &args[0])?;
                if victims.len() != 1 {
                    return usage(command);
                }
                let p = &victims[0];
                let msg = format!("{} died", p.name);
                let before = self.players.saved_location(p.uuid, p.id)?.health;
                if self.players.damage(p.uuid, amount, &msg, &kind, false)? {
                    self.players.broadcast(packets::system_chat(&msg).into())?;
                }
                let after = self.players.saved_location(p.uuid, p.id)?.health;
                Ok(vec![format!("{} took {} damage", p.name, before - after)])
            }
            "rotate" if args.len() == 3 => {
                let targets = self.select_players(source, &args[0])?;
                if targets.len() != 1 {
                    return usage(command);
                }
                let _guard = self.gameplay.read().await;
                let p = &targets[0];
                let mut pos = p.position;
                pos.yaw = number(&args[1], f64::from(pos.yaw))? as f32;
                pos.pitch = number(&args[2], f64::from(pos.pitch))?.clamp(-90., 90.) as f32;
                self.players.teleport_in(p.uuid, None, pos)?;
                Ok(vec![format!("Rotated {}", p.name)])
            }
            "swing" if (1..=2).contains(&args.len()) => {
                let hand = match arg(1).unwrap_or("mainhand") {
                    "mainhand" => zerqon_inventory::Hand::Main,
                    "offhand" => zerqon_inventory::Hand::Off,
                    _ => return usage(command),
                };
                let targets = self.select_players(source, &args[0])?;
                for p in &targets {
                    self.players.swing(p.uuid, p.id, hand, false)?;
                    self.players.dispatch_batches(vec![(
                        p.uuid,
                        p.id,
                        vec![Bytes::from(entity_packets::swing_hand(p.id, hand))],
                    )])?;
                }
                Ok(vec![format!("Swung {} hand(s)", targets.len())])
            }
            "title" | "tellraw" if args.len() >= 2 => {
                let packet = text_packet(name, &args[1..])?;
                self.send_gameplay(self.select_players(source, &args[0])?, packet)
            }
            "stopsound" if (1..=3).contains(&args.len()) => {
                let source_id = arg(1).filter(|s| *s != "*").map(source_id).transpose()?;
                let sound = arg(2).map(key);
                let mut packet = vec![
                    121,
                    u8::from(source_id.is_some()) + 2 * u8::from(sound.is_some()),
                ];
                if let Some(id) = source_id {
                    packet.push(id);
                }
                if let Some(sound) = sound {
                    if !entity_packets::registries().is_some_and(|r| r.sounds.contains_key(&sound))
                    {
                        return Err("Unknown sound".into());
                    }
                    put_string(&sound, &mut packet);
                }
                self.send_gameplay(self.select_players(source, &args[0])?, packet.into())
            }
            "playsound" if matches!(args.len(),1..=3|6..=8) => {
                let sound = key(&args[0]);
                let index = entity_packets::registries()
                    .and_then(|r| r.sounds.get(&sound))
                    .ok_or("Unknown sound")?;
                let category = source_id(arg(1).unwrap_or("master"))?;
                let target = arg(2).unwrap_or("@s");
                let (dim, origin) = self.command_origin(source)?;
                let pos = if args.len() >= 6 {
                    coordinate(&args[3..6], origin)?
                } else {
                    origin
                };
                let volume = arg(6).unwrap_or("1").parse::<f32>()?;
                let pitch = arg(7).unwrap_or("1").parse::<f32>()?;
                if !volume.is_finite() || volume < 0. || !(0.0..=2.0).contains(&pitch) {
                    return usage(command);
                }
                let mut packet = vec![119];
                put_varint(index + 1, &mut packet);
                packet.push(category);
                for axis in pos {
                    packet.extend_from_slice(&((axis * 8.) as i32).to_be_bytes());
                }
                packet.extend_from_slice(&volume.to_be_bytes());
                packet.extend_from_slice(&pitch.to_be_bytes());
                packet.extend_from_slice(&Uuid::new_v4().as_bytes()[..8]);
                let mut targets = self.select_players(source, target)?;
                targets.retain(|p| p.dimension == dim);
                self.send_gameplay(targets, packet.into())
            }
            "particle" if matches!(args.len(), 1 | 4 | 9) => {
                let kind = particle_id(&args[0])?;
                let (dim, origin) = self.command_origin(source)?;
                let pos = if args.len() == 1 {
                    origin
                } else {
                    coordinate(&args[1..4], origin)?
                };
                let mut packet = vec![48, 0, 0];
                for v in pos {
                    packet.extend_from_slice(&v.to_be_bytes());
                }
                for i in 4..8 {
                    let value = arg(i).unwrap_or("0").parse::<f32>()?;
                    if !value.is_finite() || value.abs() > 1024.0 {
                        return usage(command);
                    }
                    packet.extend_from_slice(&value.to_be_bytes());
                }
                let count = arg(8).unwrap_or("1").parse::<i32>()?;
                if !(0..=16384).contains(&count) {
                    return usage(command);
                }
                packet.extend_from_slice(&count.to_be_bytes());
                put_varint(kind, &mut packet);
                let mut recipients = self.players.snapshots_in(dim)?;
                recipients.retain(|p| {
                    p.position
                        .xyz
                        .iter()
                        .zip(pos)
                        .map(|(a, b)| (a - b).powi(2))
                        .sum::<f64>()
                        <= 32. * 32.
                });
                self.send_gameplay(recipients, packet.into())
            }
            _ => usage(command),
        }
    }
}
