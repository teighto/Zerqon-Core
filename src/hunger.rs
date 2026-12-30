use serde::{Deserialize, Serialize};

#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Hunger {
    pub level: u8,
    pub saturation: f32,
    exhaustion: f32,
    timer: u8,
}

impl Default for Hunger {
    fn default() -> Self {
        Self {
            level: 20,
            saturation: 5.0,
            exhaustion: 0.0,
            timer: 0,
        }
    }
}

impl Hunger {
    pub fn exhaustion(self) -> f32 {
        self.exhaustion
    }
    pub fn valid(self) -> bool {
        self.level <= 20
            && (0.0..=f32::from(self.level)).contains(&self.saturation)
            && (0.0..=40.0).contains(&self.exhaustion)
            && self.timer < 80
    }

    pub fn peaceful_tick(&mut self, health: &mut f32, max: f32, tick: u64) {
        if *health < max && tick.is_multiple_of(20) {
            *health = (*health + 1.0).min(max);
        }
        if self.level < 20 && tick.is_multiple_of(10) {
            self.level += 1;
        }
    }

    pub fn exhaust(&mut self, amount: f32) {
        self.exhaustion = (self.exhaustion + amount).min(40.0);
    }

    pub fn eat(&mut self, food: &zerqon_inventory::Food) {
        self.level = self.level.saturating_add(food.nutrition).min(20);
        self.saturation = (self.saturation + food.saturation).min(f32::from(self.level));
    }

    /// A slice of cake.
    pub fn eat_cake(&mut self) {
        self.level = self.level.saturating_add(2).min(20);
        self.saturation = (self.saturation + 0.4).min(f32::from(self.level));
    }

    pub fn tick(
        &mut self,
        health: &mut f32,
        max: f32,
        difficulty: crate::config::Difficulty,
        regenerate: bool,
    ) {
        use crate::config::Difficulty;
        if self.exhaustion > 4.0 {
            self.exhaustion -= 4.0;
            if self.saturation > 0.0 {
                self.saturation = (self.saturation - 1.0).max(0.0)
            } else if difficulty != Difficulty::Peaceful {
                self.level = self.level.saturating_sub(1);
            }
        }
        if regenerate && *health < max && self.level >= 18 {
            self.timer += 1;
            let fast = self.level == 20 && self.saturation > 0.0;
            if self.timer >= if fast { 10 } else { 80 } {
                let cost = if fast { self.saturation.min(6.0) } else { 6.0 };
                *health = (*health + cost / 6.0).min(max);
                self.exhaust(cost);
                self.timer = 0;
            }
        } else if self.level == 0 {
            self.timer += 1;
            if self.timer >= 80 {
                let starves = match difficulty {
                    Difficulty::Hard => true,
                    Difficulty::Normal => *health > 1.0,
                    _ => *health > 10.0,
                };
                if starves {
                    *health = (*health - 1.0).max(0.0);
                }
                self.timer = 0;
            }
        } else {
            self.timer = 0;
        }
    }
}
