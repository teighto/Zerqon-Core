use crate::runtime::World;
use zerqon_blocks::{Catalog, StateId};

const VANILLA_LIMIT_SQUARED: f64 = 100.0;
const SAFE_FALL: f64 = 3.0;
const HOVER_LIMIT: u32 = 80;
const HALF_WIDTH: f64 = 0.3;

/// `multiplier` is Spigot's `moved-too-quickly-multiplier`; 1 is the vanilla limit.
pub fn too_fast(previous: [f64; 3], next: [f64; 3], multiplier: u32) -> bool {
    let distance: f64 = (0..3)
        .map(|axis| (next[axis] - previous[axis]).powi(2))
        .sum();
    distance > VANILLA_LIMIT_SQUARED * f64::from(multiplier)
}

#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Support {
    pub ground: bool,
    pub fluid: bool,
}

#[derive(Debug, PartialEq)]
pub enum Outcome {
    Moved,
    Landed { damage: f32 },
    NeedsSupport,
    Flying,
}

#[derive(Default)]
pub struct MovementGuard {
    fall: f64,
    hover: u32,
}

impl MovementGuard {
    pub fn reset(&mut self) {
        self.fall = 0.0;
        self.hover = 0;
    }

    #[cfg(test)]
    pub fn fall_distance(&self) -> f64 {
        self.fall
    }

    pub fn observe(
        &mut self,
        previous: [f64; 3],
        next: [f64; 3],
        claims_ground: bool,
        survival: bool,
        flight_allowed: bool,
    ) -> Outcome {
        if !survival {
            self.reset();
            return Outcome::Moved;
        }
        let dy = next[1] - previous[1];
        if dy < 0.0 {
            self.fall -= dy;
        }
        if claims_ground {
            self.hover = 0;
            return if self.fall > SAFE_FALL {
                Outcome::NeedsSupport
            } else {
                self.fall = 0.0;
                Outcome::Moved
            };
        }
        if dy >= -0.03 {
            self.hover += 1;
        } else {
            self.hover = 0;
        }
        if dy > 0.0 {
            self.fall = 0.0;
        }
        if !flight_allowed && self.hover > HOVER_LIMIT {
            self.hover = 0;
            return Outcome::Flying;
        }
        Outcome::Moved
    }

    pub fn settle(&mut self, support: Support) -> Outcome {
        if support.fluid {
            self.fall = 0.0;
            return Outcome::Moved;
        }
        if !support.ground {
            return Outcome::Moved;
        }
        let damage = (self.fall - SAFE_FALL).ceil().max(0.0) as f32;
        self.fall = 0.0;
        if damage > 0.0 {
            Outcome::Landed { damage }
        } else {
            Outcome::Moved
        }
    }
}

pub async fn support(world: &World, blocks: &Catalog, xyz: [f64; 3], depth: f64) -> Support {
    let mut result = Support::default();
    let feet = xyz[1].floor() as i32;
    let below = (xyz[1] - depth).floor() as i32;
    for (dx, dz) in [
        (0.0, 0.0),
        (-HALF_WIDTH, -HALF_WIDTH),
        (-HALF_WIDTH, HALF_WIDTH),
        (HALF_WIDTH, -HALF_WIDTH),
        (HALF_WIDTH, HALF_WIDTH),
    ] {
        let x = (xyz[0] + dx).floor() as i32;
        let z = (xyz[2] + dz).floor() as i32;
        let Ok(chunk) = world.chunk(x.div_euclid(16), z.div_euclid(16)).await else {
            result.ground = true;
            return result;
        };
        for y in below..=feet {
            let Some(id) = chunk.get_block(x.rem_euclid(16) as u8, y, z.rem_euclid(16) as u8)
            else {
                continue;
            };
            let Ok(state) = blocks.state(StateId(id)) else {
                result.ground = true;
                continue;
            };
            if state.has_fluid() {
                result.fluid = true;
            }
            if !state.is_air() && state.collision().map_or(true, |shapes| !shapes.is_empty()) {
                result.ground = true;
            }
        }
    }
    result
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn speed_limit_follows_vanilla_moved_too_quickly_threshold() {
        assert!(!too_fast([0.0, 64.0, 0.0], [6.0, 64.0, 7.0], 1));
        assert!(too_fast([0.0, 64.0, 0.0], [8.0, 64.0, 7.0], 1));
        assert!(too_fast([0.0, 64.0, 0.0], [0.0, 80.0, 0.0], 1));
        assert!(!too_fast([0.0, 64.0, 0.0], [20.0, 64.0, 20.0], 10));
        assert!(too_fast([0.0, 64.0, 0.0], [30.0, 64.0, 30.0], 10));
    }

    #[test]
    fn fall_damage_is_counted_by_the_server() {
        let mut guard = MovementGuard::default();
        let mut y = 80.0;
        while y > 70.0 {
            assert_eq!(
                guard.observe([0.0, y, 0.0], [0.0, y - 0.5, 0.0], false, true, false),
                Outcome::Moved
            );
            y -= 0.5;
        }
        assert_eq!(
            guard.observe([0.0, 70.0, 0.0], [0.0, 70.0, 0.0], true, true, false),
            Outcome::NeedsSupport
        );
        assert_eq!(
            guard.settle(Support {
                ground: true,
                fluid: false
            }),
            Outcome::Landed { damage: 7.0 }
        );
        assert_eq!(guard.fall_distance(), 0.0);
    }

    #[test]
    fn spoofed_ground_and_water_landings() {
        let mut guard = MovementGuard::default();
        guard.observe([0.0, 90.0, 0.0], [0.0, 80.0, 0.0], false, true, false);
        assert_eq!(
            guard.observe([0.0, 80.0, 0.0], [0.0, 79.0, 0.0], true, true, false),
            Outcome::NeedsSupport
        );
        assert_eq!(guard.settle(Support::default()), Outcome::Moved);
        assert!(guard.fall_distance() > 10.0);
        assert_eq!(
            guard.settle(Support {
                ground: false,
                fluid: true
            }),
            Outcome::Moved
        );
        assert_eq!(guard.fall_distance(), 0.0);
    }

    #[test]
    fn hovering_in_survival_is_reported_unless_flight_is_allowed() {
        let mut guard = MovementGuard::default();
        let mut flagged = false;
        for _ in 0..100 {
            flagged |= guard.observe([0.0, 90.0, 0.0], [0.1, 90.0, 0.0], false, true, false)
                == Outcome::Flying;
        }
        assert!(flagged);
        let mut guard = MovementGuard::default();
        for _ in 0..100 {
            assert_eq!(
                guard.observe([0.0, 90.0, 0.0], [0.1, 90.0, 0.0], false, true, true),
                Outcome::Moved
            );
        }
        let mut guard = MovementGuard::default();
        for _ in 0..100 {
            assert_eq!(
                guard.observe([0.0, 90.0, 0.0], [0.1, 95.0, 0.0], false, false, false),
                Outcome::Moved
            );
        }
    }
}
