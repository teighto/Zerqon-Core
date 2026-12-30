//! Ephemeral fishing hooks. A hook belongs to a single player life and hand.
//! Only reeling in changes durable state, through the inventory transaction.
use crate::{
    Result, entity_packets,
    player_inventory::{InventoryHandle, Rod},
    players::{Dimension, EntityIds, WorldPlayers},
    runtime::State,
};
use bytes::Bytes;
use std::{
    collections::{HashMap, HashSet},
    sync::{Arc, Mutex},
};
use uuid::Uuid;
use zerqon_blocks::{Catalog, StateId};
use zerqon_protocol::codec::put_varint;
use zerqon_world::Chunk;

type Viewer = (Uuid, i32, u64);

pub(crate) struct Owner {
    pub xyz: [f64; 3],
    pub dimension: Dimension,
    pub revision: u64,
    pub viewers: Vec<Viewer>,
}

pub(crate) struct Fishing {
    ids: Arc<EntityIds>,
    hooks: Mutex<HashMap<Uuid, Hook>>,
}

struct Hook {
    owner: i32,
    revision: u64,
    dimension: Dimension,
    rod: Rod,
    /// The level of the lure enchantment.
    lure: u8,
    id: i32,
    uuid: Uuid,
    kind: i32,
    position: [f64; 3],
    velocity: [f64; 3],
    phase: Phase,
    viewers: HashSet<Viewer>,
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Phase {
    Flying,
    Grounded(u16),
    Waiting(u16),
    Biting(u16),
}

fn random(limit: u16) -> u16 {
    (Uuid::new_v4().as_u128() % u128::from(limit)) as u16
}

fn cast([x, y, z]: [f64; 3], [yaw, pitch]: [f32; 2]) -> ([f64; 3], [f64; 3]) {
    let (sin, cos) = f64::from(yaw).to_radians().sin_cos();
    let slope = -f64::from(pitch.clamp(-90., 90.))
        .to_radians()
        .tan()
        .clamp(-5., 5.);
    let speed = 0.6 / slope.hypot(1.) + 0.5;
    (
        [x - sin * 0.3, y + 1.62, z + cos * 0.3],
        [-sin * speed, slope * speed, cos * speed],
    )
}

enum Contact {
    Air,
    Water(f64),
    Solid,
}

struct Terrain<'a> {
    blocks: &'a Catalog,
    chunks: Vec<Arc<Chunk>>,
}

impl<'a> Terrain<'a> {
    fn near(state: &'a State, hook: &Hook) -> Result<Self> {
        let world = state
            .world_in(hook.dimension)
            .ok_or("fishing world unavailable")?;
        Ok(Self {
            blocks: state.blocks.as_deref().ok_or("block catalog unavailable")?,
            chunks: world.nearby_chunks(hook.position[0], hook.position[2])?,
        })
    }

    /// Five blocks of still water or free air on each side, from below the
    /// hook up to two blocks above. Only there does treasure bite.
    fn open_water(&self, hook: [f64; 3]) -> bool {
        let [x, y, z] = hook.map(|v| v.floor() as i32);
        // Whether everything on a level is water, or everything is air.
        let level = |y: i32| -> Option<bool> {
            let mut all = None;
            for at in (-2..=2).flat_map(|dx| (-2..=2).map(move |dz| [x + dx, y, z + dz])) {
                let state = self.state(at)?;
                let water = if state.is_air() || state.key() == "minecraft:lily_pad" {
                    false
                } else if state.key() == "minecraft:water" && state.property("level") == Some("0") {
                    true
                } else {
                    return None;
                };
                if *all.get_or_insert(water) != water {
                    return None;
                }
            }
            all
        };
        let mut below = None;
        for dy in -1..=2 {
            let Some(water) = level(y + dy) else {
                return false;
            };
            if (water && below == Some(false)) || (!water && below.is_none()) {
                return false;
            }
            below = Some(water);
        }
        true
    }

    fn state(&self, [x, y, z]: [i32; 3]) -> Option<zerqon_blocks::State<'a>> {
        let chunk = self
            .chunks
            .iter()
            .find(|c| c.x == x.div_euclid(16) && c.z == z.div_euclid(16))?;
        let id = chunk.get_block(x.rem_euclid(16) as u8, y, z.rem_euclid(16) as u8)?;
        self.blocks.state(StateId(id)).ok()
    }

    fn contact(&self, pos: [f64; 3]) -> Option<Contact> {
        let [_, y, _] = pos.map(|v| v.floor() as i32);
        let state = self.state(pos.map(|v| v.floor() as i32))?;
        if state.is_air() {
            return Some(Contact::Air);
        }
        let local = pos.map(|v| v - v.floor());
        if state.collision().map_or(true, |shapes| {
            shapes
                .iter()
                .any(|aabb| (0..3).all(|i| (aabb.min[i]..aabb.max[i]).contains(&local[i])))
        }) {
            return Some(Contact::Solid);
        }
        if state.has_fluid() && state.key() != "minecraft:lava" {
            let level = state
                .property("level")
                .and_then(|v| v.parse::<u8>().ok())
                .unwrap_or(0);
            let height = f64::from(8 - level % 8) / 9.;
            if local[1] <= height {
                return Some(Contact::Water(f64::from(y) + height));
            }
        }
        Some(Contact::Air)
    }
}

impl Hook {
    fn valid(&self, owner: &Owner, id: i32) -> bool {
        let distance_squared = self
            .position
            .iter()
            .zip(owner.xyz)
            .map(|(a, b)| (a - b).powi(2))
            .sum::<f64>();
        self.owner == id
            && self.revision == owner.revision
            && self.dimension == owner.dimension
            && distance_squared <= 32. * 32.
    }

    // Sample along the whole step so even a steep cast cannot skip over
    // shallow water or pass through a wall. Never load a distant chunk.
    fn advance(&mut self, terrain: &Terrain<'_>) -> bool {
        if self.phase == Phase::Flying {
            self.velocity[1] -= 0.03;
        }
        let steps = self
            .velocity
            .iter()
            .map(|v| (v.abs() * 8.).ceil() as u32)
            .max()
            .unwrap_or(0)
            .max(1);
        let delta = self.velocity.map(|v| v / f64::from(steps));
        for _ in 0..steps {
            for (p, step) in self.position.iter_mut().zip(delta) {
                *p += step;
            }
            match terrain.contact(self.position) {
                None => return false,
                Some(Contact::Air) => self.phase = Phase::Flying,
                Some(Contact::Solid) => {
                    self.velocity = [0.; 3];
                    self.phase = match self.phase {
                        Phase::Grounded(1) => return false,
                        Phase::Grounded(left) => Phase::Grounded(left - 1),
                        _ => Phase::Grounded(1200),
                    };
                    return true;
                }
                Some(Contact::Water(surface)) => {
                    self.velocity = [0.; 3];
                    self.phase = match self.phase {
                        Phase::Waiting(1) => Phase::Biting(20 + random(21)),
                        Phase::Waiting(left) => Phase::Waiting(left - 1),
                        Phase::Biting(left) if left > 1 => Phase::Biting(left - 1),
                        _ => {
                            // Lure takes five seconds off the wait for a fish,
                            // which then needs one to four to reach the hook.
                            let lure = 100 * u16::from(self.lure.min(5));
                            let wait = (100 + random(501)).saturating_sub(lure).max(1);
                            Phase::Waiting(wait + 20 + random(61))
                        }
                    };
                    let dip = if self.biting() { 0.35 } else { 0.04 };
                    self.position[1] = (surface - dip).max(self.position[1].floor() + 0.02);
                    return true;
                }
            }
        }
        self.velocity = self.velocity.map(|v| v * 0.92);
        true
    }

    fn biting(&self) -> bool {
        matches!(self.phase, Phase::Biting(_))
    }

    fn bite_metadata(&self) -> Bytes {
        let mut out = vec![101];
        put_varint(self.id, &mut out);
        out.extend_from_slice(&[9, 8, u8::from(self.biting()), 255]);
        out.into()
    }

    fn send(
        &self,
        state: &State,
        viewers: impl Iterator<Item = Viewer>,
        packets: &[Bytes],
    ) -> Result<()> {
        let recipients = viewers
            .map(|(uuid, id, _)| (uuid, id, packets.to_vec()))
            .collect();
        WorldPlayers::new(Arc::clone(&state.players), self.dimension)
            .dispatch_batches(recipients)?;
        Ok(())
    }

    fn sync_viewers(&mut self, state: &State, viewers: Vec<Viewer>, throwing: bool) -> Result<()> {
        let current: HashSet<_> = viewers.into_iter().collect();
        if current == self.viewers {
            return Ok(());
        }
        if !self.viewers.is_subset(&current) {
            self.send(
                state,
                self.viewers.difference(&current).copied(),
                &[entity_packets::remove_entities(&[self.id]).into()],
            )?;
        }
        if !current.is_subset(&self.viewers) {
            // The final AddEntity data field is the owner's entity id. The
            // vanilla client uses it to attach the fishing line to the hand.
            let mut packets = vec![
                entity_packets::add_projectile(
                    self.id,
                    self.uuid,
                    self.kind,
                    self.position,
                    self.velocity,
                    self.owner,
                )?
                .into(),
            ];
            if self.biting() {
                packets.push(self.bite_metadata());
            }
            if throwing {
                append_sound(
                    &mut packets,
                    "minecraft:entity.fishing_bobber.throw",
                    self.owner,
                );
            }
            self.send(state, current.difference(&self.viewers).copied(), &packets)?;
        }
        self.viewers = current;
        Ok(())
    }

    fn remove(&self, state: &State, retrieve: bool) -> Result<()> {
        let mut packets = Vec::new();
        if retrieve {
            append_sound(
                &mut packets,
                "minecraft:entity.fishing_bobber.retrieve",
                self.owner,
            );
        }
        packets.push(entity_packets::remove_entities(&[self.id]).into());
        self.send(state, self.viewers.iter().copied(), &packets)
    }

    fn tick(&mut self, state: &State, uuid: Uuid, tick: u64) -> Result<bool> {
        let refresh = tick.wrapping_add(self.id as u64).is_multiple_of(5);
        let Some(owner) = state.players.fishing_view(uuid, self.owner, refresh)? else {
            return Ok(false);
        };
        if !self.valid(&owner, self.owner) || !self.rod.still_held() {
            return Ok(false);
        }
        if refresh {
            self.sync_viewers(state, owner.viewers, false)?;
        }
        let biting = self.biting();
        let previous = self.position;
        if !self.advance(&Terrain::near(state, self)?) {
            return Ok(false);
        }
        if previous != self.position || biting != self.biting() {
            let mut packets = vec![
                entity_packets::position_sync(
                    self.id,
                    self.position,
                    0.,
                    0.,
                    matches!(self.phase, Phase::Grounded(_)),
                )
                .into(),
            ];
            if biting != self.biting() {
                packets.push(self.bite_metadata());
                if self.biting() {
                    append_sound(
                        &mut packets,
                        "minecraft:entity.fishing_bobber.splash",
                        self.id,
                    );
                }
            }
            self.send(state, self.viewers.iter().copied(), &packets)?;
        }
        Ok(true)
    }
}

fn append_sound(packets: &mut Vec<Bytes>, sound: &str, entity: i32) {
    if let Some(packet) =
        entity_packets::sound_entity(sound, 7, entity, 1., 1., Uuid::new_v4().as_u128() as i64)
    {
        packets.push(packet.into());
    }
}

impl Fishing {
    pub fn new(ids: Arc<EntityIds>) -> Self {
        Self {
            ids,
            hooks: Mutex::default(),
        }
    }

    pub fn tick(&self, state: &State, tick: u64) -> Result<()> {
        let mut hooks = self.hooks.lock().map_err(|_| "fishing lock poisoned")?;
        if hooks.is_empty() {
            return Ok(());
        }
        let mut result = Ok(());
        hooks.retain(|&uuid, hook| {
            match hook.tick(state, uuid, tick) {
                Ok(true) => return true,
                Ok(false) => {}
                Err(error) => result = Err(error),
            }
            if let Err(error) = hook.remove(state, false) {
                result = Err(error);
            }
            false
        });
        result
    }

    pub async fn use_rod(
        &self,
        state: &State,
        (uuid, id): (Uuid, i32),
        inventory: &InventoryHandle,
        rod: Rod,
        angles: [f32; 2],
    ) -> Result<()> {
        let items = state.items.as_deref().ok_or("item catalog unavailable")?;
        // Consume a hook before awaiting any I/O. A second use cannot collect
        // the same bite, even during a disconnect or a slow player save.
        let (hook, owner) = {
            let mut hooks = self.hooks.lock().map_err(|_| "fishing lock poisoned")?;
            let Some(owner) = state
                .players
                .fishing_view(uuid, id, !hooks.contains_key(&uuid))?
            else {
                return Ok(());
            };
            if let Some(previous) = hooks.remove(&uuid) {
                let retrieve = previous.valid(&owner, id) && previous.rod.same_as(&rod);
                previous.remove(state, retrieve)?;
                if !retrieve {
                    return Ok(());
                }
                (previous, owner)
            } else {
                let (position, velocity) = cast(owner.xyz, angles);
                let spell = |rod: &Rod, name| crate::loot::level(items, rod.stack(), name);
                let mut hook = Hook {
                    owner: id,
                    dimension: owner.dimension,
                    revision: owner.revision,
                    id: self.ids.next()?,
                    uuid: Uuid::new_v4(),
                    lure: spell(&rod, "minecraft:lure")? as u8,
                    rod,
                    kind: state
                        .data
                        .as_ref()
                        .and_then(|data| data.entity_type("minecraft:fishing_bobber"))
                        .ok_or("fishing bobber missing from entity registry")?,
                    position,
                    velocity,
                    viewers: HashSet::new(),
                    phase: Phase::Flying,
                };
                hook.sync_viewers(state, owner.viewers, true)?;
                hooks.insert(uuid, hook);
                return Ok(());
            }
        };
        let place = Terrain::near(state, &hook)?;
        let open_water = place.open_water(hook.position);
        let contact = place.contact(hook.position);
        let (bites, wear) = match (hook.phase, contact) {
            (Phase::Biting(_), Some(Contact::Water(_))) => (true, 1),
            (Phase::Grounded(_), Some(Contact::Solid)) => (false, 2),
            _ => return Ok(()),
        };
        let mut dice = crate::loot::Dice::random();
        let catch = if bites {
            let world = state
                .world_in(hook.dimension)
                .ok_or("fishing world unavailable")?;
            let [x, _, z] = hook.position.map(|v| v.floor() as i32);
            let luck = crate::loot::level(items, hook.rod.stack(), "minecraft:luck_of_the_sea")?;
            let cause = crate::loot::Cause {
                items,
                block: None,
                beside: &|_| None,
                tool: &None,
                explosion: None,
                by_entity: true,
                scene: crate::loot::Scene {
                    biome: state
                        .data
                        .as_deref()
                        .and_then(|data| data.biome_name(world.biome_at(x, z))),
                    open_water,
                    luck: f64::from(luck),
                    ..Default::default()
                },
            };
            crate::loot::roll("gameplay/fishing", &cause, &mut dice)?.pop()
        } else {
            None
        };
        let ([x, y, z], dimension) = (owner.xyz, hook.dimension);
        let (rod, caught) = (hook.rod.stack().clone(), catch.clone());
        inventory
            .reel_in(hook.rod, hook.revision, catch, wear)
            .await?;
        if bites {
            let caught = caught.into_iter().collect();
            let deed = crate::deeds::Deed::Fished { rod, caught };
            state.players.deeds.tell(uuid, deed);
            let amount = 1 + dice.below(6);
            state
                .throwables
                .drop_experience(dimension, [x, y + 0.5, z + 0.5], amount)?;
        }
        Ok(())
    }
}
