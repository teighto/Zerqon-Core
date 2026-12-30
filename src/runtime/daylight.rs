use super::{State, World};
use crate::{Result, players::Position};
use serde::{Deserialize, Serialize};
use std::{
    collections::BTreeMap,
    fs,
    io::{Read, Write},
    path::Path,
    sync::Arc,
};
use uuid::Uuid;
use zerqon_blocks::{Catalog, StateId};

const DAY: i64 = 24_000;
const MAX_TIME: i64 = i64::MAX - 2 * DAY;

#[derive(Clone, Copy, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Clock {
    world: Uuid,
    game: i64,
    solar: i64,
    #[serde(default)]
    weather: Weather,
}

#[derive(Clone, Copy, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Weather {
    raining: bool,
    thundering: bool,
    rain_timer: u32,
    thunder_timer: u32,
    rain_level: u8,
    thunder_level: u8,
    random: u64,
}
impl Default for Weather {
    fn default() -> Self {
        Self::new(0)
    }
}
impl Weather {
    fn new(seed: u64) -> Self {
        let mut weather = Self {
            raining: false,
            thundering: false,
            rain_timer: 0,
            thunder_timer: 0,
            rain_level: 0,
            thunder_level: 0,
            random: seed,
        };
        weather.clear();
        weather
    }
    fn between(&mut self, min: u32, max: u32) -> u32 {
        self.random = self.random.wrapping_add(0x9e3779b97f4a7c15);
        let mut value = self.random;
        value = (value ^ (value >> 30)).wrapping_mul(0xbf58476d1ce4e5b9);
        value = (value ^ (value >> 27)).wrapping_mul(0x94d049bb133111eb);
        min + ((value ^ (value >> 31)) % u64::from(max - min + 1)) as u32
    }
    fn clear(&mut self) {
        self.raining = false;
        self.thundering = false;
        self.rain_timer = self.between(12000, 180000);
        self.thunder_timer = self.between(12000, 180000);
    }
    fn tick(&mut self) {
        self.rain_timer = self.rain_timer.saturating_sub(1);
        self.thunder_timer = self.thunder_timer.saturating_sub(1);
        if self.rain_timer == 0 {
            self.raining = !self.raining;
            self.rain_timer = if self.raining {
                self.between(12000, 24000)
            } else {
                self.between(12000, 180000)
            };
        }
        if self.thunder_timer == 0 {
            self.thundering = !self.thundering;
            self.thunder_timer = if self.thundering {
                self.between(3600, 15600)
            } else {
                self.between(12000, 180000)
            };
        }
        let step = |v: u8, on| {
            if on {
                v.saturating_add(1).min(100)
            } else {
                v.saturating_sub(1)
            }
        };
        self.rain_level = step(self.rain_level, self.raining);
        self.thunder_level = step(self.thunder_level, self.thundering && self.raining);
    }
    fn packets(self) -> [Vec<u8>; 3] {
        [
            crate::packets::game_event(if self.raining { 1 } else { 2 }, 0.0),
            crate::packets::game_event(7, f32::from(self.rain_level) / 100.0),
            crate::packets::game_event(8, f32::from(self.thunder_level) / 100.0),
        ]
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) struct Bed {
    pub head: [i32; 3],
    foot: [i32; 3],
    head_state: u32,
    foot_state: u32,
    straw: bool,
}
impl Bed {
    pub fn sets_spawn(self) -> bool {
        !self.straw
    }
    pub fn resolve(
        pos: [i32; 3],
        rules: &Catalog,
        mut read: impl FnMut([i32; 3]) -> Option<u32>,
    ) -> Option<Self> {
        let id = read(pos)?;
        let state = rules.state(StateId(id)).ok()?;
        if !state.key().ends_with("_bed") {
            return None;
        }
        let (dx, dz) = match state.property("facing")? {
            "north" => (0, -1),
            "south" => (0, 1),
            "east" => (1, 0),
            "west" => (-1, 0),
            _ => return None,
        };
        let is_head = state.property("part") == Some("head");
        let sign = if is_head { -1 } else { 1 };
        let other = [pos[0] + dx * sign, pos[1], pos[2] + dz * sign];
        let other_id = read(other)?;
        let half = rules.state(StateId(other_id)).ok()?;
        if half.key() != state.key()
            || half.property("facing") != state.property("facing")
            || half.property("part") != Some(if is_head { "foot" } else { "head" })
        {
            return None;
        }
        let (head, foot, head_state, foot_state) = if is_head {
            (pos, other, id, other_id)
        } else {
            (other, pos, other_id, id)
        };
        Some(Self {
            head,
            foot,
            head_state,
            foot_state,
            straw: state.key() == "minecraft:straw_bed",
        })
    }
}
#[derive(Clone, Copy)]
struct Sleeper {
    bed: Bed,
    start: i64,
    health: f32,
}
pub(super) struct Daylight {
    clock: Clock,
    sleepers: BTreeMap<(Uuid, i32), Sleeper>,
}
impl Daylight {
    pub fn open(root: &Path, world: Uuid, imported_game: i64) -> Result<Self> {
        let path = root.join("clock.json");
        let clock = match fs::File::open(path) {
            Ok(file) => {
                let mut bytes = Vec::new();
                file.take(4097).read_to_end(&mut bytes)?;
                if bytes.len() > 4096 {
                    return Err("World clock file exceeds size limit".into());
                }
                let clock: Clock = serde_json::from_slice(&bytes)?;
                if clock.world != world
                    || clock.weather.rain_level > 100
                    || clock.weather.thunder_level > 100
                    || !(0..=MAX_TIME).contains(&clock.game)
                    || !(0..=MAX_TIME).contains(&clock.solar)
                {
                    return Err("Invalid world clock".into());
                }
                clock
            }
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => Clock {
                world,
                game: imported_game,
                solar: imported_game,
                weather: Weather::new(world.as_u128() as u64),
            },
            Err(error) => return Err(error.into()),
        };
        Ok(Self {
            clock,
            sleepers: Default::default(),
        })
    }
    /// The time of the day with the strength of rain and thunder.
    pub(super) fn sky(&self) -> (i64, [f32; 2]) {
        let weather = self.clock.weather;
        let levels = [weather.rain_level, weather.thunder_level];
        (
            self.clock.solar % DAY,
            levels.map(|level| f32::from(level) / 100.0),
        )
    }
    fn dark(&self) -> bool {
        (12542..23460).contains(&(self.clock.solar % DAY))
            || self.clock.weather.raining && self.clock.weather.thundering
    }
    pub fn occupied(&self, bed: Bed) -> bool {
        self.sleepers.values().any(|s| s.bed.head == bed.head)
    }
    pub fn use_bed(
        &mut self,
        world: &World,
        uuid: Uuid,
        id: i32,
        bed: Bed,
        health: f32,
        danger: bool,
    ) -> Result<()> {
        let message = if self.occupied(bed) {
            "This bed is occupied."
        } else if !self.dark() {
            "You can sleep only at night."
        } else if danger {
            "You may not rest now. There are monsters nearby."
        } else {
            self.sleepers.insert(
                (uuid, id),
                Sleeper {
                    bed,
                    start: self.clock.game,
                    health,
                },
            );
            world.players.sleep_pose(uuid, id, Some(bed.head))?;
            return Ok(());
        };
        world.players.dispatch_batches(vec![(
            uuid,
            id,
            vec![crate::packets::system_chat(message).into()],
        )])?;
        Ok(())
    }
    fn save(&self, path: &Path) -> Result<()> {
        let mut tmp = tempfile::NamedTempFile::new_in(path)?;
        serde_json::to_writer(&mut tmp, &self.clock)?;
        tmp.flush()?;
        tmp.as_file().sync_all()?;
        tmp.persist(path.join("clock.json"))?;
        #[cfg(unix)]
        fs::File::open(path)?.sync_all()?;
        Ok(())
    }
}

impl World {
    /// Ticks since the world began, whatever the sun does.
    pub(crate) fn game_time(&self) -> Result<u64> {
        Ok(self.day()?.clock.game.max(0) as u64)
    }
    pub(crate) fn mob_daylight(&self) -> Result<(bool, bool)> {
        let day = self.day()?;
        // A storm permits sleeping, but does not turn daytime into night.
        let night = (13_000..23_000).contains(&(day.clock.solar % DAY));
        Ok((night, !day.dark()))
    }
    /// Rain, not snow, falls on this block if the sky above it is open.
    pub(crate) fn rain_at(&self, x: i32, y: i32, z: i32) -> Result<bool> {
        Ok(self.dimension == zerqon_world::Dimension::Overworld
            && self.day()?.clock.weather.raining
            && self.climate_at(x, z).rains(y))
    }
    pub(crate) fn climate_at(&self, x: i32, z: i32) -> crate::climate::Biome {
        let name = self.data.biome_name(self.biome_at(x, z));
        crate::climate::Biome::of(name.unwrap_or("plains"))
    }
    pub(crate) fn weather_packets(&self) -> Result<[Vec<u8>; 3]> {
        Ok(self.day()?.clock.weather.packets())
    }
    pub(super) fn sky_state(&self) -> Result<serde_json::Value> {
        let clock = self.day()?.clock;
        let weather = clock.weather;
        Ok(serde_json::json!({
            "time": clock.solar,
            "game_time": clock.game,
            "rain": weather.raining,
            "thunder": weather.raining && weather.thundering,
            "weather_ticks": weather.rain_timer,
        }))
    }
    /// How much of the light of the sky the night and the weather take.
    pub(super) fn sky_dim(&self) -> Result<u8> {
        if !self.dimension.has_skylight() {
            return Ok(0);
        }
        let clock = self.day()?.clock;
        let time = clock.solar.rem_euclid(DAY) as f32;
        let ramp = |from: f32, to: f32| ((time - from) / (to - from)).clamp(0.0, 1.0);
        // It darkens in the evening and brightens around the new day.
        let night =
            1.0 - ramp(-1670.0, 133.0) + ramp(11_867.0, 13_670.0) - ramp(22_330.0, 24_133.0);
        let weather = |level: u8| 1.0 - f32::from(level) / 100.0 * 5.0 / 16.0;
        let light = (1.0 - night)
            * weather(clock.weather.rain_level)
            * weather(clock.weather.thunder_level);
        Ok((11.0 * (1.0 - light)) as u8)
    }
    pub(super) fn eyeblossoms_open(&self) -> Result<bool> {
        Ok((12_600..23_401).contains(&self.day()?.clock.solar.rem_euclid(DAY)))
    }
    pub(super) fn raining(&self) -> Result<bool> {
        Ok(self.day()?.clock.weather.raining)
    }
    pub(super) fn day(&self) -> Result<std::sync::MutexGuard<'_, Daylight>> {
        self.daylight
            .lock()
            .map_err(|_| "World clock lock poisoned".into())
    }
    pub(crate) fn time_packet(&self) -> Result<Vec<u8>> {
        self.clock_packet(None)
    }
    /// The clock as one player sees it. A plugin can give it another time.
    pub(crate) fn time_packet_of(&self, viewer: Uuid) -> Result<Vec<u8>> {
        let solar = self.day()?.clock.solar;
        self.clock_packet(self.players.time_of(viewer, solar))
    }
    pub(crate) fn broadcast_time(&self) -> Result<()> {
        if !self.players.anyone_has_time() {
            return Ok(self.players.broadcast(self.time_packet()?.into())?);
        }
        let mut batches = Vec::new();
        for player in self.players.snapshots()? {
            let packet = bytes::Bytes::from(self.time_packet_of(player.uuid)?);
            batches.push((player.uuid, player.id, vec![packet]));
        }
        Ok(self.players.dispatch_batches(batches)?)
    }
    fn clock_packet(&self, own: Option<(i64, bool)>) -> Result<Vec<u8>> {
        let clock = self.day()?.clock;
        let (solar, stopped) = own.unwrap_or((clock.solar, false));
        let mut packet = crate::packets::world_time(clock.game, solar, self.data.overworld_clock);
        if self.data.overworld_clock.is_some()
            && (stopped || !self.players.rules().enabled(super::rules::Rule::Time))
        {
            let speed = packet.len() - 4;
            packet[speed..].copy_from_slice(&0f32.to_be_bytes());
        }
        Ok(packet)
    }
    pub(crate) async fn save_clock(self: &Arc<Self>) -> Result<()> {
        let world = self.clone();
        self.execute(move || world.day()?.save(world.store.root()))
            .await
    }
    async fn bed_area(
        &self,
        head: [i32; 3],
    ) -> Result<BTreeMap<(i32, i32), Arc<zerqon_world::Chunk>>> {
        let mut chunks = BTreeMap::new();
        for x in (head[0] - 2).div_euclid(16)..=(head[0] + 2).div_euclid(16) {
            for z in (head[2] - 2).div_euclid(16)..=(head[2] + 2).div_euclid(16) {
                match self.chunk(x, z).await {
                    Ok(chunk) => {
                        chunks.insert((x, z), chunk);
                    }
                    Err(e) if World::missing_imported_chunk(e.as_ref()) => {}
                    Err(e) => return Err(e),
                }
            }
        }
        Ok(chunks)
    }
    pub(crate) async fn bed_exit(
        &self,
        head: [i32; 3],
        rules: &Catalog,
    ) -> Result<Option<Position>> {
        let chunks = self.bed_area(head).await?;
        let read = |[x, y, z]: [i32; 3]| {
            chunks
                .get(&(x.div_euclid(16), z.div_euclid(16)))?
                .get_block(x.rem_euclid(16) as u8, y, z.rem_euclid(16) as u8)
        };
        let Some(bed) = Bed::resolve(head, rules, read).filter(|bed| bed.head == head) else {
            return Ok(None);
        };
        for dy in [0, -1, 1] {
            for base in [head, bed.foot] {
                for (dx, dz) in [
                    (1, 0),
                    (-1, 0),
                    (0, 1),
                    (0, -1),
                    (1, 1),
                    (-1, 1),
                    (1, -1),
                    (-1, -1),
                    (0, 0),
                ] {
                    let (x, y, z) = (base[0] + dx, base[1] + dy, base[2] + dz);
                    let block =
                        |dy| read([x, y + dy, z]).and_then(|id| rules.state(StateId(id)).ok());
                    if super::anchor::standable(block) {
                        return Ok(Some(Position {
                            xyz: [f64::from(x) + 0.5, f64::from(y), f64::from(z) + 0.5],
                            yaw: ((head[2] - z) as f32)
                                .atan2((head[0] - x) as f32)
                                .to_degrees()
                                - 90.0,
                            pitch: 0.0,
                            on_ground: true,
                        }));
                    }
                }
            }
        }
        Ok(None)
    }
}

pub(crate) async fn command(state: &State, args: &[String], level: u8) -> Result<Vec<String>> {
    let world = state.world.as_ref().ok_or("World unavailable")?;
    if let [query, field] = args
        && query == "query"
    {
        let c = world.day()?.clock;
        let value = match field.as_str() {
            "daytime" => c.solar % DAY,
            "day" => c.solar / DAY,
            "gametime" => return Ok(vec![format!("The game time is {} tick(s)", c.game)]),
            _ => return Ok(vec!["Usage: /time query daytime|day|gametime".into()]),
        };
        return Ok(vec![format!("{field}: {value}")]);
    }
    if level < 2 {
        return Ok(vec![super::commands::DENIED.into()]);
    }
    let [verb, value] = args else {
        return Ok(vec![
            "Usage: /time set day|noon|night|midnight|ticks, /time add ticks".into(),
        ]);
    };
    let value = match (verb.as_str(), value.as_str()) {
        ("set", "day") => 1000,
        ("set", "noon") => 6000,
        ("set", "night") => 13000,
        ("set", "midnight") => 18000,
        (_, s) => s.parse::<i64>()?,
    };
    if !(0..=MAX_TIME).contains(&value) {
        return Err("Time outside supported range".into());
    }
    let guard = world.gameplay.clone().write_owned().await;
    let handle = world.clone();
    let add = match verb.as_str() {
        "add" => true,
        "set" => false,
        _ => return Ok(vec!["Usage: /time set|add ticks".into()]),
    };
    let time = world
        .execute(move || {
            let _guard = guard;
            let mut day = handle.day()?;
            let old = day.clock;
            day.clock.solar = if add {
                old.solar
                    .checked_add(value)
                    .filter(|n| *n <= MAX_TIME)
                    .ok_or("Time overflow")?
            } else {
                value
            };
            if let Err(e) = day.save(handle.store.root()) {
                day.clock = old;
                return Err(e);
            }
            let time = day.clock.solar;
            drop(day);
            handle.broadcast_time()?;
            Ok(time)
        })
        .await?;
    Ok(vec![format!("Set the time to {time}")])
}

pub(crate) async fn wake(state: &State, uuid: Uuid, id: i32) -> Result<()> {
    let (Some(world), Some(rules)) = (&state.world, &state.blocks) else {
        return Ok(());
    };
    let Some(sleeper) = world.day()?.sleepers.get(&(uuid, id)).copied() else {
        return Ok(());
    };
    let bed = sleeper.bed;
    let exit = if *state.shutdown.borrow() {
        None
    } else {
        world.bed_exit(bed.head, rules).await?
    };
    if bed.straw {
        match world
            .remove_straw_bed([(bed.head, bed.head_state), (bed.foot, bed.foot_state)])
            .await
        {
            Err(error) if error.downcast_ref::<super::BulkEditConflict>().is_some() => {
                tracing::debug!(head = ?bed.head, "Straw bed changed before it could be removed");
            }
            other => {
                let removed = other?;
                tracing::debug!(head = ?bed.head, removed, "Removed straw bed");
            }
        }
    }
    let _guard = world.gameplay.write().await;
    let mut day = world.day()?;
    if day
        .sleepers
        .get(&(uuid, id))
        .is_some_and(|s| s.start == sleeper.start && s.bed == bed)
    {
        day.sleepers.remove(&(uuid, id));
        if world
            .players
            .active_saved_location(uuid, id)?
            .is_some_and(|location| location.dimension == world.dimension)
        {
            world.players.wake_at(uuid, id, exit)?;
        }
    }
    Ok(())
}
pub(crate) async fn shutdown(state: &State) -> Result<()> {
    if let Some(world) = &state.world {
        let sleepers = world.day()?.sleepers.keys().copied().collect::<Vec<_>>();
        for (uuid, id) in sleepers {
            wake(state, uuid, id).await?;
        }
        world.save_clock().await?;
    }
    Ok(())
}

pub(crate) async fn weather_command(
    state: &State,
    args: &[String],
    level: u8,
) -> Result<Vec<String>> {
    if level < 2 {
        return Ok(vec![super::commands::DENIED.into()]);
    }
    let (mode, span) = match args {
        [mode] => (mode, None),
        [mode, span] => (mode, Some(span)),
        _ => {
            return Ok(vec![
                "Usage: /weather clear|rain|thunder [duration, e.g. 60s]".into(),
            ]);
        }
    };
    let (rain, thunder) = match mode.as_str() {
        "clear" => (false, false),
        "rain" => (true, false),
        "thunder" => (true, true),
        _ => return Err("Unknown weather".into()),
    };
    let duration = span
        .map(|s| -> Result<u32> {
            let (n, unit) = if let Some(n) = s.strip_suffix('s') {
                (n, 20)
            } else if let Some(n) = s.strip_suffix('d') {
                (n, 24000)
            } else {
                (s.strip_suffix('t').unwrap_or(s), 1)
            };
            n.parse::<u32>()?
                .checked_mul(unit)
                .filter(|v| *v > 0)
                .ok_or("Weather duration outside supported range".into())
        })
        .transpose()?;
    let world = state.world.as_ref().ok_or("World unavailable")?;
    let handle = world.clone();
    world
        .execute(move || {
            let mut day = handle.day()?;
            let old = day.clock.weather;
            let weather = &mut day.clock.weather;
            let duration = duration.unwrap_or_else(|| {
                if thunder {
                    weather.between(3600, 15600)
                } else if rain {
                    weather.between(12000, 24000)
                } else {
                    weather.between(12000, 180000)
                }
            });
            weather.raining = rain;
            weather.thundering = thunder;
            weather.rain_timer = duration;
            weather.thunder_timer = if thunder {
                duration
            } else {
                duration.saturating_add(weather.between(12000, 180000))
            };
            if let Err(e) = day.save(handle.store.root()) {
                day.clock.weather = old;
                return Err(e);
            }
            for packet in day.clock.weather.packets() {
                handle.players.broadcast(packet.into())?;
            }
            Ok(())
        })
        .await?;
    Ok(vec![format!(
        "Set the weather to {}",
        if mode == "thunder" {
            "rain & thunder"
        } else {
            mode
        }
    )])
}

pub(crate) async fn tick(state: &State, tick: u64) -> Result<()> {
    let Some(world) = &state.world else {
        return Ok(());
    };
    for dimension in zerqon_world::Dimension::ALL {
        if let Some(world) = state.world_in(dimension) {
            world.border_tick();
            if tick.is_multiple_of(20) {
                world.keep_forced().await?;
            }
        }
    }
    let mut storm = false;
    let sleepers = {
        let mut day = world.day()?;
        let previous = day.clock.weather;
        if state.players.rules.enabled(super::rules::Rule::Weather) {
            day.clock.weather.tick();
        }
        let weather = day.clock.weather;
        storm |= weather.raining && weather.thunder_level >= 90;
        if previous.raining != weather.raining {
            world.players.broadcast(
                crate::packets::game_event(if weather.raining { 1 } else { 2 }, 0.0).into(),
            )?;
        }
        for (event, before, after) in [
            (7, previous.rain_level, weather.rain_level),
            (8, previous.thunder_level, weather.thunder_level),
        ] {
            if before != after {
                world.players.broadcast(
                    crate::packets::game_event(event, f32::from(after) / 100.0).into(),
                )?;
            }
        }
        day.clock.game = day.clock.game.saturating_add(1).min(MAX_TIME);
        if state.players.rules.enabled(super::rules::Rule::Time) {
            day.clock.solar = day.clock.solar.saturating_add(1).min(MAX_TIME);
        }
        if tick.is_multiple_of(5) {
            day.sleepers.clone()
        } else {
            BTreeMap::new()
        }
    };
    if storm && let Err(error) = state.storm(world).await {
        tracing::warn!(%error, "The thunderstorm failed to strike");
    }
    let mut skipped = false;
    if !sleepers.is_empty() {
        let mut wake_list = Vec::new();
        {
            let _guard = world.gameplay.write().await;
            let living = world.players.living_count()?;
            let mut ready = 0;
            for (&key, s) in &sleepers {
                let (uuid, id) = key;
                let mut valid = world
                    .players
                    .active_saved_location(uuid, id)?
                    .is_some_and(|loc| {
                        loc.dimension == world.dimension
                            && loc.health > 0.0
                            && loc.health >= s.health
                    });
                if valid {
                    let chunks = world.bed_area(s.bed.head).await?;
                    for (pos, expected) in [
                        (s.bed.head, s.bed.head_state),
                        (s.bed.foot, s.bed.foot_state),
                    ] {
                        let [x, y, z] = pos;
                        valid &= chunks
                            .get(&(x.div_euclid(16), z.div_euclid(16)))
                            .and_then(|c| {
                                c.get_block(x.rem_euclid(16) as u8, y, z.rem_euclid(16) as u8)
                            })
                            == Some(expected);
                    }
                }
                let day = world.day()?;
                if !valid || !day.dark() {
                    tracing::debug!(%uuid, valid, dark = day.dark(), "Waking sleeper");
                    wake_list.push(key);
                } else if day.clock.game - s.start >= 100
                    && day
                        .sleepers
                        .get(&key)
                        .is_some_and(|cur| cur.start == s.start)
                {
                    ready += 1;
                }
            }
            tracing::trace!(living, ready, "Sleep check");
            let needed = (living
                * state.players.rules.get(super::rules::Rule::Sleep).max(0) as usize)
                .div_ceil(100)
                .max(1);
            if living > 0 && ready >= needed {
                let mut day = world.day()?;
                day.clock.solar = ((day.clock.solar / DAY + 1) * DAY).min(MAX_TIME);
                if day.clock.weather.raining {
                    day.clock.weather.clear();
                    world
                        .players
                        .broadcast(crate::packets::game_event(2, 0.0).into())?;
                }
                wake_list = day.sleepers.keys().copied().collect();
                skipped = true;
            }
        }
        for (uuid, id) in wake_list {
            wake(state, uuid, id).await?;
        }
    }
    if skipped || tick.is_multiple_of(20) {
        world.broadcast_time()?;
    }
    if skipped || tick.is_multiple_of(1200) {
        world.save_clock().await?;
        for dimension in zerqon_world::Dimension::ALL {
            if let Some(world) = state.world_in(dimension) {
                world.save_border().await?;
            }
        }
    }
    Ok(())
}
