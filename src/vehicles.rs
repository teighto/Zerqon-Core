//! Minecarts and boats: what they are, what is saved of them and what clients
//! see. `track` and `float` move them, the item service owns them.
use crate::{
    Result,
    drop_record::position_chunk,
    entity_packets,
    player_store::{StoredStack, decode_stack, encode_stack, serialize_payload},
};
use bytes::Bytes;
use serde::{Deserialize, Serialize};
use std::sync::Arc;
use uuid::Uuid;
use zerqon_blocks::Aabb;
use zerqon_inventory::{ItemCatalog, Slot};
use zerqon_protocol::codec::put_varint;
use zerqon_world::{DropData, DropKey};

mod float;
mod ground;
mod track;
pub(crate) use ground::Ground;

const MAX_BYTES: usize = 2 * 1024 * 1024;
/// Every record of a vehicle starts like this, no record of an item does.
const MARK: &[u8] = b"{\"vehicle\":";
/// Hits add ten times their strength. More than this breaks a vehicle.
const STRENGTH: f32 = 40.0;
/// A boat under water throws its passengers out after this many ticks.
const DROWNED: u8 = 60;
/// Nothing falls or rolls faster, in blocks per tick.
const FASTEST: f64 = 3.9;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Body {
    Cart,
    ChestCart,
    HopperCart,
    FurnaceCart,
    TntCart,
    Boat,
    ChestBoat,
    Raft,
    ChestRaft,
}

/// The item of every vehicle has the same name as the vehicle itself.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct Kind(usize);

const KINDS: [(&str, Body); 27] = [
    ("minecraft:minecart", Body::Cart),
    ("minecraft:chest_minecart", Body::ChestCart),
    ("minecraft:hopper_minecart", Body::HopperCart),
    ("minecraft:furnace_minecart", Body::FurnaceCart),
    ("minecraft:tnt_minecart", Body::TntCart),
    ("minecraft:oak_boat", Body::Boat),
    ("minecraft:spruce_boat", Body::Boat),
    ("minecraft:birch_boat", Body::Boat),
    ("minecraft:jungle_boat", Body::Boat),
    ("minecraft:acacia_boat", Body::Boat),
    ("minecraft:cherry_boat", Body::Boat),
    ("minecraft:dark_oak_boat", Body::Boat),
    ("minecraft:pale_oak_boat", Body::Boat),
    ("minecraft:mangrove_boat", Body::Boat),
    ("minecraft:poplar_boat", Body::Boat),
    ("minecraft:oak_chest_boat", Body::ChestBoat),
    ("minecraft:spruce_chest_boat", Body::ChestBoat),
    ("minecraft:birch_chest_boat", Body::ChestBoat),
    ("minecraft:jungle_chest_boat", Body::ChestBoat),
    ("minecraft:acacia_chest_boat", Body::ChestBoat),
    ("minecraft:cherry_chest_boat", Body::ChestBoat),
    ("minecraft:dark_oak_chest_boat", Body::ChestBoat),
    ("minecraft:pale_oak_chest_boat", Body::ChestBoat),
    ("minecraft:mangrove_chest_boat", Body::ChestBoat),
    ("minecraft:poplar_chest_boat", Body::ChestBoat),
    ("minecraft:bamboo_raft", Body::Raft),
    ("minecraft:bamboo_chest_raft", Body::ChestRaft),
];

impl Kind {
    pub(crate) const CHEST_CART: Self = Self(1);

    pub(crate) fn named(key: &str) -> Option<Self> {
        KINDS.iter().position(|(name, _)| *name == key).map(Self)
    }
    pub(crate) fn key(self) -> &'static str {
        KINDS[self.0].0
    }
    pub(crate) fn body(self) -> Body {
        KINDS[self.0].1
    }
    pub(crate) fn boat(self) -> bool {
        use Body::*;
        matches!(self.body(), Boat | ChestBoat | Raft | ChestRaft)
    }
    /// The kind of block whose window shows the cargo, and how many slots it has.
    pub(crate) fn hold(self) -> Option<(&'static str, usize)> {
        match self.body() {
            Body::ChestCart | Body::ChestBoat | Body::ChestRaft => Some(("minecraft:chest", 27)),
            Body::HopperCart => Some(("minecraft:hopper", 5)),
            _ => None,
        }
    }
    /// How many may sit in it.
    pub(crate) fn seats(self) -> usize {
        match self.body() {
            Body::Boat | Body::Raft => 2,
            Body::Cart | Body::ChestBoat | Body::ChestRaft => 1,
            _ => 0,
        }
    }
    pub(crate) fn size(self) -> [f64; 2] {
        if self.boat() {
            [f64::from(1.375_f32), f64::from(0.5625_f32)]
        } else {
            [f64::from(0.98_f32), f64::from(0.7_f32)]
        }
    }
    fn seat_height(self) -> f64 {
        match self.body() {
            Body::Raft | Body::ChestRaft => 0.5,
            _ => 0.1875,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Rider {
    Player { uuid: Uuid, id: i32 },
    Mob { uuid: Uuid, id: i32 },
}

impl Rider {
    pub(crate) fn uuid(self) -> Uuid {
        match self {
            Self::Player { uuid, .. } | Self::Mob { uuid, .. } => uuid,
        }
    }

    pub(crate) fn id(self) -> i32 {
        match self {
            Self::Player { id, .. } | Self::Mob { id, .. } => id,
        }
    }
}

/// What the first player in a vehicle asks of it.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub(crate) struct Steering {
    /// The way that the player pushes a cart, in the plane of the world.
    pub push: [f64; 2],
    /// A player steers it, so the client decides where a boat is.
    pub driven: bool,
}

/// Something that happened to a vehicle and concerns more than itself.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub(crate) struct Event {
    /// It burst with this much power.
    pub explosion: Option<f32>,
    /// Everybody has to get off.
    pub ejects: bool,
    pub primed: bool,
    pub gone: bool,
}

#[derive(Clone, Debug, PartialEq)]
pub(crate) struct Vehicle {
    pub kind: Kind,
    pub position: [f64; 3],
    pub velocity: [f64; 3],
    pub yaw: f32,
    pub pitch: f32,
    pub on_ground: bool,
    pub flipped: bool,
    pub name: Option<serde_json::Value>,
    pub slots: Vec<Slot>,
    /// Hopper carts stop on an activator rail.
    pub enabled: bool,
    pub fuel: i32,
    pub push: [f64; 2],
    /// Below zero as long as nothing lit it.
    pub fuse: i32,
    /// The mobs that sit in it, by identity.
    pub mobs: Vec<Uuid>,
    /// It left the world together with this player and returns the same way.
    pub away: Option<Uuid>,
    // Only while the server runs.
    pub hurt_time: i32,
    pub hurt_side: i32,
    pub damage: f32,
    pub on_rail: bool,
    pub blocked: bool,
    /// How far it has fallen by now.
    pub fallen: f64,
    /// What a comparator would read from the cargo.
    pub load: u8,
    pub paddles: [bool; 2],
    pub float: float::Buoyancy,
    pub burning: u8,
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Stored {
    // Must stay the first field, see MARK.
    vehicle: String,
    schema: u32,
    minecraft_version: String,
    world: Uuid,
    id: Uuid,
    position_bits: [u64; 3],
    velocity_bits: [u64; 3],
    rotation_bits: [u32; 2],
    on_ground: bool,
    flipped: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    name: Option<serde_json::Value>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    slots: Vec<Option<StoredStack>>,
    enabled: bool,
    #[serde(default)]
    fuel: i32,
    #[serde(default)]
    push_bits: [u64; 2],
    fuse: i32,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    mobs: Vec<Uuid>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    away: Option<Uuid>,
}

pub(crate) fn is_vehicle(data: &[u8]) -> bool {
    data.starts_with(MARK)
}

impl Vehicle {
    pub(crate) fn new(kind: Kind, position: [f64; 3], yaw: f32) -> Self {
        Self {
            kind,
            position,
            velocity: [0.0; 3],
            yaw,
            pitch: 0.0,
            on_ground: false,
            flipped: false,
            name: None,
            slots: vec![None; kind.hold().map_or(0, |(_, slots)| slots)],
            enabled: true,
            fuel: 0,
            push: [0.0; 2],
            fuse: -1,
            mobs: Vec::new(),
            away: None,
            hurt_time: 0,
            hurt_side: 1,
            damage: 0.0,
            on_rail: false,
            blocked: false,
            fallen: 0.0,
            load: 0,
            paddles: [false; 2],
            float: float::Buoyancy::default(),
            burning: 0,
        }
    }

    pub(crate) fn encode(
        &self,
        world: Uuid,
        key: DropKey,
        catalog: &ItemCatalog,
    ) -> Result<DropData> {
        let stored = Stored {
            vehicle: self.kind.key().into(),
            schema: 1,
            minecraft_version: "26.3".into(),
            world,
            id: key.uuid,
            position_bits: self.position.map(f64::to_bits),
            velocity_bits: self.velocity.map(f64::to_bits),
            rotation_bits: [self.yaw, self.pitch].map(f32::to_bits),
            on_ground: self.on_ground,
            flipped: self.flipped,
            name: self.name.clone(),
            slots: self
                .slots
                .iter()
                .map(|slot| encode_stack(slot, catalog))
                .collect::<std::result::Result<_, _>>()?,
            enabled: self.enabled,
            fuel: self.fuel,
            push_bits: self.push.map(f64::to_bits),
            fuse: self.fuse,
            mobs: self.mobs.clone(),
            away: self.away,
        };
        Ok(DropData {
            chunk: position_chunk(self.position)?,
            data: Arc::from(serialize_payload(&stored, MAX_BYTES)?),
        })
    }

    pub(crate) fn decode(
        data: &DropData,
        world: Uuid,
        key: DropKey,
        catalog: &ItemCatalog,
    ) -> Result<Self> {
        if data.data.len() > MAX_BYTES {
            return Err("Vehicle record exceeds its limit".into());
        }
        let stored: Stored = serde_json::from_slice(&data.data)?;
        if stored.schema != 1
            || stored.minecraft_version != "26.3"
            || stored.world != world
            || stored.id != key.uuid
        {
            return Err("Vehicle identity, schema or Minecraft version differs".into());
        }
        let kind = Kind::named(&stored.vehicle).ok_or("Unknown kind of vehicle")?;
        let position = stored.position_bits.map(f64::from_bits);
        let [yaw, pitch] = stored.rotation_bits.map(f32::from_bits);
        let mut vehicle = Self::new(kind, position, yaw);
        if stored.slots.len() != vehicle.slots.len() {
            return Err("Vehicle record has a wrong number of slots".into());
        }
        vehicle.slots = stored
            .slots
            .into_iter()
            .map(|slot| decode_stack(slot, catalog))
            .collect::<std::result::Result<_, _>>()?;
        vehicle.load = vehicle.signal(catalog)?;
        vehicle.velocity = stored.velocity_bits.map(f64::from_bits);
        vehicle.push = stored.push_bits.map(f64::from_bits);
        if position_chunk(position)? != data.chunk {
            return Err("Vehicle record has an invalid place".into());
        }
        vehicle.pitch = pitch;
        // A world must open even if a number in it is not one.
        vehicle.tame();
        vehicle.on_ground = stored.on_ground;
        vehicle.flipped = stored.flipped;
        vehicle.name = stored.name;
        vehicle.enabled = stored.enabled;
        vehicle.fuel = stored.fuel.clamp(0, 32_000);
        vehicle.fuse = stored.fuse.clamp(-1, 32_000);
        vehicle.mobs = stored.mobs;
        vehicle.mobs.truncate(kind.seats());
        vehicle.away = stored.away;
        Ok(vehicle)
    }

    pub(crate) fn bounds(&self) -> Aabb {
        self.bounds_at(self.position)
    }

    pub(crate) fn bounds_at(&self, [x, y, z]: [f64; 3]) -> Aabb {
        let [width, height] = self.kind.size();
        let half = width / 2.0;
        Aabb {
            min: [x - half, y, z - half],
            max: [x + half, y + height, z + half],
        }
    }

    /// Where the feet of a passenger are. `sunk` is how far the passenger sits
    /// below the seat.
    pub(crate) fn seat(&self, index: usize, riders: usize, sunk: f64, animal: bool) -> [f64; 3] {
        let forward = match (self.kind.boat(), self.kind.seats(), riders) {
            (false, ..) => 0.0,
            (true, 1, _) => 0.15,
            (true, _, 0 | 1) => 0.0,
            _ => {
                let place = if index == 0 { 0.2 } else { -0.6 };
                if animal { place + 0.2 } else { place }
            }
        };
        let (sin, cos) = f64::from(self.yaw).to_radians().sin_cos();
        [
            self.position[0] - forward * sin,
            self.position[1] + self.kind.seat_height() - sunk,
            self.position[2] + forward * cos,
        ]
    }

    /// Shakes it. Returns whether the blow was enough to break it.
    pub(crate) fn strike(&mut self, amount: f32) -> bool {
        self.hurt_side = -self.hurt_side;
        self.hurt_time = 10;
        self.damage += amount * 10.0;
        self.damage > STRENGTH
    }

    /// Where it gets to on a way of this length, without anything else changing.
    pub(crate) fn probe(
        &mut self,
        ground: &Ground,
        way: [f64; 3],
        scratch: &mut Vec<Aabb>,
    ) -> Result<bool> {
        self.shift(ground, way, scratch)
    }

    /// Brings numbers from outside into a range that the simulation can take.
    pub(crate) fn tame(&mut self) {
        let known = |value: f64, limit: f64| {
            if value.is_finite() {
                value.clamp(-limit, limit)
            } else {
                0.0
            }
        };
        self.velocity = self.velocity.map(|speed| known(speed, FASTEST));
        self.push = self.push.map(|way| known(way, 1000.0));
        let turned = |angle: f32| {
            if angle.is_finite() {
                angle % 360.0
            } else {
                0.0
            }
        };
        self.yaw = turned(self.yaw);
        self.pitch = turned(self.pitch);
    }

    /// Nobody gets into a boat that has been under water for so long.
    pub(crate) fn sunken(&self) -> bool {
        self.kind.boat() && self.float.sunk >= DROWNED
    }

    /// Lights the fuse of a cart with TNT.
    pub(crate) fn prime(&mut self) -> bool {
        let fresh = self.kind.body() == Body::TntCart && self.fuse < 0;
        if fresh {
            self.fuse = 80;
        }
        fresh
    }

    /// Whether so fast that a cart with TNT does not survive a blow.
    pub(crate) fn rushing(&self) -> bool {
        self.velocity[0].powi(2) + self.velocity[2].powi(2) >= 0.01
    }

    /// The power with which a cart with TNT bursts.
    fn power(&self, speed: f64) -> f32 {
        let luck = crate::loot::Dice::random().unit();
        (4.0 + luck * 1.5 * speed.min(5.0)) as f32
    }

    /// One tick of movement. Returns nothing where the land is not loaded.
    pub(crate) fn step(
        &mut self,
        ground: &Ground,
        steering: Steering,
        ridden: bool,
        scratch: &mut Vec<Aabb>,
    ) -> Result<Option<Event>> {
        if !ground.loaded(self.position) {
            return Ok(None);
        }
        let mut event = Event::default();
        self.hurt_time = (self.hurt_time - 1).max(0);
        self.damage = (self.damage - 1.0).max(0.0);
        if self.position[1] < f64::from(ground.floor() - 64) {
            event.gone = true;
            return Ok(Some(event));
        }
        let moved = if self.kind.boat() {
            self.sail(ground, steering, scratch)?
        } else {
            self.roll(ground, steering, ridden, &mut event, scratch)?
        };
        if !moved {
            return Ok(None);
        }
        if self.kind.boat() && self.float.sunk >= DROWNED {
            event.ejects = true;
        }
        if ground.lava(self.bounds()) {
            // Lava hurts twice a second and quickly wins.
            self.burning = self.burning.saturating_add(1);
            if self.burning % 10 == 1 && self.strike(4.0) {
                if self.kind.body() == Body::TntCart {
                    event.primed |= self.prime();
                    self.fuse = self.fuse.min(20);
                } else {
                    event.gone = true;
                }
            }
        } else {
            self.burning = 0;
        }
        Ok(Some(event))
    }

    pub(crate) fn metadata(&self, id: i32) -> Bytes {
        let mut packet = vec![101];
        put_varint(id, &mut packet);
        for (index, value) in [(8, self.hurt_time), (9, self.hurt_side)] {
            packet.extend_from_slice(&[index, 1]);
            put_varint(value, &mut packet);
        }
        packet.extend_from_slice(&[10, 3]);
        packet.extend_from_slice(&self.damage.to_be_bytes());
        if self.kind.boat() {
            packet.extend_from_slice(&[11, 8, u8::from(self.paddles[0])]);
            packet.extend_from_slice(&[12, 8, u8::from(self.paddles[1])]);
        }
        if self.kind.body() == Body::FurnaceCart {
            packet.extend_from_slice(&[13, 8, u8::from(self.fuel > 0)]);
        }
        let mut text = Vec::new();
        if let Some(name) = &self.name
            && zerqon_inventory::encode_text(name, &mut text).is_ok()
        {
            packet.extend_from_slice(&[2, 6, 1]);
            packet.append(&mut text);
        }
        packet.push(255);
        packet.into()
    }

    pub(crate) fn appear(&self, id: i32, uuid: Uuid, type_id: i32) -> Result<[Bytes; 2]> {
        let velocity = self.velocity;
        let added = entity_packets::add_entity_with_motion(
            id,
            uuid,
            type_id,
            self.position,
            velocity,
            self.yaw,
            self.pitch,
        )?;
        Ok([added.into(), self.metadata(id)])
    }

    /// Finds out again how much of the hold is full.
    pub(crate) fn weigh(&mut self, catalog: &ItemCatalog) -> Result<()> {
        self.load = self.signal(catalog)?;
        Ok(())
    }

    fn signal(&self, catalog: &ItemCatalog) -> Result<u8> {
        let mut filled = 0.0_f32;
        for stack in self.slots.iter().flatten() {
            let most = catalog.effective_max_stack(stack)?.max(1);
            filled += f32::from(stack.count()) / f32::from(most);
        }
        if filled <= 0.0 {
            return Ok(0);
        }
        Ok((filled / self.slots.len().max(1) as f32 * 14.0).floor() as u8 + 1)
    }
}

pub(crate) fn passengers(vehicle: i32, riders: &[Rider]) -> Bytes {
    let mut packet = vec![109];
    put_varint(vehicle, &mut packet);
    put_varint(riders.len() as i32, &mut packet);
    for rider in riders {
        put_varint(rider.id(), &mut packet);
    }
    packet.into()
}

/// Puts a boat back where the server has it.
pub(crate) fn move_vehicle(vehicle: &Vehicle) -> Bytes {
    let mut packet = vec![58];
    for value in vehicle.position {
        packet.extend_from_slice(&value.to_be_bytes());
    }
    packet.extend_from_slice(&vehicle.yaw.to_be_bytes());
    packet.extend_from_slice(&vehicle.pitch.to_be_bytes());
    packet.into()
}

#[cfg(test)]
mod tests;
