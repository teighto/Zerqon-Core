//! What mobs shoot besides arrows: fireballs, skulls, spit, bullets, tridents
//! and the fangs that come out of the ground.
use super::*;
use crate::runtime::touch::{Thrower, Touch};
use zerqon_entities::Shot;

/// Fangs hurt so many ticks after they appear, and then stay a while.
const FANGS_BITE: u16 = 8;
const FANGS_LIFE: u16 = 22;

pub(in crate::mobs) struct Shell {
    shot: Shot,
    /// Fireballs speed up along this line.
    push: Point,
    /// Whom a bullet follows.
    target: i32,
    /// Ticks until fangs come up.
    delay: u16,
}

/// What a shell does to the world where it ends. The server carries it out
/// after the tick.
#[derive(Default)]
pub(crate) struct Tasks {
    pub bursts: Vec<Burst>,
    pub throws: Vec<Throw>,
    /// Places where a small fireball may start a fire.
    pub sparks: Vec<[i32; 3]>,
    pub gifts: Vec<zerqon_entities::Gift>,
    /// Leads that fell down, and whether that is because somebody is gone.
    pub leads: Vec<(Point, bool)>,
    /// Where the breath of a dragon burns, and whether it was a fireball.
    pub breaths: Vec<(Point, bool)>,
    /// Where a dragon began to die.
    pub fallen: Vec<Point>,
    /// The blocks that a dragon flew through.
    pub rammed: Vec<[i32; 3]>,
    /// Vehicles, frames, stands and crystals that got hit.
    pub struck: Vec<Struck>,
    /// Blocks that something flew against.
    pub touched: Vec<Touch>,
}

/// Something that is no mob and stops a projectile.
pub(crate) struct Struck {
    pub id: i32,
    pub damage: f32,
    pub fiery: bool,
    /// The player who shot.
    pub shooter: Option<Uuid>,
}

pub(crate) struct Burst {
    pub at: Point,
    pub power: f32,
    pub fire: bool,
    pub source: serde_json::Value,
}

/// Something that flies like the things which players throw.
pub(crate) struct Throw {
    pub shot: Shot,
    pub from: Point,
    pub velocity: Point,
    /// The potion of a witch.
    pub potion: u8,
}

fn length(v: Point) -> f64 {
    v.iter().map(|axis| axis * axis).sum::<f64>().sqrt()
}

fn towards(from: Point, to: Point) -> Point {
    let way: Point = std::array::from_fn(|axis| to[axis] - from[axis]);
    let length = length(way).max(1e-6);
    way.map(|axis| axis / length)
}

/// A throw that comes down on the target, never quite exactly.
fn lob(from: Point, to: Point, speed: f64, lift: f64, spread: f64) -> Point {
    let way = [to[0] - from[0], to[1] - from[1], to[2] - from[2]];
    let level = way[0].hypot(way[2]);
    let aim = towards([0.0; 3], [way[0], way[1] + level * lift, way[2]]);
    aim.map(|axis| (axis + f64::from(noise() - noise()) * 0.0172275 * spread) * speed)
}

impl Shell {
    fn entity(&self) -> &'static str {
        match self.shot {
            Shot::SmallFireball => "minecraft:small_fireball",
            Shot::LargeFireball => "minecraft:fireball",
            Shot::DragonFireball => "minecraft:dragon_fireball",
            Shot::Skull => "minecraft:wither_skull",
            Shot::Spit => "minecraft:llama_spit",
            Shot::Bullet => "minecraft:shulker_bullet",
            Shot::Trident => "minecraft:trident",
            Shot::Fangs => "minecraft:evoker_fangs",
            _ => "minecraft:arrow",
        }
    }
    fn damage(&self) -> f32 {
        match self.shot {
            Shot::SmallFireball => 5.0,
            Shot::LargeFireball | Shot::Fangs => 6.0,
            Shot::Skull | Shot::Trident => 8.0,
            Shot::Bullet => 4.0,
            Shot::Spit => 1.0,
            _ => 0.0,
        }
    }
    fn glides(&self) -> bool {
        matches!(
            self.shot,
            Shot::SmallFireball | Shot::LargeFireball | Shot::DragonFireball | Shot::Skull
        )
    }
}

impl Arrow {
    /// A small fireball that nobody threw.
    pub(super) fn fireball(id: i32, from: Point, way: Point) -> Self {
        let push = towards([0.0; 3], way).map(|axis| axis * 0.1);
        let mut arrow = Self::dispensed(id, from, push);
        arrow.shell = Some(Shell {
            shot: Shot::SmallFireball,
            push,
            target: 0,
            delay: 0,
        });
        arrow
    }

    fn shell(id: i32, shooter: (i32, MobKind), from: Point, velocity: Point, shell: Shell) -> Self {
        let mut arrow = Self::mob(id, shooter.0, shooter.1, from, velocity);
        arrow.shell = Some(shell);
        arrow
    }

    pub(super) fn shell_spawn(&self, shell: &Shell, data: &GameData) -> Result<Vec<Bytes>> {
        let kind = data
            .entity_type(shell.entity())
            .ok_or("Unknown projectile type")?;
        let mut packets = vec![Bytes::from(entity_packets::add_projectile(
            self.id,
            self.uuid,
            kind,
            self.position,
            self.velocity,
            self.owner,
        )?)];
        if shell.shot == Shot::Fangs && self.age > shell.delay {
            packets.push(entity_packets::entity_event(self.id, 4).into());
        }
        Ok(packets)
    }

    /// Hurts whoever is in the way. The answer is false if they do not mind.
    fn strike(
        &self,
        shell: &Shell,
        (id, player): (i32, bool),
        players: &WorldPlayers,
        engine: &mut EntityWorld,
        changes: &mut Vec<EntityChange>,
    ) -> Result<bool> {
        let origin = std::array::from_fn(|axis| self.position[axis] - self.velocity[axis]);
        let damage = shell.damage();
        if player {
            match &self.source {
                Source::Mob(kind) => players.mob_attack_with_effect(
                    id,
                    origin,
                    damage,
                    (self.owner, display_name(*kind), true),
                    Some(*kind),
                )?,
                Source::Player { .. } | Source::Dispenser => {
                    let (uuid, name) = match &self.source {
                        Source::Player { uuid, name, .. } => (*uuid, name.as_str()),
                        _ => (Uuid::nil(), "Small Fireball"),
                    };
                    players.arrow_hit(
                        id,
                        ArrowHit {
                            shooter: (uuid, self.owner),
                            name,
                            source: origin,
                            velocity: self.velocity,
                            damage,
                            punch: 0,
                            piercing: false,
                            flame: true,
                            ammo: &self.ammo,
                        },
                    )?;
                }
            }
            return Ok(true);
        }
        let id = aimed(engine, id);
        let Some(old) = engine.get(id).cloned() else {
            return Ok(false);
        };
        engine.set_weapon(zerqon_entities::Weapon {
            by_player: matches!(self.source, Source::Player { .. }),
            ..Default::default()
        });
        let hit = match &self.source {
            Source::Mob(kind) => engine.struck(id, damage, origin, self.owner, *kind)?,
            // A ghast does not survive its own fireball.
            Source::Player { uuid, .. } => {
                let damage = if old.kind == MobKind::Ghast {
                    1000.0
                } else {
                    damage
                };
                let hit = engine.attacked(id, damage, origin, DamageCause::Arrow)?;
                super::super::tell_hit(engine, &old, "minecraft:fireball", origin, |deed| {
                    players.tell(*uuid, deed);
                });
                hit
            }
            Source::Dispenser => engine.attacked(id, damage, origin, DamageCause::Arrow)?,
        };
        let landed = !hit.is_empty();
        changes.extend(hit);
        if landed && engine.get(id).is_some_and(Mob::alive) {
            match shell.shot {
                Shot::SmallFireball => changes.extend(engine.set_on_fire(id, 100)?),
                Shot::Bullet => changes.extend(engine.apply_effect(id, 24, 0, 200)?),
                Shot::Skull => changes.extend(engine.apply_effect(id, 19, 1, 200)?),
                _ => {}
            }
        }
        Ok(landed)
    }

    pub(super) fn touch(&self, cell: [i32; 3], burning: bool, breaks: bool) -> Touch {
        let by = match &self.source {
            Source::Player { uuid, .. } => Thrower::Player(*uuid),
            Source::Mob(_) => Thrower::Mob,
            Source::Dispenser => Thrower::Nobody,
        };
        Touch {
            cell,
            burning,
            breaks,
            by,
        }
    }

    fn burst(&self, shell: &Shell, against: Option<Position>, tasks: &mut Tasks) {
        let mut explode = |fire| {
            tasks.bursts.push(Burst {
                at: self.position,
                power: 1.0,
                fire,
                source: serde_json::json!({
                    "uuid": self.uuid, "id": self.id, "type": shell.entity(),
                    "x": self.position[0], "y": self.position[1], "z": self.position[2],
                }),
            });
        };
        match shell.shot {
            Shot::LargeFireball => explode(true),
            Shot::Skull => explode(false),
            Shot::DragonFireball => tasks.breaths.push((self.position, true)),
            // The fire goes where the fireball was before it hit the block.
            Shot::SmallFireball if against.is_some() => {
                let back = towards(self.velocity, [0.0; 3]);
                tasks.sparks.push(std::array::from_fn(|axis| {
                    (self.position[axis] + back[axis] * 0.2).floor() as i32
                }));
            }
            _ => {}
        }
    }

    pub(super) fn shell_step(
        &mut self,
        (view, players, things): (&ChunkView, &WorldPlayers, &Things),
        mut hits: Vec<(f64, i32, bool)>,
        engine: &mut EntityWorld,
        changes: &mut Vec<EntityChange>,
        packets: &mut Packets,
        tasks: &mut Tasks,
    ) -> Result<bool> {
        let Some(mut shell) = self.shell.take() else {
            return Ok(false);
        };
        let kept = if shell.shot == Shot::Fangs {
            self.fangs_step(&shell, players, hits, engine, changes, packets)?
        } else {
            let end = std::array::from_fn(|axis| self.position[axis] + self.velocity[axis]);
            let block = first_block(view, self.position, end);
            let distance = length(self.velocity);
            let reach = (distance + 5.0).min(128.0);
            let spared = |id| id == self.owner;
            mobs_hit(engine, self.position, end, reach, spared, &mut hits)?;
            hits.sort_unstable_by(|a, b| a.0.total_cmp(&b.0).then(a.1.cmp(&b.1)));
            let first = hits
                .first()
                .copied()
                .filter(|(t, ..)| block.is_none_or(|(b, _)| *t < b));
            let limit = first.map(|(t, ..)| t).or(block.map(|(t, _)| t));
            let thing = self.first_thing(things, end, limit);
            let lost = self.age > 600
                || !(-128.0..=2048.0).contains(&self.position[1])
                || self.position[0].abs().max(self.position[2].abs()) > 29_999_984.0;
            if let Some((t, id)) = thing {
                self.position =
                    std::array::from_fn(|axis| self.position[axis] + t * self.velocity[axis]);
                tasks.struck.push(self.struck(id, shell.damage(), true));
                self.burst(&shell, None, tasks);
                false
            } else if let Some((t, id, player)) = first {
                self.position =
                    std::array::from_fn(|axis| self.position[axis] + t * self.velocity[axis]);
                self.strike(&shell, (id, player), players, engine, changes)?;
                self.burst(&shell, None, tasks);
                false
            } else if let Some((t, cell)) = block {
                self.position =
                    std::array::from_fn(|axis| self.position[axis] + t * self.velocity[axis]);
                let hot = shell.shot != Shot::Bullet;
                tasks
                    .touched
                    .push(self.touch([cell.x, cell.y, cell.z], hot, hot));
                self.burst(&shell, Some(cell), tasks);
                false
            } else if lost {
                false
            } else {
                self.position = end;
                self.steer_shell(&mut shell, view, players, engine)?;
                let often = if shell.shot == Shot::Bullet { 2 } else { 10 };
                if self.age.is_multiple_of(often) {
                    let [yaw, pitch] = angles(self.velocity);
                    self.announce(
                        entity_packets::position_sync(self.id, end, yaw, pitch, false),
                        packets,
                    );
                    self.announce(
                        entity_packets::entity_motion(self.id, self.velocity)?,
                        packets,
                    );
                }
                true
            }
        };
        self.shell = Some(shell);
        Ok(kept)
    }

    fn steer_shell(
        &mut self,
        shell: &mut Shell,
        view: &ChunkView,
        players: &WorldPlayers,
        engine: &EntityWorld,
    ) -> Result<()> {
        if shell.glides() {
            let [x, y, z] = self.position.map(|axis| axis.floor() as i32);
            let drag = if view.water_at(x, y, z) { 0.8 } else { 0.95 };
            self.velocity =
                std::array::from_fn(|axis| (self.velocity[axis] + shell.push[axis]) * drag);
        } else if shell.shot == Shot::Bullet {
            // It turns towards its victim, wherever that goes.
            let place = match engine.get(shell.target) {
                Some(mob) => Some(mob.position),
                None => players
                    .combat_targets()?
                    .into_iter()
                    .find(|player| player.id == shell.target && player.attackable)
                    .map(|player| player.position),
            };
            if let Some([x, y, z]) = place {
                let way = towards(self.position, [x, y + 0.9, z]);
                for (velocity, way) in self.velocity.iter_mut().zip(way) {
                    *velocity += (way * 0.35 - *velocity) * 0.2;
                }
            } else {
                self.velocity[1] -= 0.04;
            }
        } else {
            self.velocity = self.velocity.map(|axis| axis * 0.99);
            self.velocity[1] -= if shell.shot == Shot::Spit { 0.06 } else { 0.05 };
        }
        Ok(())
    }

    fn fangs_step(
        &mut self,
        shell: &Shell,
        players: &WorldPlayers,
        hits: Vec<(f64, i32, bool)>,
        engine: &mut EntityWorld,
        changes: &mut Vec<EntityChange>,
        packets: &mut Packets,
    ) -> Result<bool> {
        let up = self.age.saturating_sub(shell.delay);
        if up == 1 {
            self.announce(entity_packets::entity_event(self.id, 4), packets);
            if let Some(sound) = entity_packets::sound_entity(
                "minecraft:entity.evoker_fangs.attack",
                5,
                self.id,
                1.0,
                noise() * 0.2 + 0.85,
                self.uuid.as_u128() as i64,
            ) {
                self.announce(sound, packets);
            }
        }
        if up == FANGS_BITE {
            for (_, id, _) in hits {
                self.strike(shell, (id, true), players, engine, changes)?;
            }
            let near: Vec<_> = engine
                .nearby(self.position, 1.5)?
                .into_iter()
                .filter(|mob| mob.alive() && mob.id != self.owner && !mob.kind.illager())
                .map(|mob| mob.id)
                .collect();
            for id in near {
                self.strike(shell, (id, false), players, engine, changes)?;
            }
        }
        Ok(up < FANGS_LIFE)
    }

    /// A player sends a fireball back. The answer is false for anything else.
    fn deflect(&mut self, by: (Uuid, i32, &str), pvp: bool, look: Point) -> bool {
        let Some(shell) = &mut self.shell else {
            return false;
        };
        if shell.shot != Shot::LargeFireball {
            return false;
        }
        shell.push = look.map(|axis| axis * 0.1);
        self.velocity = look;
        self.owner = by.1;
        self.source = Source::Player {
            uuid: by.0,
            name: by.2.to_owned(),
            pvp,
        };
        self.age = 0;
        true
    }
}

/// Everything around a shot that is not the mob itself.
pub(in crate::mobs) struct Range<'a> {
    pub view: &'a ChunkView,
    pub players: &'a WorldPlayers,
    pub targets: &'a [PlayerTarget],
    pub ids: &'a EntityIds,
}

impl LiveMobs {
    /// Hits back a fireball that flies at a player.
    pub(in crate::mobs) fn return_fireball(
        &mut self,
        target: i32,
        by: (Uuid, i32, &str),
        pvp: bool,
        [yaw, pitch]: [f32; 2],
        reaches: impl Fn(Point) -> bool,
    ) -> Option<Dispatch> {
        let [yaw, pitch] = [yaw, pitch].map(|angle| f64::from(angle).to_radians());
        let look = [
            -yaw.sin() * pitch.cos(),
            -pitch.sin(),
            yaw.cos() * pitch.cos(),
        ];
        let arrow = self.arrows.iter_mut().find(|arrow| arrow.id == target)?;
        if !arrow.viewers.contains(&(by.0, by.1))
            || !reaches(arrow.position)
            || !arrow.deflect(by, pvp, look)
        {
            return None;
        }
        let motion = Bytes::from(entity_packets::entity_motion(target, look).ok()?);
        Some(
            arrow
                .viewers
                .iter()
                .map(|(uuid, id)| (*uuid, *id, vec![motion.clone()].into()))
                .collect(),
        )
    }

    /// Lets the mobs shoot that decided to in this tick.
    pub(in crate::mobs) fn fire(
        &mut self,
        range: &Range<'_>,
        changes: &mut Vec<EntityChange>,
    ) -> Result<()> {
        let shots: Vec<_> = changes
            .iter()
            .filter_map(|change| match change {
                EntityChange::Shoot {
                    shooter,
                    shot,
                    origin,
                    target,
                    aim,
                } => Some((*shooter, *shot, *origin, *target, *aim)),
                _ => None,
            })
            .collect();
        for (shooter, shot, from, target, aim) in shots {
            let Some(mob) = self.engine.get(shooter) else {
                continue;
            };
            let kind = mob.kind;
            let feet = mob.position;
            let by = (shooter, kind);
            let way = towards(from, aim);
            let spread = 14.0 - 4.0 * f64::from(range.players.difficulty().id());
            let shell = |push: Point| Shell {
                shot,
                push,
                target,
                delay: 0,
            };
            if self.arrows.len() + 24 > MAX_ARROWS {
                break;
            }
            match shot {
                Shot::Arrow => {
                    let low = [aim[0], aim[1] - 0.6, aim[2]];
                    let velocity = lob(from, low, 1.6, 0.2, spread.max(1.0));
                    self.arrows
                        .push(Arrow::mob(range.ids.next()?, shooter, kind, from, velocity));
                }
                Shot::Trident | Shot::Spit => {
                    let low = [aim[0], aim[1] - 0.6, aim[2]];
                    let speed = if shot == Shot::Spit { 1.5 } else { 1.6 };
                    let velocity = lob(from, low, speed, 0.2, spread.max(1.0));
                    let id = range.ids.next()?;
                    let shell = shell([0.0; 3]);
                    self.arrows
                        .push(Arrow::shell(id, by, from, velocity, shell));
                }
                Shot::SmallFireball | Shot::LargeFireball | Shot::DragonFireball | Shot::Skull => {
                    let push = way.map(|axis| axis * 0.1);
                    let id = range.ids.next()?;
                    self.arrows
                        .push(Arrow::shell(id, by, from, push, shell(push)));
                }
                Shot::Bullet => {
                    let start = [0.0, 0.35, 0.0];
                    let id = range.ids.next()?;
                    let shell = shell([0.0; 3]);
                    self.arrows.push(Arrow::shell(id, by, from, start, shell));
                }
                Shot::Snowball | Shot::Potion | Shot::WindCharge => {
                    let distance = length([aim[0] - from[0], 0.0, aim[2] - from[2]]);
                    let velocity = match shot {
                        Shot::Snowball => lob(from, aim, 1.6, 0.2, 12.0),
                        Shot::Potion => lob(from, aim, 0.75, 0.2, 8.0),
                        _ => lob(from, aim, 0.7, 0.0, 5.0),
                    };
                    let potion = match noise() {
                        _ if distance >= 8.0 => 16,
                        luck if luck < 0.4 => 28,
                        luck if luck < 0.55 && distance <= 3.0 => 37,
                        _ => 26,
                    };
                    self.tasks.throws.push(Throw {
                        shot,
                        from,
                        velocity,
                        potion,
                    });
                }
                Shot::Beam | Shot::Boom => {
                    let damage = match kind {
                        MobKind::ElderGuardian => 9.0,
                        MobKind::Warden => 10.0,
                        _ => 7.0,
                    };
                    if range.targets.iter().any(|player| player.id == target) {
                        range.players.mob_attack_with_effect(
                            target,
                            feet,
                            damage,
                            (shooter, display_name(kind), true),
                            Some(kind),
                        )?;
                    } else if self.engine.get(target).is_some() {
                        self.engine.set_weapon(Default::default());
                        let hit = self.engine.struck(target, damage, feet, shooter, kind)?;
                        changes.extend(hit);
                    }
                }
                Shot::Fangs => {
                    let near = length([aim[0] - feet[0], 0.0, aim[2] - feet[2]]) < 3.0;
                    let angle = (aim[2] - feet[2]).atan2(aim[0] - feet[0]);
                    let turn = std::f64::consts::TAU;
                    let ring = |count: u16, reach: f64, delay: u16| {
                        (0..count).map(move |index| {
                            (
                                angle + f64::from(index) * turn / f64::from(count),
                                reach,
                                delay,
                            )
                        })
                    };
                    let spots: Vec<_> = if near {
                        ring(5, 1.5, 0).chain(ring(8, 2.5, 3)).collect()
                    } else {
                        (0..16)
                            .map(|index| (angle, 1.25 * f64::from(index + 1), index))
                            .collect()
                    };
                    for (angle, reach, delay) in spots {
                        let x = feet[0] + angle.cos() * reach;
                        let z = feet[2] + angle.sin() * reach;
                        let (cx, cy, cz) = (x.floor(), feet[1].floor(), z.floor());
                        let floor = range
                            .view
                            .floor_below(cx as i32, cy as i32 + 1, cz as i32, 4);
                        let Some(floor) = floor else {
                            continue;
                        };
                        let id = range.ids.next()?;
                        let shell = Shell {
                            shot,
                            push: [0.0; 3],
                            target,
                            delay,
                        };
                        let at = [x, floor, z];
                        self.arrows.push(Arrow::shell(id, by, at, [0.0; 3], shell));
                    }
                }
            }
        }
        Ok(())
    }
}
