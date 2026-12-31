use super::*;
use crate::{
    player_inventory::{
        InventoryHandle, InventoryServiceError,
        ranged::{Draw, Recovery},
    },
    players::ranged::ArrowHit,
};
use zerqon_blocks::{Aabb, Position};
use zerqon_inventory::{ArrowAmmo, ItemStack};
use zerqon_protocol::codec::put_varint;
mod fireworks;
pub(super) mod shells;

pub(super) const MAX_ARROWS: usize = 2048;
type Point = [f64; 3];
type Packets = HashMap<Observer, Vec<Bytes>>;

/// Bodies of vehicles and standing entities by number.
pub(super) type Things = Vec<(i32, Aabb)>;

enum Source {
    Mob(MobKind),
    Player { uuid: Uuid, name: String, pvp: bool },
    Dispenser,
}

pub(super) struct Arrow {
    id: i32,
    uuid: Uuid,
    owner: i32,
    source: Source,
    position: Point,
    velocity: Point,
    age: u16,
    stuck: Option<Position>,
    viewers: HashSet<Observer>,
    ammo: ArrowAmmo,
    critical: bool,
    /// The crossbow that shot it.
    crossbow: Option<ItemStack>,
    flame: bool,
    punch: u8,
    pierce: u8,
    power: u8,
    /// Of what the shooter held in the main hand.
    looting: u8,
    hit: Vec<i32>,
    /// Mobs that this very arrow killed.
    killed: Vec<Being>,
    recovery: Option<Recovery>,
    collector: Option<Observer>,
    rocket: Option<fireworks::Flight>,
    shell: Option<shells::Shell>,
}

impl Mobs {
    pub(crate) async fn shoot(
        &self,
        inventory: &InventoryHandle,
        draw: Draw,
        force: f32,
        pvp: bool,
    ) -> Result<()> {
        let _serial = self.serial.lock().await;
        if self
            .live
            .lock()
            .map_err(|_| "mob lock poisoned")?
            .arrows
            .len()
            + draw.shots()
            > MAX_ARROWS
        {
            return Err("Too many arrows in flight".into());
        }
        let ids = (0..draw.shots())
            .map(|_| self.ids.next())
            .collect::<std::result::Result<Vec<_>, _>>()?;
        let (owner, crossbow, flame, punch, pierce, power) = (
            draw.owner,
            draw.crossbow,
            draw.flame,
            draw.punch,
            draw.pierce,
            draw.power,
        );
        let weapon = draw.weapon().clone();
        let (start_aim, packet_aim) = (draw.source.angles, draw.angles);
        let Some((source, ammo, mut recovery)) = inventory.spend_draw(draw).await? else {
            return Ok(());
        };
        let aim = if source.angles == start_aim {
            packet_aim
        } else {
            source.angles
        };
        let looting = self.players.weapon_of(owner.0)?.looting;
        let [yaw, pitch] = aim.map(|a| f64::from(a).to_radians());
        let speed = if crossbow {
            f64::from(3.15_f32)
        } else {
            3. * f64::from(force)
        };
        let mut position = source.eye;
        position[1] -= 0.1;
        let mut live = self.live.lock().map_err(|_| "mob lock poisoned")?;
        for (index, (id, ammo)) in ids.into_iter().zip(ammo).enumerate() {
            let rocket = if let ArrowAmmo::Rocket(data) = &ammo {
                Some(fireworks::Flight::new(
                    inventory.items(),
                    id,
                    data,
                    None,
                    true,
                )?)
            } else {
                None
            };
            let speed = if rocket.is_some() {
                f64::from(1.6_f32)
            } else {
                speed
            };
            let offset = [0_f64, -10., 10.][index].to_radians();
            // Rotate the multishot side projectiles around the shooter's local
            // up axis so their separation is retained even when aiming up.
            let direction = [
                -yaw.sin() * pitch.cos() * offset.cos() + yaw.cos() * offset.sin(),
                -pitch.sin() * offset.cos(),
                yaw.cos() * pitch.cos() * offset.cos() + yaw.sin() * offset.sin(),
            ];
            let velocity =
                direction.map(|v| (v + f64::from(noise() - noise()) * 0.0172275) * speed);
            live.arrows.push(Arrow {
                id,
                uuid: Uuid::new_v4(),
                owner: owner.1,
                source: Source::Player {
                    uuid: owner.0,
                    name: source.name.clone(),
                    pvp,
                },
                position,
                velocity,
                age: 0,
                stuck: None,
                viewers: HashSet::new(),
                ammo,
                critical: force >= 1.,
                crossbow: crossbow.then(|| weapon.clone()),
                flame,
                punch,
                pierce,
                power,
                looting,
                hit: Vec::new(),
                killed: Vec::new(),
                // Only one projectile per transaction cost an arrow.
                recovery: recovery.take(),
                collector: None,
                rocket,
                shell: None,
            });
        }
        drop(live);
        let used = inventory.item_key(&weapon)?;
        self.players
            .tell(owner.0, Deed::Count("minecraft:used", used, 1));
        if crossbow {
            self.players.tell(owner.0, Deed::Shot(weapon));
        }
        let (name, pitch) = if crossbow {
            ("minecraft:item.crossbow.shoot", 1.)
        } else {
            (
                "minecraft:entity.arrow.shoot",
                1. / (noise() * 0.4 + 1.2) + force * 0.5,
            )
        };
        self.players.bow_sound(owner, name, pitch)?;
        Ok(())
    }

    pub(crate) async fn dispense_arrow(
        &self,
        ammo: ArrowAmmo,
        recovery: Recovery,
        position: Point,
        velocity: Point,
    ) -> Result<()> {
        let mut arrow = Arrow::dispensed(self.ids.next()?, position, velocity);
        arrow.ammo = ammo;
        arrow.recovery = Some(recovery);
        self.release(arrow).await
    }

    pub(crate) async fn dispense_fireball(&self, from: Point, way: Point) -> Result<()> {
        let fireball = Arrow::fireball(self.ids.next()?, from, way);
        self.release(fireball).await
    }

    pub(crate) async fn dispense_rocket(
        &self,
        items: &zerqon_inventory::ItemCatalog,
        stack: &zerqon_inventory::ItemStack,
        from: Point,
        velocity: Point,
    ) -> Result<()> {
        let mut rocket = Arrow::dispensed(self.ids.next()?, from, velocity);
        let data = crate::player_inventory::ranged::firework_data(stack);
        rocket.rocket = Some(fireworks::Flight::new(items, rocket.id, &data, None, true)?);
        rocket.ammo = ArrowAmmo::Rocket(data);
        self.release(rocket).await
    }

    async fn release(&self, arrow: Arrow) -> Result<()> {
        let _serial = self.serial.lock().await;
        let mut live = self.live.lock().map_err(|_| "mob lock poisoned")?;
        if live.arrows.len() >= MAX_ARROWS {
            return Err("Too many arrows in flight".into());
        }
        live.arrows.push(arrow);
        Ok(())
    }

    // Called with the mob serial lock held, outside the terrain read guard.
    // Taking the receipt before the write prevents a lost waiter from
    // granting the same arrow twice if its inventory job finishes later.
    pub(super) async fn collect_arrows(&self) -> Result<()> {
        for _ in 0..8 {
            let claim = {
                let mut live = self.live.lock().map_err(|_| "mob lock poisoned")?;
                live.arrows.iter_mut().find_map(|arrow| {
                    let collector = arrow.collector.take()?;
                    Some((arrow.id, arrow.position, collector, arrow.recovery.take()?))
                })
            };
            let Some((id, point, collector, receipt)) = claim else {
                break;
            };
            let picked = match receipt
                .collect(collector, self.world.dimension, point)
                .await
            {
                Ok(value) => value,
                Err(InventoryServiceError::RateLimited | InventoryServiceError::Unavailable(_)) => {
                    false
                }
                Err(error) => return Err(error.into()),
            };
            let mut live = self.live.lock().map_err(|_| "mob lock poisoned")?;
            let Some(index) = live.arrows.iter().position(|arrow| arrow.id == id) else {
                continue;
            };
            if !picked {
                live.arrows[index].recovery = Some(receipt);
                continue;
            }
            let arrow = live.arrows.swap_remove(index);
            drop(live);
            let mut packets = vec![Bytes::from(entity_packets::take_item_entity(
                id,
                collector.1,
                1,
            )?)];
            if let Some(sound) = entity_packets::sound_entity(
                "minecraft:entity.item.pickup",
                7,
                collector.1,
                0.2,
                2.,
                id.into(),
            ) {
                packets.push(sound.into());
            }
            packets.push(entity_packets::remove_entities(&[id]).into());
            self.players.dispatch_batches(
                arrow
                    .viewers
                    .into_iter()
                    .map(|(uuid, player)| (uuid, player, packets.clone()))
                    .collect(),
            )?;
        }
        Ok(())
    }
}

impl Arrow {
    /// The team of the shooter does not hurt its own.
    fn spares(&self, players: &WorldPlayers, target: i32) -> bool {
        matches!(&self.source, Source::Player { uuid, .. } if players.allies(*uuid, target))
    }

    /// Something that a block shot.
    fn dispensed(id: i32, position: Point, velocity: Point) -> Self {
        // The kind of a mob is only read from the source, replaced here.
        let mut arrow = Self::mob(id, 0, MobKind::Skeleton, position, velocity);
        arrow.source = Source::Dispenser;
        arrow
    }

    pub(super) fn mob(
        id: i32,
        owner: i32,
        kind: MobKind,
        position: Point,
        velocity: Point,
    ) -> Self {
        Self {
            id,
            uuid: Uuid::new_v4(),
            owner,
            source: Source::Mob(kind),
            position,
            velocity,
            age: 0,
            stuck: None,
            viewers: HashSet::new(),
            ammo: ArrowAmmo::Normal,
            critical: false,
            crossbow: None,
            flame: false,
            punch: 0,
            pierce: 0,
            power: 0,
            looting: 0,
            hit: Vec::new(),
            killed: Vec::new(),
            recovery: None,
            collector: None,
            rocket: None,
            shell: None,
        }
    }

    fn announce(&self, packet: Vec<u8>, packets: &mut Packets) {
        let frame = Bytes::from(packet);
        for viewer in &self.viewers {
            packets.entry(*viewer).or_default().push(frame.clone());
        }
    }

    /// Whether it still moves.
    pub(super) fn flies(&self) -> bool {
        self.stuck.is_none()
    }

    /// The first of these things on the way, if nothing else comes earlier.
    fn first_thing(&self, things: &Things, end: Point, limit: Option<f64>) -> Option<(f64, i32)> {
        let margin = |bounds: &Aabb| Aabb {
            min: bounds.min.map(|axis| axis - 0.25),
            max: bounds.max.map(|axis| axis + 0.25),
        };
        things
            .iter()
            .filter(|(id, _)| !self.hit.contains(id))
            .filter_map(|(id, bounds)| Some((segment(self.position, end, margin(bounds))?, *id)))
            .filter(|(t, _)| limit.is_none_or(|limit| *t < limit))
            .min_by(|a, b| a.0.total_cmp(&b.0))
    }

    fn struck(&self, id: i32, damage: f32, fiery: bool) -> shells::Struck {
        let shooter = match &self.source {
            Source::Player { uuid, .. } => Some(*uuid),
            _ => None,
        };
        shells::Struck {
            id,
            damage,
            fiery,
            shooter,
        }
    }

    fn hit_sound(&self, packets: &mut Packets) {
        let name = if self.crossbow.is_some() {
            "minecraft:item.crossbow.hit"
        } else {
            "minecraft:entity.arrow.hit"
        };
        if let Some(packet) = entity_packets::sound_entity(
            name,
            if matches!(self.source, Source::Mob(_)) {
                5
            } else {
                7
            },
            self.id,
            1.,
            1.2 / (noise() * 0.2 + 0.9),
            self.uuid.as_u128() as i64,
        ) {
            self.announce(packet, packets);
        }
    }

    fn spawn(&self, data: &GameData) -> Result<Vec<Bytes>> {
        if let Some(flight) = &self.rocket {
            return flight.spawn(self, data);
        }
        if let Some(shell) = &self.shell {
            return self.shell_spawn(shell, data);
        }
        let kind = if matches!(self.ammo, ArrowAmmo::Spectral) {
            "minecraft:spectral_arrow"
        } else {
            "minecraft:arrow"
        };
        let mut batch = vec![Bytes::from(entity_packets::add_projectile(
            self.id,
            self.uuid,
            data.entity_type(kind).ok_or("Unknown arrow type")?,
            self.position,
            self.velocity,
            self.owner,
        )?)];
        if self.critical || self.pierce > 0 {
            let mut meta = vec![101];
            put_varint(self.id, &mut meta);
            meta.extend_from_slice(&[8, 0, u8::from(self.critical), 9, 0, self.pierce, 255]);
            batch.push(meta.into());
        }
        if self.flame {
            batch.push(entity_packets::on_fire(self.id, true).into());
        }
        if let ArrowAmmo::Tipped(potion) = &self.ammo
            && let Some(color) = potion.color
        {
            let mut meta = vec![101];
            put_varint(self.id, &mut meta);
            meta.extend_from_slice(&[11, 1]);
            put_varint(color, &mut meta);
            meta.push(255);
            batch.push(meta.into());
        }
        if self.stuck.is_some() {
            batch.push(entity_packets::arrow_in_ground(self.id).into());
        }
        Ok(batch)
    }

    fn damage(&self) -> f32 {
        let length = self.velocity.iter().map(|v| v * v).sum::<f64>().sqrt();
        let base = if self.power == 0 {
            2.
        } else {
            2.5 + 0.5 * f64::from(self.power)
        };
        let mut damage = (length * base).ceil().clamp(1., 64.) as u32;
        if self.critical {
            damage += (Uuid::new_v4().as_u128() as u32) % (damage / 2 + 2);
        }
        damage as f32
    }

    fn player_hit(&self, id: i32, players: &WorldPlayers) -> Result<bool> {
        let origin = std::array::from_fn(|i| self.position[i] - self.velocity[i]);
        let amount = self.damage();
        let shot = |shooter, name| {
            players.arrow_hit(
                id,
                ArrowHit {
                    shooter,
                    name,
                    source: origin,
                    velocity: self.velocity,
                    damage: amount,
                    punch: self.punch,
                    piercing: self.pierce > 0,
                    flame: self.flame,
                    ammo: &self.ammo,
                },
            )
        };
        match &self.source {
            Source::Mob(kind) => {
                players.mob_attack_with_effect(
                    id,
                    origin,
                    amount,
                    (self.owner, display_name(*kind), true),
                    Some(*kind),
                )?;
                Ok(true)
            }
            Source::Player { uuid, name, .. } => Ok(shot((*uuid, self.owner), name)?),
            Source::Dispenser => Ok(shot((Uuid::nil(), 0), "Arrow")?),
        }
    }

    fn mob_hit(
        &mut self,
        id: i32,
        players: &WorldPlayers,
        engine: &mut EntityWorld,
        changes: &mut Vec<EntityChange>,
    ) -> Result<bool> {
        let id = aimed(engine, id);
        engine.set_weapon(zerqon_entities::Weapon {
            by_player: matches!(self.source, Source::Player { .. }),
            skeleton: matches!(self.source, Source::Mob(_)),
            looting: self.looting,
            ..Default::default()
        });
        let old = engine.get(id).cloned();
        let hit = engine.attacked(id, self.damage(), self.position, DamageCause::Arrow)?;
        if hit.is_empty() {
            return Ok(false);
        }
        if let (Source::Player { uuid, .. }, Some(old)) = (&self.source, old) {
            let mut killed = None;
            super::tell_hit(engine, &old, "minecraft:arrow", self.position, |deed| {
                if let Deed::Killed { victim, .. } = &deed {
                    killed = Some(victim.clone());
                }
                players.tell(*uuid, deed);
            });
            self.killed.extend(killed);
            if let Some(weapon) = self.crossbow.clone().filter(|_| !self.killed.is_empty()) {
                let victims = self.killed.clone();
                players.tell(*uuid, Deed::Pierced { weapon, victims });
            }
        }
        changes.extend(hit);
        if !engine.get(id).is_some_and(Mob::alive) {
            return Ok(true);
        }
        let length = self.velocity[0].hypot(self.velocity[2]);
        if self.punch > 0 && length > 1e-6 {
            let dx = 0.6 * f64::from(self.punch) / length;
            engine.push(id, [self.velocity[0] * dx, 0.1, self.velocity[2] * dx])?;
        }
        if self.flame {
            changes.extend(engine.set_on_fire(id, 100)?);
        }
        if let ArrowAmmo::Tipped(potion) = &self.ammo {
            if let Some(base) = potion.potion {
                for &(kind, level, ticks) in crate::potion_data::effects(base) {
                    changes.extend(engine.apply_effect(id, kind, level, (ticks / 8).max(1))?);
                }
            }
            for effect in &potion.effects {
                if effect.details.duration > 0 {
                    changes.extend(engine.apply_effect(
                        id,
                        effect.id,
                        effect.details.amplifier,
                        (effect.details.duration / 8).max(1),
                    )?);
                }
            }
        } else if matches!(self.ammo, ArrowAmmo::Spectral) {
            changes.extend(engine.apply_effect(id, 23, 0, 200)?);
        }
        Ok(true)
    }

    #[allow(clippy::too_many_arguments)]
    fn step(
        &mut self,
        view: &ChunkView,
        players: &WorldPlayers,
        things: &Things,
        mut hits: Vec<(f64, i32, bool)>,
        engine: &mut EntityWorld,
        changes: &mut Vec<EntityChange>,
        packets: &mut Packets,
        tasks: &mut shells::Tasks,
    ) -> Result<bool> {
        self.age = self.age.saturating_add(1);
        if self.shell.is_some() {
            return self.shell_step(
                (view, players, things),
                hits,
                engine,
                changes,
                packets,
                tasks,
            );
        }
        if self.rocket.is_some() {
            return self.firework_step(view, players, hits, engine, changes, packets);
        }
        if let Some(cell) = self.stuck {
            return Ok(self.age < 1200
                && !matches!(
                    view.block_collision(cell.x, cell.y, cell.z),
                    BlockCollision::Empty | BlockCollision::Unavailable
                ));
        }
        if self.age > 200
            || self.position[1] < -128.
            || self.position[1] > 2048.
            || self.position[0].abs() > 29_999_984.0
            || self.position[2].abs() > 29_999_984.0
        {
            return Ok(false);
        }
        let end = std::array::from_fn(|axis| self.position[axis] + self.velocity[axis]);
        let block = first_block(view, self.position, end);
        let distance = self.velocity.iter().map(|v| v * v).sum::<f64>().sqrt();
        let spared = |id: i32| id == self.owner || self.hit.contains(&id);
        mobs_hit(
            engine,
            self.position,
            end,
            (distance + 5.).min(128.),
            spared,
            &mut hits,
        )?;
        hits.sort_unstable_by(|a, b| a.0.total_cmp(&b.0).then(a.1.cmp(&b.1)));
        let thing = self.first_thing(things, end, block.map(|(t, _)| t));
        for (t, id, player) in hits {
            if block.is_some_and(|(b, _)| t >= b) || thing.is_some_and(|(b, _)| t >= b) {
                break;
            }
            let hurt = if player {
                self.player_hit(id, players)?
            } else {
                self.mob_hit(id, players, engine, changes)?
            };
            self.hit.push(id);
            if hurt {
                self.hit_sound(packets);
            }
            if !hurt || self.hit.len() > usize::from(self.pierce) {
                return Ok(false);
            }
        }
        if let Some((_, id)) = thing {
            self.hit.push(id);
            tasks
                .struck
                .push(self.struck(id, self.damage(), self.flame));
            self.hit_sound(packets);
            if self.hit.len() > usize::from(self.pierce) {
                return Ok(false);
            }
        }
        if let Some((t, cell)) = block {
            let t = (t - 0.05 / distance.max(0.05)).max(0.);
            self.position =
                std::array::from_fn(|axis| self.position[axis] + t * self.velocity[axis]);
            let [yaw, pitch] = angles(self.velocity);
            self.velocity = [0.; 3];
            tasks
                .touched
                .push(self.touch([cell.x, cell.y, cell.z], self.flame, true));
            self.stuck = Some(cell);
            self.critical = false;
            self.age = 0;
            self.announce(
                entity_packets::position_sync(self.id, self.position, yaw, pitch, false),
                packets,
            );
            self.announce(
                entity_packets::entity_motion(self.id, self.velocity)?,
                packets,
            );
            self.announce(entity_packets::arrow_in_ground(self.id), packets);
            self.hit_sound(packets);
        } else {
            self.position = end;
            let [x, y, z] = end.map(|v| v.floor() as i32);
            let wet = view.water_at(x, y, z);
            if wet && self.flame {
                self.flame = false;
                self.announce(entity_packets::on_fire(self.id, false), packets);
            }
            let drag = f64::from(if wet { 0.6_f32 } else { 0.99_f32 });
            self.velocity = self.velocity.map(|v| v * drag);
            self.velocity[1] -= 0.05;
            if self.age.is_multiple_of(10) {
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
        }
        Ok(true)
    }
}

impl LiveMobs {
    pub(super) fn tick_arrows(
        &mut self,
        view: &ChunkView,
        observers: &[PlayerSnapshot],
        data: &GameData,
        radius: f64,
        players: &WorldPlayers,
        changes: &mut Vec<EntityChange>,
    ) -> Result<Dispatch> {
        if self.arrows.is_empty() {
            return Ok(Vec::new());
        }
        // Embedded arrows no longer move. Stagger visibility and support
        // rechecks so an old volley cannot cause a full scan on every tick.
        let due = |arrow: &Arrow| {
            arrow.stuck.is_none()
                || (u32::from(arrow.age) + arrow.id.rem_euclid(10) as u32).is_multiple_of(10)
        };
        if !self.arrows.iter().any(due) {
            for arrow in &mut self.arrows {
                arrow.age = arrow.age.saturating_add(1);
            }
            return Ok(Vec::new());
        }
        let targets = players.arrow_targets()?;
        let things = std::mem::take(&mut self.things);
        let mut packets = Packets::new();
        let mut grid = HashMap::<(i32, i32), Vec<&PlayerSnapshot>>::new();
        let cell = |v: f64| (v / radius.max(16.)).floor() as i32;
        for player in observers {
            let [x, _, z] = player.position.xyz;
            grid.entry((cell(x), cell(z))).or_default().push(player);
        }
        let mut remaining = Vec::with_capacity(self.arrows.len());
        for mut arrow in std::mem::take(&mut self.arrows) {
            if arrow.rocket.is_some() && !arrow.prepare_firework(players)? {
                arrow.announce(entity_packets::remove_entities(&[arrow.id]), &mut packets);
                continue;
            }
            if !due(&arrow) {
                arrow.age = arrow.age.saturating_add(1);
                remaining.push(arrow);
                continue;
            }
            let start = arrow.position;
            let end = std::array::from_fn(|i| start[i] + arrow.velocity[i]);
            let mut visible = HashSet::new();
            let mut hits = vec![];
            let allow_hit = !matches!(arrow.source, Source::Player { pvp: false, .. });
            for x in cell(start[0] - radius)..=cell(start[0] + radius) {
                for z in cell(start[2] - radius)..=cell(start[2] + radius) {
                    for player in grid.get(&(x, z)).into_iter().flatten() {
                        let pos = player.position.xyz;
                        if (pos[0] - start[0]).abs() > radius || (pos[2] - start[2]).abs() > radius
                        {
                            continue;
                        }
                        visible.insert((player.uuid, player.id));
                        if arrow.stuck.is_some()
                            && arrow.age >= 7
                            && arrow.recovery.is_some()
                            && arrow.collector.is_none()
                            && targets.contains_key(&player.id)
                            && Recovery::touches(pos, start)
                        {
                            arrow.collector = Some((player.uuid, player.id));
                        }
                        if allow_hit
                            && arrow.stuck.is_none()
                            && player.id != arrow.owner
                            && !arrow.hit.contains(&player.id)
                            && let Some(&size) = targets.get(&player.id)
                            && let Some(t) = body_hit(start, end, pos, size)
                            && !arrow.spares(players, player.id)
                        {
                            hits.push((t, player.id, true));
                        }
                    }
                }
            }
            if !visible.is_subset(&arrow.viewers) {
                let spawn = arrow.spawn(data)?;
                for viewer in visible.difference(&arrow.viewers) {
                    packets
                        .entry(*viewer)
                        .or_default()
                        .extend(spawn.iter().cloned());
                }
            }
            if !arrow.viewers.is_subset(&visible) {
                let remove = Bytes::from(entity_packets::remove_entities(&[arrow.id]));
                for viewer in arrow.viewers.difference(&visible) {
                    packets.entry(*viewer).or_default().push(remove.clone());
                }
            }
            arrow.viewers = visible;
            if arrow.step(
                view,
                players,
                &things,
                hits,
                &mut self.engine,
                changes,
                &mut packets,
                &mut self.tasks,
            )? {
                remaining.push(arrow);
            } else {
                arrow.announce(entity_packets::remove_entities(&[arrow.id]), &mut packets);
            }
        }
        self.arrows = remaining;
        Ok(packets
            .into_iter()
            .map(|((uuid, id), batch)| (uuid, id, batch.into()))
            .collect())
    }
}

fn angles([x, y, z]: Point) -> [f32; 2] {
    [
        x.atan2(z).to_degrees() as f32,
        y.atan2(x.hypot(z)).to_degrees() as f32,
    ]
}

/// Every mob on the way, the dragon by its parts.
fn mobs_hit(
    engine: &EntityWorld,
    start: Point,
    end: Point,
    reach: f64,
    spared: impl Fn(i32) -> bool,
    hits: &mut Vec<(f64, i32, bool)>,
) -> Result<()> {
    for mob in engine.nearby(start, reach)? {
        if mob.alive()
            && mob.kind != MobKind::EnderDragon
            && !spared(mob.id)
            && let Some(t) = body_hit(start, end, mob.position, mob.dimensions())
        {
            hits.push((t, mob.id, false));
        }
    }
    for dragon in engine.dragons() {
        if !dragon.alive() || spared(dragon.id) {
            continue;
        }
        for (part, feet, size) in engine.parts(dragon.id).into_iter().flatten() {
            if !spared(part)
                && let Some(t) = body_hit(start, end, feet, size)
            {
                hits.push((t, part, false));
            }
        }
    }
    Ok(())
}

/// The mob that this number belongs to. The next hit meets the right part.
fn aimed(engine: &mut EntityWorld, id: i32) -> i32 {
    match engine.dragon_of(id) {
        Some(dragon) => {
            engine.aim_at(dragon, id);
            dragon
        }
        None => id,
    }
}

fn body_hit(start: Point, end: Point, feet: Point, [width, height]: [f64; 2]) -> Option<f64> {
    let half = width / 2. + 0.25;
    segment(
        start,
        end,
        Aabb {
            min: [feet[0] - half, feet[1] - 0.25, feet[2] - half],
            max: [feet[0] + half, feet[1] + height + 0.25, feet[2] + half],
        },
    )
}

fn first_block(view: &ChunkView, start: Point, end: Point) -> Option<(f64, Position)> {
    // Clip the whole segment, including thin shapes and overhanging fences.
    let range = |axis: usize| {
        (start[axis].min(end[axis]).floor() as i32)..=(start[axis].max(end[axis]).floor() as i32)
    };
    let mut best = None;
    for x in range(0) {
        for z in range(2) {
            for y in (*range(1).start() - 1)..=*range(1).end() {
                let cell = Position::new(x, y, z);
                let mut consider = |bounds| {
                    if let Some(t) = segment(start, end, bounds)
                        && best.is_none_or(|(old, _)| t < old)
                    {
                        best = Some((t, cell));
                    }
                };
                match view.block_collision(x, y, z) {
                    BlockCollision::Empty => {}
                    BlockCollision::Static(shapes) => {
                        for shape in shapes {
                            consider(shape.translated(cell));
                        }
                    }
                    _ => consider(
                        Aabb {
                            min: [0.; 3],
                            max: [1.; 3],
                        }
                        .translated(cell),
                    ),
                }
            }
        }
    }
    best
}

fn segment(start: Point, end: Point, bounds: Aabb) -> Option<f64> {
    let (mut low, mut high) = (0.0_f64, 1.0_f64);
    for axis in 0..3 {
        let delta = end[axis] - start[axis];
        if delta.abs() < 1e-10 {
            if start[axis] < bounds.min[axis] || start[axis] > bounds.max[axis] {
                return None;
            }
        } else {
            let a = (bounds.min[axis] - start[axis]) / delta;
            let b = (bounds.max[axis] - start[axis]) / delta;
            low = low.max(a.min(b));
            high = high.min(a.max(b));
            if low > high {
                return None;
            }
        }
    }
    Some(low)
}
