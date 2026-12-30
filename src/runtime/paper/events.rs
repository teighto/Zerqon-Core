//! What happens in the game, as questions to the Bukkit plugins.
use super::*;
use crate::{
    packets,
    player_store::encode_stack,
    players::{PlayerSnapshot, Position},
    rich_text,
    runtime::CommandSource,
};
use zerqon_blocks::{Bounds, Direction, Interaction, Placement, StateId};
use zerqon_inventory::{Hand, Slot, UseOnRequest};
use zerqon_world::{Chunk, Dimension, DropKey};

/// The terrain around a player, to find out what an item would do there.
pub(in crate::runtime) struct Near {
    chunks: std::collections::BTreeMap<(i32, i32), Arc<Chunk>>,
    eye: [f64; 3],
    bounds: Bounds,
}

impl Near {
    pub(in crate::runtime) async fn load(state: &State, player: &PlayerSnapshot) -> Result<Self> {
        let world = state
            .world_in(player.dimension)
            .ok_or("World unavailable")?;
        let [x, y, z] = player.position.xyz;
        let (cx, cz) = crate::world_view::center(x, z);
        let mut chunks = std::collections::BTreeMap::new();
        for x in cx - 1..=cx + 1 {
            for z in cz - 1..=cz + 1 {
                chunks.insert((x, z), world.chunk(x, z).await?);
            }
        }
        let low = player.dimension.min_y();
        let high = low + player.dimension.height() as i32 - 1;
        Ok(Self {
            chunks,
            eye: [x, y + 1.62, z],
            bounds: Bounds {
                min: zerqon_blocks::Position::new(-30_000_000, low, -30_000_000),
                max: zerqon_blocks::Position::new(30_000_000, high, 30_000_000),
            },
        })
    }

    pub(in crate::runtime) fn block(&self, position: zerqon_blocks::Position) -> Option<StateId> {
        self.chunks
            .get(&(position.x.div_euclid(16), position.z.div_euclid(16)))?
            .get_block(
                position.x.rem_euclid(16) as u8,
                position.y,
                position.z.rem_euclid(16) as u8,
            )
            .map(StateId)
    }

    pub(in crate::runtime) fn interaction(&self) -> Interaction<'_> {
        Interaction {
            eye: self.eye,
            block_range: 5.0,
            creative: true,
            operator: true,
            bounds: self.bounds,
            blockers: &[],
        }
    }
}

/// What plugins decided about a click.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(crate) enum Click {
    Allowed,
    Refused,
}

/// Which mouse button hit what.
#[derive(Clone, Copy)]
pub(crate) struct Clicked<'a> {
    pub action: &'static str,
    pub block: [i32; 3],
    pub face: &'a str,
    pub offhand: bool,
}

fn face_name(face: zerqon_inventory::Face) -> &'static str {
    Direction::from_id(face as u8).map_or("up", Direction::name)
}

impl<'a> Clicked<'a> {
    pub(crate) fn use_on(request: &UseOnRequest) -> Clicked<'a> {
        Clicked {
            action: "right_click_block",
            block: [request.block.x, request.block.y, request.block.z],
            face: face_name(request.face),
            offhand: request.hand == Hand::Off,
        }
    }

    /// Somebody jumps on farmland, eggs and the like.
    pub(crate) fn step(block: [i32; 3]) -> Clicked<'a> {
        Clicked {
            action: "physical",
            block,
            face: "self",
            offhand: false,
        }
    }

    pub(crate) fn hit(request: &zerqon_inventory::PlayerActionRequest) -> Clicked<'a> {
        Clicked {
            action: "left_click_block",
            block: [request.block.x, request.block.y, request.block.z],
            face: face_name(request.face),
            offhand: false,
        }
    }
}

impl State {
    /// Tells plugins that a player joined. Its own line waits in `announce`.
    pub(in crate::runtime) async fn paper_session(&self, uuid: Uuid, session: i32, joining: bool) {
        if !self.paper_active() {
            return;
        }
        let name = if joining {
            "player_join"
        } else {
            "player_quit"
        };
        match self
            .paper_player_event(uuid, session, name, json!({}))
            .await
        {
            Ok(Verdict {
                announcement: Some(text),
                ..
            }) => self
                .paper
                .announcements()
                .insert(uuid, text)
                .map_or((), drop),
            Ok(_) => {}
            Err(error) => tracing::warn!(event = name, %error, "Bukkit plugins missed an event"),
        }
    }

    /// Says that a player joined or left, unless a plugin chose other words.
    pub(crate) fn announce_session(&self, uuid: Uuid, standard: &str) -> Result<()> {
        let chosen = self.paper.announcements().remove(&uuid);
        let packet = match chosen {
            None => packets::system_chat(standard),
            Some(Value::Null) => return Ok(()),
            Some(text) => rich_text::system_chat(&text, false)?,
        };
        Ok(self.players.broadcast(packet.into())?)
    }

    /// A line that somebody typed. Plugins see it before any command runs.
    pub async fn typed_command(
        &self,
        source: CommandSource<'_>,
        input: &str,
    ) -> Result<Vec<String>> {
        // A client leaves out the first slash; the rest belongs to the name, as
        // in WorldEdit's "//set". In the console one slash may be typed.
        let line = match source {
            CommandSource::Console => input.strip_prefix('/').unwrap_or(input),
            CommandSource::Player { .. } => input,
        };
        let verdict = match source {
            CommandSource::Console if self.paper_wants("server_command") => {
                self.paper_event(json!({"event": "server_command", "command": line}))
                    .await?
            }
            CommandSource::Console => Verdict::default(),
            CommandSource::Player {
                uuid, session_id, ..
            } => {
                let event = json!({"command": line});
                self.paper_decides(uuid, session_id, "player_command", event)
                    .await
            }
        };
        if verdict.cancelled {
            return Ok(Vec::new());
        }
        self.command(source, verdict.command.as_deref().unwrap_or(line))
            .await
    }

    pub(crate) async fn paper_suggestions(
        &self,
        uuid: Uuid,
        session: i32,
        line: &str,
    ) -> Option<Vec<String>> {
        let line = line.strip_prefix('/').unwrap_or(line);
        let name = line.split(' ').next()?;
        // Names of commands are completed by the server itself.
        if !line.contains(' ') || !self.paper_command_known(&name.to_ascii_lowercase()) {
            return None;
        }
        match self
            .paper_player_event(uuid, session, "complete", json!({"line": line}))
            .await
        {
            Ok(verdict) => Some(verdict.suggestions),
            Err(error) => {
                tracing::debug!(%error, "Plugins gave no suggestions");
                Some(Vec::new())
            }
        }
    }

    /// Asks plugins about a click. `usable` finds out whether the block itself
    /// reacts, which matters if only the item in the hand is refused.
    pub(crate) async fn paper_click(
        &self,
        uuid: Uuid,
        session: i32,
        clicked: Clicked<'_>,
    ) -> Result<Click> {
        if !self.paper_wants("block_interact") {
            return Ok(Click::Allowed);
        }
        let Some(player) = self.players.snapshot_of(uuid)? else {
            return Ok(Click::Refused);
        };
        let [x, y, z] = clicked.block;
        let event = json!({
            "dimension": player.dimension.key(), "x": x, "y": y, "z": z,
            "action": clicked.action, "face": clicked.face, "offhand": clicked.offhand,
        });
        let verdict = self
            .paper_decides(uuid, session, "block_interact", event)
            .await;
        let refused = verdict.cancelled
            || verdict.deny_item
                && !(clicked.action == "right_click_block"
                    && self.block_reacts(&player, clicked.block).await?);
        Ok(if refused {
            Click::Refused
        } else {
            Click::Allowed
        })
    }

    async fn block_reacts(&self, player: &PlayerSnapshot, [x, y, z]: [i32; 3]) -> Result<bool> {
        if self.players.is_sneaking(player.uuid, player.id)? {
            return Ok(false);
        }
        let rules = self.blocks.as_ref().ok_or("Block rules unavailable")?;
        let near = Near::load(self, player).await?;
        let position = zerqon_blocks::Position::new(x, y, z);
        let Some(block) = near.block(position) else {
            return Ok(false);
        };
        let key = rules.state(block)?.key();
        Ok(key.ends_with("_bed")
            || matches!(key, "minecraft:crafting_table" | "minecraft:stonecutter")
            || zerqon_inventory::Workstation::from_block(key).is_some()
            || crate::menus::anvil_block(key)
            || crate::menus::container_block(key)
            || key == crate::menus::ENDER_CHEST
            || rules
                .plan_use(
                    &|position| near.block(position),
                    &near.interaction(),
                    position,
                )
                .is_ok_and(|plan| plan.is_some()))
    }

    /// Asks plugins about a click into the air, if there is no block in reach.
    pub(crate) async fn paper_air_click(
        &self,
        uuid: Uuid,
        session: i32,
        (action, hand): (&'static str, Hand),
        rotation: Option<[f32; 2]>,
    ) -> Result<Click> {
        if !self.paper_wants("block_interact") {
            return Ok(Click::Allowed);
        }
        let Some(player) = self.players.snapshot_of(uuid)? else {
            return Ok(Click::Refused);
        };
        let rotation = rotation.unwrap_or([player.position.yaw, player.position.pitch]);
        if self
            .aimed_block(&player, rotation, "minecraft:water_bucket")
            .await?
            .is_some()
        {
            return Ok(Click::Allowed);
        }
        let clicked = Clicked {
            action,
            block: player.position.xyz.map(|axis| axis.floor() as i32),
            face: "up",
            offhand: hand == Hand::Off,
        };
        self.paper_click(uuid, session, clicked).await
    }

    /// Whether plugins let this player put the held block there.
    pub(in crate::runtime) async fn paper_place(
        &self,
        uuid: Uuid,
        session: i32,
        request: &UseOnRequest,
        held: &Slot,
    ) -> Result<bool> {
        if !self.paper_wants("block_place") {
            return Ok(true);
        }
        let (Some(held), Some(player)) = (held, self.players.snapshot_of(uuid)?) else {
            return Ok(true);
        };
        let rules = self.blocks.as_ref().ok_or("Block rules unavailable")?;
        let _item = rules.item(held.item().0)?;
        if rules.item_block(held.item().0)?.is_none() {
            return Ok(true);
        }
        let near = Near::load(self, &player).await?;
        let clicked =
            zerqon_blocks::Position::new(request.block.x, request.block.y, request.block.z);
        let sneaking = self.players.is_sneaking(uuid, session)?;
        let view = |position| near.block(position);
        // A door opens instead of taking the block in the hand.
        if !sneaking
            && rules
                .plan_use(&view, &near.interaction(), clicked)
                .is_ok_and(|plan| plan.is_some())
        {
            return Ok(true);
        }
        let Some(face) = Direction::from_id(request.face as u8) else {
            return Ok(true);
        };
        let properties = super::super::mixed::item_properties(held);
        let placement = Placement {
            clicked,
            face,
            local_hit: request.hit,
            look: [player.position.yaw, player.position.pitch],
            item: held.item().0,
            secondary_use: sneaking,
            properties: &properties,
        };
        // What cannot be placed is refused by the server itself.
        let Ok(plan) = rules.plan_placement(&view, &near.interaction(), &placement) else {
            return Ok(true);
        };
        let placed = |change: &&zerqon_blocks::BlockChange| Some(change.position) == plan.target();
        let Some(change) = plan.changes().iter().find(placed) else {
            return Ok(true);
        };
        let at = change.position;
        let event = json!({
            "dimension": player.dimension.key(), "x": at.x, "y": at.y, "z": at.z,
            "block": crate::server_queries::block_text(rules.state(change.replacement)?),
            "against": [clicked.x, clicked.y, clicked.z],
            "offhand": request.hand == Hand::Off,
        });
        let verdict = self
            .paper_decides(uuid, session, "block_place", event)
            .await;
        Ok(!verdict.cancelled)
    }

    /// Asks plugins about breaking a block. The second answer is whether the
    /// block may drop its items.
    pub(in crate::runtime) async fn paper_break(
        &self,
        uuid: Uuid,
        session: i32,
        [x, y, z]: [i32; 3],
    ) -> (bool, bool) {
        let event = json!({
            "dimension": self.dimension_of(uuid).key(), "x": x, "y": y, "z": z,
        });
        let verdict = self
            .paper_decides(uuid, session, "block_break", event)
            .await;
        (!verdict.cancelled, !verdict.no_drops)
    }

    pub(crate) async fn paper_drop_allowed(
        &self,
        uuid: Uuid,
        session: i32,
        stack: &Slot,
        all: bool,
    ) -> Result<bool> {
        let (Some(dropped), Some(items)) = (stack, &self.items) else {
            return Ok(true);
        };
        if !self.paper_wants("player_drop") {
            return Ok(true);
        }
        let count = if all { dropped.count() } else { 1 };
        let dropped = Some(dropped.with_count(count)?);
        let event = json!({"item": encode_stack(&dropped, items)?});
        let verdict = self
            .paper_decides(uuid, session, "player_drop", event)
            .await;
        Ok(!verdict.cancelled)
    }

    pub(crate) async fn paper_respawned(
        &self,
        uuid: Uuid,
        session: i32,
        dimension: Dimension,
        position: Position,
        bed: bool,
    ) {
        let [x, y, z] = position.xyz;
        let event = json!({
            "dimension": dimension.key(), "x": x, "y": y, "z": z,
            "yaw": position.yaw, "pitch": position.pitch, "bed": bed,
        });
        self.paper_decides(uuid, session, "player_respawn", event)
            .await;
    }

    /// Asks plugins about hits that wait, then lets them land.
    pub async fn settle_hits(&self) -> Result<()> {
        for hit in self.players.take_hits()? {
            let amount = match self.paper_damage(&hit).await {
                Ok(amount) => amount,
                Err(error) => {
                    tracing::warn!(%error, "Bukkit plugins did not get a damage event");
                    Some(hit.amount)
                }
            };
            if let Some(amount) = amount.filter(|amount| *amount > 0.0) {
                let _gameplay = self.gameplay.read().await;
                (hit.land)(&self.players, amount)?;
            }
        }
        Ok(())
    }

    async fn paper_damage(&self, hit: &crate::players::Hit) -> Result<Option<f32>> {
        let (uuid, session) = hit.victim;
        let Some(player) = self
            .players
            .snapshot_of(uuid)?
            .filter(|player| player.id == session)
        else {
            return Ok(None);
        };
        let mut event = json!({
            "event": "entity_damage",
            "entity": {"uuid": uuid, "dimension": player.dimension.key()},
            "cause": hit.cause, "amount": hit.amount,
        });
        if let Some(attacker) = hit.attacker {
            event["attacker"] = self.paper_entity(player.dimension, attacker)?;
        }
        let verdict = self.paper_event(event).await?;
        Ok((!verdict.cancelled).then(|| verdict.damage.unwrap_or(hit.amount)))
    }

    /// A player or mob by its entity id, or null.
    pub(super) fn paper_entity(&self, dimension: Dimension, id: i32) -> Result<Value> {
        let players = self.players.snapshots()?;
        if let Some(player) = players.iter().find(|player| player.id == id) {
            return Ok(json!({"uuid": player.uuid, "dimension": player.dimension.key()}));
        }
        let Some(mobs) = self.mobs_in(dimension) else {
            return Ok(Value::Null);
        };
        let mob = mobs
            .plugin_view()?
            .into_iter()
            .find(|mob| mob["id"] == json!(id));
        Ok(mob.map_or(Value::Null, |mut mob| {
            mob["dimension"] = json!(dimension.key());
            mob
        }))
    }

    /// Whether plugins let a player hurt this mob. Players are asked later,
    /// when the hit lands.
    pub(crate) async fn paper_attack_allowed(
        &self,
        attacker: Uuid,
        target: i32,
        amount: f32,
    ) -> Result<bool> {
        if !self.paper_wants("entity_damage") {
            return Ok(true);
        }
        let dimension = self.dimension_of(attacker);
        let entity = self.paper_entity(dimension, target)?;
        if entity.get("type").is_none() {
            return Ok(true);
        }
        let event = json!({
            "event": "entity_damage", "entity": entity, "cause": "entity_attack",
            "attacker": {"uuid": attacker, "dimension": dimension.key()}, "amount": amount,
        });
        Ok(!self.paper_event(event).await?.cancelled)
    }

    /// The death event. Returns what plugins changed about it.
    pub(in crate::runtime) async fn paper_death(
        &self,
        player: &PlayerSnapshot,
        text: Option<&str>,
        keep_inventory: bool,
    ) -> Result<Value> {
        let mut event = json!({"keep_inventory": keep_inventory});
        if let Some(text) = text {
            event["text"] = json!({"text": text});
        }
        if !keep_inventory
            && let (Some(inventories), Some(items)) = (&self.inventories, &self.items)
        {
            let (slots, _) = inventories.plugin_slots(player.uuid)?;
            let drops: Vec<_> = slots
                .iter()
                .filter(|slot| slot.is_some())
                .map(|slot| encode_stack(slot, items))
                .collect::<std::result::Result<_, _>>()?;
            event["drops"] = serde_json::to_value(drops)?;
            let level = crate::menus::experience_level(inventories.plugin_experience(player.uuid)?);
            event["experience"] = json!(level.saturating_mul(7).min(100));
        }
        let verdict = self
            .paper_decides(player.uuid, player.id, "player_death", event)
            .await;
        Ok(verdict.death.unwrap_or(Value::Null))
    }

    /// Puts items into the world as one stored change.
    pub(in crate::runtime) async fn paper_items_drop(
        &self,
        dimension: Dimension,
        records: Vec<crate::drop_record::DropRecord>,
    ) -> Result<()> {
        if records.is_empty() {
            return Ok(());
        }
        let world = self.world_in(dimension).ok_or("World unavailable")?;
        let drops = self.drops_in(dimension).ok_or("Items are unavailable")?;
        let mut lease = drops.reserve().await?;
        let _gameplay = self.gameplay.write().await;
        let mut keys = Vec::with_capacity(records.len());
        let mut writes = Vec::with_capacity(records.len());
        for record in records {
            let key = DropKey::new(Uuid::new_v4());
            writes.push(lease.stage(key, record)?);
            keys.push(key);
        }
        let store = world.store.clone();
        let result = tokio::task::spawn_blocking(move || {
            let reads = store.snapshot_domain(&[], &[], &keys)?;
            store.commit_domain(Uuid::new_v4(), &reads, &[], &[], &writes)
        })
        .await?;
        match result {
            Ok(receipt) => lease.publish_new(receipt.revision),
            Err(error) => {
                if world.store.check_available().is_err() {
                    world.stop_after_storage_failure();
                }
                Err(error.into())
            }
        }
    }
}
