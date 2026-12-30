//! Minecarts and boats of one world. They share the lock and the table of
//! lying items, so that cargo moves between a hold, an inventory, a hopper and
//! the ground in one commit.
use super::*;
use crate::{
    players::riding::{Riding, SNEAK, push},
    runtime::rules::Rule,
    vehicles::{self, Body, Event, Ground, Kind, Rider, Steering, Vehicle},
};
use zerqon_blocks::Aabb;
use zerqon_entities::MobKind;
use zerqon_inventory::Slot;

/// How far away players see a vehicle, like lying items.
const SIGHT: f64 = 96.0;
/// Clients glide between two positions for this many ticks.
const STEP: u64 = 3;
/// The original lets nobody stay in the air for longer.
const HOVER: u8 = 80;
/// How often passengers are repeated for those who came later.
const REMIND: u64 = 40;
/// How far a player may look into a hold from.
pub(crate) const REACH: f64 = 8.0;

pub(super) struct Berth {
    id: i32,
    vehicle: Vehicle,
    revision: u64,
    dirty: bool,
    pub(super) cost: usize,
    riders: Vec<Rider>,
    /// Viewers have to hear about hurt, fuel or paddles.
    shaken: bool,
    /// Passengers got on or off.
    reseated: bool,
    /// Where the clients have it.
    told: ([f64; 3], f32),
    /// For how many ticks its driver has kept it in the air.
    hovering: u8,
}

#[derive(Default)]
pub(super) struct Fleet {
    berths: BTreeMap<DropKey, Berth>,
    visible: HashMap<(Uuid, i32), BTreeMap<DropKey, i32>>,
    /// Those who got off, to be put beside the vehicle once clients know.
    landings: Vec<(Rider, [f64; 3])>,
}

impl Fleet {
    pub(super) fn len(&self) -> usize {
        self.berths.len()
    }

    pub(super) fn bodies(&self) -> impl Iterator<Item = (i32, Aabb)> {
        let here = |berth: &&Berth| berth.vehicle.away.is_none();
        let berths = self.berths.values().filter(here);
        berths.map(|berth| (berth.id, berth.vehicle.bounds()))
    }

    fn by_id(&mut self, id: i32) -> Option<(DropKey, &mut Berth)> {
        let found = self.berths.iter_mut().find(|(_, berth)| berth.id == id);
        found.map(|(key, berth)| (*key, berth))
    }

    pub(super) fn load(&mut self, id: i32, key: DropKey, vehicle: Vehicle, stored: (u64, usize)) {
        let (revision, cost) = stored;
        self.berths
            .insert(key, Berth::new(id, vehicle, revision, cost));
    }
}

/// How much of the memory for items a record takes.
pub(super) fn cost(data: &zerqon_world::DropData) -> usize {
    data.data.len().saturating_mul(2).saturating_add(4096)
}

impl Live {
    /// Counts a vehicle as it is after this write.
    fn settle(&mut self, write: &DropWrite) {
        let new = write.replacement.as_ref().map_or(0, cost);
        if let Some(berth) = self.fleet.berths.get_mut(&write.key) {
            self.bytes = self.bytes.saturating_sub(berth.cost).saturating_add(new);
            berth.cost = new;
        }
    }
}

impl Berth {
    pub(super) fn new(id: i32, vehicle: Vehicle, revision: u64, cost: usize) -> Self {
        Self {
            id,
            told: (vehicle.position, vehicle.yaw),
            hovering: 0,
            vehicle,
            revision,
            dirty: false,
            cost,
            riders: Vec::new(),
            shaken: false,
            reseated: false,
        }
    }

    /// Whether a player decides where it goes.
    fn driver(&self) -> Option<i32> {
        match self.riders.first() {
            Some(Rider::Player { id, .. }) if self.vehicle.kind.boat() => Some(*id),
            _ => None,
        }
    }

    fn seat_of(&self, index: usize, mobs: &[Presence]) -> [f64; 3] {
        let (sunk, animal) = match self.riders[index] {
            Rider::Player { .. } => (0.6, false),
            Rider::Mob { id, .. } => mobs
                .iter()
                .find(|mob| mob.id == id)
                .map_or((0.0, false), |mob| {
                    (mob.sunk(self.vehicle.kind), mob.animal)
                }),
        };
        self.vehicle.seat(index, self.riders.len(), sunk, animal)
    }

    /// A place to stand beside the vehicle.
    fn way_out(
        &self,
        ground: &Ground,
        size: [f64; 2],
        yaw: f32,
        scratch: &mut Vec<Aabb>,
    ) -> [f64; 3] {
        let [x, y, z] = self.vehicle.position;
        let top = y + self.vehicle.kind.size()[1];
        let half = size[0].min(1.0) / 2.0;
        let mut stands = |at: [i32; 3], [x, z]: [f64; 2]| {
            let height = f64::from(at[1]) + ground.step_height(at)?;
            [size[1], 1.5_f64.min(size[1])]
                .into_iter()
                .find_map(|tall| {
                    let room = Aabb {
                        min: [x - half, height, z - half],
                        max: [x + half, height + tall, z + half],
                    };
                    ground.free(room, scratch).then_some([x, height, z])
                })
        };
        if self.vehicle.kind.boat() {
            let reach =
                (self.vehicle.kind.size()[0] * std::f64::consts::SQRT_2 + size[0] + 1e-5) / 2.0;
            let (sin, cos) = f64::from(yaw).to_radians().sin_cos();
            let far = sin.abs().max(cos.abs());
            let (x, z) = (x - sin / far * reach, z + cos / far * reach);
            let at = [x, top, z].map(|v| v.floor() as i32);
            let below = [at[0], at[1] - 1, at[2]];
            if ground.water(below).is_none()
                && let Some(place) = stands(at, [x, z]).or_else(|| stands(below, [x, z]))
            {
                return place;
            }
            return [self.vehicle.position[0], top, self.vehicle.position[2]];
        }
        let cell = [x, y, z].map(|v| v.floor() as i32);
        // The yaw of a cart points across the track.
        let turned = f64::from(self.vehicle.yaw) + if self.vehicle.flipped { 180.0 } else { 0.0 };
        let ahead = match (turned.rem_euclid(360.0) / 90.0).round() as i32 % 4 {
            0 => [-1, 0],
            1 => [0, -1],
            2 => [1, 0],
            _ => [0, 1],
        };
        let right = [-ahead[1], ahead[0]];
        let sum = |a: [i32; 2], b: [i32; 2]| [a[0] + b[0], a[1] + b[1]];
        let back = ahead.map(|step| -step);
        let left = right.map(|step| -step);
        let ways = [
            right,
            left,
            sum(back, right),
            sum(back, left),
            sum(ahead, right),
            sum(ahead, left),
            back,
            ahead,
        ];
        for up in [0, 1, -1] {
            for way in ways {
                let at = [cell[0] + way[0], cell[1] + up, cell[2] + way[1]];
                let middle = [f64::from(at[0]) + 0.5, f64::from(at[2]) + 0.5];
                if let Some(place) = stands(at, middle) {
                    return place;
                }
            }
        }
        [x, top, z]
    }
}

/// A mob near a vehicle.
#[derive(Clone, Debug)]
pub(crate) struct Presence {
    pub id: i32,
    pub uuid: Uuid,
    pub kind: MobKind,
    pub position: [f64; 3],
    pub bounds: Aabb,
    pub yaw: f32,
    /// Animals sit across a boat.
    pub animal: bool,
}

impl Presence {
    fn sunk(&self, vehicle: Kind) -> f64 {
        match self.kind {
            // Traders sit on the floor of a cart.
            MobKind::Villager | MobKind::WanderingTrader if !vehicle.boat() => 0.1875,
            kind => match kind.identifier() {
                "minecraft:giant" => 3.75,
                "minecraft:wither_skeleton" => 0.875,
                "minecraft:skeleton"
                | "minecraft:stray"
                | "minecraft:bogged"
                | "minecraft:parched"
                | "minecraft:zombie"
                | "minecraft:husk"
                | "minecraft:drowned"
                | "minecraft:zombie_villager"
                | "minecraft:zombified_piglin"
                | "minecraft:piglin"
                | "minecraft:piglin_brute" => 0.7,
                "minecraft:evoker"
                | "minecraft:illusioner"
                | "minecraft:pillager"
                | "minecraft:vindicator" => 0.6,
                "minecraft:phantom" => 0.125,
                "minecraft:allay" | "minecraft:vex" => -0.04,
                "minecraft:ghast" | "minecraft:happy_ghast" => -0.5,
                _ => 0.0,
            },
        }
    }

    fn size(&self) -> [f64; 2] {
        let [low, high] = [self.bounds.min, self.bounds.max];
        [high[0] - low[0], high[1] - low[1]]
    }
}

/// What the rest of the world has to do after vehicles moved.
#[derive(Debug, Default)]
pub(crate) struct Voyage {
    /// Mobs with their seats.
    pub seats: BTreeMap<i32, [f64; 3]>,
    /// Mobs that got off, and where.
    pub landed: Vec<(i32, [f64; 3])>,
    /// Where a cart with TNT burst, how strongly, and whether it was lit.
    pub blasts: Vec<([f64; 3], f32, bool)>,
}

/// A vehicle as a player who clicks it finds it.
#[derive(Clone, Copy, Debug)]
pub(crate) struct Sight {
    pub key: DropKey,
    pub kind: Kind,
    pub bounds: Aabb,
    pub riders: usize,
}

fn touch(a: &Aabb, b: &Aabb, wide: f64) -> bool {
    (0..3).all(|axis| {
        let wide = if axis == 1 { 0.0 } else { wide };
        a.min[axis] - wide < b.max[axis] && a.max[axis] + wide > b.min[axis]
    })
}

fn body([x, y, z]: [f64; 3]) -> Aabb {
    Aabb {
        min: [x - 0.3, y, z - 0.3],
        max: [x + 0.3, y + 1.8, z + 0.3],
    }
}

/// Mobs that no boat picks up.
fn boatless(kind: MobKind) -> bool {
    matches!(
        kind.identifier(),
        "minecraft:elder_guardian"
            | "minecraft:cod"
            | "minecraft:pufferfish"
            | "minecraft:salmon"
            | "minecraft:tropical_fish"
            | "minecraft:dolphin"
            | "minecraft:squid"
            | "minecraft:glow_squid"
            | "minecraft:tadpole"
            | "minecraft:creaking"
            | "minecraft:nautilus"
            | "minecraft:zombie_nautilus"
            | "minecraft:sulfur_cube"
    )
}

impl ItemDrops {
    fn count_fleet(&self, live: &Live) {
        self.vehicles.store(live.fleet.len(), Ordering::Relaxed);
    }

    /// Whether the world has any vehicle at all.
    pub(crate) fn has_vehicles(&self) -> bool {
        self.vehicles.load(Ordering::Relaxed) > 0
    }

    /// Whether vehicles need a tick, if only to vanish.
    pub(crate) fn fleet_awake(&self) -> bool {
        self.has_vehicles() || self.fleet_shown.load(Ordering::Relaxed)
    }

    pub(crate) async fn tick_vehicles(
        self: &Arc<Self>,
        tick: u64,
        mobs: Vec<Presence>,
    ) -> Result<Voyage> {
        let mut lease = self.reserve().await?;
        let gameplay = self.world.gameplay_read().await;
        let service = Arc::clone(self);
        self.world
            .execute(move || {
                let _gameplay = gameplay;
                let voyage = service.sail(&mut lease, tick, &mobs)?;
                let fleet = &lease.live.fleet;
                let shown = fleet.visible.values().any(|seen| !seen.is_empty());
                let awake = shown || !fleet.landings.is_empty() || !voyage.seats.is_empty();
                service.fleet_shown.store(awake, Ordering::Relaxed);
                Ok(voyage)
            })
            .await
    }

    fn sail(&self, lease: &mut DropLease, tick: u64, mobs: &[Presence]) -> Result<Voyage> {
        self.world.check_available()?;
        let mut voyage = Voyage::default();
        let live = &mut *lease.live;
        for (rider, at) in std::mem::take(&mut live.fleet.landings) {
            match rider {
                Rider::Player { uuid, id } => self.players.land(uuid, id, at)?,
                Rider::Mob { id, .. } => voyage.landed.push((id, at)),
            }
        }
        let observers = self.players.snapshots()?;
        let forced = self.world.forced();
        if observers.is_empty() && forced.is_empty() {
            live.fleet.visible.clear();
            self.part_with_players(live)?;
            for berth in live.fleet.berths.values() {
                berth.tell_seats(mobs, &mut voyage);
            }
            return Ok(voyage);
        }
        let ground = Ground {
            chunks: self.world.chunk_index()?,
            blocks: Arc::clone(&self.blocks),
            dimension: self.world.dimension,
        };
        self.welcome_back(live, &observers)?;
        let mut scratch = Vec::new();
        let mut events: Vec<(DropKey, Event)> = Vec::new();
        let keys: Vec<_> = live.fleet.berths.keys().copied().collect();
        for key in &keys {
            let berth = live.fleet.berths.get_mut(key).ok_or("vehicle missing")?;
            if berth.vehicle.away.is_some() {
                continue;
            }
            // Mobs of a saved vehicle are found again by their identity.
            if berth.riders.len() < berth.vehicle.mobs.len() {
                let known = mobs
                    .iter()
                    .filter(|mob| berth.vehicle.mobs.contains(&mob.uuid))
                    .map(|mob| Rider::Mob {
                        uuid: mob.uuid,
                        id: mob.id,
                    });
                let found: Vec<_> = known
                    .filter(|rider| !berth.riders.contains(rider))
                    .collect();
                berth.reseated |= !found.is_empty();
                berth.riders.extend(found);
            }
            let mut steering = Steering::default();
            let mut course = None;
            let mut off = Vec::new();
            for (index, rider) in berth.riders.iter().enumerate() {
                match *rider {
                    Rider::Player { uuid, id } => match self.players.riding(uuid, id, berth.id)? {
                        Riding::Here {
                            keys,
                            yaw,
                            course: wanted,
                            paddles,
                        } => {
                            if keys & SNEAK != 0 {
                                off.push(index);
                            } else if index == 0 {
                                steering.push = push(keys, yaw);
                                steering.driven = berth.vehicle.kind.boat();
                                if steering.driven {
                                    course = wanted;
                                    berth.shaken |= berth.vehicle.paddles != paddles;
                                    berth.vehicle.paddles = paddles;
                                }
                            }
                        }
                        Riding::Left => off.push(index),
                        Riding::Gone => {
                            if berth.riders.len() == 1 {
                                berth.vehicle.away = Some(uuid);
                            }
                            off.push(index);
                        }
                    },
                    Rider::Mob { uuid, .. } => {
                        if !mobs.iter().any(|mob| mob.uuid == uuid) {
                            off.push(index);
                        }
                    }
                }
            }
            self.unseat(&mut live.fleet, *key, &off, &ground, mobs, &mut scratch)?;
            let berth = live.fleet.berths.get_mut(key).ok_or("vehicle missing")?;
            if berth.vehicle.away.is_some() {
                berth.dirty = true;
                continue;
            }
            let height = berth.vehicle.position[1];
            if let Some(course) = course {
                self.steer(berth, course, &ground, &mut scratch)?;
            }
            let falls = berth.vehicle.position[1] < height - 0.03125;
            let before = (berth.vehicle.position, berth.vehicle.fuel > 0);
            let ridden = !berth.riders.is_empty();
            steering.driven &= berth.driver().is_some();
            let event = match berth.vehicle.step(&ground, steering, ridden, &mut scratch) {
                Ok(Some(event)) => event,
                Ok(None) => continue,
                // One broken vehicle must not stop all the others.
                Err(error) => {
                    tracing::warn!(id = berth.id, %error, "A vehicle could not move");
                    berth.vehicle.velocity = [0.0; 3];
                    continue;
                }
            };
            // A boat cannot fly. Its driver falls out of one that does.
            berth.hovering = if steering.driven && berth.vehicle.airborne() && !falls {
                berth.hovering.saturating_add(1)
            } else {
                0
            };
            let event = Event {
                ejects: event.ejects || berth.hovering > HOVER,
                ..event
            };
            berth.dirty |= before.0 != berth.vehicle.position || berth.vehicle.fuse >= 0;
            berth.shaken |= before.1 != (berth.vehicle.fuel > 0);
            if event != Event::default() {
                events.push((*key, event));
            }
        }
        self.crowd(&mut live.fleet, &keys, &observers, mobs)?;
        for (key, event) in events {
            if event.primed {
                self.fizz(&live.fleet, key)?;
            }
            if event.ejects {
                let all: Vec<_> = (0..live.fleet.berths[&key].riders.len()).collect();
                live.fleet
                    .berths
                    .get_mut(&key)
                    .ok_or("vehicle missing")?
                    .shaken = true;
                self.unseat(&mut live.fleet, key, &all, &ground, mobs, &mut scratch)?;
            }
            if let Some(power) = event.explosion {
                let explodes = self.players.rules().enabled(Rule::TntExplodes);
                let vehicle = &live.fleet.berths[&key].vehicle;
                if explodes {
                    let mut center = vehicle.position;
                    center[1] += 0.0625;
                    voyage.blasts.push((center, power, vehicle.fuse >= 0));
                }
                if explodes || vehicle.fuse >= 0 {
                    self.save_vehicles(live, vec![(key, None)])?;
                }
            } else if event.gone {
                self.save_vehicles(live, vec![(key, None)])?;
            }
        }
        let mut carried = Vec::new();
        for berth in live.fleet.berths.values() {
            berth.tell_seats(mobs, &mut voyage);
            for (index, rider) in berth.riders.iter().enumerate() {
                if let Rider::Player { uuid, id } = *rider {
                    let at = berth.seat_of(index, mobs);
                    carried.push((uuid, id, at, berth.vehicle.kind.boat()));
                }
            }
        }
        self.players.carry(&carried)?;
        if tick.is_multiple_of(100) {
            self.save_moved(live)?;
        }
        self.show_vehicles(live, &observers, tick)?;
        Ok(voyage)
    }

    /// Vehicles whose only passenger left the server go with that player.
    pub(super) fn part_with_players(&self, live: &mut Live) -> Result<()> {
        for berth in live.fleet.berths.values_mut() {
            let mut gone = Vec::new();
            for rider in &berth.riders {
                if let Rider::Player { uuid, id } = *rider
                    && self.players.riding(uuid, id, berth.id)? == Riding::Gone
                {
                    gone.push(*rider);
                }
            }
            if let ([Rider::Player { uuid, .. }], 1) = (gone.as_slice(), berth.riders.len()) {
                berth.vehicle.away = Some(*uuid);
            }
            berth.dirty |= !gone.is_empty();
            berth.riders.retain(|rider| !gone.contains(rider));
        }
        Ok(())
    }

    fn welcome_back(
        &self,
        live: &mut Live,
        observers: &[crate::players::PlayerSnapshot],
    ) -> Result<()> {
        for berth in live.fleet.berths.values_mut() {
            let Some(player) = berth
                .vehicle
                .away
                .and_then(|uuid| observers.iter().find(|player| player.uuid == uuid))
            else {
                continue;
            };
            berth.vehicle.away = None;
            berth.dirty = true;
            let near = (0..3)
                .all(|axis| (player.position.xyz[axis] - berth.vehicle.position[axis]).abs() < 4.0);
            let seat = berth.vehicle.seat(0, 1, 0.6, false);
            if near && self.players.mount(player.uuid, player.id, berth.id, seat)? {
                berth.riders.push(Rider::Player {
                    uuid: player.uuid,
                    id: player.id,
                });
                berth.reseated = true;
            }
        }
        Ok(())
    }

    fn unseat(
        &self,
        fleet: &mut Fleet,
        key: DropKey,
        off: &[usize],
        ground: &Ground,
        mobs: &[Presence],
        scratch: &mut Vec<Aabb>,
    ) -> Result<()> {
        if off.is_empty() {
            return Ok(());
        }
        let berth = fleet.berths.get_mut(&key).ok_or("vehicle missing")?;
        for &index in off.iter().rev() {
            let rider = berth.riders.remove(index);
            match rider {
                Rider::Player { uuid, id } => {
                    if let Riding::Here { yaw, .. } = self.players.riding(uuid, id, berth.id)? {
                        let at = berth.way_out(ground, [0.6, 1.8], yaw, scratch);
                        self.players.alight(uuid, id)?;
                        fleet.landings.push((rider, at));
                    }
                }
                Rider::Mob { uuid, .. } => {
                    berth.vehicle.mobs.retain(|mob| *mob != uuid);
                    if let Some(mob) = mobs.iter().find(|mob| mob.uuid == uuid) {
                        let at = berth.way_out(ground, mob.size(), mob.yaw, scratch);
                        fleet.landings.push((rider, at));
                    }
                }
            }
        }
        berth.reseated = true;
        berth.dirty = true;
        Ok(())
    }

    /// Follows the client of the player at the oars, as long as it keeps to what
    /// a boat can do.
    fn steer(
        &self,
        berth: &mut Berth,
        (to, [yaw, pitch]): crate::players::riding::Course,
        ground: &Ground,
        scratch: &mut Vec<Aabb>,
    ) -> Result<()> {
        let vehicle = &mut berth.vehicle;
        let from = vehicle.position;
        let way: [f64; 3] = std::array::from_fn(|axis| to[axis] - from[axis]);
        let far = way.iter().map(|step| step * step).sum::<f64>();
        let old = vehicle.bounds();
        let inside = crate::drop_record::position_chunk(to).is_ok();
        let allowed = inside && far <= 100.0 && ground.loaded(to) && {
            let free = ground.free(old, scratch);
            let mut trial = vehicle.clone();
            let known = trial.probe(ground, way, scratch)?;
            let left: [f64; 3] = std::array::from_fn(|axis| to[axis] - trial.position[axis]);
            let reached = left[0].powi(2) + left[2].powi(2) <= 0.0625 && left[1].abs() <= 0.5;
            let target = vehicle.bounds_at(to);
            // A boat that is stuck in a block may only wriggle out of it, a
            // little further with each step.
            known
                && if free {
                    reached && ground.free(target, scratch)
                } else {
                    far <= 0.25
                        && ground.overlap(old, scratch).is_some_and(|before| {
                            let after = ground.overlap(target, scratch);
                            after.is_some_and(|after| far == 0.0 || after < before)
                        })
                }
        };
        if allowed {
            vehicle.position = to;
            vehicle.yaw = yaw;
            vehicle.pitch = pitch;
            berth.dirty |= far > 0.0;
        } else if let Some(Rider::Player { uuid, id }) = berth.riders.first() {
            let back = vehicles::move_vehicle(vehicle);
            self.players
                .dispatch_batches(vec![(*uuid, *id, vec![back])])?;
        }
        Ok(())
    }

    /// Lets bodies push vehicles, vehicles push each other, and fast carts and
    /// empty boats pick up mobs.
    fn crowd(
        &self,
        fleet: &mut Fleet,
        keys: &[DropKey],
        observers: &[crate::players::PlayerSnapshot],
        mobs: &[Presence],
    ) -> Result<()> {
        let mut seated: BTreeSet<Uuid> = fleet
            .berths
            .values()
            .flat_map(|berth| &berth.riders)
            .map(|rider| match rider {
                Rider::Player { uuid, .. } | Rider::Mob { uuid, .. } => *uuid,
            })
            .collect();
        for key in keys {
            let Some(mut berth) = fleet.berths.remove(key) else {
                continue;
            };
            if berth.vehicle.away.is_none() {
                self.meet(&mut berth, fleet, observers, mobs, &mut seated);
            }
            fleet.berths.insert(*key, berth);
        }
        Ok(())
    }

    fn meet(
        &self,
        berth: &mut Berth,
        fleet: &mut Fleet,
        observers: &[crate::players::PlayerSnapshot],
        mobs: &[Presence],
        seated: &mut BTreeSet<Uuid>,
    ) {
        let bounds = berth.vehicle.bounds();
        let kind = berth.vehicle.kind;
        let before = berth.vehicle.velocity;
        for other in fleet.berths.values_mut() {
            let near = other.vehicle.away.is_none() && touch(&bounds, &other.vehicle.bounds(), 0.2);
            if !near {
                continue;
            }
            match (kind.boat(), other.vehicle.kind.boat()) {
                (false, false) => other.vehicle.bump(&mut berth.vehicle),
                (true, _) if other.riders.is_empty() || !other.vehicle.kind.boat() => {
                    other.vehicle.nudge(berth.vehicle.position);
                }
                _ => {}
            }
            other.dirty = true;
        }
        if !kind.boat() || berth.riders.is_empty() {
            for player in observers.iter().filter(|player| !player.spectator) {
                if !seated.contains(&player.uuid) && touch(&bounds, &body(player.position.xyz), 0.0)
                {
                    berth.vehicle.nudge(player.position.xyz);
                }
            }
        }
        let takes = match kind.body() {
            Body::Cart => berth.riders.is_empty() && berth.vehicle.rushing(),
            _ if kind.boat() => berth.driver().is_none() && berth.riders.len() < kind.seats(),
            _ => false,
        };
        for mob in mobs {
            if seated.contains(&mob.uuid) || !touch(&bounds, &mob.bounds, 0.2) {
                continue;
            }
            let fits = if kind.boat() {
                mob.size()[0] < kind.size()[0] && !boatless(mob.kind)
            } else {
                mob.kind != MobKind::IronGolem
            };
            if takes && fits && berth.riders.len() < kind.seats() {
                berth.riders.push(Rider::Mob {
                    uuid: mob.uuid,
                    id: mob.id,
                });
                berth.vehicle.mobs.push(mob.uuid);
                berth.reseated = true;
                seated.insert(mob.uuid);
                if !kind.boat() {
                    break;
                }
            } else if touch(&bounds, &mob.bounds, 0.0) && (!kind.boat() || berth.riders.is_empty())
            {
                berth.vehicle.nudge(mob.position);
            }
        }
        berth.dirty |= before != berth.vehicle.velocity || berth.reseated;
    }

    /// The sound and the look of a cart whose TNT was lit.
    fn fizz(&self, fleet: &Fleet, key: DropKey) -> Result<()> {
        let berth = &fleet.berths[&key];
        let mut packets = vec![Bytes::from(entity_packets::entity_event(berth.id, 10))];
        let seed = Uuid::new_v4().as_u128() as i64;
        let sound = "minecraft:entity.tnt.primed";
        packets.extend(
            entity_packets::sound_entity(sound, 4, berth.id, 1.0, 1.0, seed).map(Bytes::from),
        );
        self.tell_viewers(fleet, key, packets)
    }

    fn tell_viewers(&self, fleet: &Fleet, key: DropKey, packets: Vec<Bytes>) -> Result<()> {
        let batches = fleet
            .visible
            .iter()
            .filter(|(_, seen)| seen.contains_key(&key))
            .map(|(&(uuid, id), _)| (uuid, id, packets.clone()))
            .collect();
        self.players.dispatch_batches(batches)?;
        Ok(())
    }

    fn show_vehicles(
        &self,
        live: &mut Live,
        observers: &[crate::players::PlayerSnapshot],
        tick: u64,
    ) -> Result<()> {
        let fleet = &mut live.fleet;
        let active: BTreeSet<_> = observers.iter().map(|p| (p.uuid, p.id)).collect();
        fleet.visible.retain(|viewer, _| active.contains(viewer));
        let mut dispatch = Vec::new();
        for player in observers {
            let near = |berth: &Berth| {
                berth.vehicle.away.is_none()
                    && [0, 2].into_iter().all(|axis| {
                        let far = berth.vehicle.position[axis] - player.position.xyz[axis];
                        far.abs() <= SIGHT
                    })
            };
            let current: BTreeMap<_, _> = fleet
                .berths
                .iter()
                .filter(|(_, berth)| near(berth))
                .map(|(&key, berth)| (key, berth.id))
                .collect();
            let previous = fleet.visible.entry((player.uuid, player.id)).or_default();
            let mut packets: Vec<Bytes> = Vec::new();
            let removed: Vec<_> = previous
                .iter()
                .filter(|(key, _)| !current.contains_key(key))
                .map(|(_, id)| *id)
                .collect();
            if !removed.is_empty() {
                packets.push(entity_packets::remove_entities(&removed).into());
            }
            for (key, &id) in &current {
                let berth = &fleet.berths[key];
                let vehicle = &berth.vehicle;
                let rides = berth.riders.iter().any(|rider| rider.id() == player.id);
                let fresh = !previous.contains_key(key);
                if fresh {
                    let type_id = self
                        .data
                        .entity_type(vehicle.kind.key())
                        .ok_or("missing vehicle type in prepared data")?;
                    packets.extend(vehicle.appear(id, key.uuid, type_id)?);
                } else {
                    if berth.shaken {
                        packets.push(vehicle.metadata(id));
                    }
                    let moved = berth.told != (vehicle.position, vehicle.yaw);
                    // The client at the oars knows better.
                    if moved && tick.is_multiple_of(STEP) && berth.driver() != Some(player.id) {
                        let sync = entity_packets::try_position_sync(
                            id,
                            vehicle.position,
                            vehicle.yaw,
                            vehicle.pitch,
                            vehicle.on_ground,
                        )?;
                        packets.push(sync.into());
                        let speed = vehicle.velocity.map(|v| v.clamp(-3.9, 3.9));
                        packets.push(entity_packets::entity_motion(id, speed)?.into());
                    }
                }
                let remind = !rides
                    && !berth.riders.is_empty()
                    && (fresh || (tick + id as u64).is_multiple_of(REMIND));
                if berth.reseated || remind {
                    packets.push(vehicles::passengers(id, &berth.riders));
                }
            }
            *previous = current;
            if !packets.is_empty() {
                dispatch.push((player.uuid, player.id, packets));
            }
        }
        for berth in fleet.berths.values_mut() {
            berth.shaken = false;
            berth.reseated = false;
            if tick.is_multiple_of(STEP) {
                berth.told = (berth.vehicle.position, berth.vehicle.yaw);
            }
        }
        self.players.dispatch_batches(dispatch)?;
        Ok(())
    }

    pub(super) fn save_moved(&self, live: &mut Live) -> Result<()> {
        let moved = live
            .fleet
            .berths
            .iter()
            .filter(|(_, berth)| berth.dirty)
            .map(|(&key, berth)| (key, Some(berth.vehicle.clone())))
            .collect();
        self.save_vehicles(live, moved)
    }

    fn save_vehicles(
        &self,
        live: &mut Live,
        changes: Vec<(DropKey, Option<Vehicle>)>,
    ) -> Result<()> {
        for batch in changes.chunks(64) {
            let writes = batch
                .iter()
                .map(|(key, vehicle)| {
                    let replacement = vehicle
                        .as_ref()
                        .map(|vehicle| vehicle.encode(self.world_id, *key, &self.catalog))
                        .transpose()?;
                    Ok(DropWrite {
                        key: *key,
                        replacement,
                    })
                })
                .collect::<Result<Vec<_>>>()?;
            let revision = self.commit_records(live, &writes)?;
            for write in &writes {
                live.settle(write);
                if write.replacement.is_some() {
                    let berth = live.fleet.berths.get_mut(&write.key);
                    let berth = berth.ok_or("vehicle missing")?;
                    berth.revision = revision;
                    berth.dirty = false;
                } else {
                    live.fleet.forget(&self.players, write.key)?;
                }
            }
        }
        self.count_fleet(live);
        Ok(())
    }

    pub(super) fn commit_records(&self, live: &Live, writes: &[DropWrite]) -> Result<u64> {
        let storage = self.world.storage();
        let keys: Vec<_> = writes.iter().map(|write| write.key).collect();
        let reads = storage.snapshot_domain(&[], &[], &keys)?;
        let known = |key: DropKey| {
            let berth = live.fleet.berths.get(&key);
            let vehicle = berth.map(|berth| berth.revision);
            vehicle.or_else(|| live.gallery.revision(key)).unwrap_or(0)
        };
        if reads
            .drops
            .iter()
            .any(|read| known(read.key()) != read.revision())
        {
            self.world.stop_after_storage_failure();
            return Err("entity records changed outside the simulation".into());
        }
        let receipt = storage
            .commit_domain(Uuid::new_v4(), &reads, &[], &[], writes)
            .inspect_err(|_| self.world.stop_after_storage_failure())?;
        Ok(receipt.revision)
    }

    pub(crate) async fn sight(&self, id: i32) -> Option<Sight> {
        if !self.has_vehicles() {
            return None;
        }
        let mut live = self.live.lock().await;
        let (key, berth) = live.fleet.by_id(id)?;
        berth.vehicle.away.is_none().then_some(Sight {
            key,
            kind: berth.vehicle.kind,
            bounds: berth.vehicle.bounds(),
            riders: berth.riders.len(),
        })
    }

    /// Lets a player get in.
    pub(crate) async fn embark(
        self: &Arc<Self>,
        id: i32,
        uuid: Uuid,
        session: i32,
    ) -> Result<bool> {
        let mut lease = self.reserve().await?;
        let live = &mut *lease.live;
        let Some((_, berth)) = live.fleet.by_id(id) else {
            return Ok(false);
        };
        let full = if berth.vehicle.kind.boat() {
            berth.riders.len() >= berth.vehicle.kind.seats() || berth.vehicle.sunken()
        } else {
            !berth.riders.is_empty() || berth.vehicle.kind.seats() == 0
        };
        if full || berth.vehicle.away.is_some() {
            return Ok(false);
        }
        let index = berth.riders.len();
        let seat = berth.vehicle.seat(index, index + 1, 0.6, false);
        if !self.players.mount(uuid, session, id, seat)? {
            return Ok(false);
        }
        berth.riders.push(Rider::Player { uuid, id: session });
        berth.reseated = true;
        berth.dirty = true;
        Ok(true)
    }

    /// Hits a vehicle. Returns whether there was one to hit.
    pub(crate) async fn strike(
        self: &Arc<Self>,
        id: i32,
        amount: f32,
        creative: bool,
        fiery: bool,
    ) -> Result<bool> {
        let mut lease = self.reserve().await?;
        let live = &mut *lease.live;
        let Some((key, berth)) = live.fleet.by_id(id) else {
            return Ok(false);
        };
        let broken = berth.vehicle.strike(amount);
        berth.shaken = true;
        let tnt = berth.vehicle.kind.body() == Body::TntCart;
        if creative {
            lease.wreck(&[(key, false)])?;
        } else if tnt && (fiery || broken && berth.vehicle.rushing()) {
            if berth.vehicle.prime() {
                let mut dice = crate::loot::Dice::random();
                berth.vehicle.fuse = (dice.below(20) + dice.below(20)) as i32;
                self.fizz(&live.fleet, key)?;
            }
        } else if broken {
            lease.wreck(&[(key, true)])?;
        }
        Ok(true)
    }

    /// Removes vehicles by entity number. Their cargo falls out.
    pub(super) fn scrap(lease: &mut DropLease, ids: &BTreeSet<i32>) -> Result<usize> {
        let keys: Vec<_> = lease
            .live
            .fleet
            .berths
            .iter()
            .filter(|(_, berth)| ids.contains(&berth.id))
            .map(|(key, _)| (*key, false))
            .collect();
        for key in &keys {
            lease.wreck(std::slice::from_ref(key))?;
        }
        Ok(keys.len())
    }

    /// Hits everything that a blast reaches.
    pub(crate) async fn blast(self: &Arc<Self>, hits: impl Fn(&Aabb) -> f32 + Send) -> Result<()> {
        if !self.has_vehicles() {
            return Ok(());
        }
        let struck: Vec<_> = {
            let live = self.live.lock().await;
            let berths = live.fleet.berths.values();
            berths
                .filter(|berth| berth.vehicle.away.is_none())
                .map(|berth| (berth.id, hits(&berth.vehicle.bounds())))
                .filter(|(_, amount)| *amount > 0.0)
                .collect()
        };
        for (id, amount) in struck {
            self.strike(id, amount, false, true).await?;
        }
        Ok(())
    }

    pub(super) fn fleet_view(&self, live: &Live) -> Vec<serde_json::Value> {
        live.fleet
            .berths
            .iter()
            .filter(|(_, berth)| berth.vehicle.away.is_none())
            .map(|(key, berth)| {
                let vehicle = &berth.vehicle;
                let ([x, y, z], [dx, dy, dz]) = (vehicle.position, vehicle.velocity);
                let [width, height] = vehicle.kind.size();
                let riders: Vec<_> = berth.riders.iter().map(|rider| rider.id()).collect();
                serde_json::json!({
                    "uuid": key.uuid, "id": berth.id, "type": vehicle.kind.key(),
                    "x": x, "y": y, "z": z, "motion_x": dx, "motion_y": dy, "motion_z": dz,
                    "yaw": vehicle.yaw, "pitch": vehicle.pitch, "on_ground": vehicle.on_ground,
                    "width": width, "height": height, "passengers": riders,
                    "damage": vehicle.damage, "fuse": vehicle.fuse, "fuel": vehicle.fuel,
                })
            })
            .collect()
    }

    /// Where carts are, how full they are, and what else lies on plates.
    pub(crate) async fn weights(&self) -> (Vec<(Aabb, bool, Option<u8>)>, Vec<Aabb>) {
        let live = self.live.lock().await;
        let berths = live.fleet.berths.values();
        let vehicles = berths
            .filter(|berth| berth.vehicle.away.is_none())
            .map(|berth| {
                let vehicle = &berth.vehicle;
                let load = vehicle.kind.hold().map(|_| vehicle.load);
                (vehicle.bounds(), !vehicle.kind.boat(), load)
            })
            .collect();
        let items = live.items.values().map(|item| {
            let [x, y, z] = item.record.position;
            Aabb {
                min: [x - 0.125, y, z - 0.125],
                max: [x + 0.125, y + 0.25, z + 0.125],
            }
        });
        (vehicles, items.collect())
    }

    /// Hopper carts that take in items, with their cells.
    pub(crate) async fn hungry_carts(&self) -> Vec<(DropKey, [f64; 3])> {
        if !self.has_vehicles() {
            return Vec::new();
        }
        let live = self.live.lock().await;
        let berths = live.fleet.berths.iter();
        berths
            .filter(|(_, berth)| {
                let vehicle = &berth.vehicle;
                vehicle.away.is_none() && vehicle.kind.body() == Body::HopperCart && vehicle.enabled
            })
            .map(|(key, berth)| (*key, berth.vehicle.position))
            .collect()
    }

    /// Puts a new vehicle into the world, outside of any inventory.
    pub(crate) async fn launch(self: &Arc<Self>, vehicle: Vehicle) -> Result<(i32, Uuid)> {
        let mut lease = self.reserve().await?;
        let key = DropKey::new(Uuid::new_v4());
        let service = Arc::clone(self);
        self.world
            .execute(move || {
                let write = lease.stage_vehicle(key, vehicle)?;
                let revision = service.commit_records(&lease.live, &[write])?;
                lease.publish_new(revision)?;
                Ok((lease.live.fleet.berths[&key].id, key.uuid))
            })
            .await
    }

    /// Every vehicle by its entity number.
    pub(crate) async fn vehicles(&self) -> HashMap<i32, Vehicle> {
        let live = self.live.lock().await;
        let berths = live.fleet.berths.values();
        berths
            .map(|berth| (berth.id, berth.vehicle.clone()))
            .collect()
    }

    /// Changes a vehicle, as commands and plugins do. Passengers stay in it.
    pub(crate) async fn rewrite(
        self: &Arc<Self>,
        id: i32,
        change: impl FnOnce(&mut Vehicle) -> Result<()>,
    ) -> Result<bool> {
        let mut lease = self.reserve().await?;
        let live = &mut *lease.live;
        let Some((key, berth)) = live.fleet.by_id(id) else {
            return Ok(false);
        };
        let mut vehicle = berth.vehicle.clone();
        change(&mut vehicle)?;
        crate::drop_record::position_chunk(vehicle.position)?;
        vehicle.tame();
        vehicle.weigh(&self.catalog)?;
        let data = vehicle.encode(self.world_id, key, &self.catalog)?;
        let grown = cost(&data).saturating_sub(berth.cost);
        if grown > 0 && live.bytes.saturating_add(grown) > self.memory {
            return Err(ItemsFull.into());
        }
        let berth = live.fleet.berths.get_mut(&key).ok_or("vehicle missing")?;
        let moved = vehicle.position != berth.vehicle.position;
        // The client at the oars would put the boat back.
        if moved
            && berth.driver().is_some()
            && let Some(Rider::Player { uuid, id }) = berth.riders.first()
        {
            let packet = vehicles::move_vehicle(&vehicle);
            self.players
                .dispatch_batches(vec![(*uuid, *id, vec![packet])])?;
        }
        berth.vehicle = vehicle;
        berth.shaken = true;
        let changed = berth.vehicle.clone();
        self.save_vehicles(live, vec![(key, Some(changed))])?;
        Ok(true)
    }

    /// The entity number of the vehicle in which somebody sits.
    pub(crate) async fn ridden_by(&self, uuid: Uuid) -> Option<i32> {
        let live = self.live.lock().await;
        let mut berths = live.fleet.berths.values();
        let sits = |berth: &&Berth| berth.riders.iter().any(|rider| rider.uuid() == uuid);
        berths.find(sits).map(|berth| berth.id)
    }

    /// Puts a mob into a vehicle, wherever it is.
    pub(crate) async fn embark_mob(
        self: &Arc<Self>,
        id: i32,
        (uuid, mob): (Uuid, i32),
    ) -> Result<bool> {
        let mut lease = self.reserve().await?;
        let Some((_, berth)) = lease.live.fleet.by_id(id) else {
            return Ok(false);
        };
        if berth.riders.len() >= berth.vehicle.kind.seats() || berth.vehicle.away.is_some() {
            return Ok(false);
        }
        berth.riders.push(Rider::Mob { uuid, id: mob });
        berth.vehicle.mobs.push(uuid);
        berth.reseated = true;
        berth.dirty = true;
        Ok(true)
    }

    /// Gets somebody out of a vehicle. With `mobs` the passenger lands beside
    /// it, otherwise the caller decides where to.
    pub(crate) async fn disembark(
        self: &Arc<Self>,
        uuid: Uuid,
        mobs: Option<Vec<Presence>>,
    ) -> Result<bool> {
        if !self.has_vehicles() {
            return Ok(false);
        }
        let mut lease = self.reserve().await?;
        let fleet = &mut lease.live.fleet;
        let Some((key, index)) = fleet.berths.iter().find_map(|(key, berth)| {
            let index = berth.riders.iter().position(|rider| rider.uuid() == uuid)?;
            Some((*key, index))
        }) else {
            return Ok(false);
        };
        if let Some(mobs) = mobs {
            let ground = Ground {
                chunks: self.world.chunk_index()?,
                blocks: Arc::clone(&self.blocks),
                dimension: self.world.dimension,
            };
            self.unseat(fleet, key, &[index], &ground, &mobs, &mut Vec::new())?;
            return Ok(true);
        }
        let berth = fleet.berths.get_mut(&key).ok_or("vehicle missing")?;
        if let Rider::Player { uuid, id } = berth.riders.remove(index) {
            self.players.alight(uuid, id)?;
        }
        berth.vehicle.mobs.retain(|mob| *mob != uuid);
        berth.reseated = true;
        berth.dirty = true;
        Ok(true)
    }
}

impl Fleet {
    /// Takes a vehicle out. Its passengers stay where they are.
    fn forget(&mut self, players: &WorldPlayers, key: DropKey) -> Result<()> {
        let Some(berth) = self.berths.remove(&key) else {
            return Ok(());
        };
        let [x, y, z] = berth.vehicle.position;
        for rider in berth.riders {
            if let Rider::Player { uuid, id } = rider {
                players.alight(uuid, id)?;
            }
            self.landings.push((rider, [x, y + 0.6, z]));
        }
        Ok(())
    }
}

impl Berth {
    fn tell_seats(&self, mobs: &[Presence], voyage: &mut Voyage) {
        for (index, rider) in self.riders.iter().enumerate() {
            if let Rider::Mob { id, .. } = rider {
                let seat = self.seat_of(index, mobs);
                voyage.seats.insert(*id, seat);
            }
        }
    }
}

impl DropLease {
    pub(crate) fn vehicle(&self, key: DropKey) -> Option<(&Vehicle, u64)> {
        let berth = self.live.fleet.berths.get(&key)?;
        let here = berth.vehicle.away.is_none();
        here.then_some((&berth.vehicle, berth.revision))
    }

    /// Vehicles with a hold that touches one of these cells.
    pub(crate) fn holds_at(&self, cells: &BTreeSet<[i32; 3]>) -> Vec<(DropKey, Vec<[i32; 3]>)> {
        let mut found = Vec::new();
        for (key, berth) in &self.live.fleet.berths {
            let vehicle = &berth.vehicle;
            if vehicle.kind.hold().is_none() || vehicle.away.is_some() {
                continue;
            }
            let touched: Vec<_> = Ground::cells(vehicle.bounds())
                .filter(|cell| cells.contains(cell))
                .collect();
            if !touched.is_empty() {
                found.push((*key, touched));
            }
        }
        found
    }

    /// Lying items that a hopper cart reaches, beside it or in the block above.
    pub(crate) fn items_above(&self, cart: &Aabb) -> Vec<DropKey> {
        let middle = [0, 2].map(|axis| (cart.min[axis] + cart.max[axis]) / 2.0);
        let inside = |[x, y, z]: [f64; 3]| {
            let above = (x - middle[0]).abs() < 0.625
                && (z - middle[1]).abs() < 0.625
                && y < cart.min[1] + 2.5
                && y + 0.25 > cart.min[1] + 0.6875;
            let beside = (x - middle[0]).abs() < 0.865
                && (z - middle[1]).abs() < 0.865
                && y < cart.max[1]
                && y + 0.25 > cart.min[1];
            above || beside
        };
        self.live
            .items
            .iter()
            .filter(|(_, item)| {
                let record = &item.record;
                let free = record.owner.is_none() && record.pickup_delay != i16::MAX;
                free && record.health > 0 && inside(record.position)
            })
            .map(|(key, _)| *key)
            .take(16)
            .collect()
    }

    /// The write that puts this cargo into a hold. Until the commit its weight
    /// counts for everything else that this lease adds.
    pub(crate) fn load_hold(&mut self, key: DropKey, slots: &[Slot]) -> Result<DropWrite> {
        let (vehicle, _) = self.vehicle(key).ok_or("This vehicle is gone")?;
        let mut vehicle = vehicle.clone();
        vehicle.slots = slots.to_vec();
        let write = self.write_vehicle(key, &vehicle)?;
        let old = self.live.fleet.berths.get(&key).map_or(0, |it| it.cost);
        self.grow(key, old, &write)?;
        Ok(write)
    }

    /// Something that holds items gets heavier. Its cargo counts like lying
    /// items, and taking something out is always possible.
    pub(super) fn grow(&mut self, key: DropKey, old: usize, write: &DropWrite) -> Result<()> {
        let new = write.replacement.as_ref().map_or(0, cost);
        let more = new.saturating_sub(old);
        let before = self.growing.remove(&key);
        if more > 0 && self.heavy(more) {
            if let Some(before) = before {
                self.growing.insert(key, before);
            }
            return Err(ItemsFull.into());
        }
        self.growing.insert(key, more);
        Ok(())
    }

    pub(crate) fn write_vehicle(&self, key: DropKey, vehicle: &Vehicle) -> Result<DropWrite> {
        let service = &self.service;
        Ok(DropWrite {
            key,
            replacement: Some(vehicle.encode(service.world_id, key, &service.catalog)?),
        })
    }

    /// After the commit of `load_hold`.
    pub(crate) fn publish_hold(
        &mut self,
        key: DropKey,
        slots: Vec<Slot>,
        revision: u64,
    ) -> Result<()> {
        let berth = self
            .live
            .fleet
            .berths
            .get_mut(&key)
            .ok_or("vehicle missing")?;
        berth.vehicle.slots = slots;
        berth.vehicle.weigh(&self.service.catalog)?;
        berth.revision = revision;
        berth.dirty = false;
        let vehicle = berth.vehicle.clone();
        let write = self.write_vehicle(key, &vehicle)?;
        self.live.settle(&write);
        self.growing.remove(&key);
        Ok(())
    }

    /// A cart with a furnace that drives away from the player, and whether it
    /// takes the coal.
    pub(crate) fn stoked(
        &self,
        key: DropKey,
        from: [f64; 3],
        coal: bool,
    ) -> Option<(Vehicle, bool)> {
        let (vehicle, _) = self.vehicle(key)?;
        let mut vehicle = vehicle.clone();
        if vehicle.kind.body() != Body::FurnaceCart {
            return None;
        }
        let burns = coal && vehicle.fuel + 3600 <= 32_000;
        if burns {
            vehicle.fuel += 3600;
        }
        if vehicle.fuel == 0 {
            return None;
        }
        vehicle.push = [0, 2].map(|axis| vehicle.position[axis] - from[axis]);
        Some((vehicle, burns))
    }

    pub(crate) fn publish_vehicle(&mut self, key: DropKey, vehicle: Vehicle, revision: u64) {
        if let Some(berth) = self.live.fleet.berths.get_mut(&key) {
            berth.vehicle = vehicle;
            berth.revision = revision;
            berth.shaken = true;
        }
    }

    pub(crate) fn stage_vehicle(
        &mut self,
        key: DropKey,
        mut vehicle: Vehicle,
    ) -> Result<DropWrite> {
        vehicle.weigh(&self.service.catalog)?;
        let write = self.write_vehicle(key, &vehicle)?;
        let cost = write.replacement.as_ref().map_or(0, cost);
        if self.full(cost) {
            return Err(ItemsFull.into());
        }
        let id = self.service.ids.next()?;
        self.launched.push((key, Berth::new(id, vehicle, 0, cost)));
        Ok(write)
    }

    pub(super) fn publish_launched(&mut self, revision: u64) {
        for (key, mut berth) in self.launched.drain(..) {
            berth.revision = revision;
            self.live.bytes += berth.cost;
            self.live.fleet.berths.insert(key, berth);
        }
        self.service.count_fleet(&self.live);
    }

    /// Breaks vehicles. Cargo falls out, and with `true` the vehicle itself is
    /// left as an item.
    fn wreck(&mut self, broken: &[(DropKey, bool)]) -> Result<()> {
        let service = Arc::clone(&self.service);
        let leaves = service.players.rules().enabled(Rule::EntityDrops);
        for &(key, whole) in broken {
            let berth = &self.live.fleet.berths[&key];
            let vehicle = berth.vehicle.clone();
            let mut stacks: Vec<_> = vehicle.slots.iter().flatten().cloned().collect();
            if whole && leaves {
                let id = service
                    .catalog
                    .item_id(vehicle.kind.key())
                    .ok_or("vehicle item missing")?;
                let item = zerqon_inventory::ItemStack::new(id, 1, Default::default())?;
                let name = vehicle.name.clone();
                stacks.push(crate::carried::titled(item, name, &service.catalog)?);
            }
            let mut writes = vec![DropWrite {
                key,
                replacement: None,
            }];
            for stack in stacks {
                let drop = DropKey::new(Uuid::new_v4());
                let cell = vehicle.position.map(|v| v.floor() as i32);
                let mut record = mined_record(drop, stack, cell);
                record.position = vehicle.position;
                record.position[1] += 0.1;
                match self.stage(drop, record) {
                    Ok(write) => writes.push(write),
                    // A world full of items loses the rest, as with blocks.
                    Err(error) if error.is::<ItemsFull>() => break,
                    Err(error) => return Err(error),
                }
            }
            let revision = service.commit_records(&self.live, &writes)?;
            self.live.settle(&writes[0]);
            self.live.fleet.forget(&service.players, key)?;
            self.publish_new(revision)?;
        }
        Ok(())
    }
}
