//! Per-world rules, with the names and limits of vanilla. The tick path
//! reads atomics, while configuration changes are serialized with file writes.
use super::{SpawnPoint, World};
use crate::{Result, packets::commands::GAME_RULES};
use serde::{Deserialize, Serialize};
use std::{
    collections::BTreeMap,
    io::{Read, Write},
    sync::{
        Mutex,
        atomic::{AtomicI32, Ordering},
    },
};
use uuid::Uuid;

const FILE: &str = "game-rules.json";
const COUNT: usize = GAME_RULES.len();

/// The place of a rule in the table. All rules are kept, but only those
/// with a name here change something so far.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct Rule(usize);

#[allow(non_upper_case_globals)]
impl Rule {
    pub(crate) const Time: Self = Self::named("advance_time");
    pub(crate) const Weather: Self = Self::named("advance_weather");
    pub(crate) const Nether: Self = Self::named("allow_entering_nether_using_portals");
    pub(crate) const BlockDrops: Self = Self::named("block_drops");
    pub(crate) const BlockDecay: Self = Self::named("block_explosion_drop_decay");
    pub(crate) const EntityDrops: Self = Self::named("entity_drops");
    pub(crate) const Drowning: Self = Self::named("drowning_damage");
    pub(crate) const Fall: Self = Self::named("fall_damage");
    pub(crate) const Fire: Self = Self::named("fire_damage");
    pub(crate) const FireRadius: Self = Self::named("fire_spread_radius_around_player");
    pub(crate) const Freeze: Self = Self::named("freeze_damage");
    pub(crate) const Respawn: Self = Self::named("immediate_respawn");
    pub(crate) const KeepInventory: Self = Self::named("keep_inventory");
    pub(crate) const LavaSource: Self = Self::named("lava_source_conversion");
    pub(crate) const LimitedCrafting: Self = Self::named("limited_crafting");
    pub(crate) const CommandLog: Self = Self::named("log_admin_commands");
    pub(crate) const BlockLimit: Self = Self::named("max_block_modifications");
    pub(crate) const ForkLimit: Self = Self::named("max_command_forks");
    pub(crate) const CommandLimit: Self = Self::named("max_command_sequence_length");
    pub(crate) const MobDrops: Self = Self::named("mob_drops");
    pub(crate) const MobDecay: Self = Self::named("mob_explosion_drop_decay");
    pub(crate) const MobGriefing: Self = Self::named("mob_griefing");
    pub(crate) const GlobalSounds: Self = Self::named("global_sound_events");
    pub(crate) const ProjectilesBreak: Self = Self::named("projectiles_can_break_blocks");
    pub(crate) const Regen: Self = Self::named("natural_health_regeneration");
    pub(crate) const MovementCheck: Self = Self::named("player_movement_check");
    pub(crate) const CreativeDelay: Self = Self::named("players_nether_portal_creative_delay");
    pub(crate) const PortalDelay: Self = Self::named("players_nether_portal_default_delay");
    pub(crate) const Sleep: Self = Self::named("players_sleeping_percentage");
    pub(crate) const Pvp: Self = Self::named("pvp");
    pub(crate) const RandomTicks: Self = Self::named("random_tick_speed");
    pub(crate) const ReducedDebug: Self = Self::named("reduced_debug_info");
    pub(crate) const Feedback: Self = Self::named("send_command_feedback");
    pub(crate) const DeathMessages: Self = Self::named("show_death_messages");
    pub(crate) const ShowAdvancementMessages: Self = Self::named("show_advancement_messages");
    pub(crate) const SnowLayers: Self = Self::named("max_snow_accumulation_height");
    pub(crate) const SpreadVines: Self = Self::named("spread_vines");
    pub(crate) const SpawnRadius: Self = Self::named("respawn_radius");
    pub(crate) const SpawnMobs: Self = Self::named("spawn_mobs");
    pub(crate) const Traders: Self = Self::named("spawn_wandering_traders");
    pub(crate) const Spawners: Self = Self::named("spawner_blocks_work");
    pub(crate) const SpawnMonsters: Self = Self::named("spawn_monsters");
    pub(crate) const TntExplodes: Self = Self::named("tnt_explodes");
    pub(crate) const TntDecay: Self = Self::named("tnt_explosion_drop_decay");
    pub(crate) const WaterSource: Self = Self::named("water_source_conversion");

    /// Finds a rule while the server is compiled, so a wrong name cannot build.
    const fn named(name: &str) -> Self {
        let mut index = 0;
        while index < COUNT {
            let (known, wanted) = (GAME_RULES[index].0.as_bytes(), name.as_bytes());
            let mut at = 0;
            while at < known.len() && at < wanted.len() && known[at] == wanted[at] {
                at += 1;
            }
            if at == known.len() && at == wanted.len() {
                return Self(index);
            }
            index += 1;
        }
        panic!("unknown game rule")
    }

    pub(crate) fn from_name(name: &str) -> Option<Self> {
        let name = name.strip_prefix("minecraft:").unwrap_or(name);
        let found = GAME_RULES
            .iter()
            .position(|rule| rule.0 == name || rule.1 == name);
        found.map(Self)
    }
    pub(crate) fn key(self) -> &'static str {
        GAME_RULES[self.0].0
    }
    fn allows(self, value: i32) -> bool {
        let [min, max] = GAME_RULES[self.0].3.unwrap_or([0, 1]);
        (min..=max).contains(&value)
    }
    pub(crate) fn parse(self, value: &str) -> Result<i32> {
        let Some([min, max]) = GAME_RULES[self.0].3 else {
            return Ok(i32::from(value.parse::<bool>()?));
        };
        let number = value.parse::<i32>()?;
        if number < min {
            return Err(format!("Integer must not be less than {min}, found {number}").into());
        }
        if number > max {
            return Err(format!("Integer must not be more than {max}, found {number}").into());
        }
        Ok(number)
    }
    pub(crate) fn display(self, n: i32) -> String {
        if GAME_RULES[self.0].3.is_none() {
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
    values: BTreeMap<String, i32>,
    spawn: Option<SpawnPoint>,
}
pub(crate) struct Rules {
    saved: Mutex<Saved>,
    values: [AtomicI32; COUNT],
}
impl Default for Rules {
    fn default() -> Self {
        Self {
            saved: Mutex::default(),
            values: std::array::from_fn(|i| AtomicI32::new(GAME_RULES[i].2)),
        }
    }
}

impl Rules {
    pub(crate) fn get(&self, rule: Rule) -> i32 {
        self.values[rule.0].load(Ordering::Relaxed)
    }
    pub(crate) fn enabled(&self, rule: Rule) -> bool {
        self.get(rule) != 0
    }
    /// Values by the name that commands show.
    pub(super) fn plugin_view(&self) -> serde_json::Value {
        (0..COUNT)
            .map(Rule)
            .map(|rule| (rule.key().to_owned(), rule.display(self.get(rule)).into()))
            .collect::<serde_json::Map<_, _>>()
            .into()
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
            if rule.key() != k || !rule.allows(*v) {
                return Err("Invalid game rule value".into());
            }
            self.values[rule.0].store(*v, Ordering::Relaxed);
        }
        *self.saved.lock().map_err(|_| "game rule lock poisoned")? = saved;
        Ok(())
    }
}

pub(super) enum Edit {
    Value(Rule, i32),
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
                rules.values[rule.0].store(n, Ordering::Relaxed);
            }
            Ok(())
        })
        .await
    }
}
