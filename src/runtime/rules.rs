//! Per-world rules. Only registered behaviours can be toggled. The tick path
//! reads atomics, while configuration changes are serialized with file writes.
use super::{SpawnPoint, World};
use crate::Result;
use serde::{Deserialize, Serialize};
use std::{
    collections::BTreeMap,
    io::{Read, Write},
    sync::{
        Mutex,
        atomic::{AtomicU32, Ordering},
    },
};
use uuid::Uuid;

const FILE: &str = "game-rules.json";
const COUNT: usize = 14;

#[derive(Clone, Copy)]
#[repr(usize)]
pub(crate) enum Rule {
    Time,
    Weather,
    SpawnMobs,
    Regen,
    Fire,
    Fall,
    Drowning,
    Freeze,
    Pvp,
    Nether,
    PortalDelay,
    CreativeDelay,
    Sleep,
    CommandLog,
}
use Rule::*;
const RULES: [(Rule, &str, &str, u32, u32); COUNT] = [
    (Time, "advance_time", "doDaylightCycle", 1, 1),
    (Weather, "advance_weather", "doWeatherCycle", 1, 1),
    (SpawnMobs, "spawn_mobs", "doMobSpawning", 1, 1),
    (
        Regen,
        "natural_health_regeneration",
        "naturalRegeneration",
        1,
        1,
    ),
    (Fire, "fire_damage", "fireDamage", 1, 1),
    (Fall, "fall_damage", "fallDamage", 1, 1),
    (Drowning, "drowning_damage", "drowningDamage", 1, 1),
    (Freeze, "freeze_damage", "freezeDamage", 1, 1),
    (Pvp, "pvp", "pvp", 1, 1),
    (
        Nether,
        "allow_entering_nether_using_portals",
        "allowEnteringNetherUsingPortals",
        1,
        1,
    ),
    (
        PortalDelay,
        "players_nether_portal_default_delay",
        "playersNetherPortalDefaultDelay",
        80,
        72000,
    ),
    (
        CreativeDelay,
        "players_nether_portal_creative_delay",
        "playersNetherPortalCreativeDelay",
        0,
        72000,
    ),
    (
        Sleep,
        "players_sleeping_percentage",
        "playersSleepingPercentage",
        100,
        10000,
    ),
    (CommandLog, "log_admin_commands", "logAdminCommands", 1, 1),
];

impl Rule {
    pub(crate) fn from_name(name: &str) -> Option<Self> {
        let name = name.strip_prefix("minecraft:").unwrap_or(name);
        RULES
            .iter()
            .find(|r| r.1 == name || r.2 == name)
            .map(|r| r.0)
    }
    pub(crate) fn key(self) -> &'static str {
        RULES[self as usize].1
    }
    pub(crate) fn parse(self, value: &str) -> Result<u32> {
        let max = RULES[self as usize].4;
        if max == 1 {
            return Ok(u32::from(value.parse::<bool>()?));
        }
        let number = value.parse::<u32>()?;
        if number > max {
            return Err(format!("Maximum value is {max}").into());
        }
        Ok(number)
    }
    pub(crate) fn display(self, n: u32) -> String {
        if RULES[self as usize].4 == 1 {
            (n == 1).to_string()
        } else {
            n.to_string()
        }
    }
}

#[derive(Default, Serialize, Deserialize, Clone)]
#[serde(deny_unknown_fields)]
struct Saved {
    world: Uuid,
    values: BTreeMap<String, u32>,
    spawn: Option<SpawnPoint>,
}
pub(crate) struct Rules {
    saved: Mutex<Saved>,
    values: [AtomicU32; COUNT],
}
impl Default for Rules {
    fn default() -> Self {
        Self {
            saved: Mutex::default(),
            values: std::array::from_fn(|i| AtomicU32::new(RULES[i].3)),
        }
    }
}

impl Rules {
    pub(crate) fn get(&self, rule: Rule) -> u32 {
        self.values[rule as usize].load(Ordering::Relaxed)
    }
    pub(crate) fn enabled(&self, rule: Rule) -> bool {
        self.get(rule) != 0
    }
    pub(super) fn spawn(&self) -> Option<SpawnPoint> {
        self.saved
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .spawn
            .clone()
    }
    pub(super) fn open(&self, store: &zerqon_world::WorldStore) -> Result<()> {
        let path = store.root().join(FILE);
        let id = store.uuid()?;
        crate::player_store::reject_inventory_links(&path)?;
        let saved = match std::fs::File::open(&path) {
            Ok(input) => {
                if !input.metadata()?.is_file() || input.metadata()?.len() > 65536 {
                    return Err("Invalid game-rules.json".into());
                }
                serde_json::from_reader(input.take(65536))?
            }
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Saved {
                world: id,
                ..Default::default()
            },
            Err(e) => return Err(e.into()),
        };
        if saved.world != id {
            return Err("Game rules belong to a different world".into());
        }
        if let Some(spawn) = &saved.spawn {
            let [x, y, z] = spawn.position;
            if spawn.dimension != "minecraft:overworld"
                || x.unsigned_abs() > 30_000_000
                || z.unsigned_abs() > 30_000_000
                || !(-64..320).contains(&y)
                || !spawn.yaw.is_finite()
                || !spawn.pitch.is_finite()
            {
                return Err("Invalid world spawn".into());
            }
        }
        for (k, v) in &saved.values {
            let rule = Rule::from_name(k).ok_or("Unknown game rule in game-rules.json")?;
            if rule.key() != k || *v > RULES[rule as usize].4 {
                return Err("Invalid game rule value".into());
            }
            self.values[rule as usize].store(*v, Ordering::Relaxed);
        }
        *self.saved.lock().map_err(|_| "game rule lock poisoned")? = saved;
        Ok(())
    }
}

pub(super) enum Edit {
    Value(Rule, u32),
    Spawn(SpawnPoint),
}
impl World {
    pub(super) async fn save_rule(self: &std::sync::Arc<Self>, edit: Edit) -> Result<()> {
        let world = self.clone();
        self.execute(move || {
            let rules = world.players.rules();
            let mut stored = rules.saved.lock().map_err(|_| "game rule lock poisoned")?;
            let mut next = stored.clone();
            match &edit {
                Edit::Value(rule, n) => {
                    next.values.insert(rule.key().into(), *n);
                }
                Edit::Spawn(spawn) => next.spawn = Some(spawn.clone()),
            }
            let root = world.store.root();
            let path = root.join(FILE);
            crate::player_store::reject_inventory_links(&path)?;
            let mut tmp = tempfile::NamedTempFile::new_in(root)?;
            serde_json::to_writer_pretty(tmp.as_file_mut(), &next)?;
            tmp.write_all(b"\n")?;
            tmp.as_file().sync_all()?;
            tmp.persist(&path)?;
            *stored = next;
            if let Edit::Value(rule, n) = edit {
                rules.values[rule as usize].store(n, Ordering::Relaxed);
            }
            Ok(())
        })
        .await
    }
}
