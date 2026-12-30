//! Lets plugins decide about damage before a player takes it.
//!
//! Damage is dealt under the player lock, where no plugin may run. While a
//! plugin listens, a hit therefore waits here until the tick has asked it.
use super::*;

type Land = Box<dyn FnOnce(&Players, f32) -> Result<(), PlayerError> + Send + Sync>;

/// Damage that a player is about to take.
pub(crate) struct Hit {
    pub victim: (Uuid, i32),
    /// The name of the cause as Bukkit spells it.
    pub cause: &'static str,
    pub amount: f32,
    /// The entity that dealt it.
    pub attacker: Option<i32>,
    pub land: Land,
}

#[derive(Default)]
pub(super) struct HitGuard {
    hits_wait: AtomicBool,
    deaths_wait: AtomicBool,
    hits: Mutex<Vec<Hit>>,
    lines: Mutex<Vec<String>>,
}

/// More hits than a server deals in a tick; further ones land unasked.
const MOST_HITS: usize = 4096;

pub(super) fn cause(kind: &str) -> &'static str {
    match kind.strip_prefix("minecraft:").unwrap_or(kind) {
        "fall" | "ender_pearl" => "fall",
        "drown" => "drowning",
        "freeze" => "freeze",
        "lava" => "lava",
        "in_fire" => "fire",
        "on_fire" => "fire_tick",
        "cactus" | "stalagmite" => "contact",
        "hot_floor" => "hot_floor",
        "in_wall" => "suffocation",
        "out_of_world" => "void",
        "generic_kill" => "kill",
        _ => "custom",
    }
}

impl Players {
    /// Which decisions wait for plugins from now on.
    pub(crate) fn ask_plugins(&self, damage: bool, death: bool) {
        self.guard.hits_wait.store(damage, Ordering::Release);
        self.guard.deaths_wait.store(death, Ordering::Release);
    }

    pub(super) fn hits_wait(&self) -> bool {
        self.guard.hits_wait.load(Ordering::Acquire)
    }

    pub(super) fn hold_hit(&self, hit: Hit) -> Result<(), PlayerError> {
        let mut hits = self
            .guard
            .hits
            .lock()
            .map_err(|_| PlayerError::Unavailable)?;
        // One player cannot be hurt again before the first hit is decided.
        let known = hits.iter().any(|held| held.victim == hit.victim);
        if !known && hits.len() < MOST_HITS {
            hits.push(hit);
        }
        Ok(())
    }

    pub(crate) fn take_hits(&self) -> Result<Vec<Hit>, PlayerError> {
        let mut hits = self
            .guard
            .hits
            .lock()
            .map_err(|_| PlayerError::Unavailable)?;
        Ok(std::mem::take(&mut hits))
    }

    /// Returns the lines to announce now. The others wait for the death event.
    pub(super) fn announced(&self, deaths: Vec<String>) -> Result<Vec<String>, PlayerError> {
        if deaths.is_empty() || !self.guard.deaths_wait.load(Ordering::Acquire) {
            return Ok(deaths);
        }
        self.guard
            .lines
            .lock()
            .map_err(|_| PlayerError::Unavailable)?
            .extend(deaths);
        Ok(Vec::new())
    }

    pub(crate) fn announce_death(&self, message: &str) -> Result<(), PlayerError> {
        for message in self.announced(vec![message.to_owned()])? {
            self.death_line(&message)?;
        }
        Ok(())
    }

    /// Says how somebody died, whether or not plugins listen.
    pub(crate) fn death_line(&self, message: &str) -> Result<(), PlayerError> {
        tracing::info!("[Chat] {message}");
        if !self
            .rules
            .enabled(crate::runtime::rules::Rule::DeathMessages)
        {
            return Ok(());
        }
        self.broadcast(crate::packets::system_chat(message).into())
    }

    /// Takes the waiting line about one player, which begins with the name, or
    /// any line if no name is given.
    pub(crate) fn take_death_line(&self, name: Option<&str>) -> Option<String> {
        let mut lines = self.guard.lines.lock().ok()?;
        let index = lines.iter().position(|line| {
            name.is_none_or(|name| {
                line.strip_prefix(name)
                    .is_some_and(|rest| rest.starts_with(' '))
            })
        })?;
        Some(lines.remove(index))
    }
}

#[cfg(test)]
mod tests {
    use super::cause;

    #[test]
    fn damage_kinds_have_bukkit_names() {
        assert_eq!(cause("minecraft:fall"), "fall");
        assert_eq!(cause("in_wall"), "suffocation");
        assert_eq!(cause("minecraft:something"), "custom");
    }
}
