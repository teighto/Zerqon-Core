//! /tick: how fast the world moves, or whether it moves at all.
use super::{functions::ticks, *};
use std::sync::{
    Mutex,
    atomic::{AtomicBool, AtomicU32, Ordering::Relaxed},
};
use zerqon_protocol::codec::put_varint;

struct Sprint {
    left: u64,
    total: u64,
    started: Instant,
}

pub(crate) struct Pace {
    frozen: AtomicBool,
    /// Ticks that a frozen world still makes.
    steps: AtomicU32,
    rate: AtomicU32,
    sprint: Mutex<Option<Sprint>>,
}

impl Default for Pace {
    fn default() -> Self {
        Self {
            frozen: AtomicBool::new(false),
            steps: AtomicU32::new(0),
            rate: AtomicU32::new(20.0_f32.to_bits()),
            sprint: Mutex::new(None),
        }
    }
}

impl Pace {
    fn rate(&self) -> f32 {
        f32::from_bits(self.rate.load(Relaxed))
    }

    fn sprinting(&self) -> bool {
        self.sprint.lock().is_ok_and(|sprint| sprint.is_some())
    }

    /// The time from one tick to the next.
    pub(crate) fn period(&self) -> Duration {
        if self.sprinting() {
            // The next tick starts as soon as the last one is done.
            return Duration::from_micros(100);
        }
        Duration::from_secs_f64(1.0 / f64::from(self.rate()))
    }

    /// Counts a tick. False means that only players act in it.
    pub(crate) fn advance(&self) -> bool {
        if !self.frozen.load(Relaxed) {
            return true;
        }
        let step = |steps: u32| steps.checked_sub(1);
        self.steps.fetch_update(Relaxed, Relaxed, step).is_ok()
    }

    /// Counts a finished tick of a sprint and reports when that was the last one.
    pub(crate) fn finish(&self) -> Option<String> {
        let mut sprint = self.sprint.lock().ok()?;
        let running = sprint.as_mut()?;
        running.left = running.left.saturating_sub(1);
        if running.left > 0 {
            return None;
        }
        sprint.take().map(|sprint| sprint.report())
    }

    /// What a client needs to stop or slow down its own animations.
    pub(crate) fn packets(&self) -> [Bytes; 2] {
        let mut state = Vec::new();
        put_varint(130, &mut state);
        state.extend_from_slice(&self.rate().to_be_bytes());
        state.push(u8::from(self.frozen.load(Relaxed)));
        let mut step = Vec::new();
        put_varint(131, &mut step);
        put_varint(self.steps.load(Relaxed) as i32, &mut step);
        [state.into(), step.into()]
    }
}

impl Sprint {
    fn report(self) -> String {
        let done = self.total - self.left;
        let seconds = self.started.elapsed().as_secs_f64().max(0.000_001);
        let each = seconds * 1000.0 / done.max(1) as f64;
        format!(
            "Sprint completed with {:.0} ticks per second, or {each:.2} ms per tick",
            done as f64 / seconds
        )
    }
}

impl State {
    pub(super) fn tick_command(&self, command: &Builtin, args: &[String]) -> Result<Vec<String>> {
        let pace = &self.pace;
        let frozen = pace.frozen.load(Relaxed);
        let words: Vec<_> = args.iter().map(String::as_str).collect();
        let line = match words.as_slice() {
            ["query"] => return self.tick_query(),
            ["rate", rate] => {
                let rate = rate
                    .parse::<f32>()
                    .ok()
                    .filter(|rate| (1.0..=10_000.0).contains(rate))
                    .ok_or("The rate must be from 1 to 10000")?;
                pace.rate.store(rate.to_bits(), Relaxed);
                outcome(rate as i32);
                format!("Set the target tick rate to {rate:.1} per second")
            }
            ["freeze"] => {
                pace.frozen.store(true, Relaxed);
                pace.steps.store(0, Relaxed);
                if let Ok(mut sprint) = pace.sprint.lock() {
                    *sprint = None;
                }
                "The game is frozen".into()
            }
            ["unfreeze"] => {
                pace.frozen.store(false, Relaxed);
                pace.steps.store(0, Relaxed);
                "The game is running normally".into()
            }
            ["step", "stop"] => {
                if pace.steps.swap(0, Relaxed) == 0 {
                    return Err("No tick step in progress".into());
                }
                "Interrupted the current tick step".into()
            }
            ["step", time @ ..] if time.len() < 2 => {
                if !frozen {
                    return Err("Unable to step the game - the game must be frozen first".into());
                }
                let count = time.first().map_or(Ok(1), |time| ticks(time))?;
                let count = u32::try_from(count)
                    .ok()
                    .filter(|count| (1..=i32::MAX as u32).contains(count))
                    .ok_or("The number of ticks is out of range")?;
                pace.steps.store(count, Relaxed);
                format!("Stepping {count} tick(s)")
            }
            ["sprint", "stop"] => {
                let mut sprint = pace.sprint.lock().map_err(|_| "Tick lock poisoned")?;
                let sprint = sprint.take().ok_or("No tick sprint in progress")?;
                return Ok(vec![
                    sprint.report(),
                    "Interrupted the current tick sprint".into(),
                ]);
            }
            ["sprint", time] => {
                let total = ticks(time)?;
                if total == 0 {
                    return Err("The number of ticks is out of range".into());
                }
                let mut sprint = pace.sprint.lock().map_err(|_| "Tick lock poisoned")?;
                *sprint = Some(Sprint {
                    left: total,
                    total,
                    started: Instant::now(),
                });
                pace.frozen.store(false, Relaxed);
                pace.steps.store(0, Relaxed);
                "The game is sprinting".into()
            }
            _ => return usage(command),
        };
        for packet in pace.packets() {
            self.players.broadcast(packet)?;
        }
        Ok(vec![line])
    }

    fn tick_query(&self) -> Result<Vec<String>> {
        let now = Instant::now();
        let times = {
            let stats = self
                .stats
                .lock()
                .map_err(|_| "Tick statistics unavailable")?;
            stats.history.durations(now, Duration::from_secs(5))
        };
        let pace = &self.pace;
        let rate = pace.rate();
        let target = 1000.0 / f64::from(rate);
        let sprinting = pace.sprinting();
        let average = times.as_ref().map_or(0.0, |times| times.average);
        let status = if pace.frozen.load(Relaxed) {
            "The game is frozen"
        } else if sprinting {
            "The game is sprinting"
        } else if average > target {
            "The game is running, but can't keep up with the target tick rate"
        } else {
            "The game is running normally"
        };
        let mut lines = vec![status.to_owned()];
        if sprinting {
            lines.push(format!(
                "Target tick rate: {rate:.1} per second (ignored, reference only)."
            ));
            lines.push(format!("Average time per tick: {average:.1}ms"));
        } else {
            lines.push(format!("Target tick rate: {rate:.1} per second."));
            lines.push(format!(
                "Average time per tick: {average:.1}ms (Target: {target:.1}ms)"
            ));
        }
        if let Some(times) = times {
            lines.push(format!(
                "Percentiles: P50: {:.1}ms P95: {:.1}ms P99: {:.1}ms",
                times.median, times.high, times.highest
            ));
        }
        outcome(rate as i32);
        Ok(lines)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_frozen_world_moves_only_step_by_step() {
        let pace = Pace::default();
        assert!(pace.advance() && pace.advance());
        assert_eq!(pace.period(), Duration::from_millis(50));
        pace.frozen.store(true, Relaxed);
        assert!(!pace.advance());
        pace.steps.store(2, Relaxed);
        assert_eq!([(); 3].map(|()| pace.advance()), [true, true, false]);
        assert!(pace.finish().is_none());
        *pace.sprint.lock().unwrap() = Some(Sprint {
            left: 2,
            total: 2,
            started: Instant::now(),
        });
        assert!(pace.period() < Duration::from_millis(1));
        assert!(pace.finish().is_none());
        assert!(pace.finish().unwrap().starts_with("Sprint completed"));
        assert_eq!(pace.period(), Duration::from_millis(50));
    }
}
