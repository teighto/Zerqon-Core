//! What one player sees differently from the others because a plugin said so.
use super::*;

/// The sign that somebody writes on: its world, place and whether it is the front.
pub(crate) type WrittenSign = (Dimension, [i32; 3], bool);
/// The spectator, their world and place, and the entity they watch.
pub(crate) type Camera = (Uuid, Dimension, [f64; 3], i32);
pub(super) type Hidden = BTreeMap<Uuid, BTreeSet<Uuid>>;

#[derive(Default)]
pub(super) struct Personal {
    /// By viewer, the players that the viewer must not see.
    pub(super) hidden: Hidden,
    /// A time of day, or its distance from the time of the world.
    times: BTreeMap<Uuid, (i64, bool)>,
    signs: BTreeMap<Uuid, WrittenSign>,
}

/// Everybody online: first the spectators, then the others who must not see them.
pub(super) fn split_spectators(players: &BTreeMap<Uuid, Player>) -> [Vec<Uuid>; 2] {
    let online = || players.iter().filter(|(_, player)| player.active);
    let spectates = |player: &Player| player.game_mode == GameMode::Spectator;
    if !online().any(|(_, player)| spectates(player)) {
        return Default::default();
    }
    let (watching, others): (Vec<_>, Vec<_>) = online().partition(|(_, player)| spectates(player));
    [watching, others].map(|players| players.into_iter().map(|(uuid, _)| *uuid).collect())
}

pub(super) fn hide_spectators(hidden: &mut Hidden, [spectators, others]: &[Vec<Uuid>; 2]) {
    if spectators.is_empty() {
        return;
    }
    for viewer in others {
        hidden.entry(*viewer).or_default().extend(spectators);
    }
}

pub(super) fn camera_packet(id: i32) -> Bytes {
    let mut packet = vec![95];
    zerqon_protocol::codec::put_varint(id, &mut packet);
    packet.into()
}

impl Players {
    /// Shows the world from another entity, or again from the player.
    pub(crate) fn set_camera(&self, uuid: Uuid, camera: Option<i32>) -> Result<bool, PlayerError> {
        let mut inner = self.inner.lock().map_err(|_| PlayerError::Unavailable)?;
        let Some(player) = inner.get_mut(&uuid).filter(|player| player.active) else {
            return Ok(false);
        };
        let camera = camera.filter(|id| *id != player.id);
        if player.camera == camera {
            return Ok(false);
        }
        player.camera = camera;
        enqueue(player, vec![camera_packet(camera.unwrap_or(player.id))]);
        Ok(true)
    }

    /// Who watches what.
    pub(crate) fn cameras(&self) -> Result<Vec<Camera>, PlayerError> {
        let inner = self.inner.lock().map_err(|_| PlayerError::Unavailable)?;
        Ok(inner
            .iter()
            .filter(|(_, player)| player.active)
            .filter_map(|(uuid, player)| {
                Some((*uuid, player.dimension, player.position.xyz, player.camera?))
            })
            .collect())
    }

    pub(super) fn personal(&self) -> std::sync::MutexGuard<'_, Personal> {
        self.personal
            .lock()
            .unwrap_or_else(|error| error.into_inner())
    }

    /// Forgets a viewer who left.
    pub(super) fn forget_personal(&self, viewer: Uuid) {
        let mut personal = self.personal();
        personal.hidden.remove(&viewer);
        personal.times.remove(&viewer);
        personal.signs.remove(&viewer);
    }

    /// Lets a player write on this sign only, and returns the one before.
    pub(crate) fn write_sign(
        &self,
        writer: Uuid,
        sign: Option<WrittenSign>,
    ) -> Option<WrittenSign> {
        let mut personal = self.personal();
        match sign {
            Some(sign) => personal.signs.insert(writer, sign),
            None => personal.signs.remove(&writer),
        }
    }

    pub(crate) fn sign_writers(&self) -> BTreeMap<Uuid, WrittenSign> {
        self.personal().signs.clone()
    }

    /// Takes a player out of the world and the player list of one viewer.
    pub(crate) fn hide(&self, viewer: Uuid, other: Uuid, hidden: bool) {
        let mut personal = self.personal();
        if hidden {
            personal.hidden.entry(viewer).or_default().insert(other);
        } else if let Some(others) = personal.hidden.get_mut(&viewer) {
            others.remove(&other);
            if others.is_empty() {
                personal.hidden.remove(&viewer);
            }
        }
        drop(personal);
        self.tracking_dirty.store(true, Ordering::Relaxed);
    }

    pub(crate) fn set_time_of(&self, viewer: Uuid, time: i64, relative: bool) {
        let mut personal = self.personal();
        if relative && time == 0 {
            personal.times.remove(&viewer);
        } else {
            personal.times.insert(viewer, (time, relative));
        }
    }

    /// The time a player sees, and whether its sun stands still.
    pub(crate) fn time_of(&self, viewer: Uuid, world: i64) -> Option<(i64, bool)> {
        let (time, relative) = *self.personal().times.get(&viewer)?;
        Some(if relative {
            (world.saturating_add(time).max(0), false)
        } else {
            (time.max(0), true)
        })
    }

    pub(crate) fn anyone_has_time(&self) -> bool {
        !self.personal().times.is_empty()
    }

    /// Changes the name in the player list; none restores the usual one.
    pub(crate) fn set_list_name(
        &self,
        uuid: Uuid,
        name: Option<&serde_json::Value>,
    ) -> crate::Result<()> {
        let name = name
            .map(|name| {
                let mut text = Vec::new();
                crate::rich_text::encode(name, &mut text)?;
                crate::Result::Ok(Bytes::from(text))
            })
            .transpose()?;
        let mut packet = vec![71, 0x20, 1];
        packet.extend_from_slice(uuid.as_bytes());
        packet.push(u8::from(name.is_some()));
        packet.extend_from_slice(name.as_deref().unwrap_or_default());
        let packet = Bytes::from(packet);
        let mut inner = self.inner.lock().map_err(|_| PlayerError::Unavailable)?;
        let Some(player) = inner.get_mut(&uuid) else {
            return Ok(());
        };
        player.list_name = name;
        player.profile = profile_packet(
            &player.identity,
            player.game_mode,
            player.list_name.as_deref(),
        );
        for player in inner.values().filter(|player| player.active) {
            enqueue(player, vec![packet.clone()]);
        }
        Ok(())
    }

    pub(crate) fn next_entity_id(&self) -> crate::Result<i32> {
        Ok(self.ids.next()?)
    }

    /// How far players see entities, in blocks.
    pub(crate) fn sight(&self) -> f64 {
        self.radius
    }

    pub(crate) fn game_mode_of(&self, uuid: Uuid) -> Option<GameMode> {
        let inner = self.inner.lock().ok()?;
        inner.get(&uuid).map(|player| player.game_mode)
    }
}
