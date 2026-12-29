use super::{Builtin, CommandSource, GameMode, Result, State, usage};

impl State {
    pub(super) async fn clear_command(
        &self,
        source: CommandSource<'_>,
        command: &Builtin,
        args: &[String],
    ) -> Result<Vec<String>> {
        let player = match args {
            [] if matches!(source, CommandSource::Console) => {
                return Ok(vec!["Usage: /clear <player>".into()]);
            }
            [] => self.source_player(source)?,
            [target] => self.online_player(target)?,
            _ => return usage(command),
        };
        let count = self
            .inventories
            .as_ref()
            .ok_or("Inventory service unavailable")?
            .clear_player(player.uuid, player.id)
            .await?;
        if count == 0 {
            return Ok(vec![format!(
                "No items were found on player {}",
                player.name
            )]);
        }
        self.notify_operators(
            source,
            "commands.clear.success.single",
            &[&count.to_string(), &player.name],
            None,
        )?;
        Ok(match source {
            CommandSource::Console => vec![format!(
                "Removed {count} item(s) from player {}",
                player.name
            )],
            CommandSource::Player { .. } => Vec::new(),
        })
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
        let (mode, key) = match label.as_str() {
            "survival" => (GameMode::Survival, "gameMode.survival"),
            "creative" => (GameMode::Creative, "gameMode.creative"),
            _ => return usage(command),
        };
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
