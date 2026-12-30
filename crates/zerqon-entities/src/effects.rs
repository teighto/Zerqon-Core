use super::{DamageCause, EntityChange, EntityError, EntityWorld, Mob, MobKind};
use serde::{Deserialize, Serialize};

/// Timed effects use the same registry IDs and units as the 26.3 play packets.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct MobEffect {
    pub id: u8,
    pub amplifier: u8,
    pub ticks: i32,
}

impl MobKind {
    /// Smite hurts these more.
    pub fn undead(self) -> bool {
        matches!(
            self,
            Self::Zombie
                | Self::Husk
                | Self::ZombifiedPiglin
                | Self::Skeleton
                | Self::WitherSkeleton
                | Self::Stray
                | Self::Parched
                | Self::Bogged
        )
    }

    fn accepts_effect(self, id: u8) -> bool {
        match id {
            0 | 1 | 4 | 7 | 10 | 11 | 13 | 17 | 23 | 27 => true,
            9 => !self.undead(),
            18 => !self.undead() && !self.climbs_walls(),
            19 => self != Self::WitherSkeleton,
            _ => false,
        }
    }
}

impl Mob {
    pub fn effect_level(&self, id: u8) -> f32 {
        self.effects
            .iter()
            .find(|e| e.id == id)
            .map_or(0.0, |e| 1.0 + f32::from(e.amplifier))
    }

    pub(super) fn valid_effects(&self) -> bool {
        self.effects.windows(2).all(|p| p[0].id < p[1].id)
            && self
                .effects
                .iter()
                .all(|e| self.kind.accepts_effect(e.id) && e.ticks > 0)
    }

    pub(super) fn fire_immune(&self) -> bool {
        matches!(
            self.kind,
            MobKind::WitherSkeleton | MobKind::ZombifiedPiglin
        ) || self.effect_level(11) > 0.0
    }

    pub(super) fn movement_speed(&self) -> f64 {
        let multiplier =
            (1.0 + 0.2 * self.effect_level(0)) * (1.0 - 0.15 * self.effect_level(1)).max(0.0);
        (self.kind.walk_speed() * f64::from(multiplier)).min(0.75)
    }

    pub(super) fn melee_damage(&self) -> f32 {
        (self.kind.attack_damage() + 3.0 * self.effect_level(4) - 4.0 * self.effect_level(17))
            .max(0.0)
    }

    fn heal(&mut self, amount: f32, changes: &mut Vec<EntityChange>) {
        let maximum = if self.kind == MobKind::SulfurCube && self.is_baby() {
            4.0
        } else {
            self.kind.maximum_health()
        };
        let health = (self.health + amount).min(maximum);
        if health > self.health {
            self.health = health;
            changes.push(EntityChange::Health {
                id: self.id,
                health,
            });
        }
    }

    pub(super) fn tick_effects(
        &mut self,
        changes: &mut Vec<EntityChange>,
        periodic: &mut Vec<(i32, DamageCause)>,
    ) {
        let mut regenerate = false;
        self.effects.retain_mut(|effect| {
            let due = |period: i32| effect.ticks % (period >> effect.amplifier.min(10)).max(1) == 0;
            match effect.id {
                9 if due(50) => regenerate = true,
                18 if due(25) => periodic.push((self.id, DamageCause::Magic)),
                19 if due(40) => periodic.push((self.id, DamageCause::Wither)),
                _ => {}
            }
            effect.ticks -= 1;
            if effect.ticks == 0 {
                changes.push(EntityChange::EffectRemoved {
                    id: self.id,
                    effect: effect.id,
                });
            }
            effect.ticks != 0
        });
        if regenerate {
            self.heal(1.0, changes);
        }
    }
}

impl EntityWorld {
    pub fn push(&mut self, id: i32, impulse: [f64; 3]) -> Result<(), EntityError> {
        if !impulse.into_iter().all(f64::is_finite) {
            return Err(EntityError::Invalid("invalid impulse"));
        }
        let mob = self.entities.get_mut(&id).ok_or(EntityError::Missing)?;
        for (v, delta) in mob.velocity.iter_mut().zip(impulse) {
            *v = (*v + delta).clamp(-4.0, 4.0);
        }
        Ok(())
    }

    pub fn set_on_fire(&mut self, id: i32, ticks: u16) -> Result<Vec<EntityChange>, EntityError> {
        let mob = self.entities.get_mut(&id).ok_or(EntityError::Missing)?;
        if !mob.alive() || mob.fire_immune() || ticks == 0 {
            return Ok(Vec::new());
        }
        let was_burning = mob.fire_ticks != 0;
        mob.fire_ticks = mob.fire_ticks.max(ticks.min(160) as u8);
        Ok(if was_burning {
            Vec::new()
        } else {
            vec![EntityChange::Burning { id, active: true }]
        })
    }

    pub fn apply_effect(
        &mut self,
        id: i32,
        effect: u8,
        amplifier: u8,
        ticks: i32,
    ) -> Result<Vec<EntityChange>, EntityError> {
        self.apply_scaled_effect(id, effect, amplifier, ticks, 0.5)
    }

    pub fn apply_scaled_effect(
        &mut self,
        id: i32,
        effect: u8,
        amplifier: u8,
        ticks: i32,
        strength: f64,
    ) -> Result<Vec<EntityChange>, EntityError> {
        let mob = self.entities.get_mut(&id).ok_or(EntityError::Missing)?;
        if !mob.alive() || !(0.0..=1.0).contains(&strength) {
            return Ok(Vec::new());
        }
        let mut changes = Vec::new();
        if matches!(effect, 5 | 6) {
            let heal = (effect == 5) != mob.kind.undead();
            let base = if heal { 4.0 } else { 6.0 };
            let amount = (base * f64::from(1u32 << amplifier.min(20)) * strength).round() as f32;
            if amount > 0.0 {
                if heal {
                    mob.heal(amount, &mut changes);
                } else {
                    return Ok(self.hurt(id, amount, DamageCause::Magic)?.0);
                }
            }
        } else if ticks > 0 && mob.kind.accepts_effect(effect) {
            let next = MobEffect {
                id: effect,
                amplifier,
                ticks,
            };
            match mob.effects.binary_search_by_key(&effect, |e| e.id) {
                Ok(index) => {
                    let old = mob.effects[index];
                    if (old.amplifier, old.ticks) >= (amplifier, ticks) {
                        return Ok(changes);
                    }
                    mob.effects[index] = next;
                }
                Err(index) => mob.effects.insert(index, next),
            }
            if effect == 11 && mob.fire_ticks > 0 {
                mob.fire_ticks = 0;
                changes.push(EntityChange::Burning { id, active: false });
            }
            changes.push(EntityChange::Effect { id, effect: next });
        }
        Ok(changes)
    }
}
