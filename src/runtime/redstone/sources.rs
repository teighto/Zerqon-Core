//! Blocks whose signal follows from something besides other circuits:
//! jukeboxes that play and daylight detectors.
use super::*;
use crate::runtime::mixed::Tune;
use std::sync::Weak;

/// How often daylight detectors look at the sky.
const DAYLIGHT_PERIOD: u64 = 20;
/// Light is only computed again for so many detectors at once.
const MAX_LIGHTS: usize = 16;

/// Sky light, and the chunks it was computed from.
type Light = (u8, Vec<Weak<Chunk>>);

/// The detectors of the loaded chunks with the sky light they saw last, which
/// stays valid until one of the chunks around them changes.
#[derive(Default)]
pub(super) struct Detectors {
    seen: BTreeMap<Pos, Option<Light>>,
}

impl Detectors {
    pub(super) fn update(&mut self, pos: Pos, present: bool) {
        if !present {
            self.seen.remove(&pos);
        } else if self.seen.len() < MAX_PENDING {
            self.seen.entry(pos).or_default();
        }
    }
}

/// How bright the sky is at a time of the day, from 4 to 15.
fn sky_level(time: i64, rain: f32, thunder: f32) -> f32 {
    const NIGHT: f32 = 0.266_666_68;
    let time = time.rem_euclid(24_000) as f32;
    let between = |from: f32, to: f32| ((time - from) / (to - from)).clamp(0.0, 1.0);
    let day = if (133.0..=22_330.0).contains(&time) {
        1.0 + (NIGHT - 1.0) * between(11_867.0, 13_670.0)
    } else {
        let time = if time < 133.0 { time + 24_000.0 } else { time };
        NIGHT + (1.0 - NIGHT) * ((time - 22_330.0) / 1_803.0)
    };
    let mut level = 15.0 * day;
    // Bad weather pulls it towards the light of the night.
    for (strength, alpha) in [(rain - thunder, 0.3125), (thunder, 0.527_343_75)] {
        if strength > 0.0 {
            level += (4.0 - level) * alpha * strength;
        }
    }
    level
}

/// The angle of the sun in radians: 0 at noon, once around in a day.
fn sun_angle(time: i64) -> f32 {
    let passed = (time - 6_000).rem_euclid(24_000) as f32 / 24_000.0;
    let curve = |a: f32, b: f32, t: f32| {
        let u = 1.0 - t;
        3.0 * u * u * t * a + 3.0 * u * t * t * b + t * t * t
    };
    let (mut low, mut high) = (0.0_f32, 1.0_f32);
    for _ in 0..20 {
        let middle = (low + high) / 2.0;
        if curve(0.362, 0.638, middle) < passed {
            low = middle;
        } else {
            high = middle;
        }
    }
    curve(0.241, 0.759, (low + high) / 2.0) * std::f32::consts::TAU
}

/// The signal of a detector under this much sky light.
fn detected(sky: u8, darkened: i32, angle: f32, inverted: bool) -> u8 {
    let mut level = i32::from(sky) - darkened;
    if inverted {
        level = 15 - level;
    } else if level > 0 {
        let target = if angle < std::f32::consts::PI {
            0.0
        } else {
            std::f32::consts::TAU
        };
        let angle = angle + (target - angle) * 0.2;
        level = (level as f32 * angle.cos()).round() as i32;
    }
    level.clamp(0, 15) as u8
}

impl Queue {
    /// Starts or ends the signal of a jukebox.
    pub(in crate::runtime) fn tune(&self, pos: Pos, tune: Tune) -> Result<()> {
        let mut playing = self.playing.lock().map_err(|_| "jukeboxes poisoned")?;
        let mut pending = self.pending.lock().map_err(|_| "redstone queue poisoned")?;
        match tune {
            Tune::Start { ticks } => {
                playing.insert(pos, pending.now.saturating_add(ticks));
            }
            Tune::Stop => {
                playing.remove(&pos);
            }
        }
        pending.push(pos);
        Ok(())
    }

    /// Tells the circuits how many players look into a trapped chest.
    pub(in crate::runtime) fn crowd(&self, pos: Pos, players: usize) -> Result<()> {
        let mut crowds = self.crowds.lock().map_err(|_| "trapped chests poisoned")?;
        let mut pending = self.pending.lock().map_err(|_| "redstone queue poisoned")?;
        if players == 0 {
            crowds.remove(&pos);
        } else {
            crowds.insert(pos, players.min(15) as u8);
        }
        pending.push(pos);
        Ok(())
    }

    /// Finds the detectors of a chunk that was just loaded.
    pub(super) fn detectors(&self, chunk: &Chunk) {
        let Some(blocks) = self.rules.get() else {
            return;
        };
        let is_one = |id| {
            blocks
                .state(StateId(id))
                .is_ok_and(|state| state.redstone_part() == Some(Part::Daylight))
        };
        for (index, section) in chunk.sections().iter().enumerate() {
            if !section.palette().iter().copied().any(is_one) {
                continue;
            }
            let mut detectors = self.detectors.lock().unwrap_or_else(|e| e.into_inner());
            for (cell, id) in section.iter().enumerate() {
                if is_one(id) {
                    let cell = cell as i32;
                    let pos = [
                        chunk.x * 16 + cell % 16,
                        zerqon_world::MIN_Y + index as i32 * 16 + cell / 256,
                        chunk.z * 16 + cell / 16 % 16,
                    ];
                    detectors.update(pos, true);
                }
            }
        }
    }
}

impl World {
    /// Ends the songs that are over or whose jukebox is gone.
    pub(super) fn tick_music(&self, blocks: &Catalog, tick: u64) -> Result<()> {
        let playing: Vec<_> = {
            let playing = self
                .redstone
                .playing
                .lock()
                .map_err(|_| "jukeboxes poisoned")?;
            if playing.is_empty() {
                return Ok(());
            }
            playing.iter().map(|(&pos, &end)| (pos, end)).collect()
        };
        let loaded = self.chunk_index()?;
        let mut noises = Vec::new();
        for (pos, end) in playing {
            let holds = loaded.get(&column(pos)).is_some_and(|chunk| {
                block(chunk, pos)
                    .and_then(|id| blocks.state(StateId(id)).ok())
                    .is_some_and(|state| state.property("has_record") == Some("true"))
            });
            if tick < end && holds {
                continue;
            }
            self.redstone.tune(pos, Tune::Stop)?;
            noises.push(Noise::effect(pos, 1011, 0, None));
        }
        self.make_noise(&noises)
    }

    pub(super) async fn tick_detectors(
        self: &Arc<Self>,
        blocks: &Catalog,
        tick: u64,
    ) -> Result<()> {
        if !tick.is_multiple_of(DAYLIGHT_PERIOD) || !self.dimension.has_skylight() {
            return Ok(());
        }
        let known: Vec<_> = {
            let detectors = self
                .redstone
                .detectors
                .lock()
                .map_err(|_| "detectors poisoned")?;
            detectors
                .seen
                .iter()
                .map(|(p, s)| (*p, s.clone()))
                .collect()
        };
        if known.is_empty() {
            return Ok(());
        }
        let (darkened, angle) = {
            let (time, [rain, thunder]) = self.day()?.sky();
            let level = sky_level(time, rain, thunder);
            ((15.0 - level) as i32, sun_angle(time))
        };
        let loaded = self.chunk_index()?;
        let mut budget = MAX_LIGHTS;
        let mut edits = Vec::new();
        for (pos, seen) in known {
            let Some(id) = loaded.get(&column(pos)).and_then(|chunk| block(chunk, pos)) else {
                self.see(pos, None)?;
                continue;
            };
            let state = blocks.state(StateId(id))?;
            if state.redstone_part() != Some(Part::Daylight) {
                self.see(pos, None)?;
                continue;
            }
            let (cx, cz) = column(pos);
            let around: Vec<_> = (-1..=1)
                .flat_map(|x| (-1..=1).map(move |z| (cx + x, cz + z)))
                .map(|key| loaded.get(&key).map_or_else(Weak::new, Arc::downgrade))
                .collect();
            let sky = match seen {
                Some((sky, old))
                    if old.len() == around.len()
                        && old.iter().zip(&around).all(|(a, b)| a.ptr_eq(b)) =>
                {
                    sky
                }
                _ if budget == 0 => continue,
                _ => {
                    budget -= 1;
                    let [sky, _] = self.light_at(pos).await?;
                    self.see(pos, Some((sky, around)))?;
                    sky
                }
            };
            let inverted = state.property("inverted") == Some("true");
            let power = detected(sky, darkened, angle, inverted).to_string();
            let next = blocks.with_properties(state.id(), [("power", power.as_str())])?;
            if next != state.id() {
                edits.push((pos, id, next.0));
            }
        }
        drop(loaded);
        for (pos, old, new) in edits {
            match self.edit_blocks_if(vec![(pos, old, new)]).await {
                // Somebody was faster. The next look is a second away.
                Err(error) if error.is::<BulkEditConflict>() => {}
                result => {
                    result?;
                }
            }
        }
        Ok(())
    }

    /// Remembers the light of a detector, or forgets the detector.
    fn see(&self, pos: Pos, light: Option<Light>) -> Result<()> {
        let mut detectors = self
            .redstone
            .detectors
            .lock()
            .map_err(|_| "detectors poisoned")?;
        if light.is_none() {
            detectors.seen.remove(&pos);
        } else if let Some(seen) = detectors.seen.get_mut(&pos) {
            *seen = light;
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn detectors_follow_the_sun_and_the_weather() {
        let look = |time, rain, thunder, inverted| {
            let darkened = (15.0 - sky_level(time, rain, thunder)) as i32;
            detected(15, darkened, sun_angle(time), inverted)
        };
        assert_eq!(look(6_000, 0.0, 0.0, false), 15);
        assert_eq!(look(6_000, 0.0, 0.0, true), 0);
        assert_eq!(look(18_000, 0.0, 0.0, false), 0);
        assert_eq!(look(18_000, 0.0, 0.0, true), 11);
        assert!((5..12).contains(&look(6_000, 1.0, 1.0, false)));
        assert!(look(6_000, 1.0, 0.0, false) > look(6_000, 1.0, 1.0, false));
        let day: Vec<_> = (0..24)
            .map(|hour| look(hour * 1_000, 0.0, 0.0, false))
            .collect();
        assert!(day[..6].is_sorted(), "{day:?}");
        assert!(day[6..18].iter().rev().is_sorted(), "{day:?}");
        // The curve starts and ends at noon.
        assert!(sun_angle(6_000) < 0.001);
        assert!((sun_angle(18_000) - std::f32::consts::PI).abs() < 0.01);
    }
}
