use super::{CommandSource, State, World, daylight, mixed};
use crate::{
    Result, game_mode::GameMode, java_plugins::JavaPluginResult, rust_plugins::RustPluginError,
};
use bytes::Bytes;
use std::{
    collections::{HashMap, HashSet},
    sync::Arc,
    time::{Duration, Instant},
};
use zerqon_plugin_api::native::{NativeCallbackContext, NativeSource};
use zerqon_plugin_api::{Event, SenderKind};
use zerqon_world::Dimension;

mod attribute;
mod biomes;
mod blocks;
pub(in crate::runtime) use blocks::parts;
mod board;
mod chunks;
mod data;
mod dialogs;
mod execute;
pub(super) mod functions;
mod gameplay;
mod inventory;
mod items;
mod ledger;
mod loot;
mod movement;
pub(crate) mod pace;
mod packs;
mod progress;
pub(super) mod select;
mod structures;
use execute::outcome;
pub(super) use select::entity_tag;

pub struct Builtin {
    pub name: &'static str,
    pub level: u8,
    pub usage: &'static str,
}

const UNKNOWN: &str = "Unknown command. Type \"/help\" for help.";
pub(super) const DENIED: &str = "§cI'm sorry, but you do not have permission to perform this command. Please contact the server administrators if you believe that this is in error.";

const fn builtin(name: &'static str, level: u8, usage: &'static str) -> Builtin {
    Builtin { name, level, usage }
}

pub const BUILTINS: &[Builtin] = &[
    builtin("help", 0, "/help"),
    builtin("version", 0, "/version"),
    builtin("list", 0, "/list [uuids]"),
    builtin("tps", 0, "/tps"),
    builtin("tpsbar", 0, "/tpsbar"),
    builtin("plugins", 0, "/plugins"),
    builtin(
        "worldborder",
        2,
        "/worldborder get | set|add <blocks> [seconds] | center <x> <z> | damage amount|buffer <value> | warning distance|time <value>",
    ),
    builtin("time", 0, "/time [set|add <value>]"),
    builtin("spark", 0, "/spark ..."),
    builtin("weather", 2, "/weather clear|rain|thunder [duration]"),
    builtin("difficulty", 2, "/difficulty [peaceful|easy|normal|hard]"),
    builtin(
        "gamemode",
        2,
        "/gamemode survival|creative|adventure|spectator [targets]",
    ),
    builtin(
        "defaultgamemode",
        2,
        "/defaultgamemode survival|creative|adventure|spectator",
    ),
    builtin("clear", 2, "/clear [targets] [item] [maxCount]"),
    builtin("gamerule", 2, "/gamerule <rule> [value]"),
    builtin("spawnpoint", 2, "/spawnpoint [player] [x y z]"),
    builtin("setworldspawn", 2, "/setworldspawn [x y z] [yaw]"),
    builtin("give", 2, "/give <targets> <item>[components] [count]"),
    builtin(
        "item",
        2,
        "/item replace block|entity <target> <slot> with <item> [count] | from block|entity <source> <slot>",
    ),
    builtin(
        "givebook",
        2,
        "/givebook <player> <namespace:key=level,...>",
    ),
    builtin(
        "xp",
        2,
        "/xp add|set|query <player> [amount] [points|levels]",
    ),
    builtin(
        "experience",
        2,
        "/experience add|set|query <player> [amount] [points|levels]",
    ),
    builtin(
        "effect",
        2,
        "/effect give|clear <player> [effect] [seconds] [amplifier] [hideParticles]",
    ),
    builtin("enchant", 2, "/enchant <player> <enchantment> [level]"),
    builtin("damage", 2, "/damage <target> <amount> [damageType]"),
    builtin(
        "title",
        2,
        "/title <player> title|subtitle|actionbar|times|clear|reset [value]",
    ),
    builtin("tellraw", 2, "/tellraw <player> <message>"),
    builtin(
        "playsound",
        2,
        "/playsound <sound> [source] [player] [x y z] [volume] [pitch]",
    ),
    builtin("stopsound", 2, "/stopsound <player> [source] [sound]"),
    builtin(
        "attribute",
        2,
        "/attribute <target> <attribute> get [scale] | base get|set|reset [value] | modifier add <id> <value> <operation> | modifier remove <id> | modifier value get <id> [scale]",
    ),
    builtin(
        "rotate",
        2,
        "/rotate <target> <yaw> <pitch> | facing <x y z> | facing entity <target> [eyes|feet]",
    ),
    builtin(
        "forceload",
        2,
        "/forceload add|remove <x z> [x z] | remove all | query [x z]",
    ),
    builtin(
        "dialog",
        2,
        "/dialog show <players> <dialog> | clear <players>",
    ),
    builtin(
        "fetchprofile",
        2,
        "/fetchprofile name <name> | id <uuid> | entity <player>",
    ),
    builtin(
        "advancement",
        2,
        "/advancement grant|revoke <targets> everything | only <advancement> [criterion] | from|through|until <advancement>",
    ),
    builtin("recipe", 2, "/recipe give|take <targets> <recipe>|*"),
    builtin("locate", 2, "/locate biome|poi|structure <name>"),
    builtin(
        "place",
        2,
        "/place feature|structure <name> [x y z] | jigsaw <pool> <target> <depth> [x y z] | template <name> [x y z] [rotation] [mirror] [integrity] [seed] [strict]",
    ),
    builtin("ride", 2, "/ride <target> mount <vehicle> | dismount"),
    builtin("swing", 2, "/swing [targets] [mainhand|offhand]"),
    builtin(
        "loot",
        2,
        "/loot give <players> | insert <x y z> | spawn <x y z> | replace block|entity <target> <slot> [count] fish <table> <x y z> [tool] | loot <table> | kill <target> | mine <x y z> [tool]",
    ),
    builtin(
        "particle",
        2,
        "/particle <name>[{options}] [x y z] [dx dy dz speed count] [force|normal] [viewers]",
    ),
    builtin("spectate", 2, "/spectate [<target> [<player>]]"),
    builtin("summon", 2, "/summon <entity> [x y z] [nbt]"),
    builtin(
        "setblock",
        2,
        "/setblock <position> <block> [destroy|keep|replace|strict]",
    ),
    builtin(
        "fill",
        2,
        "/fill <from> <to> <block> [destroy|hollow|keep|outline|strict|replace [filter] [mode]]",
    ),
    builtin(
        "fillbiome",
        2,
        "/fillbiome <from> <to> <biome> [replace <filter>]",
    ),
    builtin("msg", 0, "/msg <player> <message>"),
    builtin("tell", 0, "/tell <player> <message>"),
    builtin("w", 0, "/w <player> <message>"),
    builtin("me", 0, "/me <action>"),
    builtin("say", 2, "/say <message>"),
    builtin(
        "tp",
        2,
        "/tp [targets] <location> [rotation] | [targets] <destination>",
    ),
    builtin(
        "teleport",
        2,
        "/teleport [targets] <location> [rotation] | [targets] <destination>",
    ),
    builtin("kill", 2, "/kill [targets]"),
    builtin(
        "execute",
        2,
        "/execute as|at|positioned|rotated|facing|align|anchored|in|on|summon|store|if|unless ... run <command>",
    ),
    builtin(
        "clone",
        2,
        "/clone [from <dimension>] <begin> <end> [to <dimension>] <destination> [replace|masked|filtered <block>] [normal|force|move]",
    ),
    builtin(
        "spreadplayers",
        2,
        "/spreadplayers <x> <z> <distance> <range> [under <height>] <respectTeams> <targets>",
    ),
    builtin("scoreboard", 2, "/scoreboard objectives|players ..."),
    builtin(
        "team",
        2,
        "/team add|remove|empty|join|leave|list|modify ...",
    ),
    builtin("tag", 2, "/tag <targets> add|remove|list [name]"),
    builtin("trigger", 0, "/trigger <objective> [add|set <value>]"),
    builtin("teammsg", 0, "/teammsg <message>"),
    builtin("tm", 0, "/tm <message>"),
    builtin("bossbar", 2, "/bossbar add|get|list|remove|set ..."),
    builtin(
        "data",
        2,
        "/data get|merge|modify|remove block|entity|storage <target> ...",
    ),
    builtin(
        "function",
        2,
        "/function <name> [<arguments>|with block|entity|storage <target> [path]]",
    ),
    builtin("return", 2, "/return <value>|fail|run <command>"),
    builtin(
        "schedule",
        2,
        "/schedule function <name> <time> [append|replace] | clear <name>",
    ),
    builtin(
        "datapack",
        3,
        "/datapack list [available|enabled] | enable|disable <name>",
    ),
    builtin("reload", 3, "/reload"),
    builtin(
        "random",
        0,
        "/random value|roll <min..max> [sequence] | reset *|<sequence> [seed]",
    ),
    builtin(
        "stopwatch",
        2,
        "/stopwatch create|query|restart|remove <id> [scale]",
    ),
    builtin("transfer", 3, "/transfer <host> [port] [players]"),
    builtin("setidletimeout", 3, "/setidletimeout <minutes>"),
    builtin(
        "tick",
        3,
        "/tick query | rate <rate> | freeze | unfreeze | step [time|stop] | sprint <time>|stop",
    ),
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
    builtin("save-all", 4, "/save-all [flush]"),
    builtin("save-off", 4, "/save-off"),
    builtin("save-on", 4, "/save-on"),
    builtin("stop", 4, "/stop"),
];

pub fn is_builtin(name: &str) -> bool {
    BUILTINS.iter().any(|command| command.name == name)
}

fn find(name: &str) -> Option<&'static Builtin> {
    // As on Spigot, the full name always means the command of the server itself.
    let name = ["minecraft:", "bukkit:", "spigot:", "paper:"]
        .iter()
        .find_map(|prefix| name.strip_prefix(prefix))
        .unwrap_or(name);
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
            (true, "clear") => "/clear <targets> [item] [maxCount]",
            (true, "tp") => "/tp <player> <x> <y> <z> | <player> <target>",
            (true, "teleport") => "/teleport <player> <x> <y> <z> | <player> <target>",
            _ => command.usage,
        })
        .collect();
    format!("Commands: {}", usages.join(", "))
}

pub fn console_help() -> String {
    format!(
        "{} | Aliases: ?=help, ver=about=version, pl=plugins, mspt",
        help(4, true)
    )
}

fn denied() -> Result<Vec<String>> {
    execute::failed();
    Ok(vec![DENIED.into()])
}

fn usage(command: &Builtin) -> Result<Vec<String>> {
    execute::failed();
    Ok(vec![format!("Usage: {}", command.usage)])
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
            names.extend(
                crate::packets::commands::ALIASES
                    .into_iter()
                    .filter(|alias| !registered.contains_key(*alias))
                    .map(str::to_owned),
            );
        }
        names
    }

    fn help_command(&self, source: CommandSource<'_>, level: u8, args: &[String]) -> Vec<String> {
        if matches!(source, CommandSource::Console) && args.is_empty() {
            return vec![console_help()];
        }
        let mut names = self.command_names(level);
        // The plugin:command copies would only repeat the list.
        names.retain(|name| !name.contains(':'));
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
        self.extensions.retain_owners(|plugin| plugin != owner);
    }

    pub(super) fn forget_java_commands(&self) {
        if let Ok(mut commands) = self.commands.lock() {
            commands.retain(|_, (plugin, _)| !plugin.starts_with("java:"));
        }
        self.extensions
            .retain_owners(|plugin| !plugin.starts_with("java:"));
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
        self.extensions
            .retain_owners(|plugin| plugin.starts_with("java:") || enabled.contains(plugin));
    }

    pub(super) async fn apply_java(
        &self,
        result: JavaPluginResult,
    ) -> super::plugin_effects::Applied {
        let owner = format!("java:{}", result.name);
        let applied = self.apply_actions(&owner, result.actions).await;
        if !result.enabled {
            self.forget_commands(&owner);
        }
        applied
    }

    pub async fn command(&self, source: CommandSource<'_>, input: &str) -> Result<Vec<String>> {
        let level = self.permission_level(source);
        // As on Spigot, a plugin command hides a server command of the same name.
        let typed = input.split_whitespace().next().unwrap_or_default();
        if self.paper_command_known(&typed.to_ascii_lowercase()) {
            return self.paper_command(source, input.trim_start()).await;
        }
        let mut words = input.trim_start_matches('/').split_whitespace();
        let Some(name) = words.next() else {
            return Ok(vec![]);
        };
        let name = name.to_ascii_lowercase();
        match find(&name) {
            Some(command) => {
                let mut args = execute::words(input.trim_start_matches('/'));
                args.remove(0);
                self.run_builtin(source, level, command, args).await
            }
            None => {
                let args = words.map(str::to_owned).collect();
                self.plugin_command(source, level, name, args).await
            }
        }
    }

    /// The command after `/execute ... run`, with the rights of its sender.
    async fn run_words(
        &self,
        source: CommandSource<'_>,
        level: u8,
        words: &[String],
    ) -> Result<Vec<String>> {
        let name = words
            .first()
            .map(|name| name.trim_start_matches('/').to_ascii_lowercase())
            .unwrap_or_default();
        match find(&name) {
            Some(command) if !self.paper_command_known(&name) => {
                self.run_builtin(source, level, command, words[1..].to_vec())
                    .await
            }
            _ => self.command(source, &words.join(" ")).await,
        }
    }

    /// A command that a plugin or an operator put on a sign. As in vanilla it
    /// has the rights of a command block and acts for the player.
    pub(super) async fn sign_command(
        &self,
        player: &crate::players::PlayerSnapshot,
        input: &str,
    ) -> Result<()> {
        let source = CommandSource::Player {
            uuid: player.uuid,
            session_id: player.id,
            name: &player.name,
        };
        let mut words = input.split_whitespace();
        let name = words.next().unwrap_or_default().to_ascii_lowercase();
        let lines = match find(&name) {
            Some(command) if !self.paper_command_known(&name) => {
                let level = self.permission_level(source).max(2);
                let mut args = execute::words(input);
                args.remove(0);
                self.run_builtin(source, level, command, args).await?
            }
            _ => self.command(source, input).await?,
        };
        for line in lines {
            self.players
                .send_to(player.uuid, crate::answers::answer(&line)?.into())?;
        }
        Ok(())
    }

    /// Never starts a plugin callback, so plugins cannot call each other in a loop.
    pub(super) async fn builtin_command(
        &self,
        source: CommandSource<'_>,
        input: &str,
    ) -> Result<Vec<String>> {
        let mut words = input.trim_start_matches('/').split_whitespace();
        let name = words.next().unwrap_or_default().to_ascii_lowercase();
        let command = find(&name).ok_or_else(|| format!("Not a server command: {name}"))?;
        let mut args = execute::words(input.trim_start_matches('/'));
        args.remove(0);
        self.run_builtin(source, self.permission_level(source), command, args)
            .await
    }

    async fn run_builtin(
        &self,
        source: CommandSource<'_>,
        level: u8,
        command: &Builtin,
        args: Vec<String>,
    ) -> Result<Vec<String>> {
        if level < command.level {
            return denied();
        }
        let lines = self.answer_builtin(source, level, command, args).await?;
        let quiet = matches!(source, CommandSource::Player { .. })
            && !self
                .players
                .rules
                .enabled(crate::runtime::rules::Rule::Feedback);
        Ok(if quiet { Vec::new() } else { lines })
    }

    async fn answer_builtin(
        &self,
        source: CommandSource<'_>,
        level: u8,
        command: &Builtin,
        args: Vec<String>,
    ) -> Result<Vec<String>> {
        match command.name {
            "help" => Ok(self.help_command(source, level, &args)),
            "version" => self.version_command(&args).await,
            "list" => {
                let names = match args.as_slice() {
                    [] => self.players.names(),
                    [word] if word == "uuids" => {
                        let players = self.players.snapshots()?;
                        let named = players.iter().map(|p| format!("{} ({})", p.name, p.uuid));
                        named.collect()
                    }
                    _ => return usage(command),
                };
                Ok(vec![format!(
                    "There are {} of a max of {} players online: {}",
                    self.online(),
                    self.properties.max_players,
                    names.join(", ")
                )])
            }
            "tps" | "tpsbar" => Ok(vec![self.tps_line()]),
            "plugins" => self.plugins_report().await,
            "time" => daylight::command(self, &args, level).await,
            "weather" => daylight::weather_command(self, &args, level).await,
            "worldborder" => {
                let (dimension, _) = self.command_origin(source)?;
                let world = self.world_in(dimension).ok_or("World unavailable")?;
                match self.border_command(world, &args).await? {
                    Some(text) => Ok(vec![text]),
                    None => usage(command),
                }
            }
            "difficulty" => self.difficulty_command(&args),
            "spark" => self.spark_command(level, &args).await,
            "gamemode" => self.gamemode_command(source, command, &args).await,
            "defaultgamemode" => self.default_mode_command(source, command, &args),
            "clear" => self.clear_command(source, command, &args).await,
            "gamerule" | "spawnpoint" | "setworldspawn" => {
                self.world_settings_command(source, command, &args).await
            }
            "give" => self.give_command(source, command, &args).await,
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
            "xp" | "experience" | "effect" | "enchant" | "damage" | "title" | "tellraw"
            | "playsound" | "stopsound" => self.gameplay_command(source, command, &args).await,
            "attribute" => self.attribute_command(source, command, &args).await,
            "forceload" => self.forceload_command(source, command, &args).await,
            "dialog" => self.dialog_command(source, command, &args).await,
            "fetchprofile" => self.profile_command(source, command, &args).await,
            "advancement" => self.advancement_command(source, command, &args).await,
            "recipe" => self.recipe_command(source, command, &args).await,
            "locate" => self.locate_command(source, command, &args).await,
            "place" => self.place_command(source, command, &args).await,
            "rotate" => self.rotate_command(source, command, &args).await,
            "ride" => self.ride_command(source, command, &args).await,
            "swing" => self.swing_command(source, command, &args).await,
            "particle" => self.particle_command(source, command, &args).await,
            "loot" => self.loot_command(source, command, &args).await,
            "summon" => self.summon_command(source, command, &args).await,
            "setblock" => self.setblock_command(source, command, &args).await,
            "fill" => self.fill_command(source, command, &args).await,
            "fillbiome" => self.fillbiome_command(source, command, &args).await,
            "msg" | "tell" | "w" => self.message_command(source, &args).await,
            "me" => self.say_command(source, &args, true),
            "say" => self.say_command(source, &args, false),
            "tp" | "teleport" => self.teleport_command(source, command, &args).await,
            "spectate" => self.spectate_command(source, command, &args).await,
            "kill" => self.kill_command(source, command, &args).await,
            "execute" => self.execute_command(source, level, &args).await,
            "item" => self.item_command(source, command, &args).await,
            "data" => self.data_command(source, command, &args).await,
            "function" => self.function_command(source, command, &args).await,
            "return" => self.return_command(source, level, command, &args).await,
            "schedule" => self.schedule_command(command, &args),
            "datapack" => self.pack_command(command, &args).await,
            "reload" => self.reload_command().await,
            "random" => self.random_command(source, command, level, &args),
            "stopwatch" => self.stopwatch_command(command, &args),
            "transfer" => self.transfer_command(source, command, &args).await,
            "setidletimeout" => self.idle_command(command, &args),
            "clone" => self.clone_command(source, command, &args).await,
            "spreadplayers" => self.spread_command(source, command, &args).await,
            "scoreboard" => self.scoreboard_command(source, command, &args).await,
            "team" => self.team_command(source, command, &args).await,
            "tag" => self.tag_command(source, command, &args).await,
            "trigger" => self.trigger_command(source, command, &args),
            "teammsg" | "tm" => self.team_message_command(source, command, &args),
            "bossbar" => self.bossbar_command(source, command, &args).await,
            "tick" => self.tick_command(command, &args),
            "seed" => Ok(vec![format!(
                "Seed: [{}]",
                self.world.as_ref().map_or(0, |world| world.seed as i64)
            )]),
            "kick" => self.kick_command(source, &args).await,
            "ban" => self.ban_command(source, &args).await,
            "ban-ip" => self.ban_ip_command(source, &args),
            "pardon" => self.pardon_command(&args, false),
            "pardon-ip" => self.pardon_command(&args, true),
            "banlist" => self.banlist_command(&args),
            "whitelist" => self.whitelist_command(&args).await,
            "op" => self.operator_command(source, &args, true).await,
            "deop" => self.operator_command(source, &args, false).await,
            "save-all" => self.save_command().await,
            "save-off" => self.autosave_command(false).await,
            "save-on" => self.autosave_command(true).await,
            "stop" => {
                let _ = self.shutdown.send(true);
                Ok(vec!["Stopping the server".into()])
            }
            _ => Ok(vec![UNKNOWN.into()]),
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
        let entity = self
            .frame(source)?
            .entity
            .filter(select::Entity::is_player)
            .ok_or("This command requires a player")?;
        Ok(self
            .players
            .snapshot_of(entity.uuid)?
            .filter(|player| player.id == entity.id)
            .ok_or("Player is not connected")?)
    }

    /// How messages name the sender.
    pub(super) fn source_label(&self, source: CommandSource<'_>) -> String {
        match self.frame(source) {
            Ok(select::Frame {
                entity: Some(entity),
                ..
            }) => entity.name,
            _ => match source {
                CommandSource::Console => "Server".into(),
                CommandSource::Player { name, .. } => name.into(),
            },
        }
    }

    async fn version_command(&self, args: &[String]) -> Result<Vec<String>> {
        let Some(name) = args.first() else {
            return Ok(vec![crate::server::console_version()]);
        };
        let found = self
            .plugin_states()
            .await?
            .into_iter()
            .find(|(plugin, _)| plugin.eq_ignore_ascii_case(name));
        Ok(vec![match found {
            Some((plugin, true)) => format!("§a{plugin}§f is enabled"),
            Some((plugin, false)) => format!("§c{plugin}§f is disabled"),
            None => "This server is not running any plugin by that name.".into(),
        }])
    }

    async fn plugin_states(&self) -> Result<Vec<(String, bool)>> {
        let mut plugins: Vec<_> = self
            .plugins
            .list()
            .into_iter()
            .map(|plugin| (plugin.name, plugin.enabled))
            .collect();
        if let Some(java) = self.java.current() {
            plugins.extend(
                java.list()
                    .await?
                    .into_iter()
                    .map(|plugin| (plugin.title.unwrap_or(plugin.name), plugin.enabled)),
            );
        }
        plugins.sort_by_cached_key(|(name, _)| name.to_ascii_lowercase());
        Ok(plugins)
    }

    async fn plugins_report(&self) -> Result<Vec<String>> {
        let plugins = self.plugin_states().await?;
        let names: Vec<_> = plugins
            .iter()
            .map(|(name, enabled)| format!("§{}{name}", if *enabled { 'a' } else { 'c' }))
            .collect();
        Ok(vec![format!(
            "Plugins ({}): {}",
            names.len(),
            names.join("§f, ")
        )])
    }

    pub(crate) fn tps_line(&self) -> String {
        self.stats.lock().map_or_else(
            |_| "Tick metrics unavailable".into(),
            |stats| stats.history.tps_line(Instant::now()),
        )
    }

    async fn spark_command(&self, level: u8, args: &[String]) -> Result<Vec<String>> {
        use crate::spark::Request;
        let request = match crate::spark::parse(args) {
            None => return Ok(self.profiler.execute(args, level >= 4).await?),
            Some(Err(usage)) => return Ok(vec![usage.into()]),
            Some(Ok(request)) => request,
        };
        let tps = || {
            self.stats.lock().map_or_else(
                |_| vec!["Tick metrics unavailable".into()],
                |stats| self.spark.tps(&stats.history, Instant::now()),
            )
        };
        match request {
            Request::Tps => Ok(tps()),
            Request::Ping(target) => Ok(self.spark.ping(&self.players.pings()?, target.as_deref())),
            _ if level == 0 => denied(),
            Request::Health => {
                let mut lines = tps();
                let spark = Arc::clone(&self.spark);
                lines.extend(tokio::task::spawn_blocking(move || spark.storage()).await?);
                let callbacks = self.plugins.stats();
                let reads = self.native_read_budget.snapshot();
                let controls = self.player_control_budget.snapshot();
                lines.push(self.report());
                lines.push(format!(
                    "Rust callbacks: {}; event bytes: {}; native read memory: {}/{} bytes; control memory: {}/{} bytes",
                    callbacks.callbacks,
                    callbacks.bytes,
                    reads.reserved_bytes,
                    reads.limit_bytes,
                    controls.reserved_bytes,
                    controls.limit_bytes
                ));
                Ok(lines)
            }
            Request::Monitor(request) => Ok(self.spark.set_monitor(request)),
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
        let Some(mode) = GameMode::parse(&args[0]) else {
            return Ok(vec![
                "Use survival, creative, adventure or spectator".into(),
            ]);
        };
        let targets = match args.get(1) {
            Some(target) => self.select_players(source, target).await?,
            None => vec![self.source_player(source)?],
        };
        let mut lines = Vec::new();
        for player in targets {
            lines.extend(self.set_game_mode(source, &player, mode).await?);
        }
        Ok(lines)
    }

    async fn set_game_mode(
        &self,
        source: CommandSource<'_>,
        player: &crate::players::PlayerSnapshot,
        mode: GameMode,
    ) -> Result<Vec<String>> {
        if self.players.game_mode_of(player.uuid) != Some(mode) {
            let event = serde_json::json!({"gamemode": mode.name()});
            if self
                .paper_decides(player.uuid, player.id, "player_gamemode", event)
                .await
                .cancelled
            {
                return Ok(Vec::new());
            }
        }
        mixed::edit_item(
            self,
            player.uuid,
            player.id,
            None,
            mixed::ItemAction::SetGameMode(mode),
        )
        .await?;
        let key = mode.key();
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
        let mode = mode.title();
        Ok(vec![format!("Set {}'s game mode to {mode}", player.name)])
    }

    pub(in crate::runtime) fn block_state(&self, text: &str) -> Result<u32> {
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
            return match name.as_str() {
                "?" => Ok(self.help_command(source, level, &args)),
                "ver" | "about" => self.version_command(&args).await,
                "pl" => self.plugins_report().await,
                "mspt" => Ok(self.stats.lock().map_or_else(
                    |_| vec!["Tick metrics unavailable".into()],
                    |stats| stats.history.mspt_lines(Instant::now()),
                )),
                _ => Ok(vec![UNKNOWN.into()]),
            };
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
                    self.apply_java(result).await;
                    return Err(error.into());
                }
                replies.extend(self.apply_java(result).await.replies);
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
            replies.extend(self.apply_rust_output(&result.name, &output).await.replies);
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
async fn spigot_aliases_defer_to_plugins() {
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
    assert!(!help(4, false).contains("Aliases"));
    let console = CommandSource::Console;
    for (name, expected) in [
        ("?", console_help()),
        ("ver", crate::server::console_version()),
        ("pl", state.plugins_report().await.unwrap().remove(0)),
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
                state.command(console, name).await.unwrap()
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
