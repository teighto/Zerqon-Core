//! Boats without a player at the oars. With one, the client moves the boat and
//! the server only watches where it is.
use super::*;

#[derive(Clone, Copy, Debug, Default, PartialEq)]
enum Status {
    InWater,
    /// Under still water.
    Under,
    /// Under water that flows.
    UnderStream,
    OnLand,
    #[default]
    InAir,
}

#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub(crate) struct Buoyancy {
    status: Status,
    level: f64,
    friction: f64,
    /// How long the boat has been under water.
    pub(super) sunk: u8,
    fallen: f64,
}

fn slippery(key: &str) -> f64 {
    f64::from(match key {
        "minecraft:ice" | "minecraft:packed_ice" | "minecraft:frosted_ice" => 0.98_f32,
        "minecraft:blue_ice" => 0.989,
        "minecraft:slime_block" => 0.8,
        _ => 0.6,
    })
}

impl Vehicle {
    fn status(&mut self, ground: &Ground) -> Status {
        let bounds = self.bounds();
        // Water above the rim.
        let top = bounds.max[1] + 0.001;
        let mut under = false;
        let mut lid = bounds;
        (lid.min[1], lid.max[1]) = (bounds.max[1], top);
        for at in Ground::cells(lid) {
            if let Some((height, source)) = ground.water(at)
                && top < f64::from(at[1]) + height
            {
                if !source {
                    self.float.level = bounds.max[1];
                    return Status::UnderStream;
                }
                under = true;
            }
        }
        if under {
            self.float.level = bounds.max[1];
            return Status::Under;
        }
        let mut keel = bounds;
        keel.max[1] = bounds.min[1] + 0.001;
        let mut level = f64::MIN;
        let mut wet = false;
        for at in Ground::cells(keel) {
            if let Some((height, _)) = ground.water(at) {
                let surface = f64::from(at[1]) + height;
                level = level.max(surface);
                wet |= bounds.min[1] < surface;
            }
        }
        self.float.level = level;
        if wet {
            return Status::InWater;
        }
        let friction = self.ground_friction(ground);
        if friction > 0.0 {
            self.float.friction = friction;
            return Status::OnLand;
        }
        Status::InAir
    }

    fn ground_friction(&self, ground: &Ground) -> f64 {
        let mut sole = self.bounds();
        (sole.min[1], sole.max[1]) = (sole.min[1] - 0.001, sole.min[1]);
        let mut below = sole;
        below.min[1] -= 1.0;
        let (mut total, mut count) = (0.0, 0);
        for at @ [x, y, z] in Ground::cells(below) {
            let Some(state) = ground.block(at) else {
                continue;
            };
            if state.key() == "minecraft:lily_pad" {
                continue;
            }
            let touches = state.collision().is_ok_and(|parts| {
                parts.iter().any(|part| {
                    let part = part.translated(zerqon_blocks::Position::new(x, y, z));
                    (0..3).all(|axis| {
                        sole.min[axis] < part.max[axis] && sole.max[axis] > part.min[axis]
                    })
                })
            });
            if touches {
                total += slippery(state.key());
                count += 1;
            }
        }
        if count == 0 {
            0.0
        } else {
            total / f64::from(count)
        }
    }

    /// The surface of the water that a falling boat lands on.
    fn surface(&self, ground: &Ground) -> f64 {
        let bounds = self.bounds();
        let first = bounds.max[1].floor() as i32;
        let last = (bounds.max[1] - self.float.fallen).ceil() as i32;
        for y in first..last {
            let mut layer = bounds;
            (layer.min[1], layer.max[1]) = (f64::from(y), f64::from(y) + 0.5);
            let height = Ground::cells(layer)
                .filter_map(|at| ground.water(at))
                .map(|(height, _)| height)
                .fold(0.0, f64::max);
            if height < 1.0 {
                return f64::from(y) + height;
            }
        }
        f64::from(last + 1)
    }

    pub(crate) fn airborne(&self) -> bool {
        self.kind.boat() && self.float.status == Status::InAir
    }

    pub(super) fn sail(
        &mut self,
        ground: &Ground,
        steering: Steering,
        scratch: &mut Vec<Aabb>,
    ) -> Result<bool> {
        let before = self.clone();
        let old = self.float.status;
        let mut status = self.status(ground);
        self.float.sunk = match status {
            Status::Under | Status::UnderStream => self.float.sunk.saturating_add(1),
            _ => 0,
        };
        if steering.driven {
            self.float.status = status;
            self.velocity = [0.0; 3];
            return Ok(true);
        }
        self.paddles = [false; 2];
        let mut gravity = -0.04;
        let mut lift = 0.0;
        let height = self.kind.size()[1];
        if old == Status::InAir && !matches!(status, Status::InAir | Status::OnLand) {
            // It touches down on water.
            self.float.level = self.position[1] + height;
            let y = self.surface(ground) - height + 0.101;
            let mut landed = self.position;
            landed[1] = y;
            if ground.free(self.bounds_at(landed), scratch) {
                self.position = landed;
                self.velocity[1] = 0.0;
                self.float.fallen = 0.0;
            }
            status = Status::InWater;
        } else {
            let drag = match status {
                Status::InWater => {
                    lift = (self.float.level - self.position[1]) / height;
                    f64::from(0.9_f32)
                }
                Status::UnderStream => {
                    gravity = -7.0e-4;
                    f64::from(0.9_f32)
                }
                Status::Under => {
                    lift = f64::from(0.01_f32);
                    f64::from(0.45_f32)
                }
                Status::InAir => f64::from(0.9_f32),
                Status::OnLand => self.float.friction,
            };
            self.velocity[0] *= drag;
            self.velocity[1] += gravity;
            self.velocity[2] *= drag;
            if lift > 0.0 {
                self.velocity[1] = (self.velocity[1] + lift * (0.04 / 0.65)) * 0.75;
            }
        }
        self.float.status = status;
        if !self.shift(ground, self.velocity, scratch)? {
            *self = before;
            return Ok(false);
        }
        self.float.fallen = self.velocity[1];
        Ok(true)
    }

    pub(super) fn nudge_boat(&mut self, by: [f64; 3]) {
        if by[1] > self.position[1] {
            return;
        }
        let way = [by[0] - self.position[0], by[2] - self.position[2]];
        let far = way[0].abs().max(way[1].abs());
        if far < f64::from(0.01_f32) {
            return;
        }
        let far = far.sqrt();
        let strength = (1.0 / far).min(1.0) * f64::from(0.05_f32);
        self.velocity[0] -= way[0] / far * strength;
        self.velocity[2] -= way[1] / far * strength;
    }
}
