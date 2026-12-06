use super::{CommandSource, State, daylight, mixed};
use crate::{
    Result, game_mode::GameMode, java_plugins::JavaPluginResult, rust_plugins::RustPluginError,
};
use std::{collections::HashSet, time::Duration};
use zerqon_plugin_api::native::{NativeCallbackContext, NativeSource};
use zerqon_plugin_api::{Event, SenderKind};

pub struct Builtin {
    pub name: &'static str,
    pub level: u8,
    pub usage: &'static str,
    pub editor: bool,
}

const fn builtin(name: &'static str, level: u8, usage: &'static str) -> Builtin {
    Builtin {
        name,
        level,
        usage,
        editor: false,
    }
}

const fn editor(name: &'static str, usage: &'static str) -> Builtin {
    Builtin {
        name,
        level: 2,
        usage,
        editor: true,
    }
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
    builtin("gamemode", 2, "/gamemode creative|survival [player]"),
    builtin("give", 2, "/give <player> <item> [count 1..4096]"),
    builtin("speed", 2, "/speed 1..10 [player]"),
    builtin("summon", 2, "/summon pig|cow|zombie [x y z]"),
    builtin("setblock", 2, "/setblock <x> <y> <z> <state-id>"),
    builtin("stop", 4, "/stop"),
    editor("pos1", "//pos1"),
    editor("pos2", "//pos2"),
    editor("size", "//size"),
    editor("set", "//set <state-id>"),
    editor("replace", "//replace <from> <to>"),
    editor("desel", "//desel"),
    editor("ignite", "//ignite"),
    editor("tntstatus", "//tntstatus"),
    editor("tntcancel", "//tntcancel"),
];

const RESERVED: &[&str] = &["op", "deop"];

pub fn is_builtin(name: &str) -> bool {
    RESERVED.contains(&name) || BUILTINS.iter().any(|command| command.name == name)
}

fn find(name: &str) -> Option<&'static Builtin> {
    BUILTINS.iter().find(|command| command.name == name)
}

pub fn client_names(level: u8) -> impl Iterator<Item = String> {
    BUILTINS
        .iter()
        .filter(move |command| command.level <= level)
        .map(|command| {
            if command.editor {
                format!("/{}", command.name)
            } else {
                command.name.to_owned()
            }
        })
}

fn help(level: u8) -> String {
    let usages: Vec<_> = BUILTINS
        .iter()
        .filter(|command| command.level <= level)
        .map(|command| command.usage)
        .collect();
    format!("Commands: {}", usages.join(", "))
}

pub fn console_help() -> String {
    format!("{}, op <name>, deop <name>", help(4))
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
            names.extend(registered.keys().cloned());
        }
        names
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
        if command.editor {
            return self.editor_command(source, command, &args).await;
        }
        match command.name {
            "help" => Ok(vec![help(level)]),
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
            "spark" => Ok(self.profiler.execute(&args, level >= 4).await?),
            "gamemode" => self.gamemode_command(source, command, &args).await,
            "give" => self.give_command(command, &args).await,
            "speed" => self.speed_command(source, command, &args),
            "summon" => self.summon_command(source, command, &args).await,
            "setblock" => self.setblock_command(command, &args).await,
            "stop" => {
                let _ = self.shutdown.send(true);
                Ok(vec!["Stopping Zerqon".into()])
            }
            _ => Ok(vec!["Unknown command; use /help".into()]),
        }
    }

    fn online_player(&self, name: &str) -> Result<crate::players::PlayerSnapshot> {
        Ok(self
            .players
            .snapshots()?
            .into_iter()
            .find(|player| player.name.eq_ignore_ascii_case(name))
            .ok_or("Player is not connected")?)
    }

    fn source_player(&self, source: CommandSource<'_>) -> Result<crate::players::PlayerSnapshot> {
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
            "Rust: {rust}; Java: {java} | Built-in Rust: {}, {} | Rust callbacks: {}; event bytes: {}; native read memory: {}/{} bytes; control memory: {}/{} bytes",
            crate::flight_speed::PLUGIN_NAME,
            crate::world_edit::PLUGIN_NAME,
            callbacks.callbacks,
            callbacks.bytes,
            reads.reserved_bytes,
            reads.limit_bytes,
            controls.reserved_bytes,
            controls.limit_bytes
        )])
    }

    async fn editor_command(
        &self,
        source: CommandSource<'_>,
        command: &Builtin,
        args: &[String],
    ) -> Result<Vec<String>> {
        if !matches!(command.name, "ignite" | "tntstatus" | "tntcancel") {
            return self
                .world_edit
                .execute(self, source, command.name, args)
                .await;
        }
        if !args.is_empty() {
            return usage(command);
        }
        let tnt = self.tnt.as_ref().ok_or("TNT simulation unavailable")?;
        match command.name {
            "ignite" => {
                let count = tnt
                    .ignite(self.world_edit.selection_positions(source)?)
                    .await?;
                Ok(vec![format!("Primed {count} TNT")])
            }
            "tntcancel" => {
                tnt.cancel().await?;
                Ok(vec!["Pending TNT cancelled".into()])
            }
            _ => Ok(vec![tnt.status()]),
        }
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

    fn speed_command(
        &self,
        source: CommandSource<'_>,
        command: &Builtin,
        args: &[String],
    ) -> Result<Vec<String>> {
        if !(1..=2).contains(&args.len()) {
            return usage(command);
        }
        let speed = crate::flight_speed::FlightSpeed::parse(&args[0])?;
        let player = match args.get(1) {
            Some(name) => self.online_player(name)?,
            None if matches!(source, CommandSource::Console) => return usage(command),
            None => self.source_player(source)?,
        };
        self.flight_speed.set(player.uuid, player.id, speed)?;
        Ok(vec![format!(
            "Flight speed for {}: {}",
            player.name,
            speed.level()
        )])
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
        let kind = match args[0].strip_prefix("minecraft:").unwrap_or(&args[0]) {
            "pig" => zerqon_entities::MobKind::Pig,
            "cow" => zerqon_entities::MobKind::Cow,
            "zombie" => zerqon_entities::MobKind::Zombie,
            _ => return Ok(vec!["Supported mobs: pig, cow, zombie".into()]),
        };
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
        let mobs = self.mobs.as_ref().ok_or("mob simulation unavailable")?;
        let id = mobs.summon(kind, position).await?;
        Ok(vec![format!(
            "Summoned {} (entity {id})",
            kind.identifier()
        )])
    }

    async fn setblock_command(&self, command: &Builtin, args: &[String]) -> Result<Vec<String>> {
        let [x, y, z, block] = args else {
            return usage(command);
        };
        let (x, y, z) = (x.parse::<i32>()?, y.parse::<i32>()?, z.parse::<i32>()?);
        let block = block.parse::<u32>()?;
        self.world
            .as_ref()
            .ok_or("world unavailable")?
            .set_block(x, y, z, block)
            .await?;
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
