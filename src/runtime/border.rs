//! The border of a world: its size, who it hurts, and the command for it.
use super::*;
use bytes::Bytes;
use serde::{Deserialize, Serialize};
use std::io::Write;
use zerqon_protocol::codec::put_varint;

const LARGEST: f64 = 59_999_968.0;
const FARTHEST_CENTER: f64 = 29_999_984.0;
const FILE: &str = "border.json";

#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub(super) struct Border {
    x: f64,
    z: f64,
    /// The width right now. It moves to `target` within `ticks`.
    size: f64,
    target: f64,
    ticks: u64,
    damage: f64,
    buffer: f64,
    warning_distance: i32,
    /// In ticks.
    warning_time: i32,
}

impl Default for Border {
    fn default() -> Self {
        Self {
            x: 0.0,
            z: 0.0,
            size: LARGEST,
            target: LARGEST,
            ticks: 0,
            damage: 0.2,
            buffer: 5.0,
            warning_distance: 5,
            warning_time: 300,
        }
    }
}

impl Border {
    pub(super) fn open(root: &std::path::Path) -> Result<Self> {
        let bytes = match std::fs::read(root.join(FILE)) {
            Ok(bytes) => bytes,
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
                return Ok(Self::default());
            }
            Err(error) => return Err(error.into()),
        };
        let border: Self = serde_json::from_slice(&bytes)?;
        if border.valid() {
            Ok(border)
        } else {
            Err("Invalid world border".into())
        }
    }

    fn save(&self, root: &std::path::Path) -> Result<()> {
        let mut file = tempfile::NamedTempFile::new_in(root)?;
        serde_json::to_writer(&mut file, self)?;
        file.flush()?;
        file.as_file().sync_all()?;
        file.persist(root.join(FILE))?;
        Ok(())
    }

    fn valid(&self) -> bool {
        let center = -FARTHEST_CENTER..=FARTHEST_CENTER;
        let size = 1.0..=LARGEST;
        center.contains(&self.x)
            && center.contains(&self.z)
            && size.contains(&self.size)
            && size.contains(&self.target)
            && (0.0..=f64::MAX).contains(&self.damage)
            && (0.0..=f64::MAX).contains(&self.buffer)
            && self.warning_distance >= 0
            && self.warning_time >= 0
    }

    fn resize(&mut self, size: f64, ticks: u64) {
        self.target = size;
        self.ticks = ticks;
        if ticks == 0 {
            self.size = size;
        }
    }

    fn step(&mut self) {
        if self.ticks > 0 {
            self.size += (self.target - self.size) / self.ticks as f64;
            self.ticks -= 1;
            if self.ticks == 0 {
                self.size = self.target;
            }
        }
    }

    /// The distance to the nearest side; negative on the outside.
    pub(super) fn distance(&self, x: f64, z: f64) -> f64 {
        self.size / 2.0 - (x - self.x).abs().max((z - self.z).abs())
    }

    pub(super) fn contains(&self, [x, _, z]: [i32; 3]) -> bool {
        self.distance(f64::from(x) + 0.5, f64::from(z) + 0.5) >= 0.0
    }

    /// What a player at this place suffers in one hit.
    pub(super) fn damage_at(&self, [x, _, z]: [f64; 3]) -> f32 {
        let beyond = -(self.distance(x, z) + self.buffer);
        if beyond <= 0.0 || self.damage <= 0.0 {
            return 0.0;
        }
        (beyond * self.damage).floor().max(1.0) as f32
    }

    fn packet(&self) -> Vec<u8> {
        let mut out = vec![44];
        for value in [self.x, self.z, self.size, self.target] {
            out.extend_from_slice(&value.to_be_bytes());
        }
        let mut ticks = self.ticks;
        while ticks >= 128 {
            out.push(ticks as u8 | 128);
            ticks >>= 7;
        }
        out.push(ticks as u8);
        for value in [29_999_984, self.warning_distance, self.warning_time] {
            put_varint(value, &mut out);
        }
        out
    }
}

impl World {
    pub(super) fn border(&self) -> Border {
        *self
            .border
            .lock()
            .unwrap_or_else(|error| error.into_inner())
    }

    pub(crate) fn border_packet(&self) -> Vec<u8> {
        self.border().packet()
    }

    pub(crate) fn border_damage(&self, at: [f64; 3]) -> f32 {
        self.border().damage_at(at)
    }

    pub(super) fn border_view(&self) -> serde_json::Value {
        let border = self.border();
        serde_json::json!({
            "x": border.x, "z": border.z, "size": border.size, "damage": border.damage,
            "buffer": border.buffer, "warning_time": border.warning_time,
            "warning_distance": border.warning_distance,
        })
    }

    pub(crate) fn border_tick(&self) {
        self.border
            .lock()
            .unwrap_or_else(|error| error.into_inner())
            .step();
    }

    /// Changes the border, stores it and shows it to everybody in this world.
    pub(super) async fn change_border(
        self: &Arc<Self>,
        change: impl FnOnce(&mut Border) + Send + 'static,
    ) -> Result<()> {
        let world = Arc::clone(self);
        self.execute(move || {
            let mut border = world
                .border
                .lock()
                .unwrap_or_else(|error| error.into_inner());
            let mut next = *border;
            change(&mut next);
            if !next.valid() {
                return Err("The world border cannot have these values".into());
            }
            next.save(world.store.root())?;
            *border = next;
            Ok(())
        })
        .await?;
        let packet = Bytes::from(self.border_packet());
        Ok(self.players.broadcast(packet)?)
    }

    /// Saves how far a moving border has come.
    pub(crate) async fn save_border(self: &Arc<Self>) -> Result<()> {
        if self.border() == Border::default() {
            return Ok(());
        }
        let world = Arc::clone(self);
        self.execute(move || world.border().save(world.store.root()))
            .await
    }
}

fn number(value: &serde_json::Value, name: &str) -> Option<f64> {
    value[name].as_f64().filter(|number| number.is_finite())
}

impl State {
    /// A change that a Bukkit plugin made.
    pub(super) async fn paper_border(&self, action: &serde_json::Value) -> Result<()> {
        let dimension = action["dimension"].as_str().unwrap_or_default();
        let world = zerqon_world::Dimension::from_key(dimension)
            .and_then(|dimension| self.world_in(dimension))
            .ok_or("Unknown world")?;
        let fields = action["fields"].clone();
        world
            .change_border(move |border| {
                let set = |target: &mut f64, name: &str| {
                    if let Some(value) = number(&fields, name) {
                        *target = value;
                    }
                };
                set(&mut border.x, "x");
                set(&mut border.z, "z");
                set(&mut border.damage, "damage");
                set(&mut border.buffer, "buffer");
                if let Some(size) = number(&fields, "size") {
                    border.resize(size, fields["ticks"].as_u64().unwrap_or(0));
                }
                if let Some(ticks) = number(&fields, "warning_time") {
                    border.warning_time = ticks as i32;
                }
                if let Some(blocks) = number(&fields, "warning_distance") {
                    border.warning_distance = blocks as i32;
                }
            })
            .await
    }

    pub(super) async fn border_command(
        &self,
        world: &Arc<World>,
        args: &[String],
    ) -> Result<Option<String>> {
        let args: Vec<&str> = args.iter().map(String::as_str).collect();
        let now = world.border();
        let decimal = |text: &str| {
            text.parse::<f64>()
                .ok()
                .filter(|value| value.is_finite())
                .ok_or("Expected a number")
        };
        let positive = |text: &str| decimal(text).ok().filter(|value| *value >= 0.0);
        let text = match args[..] {
            ["get"] => {
                return Ok(Some(format!(
                    "The world border is currently {:.0} block(s) wide",
                    now.size
                )));
            }
            [kind @ ("set" | "add"), size, ref time @ ..] if time.len() <= 1 => {
                let size = decimal(size)?;
                let size = if kind == "add" { now.size + size } else { size };
                let seconds: u64 = time.first().map_or(Ok(0), |time| time.parse())?;
                if size == now.size {
                    return Ok(Some(
                        "Nothing changed. The world border is already that size".into(),
                    ));
                }
                if size < 1.0 {
                    return Ok(Some(
                        "World border cannot be smaller than 1 block wide".into(),
                    ));
                }
                if size > LARGEST {
                    return Ok(Some(format!(
                        "World border cannot be bigger than {LARGEST:.0} blocks wide"
                    )));
                }
                let ticks = seconds.min(u64::from(u32::MAX)) * 20;
                world
                    .change_border(move |border| border.resize(size, ticks))
                    .await?;
                if ticks == 0 {
                    format!("Set the world border to {size:.1} block(s) wide")
                } else {
                    let verb = if size > now.size {
                        "Growing"
                    } else {
                        "Shrinking"
                    };
                    format!(
                        "{verb} the world border to {size:.1} blocks wide over {seconds} second(s)"
                    )
                }
            }
            ["center", x, z] => {
                let (x, z) = (decimal(x)?, decimal(z)?);
                if x.abs() > FARTHEST_CENTER || z.abs() > FARTHEST_CENTER {
                    return Ok(Some(format!(
                        "World border cannot be further out than {FARTHEST_CENTER:.1} blocks"
                    )));
                }
                world
                    .change_border(move |border| (border.x, border.z) = (x, z))
                    .await?;
                format!("Set the center of the world border to {x:.2}, {z:.2}")
            }
            ["damage", kind @ ("amount" | "buffer"), value] => {
                let Some(value) = positive(value) else {
                    return Ok(None);
                };
                let amount = kind == "amount";
                world
                    .change_border(move |border| {
                        if amount {
                            border.damage = value;
                        } else {
                            border.buffer = value;
                        }
                    })
                    .await?;
                if amount {
                    format!("Set the world border damage to {value:.2} per block each second")
                } else {
                    format!("Set the world border damage buffer to {value:.2} block(s)")
                }
            }
            ["warning", kind @ ("distance" | "time"), value] => {
                let Some(value) = value.parse::<i32>().ok().filter(|value| *value >= 0) else {
                    return Ok(None);
                };
                let distance = kind == "distance";
                world
                    .change_border(move |border| {
                        if distance {
                            border.warning_distance = value;
                        } else {
                            border.warning_time = value.saturating_mul(20);
                        }
                    })
                    .await?;
                if distance {
                    format!("Set the world border warning distance to {value} block(s)")
                } else {
                    format!("Set the world border warning time to {value} second(s)")
                }
            }
            _ => return Ok(None),
        };
        Ok(Some(text))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_moving_border_arrives_and_survives_a_restart() {
        let root = tempfile::tempdir().unwrap();
        assert_eq!(Border::open(root.path()).unwrap(), Border::default());
        let mut border = Border::default();
        border.resize(100.0, 0);
        border.resize(20.0, 4);
        border.step();
        assert_eq!(border.size, 80.0);
        border.save(root.path()).unwrap();
        let mut border = Border::open(root.path()).unwrap();
        for _ in 0..5 {
            border.step();
        }
        assert_eq!((border.size, border.ticks), (20.0, 0));
        std::fs::write(root.path().join(FILE), r#"{"size": -4.0}"#).unwrap();
        assert!(Border::open(root.path()).is_err());
    }

    #[test]
    fn damage_starts_behind_the_buffer() {
        let mut border = Border::default();
        border.resize(10.0, 0);
        assert!(border.contains([4, 0, -5]));
        assert!(!border.contains([5, 0, 0]));
        assert_eq!(border.damage_at([9.9, 0.0, 0.0]), 0.0);
        assert_eq!(border.damage_at([11.0, 0.0, 0.0]), 1.0);
        assert_eq!(border.damage_at([0.0, 0.0, 30.5]), 4.0);
    }

    #[test]
    fn packet_has_the_vanilla_layout() {
        let packet = Border::default().packet();
        assert_eq!(packet[0], 44);
        assert_eq!(packet[17..25], LARGEST.to_be_bytes());
        // No movement, the farthest border, five blocks, 300 ticks.
        assert_eq!(packet[33..], [0, 0xf0, 0x86, 0xa7, 0x0e, 5, 0xac, 2]);
    }
}
