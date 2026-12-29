use super::{CommandSource, State, World, daylight, mixed};
use crate::{
    Result, game_mode::GameMode, java_plugins::JavaPluginResult, rust_plugins::RustPluginError,
};
use std::{collections::HashSet, sync::Arc, time::Duration};
use zerqon_plugin_api::native::{NativeCallbackContext, NativeSource};
use zerqon_plugin_api::{Event, SenderKind};
use zerqon_world::Dimension;

mod inventory;
mod gameplay;

pub struct Builtin {
    pub name: &'static str,
    pub level: u8,
    pub usage: &'static str,
}

const fn builtin(name: &'static str, level: u8, usage: &'static str) -> Builtin {
    Builtin { name, level, usage }
}

pub const BUILTINS: &[Builtin] = &[
    builtin("help", 0, "/help"),
    builtin("version", 0, "/version"),
    builtin("list", 0, "/list"),
    builtin("tps", 0, "/tps"),
    builtin("tpsbar", 0, "/tpsbar"),
    builtin("plugins", 0, "/plugins"),
    builtin("time", 0, "/time [set|add <value>]"),
    builtin("spark", 0, "/spark ..."),
    builtin("weather", 2, "/weather clear|rain|thunder [duration]"),
    builtin("difficulty", 2, "/difficulty [peaceful|easy|normal|hard]"),
    builtin("gamemode", 2, "/gamemode creative|survival [player]"),
    builtin("defaultgamemode", 2, "/defaultgamemode survival|creative"),
    builtin("clear", 2, "/clear [player]"),
    builtin("gamerule",2,"/gamerule <rule> [value]"),
    builtin("spawnpoint",2,"/spawnpoint [player] [x y z]"),
    builtin("setworldspawn",2,"/setworldspawn [x y z] [yaw]"),
    builtin("give", 2, "/give <player> <item> [count 1..4096]"),
    builtin(
        "givebook",
        2,
        "/givebook <player> <namespace:key=level,...>",
    ),
    builtin("xp", 2, "/xp add|set|query <player> [amount] [points|levels]"),
    builtin("experience", 2, "/experience add|set|query <player> [amount] [points|levels]"),
    builtin("effect",2,"/effect give|clear <player> [effect] [seconds] [amplifier] [hideParticles]"),
    builtin("enchant",2,"/enchant <player> <enchantment> [level]"),
    builtin("damage",2,"/damage <player> <amount> [damageType]"),
    builtin("title",2,"/title <player> title|subtitle|actionbar|times|clear|reset [value]"),
    builtin("tellraw",2,"/tellraw <player> <message>"),
    builtin("playsound",2,"/playsound <sound> [source] [player] [x y z] [volume] [pitch]"),
    builtin("stopsound",2,"/stopsound <player> [source] [sound]"),
    builtin("rotate",2,"/rotate <player> <yaw> <pitch>"),
    builtin("swing",2,"/swing <player> [mainhand|offhand]"),
    builtin("particle",2,"/particle <name> [x y z] [dx dy dz speed count]"),
    builtin("summon", 2, "/summon <entity> [x y z]"),
    builtin("setblock", 2, "/setblock <x> <y> <z> <block>"),
    builtin("fill", 2, "/fill <x1> <y1> <z1> <x2> <y2> <z2> <block>"),
    builtin("msg", 0, "/msg <player> <message>"),
    builtin("tell", 0, "/tell <player> <message>"),
    builtin("w", 0, "/w <player> <message>"),
    builtin("me", 0, "/me <action>"),
    builtin("say", 2, "/say <message>"),
    builtin("tp", 2, "/tp <x> <y> <z> | <target> | <player> <target>"),
    builtin(
        "teleport",
        2,
        "/teleport <x> <y> <z> | <target> | <player> <target>",
    ),
    builtin("kill", 2, "/kill [player|@e|@e[type=<entity>]]"),
    builtin("seed", 2, "/seed"),
    builtin("kick", 3, "/kick <player> [reason]"),
    builtin("ban", 3, "/ban <player> [reason]"),
    builtin("ban-ip", 3, "/ban-ip <address|player> [reason]"),
    builtin("pardon", 3, "/pardon <player>"),
    builtin("pardon-ip", 3, "/pardon-ip <address>"),
    builtin("banlist", 3, "/banlist [players|ips]"),
    builtin("whitelist", 3, "/whitelist on|off|list|reload|add|remove"),
    builtin("op", 3, "/op <player>"),
    builtin("deop", 3, "/deop <player>"),
    builtin("save-all", 4, "/save-all"),
    builtin("stop", 4, "/stop"),
];

pub fn is_builtin(name: &str) -> bool {
    BUILTINS.iter().any(|command| command.name == name)
}

fn find(name: &str) -> Option<&'static Builtin> {
    BUILTINS.iter().find(|command| command.name == name)
}

pub fn client_names(level: u8) -> impl Iterator<Item = String> {
    BUILTINS
        .iter()
        .filter(move |command| command.level <= level)
        .map(|command| command.name.to_owned())
}

fn help(level: u8, console: bool) -> String {
    let usages: Vec<_> = BUILTINS
        .iter()
        .filter(|command| command.level <= level)
        .map(|command| match (console, command.name) {
            (true, "clear") => "/clear <player>",
            (true, "tp") => "/tp <player> <x> <y> <z> | <player> <target>",
            (true, "teleport") => "/teleport <player> <x> <y> <z> | <player> <target>",
            _ => command.usage,
        })
        .collect();
    format!("Commands: {}", usages.join(", "))
}

pub fn console_help() -> String {
    format!(
        "{} | Console aliases when unregistered: ?=help, ver=version, pl=plugins, mspt=tps",
        help(4, true)
    )
}

fn denied() -> Result<Vec<String>> {
    Ok(vec!["Permission denied".into()])
}

fn usage(command: &Builtin) -> Result<Vec<String>> {
    Ok(vec![format!("Usage: {}", command.usage)])
}

fn enabled_label(enabled: bool) -> &'static str {
    if enabled { "enabled" } else { "disabled" }
}

impl State {
    pub fn permission_level(&self, source: CommandSource<'_>) -> u8 {
        match source {
            CommandSource::Console => 4,
            CommandSource::Player { uuid, .. } => self.player_level(uuid),
        }
    }

    pub fn player_level(&self, uuid: uuid::Uuid) -> u8 {
        self.operators.lock().map_or(0, |ops| ops.level(uuid))
    }

    pub fn command_names(&self, level: u8) -> Vec<String> {
        self.forget_disabled_rust_commands();
        let mut names: Vec<String> = client_names(level).collect();
        if let Ok(registered) = self.commands.lock() {
            names.extend(
                registered
                    .iter()
                    .filter(|(_, (_, permission))| level > 0 || permission.is_none())
                    .map(|(name, _)| name.clone()),
            );
            if !registered.contains_key("?") {
                names.push("?".into());
            }
        }
        names
    }

    fn help_command(&self, source: CommandSource<'_>, level: u8, args: &[String]) -> Vec<String> {
        if matches!(source, CommandSource::Console) && args.is_empty() {
            return vec![console_help()];
        }
        let names = self.command_names(level);
        let lines = crate::packets::commands::help_lines(&names, level, args);
        if lines.is_empty() {
            return vec!["Unknown command or insufficient permissions".into()];
        }
        lines
    }

    fn forget_commands(&self, owner: &str) {
        if let Ok(mut commands) = self.commands.lock() {
            commands.retain(|_, (plugin, _)| plugin != owner);
        }
    }

    pub(super) fn forget_java_commands(&self) {
        if let Ok(mut commands) = self.commands.lock() {
            commands.retain(|_, (plugin, _)| !plugin.starts_with("java:"));
        }
    }

    pub(super) fn forget_disabled_rust_commands(&self) {
        let enabled: HashSet<String> = self
            .plugins
            .list()
            .into_iter()
            .filter(|plugin| plugin.enabled)
            .map(|plugin| plugin.name)
            .collect();
        if let Ok(mut commands) = self.commands.lock() {
            commands
                .retain(|_, (plugin, _)| plugin.starts_with("java:") || enabled.contains(plugin));
        }
    }

    pub(super) fn apply_java(&self, result: JavaPluginResult) -> Vec<String> {
        let owner = format!("java:{}", result.name);
        let replies = self.apply_actions(&owner, result.actions);
        if !result.enabled {
            self.forget_commands(&owner);
        }
        replies
    }

    pub async fn command(&self, source: CommandSource<'_>, input: &str) -> Result<Vec<String>> {
        let level = self.permission_level(source);
        let mut words = input.trim_start_matches('/').split_whitespace();
        let Some(name) = words.next() else {
            return Ok(vec![]);
        };
        let name = name.to_ascii_lowercase();
        let args: Vec<String> = words.map(str::to_owned).collect();
        let Some(command) = find(&name) else {
            return self.plugin_command(source, level, name, args).await;
        };
        if level < command.level {
            return denied();
        }
        match command.name {
            "help" => Ok(self.help_command(source, level, &args)),
            "version" => Ok(vec![format!(
                "Zerqon {} | Minecraft 26.3 | teighto",
                env!("CARGO_PKG_VERSION")
            )]),
            "list" => Ok(vec![format!(
                "Players ({}): {}",
                self.online(),
                self.players.names().join(", ")
            )]),
            "tps" | "tpsbar" => Ok(vec![self.report()]),
            "plugins" => self.plugins_report().await,
            "time" => daylight::command(self, &args, level).await,
            "weather" => daylight::weather_command(self, &args, level).await,
            "difficulty" => self.difficulty_command(&args),
            "spark" => Ok(self.profiler.execute(&args, level >= 4).await?),
            "gamemode" => self.gamemode_command(source, command, &args).await,
            "defaultgamemode" => self.default_mode_command(source, command, &args),
            "clear" => self.clear_command(source, command, &args).await,
            "gamerule"|"spawnpoint"|"setworldspawn"=>self.world_settings_command(source,command,&args).await,
            "give" => self.give_command(command, &args).await,
            "givebook" => {
                let [target, spec] = &args[..] else {
                    return usage(command);
                };
                let player = self.online_player(target)?;
                let count = self
                    .inventories
                    .as_ref()
                    .ok_or("Inventory service unavailable")?
                    .give_book(player.uuid, player.id, spec)
                    .await?;
                Ok(vec![format!(
                    "Gave enchanted book with {count} enchantments to {}",
                    player.name
                )])
            }
            "xp"|"experience"|"effect"|"enchant"|"damage"|"title"|"tellraw"|"playsound"|"stopsound"|"rotate"|"swing"|"particle"=>self.gameplay_command(source,command,&args).await,
            "summon" => self.summon_command(source, command, &args).await,
            "setblock" => self.setblock_command(source, command, &args).await,
            "fill" => self.fill_command(source, command, &args).await,
            "msg" | "tell" | "w" => self.message_command(source, &args),
            "me" => self.say_command(source, &args, true),
            "say" => self.say_command(source, &args, false),
            "tp" | "teleport" => self.teleport_command(source, &args),
            "kill" => self.kill_command(source, &args).await,
            "seed" => Ok(vec![format!(
                "Seed: [{}]",
                self.world.as_ref().map_or(0, |world| world.seed as i64)
            )]),
            "kick" => self.kick_command(&args),
            "ban" => self.ban_command(source, &args).await,
            "ban-ip" => self.ban_ip_command(source, &args),
            "pardon" => self.pardon_command(&args, false),
            "pardon-ip" => self.pardon_command(&args, true),
            "banlist" => self.banlist_command(&args),
            "whitelist" => self.whitelist_command(&args).await,
            "op" => self.operator_command(source, &args, true).await,
            "deop" => self.operator_command(source, &args, false).await,
            "save-all" => self.save_command().await,
            "stop" => {
                let _ = self.shutdown.send(true);
                Ok(vec!["Stopping Zerqon".into()])
            }
            _ => Ok(vec!["Unknown command; use /help".into()]),
        }
    }

    fn difficulty_command(&self, args: &[String]) -> Result<Vec<String>> {
        let current = self.players.difficulty();
        match args {
            [] => Ok(vec![format!("The difficulty is {}", current.title())]),
            [name] => {
                let Some(wanted) = crate::config::Difficulty::parse(name) else {
                    return usage(find("difficulty").ok_or("missing difficulty command")?);
                };
                if wanted == current {
                    return Ok(vec![format!(
                        "The difficulty did not change; it is already set to {}",
                        wanted.title()
                    )]);
                }
                self.players.set_difficulty(wanted)?;
                tracing::info!(difficulty = wanted.key(), "Difficulty changed");
                Ok(vec![format!(
                    "The difficulty has been set to {}",
                    wanted.title()
                )])
            }
            _ => usage(find("difficulty").ok_or("missing difficulty command")?),
        }
    }

    pub(super) fn online_player(&self, name: &str) -> Result<crate::players::PlayerSnapshot> {
        Ok(self
            .players
            .snapshots()?
            .into_iter()
            .find(|player| player.name.eq_ignore_ascii_case(name))
            .ok_or("Player is not connected")?)
    }

    pub(super) fn source_player(
        &self,
        source: CommandSource<'_>,
    ) -> Result<crate::players::PlayerSnapshot> {
        match source {
            CommandSource::Console => Err("This command requires a player".into()),
            CommandSource::Player {
                uuid, session_id, ..
            } => Ok(self
                .players
                .snapshot_of(uuid)?
                .filter(|player| player.id == session_id)
                .ok_or("Player is not connected")?),
        }
    }

    async fn plugins_report(&self) -> Result<Vec<String>> {
        let rust = self
            .plugins
            .list()
            .iter()
            .map(|plugin| format!("{} ({})", plugin.name, enabled_label(plugin.enabled)))
            .collect::<Vec<_>>()
            .join(", ");
        let java = match self.java.current() {
            Some(java) => java
                .list()
                .await?
                .iter()
                .map(|plugin| format!("{} ({})", plugin.name, enabled_label(plugin.enabled)))
                .collect::<Vec<_>>()
                .join(", "),
            None => "disabled".into(),
        };
        let callbacks = self.plugins.stats();
        let reads = self.native_read_budget.snapshot();
        let controls = self.player_control_budget.snapshot();
        Ok(vec![format!(
            "Rust: {rust}; Java: {java} | Rust callbacks: {}; event bytes: {}; native read memory: {}/{} bytes; control memory: {}/{} bytes",
            callbacks.callbacks,
            callbacks.bytes,
            reads.reserved_bytes,
            reads.limit_bytes,
            controls.reserved_bytes,
            controls.limit_bytes
        )])
    }

    async fn gamemode_command(
        &self,
        source: CommandSource<'_>,
        command: &Builtin,
        args: &[String],
    ) -> Result<Vec<String>> {
        if !(1..=2).contains(&args.len()) {
            return usage(command);
        }
        let (mode, label) = match args[0].as_str() {
            "creative" | "1" => (GameMode::Creative, "creative"),
            "survival" | "0" => (GameMode::Survival, "survival"),
            _ => return Ok(vec!["Use creative or survival".into()]),
        };
        let target = args.get(1).map_or(source.name(), String::as_str);
        let player = self.online_player(target)?;
        mixed::edit_item(
            self,
            player.uuid,
            player.id,
            None,
            mixed::ItemAction::SetGameMode(mode),
        )
        .await?;
        let key = match mode {
            GameMode::Creative => "gameMode.creative",
            GameMode::Survival => "gameMode.survival",
        };
        if matches!(source, CommandSource::Player {uuid,..} if uuid == player.uuid) {
            self.notify_operators(source, "commands.gamemode.success.self", &[], Some(key))?;
        } else {
            self.players
                .send_to(player.uuid, super::feedback::mode_changed(key))?;
            self.notify_operators(
                source,
                "commands.gamemode.success.other",
                &[&player.name],
                Some(key),
            )?;
        }
        if matches!(source, CommandSource::Player { .. }) {
            return Ok(vec![]);
        }
        Ok(vec![format!("Set {} to {label}", player.name)])
    }

    async fn give_command(&self, command: &Builtin, args: &[String]) -> Result<Vec<String>> {
        if !(2..=3).contains(&args.len()) {
            return usage(command);
        }
        let count = args.get(2).map_or(Ok(1), |count| count.parse::<u32>())?;
        let player = self.online_player(&args[0])?;
        self.inventories
            .as_ref()
            .ok_or("Inventory service unavailable")?
            .give(player.uuid, player.id, &args[1], count)
            .await?;
        Ok(vec![format!("Gave {count} {} to {}", args[1], player.name)])
    }

    async fn summon_command(
        &self,
        source: CommandSource<'_>,
        command: &Builtin,
        args: &[String],
    ) -> Result<Vec<String>> {
        if args.len() != 1 && args.len() != 4 {
            return usage(command);
        }
        let name = args[0].strip_prefix("minecraft:").unwrap_or(&args[0]);
        let kind = zerqon_entities::MobKind::from_name(name);
        if kind.is_none() && name != "tnt" {
            let names = zerqon_entities::MobKind::ALL
                .map(|kind| kind.identifier().trim_start_matches("minecraft:"));
            return Ok(vec![format!(
                "Supported entities: {}, tnt",
                names.join(", ")
            )]);
        }
        let position = if args.len() == 4 {
            [
                args[1].parse::<f64>()?,
                args[2].parse::<f64>()?,
                args[3].parse::<f64>()?,
            ]
        } else if matches!(source, CommandSource::Console) {
            let spawn = self.world.as_ref().ok_or("World unavailable")?.spawn();
            [
                f64::from(spawn.position[0]) + 0.5,
                f64::from(spawn.position[1]),
                f64::from(spawn.position[2]) + 0.5,
            ]
        } else {
            self.source_player(source)?.position.xyz
        };
        let Some(kind) = kind else {
            let dimension = match source {
                CommandSource::Console => Dimension::Overworld,
                CommandSource::Player { uuid, .. } => self.dimension_of(uuid),
            };
            let tnt = self.tnt_in(dimension).ok_or("TNT simulation unavailable")?;
            let id = tnt.summon(position, 80).await?;
            return Ok(vec![format!("Summoned minecraft:tnt (entity {id})")]);
        };
        let dimension = match source {
            CommandSource::Console => Dimension::Overworld,
            CommandSource::Player { uuid, .. } => self.dimension_of(uuid),
        };
        let mobs = self
            .mobs_in(dimension)
            .ok_or("mob simulation unavailable")?;
        let id = mobs.summon(kind, position).await?;
        Ok(vec![format!(
            "Summoned {} (entity {id})",
            kind.identifier()
        )])
    }

    fn block_state(&self, text: &str) -> Result<u32> {
        if let Ok(state) = text.parse::<u32>() {
            return Ok(state);
        }
        let blocks = self.blocks.as_ref().ok_or("block rules unavailable")?;
        let (name, properties) = match text.split_once('[') {
            Some((name, rest)) => (
                name,
                rest.strip_suffix(']')
                    .ok_or_else(|| format!("Unclosed block state: {text}"))?,
            ),
            None => (text, ""),
        };
        let key = if name.contains(':') {
            name.to_owned()
        } else {
            format!("minecraft:{name}")
        };
        let mut parsed = std::collections::BTreeMap::new();
        for pair in properties.split(',').filter(|pair| !pair.trim().is_empty()) {
            let (property, value) = pair
                .split_once('=')
                .ok_or_else(|| format!("Invalid block property: {pair}"))?;
            parsed.insert(property.trim().to_owned(), value.trim().to_owned());
        }
        Ok(blocks
            .resolve(&key, &parsed)
            .map_err(|_| format!("Unknown block: {text}"))?
            .0)
    }

    fn source_world(&self, source: CommandSource<'_>) -> Result<&Arc<World>> {
        let dimension = match source {
            CommandSource::Console => Dimension::Overworld,
            CommandSource::Player { uuid, .. } => self.dimension_of(uuid),
        };
        Ok(self.world_in(dimension).ok_or("world unavailable")?)
    }

    async fn fill_command(
        &self,
        source: CommandSource<'_>,
        command: &Builtin,
        args: &[String],
    ) -> Result<Vec<String>> {
        let [x1, y1, z1, x2, y2, z2, block] = args else {
            return usage(command);
        };
        let from = [x1.parse::<i32>()?, y1.parse::<i32>()?, z1.parse::<i32>()?];
        let to = [x2.parse::<i32>()?, y2.parse::<i32>()?, z2.parse::<i32>()?];
        let min = [0, 1, 2].map(|axis| from[axis].min(to[axis]));
        let max = [0, 1, 2].map(|axis| from[axis].max(to[axis]));
        let volume = fill_volume(min, max);
        if volume > 32_768 {
            return Ok(vec![format!(
                "Too many blocks in the specified area (maximum 32768, specified {volume})"
            )]);
        }
        let state = self.block_state(block)?;
        let mut edits = Vec::with_capacity(volume as usize);
        for x in min[0]..=max[0] {
            for y in min[1]..=max[1] {
                for z in min[2]..=max[2] {
                    edits.push(([x, y, z], state));
                }
            }
        }
        let changed = self.source_world(source)?.edit_blocks(edits).await?;
        Ok(vec![format!("Successfully filled {changed} block(s)")])
    }

    async fn setblock_command(
        &self,
        source: CommandSource<'_>,
        command: &Builtin,
        args: &[String],
    ) -> Result<Vec<String>> {
        let [x, y, z, block] = args else {
            return usage(command);
        };
        let (x, y, z) = (x.parse::<i32>()?, y.parse::<i32>()?, z.parse::<i32>()?);
        let block = self.block_state(block)?;
        self.source_world(source)?.set_block(x, y, z, block).await?;
        Ok(vec![format!("Block set at {x} {y} {z}")])
    }

    async fn plugin_command(
        &self,
        source: CommandSource<'_>,
        level: u8,
        name: String,
        args: Vec<String>,
    ) -> Result<Vec<String>> {
        self.forget_disabled_rust_commands();
        let registered = self
            .commands
            .lock()
            .map_err(|_| "command lock poisoned")?
            .get(&name)
            .cloned();
        let Some((plugin, permission)) = registered else {
            if name == "?" {
                return Ok(self.help_command(source, level, &args));
            }
            // These are stdin fallbacks, never reserved command names or player aliases.
            if matches!(source, CommandSource::Console) && args.is_empty() {
                match name.as_str() {
                    "ver" => return Ok(vec![crate::server::console_version()]),
                    "pl" => return self.plugins_report().await,
                    "mspt" => return Ok(vec![self.tick_report()]),
                    _ => {}
                }
            }
            return Ok(vec!["Unknown command; use /help".into()]);
        };
        let mut event = Event::Command {
            sender: source.name().into(),
            operator: level > 0,
            sender_kind: match source {
                CommandSource::Console => SenderKind::Console,
                CommandSource::Player { .. } => SenderKind::Player,
            },
            command: name,
            args,
        };
        if let Some(java_name) = plugin.strip_prefix("java:") {
            let java = self.java.current().ok_or("Java plugins unavailable")?;
            let results = match source {
                CommandSource::Player {
                    uuid, session_id, ..
                } => {
                    let context = self.player_context(uuid, Some(session_id)).await?;
                    if let Event::Command { operator, .. } = &mut event {
                        *operator = context.player.operator;
                    }
                    java.dispatch_with_context(event, Some(java_name.into()), context)
                        .await?
                }
                CommandSource::Console => java.dispatch(event, Some(java_name.into())).await?,
            };
            let mut replies = Vec::new();
            for result in results {
                if let Some(error) = result.error.clone() {
                    self.apply_java(result);
                    return Err(error.into());
                }
                replies.extend(self.apply_java(result));
            }
            return Ok(replies);
        }
        if permission.is_some() && level == 0 {
            return denied();
        }
        let context = match source {
            CommandSource::Console => NativeCallbackContext {
                source: NativeSource::Console,
            },
            CommandSource::Player {
                uuid, session_id, ..
            } => {
                let player = self.player_context(uuid, Some(session_id)).await?;
                if permission.is_some() && !player.player.operator {
                    return denied();
                }
                if let Event::Command { operator, .. } = &mut event {
                    *operator = player.player.operator;
                }
                NativeCallbackContext {
                    source: NativeSource::Player { uuid, session_id },
                }
            }
        };
        let results = self
            .plugins
            .dispatch(
                &event,
                &context,
                Some(&plugin),
                &self.lifecycle.token(),
                tokio::time::Instant::now() + Duration::from_secs(1),
            )
            .await;
        let mut replies = Vec::new();
        for result in results {
            let output = match result.result {
                Err(RustPluginError::Stopped | RustPluginError::Cancelled)
                    if self.lifecycle.token().is_stopped() =>
                {
                    return Err(crate::lifecycle::Stopped.into());
                }
                Err(error) => {
                    self.forget_disabled_rust_commands();
                    return Err(error.into());
                }
                Ok(output) => output,
            };
            replies.extend(self.apply_rust_output(&result.name, &output));
        }
        Ok(replies)
    }
}

// Each inclusive side spans at most 2^32 blocks. Even the product of
// three full coordinate ranges must be rejected before allocating edits.
fn fill_volume(min: [i32; 3], max: [i32; 3]) -> u128 {
    (0..3)
        .map(|axis| u128::from(max[axis].abs_diff(min[axis])) + 1)
        .product()
}

#[test]
fn fill_volume_is_exact_before_applying_the_limit() {
    assert_eq!(fill_volume([i32::MIN; 3], [i32::MAX; 3]), 1u128 << 96);
    assert_eq!(fill_volume([-16; 3], [15; 3]), 32768);
    assert_eq!(fill_volume([0; 3], [0, 0, 32768]), 32769);
}

#[tokio::test]
async fn console_aliases_defer_to_plugins_and_do_not_affect_players() {
    let directory = tempfile::tempdir().unwrap();
    crate::config::initialize(directory.path()).unwrap();
    let (shutdown, _) = tokio::sync::watch::channel(false);
    let state = State::new(
        directory.path(),
        crate::config::Properties::parse("online-mode=false").unwrap(),
        crate::config::Settings::default(),
        true,
        shutdown,
        None,
    )
    .await
    .unwrap();
    let player = CommandSource::Player {
        uuid: uuid::Uuid::from_u128(1),
        session_id: 1,
        name: "CONSOLE",
    };
    assert!(console_help().contains("/tp <player> <x> <y> <z>"));
    assert!(console_help().contains("/teleport <player> <x> <y> <z>"));
    assert!(!help(4, false).contains("Console aliases"));
    let console = CommandSource::Console;
    for (name, expected) in [
        ("?", console_help()),
        ("ver", crate::server::console_version()),
        ("pl", state.plugins_report().await.unwrap().remove(0)),
        ("mspt", state.tick_report()),
    ] {
        assert!(!is_builtin(name));
        assert!(!client_names(4).any(|s| s == name));
        assert_eq!(state.command(console, name).await.unwrap(), [expected]);
        if name == "?" {
            let lines = state.command(player, name).await.unwrap();
            assert_eq!(lines, state.command(player, "help").await.unwrap());
            assert!(lines.len() > 1 && lines.iter().all(|line| line.starts_with('/')));
            assert!(!lines.iter().any(|line| line.starts_with("/op ")));
        } else {
            assert_eq!(
                state.command(player, name).await.unwrap(),
                ["Unknown command; use /help"]
            );
        }
        // A registered Java owner must still take the plugin path when its host is unavailable.
        state
            .commands
            .lock()
            .unwrap()
            .insert(name.to_owned(), ("java:owner".into(), None));
        assert_eq!(
            state.command(console, name).await.unwrap_err().to_string(),
            "Java plugins unavailable"
        );
    }
}
