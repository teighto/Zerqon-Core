//! Applies what plugins return: messages, world changes, timers and decisions.
use super::{CommandSource, State};
use crate::deeds::{Being, Deed};
use crate::{
    Result,
    java_plugins::JavaPluginError,
    players::{PlayerSnapshot, Position},
    plugin_storage::PluginStorage,
    rust_plugins::RustPluginError,
};
use std::{
    collections::{BTreeMap, BTreeSet},
    sync::{Arc, Mutex, MutexGuard, atomic::Ordering},
    time::Duration,
};
use tokio::time::Instant;
use uuid::Uuid;
use zerqon_plugin_api::{
    Action, Event, LogLevel, MAX_TIMERS, Subscription,
    native::{NativeCallbackContext, NativeSource},
};
use zerqon_world::Dimension;

const DECISION_TIMEOUT: Duration = Duration::from_secs(2);
const TIMER_BUDGET: Duration = Duration::from_secs(1);
const FLUSH_TICKS: u64 = 100;

struct Timer {
    due: u64,
    repeat: Option<u64>,
}

/// Owners are plugin names. Java plugins use the `java:` prefix, as commands do.
pub(super) struct Extensions {
    subscriptions: Mutex<BTreeMap<Subscription, BTreeSet<String>>>,
    timers: Mutex<BTreeMap<(String, String), Timer>>,
    storage: Arc<PluginStorage>,
    // Death handling must finish before the same player respawns elsewhere.
    pub(super) deaths: tokio::sync::Mutex<()>,
}

fn locked<T>(value: &Mutex<T>) -> MutexGuard<'_, T> {
    value.lock().unwrap_or_else(|error| error.into_inner())
}

impl Extensions {
    pub(super) fn new(storage: Arc<PluginStorage>) -> Self {
        Self {
            subscriptions: Mutex::default(),
            timers: Mutex::default(),
            storage,
            deaths: tokio::sync::Mutex::default(),
        }
    }

    pub(super) fn retain_owners(&self, keep: impl Fn(&str) -> bool) {
        for owners in locked(&self.subscriptions).values_mut() {
            owners.retain(|owner| keep(owner));
        }
        locked(&self.timers).retain(|(owner, _), _| keep(owner));
    }

    fn subscribers(&self, subscription: Subscription) -> Vec<String> {
        locked(&self.subscriptions)
            .get(&subscription)
            .map(|owners| owners.iter().cloned().collect())
            .unwrap_or_default()
    }

    fn schedule(&self, owner: &str, id: String, now: u64, delay: u64, repeat: Option<u64>) -> bool {
        let mut timers = locked(&self.timers);
        let key = (owner.to_owned(), id);
        if !timers.contains_key(&key)
            && timers.keys().filter(|(name, _)| name == owner).count() >= MAX_TIMERS
        {
            return false;
        }
        let due = now.saturating_add(delay);
        timers.insert(key, Timer { due, repeat });
        true
    }

    /// Takes the task that has waited longest, and plans its next run.
    fn take_due(&self, now: u64) -> Option<(String, String)> {
        let mut timers = locked(&self.timers);
        let key = timers
            .iter()
            .filter(|(_, timer)| timer.due <= now)
            .min_by_key(|(_, timer)| timer.due)
            .map(|(key, _)| key.clone())?;
        match timers.get(&key).and_then(|timer| timer.repeat) {
            Some(repeat) => {
                if let Some(timer) = timers.get_mut(&key) {
                    timer.due = now.saturating_add(repeat);
                }
            }
            None => {
                timers.remove(&key);
            }
        }
        Some(key)
    }
}

#[derive(Default)]
pub(super) struct Applied {
    pub replies: Vec<String>,
    pub cancelled: bool,
}

impl State {
    pub(super) async fn apply_actions(&self, plugin: &str, actions: Vec<Action>) -> Applied {
        let mut applied = Applied::default();
        let mut blocks: Vec<(String, [i32; 3], String)> = Vec::new();
        for action in actions {
            if let Action::SetBlock {
                dimension,
                x,
                y,
                z,
                block,
            } = action
            {
                blocks.push((dimension, [x, y, z], block));
                continue;
            }
            // Neighbouring block changes share one edit, but keep their place
            // among the other actions.
            self.place_blocks(plugin, std::mem::take(&mut blocks)).await;
            match action {
                Action::Reply { message } => applied.replies.push(message),
                Action::Cancel => applied.cancelled = true,
                action => {
                    let label = label(&action);
                    if let Err(error) = Box::pin(self.apply_action(plugin, action)).await {
                        tracing::warn!(%plugin, action = label, %error, "Plugin action failed");
                    }
                }
            }
        }
        self.place_blocks(plugin, blocks).await;
        applied
    }

    async fn place_blocks(&self, plugin: &str, blocks: Vec<(String, [i32; 3], String)>) {
        let mut edits: BTreeMap<&'static str, (Dimension, BTreeMap<[i32; 3], u32>)> =
            BTreeMap::new();
        for (dimension, position, block) in blocks {
            let edit = Dimension::from_key(&dimension)
                .ok_or_else(|| format!("Unknown dimension: {dimension}").into())
                .and_then(|dimension| Ok((dimension, self.block_state(&block)?)));
            match edit {
                Ok((dimension, block)) => {
                    edits
                        .entry(dimension.key())
                        .or_insert_with(|| (dimension, BTreeMap::new()))
                        .1
                        .insert(position, block);
                }
                Err(error) => {
                    let error: Box<dyn std::error::Error + Send + Sync> = error;
                    tracing::warn!(%plugin, action = "set_block", %error, "Plugin action failed");
                }
            }
        }
        for (_, (dimension, edits)) in edits {
            let result = match self.world_in(dimension) {
                Some(world) => world.edit_blocks(edits.into_iter().collect()).await,
                None => Err("Dimension is unavailable".into()),
            };
            if let Err(error) = result {
                tracing::warn!(%plugin, action = "set_block", %error, "Plugin action failed");
            }
        }
    }

    async fn apply_action(&self, plugin: &str, action: Action) -> Result<()> {
        match action {
            Action::Log { level, message } => match level {
                LogLevel::Info => tracing::info!(%plugin,"{message}"),
                LogLevel::Warn => tracing::warn!(%plugin,"{message}"),
                LogLevel::Error => tracing::error!(%plugin,"{message}"),
            },
            Action::RegisterCommand {
                name, permission, ..
            } => {
                let mut commands = self.commands.lock().map_err(|_| "command lock poisoned")?;
                if super::is_builtin(&name) || commands.contains_key(&name) {
                    tracing::warn!(%plugin,%name,"Command name already registered");
                } else {
                    commands.insert(name, (plugin.to_owned(), permission));
                }
            }
            Action::Subscribe { events } => {
                let mut subscriptions = locked(&self.extensions.subscriptions);
                for event in events {
                    subscriptions
                        .entry(event)
                        .or_default()
                        .insert(plugin.to_owned());
                }
            }
            Action::SendMessage { player, message } => {
                let player = Uuid::parse_str(&player)?;
                let packet = crate::packets::system_chat(&message).into();
                if !self.players.send_to(player, packet)? {
                    return Err("Player is not connected".into());
                }
            }
            Action::Broadcast { message } => {
                self.players
                    .broadcast(crate::packets::system_chat(&message).into())?;
            }
            Action::Kick { player, reason } => {
                if !self.players.kick(Uuid::parse_str(&player)?, &reason)? {
                    return Err("Player is not connected".into());
                }
                tracing::info!(%plugin, %player, %reason, "Player kicked by a plugin");
            }
            Action::Teleport {
                player,
                dimension,
                x,
                y,
                z,
            } => {
                let player = self.plugin_player(&player)?;
                let dimension = match dimension {
                    Some(key) => Dimension::from_key(&key)
                        .ok_or_else(|| format!("Unknown dimension: {key}"))?,
                    None => player.dimension,
                };
                let position = Position {
                    xyz: [x, y, z],
                    ..player.position
                };
                if self.world_in(dimension).is_none()
                    || !self
                        .players
                        .teleport_in(player.uuid, Some(dimension), position)?
                {
                    return Err("Player cannot be teleported right now".into());
                }
            }
            Action::GiveItem {
                player,
                item,
                count,
            } => {
                let player = self.plugin_player(&player)?;
                self.inventories
                    .as_ref()
                    .ok_or("Inventory service unavailable")?
                    .give(player.uuid, player.id, &item, count)
                    .await?;
            }
            Action::RunCommand { command } => {
                tracing::info!(%plugin, %command, "Plugin runs a server command");
                for line in self
                    .builtin_command(CommandSource::Console, &command)
                    .await?
                {
                    tracing::info!(%plugin, "{line}");
                }
            }
            Action::Schedule { id, delay, repeat } => {
                let now = self.tick.load(Ordering::Acquire);
                if !self.extensions.schedule(plugin, id, now, delay, repeat) {
                    return Err(format!("A plugin can have at most {MAX_TIMERS} tasks").into());
                }
            }
            Action::CancelTask { id } => {
                locked(&self.extensions.timers).remove(&(plugin.to_owned(), id));
            }
            Action::StorageSet { key, value } => self.extensions.storage.set(plugin, key, value)?,
            Action::StorageDelete { key } => self.extensions.storage.delete(plugin, &key),
            Action::Reply { .. } | Action::Cancel | Action::SetBlock { .. } => {}
        }
        Ok(())
    }

    fn plugin_player(&self, uuid: &str) -> Result<PlayerSnapshot> {
        Ok(self
            .players
            .snapshot_of(Uuid::parse_str(uuid)?)?
            .ok_or("Player is not connected")?)
    }

    /// Runs the plugin work of one tick. A plugin error never stops the server.
    pub async fn plugin_tick(&self, tick: u64) {
        let deadline = Instant::now() + TIMER_BUDGET;
        // Tasks that do not fit stay due, and the oldest one runs first next time.
        while Instant::now() < deadline
            && let Some((owner, id)) = self.extensions.take_due(tick)
        {
            let source = NativeCallbackContext {
                source: NativeSource::Server,
            };
            self.notify_plugin(&owner, &Event::Timer { id }, source, None)
                .await;
        }
        if tick.is_multiple_of(FLUSH_TICKS)
            && let Err(error) = self.flush_plugin_storage().await
        {
            tracing::error!(%error, "Plugin storage was not saved; it will be retried");
        }
    }

    pub async fn flush_plugin_storage(&self) -> Result<()> {
        self.extensions.storage.flush().await
    }

    async fn notify_plugin(
        &self,
        owner: &str,
        event: &Event,
        source: NativeCallbackContext,
        player: Option<(Uuid, i32)>,
    ) {
        if let Some(name) = owner.strip_prefix("java:") {
            match self.ask_java(name, event, player).await {
                Ok(_) => {}
                Err(error) => tracing::warn!(plugin = name, %error, "Java plugin event failed"),
            }
            return;
        }
        let results = self
            .plugins
            .dispatch(
                event,
                &source,
                Some(owner),
                &self.lifecycle.token(),
                Instant::now() + Duration::from_secs(1),
            )
            .await;
        for result in results {
            match result.result {
                Ok(output) => {
                    self.apply_rust_output(&result.name, &output).await;
                }
                Err(error) => {
                    tracing::error!(%error, plugin = result.name, "Rust plugin callback failed");
                }
            }
        }
    }

    /// Returns whether the plugin cancelled the event.
    async fn ask_java(
        &self,
        name: &str,
        event: &Event,
        player: Option<(Uuid, i32)>,
    ) -> Result<bool> {
        let java = self.java.current().ok_or(JavaPluginError::Stopped)?;
        let results = match player {
            Some((uuid, session)) => {
                let context = self.player_context(uuid, Some(session)).await?;
                java.dispatch_with_context(event.clone(), Some(name.into()), context)
                    .await?
            }
            None => java.dispatch(event.clone(), Some(name.into())).await?,
        };
        let mut cancelled = false;
        for result in results {
            if let Some(error) = &result.error {
                tracing::error!(plugin = result.name, %error, "Java plugin callback failed");
            }
            cancelled |= self.apply_java(result).await.cancelled;
        }
        Ok(cancelled)
    }

    fn active_subscribers(&self, event: &Event) -> Vec<String> {
        let Some(subscription) = event.subscription() else {
            return Vec::new();
        };
        if self.extensions.subscribers(subscription).is_empty() {
            return Vec::new();
        }
        self.forget_disabled_rust_commands();
        self.extensions.subscribers(subscription)
    }

    pub(crate) fn has_subscriber(&self, subscription: Subscription) -> bool {
        !self.extensions.subscribers(subscription).is_empty()
    }

    /// Asks every subscriber in turn, and stops at the first refusal. The caller
    /// must not hold gameplay, world or inventory locks. A plugin that is too
    /// busy to answer refuses; a plugin that crashed no longer takes part.
    pub(crate) async fn plugins_allow(&self, uuid: Uuid, session: i32, event: Event) -> bool {
        let source = NativeCallbackContext {
            source: NativeSource::Player {
                uuid,
                session_id: session,
            },
        };
        for owner in self.active_subscribers(&event) {
            if let Some(name) = owner.strip_prefix("java:") {
                match self.ask_java(name, &event, Some((uuid, session))).await {
                    Ok(false) => {}
                    Ok(true) => return false,
                    Err(error) => {
                        tracing::warn!(plugin = name, %error, "Java plugin did not decide");
                        if matches!(
                            error.downcast_ref::<JavaPluginError>(),
                            Some(JavaPluginError::QueueFull | JavaPluginError::Timeout)
                        ) {
                            return false;
                        }
                    }
                }
                continue;
            }
            let results = self
                .plugins
                .dispatch_decision(
                    &event,
                    &source,
                    &owner,
                    &self.lifecycle.token(),
                    Instant::now() + DECISION_TIMEOUT,
                )
                .await;
            for result in results {
                match result.result {
                    Ok(output) => {
                        if self.apply_rust_output(&owner, &output).await.cancelled {
                            return false;
                        }
                    }
                    Err(error) => {
                        tracing::warn!(plugin = owner, %error, "Rust plugin did not decide");
                        if matches!(
                            error,
                            RustPluginError::Busy
                                | RustPluginError::Deadline
                                | RustPluginError::Cancelled
                        ) {
                            return false;
                        }
                    }
                }
            }
        }
        true
    }

    pub(crate) async fn chat_allowed(
        &self,
        uuid: Uuid,
        session: i32,
        name: &str,
        message: &str,
    ) -> bool {
        if self.has_subscriber(Subscription::PlayerChat) {
            let event = Event::PlayerChat {
                uuid: uuid.to_string(),
                name: name.into(),
                message: message.into(),
            };
            if !self.plugins_allow(uuid, session, event).await {
                return false;
            }
        }
        let event = serde_json::json!({"message": message});
        !self
            .paper_decides(uuid, session, "player_chat", event)
            .await
            .cancelled
    }

    pub(super) async fn break_allowed(
        &self,
        uuid: Uuid,
        session: i32,
        [x, y, z]: [i32; 3],
    ) -> Result<bool> {
        if !self.has_subscriber(Subscription::BlockBreak) {
            return Ok(true);
        }
        let player = self.session_player(uuid, session)?;
        let event = Event::BlockBreak {
            uuid: uuid.to_string(),
            name: player.name,
            dimension: player.dimension.key().into(),
            x,
            y,
            z,
        };
        Ok(self.plugins_allow(uuid, session, event).await)
    }

    pub(crate) async fn interaction_allowed(
        &self,
        uuid: Uuid,
        session: i32,
        [x, y, z]: [i32; 3],
        item: Option<String>,
    ) -> Result<bool> {
        if !self.has_subscriber(Subscription::BlockInteract) {
            return Ok(true);
        }
        let player = self.session_player(uuid, session)?;
        let event = Event::BlockInteract {
            uuid: uuid.to_string(),
            name: player.name,
            dimension: player.dimension.key().into(),
            x,
            y,
            z,
            item,
        };
        Ok(self.plugins_allow(uuid, session, event).await)
    }

    /// Buckets and some other items are aimed by the server. The event names
    /// the block that would change, or nothing is asked if no block would.
    pub(crate) async fn aimed_use_allowed(
        &self,
        uuid: Uuid,
        session: i32,
        rotation: [f32; 2],
        item: String,
    ) -> Result<bool> {
        if !self.has_subscriber(Subscription::BlockInteract) {
            return Ok(true);
        }
        let player = self.session_player(uuid, session)?;
        match self.aimed_block(&player, rotation, &item).await? {
            Some(position) => {
                self.interaction_allowed(uuid, session, position, Some(item))
                    .await
            }
            None => Ok(true),
        }
    }

    pub(super) async fn aimed_block(
        &self,
        player: &PlayerSnapshot,
        rotation: [f32; 2],
        item: &str,
    ) -> Result<Option<[i32; 3]>> {
        let rules = self.blocks.as_ref().ok_or("Block rules unavailable")?;
        let near = super::paper::Near::load(self, player).await?;
        // A mob is released beside the block that a water bucket would fill,
        // and a spawn egg in the air needs the liquid that a bucket would take.
        let bucket = match item {
            "minecraft:bucket" | "minecraft:water_bucket" | "minecraft:lava_bucket" => item,
            "minecraft:sulfur_cube_bucket" => "minecraft:water_bucket",
            _ => "minecraft:bucket",
        };
        Ok(rules
            .plan_bucket(
                &|position| near.block(position),
                &near.interaction(),
                rotation,
                bucket,
            )
            .ok()
            .flatten()
            .and_then(|(plan, _)| plan.changes().first().map(|change| change.position))
            .map(|position| [position.x, position.y, position.z]))
    }

    fn session_player(&self, uuid: Uuid, session: i32) -> Result<PlayerSnapshot> {
        Ok(self
            .players
            .snapshot_of(uuid)?
            .filter(|player| player.id == session)
            .ok_or("Player is not connected")?)
    }

    /// Drops the belongings of players who died, then tells the plugins. The
    /// tick handles everybody; a respawn handles only its own player.
    pub async fn settle_deaths(&self, only: Option<(Uuid, i32)>) -> Result<()> {
        let deaths = {
            let _order = self.extensions.deaths.lock().await;
            let deaths = self.players.take_deaths(only)?;
            for death in &deaths {
                if let Err(error) = self.settle_death(&death.player).await {
                    if crate::managed_tasks::is_cleanup_failure(error.as_ref()) {
                        return Err(error);
                    }
                    tracing::warn!(player = %death.player.name, %error, "Items were kept because they could not be dropped");
                }
            }
            if only.is_none() {
                while let Some(line) = self.players.take_death_line(None) {
                    self.players.death_line(&line)?;
                }
            }
            deaths
        };
        for death in deaths.into_iter().filter(|death| death.notify) {
            self.count_death(&death.player.name, death.killer.as_deref())?;
            let at = death.player.position.xyz;
            let deeds = &self.players.deeds;
            deeds.tell(death.player.uuid, Deed::Died(death.slayer));
            if let Some(killer) = &death.killer
                && let Ok(killer) = self.online_player(killer)
                && killer.uuid != death.player.uuid
            {
                let victim = Being::player(at);
                let blow = Default::default();
                deeds.tell(killer.uuid, Deed::Killed { victim, blow });
            }
            let player = death.player;
            let event = Event::PlayerDeath {
                uuid: player.uuid.to_string(),
                name: player.name,
            };
            for owner in self.active_subscribers(&event) {
                let source = NativeCallbackContext {
                    source: NativeSource::Player {
                        uuid: player.uuid,
                        session_id: player.id,
                    },
                };
                self.notify_plugin(&owner, &event, source, Some((player.uuid, player.id)))
                    .await;
            }
        }
        Ok(())
    }

    /// Asks Bukkit plugins about a death, announces it and drops the items.
    async fn settle_death(&self, player: &PlayerSnapshot) -> Result<()> {
        let rule = super::rules::Rule::KeepInventory;
        let mut keep = self.players.rules.enabled(rule);
        let text = self.players.take_death_line(Some(&player.name));
        if !self.paper_wants("player_death") {
            if let Some(text) = text {
                self.players.death_line(&text)?;
            }
            return if keep {
                Ok(())
            } else {
                self.drop_belongings(player, None).await
            };
        }
        let changed = self.paper_death(player, text.as_deref(), keep).await?;
        if let Some(chosen) = changed.get("text") {
            if self
                .players
                .rules
                .enabled(super::rules::Rule::DeathMessages)
            {
                let packet = crate::rich_text::system_chat(chosen, false)?;
                self.players.broadcast(packet.into())?;
            }
        } else if let Some(text) = text
            && changed["silent"] != true
        {
            self.players.death_line(&text)?;
        }
        keep = changed["keep_inventory"].as_bool().unwrap_or(keep);
        if keep {
            return Ok(());
        }
        let Some(drops) = changed["drops"].as_array() else {
            let experience = changed["experience"].as_u64().map(|value| value as u32);
            return self.drop_belongings(player, experience).await;
        };
        // Plugins chose other items, so the player's own are only taken away.
        let inventories = self.inventories.as_ref().ok_or("No inventories")?;
        let records = drops
            .iter()
            .filter_map(|item| self.paper_item(item).transpose())
            .map(|stack| {
                let key = zerqon_world::DropKey::new(Uuid::new_v4());
                Ok(crate::item_drops::death_record(
                    key,
                    stack?,
                    player.position,
                ))
            })
            .collect::<Result<_>>()?;
        let level = inventories
            .experience_command(player.uuid, player.id, "query", true, 0)
            .await?;
        let change = crate::player_inventory::PluginChange {
            slots: (0..41).map(|slot| (slot, None)).collect(),
            experience: Some(0),
            ..Default::default()
        };
        inventories
            .plugin_change(player.uuid, player.id, change)
            .await?;
        self.paper_items_drop(player.dimension, records).await?;
        let experience = changed["experience"].as_u64().map(|value| value as u32);
        self.throwables.drop_experience(
            player.dimension,
            player.position.xyz,
            experience.unwrap_or(level.saturating_mul(7).min(100)),
        )
    }

    async fn drop_belongings(&self, player: &PlayerSnapshot, orbs: Option<u32>) -> Result<()> {
        let Some(inventories) = &self.inventories else {
            return Ok(());
        };
        let level = inventories
            .experience_command(player.uuid, player.id, "query", true, 0)
            .await?;
        super::mixed::edit_item(
            self,
            player.uuid,
            player.id,
            None,
            super::mixed::ItemAction::Death,
        )
        .await?;
        self.throwables.drop_experience(
            player.dimension,
            player.position.xyz,
            orbs.unwrap_or(level.saturating_mul(7).min(100)),
        )
    }
}

fn label(action: &Action) -> &'static str {
    match action {
        Action::Log { .. } => "log",
        Action::Reply { .. } => "reply",
        Action::RegisterCommand { .. } => "register_command",
        Action::Subscribe { .. } => "subscribe",
        Action::Cancel => "cancel",
        Action::SendMessage { .. } => "send_message",
        Action::Broadcast { .. } => "broadcast",
        Action::Kick { .. } => "kick",
        Action::Teleport { .. } => "teleport",
        Action::GiveItem { .. } => "give_item",
        Action::SetBlock { .. } => "set_block",
        Action::RunCommand { .. } => "run_command",
        Action::Schedule { .. } => "schedule",
        Action::CancelTask { .. } => "cancel_task",
        Action::StorageSet { .. } => "storage_set",
        Action::StorageDelete { .. } => "storage_delete",
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn extensions() -> Extensions {
        Extensions::new(Arc::default())
    }

    #[test]
    fn timers_run_oldest_first_and_repeat_without_catching_up() {
        let timers = extensions();
        assert!(timers.schedule("a", "late".into(), 0, 5, None));
        assert!(timers.schedule("b", "early".into(), 0, 3, Some(10)));
        assert_eq!(timers.take_due(2), None);
        assert_eq!(timers.take_due(20), Some(("b".into(), "early".into())));
        assert_eq!(timers.take_due(20), Some(("a".into(), "late".into())));
        assert_eq!(timers.take_due(20), None);
        assert_eq!(timers.take_due(29), None);
        assert_eq!(timers.take_due(30), Some(("b".into(), "early".into())));
    }

    #[test]
    fn a_plugin_cannot_exceed_its_timers_or_remove_those_of_others() {
        let timers = extensions();
        for index in 0..MAX_TIMERS {
            assert!(timers.schedule("a", index.to_string(), 0, 1, None));
        }
        assert!(!timers.schedule("a", "extra".into(), 0, 1, None));
        assert!(timers.schedule("a", "0".into(), 0, 9, None));
        assert!(timers.schedule("b", "extra".into(), 0, 1, None));
        timers.retain_owners(|owner| owner != "a");
        assert_eq!(timers.take_due(100), Some(("b".into(), "extra".into())));
        assert_eq!(timers.take_due(100), None);
    }
}
