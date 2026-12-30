//! How far players go and what else is counted without anybody asking.
use super::*;
use crate::{
    deeds::{Being, Blow, Deed},
    journal::Journals,
};
use std::collections::{BTreeSet, HashMap};

/// Hundredths of a block by the name of their statistic, and the jumps.
#[derive(Clone, Copy, Debug, Default)]
pub(super) struct Tally {
    ways: [i32; 9],
    jumps: i32,
    pub wet: bool,
}

const WAYS: [&str; 9] = [
    "walk_one_cm",
    "crouch_one_cm",
    "sprint_one_cm",
    "swim_one_cm",
    "walk_under_water_one_cm",
    "walk_on_water_one_cm",
    "aviate_one_cm",
    "minecart_one_cm",
    "boat_one_cm",
];
/// Longer steps are teleports.
const STEP: f64 = 100.0;

/// What a regular look at a player finds.
pub(crate) struct Look {
    pub uuid: Uuid,
    pub dimension: Dimension,
    pub at: [f64; 3],
    pub counts: Vec<(&'static str, i32)>,
    /// Levels and ticks by name.
    pub effects: BTreeMap<String, (u8, i32)>,
    pub wet: bool,
}

impl Player {
    pub(super) fn count_step(&mut self, to: Position) {
        let [x, y, z] = std::array::from_fn(|axis| to.xyz[axis] - self.position.xyz[axis]);
        let (flat, whole) = (x.hypot(z), (x * x + y * y + z * z).sqrt());
        if whole > STEP || self.health <= 0.0 {
            return;
        }
        let (way, length) = if self.eyes_in_water && self.sprinting {
            (3, whole)
        } else if self.eyes_in_water {
            (4, whole)
        } else if self.tally.wet {
            (5, flat)
        } else if to.on_ground {
            let way = match (self.sprinting, self.sneaking) {
                (true, _) => 2,
                (_, true) => 1,
                _ => 0,
            };
            (way, flat)
        } else if self.gliding {
            (6, whole)
        } else {
            return;
        };
        let way = &mut self.tally.ways[way];
        *way = way.saturating_add((length * 100.0).round() as i32);
    }

    /// Hundredths of a block in a minecart or a boat.
    pub(super) fn count_ride(&mut self, to: [f64; 3], boat: bool) {
        let way = std::array::from_fn::<_, 3, _>(|axis| to[axis] - self.position.xyz[axis]);
        let whole = way.iter().map(|step| step * step).sum::<f64>().sqrt();
        if whole <= STEP {
            let way = &mut self.tally.ways[if boat { 8 } else { 7 }];
            *way = way.saturating_add((whole * 100.0).round() as i32);
        }
    }

    pub(super) fn count_jump(&mut self) {
        self.tally.jumps += 1;
    }
}

#[derive(Default)]
pub struct Counted {
    pub deeds: crate::deeds::Deeds,
    pub journals: Journals,
    /// The unlocked recipes, for those who have to ask often.
    known: Mutex<HashMap<Uuid, Arc<BTreeSet<String>>>>,
}

impl std::ops::Deref for Players {
    type Target = Counted;
    fn deref(&self) -> &Counted {
        &self.counted
    }
}

impl Players {
    fn known(&self) -> std::sync::MutexGuard<'_, HashMap<Uuid, Arc<BTreeSet<String>>>> {
        self.known.lock().unwrap_or_else(|error| error.into_inner())
    }

    pub(crate) fn know_recipes(&self, uuid: Uuid, recipes: &BTreeSet<String>) {
        self.known().insert(uuid, Arc::new(recipes.clone()));
    }

    pub(crate) fn forget_recipes(&self, uuid: Uuid) {
        self.known().remove(&uuid);
    }

    pub(crate) fn known_recipes(&self, uuid: Uuid) -> Option<Arc<BTreeSet<String>>> {
        self.known().get(&uuid).cloned()
    }

    /// Those whose turn it is. Everybody has one turn a second.
    pub(crate) fn look(&self, tick: u64) -> Result<Vec<Look>, PlayerError> {
        const TURN: i32 = crate::runtime::LOOK_TICKS as i32;
        let mut inner = self.inner.lock().map_err(|_| PlayerError::Unavailable)?;
        let due = inner.values_mut().filter(|player| {
            player.active && (tick + player.id as u64).is_multiple_of(TURN as u64)
        });
        Ok(due
            .map(|player| {
                let tally = std::mem::take(&mut player.tally);
                player.tally.wet = tally.wet;
                let mut counts = vec![("play_time", TURN), ("total_world_time", TURN)];
                if player.health > 0.0 {
                    counts.push(("time_since_death", TURN));
                }
                if player.sleep.is_none() {
                    counts.push(("time_since_rest", TURN));
                }
                if player.sneaking {
                    counts.push(("sneak_time", TURN));
                }
                counts.push(("jump", tally.jumps));
                counts.extend(WAYS.into_iter().zip(tally.ways));
                counts.retain(|(_, amount)| *amount > 0);
                let effects = player.effects.stored_effects();
                Look {
                    uuid: player.identity.uuid,
                    dimension: player.dimension,
                    at: player.position.xyz,
                    counts,
                    effects: effects
                        .filter_map(|(id, level, ticks, _)| {
                            let name = crate::player_data::EFFECTS.get(usize::from(id))?;
                            Some((crate::advancements::named(name), (level, ticks)))
                        })
                        .collect(),
                    wet: tally.wet,
                }
            })
            .collect())
    }

    /// Tells everybody within so many blocks what happened there.
    pub(crate) fn tell_near(
        &self,
        dimension: Dimension,
        at: [i32; 3],
        reach: [f64; 3],
        deed: &Deed,
    ) -> Result<(), PlayerError> {
        for player in self.snapshots_in(dimension)? {
            let near = (0..3).all(|axis| {
                let middle = f64::from(at[axis]) + 0.5;
                (player.position.xyz[axis] - middle).abs() <= reach[axis]
            });
            if near {
                self.deeds.tell(player.uuid, deed.clone());
            }
        }
        Ok(())
    }

    /// Both sides of a hit between players count it, or only the victim.
    pub(super) fn tell_hit(&self, victim: &Player, attacker: Option<Uuid>, blow: Blow) {
        if let Some(attacker) = attacker.filter(|attacker| *attacker != victim.identity.uuid) {
            let hurt = Deed::Hurt {
                victim: Being::player(victim.position.xyz),
                blow: blow.clone(),
            };
            self.deeds.tell(attacker, hurt);
        }
        self.deeds.tell(victim.identity.uuid, Deed::Harmed(blow));
    }

    /// The name of a player as chat shows it.
    pub(crate) fn name_text(&self, uuid: Uuid, name: &str) -> serde_json::Value {
        let decorated = self.board.lock().ok();
        let decorated = decorated.and_then(|board| board.decorated(name));
        let mut text = decorated.unwrap_or_else(|| serde_json::json!({"text": name}));
        text["insertion"] = name.into();
        text["click_event"] = serde_json::json!({
            "action": "suggest_command", "command": format!("/tell {name} ")
        });
        text["hover_event"] = serde_json::json!({
            "action": "show_entity", "id": "minecraft:player",
            "uuid": uuid.to_string(), "name": name
        });
        text
    }
}

impl WorldPlayers {
    pub(crate) fn tell(&self, player: Uuid, deed: Deed) {
        self.players.deeds.tell(player, deed);
    }
}

/// A hit as conditions see it.
pub(super) fn blow(cause: &str, dealt: f32, taken: Option<f32>, by: Option<Being>) -> Blow {
    let shot = matches!(cause, "minecraft:arrow" | "minecraft:fireworks");
    let direct = if shot {
        Some(Being {
            kind: match cause {
                "minecraft:arrow" => "minecraft:arrow",
                _ => "minecraft:firework_rocket",
            }
            .to_owned(),
            ..Being::default()
        })
    } else {
        by.clone()
    };
    Blow {
        cause: cause.to_owned(),
        direct,
        source: by,
        dealt,
        taken: taken.unwrap_or_default(),
        blocked: taken.is_none(),
    }
}
