use super::*;
use zerqon_inventory::ArrowAmmo;

pub(crate) struct Archer {
    pub dimension: Dimension,
    pub mode: GameMode,
    pub eye: [f64; 3],
    pub angles: [f32; 2],
    pub name: String,
    pub revision: u64,
    pub gliding: bool,
}

impl Archer {
    pub fn same_life(&self, other: &Self) -> bool {
        self.revision == other.revision
            && self.mode == other.mode
            && self.dimension == other.dimension
    }
}

impl Players {
    pub(crate) fn start_gliding(&self, uuid: Uuid, id: i32) -> Result<bool, PlayerError> {
        let mut inner = self.inner.lock().map_err(|_| PlayerError::Unavailable)?;
        let Some(p) = inner.get_mut(&uuid).filter(|p| {
            p.combat_pose(id).is_some()
                && p.armor.elytra
                && !p.position.on_ground
                && !p.effects.has(24)
                && !p.gliding
                && p.travel.is_none()
        }) else {
            return Ok(false);
        };
        p.gliding = true;
        p.flags_shown = shared_flags(p);
        let (pos, dim) = (p.position, p.dimension);
        let packets = flags_packets(p);
        for viewer in inner
            .values()
            .filter(|v| v.active && v.dimension == dim && self.visible(pos, v.position))
        {
            enqueue(viewer, packets.clone());
        }
        self.tracking_dirty.store(true, Ordering::Relaxed);
        Ok(true)
    }

    pub(crate) fn gliding(&self, uuid: Uuid) -> Result<bool, PlayerError> {
        let inner = self.inner.lock().map_err(|_| PlayerError::Unavailable)?;
        Ok(inner
            .get(&uuid)
            .is_some_and(|p| p.active && p.gliding && p.health > 0. && p.travel.is_none()))
    }

    pub(crate) fn archer(&self, (uuid, id): (Uuid, i32)) -> Result<Option<Archer>, PlayerError> {
        let inner = self.inner.lock().map_err(|_| PlayerError::Unavailable)?;
        Ok(inner.get(&uuid).and_then(|p| {
            let (mode, eye, _) = p.combat_pose(id)?;
            (p.travel.is_none() && p.guard.raised.is_none()).then(|| Archer {
                dimension: p.dimension,
                mode,
                eye,
                angles: [p.position.yaw, p.position.pitch],
                name: p.identity.name.clone(),
                revision: p.spawn_revision,
                gliding: p.gliding,
            })
        }))
    }

    pub(crate) fn archer_matches(
        &self,
        (uuid, id): (Uuid, i32),
        source: &Archer,
    ) -> Result<bool, PlayerError> {
        let inner = self.inner.lock().map_err(|_| PlayerError::Unavailable)?;
        Ok(inner.get(&uuid).is_some_and(|p| {
            p.combat_pose(id).is_some()
                && p.travel.is_none()
                && p.guard.raised.is_none()
                && p.spawn_revision == source.revision
                && p.dimension == source.dimension
                && p.game_mode == source.mode
        }))
    }

    pub(crate) fn bow_sound(
        &self,
        owner: (Uuid, i32),
        name: &str,
        pitch: f32,
    ) -> Result<(), PlayerError> {
        self.item_sound(owner, name, [1.0, pitch], true)
    }

    /// A sound of an item in the hands of a player. The game of the player
    /// makes some of them itself.
    pub(crate) fn item_sound(
        &self,
        (uuid, id): (Uuid, i32),
        name: &str,
        [volume, pitch]: [f32; 2],
        everyone: bool,
    ) -> Result<(), PlayerError> {
        let seed = Uuid::new_v4().as_u128() as i64;
        let Some(packet) = entity_packets::sound_entity(name, 7, id, volume, pitch, seed) else {
            return Ok(());
        };
        let packet = Bytes::from(packet);
        let inner = self.inner.lock().map_err(|_| PlayerError::Unavailable)?;
        let Some(owner) = inner.get(&uuid).filter(|p| p.id == id && p.active) else {
            return Ok(());
        };
        for player in inner.values().filter(|p| {
            p.active
                && (everyone || p.id != id)
                && p.dimension == owner.dimension
                && self.visible(p.position, owner.position)
        }) {
            enqueue(player, vec![packet.clone()]);
        }
        Ok(())
    }
}

pub(crate) struct ArrowHit<'a> {
    pub shooter: (Uuid, i32),
    pub name: &'a str,
    pub source: [f64; 3],
    pub velocity: [f64; 3],
    pub damage: f32,
    pub punch: u8,
    pub piercing: bool,
    pub flame: bool,
    pub ammo: &'a ArrowAmmo,
}

impl Player {
    fn arrow_effect(&mut self, ammo: &ArrowAmmo, packets: &mut Vec<Bytes>) {
        let max = self.max_health();
        let mut apply = |kind: u8, level: u8, ticks: i32| {
            if self.health <= 0.0 {
                return;
            }
            match kind {
                5 => {
                    self.health = (self.health + (2u32 << level.min(10)) as f32).min(max);
                }
                6 => {
                    self.health =
                        (self.health - self.reduce_damage((3u32 << level.min(10)) as f32)).max(0.0)
                }
                22 => {
                    let food = level.saturating_add(1);
                    self.hunger.level = self.hunger.level.saturating_add(food).min(20);
                    self.hunger.saturation = (self.hunger.saturation + 2.0 * f32::from(food))
                        .min(f32::from(self.hunger.level));
                }
                _ if ticks != 0 => self.add_combat_effect(kind, level, ticks, packets),
                _ => {}
            }
        };
        match ammo {
            ArrowAmmo::Normal | ArrowAmmo::Rocket(_) => {}
            ArrowAmmo::Spectral => apply(23, 0, 200),
            ArrowAmmo::Tipped(potion) => {
                if let Some(base) = potion.potion {
                    for &(kind, level, ticks) in crate::potion_data::effects(base) {
                        apply(kind, level, (ticks / 8).max(1));
                    }
                }
                for effect in &potion.effects {
                    let ticks = effect.details.duration;
                    apply(
                        effect.id,
                        effect.details.amplifier,
                        if ticks > 0 { (ticks / 8).max(1) } else { ticks },
                    );
                }
            }
        }
    }
}

impl WorldPlayers {
    pub(crate) fn rocket_rider(
        &self,
        (uuid, id): (Uuid, i32),
        revision: u64,
    ) -> Result<Option<Position>, PlayerError> {
        let inner = self
            .players
            .inner
            .lock()
            .map_err(|_| PlayerError::Unavailable)?;
        Ok(inner
            .get(&uuid)
            .filter(|p| {
                p.id == id
                    && p.dimension == self.dimension
                    && p.active
                    && p.health > 0.
                    && p.spawn_revision == revision
                    && p.gliding
                    && p.travel.is_none()
            })
            .map(|p| p.position))
    }

    pub(crate) fn arrow_targets(
        &self,
    ) -> Result<std::collections::HashMap<i32, [f64; 2]>, PlayerError> {
        let inner = self
            .players
            .inner
            .lock()
            .map_err(|_| PlayerError::Unavailable)?;
        Ok(inner
            .values()
            .filter(|p| {
                p.active
                    && p.dimension == self.dimension
                    && p.health > 0.0
                    && p.game_mode.mortal()
                    && p.travel.is_none()
            })
            .map(|p| {
                let (w, h) = p.combat_size();
                (p.id, [w, h])
            })
            .collect())
    }

    pub(crate) fn arrow_hit(&self, id: i32, hit: ArrowHit<'_>) -> Result<bool, PlayerError> {
        self.land_arrow(id, hit, false)
    }

    fn land_arrow(&self, id: i32, hit: ArrowHit<'_>, decided: bool) -> Result<bool, PlayerError> {
        let mut inner = self
            .players
            .inner
            .lock()
            .map_err(|_| PlayerError::Unavailable)?;
        let now = std::time::Instant::now();
        let Some(target) = inner.values_mut().find(|p| {
            p.id == id
                && p.active
                && p.dimension == self.dimension
                && p.health > 0.0
                && p.game_mode.mortal()
                && p.travel.is_none()
        }) else {
            return Ok(false);
        };
        let cause = match hit.ammo {
            ArrowAmmo::Rocket(_) => "minecraft:fireworks",
            _ => "minecraft:arrow",
        };
        // Without an owner a dispenser shot it.
        let shooter = Some(hit.shooter.0).filter(|shooter| !shooter.is_nil());
        let by = shooter.map(|_| crate::deeds::Being::player(hit.source));
        if !hit.piercing && target.block_with_shield(hit.source, hit.damage, false) {
            let blow = super::tally::blow(cause, hit.damage, None, by);
            self.players.tell_hit(target, shooter, blow);
            return Ok(false);
        }
        if now < target.invulnerable_until {
            return Ok(false);
        }
        if !decided && self.players.hits_wait() {
            let (world, ammo, name) = (self.clone(), hit.ammo.clone(), hit.name.to_owned());
            let ArrowHit {
                shooter,
                source,
                velocity,
                damage,
                punch,
                flame,
                ..
            } = hit;
            self.players.hold_hit(super::Hit {
                victim: (target.identity.uuid, id),
                cause: "projectile",
                amount: damage,
                attacker: Some(shooter.1),
                land: Box::new(move |_, damage| {
                    let hit = ArrowHit {
                        shooter,
                        name: &name,
                        source,
                        velocity,
                        damage,
                        punch,
                        // A shield has already been asked.
                        piercing: true,
                        flame,
                        ammo: &ammo,
                    };
                    world.land_arrow(id, hit, true)?;
                    Ok(())
                }),
            })?;
            return Ok(true);
        }
        let rocket = matches!(hit.ammo, ArrowAmmo::Rocket(_));
        let protection = if rocket {
            target.armor.blast_protection
        } else {
            target.armor.projectile_protection
        };
        let damage = wear_armor_with(target, hit.damage, protection);
        let before = target.health;
        target.health = (target.health - damage).max(0.);
        let taken = Some(before - target.health);
        let blow = super::tally::blow(cause, hit.damage, taken, by.clone());
        self.players.tell_hit(target, shooter, blow);
        target.invulnerable_until = now + std::time::Duration::from_millis(500);
        target.hunger.exhaust(0.1);
        if hit.flame && !target.effects.has(11) {
            target.fire_ticks = target.fire_ticks.max(100);
        }
        let mut own = Vec::new();
        target.arrow_effect(hit.ammo, &mut own);
        let mut shared = vec![Bytes::from(entity_packets::hurt(
            id,
            if rocket {
                "minecraft:fireworks"
            } else {
                "minecraft:arrow"
            },
            Some(hit.shooter.1),
        ))];
        let length = hit.velocity[0].hypot(hit.velocity[2]);
        if !rocket && length > 1e-6 {
            let scale = (0.4 + 0.6 * f64::from(hit.punch)) * target.armor.knockback() / length;
            shared.push(
                entity_packets::entity_motion(
                    id,
                    [hit.velocity[0] * scale, 0.35, hit.velocity[2] * scale],
                )
                .map_err(|_| PlayerError::Invalid)?
                .into(),
            );
        }
        own.push(target.health_packet());
        own.extend(shared.iter().cloned());
        let death = (target.health == 0.).then(|| {
            if rocket {
                format!("{} went off with a bang", target.identity.name)
            } else {
                format!("{} was shot by {}", target.identity.name, hit.name)
            }
        });
        if let Some(message) = &death {
            target.killer = Some(hit.name.to_string());
            target.slayer = by;
            own.push(crate::blast_packets::combat_kill(id, message).into());
        }
        enqueue(target, own);
        shared.push(entity_packets::mob_health(id, target.health).into());
        let position = target.position;
        for viewer in inner.values().filter(|p| {
            p.active
                && p.id != id
                && p.dimension == self.dimension
                && self.players.visible(position, p.position)
        }) {
            enqueue(viewer, shared.clone());
        }
        if !rocket
            && let Some(shooter) = inner
                .get(&hit.shooter.0)
                .filter(|p| p.id == hit.shooter.1 && p.active && p.dimension == self.dimension)
            && let Some(sound) = entity_packets::sound_entity(
                "minecraft:entity.arrow.hit_player",
                7,
                shooter.id,
                0.18,
                0.45,
                Uuid::new_v4().as_u128() as i64,
            )
        {
            enqueue(shooter, vec![Bytes::from(sound)]);
        }
        drop(inner);
        if let Some(message) = death {
            self.players.announce_death(&message)?;
        }
        Ok(true)
    }
}
