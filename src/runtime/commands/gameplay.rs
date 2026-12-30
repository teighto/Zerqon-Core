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

/// `minecraft:fire_resistance` becomes `Fire Resistance`, as in the game.
pub(super) fn title(id: &str) -> String {
    id.rsplit(':')
        .next()
        .unwrap_or(id)
        .split('_')
        .map(|word| {
            let (first, rest) = word.split_at(word.len().min(1));
            first.to_ascii_uppercase() + rest
        })
        .collect::<Vec<_>>()
        .join(" ")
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

fn text_packet(name: &str, action: Option<&str>, text: &serde_json::Value) -> Result<Bytes> {
    let id = match (name, action) {
        ("tellraw", _) => return Ok(crate::rich_text::system_chat(text, false)?.into()),
        (_, Some("title")) => 116,
        (_, Some("subtitle")) => 114,
        _ => 89,
    };
    Ok(crate::rich_text::packet(id, text)?.into())
}

/// The forms of `/title` that carry no text.
fn title_packet(args: &[String]) -> Result<Bytes> {
    let mut packet = Vec::new();
    match args {
        [action] if matches!(action.as_str(), "clear" | "reset") => {
            packet.extend_from_slice(&[14, u8::from(action == "reset")]);
        }
        [action, times @ ..] if action == "times" && times.len() == 3 => {
            packet.push(117);
            for raw in times {
                let ticks = i32::try_from(raw.parse::<u32>()?)?;
                packet.extend_from_slice(&ticks.to_be_bytes());
            }
        }
        _ => return Err("Expected title, subtitle, actionbar, times, clear or reset".into()),
    }
    Ok(packet.into())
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
                if self.players.rules.get(rule) == value {
                    let (name, value) = (rule.key(), rule.display(value));
                    return Err(format!("Game rule {name} is already set to {value}").into());
                }
                world.save_rule(Edit::Value(rule, value)).await?;
                match rule {
                    Rule::Time => world.broadcast_time()?,
                    // Clients hide the death screen and the coordinates themselves.
                    Rule::Respawn | Rule::LimitedCrafting => {
                        let event = if rule == Rule::Respawn { 11 } else { 12 };
                        let packet = crate::packets::game_event(event, value as f32);
                        self.players.broadcast(packet.into())?;
                    }
                    Rule::ReducedDebug => {
                        for player in self.players.snapshots()? {
                            let event = if value == 1 { 22 } else { 23 };
                            let packet = entity_packets::entity_event(player.id, event);
                            self.players.send_to(player.uuid, packet.into())?;
                        }
                    }
                    _ => {}
                }
            }
            outcome(self.players.rules.get(rule));
            let message = format!(
                "Game rule {} is {} set to {}",
                rule.key(),
                if args.len() == 1 { "currently" } else { "now" },
                rule.display(self.players.rules.get(rule))
            );
            return Ok(vec![message]);
        }
        let world_spawn = command.name == "setworldspawn";
        let (dim, origin) = self.command_origin(source)?;
        if world_spawn && dim != Dimension::Overworld {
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
        self.world_in(dim)
            .ok_or("World unavailable")?
            .chunk(x.div_euclid(16), z.div_euclid(16))
            .await?;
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
            Ok(vec![format!(
                "Set the world spawn point to {x}, {y}, {z} [{yaw}]"
            )])
        } else {
            let players = self
                .select_players(source, args.first().map_or("@s", String::as_str))
                .await?;
            let inventory = self.inventories.as_ref().ok_or("Inventory unavailable")?;
            for p in &players {
                inventory
                    .set_spawnpoint(p.uuid, p.id, dim, position, true)
                    .await?;
            }
            Ok(vec![format!(
                "Set spawn point to {x}, {y}, {z} [0.0] in {} for {}",
                dim.key(),
                match players.as_slice() {
                    [player] => player.name.clone(),
                    _ => format!("{} players", players.len()),
                }
            )])
        }
    }

    pub(super) fn command_origin(
        &self,
        source: CommandSource<'_>,
    ) -> Result<(Dimension, [f64; 3])> {
        let frame = self.frame(source)?;
        Ok((frame.dimension, frame.xyz))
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
                let players = self.select_players(source, target).await?;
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
                            "query" => format!("{} has {total} experience {unit}", p.name),
                            "add" => format!("Gave {value} experience {unit} to {}", p.name),
                            _ => format!("Set {value} experience {unit} on {}", p.name),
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
                            flags: if hide { 0 } else { 6 },
                        }
                    }
                    _ => return usage(command),
                };
                let _guard = self.gameplay.read().await;
                let players = self.select_players(source, target).await?;
                let single = (players.len() == 1).then(|| players[0].name.clone());
                let mut changed = 0;
                for p in players {
                    changed += usize::from(self.players.change_effects(p.uuid, p.id, operation)?);
                }
                let who = single.unwrap_or_else(|| format!("{changed} targets"));
                let shown = arg(2).map(|name| title(&key(name)));
                Ok(vec![match (arg(0), shown) {
                    _ if changed == 0 => {
                        "Unable to apply or remove this effect (target has no such effect, or has something stronger)".into()
                    }
                    (Some("give"), Some(effect)) => format!("Applied effect {effect} to {who}"),
                    (_, Some(effect)) => format!("Removed effect {effect} from {who}"),
                    _ => format!("Removed every effect from {who}"),
                }])
            }
            "enchant" if (2..=3).contains(&args.len()) => {
                let enchantment = key(&args[1]);
                let level = arg(2).unwrap_or("1").parse::<u8>()?;
                let players = self.select_players(source, &args[0]).await?;
                let mut changed = 0;
                let single = (players.len() == 1).then(|| players[0].name.clone());
                for p in players {
                    inventory()?
                        .enchant_main_hand(p.uuid, p.id, enchantment.clone(), level)
                        .await?;
                    changed += 1;
                }
                let shown = title(&enchantment);
                Ok(vec![match single {
                    Some(name) => format!("Applied enchantment {shown} {level} to {name}'s item"),
                    None => format!("Applied enchantment {shown} {level} to {changed} entities"),
                }])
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
                let victim = self.select_entity(source, &args[0]).await?;
                if !victim.is_player() {
                    let mobs = self
                        .mobs_in(victim.dimension)
                        .filter(|mobs| mobs.contains(victim.id))
                        .ok_or("Target is invulnerable to the given damage type")?;
                    let edit = zerqon_entities::MobEdit {
                        damage: Some(amount),
                        ..Default::default()
                    };
                    mobs.edit_all(vec![victim.id], edit).await?;
                    return Ok(vec![format!(
                        "Applied {amount:.1} damage to {}",
                        victim.name
                    )]);
                }
                let _guard = self.gameplay.read().await;
                let p = &victim;
                let msg = format!("{} died", p.name);
                let left = || -> Result<f64> {
                    let view = self
                        .players
                        .plugin_view(p.uuid)?
                        .ok_or("No player was found")?;
                    let part = |name: &str| view[name].as_f64().unwrap_or_default();
                    Ok(part("health") + part("absorption"))
                };
                let before = left()?;
                if self
                    .players
                    .damage_now(p.uuid, amount, &msg, &kind, false)?
                {
                    self.players.announce_death(&msg)?;
                }
                if left()? >= before {
                    return Err("Target is invulnerable to the given damage type".into());
                }
                Ok(vec![format!("Applied {amount:.1} damage to {}", p.name)])
            }
            "title" | "tellraw" if args.len() >= 2 => {
                let action = args[1].as_str();
                let start = if name == "tellraw" { 1 } else { 2 };
                let packet = if name == "tellraw"
                    || matches!(action, "title" | "subtitle" | "actionbar") && args.len() > 2
                {
                    let text = super::board::component(&args[start..].join(" "))?;
                    let text = self.resolve_text(source, text).await?;
                    text_packet(name, Some(action), &text)?
                } else {
                    title_packet(&args[1..])?
                };
                self.send_gameplay(self.select_players(source, &args[0]).await?, packet)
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
                self.send_gameplay(self.select_players(source, &args[0]).await?, packet.into())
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
                let mut targets = self.select_players(source, target).await?;
                targets.retain(|p| p.dimension == dim);
                self.send_gameplay(targets, packet.into())
            }
            _ => usage(command),
        }
    }
}
