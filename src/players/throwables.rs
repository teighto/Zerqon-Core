//! Thrown items share a collision path, viewer index and session checks.
//! from moving a new connection, a respawned player or a different dimension.
mod eyes;
mod impacts;
mod orbs;
mod scatter;
use super::*;
use impacts::Impact;
pub(crate) use impacts::{event as level_event, global_event};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Kind {
    Pearl,
    Experience,
    Egg,
    Snowball,
    Splash,
    Lingering,
    Wind,
    /// An eye of ender, which looks for a stronghold.
    Eye,
}

impl Kind {
    pub(crate) fn from_key(key: &str) -> Option<Self> {
        Some(match key {
            "minecraft:ender_pearl" => Self::Pearl,
            "minecraft:experience_bottle" => Self::Experience,
            "minecraft:egg" | "minecraft:brown_egg" | "minecraft:blue_egg" => Self::Egg,
            "minecraft:snowball" => Self::Snowball,
            "minecraft:splash_potion" => Self::Splash,
            "minecraft:lingering_potion" => Self::Lingering,
            "minecraft:wind_charge" => Self::Wind,
            "minecraft:ender_eye" => Self::Eye,
            _ => return None,
        })
    }
    pub(crate) fn cooldown(self) -> (usize, u64) {
        match self {
            Self::Pearl => (0, 20),
            Self::Wind => (1, 10),
            _ => (2, 0),
        }
    }
    fn entity(self) -> &'static str {
        match self {
            Self::Pearl => "minecraft:ender_pearl",
            Self::Experience => "minecraft:experience_bottle",
            Self::Egg => "minecraft:egg",
            Self::Snowball => "minecraft:snowball",
            Self::Wind => "minecraft:wind_charge",
            Self::Splash => "minecraft:splash_potion",
            Self::Lingering => "minecraft:lingering_potion",
            Self::Eye => "minecraft:eye_of_ender",
        }
    }
    fn sound(self) -> &'static str {
        match self {
            Self::Pearl => "minecraft:entity.ender_pearl.throw",
            Self::Experience => "minecraft:entity.experience_bottle.throw",
            Self::Egg => "minecraft:entity.egg.throw",
            Self::Snowball => "minecraft:entity.snowball.throw",
            Self::Wind => "minecraft:entity.wind_charge.throw",
            Self::Splash => "minecraft:entity.splash_potion.throw",
            Self::Lingering => "minecraft:entity.lingering_potion.throw",
            Self::Eye => "minecraft:entity.ender_eye.launch",
        }
    }
}
use crate::{Result, player_inventory::InventoryHandle, runtime::State};
use std::collections::{HashMap, HashSet};
use zerqon_blocks::{Aabb, StateId};
use zerqon_inventory::{Hand, ItemStack};
use zerqon_protocol::codec::{put_string, put_varint};

type Point = [f64; 3];
type Session = (Uuid, i32);
/// What a dispenser throws belongs to no one.
const NOBODY: Session = (Uuid::nil(), 0);
/// A mob threw it, so the rules between players do not matter.
const MOB: Session = (Uuid::from_u128(1), 0);
type Cell = (Dimension, i32, i32);
type Nearby = HashMap<Cell, Vec<(Session, Point)>>;

fn around(
    grid: &Nearby,
    dimension: Dimension,
    at: Point,
    width: f64,
) -> impl Iterator<Item = (Session, Point)> + '_ {
    let cx = (at[0] / width).floor() as i32;
    let cz = (at[2] / width).floor() as i32;
    (cx - 1..=cx + 1).flat_map(move |x| {
        (cz - 1..=cz + 1)
            .flat_map(move |z| grid.get(&(dimension, x, z)).into_iter().flatten().copied())
    })
}
fn distance2(a: Point, b: Point) -> f64 {
    (0..3).map(|i| (a[i] - b[i]).powi(2)).sum()
}

#[derive(Clone)]
pub(crate) struct Source {
    pub revision: u64,
    dimension: Dimension,
    eye: Point,
}

impl Players {
    pub(crate) fn throw_source(
        &self,
        uuid: Uuid,
        id: i32,
    ) -> std::result::Result<Option<Source>, PlayerError> {
        let inner = self.inner.lock().map_err(|_| PlayerError::Unavailable)?;
        Ok(inner.get(&uuid).and_then(|p| {
            let (_, eye, _) = p.combat_pose(id)?;
            p.travel.is_none().then_some(Source {
                revision: p.spawn_revision,
                dimension: p.dimension,
                eye,
            })
        }))
    }
}

#[derive(Clone)]
struct Flight {
    object: Kind,
    item: ItemStack,
    owner: Session,
    origin: Source,
    id: i32,
    kind: i32,
    uuid: Uuid,
    position: Point,
    velocity: Point,
    viewers: HashSet<Session>,
    age: u16,
    /// Where an eye of ender flies to.
    target: Point,
    /// The block that stopped it.
    struck: Option<[i32; 3]>,
}

pub(crate) struct Throwables {
    ids: Arc<EntityIds>,
    active: Mutex<Vec<Flight>>,
    orbs: orbs::Orbs,
    clouds: impacts::Clouds,
}

impl Throwables {
    pub fn new(ids: Arc<EntityIds>) -> Self {
        Self {
            ids,
            active: Mutex::default(),
            orbs: Default::default(),
            clouds: Default::default(),
        }
    }

    pub(crate) fn drop_experience(
        &self,
        dimension: Dimension,
        position: Point,
        amount: u32,
    ) -> Result<()> {
        self.orbs.spawn(&self.ids, dimension, position, amount)
    }

    /// Something thrown by a block. It has no owner to protect or follow.
    pub(crate) fn dispense(
        &self,
        state: &State,
        object: Kind,
        item: ItemStack,
        dimension: Dimension,
        [position, velocity]: [Point; 2],
        by_mob: bool,
    ) -> Result<()> {
        let kind = state
            .data
            .as_ref()
            .and_then(|data| data.entity_type(object.entity()))
            .ok_or("unknown projectile type")?;
        self.active
            .lock()
            .map_err(|_| "projectile queue poisoned")?
            .push(Flight {
                object,
                item,
                owner: if by_mob { MOB } else { NOBODY },
                origin: Source {
                    revision: 0,
                    dimension,
                    eye: position,
                },
                kind,
                id: self.ids.next()?,
                uuid: Uuid::new_v4(),
                position,
                velocity,
                age: 0,
                viewers: HashSet::new(),
                struck: None,
                target: position,
            });
        Ok(())
    }

    pub async fn launch(
        &self,
        state: &State,
        inventory: &InventoryHandle,
        owner: Session,
        hand: Hand,
        stack: ItemStack,
        angles: [f32; 2],
    ) -> Result<bool> {
        let Some(origin) = state.players.throw_source(owner.0, owner.1)? else {
            return Ok(false);
        };
        let Some(object) = Kind::from_key(&inventory.item_key(&stack)?) else {
            return Ok(false);
        };
        let Some(kind) = state
            .data
            .as_ref()
            .and_then(|d| d.entity_type(object.entity()))
        else {
            return Ok(false);
        };
        let [yaw, pitch] = angles.map(|a| f64::from(a).to_radians());
        let (speed, lift) = match object {
            Kind::Experience => (0.7, 20.0_f64),
            Kind::Lingering | Kind::Splash => (0.5, 20.0),
            _ => (1.5, 0.0),
        };
        let mut velocity = [
            -yaw.sin() * pitch.cos(),
            -(pitch - lift.to_radians()).sin(),
            yaw.cos() * pitch.cos(),
        ];
        let length = velocity
            .iter()
            .map(|n| n * n)
            .sum::<f64>()
            .sqrt()
            .max(0.001);
        for v in &mut velocity {
            *v *= speed / length;
        }
        let mut position = origin.eye;
        position[1] -= 0.1;
        let mut target = position;
        if object == Kind::Eye {
            // It starts in the middle of the body.
            position[1] -= 0.62;
            velocity = [0.0; 3];
            let Some(found) = state.eye_target(origin.dimension, position).await? else {
                return Ok(false);
            };
            target = eyes::signal(position, found);
        }
        let id = self.ids.next()?;
        let item = stack.with_count(1)?;
        if !inventory
            .consume_throwable(hand, stack, origin.revision)
            .await?
        {
            return Ok(false);
        }
        let mut pending = self
            .active
            .lock()
            .map_err(|_| "projectile queue poisoned")?;
        pending.push(Flight {
            object,
            item,
            owner,
            origin,
            kind,
            id,
            uuid: Uuid::new_v4(),
            position,
            velocity,
            age: 0,
            viewers: HashSet::new(),
            struck: None,
            target,
        });
        drop(pending);
        let (_, delay) = object.cooldown();
        if delay == 0 {
            return Ok(true);
        }
        let mut cooldown = vec![22];
        put_string(object.entity(), &mut cooldown);
        put_varint(delay as i32, &mut cooldown);
        state
            .players
            .dispatch_batches(vec![(owner.0, owner.1, vec![Bytes::from(cooldown)])])?;
        Ok(true)
    }

    pub async fn tick(&self, state: &State) -> Result<()> {
        let gameplay = state.gameplay.read().await;
        let mut hits = Vec::new();
        let mut current = {
            let mut active = self.active.lock().map_err(|_| "pearl queue poisoned")?;
            if active.is_empty() && self.orbs.empty()? && self.clouds.empty()? {
                return Ok(());
            }
            std::mem::take(&mut *active)
        };
        let width = state.players.radius.max(16.);
        let mut grid = Nearby::new();
        {
            let inner = state
                .players
                .inner
                .lock()
                .map_err(|_| PlayerError::Unavailable)?;
            for (&uuid, p) in inner
                .iter()
                .filter(|(_, p)| p.active && p.health > 0.0 && p.travel.is_none())
            {
                let [x, _, z] = p.position.xyz;
                grid.entry((
                    p.dimension,
                    (x / width).floor() as i32,
                    (z / width).floor() as i32,
                ))
                .or_default()
                .push(((uuid, p.id), p.position.xyz));
            }
        }
        let mut kept = Vec::new();
        for mut pearl in current.drain(..) {
            match pearl.step(state, &grid, width, &mut hits) {
                Ok(true) => kept.push(pearl),
                result => {
                    if let Err(error) = result {
                        tracing::debug!(%error,"Discarding interrupted projectile");
                    }
                    pearl.remove(state)?;
                }
            }
        }
        self.active
            .lock()
            .map_err(|_| "pearl queue poisoned")?
            .extend(kept);
        let mut actions = Vec::new();
        for hit in hits {
            hit.resolve(self, state, &grid, width, &mut actions)?;
        }
        self.clouds.tick(state, &grid, width)?;
        drop(gameplay);
        for action in actions {
            if let Err(error) = action.run(state).await {
                tracing::debug!(%error,"Projectile effect could not be applied");
            }
        }
        self.orbs.tick(state, &grid, width).await
    }
}

fn inside(p: Point, a: Aabb) -> bool {
    (0..3).all(|i| p[i] >= a.min[i] && p[i] < a.max[i])
}

struct Terrain<'a> {
    columns: zerqon_world::ChunkIndex,
    blocks: &'a zerqon_blocks::Catalog,
    dimension: Dimension,
}
impl Terrain<'_> {
    fn state(&self, [x, y, z]: [i32; 3]) -> Option<StateId> {
        let chunk = self.columns.get(&(x.div_euclid(16), z.div_euclid(16)))?;
        chunk
            .get_block(x.rem_euclid(16) as u8, y, z.rem_euclid(16) as u8)
            .map(StateId)
    }
    fn clear(&self, area: Aabb) -> bool {
        let [x0, y0, z0] = area.min.map(|n| n.floor() as i32);
        let [x1, y1, z1] = area.max.map(|n| n.floor() as i32);
        for x in x0..=x1 {
            for z in z0..=z1 {
                for y in y0 - 1..=y1 {
                    if !self.dimension.contains_y(y) {
                        continue;
                    }
                    let Some(id) = self.state([x, y, z]) else {
                        return false;
                    };
                    let Ok(block) = self.blocks.state(id) else {
                        return false;
                    };
                    if block.is_air() || matches!(block.key(), "minecraft:water" | "minecraft:lava")
                    {
                        continue;
                    }
                    let offset = zerqon_blocks::Position::new(x, y, z);
                    match block.collision() {
                        Ok(boxes) => {
                            if boxes.iter().any(|b| b.translated(offset).intersects(area)) {
                                return false;
                            }
                        }
                        Err(_) => {
                            if area.min[1] < f64::from(y + 1) {
                                return false;
                            }
                        }
                    }
                }
            }
        }
        true
    }
    fn landing(&self, at: Point, direction: Point) -> Option<Point> {
        let speed = direction
            .iter()
            .map(|d| d * d)
            .sum::<f64>()
            .sqrt()
            .max(0.001);
        // Back out along the incoming path instead of placing feet inside a wall.
        (0..=36).find_map(|i| {
            let p: Point =
                std::array::from_fn(|axis| at[axis] - direction[axis] / speed * f64::from(i) / 16.);
            let [x, y, z] = p;
            let area = Aabb {
                min: [x - 0.3, y, z - 0.3],
                max: [x + 0.3, y + 1.8, z + 0.3],
            };
            self.clear(area).then_some(p)
        })
    }
}

impl Flight {
    fn remove(&self, state: &State) -> Result<()> {
        let packet = Bytes::from(entity_packets::remove_entities(&[self.id]));
        state.players.dispatch_batches_in(
            Some(self.origin.dimension),
            self.viewers
                .iter()
                .map(|&(u, i)| (u, i, vec![packet.clone()]))
                .collect(),
        )?;
        Ok(())
    }

    fn step(
        &mut self,
        state: &State,
        grid: &Nearby,
        width: f64,
        hits: &mut Vec<Impact>,
    ) -> Result<bool> {
        let (uuid, owner) = self.owner;
        let dimension = self.origin.dimension;
        if self.age >= 200
            || (!matches!(self.owner, NOBODY | MOB)
                && self.object != Kind::Eye
                && !state.players.throw_source(uuid, owner)?.is_some_and(|s| {
                    s.revision == self.origin.revision && s.dimension == dimension
                }))
        {
            return Ok(false);
        }
        let world = state.world_in(dimension).ok_or("pearl world unavailable")?;
        let terrain = Terrain {
            columns: world.chunk_index()?,
            blocks: state.blocks.as_deref().ok_or("no blocks")?,
            dimension,
        };
        let [x, _, z] = self.position;
        let (cx, cz) = ((x / width).floor() as i32, (z / width).floor() as i32);
        let mut next = HashSet::new();
        let mut bodies = match state.mobs_in(dimension) {
            Some(mobs) => mobs.blockers_near(self.position)?,
            None => Vec::new(),
        };
        for a in cx - 1..=cx + 1 {
            for b in cz - 1..=cz + 1 {
                if let Some(viewers) = grid.get(&(dimension, a, b)) {
                    for &(key, [px, py, pz]) in viewers {
                        if (px - x).abs() <= state.players.radius
                            && (pz - z).abs() <= state.players.radius
                        {
                            next.insert(key);
                        }
                        if key != self.owner && (px - x).abs() < 4. && (pz - z).abs() < 4. {
                            bodies.push(Aabb {
                                min: [px - 0.3, py, pz - 0.3],
                                max: [px + 0.3, py + 1.8, pz + 0.3],
                            });
                        }
                    }
                }
            }
        }
        let mut packets = Vec::new();
        if !self.viewers.is_subset(&next) {
            let remove = Bytes::from(entity_packets::remove_entities(&[self.id]));
            packets.extend(
                self.viewers
                    .difference(&next)
                    .map(|&(u, id)| (u, id, vec![remove.clone()])),
            );
        }
        if !next.is_subset(&self.viewers) {
            let mut spawn = vec![Bytes::from(entity_packets::add_projectile(
                self.id,
                self.uuid,
                self.kind,
                self.position,
                self.velocity,
                owner,
            )?)];
            if self.object != Kind::Wind
                && let Some(items) = state.items.as_deref()
            {
                spawn.push(
                    entity_packets::item_metadata(self.id, &Some(self.item.clone()), items)?.into(),
                );
            }
            if self.age == 0
                && let Some(sound) = entity_packets::sound_entity(
                    self.object.sound(),
                    7,
                    owner,
                    0.5,
                    0.4,
                    i64::from(self.id),
                )
            {
                spawn.push(sound.into());
            }
            packets.extend(
                next.difference(&self.viewers)
                    .map(|&(u, id)| (u, id, spawn.clone())),
            );
        }
        self.viewers = next;
        state
            .players
            .dispatch_batches_in(Some(dimension), packets)?;
        self.age += 1;
        if self.object == Kind::Eye {
            return self.seek(state, hits);
        }
        let start = self.position;
        let steps = (self.velocity.iter().map(|d| d.abs()).fold(0., f64::max) * 32.)
            .ceil()
            .max(1.) as u32;
        for i in 1..=steps {
            let p: Point = std::array::from_fn(|k| {
                start[k] + self.velocity[k] * f64::from(i) / f64::from(steps)
            });
            let cell = p.map(|a| a.floor() as i32);
            if !crate::world_view::valid_position(Position {
                xyz: p,
                ..Default::default()
            }) || cell[1] < dimension.min_y() - 32
            {
                return Ok(false);
            }
            if dimension.contains_y(cell[1]) && terrain.state(cell).is_none() {
                return Ok(false);
            }
            if self.object == Kind::Pearl
                && terrain
                    .state(cell)
                    .and_then(|id| terrain.blocks.state(id).ok())
                    .is_some_and(|block| block.key() == "minecraft:end_gateway")
            {
                self.position = p;
                hits.push(Impact::new(self));
                return Ok(false);
            }
            let point = Aabb {
                min: p.map(|a| a - 0.00001),
                max: p.map(|a| a + 0.00001),
            };
            let blocked = !terrain.clear(point);
            if blocked {
                self.struck = Some(cell);
            }
            if blocked || bodies.iter().any(|&a| inside(p, a)) {
                if self.object == Kind::Pearl {
                    if let Some(target) = terrain.landing(self.position, self.velocity) {
                        self.land(state, target)?;
                    }
                } else {
                    if matches!(self.object, Kind::Egg | Kind::Snowball) {
                        let event = Bytes::from(entity_packets::entity_event(self.id, 3));
                        state.players.dispatch_batches_in(
                            Some(dimension),
                            self.viewers
                                .iter()
                                .map(|&(u, i)| (u, i, vec![event.clone()]))
                                .collect(),
                        )?;
                    }
                    hits.push(Impact::new(self));
                }
                return Ok(false);
            }
            self.position = p;
        }
        let drag = if terrain
            .state(self.position.map(|p| p.floor() as i32))
            .and_then(|id| terrain.blocks.state(id).ok())
            .is_some_and(|s| s.key() == "minecraft:water")
        {
            0.8
        } else {
            0.99
        };
        if self.object != Kind::Wind {
            self.velocity = self.velocity.map(|d| d * drag);
            self.velocity[1] -= if matches!(
                self.object,
                Kind::Experience | Kind::Splash | Kind::Lingering
            ) {
                0.05
            } else {
                0.03
            };
        }
        Ok(true)
    }

    fn land(&self, state: &State, xyz: Point) -> Result<()> {
        let (uuid, id) = self.owner;
        let name = {
            let mut inner = state
                .players
                .inner
                .lock()
                .map_err(|_| PlayerError::Unavailable)?;
            let Some(p) = inner.get_mut(&uuid).filter(|p| {
                p.id == id
                    && p.active
                    && p.health > 0.
                    && p.dimension == self.origin.dimension
                    && p.spawn_revision == self.origin.revision
                    && p.travel.is_none()
                    && p.sleep.is_none()
            }) else {
                return Ok(());
            };
            p.position.xyz = xyz;
            p.position.on_ground = false;
            p.falling = false;
            p.wake.send_replace(Some(p.position));
            state.players.tracking_dirty.store(true, Ordering::Relaxed);
            p.identity.name.clone()
        };
        if let Some(sound) = entity_packets::sound_entity(
            "minecraft:entity.player.teleport",
            7,
            id,
            1.,
            1.,
            i64::from(self.id),
        ) {
            let packet = Bytes::from(sound);
            state.players.dispatch_batches_in(
                Some(self.origin.dimension),
                self.viewers
                    .iter()
                    .map(|&(u, i)| (u, i, vec![packet.clone()]))
                    .collect(),
            )?;
        }
        let death = format!("{name} hit the ground too hard");
        if state
            .players
            .damage(uuid, 5., &death, "minecraft:ender_pearl", false)?
        {
            state.players.announce_death(&death)?;
        }
        Ok(())
    }
}
