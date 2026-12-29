use super::{CommandSource, State};
use crate::{
    Result, packets,
    players::{PlayerSnapshot, Position},
    world_view,
};
use std::{net::IpAddr, sync::Arc};
use uuid::Uuid;

fn joined(args: &[String]) -> String {
    args.join(" ")
}

fn source_label(source: CommandSource<'_>) -> String {
    match source {
        CommandSource::Console => "Server".into(),
        CommandSource::Player { name, .. } => name.into(),
    }
}

fn coordinate(text: &str, base: f64) -> Result<f64> {
    let value = match text.strip_prefix('~') {
        Some("") => base,
        Some(offset) => base + offset.parse::<f64>()?,
        None => text.parse::<f64>()?,
    };
    if !value.is_finite() {
        return Err("Invalid coordinate".into());
    }
    Ok(value)
}

impl State {
    pub fn address_of(&self, uuid: Uuid) -> Option<IpAddr> {
        self.addresses.lock().ok()?.get(&uuid).copied()
    }

    pub(super) async fn resolve_profile(&self, name: &str) -> Result<(Uuid, String)> {
        if let Some(player) = self
            .players
            .snapshots()?
            .into_iter()
            .find(|player| player.name.eq_ignore_ascii_case(name))
        {
            return Ok((player.uuid, player.name));
        }
        let known = self
            .access
            .lock()
            .map_err(|_| "access lists poisoned")?
            .known(name);
        if let Some(profile) = known {
            return Ok(profile);
        }
        if let Ok(uuid) = Uuid::parse_str(name) {
            return Ok((uuid, name.into()));
        }
        if !name
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || byte == b'_')
            || name.is_empty()
            || name.len() > 16
        {
            return Err("Invalid player name".into());
        }
        match &self.auth {
            Some(auth) => Ok(auth
                .lookup(name)
                .await
                .map_err(|error| format!("Could not look up {name}: {error}"))?
                .ok_or("That player does not exist")?),
            None => Ok((crate::connection::offline_uuid(name), name.into())),
        }
    }

    fn refresh_commands(&self, uuid: Uuid) {
        let level = self.player_level(uuid);
        let names = self.command_names(level);
        let names: Vec<&str> = names.iter().map(String::as_str).collect();
        let _ = self
            .players
            .send_to(uuid, packets::command_tree(&names, level).into());
    }

    fn broadcast_chat(&self, line: &str) -> Result<()> {
        tracing::info!("[Chat] {line}");
        self.players.broadcast(packets::system_chat(line).into())?;
        Ok(())
    }

    pub(super) fn message_command(
        &self,
        source: CommandSource<'_>,
        args: &[String],
    ) -> Result<Vec<String>> {
        let [target, rest @ ..] = args else {
            return Ok(vec!["Usage: /msg <player> <message>".into()]);
        };
        if rest.is_empty() {
            return Ok(vec!["Usage: /msg <player> <message>".into()]);
        }
        let message = joined(rest);
        let message = crate::chat::validate(&message).map_err(|error| error.to_string())?;
        let player = self.online_player(target)?;
        let sender = source_label(source);
        self.players.send_to(
            player.uuid,
            packets::system_chat(&format!("§7§o{sender} whispers to you: {message}")).into(),
        )?;
        tracing::info!("[Msg] {sender} -> {}: {message}", player.name);
        Ok(vec![format!(
            "§7§oYou whisper to {}: {message}",
            player.name
        )])
    }

    pub(super) fn say_command(
        &self,
        source: CommandSource<'_>,
        args: &[String],
        action: bool,
    ) -> Result<Vec<String>> {
        if args.is_empty() {
            return Ok(vec![
                if action {
                    "Usage: /me <action>"
                } else {
                    "Usage: /say <message>"
                }
                .into(),
            ]);
        }
        let message = joined(args);
        let message = crate::chat::validate(&message).map_err(|error| error.to_string())?;
        let name = source_label(source);
        let line = if action {
            format!("* {name} {message}")
        } else {
            format!("[{name}] {message}")
        };
        self.broadcast_chat(&line)?;
        Ok(vec![])
    }

    pub(super) fn kick_command(&self, args: &[String]) -> Result<Vec<String>> {
        let [target, rest @ ..] = args else {
            return Ok(vec!["Usage: /kick <player> [reason]".into()]);
        };
        let player = self.online_player(target)?;
        let reason = if rest.is_empty() {
            "Kicked by an operator".to_owned()
        } else {
            joined(rest)
        };
        self.players.kick(player.uuid, &reason)?;
        tracing::info!(player = %player.name, %reason, "Player kicked");
        Ok(vec![format!("Kicked {}: {reason}", player.name)])
    }

    pub(super) async fn ban_command(
        &self,
        source: CommandSource<'_>,
        args: &[String],
    ) -> Result<Vec<String>> {
        let [target, rest @ ..] = args else {
            return Ok(vec!["Usage: /ban <player> [reason]".into()]);
        };
        let (uuid, name) = self.resolve_profile(target).await?;
        let reason = (!rest.is_empty()).then(|| joined(rest));
        let fresh = self
            .access
            .lock()
            .map_err(|_| "access lists poisoned")?
            .ban(uuid, &name, &source_label(source), reason.as_deref())?;
        if !fresh {
            return Ok(vec![format!("{name} was already banned; reason updated")]);
        }
        let message = crate::access::Denial::Banned(
            reason.unwrap_or_else(|| "Banned by an operator.".into()),
        )
        .message();
        self.players.kick(uuid, &message)?;
        tracing::info!(player = %name, "Player banned");
        Ok(vec![format!("Banned {name}")])
    }

    pub(super) fn ban_ip_command(
        &self,
        source: CommandSource<'_>,
        args: &[String],
    ) -> Result<Vec<String>> {
        let [target, rest @ ..] = args else {
            return Ok(vec!["Usage: /ban-ip <address|player> [reason]".into()]);
        };
        let ip: IpAddr = match target.parse() {
            Ok(ip) => ip,
            Err(_) => self
                .address_of(self.online_player(target)?.uuid)
                .ok_or("That player's address is unknown")?,
        };
        let reason = (!rest.is_empty()).then(|| joined(rest));
        self.access
            .lock()
            .map_err(|_| "access lists poisoned")?
            .ban_ip(ip, &source_label(source), reason.as_deref())?;
        let message = crate::access::Denial::IpBanned(
            reason.unwrap_or_else(|| "Banned by an operator.".into()),
        )
        .message();
        let mut kicked = 0;
        for player in self.players.snapshots()? {
            if self.address_of(player.uuid) == Some(ip) {
                self.players.kick(player.uuid, &message)?;
                kicked += 1;
            }
        }
        tracing::info!(%ip, kicked, "Address banned");
        Ok(vec![format!(
            "Banned IP {ip}; disconnected {kicked} player(s)"
        )])
    }

    pub(super) fn pardon_command(&self, args: &[String], ip: bool) -> Result<Vec<String>> {
        let [target] = args else {
            return Ok(vec![
                if ip {
                    "Usage: /pardon-ip <address>"
                } else {
                    "Usage: /pardon <player>"
                }
                .into(),
            ]);
        };
        let mut access = self.access.lock().map_err(|_| "access lists poisoned")?;
        if ip {
            let address: IpAddr = target.parse().map_err(|_| "Invalid IP address")?;
            return Ok(vec![if access.pardon_ip(address)? {
                format!("Unbanned IP {address}")
            } else {
                "That IP address is not banned".into()
            }]);
        }
        Ok(vec![match access.pardon(target)? {
            Some(name) => format!("Unbanned {name}"),
            None => "That player is not banned".into(),
        }])
    }

    pub(super) fn banlist_command(&self, args: &[String]) -> Result<Vec<String>> {
        let access = self.access.lock().map_err(|_| "access lists poisoned")?;
        let mode = args.first().map_or("players", String::as_str);
        let lines = match mode {
            "ips" => access
                .banned_ips()
                .iter()
                .map(|ban| format!("{} by {}: {}", ban.ip, ban.source, ban.reason))
                .collect::<Vec<_>>(),
            "players" => access
                .banned_players()
                .iter()
                .map(|ban| format!("{} by {}: {}", ban.name, ban.source, ban.reason))
                .collect(),
            _ => return Ok(vec!["Usage: /banlist [players|ips]".into()]),
        };
        let mut replies = vec![format!("There are {} ban(s):", lines.len())];
        replies.extend(lines);
        Ok(replies)
    }

    pub(super) async fn whitelist_command(&self, args: &[String]) -> Result<Vec<String>> {
        let usage = || {
            Ok(vec![
                "Usage: /whitelist on|off|list|reload|add <player>|remove <player>".into(),
            ])
        };
        let Some(action) = args.first() else {
            return usage();
        };
        let reply = match (action.as_str(), args.get(1)) {
            ("on" | "off", None) => {
                let enabled = action == "on";
                // Serialize concurrent toggles through publication, then release
                // this guard before enforcing the whitelist on connected players.
                let mut access = self.access.lock().map_err(|_| "access lists poisoned")?;
                let path = access.directory().join("server.properties");
                crate::config::set_property(&path, "white-list", &enabled.to_string())?;
                access.set_whitelist_enabled(enabled);
                format!("Whitelist is now {}", if enabled { "on" } else { "off" })
            }
            ("list", None) => {
                let access = self.access.lock().map_err(|_| "access lists poisoned")?;
                let names: Vec<_> = access
                    .whitelisted()
                    .iter()
                    .map(|entry| entry.name.clone())
                    .collect();
                format!(
                    "There are {} whitelisted player(s): {}",
                    names.len(),
                    names.join(", ")
                )
            }
            ("reload", None) => {
                self.access
                    .lock()
                    .map_err(|_| "access lists poisoned")?
                    .reload()?;
                "Reloaded the whitelist".into()
            }
            ("add", Some(target)) => {
                let (uuid, name) = self.resolve_profile(target).await?;
                let fresh = self
                    .access
                    .lock()
                    .map_err(|_| "access lists poisoned")?
                    .whitelist_add(uuid, &name)?;
                if fresh {
                    format!("Added {name} to the whitelist")
                } else {
                    format!("{name} is already whitelisted")
                }
            }
            ("remove", Some(target)) => {
                let removed = self
                    .access
                    .lock()
                    .map_err(|_| "access lists poisoned")?
                    .whitelist_remove(target)?;
                match removed {
                    Some(name) => format!("Removed {name} from the whitelist"),
                    None => "That player is not whitelisted".into(),
                }
            }
            _ => return usage(),
        };
        self.enforce_whitelist()?;
        Ok(vec![reply])
    }

    fn enforce_whitelist(&self) -> Result<()> {
        if !self.properties.enforce_whitelist {
            return Ok(());
        }
        let denied: Vec<PlayerSnapshot> = {
            let access = self.access.lock().map_err(|_| "access lists poisoned")?;
            if !access.whitelist_enabled() {
                return Ok(());
            }
            self.players
                .snapshots()?
                .into_iter()
                .filter(|player| {
                    !access.is_whitelisted(player.uuid) && !self.is_operator(player.uuid)
                })
                .collect()
        };
        for player in denied {
            self.players.kick(
                player.uuid,
                &crate::access::Denial::NotWhitelisted.message(),
            )?;
        }
        Ok(())
    }

    pub(super) async fn operator_command(
        &self,
        source: CommandSource<'_>,
        args: &[String],
        grant: bool,
    ) -> Result<Vec<String>> {
        let [target] = args else {
            return Ok(vec![
                if grant {
                    "Usage: /op <player>"
                } else {
                    "Usage: /deop <player>"
                }
                .into(),
            ]);
        };
        let (uuid, name) = if grant {
            self.resolve_profile(target).await?
        } else {
            let known = self
                .operators
                .lock()
                .map_err(|_| "operator lock poisoned")?
                .lookup_by_name(target)
                .map(|entry| (entry.uuid, entry.name.clone()));
            match known {
                Some(profile) => profile,
                None => self.resolve_profile(target).await?,
            }
        };
        let changed = {
            let mut operators = self
                .operators
                .lock()
                .map_err(|_| "operator lock poisoned")?;
            if grant {
                operators.grant(uuid, &name, self.properties.op_permission_level)?
            } else {
                operators.revoke(uuid)?
            }
        };
        self.refresh_commands(uuid);
        tracing::info!(operator = %name, granted = grant, changed, "Operator list updated");
        if changed {
            self.notify_operators(
                source,
                if grant {
                    "commands.op.success"
                } else {
                    "commands.deop.success"
                },
                &[&name],
                None,
            )?;
            if matches!(source, CommandSource::Player { .. }) {
                return Ok(vec![]);
            }
        }
        Ok(vec![match (grant, changed) {
            (true, true) => format!("Made {name} a server operator"),
            (true, false) => format!("{name} is already an operator"),
            (false, true) => format!("Made {name} no longer a server operator"),
            (false, false) => format!("{name} is not an operator"),
        }])
    }

    pub(super) fn teleport_command(
        &self,
        source: CommandSource<'_>,
        args: &[String],
    ) -> Result<Vec<String>> {
        let usage = || {
            Ok(vec!["Usage: /tp <x> <y> <z> | /tp <target> | /tp <player> <target> | /tp <player> <x> <y> <z>".into()])
        };
        let (subject, destination) = match args {
            [target] => (self.source_player(source)?, Err(target.as_str())),
            [player, target] => (self.online_player(player)?, Err(target.as_str())),
            [x, y, z] => (self.source_player(source)?, Ok([x, y, z])),
            [player, x, y, z] => (self.online_player(player)?, Ok([x, y, z])),
            _ => return usage(),
        };
        let current = subject.position;
        let (dimension, position) = match destination {
            Ok([x, y, z]) => (
                subject.dimension,
                Position {
                    xyz: [
                        coordinate(x, current.xyz[0])?,
                        coordinate(y, current.xyz[1])?,
                        coordinate(z, current.xyz[2])?,
                    ],
                    ..current
                },
            ),
            Err(target) => {
                let target = self.online_player(target)?;
                (target.dimension, target.position)
            }
        };
        if !world_view::valid_position(position) || !(-2048.0..=2048.0).contains(&position.xyz[1]) {
            return Ok(vec!["Destination is outside the world".into()]);
        }
        if self.world_in(dimension).is_none()
            || !self
                .players
                .teleport_in(subject.uuid, Some(dimension), position)?
        {
            return Ok(vec![format!(
                "{} cannot be teleported right now",
                subject.name
            )]);
        }
        let [x, y, z] = position.xyz;
        Ok(vec![format!(
            "Teleported {} to {x:.1}, {y:.1}, {z:.1}",
            subject.name
        )])
    }

    pub(super) async fn kill_command(
        &self,
        source: CommandSource<'_>,
        args: &[String],
    ) -> Result<Vec<String>> {
        if let [selector] = args
            && let Some(filter) = selector.strip_prefix("@e")
        {
            return self.kill_entities(filter).await;
        }
        let player = match args {
            [] => self.source_player(source)?,
            [name] => self.online_player(name)?,
            _ => return Ok(vec!["Usage: /kill [player]".into()]),
        };
        let message = format!("{} was killed", player.name);
        if self
            .players
            .damage(player.uuid, 1.0e9, &message, "minecraft:generic_kill", true)?
        {
            self.broadcast_chat(&message)?;
            Ok(vec![format!("Killed {}", player.name)])
        } else {
            Ok(vec![format!("{} is already dead", player.name)])
        }
    }

    async fn kill_entities(&self, filter: &str) -> Result<Vec<String>> {
        let kind = match filter {
            "" => None,
            filter => {
                let inner = filter
                    .strip_prefix('[')
                    .and_then(|rest| rest.strip_suffix(']'))
                    .and_then(|rest| rest.strip_prefix("type="))
                    .ok_or("Supported entity selectors: @e and @e[type=<entity>]")?;
                Some(inner.strip_prefix("minecraft:").unwrap_or(inner).to_owned())
            }
        };
        let mut count = 0;
        if kind.as_deref().is_none_or(|kind| kind == "tnt") {
            for tnt in self
                .tnt
                .iter()
                .chain(self.realms.iter().filter_map(|realm| realm.tnt.as_ref()))
            {
                count += tnt.remove_all().await?;
            }
        }
        let mob = match kind.as_deref() {
            None => None,
            Some("tnt") => return Ok(vec![format!("Killed {count} entities")]),
            Some(name) => Some(
                zerqon_entities::MobKind::from_name(name)
                    .ok_or_else(|| format!("Unknown entity type: {name}"))?,
            ),
        };
        for mobs in self.all_mobs() {
            count += mobs.remove_all(mob).await?;
        }
        Ok(vec![format!("Killed {count} entities")])
    }

    pub(super) async fn save_command(&self) -> Result<Vec<String>> {
        if let Some(inventories) = &self.inventories {
            inventories.checkpoint_all().await?;
        }
        for world in self
            .world
            .iter()
            .chain(self.realms.iter().map(|realm| &realm.world))
        {
            world.save_fluid_ticks().await?;
            world.save_redstone_ticks().await?;
        }
        if let Some(world) = &self.world {
            world.check_available()?;
            let store = Arc::clone(&world.store);
            tokio::task::spawn_blocking(move || store.sync()).await??;
        }
        Ok(vec!["Saved the game".into()])
    }
}

#[cfg(test)]
mod tests {
    use super::{CommandSource, State, coordinate};

    #[tokio::test]
    async fn failed_whitelist_toggle_preserves_login_policy_and_success_survives_reload() {
        use crate::config::{Properties, Settings, initialize};
        use std::fs;

        let root = tempfile::tempdir().unwrap();
        initialize(root.path()).unwrap();
        let path = root.path().join("server.properties");
        let backup = root.path().join("previous.properties");
        let (shutdown, _) = tokio::sync::watch::channel(false);
        let state = State::new(
            root.path(),
            Properties::load(&path).unwrap(),
            Settings {
                java_plugins: false,
                update_check: false,
                ..Settings::default()
            },
            true,
            shutdown,
            None,
        )
        .await
        .unwrap();
        let user = uuid::Uuid::from_u128(42);
        for (command, enabled) in [("whitelist on", true), ("whitelist off", false)] {
            fs::rename(&path, &backup).unwrap();
            fs::create_dir(&path).unwrap();
            assert!(
                state
                    .command(CommandSource::Console, command)
                    .await
                    .is_err()
            );
            {
                let access = state.access.lock().unwrap();
                assert_eq!(access.whitelist_enabled(), !enabled);
                assert_eq!(access.check(user, None, false).is_ok(), enabled);
            }
            fs::remove_dir(&path).unwrap();
            fs::rename(&backup, &path).unwrap();
            assert_eq!(Properties::load(&path).unwrap().white_list, !enabled);
            state
                .command(CommandSource::Console, command)
                .await
                .unwrap();
            state
                .command(CommandSource::Console, "whitelist reload")
                .await
                .unwrap();
            let persisted = Properties::load(&path).unwrap();
            assert!(persisted.online_mode);
            assert_eq!(persisted.white_list, enabled);
            let access = state.access.lock().unwrap();
            assert_eq!(access.whitelist_enabled(), enabled);
            assert_eq!(access.check(user, None, false).is_ok(), !enabled);
            assert!(access.check(user, None, true).is_ok());
        }
    }

    #[test]
    fn relative_coordinates_follow_vanilla_tilde_syntax() {
        assert_eq!(coordinate("~", 10.0).unwrap(), 10.0);
        assert_eq!(coordinate("~-2.5", 10.0).unwrap(), 7.5);
        assert_eq!(coordinate("4", 10.0).unwrap(), 4.0);
        assert!(coordinate("~x", 0.0).is_err());
        assert!(coordinate("NaN", 0.0).is_err());
    }
}
