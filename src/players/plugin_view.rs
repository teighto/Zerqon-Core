//! What Bukkit plugins read from a player and change directly.
use super::*;
use serde_json::{Value, json};

impl Players {
    /// The state of one connected player, or nothing if there is no such player.
    pub(crate) fn plugin_view(&self, uuid: Uuid) -> Result<Option<Value>, PlayerError> {
        let inner = self.inner.lock().map_err(|_| PlayerError::Unavailable)?;
        let Some(player) = inner.get(&uuid) else {
            return Ok(None);
        };
        let effects: Vec<_> = player
            .effects
            .stored_effects()
            .map(|(id, amplifier, ticks, flags)| {
                json!({
                    "id": crate::player_data::EFFECTS.get(usize::from(id)),
                    "duration": ticks,
                    "amplifier": amplifier,
                    "ambient": flags & 1 != 0,
                    "particles": flags & 2 != 0,
                    "icon": flags & 4 != 0,
                })
            })
            .collect();
        let (width, height) = player.combat_size();
        Ok(Some(json!({
            "health": player.health,
            "max_health": player.max_health(),
            "attributes": player.sheet.view(),
            "absorption": player.effects.absorbed_hearts(),
            "food": player.hunger.level,
            "saturation": player.hunger.saturation,
            "exhaustion": player.hunger.exhaustion(),
            "air": player.air,
            "fire": player.fire_ticks,
            "freeze": player.frozen_ticks,
            "gamemode": player.game_mode.name(),
            "allow_flight": player.game_mode.flies(),
            "sneaking": player.sneaking,
            "sprinting": player.sprinting,
            "gliding": player.gliding,
            "sleeping": player.sleep.is_some(),
            "blocking": player.use_flags != 0 && player.armor.shield_slots.iter().any(Option::is_some),
            "on_ground": player.position.on_ground,
            "width": width,
            "height": height,
            "ping": player.latency,
            "effects": effects,
        })))
    }

    /// Changes one value. Returns false for a value that the server does not keep.
    pub(crate) fn plugin_update(
        &self,
        uuid: Uuid,
        id: i32,
        field: &str,
        value: &Value,
    ) -> Result<bool, PlayerError> {
        let number = value.as_f64().unwrap_or_default();
        let mut inner = self.inner.lock().map_err(|_| PlayerError::Unavailable)?;
        let Some(player) = inner
            .get_mut(&uuid)
            .filter(|player| player.active && player.id == id)
        else {
            return Ok(true);
        };
        // A dead player lives again only through the respawn button.
        if player.health <= 0.0 {
            return Ok(true);
        }
        let mut others = Vec::new();
        match field {
            "health" => {
                player.health = (number as f32).clamp(0.0, player.max_health());
                others.push(entity_packets::mob_health(id, player.health).into());
                if player.health == 0.0 {
                    let message = format!("{} died", player.identity.name);
                    let packet = crate::blast_packets::combat_kill(id, &message);
                    enqueue(player, vec![Bytes::from(packet)]);
                }
            }
            "food" => player.hunger.level = number.clamp(0.0, 20.0) as u8,
            "saturation" => {
                player.hunger.saturation =
                    (number as f32).clamp(0.0, f32::from(player.hunger.level));
            }
            "air" => player.air = (number as i32).clamp(-20, MAX_AIR),
            "fire" => player.fire_ticks = (number as i32).max(0),
            "freeze" => player.frozen_ticks = number.clamp(0.0, 255.0) as u8,
            _ => return Ok(false),
        }
        if matches!(field, "health" | "food" | "saturation") {
            enqueue(player, vec![player.health_packet()]);
        }
        let (dimension, position) = (player.dimension, player.position);
        if !others.is_empty() {
            for observer in inner.values().filter(|observer| {
                observer.active
                    && observer.id != id
                    && observer.dimension == dimension
                    && self.visible(observer.position, position)
            }) {
                enqueue(observer, others.clone());
            }
        }
        self.tracking_dirty.store(true, Ordering::Relaxed);
        Ok(true)
    }
}
