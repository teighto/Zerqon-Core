use super::*;
use crate::game_mode::GameMode;
use zerqon_blocks::Direction;
use zerqon_inventory::{Fireworks, Hand, ItemStack, UseOnRequest};

pub(super) struct Flight {
    metadata: Bytes,
    lifetime: u16,
    rider: Option<u64>,
}

impl Flight {
    pub(super) fn new(
        inventory: &InventoryHandle,
        id: i32,
        data: &Fireworks,
        rider: Option<(i32, u64)>,
        angled: bool,
    ) -> Result<Self> {
        let mut metadata = inventory.rocket_metadata(id, data)?;
        metadata.pop(); // Append the remaining 26.3 FireworkRocketEntity fields.
        if let Some((entity, _)) = rider {
            metadata.extend_from_slice(&[9, 19]);
            put_varint(entity + 1, &mut metadata);
        }
        metadata.extend_from_slice(&[10, 8, u8::from(angled), 255]);
        let random = Uuid::new_v4().as_u128();
        let lifetime = 10 * (1 + u16::from(data.flight_duration))
            + (random % 6) as u16
            + ((random >> 32) % 7) as u16;
        Ok(Self {
            metadata: metadata.into(),
            lifetime,
            rider: rider.map(|(_, revision)| revision),
        })
    }

    pub(super) fn spawn(&self, shot: &Arrow, data: &GameData) -> Result<Vec<Bytes>> {
        let kind = data
            .entity_type("minecraft:firework_rocket")
            .ok_or("missing firework entity")?;
        let spawn = entity_packets::add_projectile(
            shot.id,
            shot.uuid,
            kind,
            shot.position,
            shot.velocity,
            shot.owner,
        )?;
        let mut packets = vec![Bytes::from(spawn), self.metadata.clone()];
        if shot.age == 0
            && let Some(sound) = entity_packets::sound_entity(
                "minecraft:entity.firework_rocket.launch",
                8,
                shot.id,
                3.,
                1.,
                shot.uuid.as_u128() as i64,
            )
        {
            packets.push(sound.into());
        }
        Ok(packets)
    }
}

impl Mobs {
    pub(crate) async fn launch_firework(
        &self,
        owner: Observer,
        inventory: &InventoryHandle,
        hand: Hand,
        stack: ItemStack,
        request: Option<UseOnRequest>,
        pvp: bool,
    ) -> Result<bool> {
        let _serial = self.serial.lock().await;
        if self
            .live
            .lock()
            .map_err(|_| "mob lock poisoned")?
            .arrows
            .len()
            >= MAX_ARROWS
        {
            return Err("Too many projectiles".into());
        }
        let Some(source) = self.players.archer(owner)? else {
            return Ok(false);
        };
        if source.dimension != self.world.dimension
            || inventory.item_key(&stack)? != "minecraft:firework_rocket"
        {
            return Ok(false);
        }
        let position = if source.gliding {
            source.eye
        } else if let Some(hit) = request {
            let b = hit.block;
            if hit.world_border_hit
                || !source.dimension.contains_y(b.y)
                || !hit
                    .hit
                    .iter()
                    .all(|n| n.is_finite() && (-0.0001..=1.0001).contains(n))
            {
                return Ok(false);
            }
            let chunks = self.world.nearby_chunks(source.eye[0], source.eye[2])?;
            let view = ChunkView::new(chunks, Arc::clone(&self.blocks));
            let Some(state) = view
                .chunks
                .get(&(b.x.div_euclid(16), b.z.div_euclid(16)))
                .and_then(|chunk| {
                    chunk.get_block(b.x.rem_euclid(16) as u8, b.y, b.z.rem_euclid(16) as u8)
                })
            else {
                return Ok(false);
            };
            let block = self.blocks.state(zerqon_blocks::StateId(state))?;
            if block.is_air()
                || (block.interactive() && !self.players.is_sneaking(owner.0, owner.1)?)
            {
                return Ok(false);
            }
            let pos = Position::new(b.x, b.y, b.z);
            let face = Direction::from_id(hit.face as u8).ok_or("invalid rocket face")?;
            let next = pos.relative(face).ok_or("invalid rocket position")?;
            let offset = [next.x - b.x, next.y - b.y, next.z - b.z];
            let at: Point =
                std::array::from_fn(|i| f64::from([b.x, b.y, b.z][i]) + f64::from(hit.hit[i]));
            let reach = if source.mode == GameMode::Creative {
                5.
            } else {
                4.5
            };
            let target = std::array::from_fn(|i| at[i] + f64::from(offset[i]) * 0.001);
            if !zerqon_entities::can_reach_box(source.eye, target, 0.001, 0.001, reach, &view) {
                return Ok(false);
            }
            std::array::from_fn(|i| at[i] + f64::from(offset[i]) * 0.15)
        } else {
            return Ok(false);
        };
        let id = self.ids.next()?;
        let data = crate::player_inventory::ranged::firework_data(&stack);
        let flight = Flight::new(
            inventory,
            id,
            &data,
            source.gliding.then_some((owner.1, source.revision)),
            false,
        )?;
        let shot = Arrow {
            id,
            uuid: Uuid::new_v4(),
            owner: owner.1,
            source: Source::Player {
                uuid: owner.0,
                name: source.name.clone(),
                pvp,
            },
            position,
            velocity: if source.gliding {
                [0.; 3]
            } else {
                [
                    f64::from(noise() - noise()) * 0.002297,
                    0.05,
                    f64::from(noise() - noise()) * 0.002297,
                ]
            },
            age: 0,
            stuck: None,
            viewers: HashSet::new(),
            ammo: ArrowAmmo::Rocket(data),
            critical: false,
            crossbow: None,
            flame: false,
            punch: 0,
            pierce: 0,
            power: 0,
            looting: 0,
            hit: vec![],
            killed: vec![],
            recovery: None,
            collector: None,
            shell: None,
            rocket: Some(flight),
        };
        if !inventory.spend_rocket(hand, stack, source).await? {
            return Ok(false);
        }
        self.live
            .lock()
            .map_err(|_| "mob lock poisoned")?
            .arrows
            .push(shot);
        Ok(true)
    }
}

impl Arrow {
    pub(super) fn prepare_firework(&mut self, players: &WorldPlayers) -> Result<bool> {
        let Some(flight) = &self.rocket else {
            return Ok(true);
        };
        if let Some(revision) = flight.rider {
            let Source::Player { uuid, .. } = &self.source else {
                return Ok(false);
            };
            let Some(rider) = players.rocket_rider((*uuid, self.owner), revision)? else {
                return Ok(false);
            };
            self.position = rider.xyz;
            self.position[1] += 0.4;
            let [yaw, pitch] = [rider.yaw, rider.pitch].map(|v| f64::from(v).to_radians());
            let direction = [
                -yaw.sin() * pitch.cos(),
                -pitch.sin(),
                yaw.cos() * pitch.cos(),
            ];
            self.velocity = std::array::from_fn(|i| 0.5 * self.velocity[i] + 0.85 * direction[i]);
            // The attached rocket also predicts acceleration on the client.
            if self.age.is_multiple_of(5) {
                let motion = Bytes::from(entity_packets::entity_motion(self.owner, self.velocity)?);
                players.dispatch_batches(vec![(*uuid, self.owner, vec![motion])])?;
            }
        } else if self.crossbow.is_none() {
            for axis in [0, 2] {
                self.velocity[axis] = (self.velocity[axis] * 1.15).clamp(-4., 4.);
            }
            self.velocity[1] = (self.velocity[1] + 0.04).min(4.);
        }
        Ok(true)
    }

    pub(super) fn firework_step(
        &mut self,
        view: &ChunkView,
        players: &WorldPlayers,
        hits: Vec<(f64, i32, bool)>,
        engine: &mut EntityWorld,
        changes: &mut Vec<EntityChange>,
        packets: &mut Packets,
    ) -> Result<bool> {
        let Some(flight) = &self.rocket else {
            return Ok(false);
        };
        let ArrowAmmo::Rocket(data) = &self.ammo else {
            return Ok(false);
        };
        let attached = flight.rider.is_some();
        let mut explode = self.age > flight.lifetime;
        if !attached {
            if self.position[1] < -128.
                || self.position[1] > 2048.
                || self.position[0].abs() > 29_999_984.0
                || self.position[2].abs() > 29_999_984.0
            {
                return Ok(false);
            }
            let start = self.position;
            let end = std::array::from_fn(|i| start[i] + self.velocity[i]);
            let block = first_block(view, start, end);
            let mut travel = block.map_or(1., |(t, _)| t);
            if block.is_some() && !data.explosions.is_empty() {
                explode = true;
            }
            for (t, _, _) in hits {
                if t < travel {
                    travel = t;
                    explode = true;
                }
            }
            for mob in engine.nearby(start, 12.)? {
                if mob.alive()
                    && let Some(t) = body_hit(start, end, mob.position, mob.dimensions())
                    && t < travel
                {
                    travel = t;
                    explode = true;
                }
            }
            if travel < 1. {
                travel = (travel - 0.001).max(0.);
            }
            self.position = std::array::from_fn(|i| start[i] + self.velocity[i] * travel);
            if block.is_some() {
                self.velocity = [0.; 3];
            }
        }
        if explode || self.age.is_multiple_of(5) {
            let [yaw, pitch] = angles(self.velocity);
            self.announce(
                entity_packets::position_sync(self.id, self.position, yaw, pitch, false),
                packets,
            );
        }
        if !explode {
            return Ok(true);
        }
        // The native event plays the blast and renders the exact color, shape,
        // trail, fade and twinkle from the synchronized rocket item.
        self.announce(entity_packets::entity_event(self.id, 17), packets);
        if data.explosions.is_empty() {
            return Ok(false);
        }
        let radius_damage = 5. + 2. * data.explosions.len() as f32;
        let falloff = |pos: Point, height: f64| -> Option<f32> {
            let distance = (0..3)
                .map(|i| (pos[i] - self.position[i]).powi(2))
                .sum::<f64>()
                .sqrt();
            if distance >= 5.
                || ![0., 0.5].into_iter().any(|fraction| {
                    let mut sample = pos;
                    sample[1] += height * fraction;
                    first_block(view, self.position, sample).is_none()
                })
            {
                return None;
            }
            Some(radius_damage * (1. - distance / 5.).sqrt() as f32)
        };
        let targets: Vec<_> = engine
            .nearby(self.position, 5.)?
            .into_iter()
            .filter(|m| m.alive())
            .filter_map(|m| falloff(m.position, m.dimensions()[1]).map(|damage| (m.id, damage)))
            .collect();
        for (id, damage) in targets {
            changes.extend(engine.hurt(id, damage, DamageCause::Explosion)?.0);
        }
        let Source::Player { uuid, name, pvp } = &self.source else {
            return Ok(false);
        };
        for p in players.snapshots()? {
            if p.id != self.owner && (!*pvp || players.allies(*uuid, p.id)) {
                continue;
            }
            let damage = if attached && p.id == self.owner {
                radius_damage
            } else if let Some(amount) = falloff(p.position.xyz, 1.8) {
                amount
            } else {
                continue;
            };
            players.arrow_hit(
                p.id,
                ArrowHit {
                    shooter: (*uuid, self.owner),
                    name,
                    source: self.position,
                    velocity: self.velocity,
                    damage,
                    punch: 0,
                    piercing: false,
                    flame: false,
                    ammo: &self.ammo,
                },
            )?;
        }
        Ok(false)
    }
}
