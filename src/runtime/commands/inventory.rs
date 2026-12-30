use super::{Builtin, CommandSource, GameMode, Result, State, outcome, usage};

impl State {
    pub(super) async fn clear_command(
        &self,
        source: CommandSource<'_>,
        command: &Builtin,
        args: &[String],
    ) -> Result<Vec<String>> {
        let players = match args {
            [] if matches!(source, CommandSource::Console) => {
                return Ok(vec!["Usage: /clear <targets> [item] [maxCount]".into()]);
            }
            [] => vec![self.source_player(source)?],
            [target, ..] if args.len() < 4 => self.select_players(source, target).await?,
            _ => return usage(command),
        };
        let item = args.get(1).map(|item| self.item_test(item)).transpose()?;
        let limit = match args.get(2) {
            Some(limit) => Some(limit.parse::<u32>()?),
            None => None,
        };
        let inventories = self
            .inventories
            .as_ref()
            .ok_or("Inventory service unavailable")?;
        let mut count = 0;
        for player in &players {
            count += match &item {
                None => inventories.clear_player(player.uuid, player.id).await? as usize,
                Some(wanted) => {
                    let wanted = wanted.clone();
                    inventories
                        .take_matching(player.uuid, player.id, limit, move |stack| {
                            wanted.holds(stack)
                        })
                        .await?
                }
            };
        }
        let whom = match players.as_slice() {
            [player] => format!("player {}", player.name),
            _ => format!("{} players", players.len()),
        };
        if count == 0 {
            super::execute::failed();
            return Ok(vec![format!("No items were found on {whom}")]);
        }
        outcome(count);
        if limit == Some(0) {
            return Ok(vec![format!("Found {count} matching item(s) on {whom}")]);
        }
        if let [player] = players.as_slice() {
            self.notify_operators(
                source,
                "commands.clear.success.single",
                &[&count.to_string(), &player.name],
                None,
            )?;
            if matches!(source, CommandSource::Player { .. }) {
                return Ok(Vec::new());
            }
        }
        Ok(vec![format!("Removed {count} item(s) from {whom}")])
    }

    pub(super) fn default_mode_command(
        &self,
        source: CommandSource<'_>,
        command: &Builtin,
        args: &[String],
    ) -> Result<Vec<String>> {
        let [label] = args else {
            return usage(command);
        };
        let Some(mode) = GameMode::parse(label) else {
            return usage(command);
        };
        let (label, key) = (mode.name(), mode.key());
        {
            // Share the whitelist writer's lock through publication. Changing
            // a default never rewrites an existing player record.
            let access = self.access.lock().map_err(|_| "access lists poisoned")?;
            let path = access.directory().join("server.properties");
            crate::config::set_property(&path, "gamemode", label)?;
            if let Some(inventories) = &self.inventories {
                inventories.set_default_mode(mode);
            }
        }
        self.notify_operators(source, "commands.defaultgamemode.success", &[], Some(key))?;
        Ok(match source {
            CommandSource::Console => vec![format!("The default game mode is now {label}")],
            CommandSource::Player { .. } => Vec::new(),
        })
    }
}
