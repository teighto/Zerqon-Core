use crate::{entity_packets, game_mode::GameMode};
use bytes::Bytes;
use std::collections::{BTreeMap, BTreeSet};
use std::sync::{
    Arc, Mutex,
    atomic::{AtomicBool, AtomicI32, AtomicU64, Ordering},
};
use tokio::sync::{mpsc, watch};
use uuid::Uuid;
pub use zerqon_world::Dimension;

#[cfg(test)]
mod tracking_review;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct InventoryRevision {
    pub uuid: Uuid,
    pub entity_id: i32,
    pub generation: u64,
}
#[derive(Clone, Debug, Default)]
pub struct PacketBatch {
    packets: Vec<Bytes>,
    shared: Option<Box<SharedPackets>>,
    inventory_revision: Option<InventoryRevision>,
    close: bool,
}

/// A dense crowd omits the local entity from one shared sequence. Overlapping
/// views select indices in a common frame table. Observer-specific messages
/// (including removals) always precede the shared portion.
#[derive(Clone, Debug)]
struct SharedPackets {
    packets: Arc<[Bytes]>,
    selection: Selection,
    contiguous: std::sync::OnceLock<Vec<Bytes>>,
}

#[derive(Clone, Debug)]
enum Selection {
    Omit(std::ops::Range<usize>),
    Include(Vec<u64>),
}

impl PartialEq for PacketBatch {
    fn eq(&self, other: &Self) -> bool {
        self.close == other.close
            && self.inventory_revision == other.inventory_revision
            && self.wire_packets().eq(other.wire_packets())
    }
}
impl Eq for PacketBatch {}

impl PacketBatch {
    fn shared(prefix: Vec<Bytes>, packets: &Arc<[Bytes]>, omit: std::ops::Range<usize>) -> Self {
        Self::selected(prefix, packets, Selection::Omit(omit))
    }

    fn selected(prefix: Vec<Bytes>, packets: &Arc<[Bytes]>, selection: Selection) -> Self {
        Self {
            packets: prefix,
            shared: Some(Box::new(SharedPackets {
                packets: Arc::clone(packets),
                selection,
                contiguous: std::sync::OnceLock::new(),
            })),
            ..Self::default()
        }
    }
    pub(crate) fn wire_packets(&self) -> impl Iterator<Item = &Bytes> {
        let (mut before, mut after, mut indices) = (&[][..], &[][..], &[][..]);
        let packets = self.shared.as_ref().map_or(&[][..], |shared| {
            match &shared.selection {
                Selection::Omit(omit) => {
                    before = &shared.packets[..omit.start];
                    after = &shared.packets[omit.end..];
                }
                Selection::Include(list) => indices = list.as_slice(),
            }
            shared.packets.as_ref()
        });
        self.packets
            .iter()
            .chain(before)
            .chain(after)
            .chain(indices.iter().enumerate().flat_map(move |(word, &mask)| {
                let mut bits = mask;
                std::iter::from_fn(move || {
                    if bits == 0 {
                        return None;
                    }
                    let index = word * 64 + bits.trailing_zeros() as usize;
                    bits &= bits - 1;
                    Some(&packets[index])
                })
            }))
    }
    pub fn closing(packet: Bytes) -> Self {
        Self {
            packets: vec![packet],
            shared: None,
            inventory_revision: None,
            close: true,
        }
    }
    pub fn closes(&self) -> bool {
        self.close
    }
    pub fn inventory_revision(&self) -> Option<InventoryRevision> {
        self.inventory_revision
    }
    pub fn with_inventory_revision(mut self, revision: InventoryRevision) -> Self {
        self.inventory_revision = Some(revision);
        self
    }
}
impl From<Vec<Bytes>> for PacketBatch {
    fn from(packets: Vec<Bytes>) -> Self {
        Self {
            packets,
            shared: None,
            inventory_revision: None,
            close: false,
        }
    }
}
impl std::ops::Deref for PacketBatch {
    type Target = Vec<Bytes>;
    fn deref(&self) -> &Self::Target {
        match &self.shared {
            None => &self.packets,
            Some(shared) => shared
                .contiguous
                .get_or_init(|| self.wire_packets().cloned().collect()),
        }
    }
}
impl IntoIterator for PacketBatch {
    type Item = Bytes;
    type IntoIter = std::vec::IntoIter<Bytes>;
    fn into_iter(self) -> Self::IntoIter {
        if self.shared.is_none() {
            self.packets.into_iter()
        } else {
            self.wire_packets().cloned().collect::<Vec<_>>().into_iter()
        }
    }
}

#[derive(Clone, Debug)]
pub struct PlayerSnapshot {
    pub uuid: Uuid,
    pub id: i32,
    pub name: String,
    pub position: Position,
    pub dimension: Dimension,
    /// Touches nothing in the world.
    pub spectator: bool,
}

#[derive(Clone, Debug)]
pub struct Identity {
    pub uuid: Uuid,
    pub name: String,
    pub properties: Vec<(String, String, Option<String>)>,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Position {
    pub xyz: [f64; 3],
    pub yaw: f32,
    pub pitch: f32,
    pub on_ground: bool,
}
#[derive(Clone, Copy)]
pub(crate) struct EnvironmentTarget {
    pub uuid: Uuid,
    pub id: i32,
    pub dimension: Dimension,
    pub xyz: [f64; 3],
    pub survival: bool,
}

impl Default for Position {
    fn default() -> Self {
        Self {
            xyz: [0.5, 64.0, 0.5],
            yaw: 0.0,
            pitch: 0.0,
            on_ground: true,
        }
    }
}

#[derive(Debug, thiserror::Error, PartialEq)]
pub enum PlayerError {
    #[error("player is already connected")]
    Duplicate,
    #[error("player capacity reached")]
    Capacity,
    #[error("invalid player position or identity")]
    Invalid,
    #[error("player registry unavailable")]
    Unavailable,
}

pub struct EntityIds(AtomicI32);
impl Default for EntityIds {
    fn default() -> Self {
        Self(AtomicI32::new(1))
    }
}
impl EntityIds {
    pub fn advance_past(&self, id: i32) -> Result<(), PlayerError> {
        if id < 0 {
            return Err(PlayerError::Invalid);
        }
        let next = id.checked_add(1).ok_or(PlayerError::Capacity)?;
        self.0.fetch_max(next, Ordering::Relaxed);
        Ok(())
    }
    pub fn next(&self) -> Result<i32, PlayerError> {
        self.next_of(1)
    }
    /// The first of several numbers in a row.
    pub fn next_of(&self, count: i32) -> Result<i32, PlayerError> {
        self.0
            .fetch_update(Ordering::Relaxed, Ordering::Relaxed, |id| {
                id.checked_add(count)
            })
            .map_err(|_| PlayerError::Capacity)
    }
}

type EquipmentWear = (Uuid, i32, u32, Option<(u8, u32)>);
struct Player {
    effects: Effects,
    dimension: Dimension,
    // The center in the client's current chunk stream can lag behind movement.
    chunk_center: (i32, i32),
    travel: Option<Dimension>,
    sleep: Option<[i32; 3]>,
    wake: watch::Sender<Option<Position>>,
    identity: Identity,
    id: i32,
    position: Position,
    active: bool,
    outbound: mpsc::Sender<PacketBatch>,
    disconnect: watch::Sender<bool>,
    equipment: Option<Bytes>,
    profile: Bytes,
    /// The name in the player list that a plugin chose, as NBT.
    list_name: Option<Bytes>,
    latency: i32,
    game_mode: GameMode,
    health: f32,
    invulnerable_until: std::time::Instant,
    spawn_revision: u64,
    sneaking: bool,
    /// The pressed keys, as the client reports them.
    keys: u8,
    ride: Option<riding::Ride>,
    sprinting: bool,
    falling: bool,
    gliding: bool,
    hunger: crate::hunger::Hunger,
    use_flags: u8,
    last_attack: Option<u64>,
    last_swing: Option<u64>,
    armor: ArmorStats,
    armor_wear: u32,
    guard: shield::Guard,
    air: i32,
    air_shown: i32,
    fire_ticks: i32,
    frozen_ticks: u8,
    frost_slowdown: u8,
    freeze_phase: u8,
    eyes_in_water: bool,
    flags_shown: u8,
    death: DeathStage,
    /// The player who struck the last blow.
    killer: Option<String>,
    /// The same or a mob, as others count it.
    slayer: Option<crate::deeds::Being>,
    /// The entity whose eyes a spectator uses.
    camera: Option<i32>,
    /// Attributes from commands and equipment, all of them, and those that the
    /// client knows.
    worn: Sheet,
    sheet: Sheet,
    told: Sheet,
    tally: tally::Tally,
}
/// Every kind of damage only sets the health to zero. One place then handles
/// the death, so that no cause can forget about the items.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
enum DeathStage {
    #[default]
    Unhandled,
    /// Joined with no health left: the death was announced in another session.
    Restored,
    Settled,
}
/// A melee hit between players, as it was when the attacker clicked.
struct Blow {
    attacker: (Uuid, i32),
    victim: (Uuid, i32),
    dimension: Dimension,
    origin: Position,
    sprinting: bool,
    name: String,
    weapon: ArmorStats,
    strength: f32,
    /// Levels of knockback.
    push: f64,
    critical: bool,
    /// Only a part of a blow that somebody else took.
    swept: bool,
}
pub(crate) struct Death {
    pub player: PlayerSnapshot,
    pub notify: bool,
    /// Another player who caused it.
    pub killer: Option<String>,
    pub slayer: Option<crate::deeds::Being>,
}
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Surroundings {
    pub eyes_in_water: bool,
    pub in_water: bool,
    pub in_lava: bool,
    pub in_powder_snow: bool,
    pub frost_support: bool,
    pub fire: u8,
    pub cactus: bool,
    pub hot_floor: bool,
    pub in_wall: bool,
    pub below_world: bool,
    /// What the world border takes from the player in one hit.
    pub border_damage: f32,
}

const MAX_AIR: i32 = 300;
const FULLY_FROZEN: u8 = 140;
const FREEZE_DAMAGE_INTERVAL: u8 = 40;

fn frozen_packet(id: i32, ticks: u8) -> Bytes {
    let mut packet = vec![101];
    zerqon_protocol::codec::put_varint(id, &mut packet);
    // Entity.DATA_TICKS_FROZEN in 26.3 uses the INT serializer.
    packet.extend_from_slice(&[7, 1]);
    zerqon_protocol::codec::put_varint(i32::from(ticks), &mut packet);
    packet.push(255);
    packet.into()
}

fn air_packet(id: i32, air: i32) -> Bytes {
    let mut packet = vec![101];
    zerqon_protocol::codec::put_varint(id, &mut packet);
    packet.extend_from_slice(&[1, 1]);
    zerqon_protocol::codec::put_varint(air, &mut packet);
    packet.push(255);
    packet.into()
}

fn shared_flags(player: &Player) -> u8 {
    u8::from(player.fire_ticks > 0)
        | if player.effects.has(13) || player.game_mode == GameMode::Spectator {
            0x20
        } else {
            0
        }
        | if player.effects.has(23) { 0x40 } else { 0 }
        | if player.sneaking { 0x02 } else { 0 }
        | if player.sprinting { 0x08 } else { 0 }
        | if player.gliding { 0x80 } else { 0 }
}

fn flags_packets(player: &Player) -> Vec<Bytes> {
    player_flag_packets(player.id, shared_flags(player), player.sleep.is_some())
}

/// Damage that no entity dealt, with everything the clients see of it.
fn hurt_by_surroundings(
    player: &mut Player,
    (amount, kind, armored): (f32, &'static str, bool),
    now: std::time::Instant,
    (own, others): (&mut Vec<Bytes>, &mut Vec<Bytes>),
    deaths: &mut Vec<String>,
) {
    let special = if matches!(kind, "in_fire" | "on_fire" | "lava" | "hot_floor") {
        player.armor.fire_protection
    } else {
        0
    };
    let amount = if armored {
        wear_armor_with(player, amount, special)
    } else if kind != "out_of_world" {
        player.reduce_damage(player.armor.enchanted(amount, special))
    } else {
        amount
    };
    player.health = (player.health - amount).max(0.0);
    player.invulnerable_until = now + std::time::Duration::from_millis(500);
    player.hunger.exhaust(0.1);
    let hurt = Bytes::from(entity_packets::hurt(
        player.id,
        &format!("minecraft:{kind}"),
        None,
    ));
    own.push(player.health_packet());
    own.push(hurt.clone());
    others.push(entity_packets::mob_health(player.id, player.health).into());
    others.push(hurt);
    if player.health == 0.0 {
        let message = environment_death(kind, &player.identity.name);
        own.push(crate::blast_packets::combat_kill(player.id, &message).into());
        deaths.push(message);
    }
}

fn environment_death(kind: &str, name: &str) -> String {
    match kind {
        "drown" => format!("{name} drowned"),
        "freeze" => format!("{name} froze to death"),
        "lava" => format!("{name} tried to swim in lava"),
        "in_fire" => format!("{name} went up in flames"),
        "on_fire" => format!("{name} burned to death"),
        "cactus" => format!("{name} was pricked to death"),
        "hot_floor" => format!("{name} discovered the floor was lava"),
        "in_wall" => format!("{name} suffocated in a wall"),
        "outside_border" => format!("{name} left the confines of this world"),
        _ => format!("{name} fell out of the world"),
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct ArmorStats {
    pub defense: f32,
    pub toughness: f32,
    pub knockback_resistance: f32,
    pub worn: bool,
    pub freeze_immune: bool,
    pub elytra: bool,
    pub shield_slots: [Option<u8>; 2],
    pub axe: bool,
    pub protection: u8,
    pub fire_protection: u8,
    pub blast_protection: u8,
    pub projectile_protection: u8,
    pub feather_falling: u8,
    pub sharpness: u8,
    pub smite: u8,
    pub bane: u8,
    pub looting: u8,
    pub sword: bool,
    pub fire_aspect: u8,
    pub knockback: u8,
}

impl ArmorStats {
    pub fn absorb(self, amount: f32) -> f32 {
        let defense = self.defense.clamp(0.0, 30.0);
        if defense <= 0.0 {
            return amount;
        }
        let toughness = self.toughness.clamp(0.0, 20.0);
        let protection = (defense - amount / (2.0 + toughness / 4.0)).clamp(defense * 0.2, 20.0);
        amount * (1.0 - protection / 25.0)
    }
    pub fn knockback(self) -> f64 {
        f64::from(1.0 - self.knockback_resistance.clamp(0.0, 1.0))
    }
}

fn wear_armor(player: &mut Player, amount: f32) -> f32 {
    wear_armor_with(player, amount, 0)
}

fn wear_armor_with(player: &mut Player, amount: f32, special: u8) -> f32 {
    if player.armor.worn {
        let wear = ((amount / 4.0).floor() as u32).max(1);
        player.armor_wear = player.armor_wear.saturating_add(wear).min(4096);
    }
    player.reduce_damage(player.armor.enchanted(player.armor.absorb(amount), special))
}

fn movement_pose(id: i32, flags: u8) -> Bytes {
    let mut pose = vec![101];
    zerqon_protocol::codec::put_varint(id, &mut pose);
    let value = if flags & 0x80 != 0 {
        1
    } else if flags & 0x02 != 0 {
        5
    } else {
        0
    };
    pose.extend_from_slice(&[6, 20, value, 255]);
    pose.into()
}

fn player_flag_packets(id: i32, flags: u8, sleeping: bool) -> Vec<Bytes> {
    let mut state = vec![101];
    zerqon_protocol::codec::put_varint(id, &mut state);
    state.extend_from_slice(&[0, 0, flags, 255]);
    let mut packets = Vec::with_capacity(2);
    packets.push(state.into());
    // The bed metadata owns the pose until wake-up.
    if !sleeping {
        packets.push(movement_pose(id, flags));
    }
    packets
}

#[derive(Clone)]
struct ReplicatedPlayer {
    dimension: Dimension,
    sleep: Option<[i32; 3]>,
    id: i32,
    position: Position,
    equipment: Option<Bytes>,
    profile: Bytes,
    latency: i32,
    health: f32,
    shared_flags: u8,
    use_flags: u8,
    spawn_revision: u64,
}
use crate::attributes::{self as a, Sheet};
use zerqon_inventory::{Modifier, Operation};
mod effects;
mod guard_hits;
mod personal;
mod plugin_view;
pub(crate) mod ranged;
pub(crate) mod riding;
mod shield;
mod tally;
pub(crate) mod throwables;
mod tracking;
mod vitals;
pub(crate) use effects::{EffectChange, Effects};
pub(crate) use guard_hits::Hit;
impl Player {
    /// Burns for that long, unless it burns longer already.
    fn ignite(&mut self, ticks: i32) {
        let time = f64::from(ticks) * self.sheet.value(a::BURNING_TIME);
        self.fire_ticks = self.fire_ticks.max(time.ceil() as i32);
    }

    fn max_health(&self) -> f32 {
        self.sheet.value(a::MAX_HEALTH) as f32
    }

    /// Works out the attributes again. Returns what the client has to learn.
    fn settle_attributes(&mut self) -> Vec<Bytes> {
        let mut sheet = self.worn.clone();
        self.effects.modify(&mut sheet);
        if self.frost_slowdown > 0 {
            let fraction = f32::from(self.frost_slowdown) / f32::from(FULLY_FROZEN);
            let amount = f64::from(-0.05_f32 * fraction);
            let frost = Modifier::new("minecraft:powder_snow", amount, Operation::AddValue);
            sheet.add(a::MOVEMENT_SPEED, frost);
        }
        self.sheet = sheet;
        self.armor.defense = self.sheet.value(a::ARMOR) as f32;
        self.armor.toughness = self.sheet.value(a::ARMOR_TOUGHNESS) as f32;
        self.armor.knockback_resistance = self.sheet.value(a::KNOCKBACK_RESISTANCE) as f32;
        // Before the player is in the world, the equipment is not known yet.
        if !self.active {
            return Vec::new();
        }
        let mut packets = Vec::new();
        let changed = self.sheet.changed(&self.told);
        if !changed.is_empty() {
            packets.push(self.sheet.packet(self.id, &changed));
            self.told = self.sheet.clone();
        }
        if self.health > self.max_health() {
            self.health = self.max_health();
            packets.push(self.health_packet());
        }
        packets
    }

    fn strike(
        &self,
        tick: u64,
        against: Option<zerqon_entities::MobKind>,
        world: &impl zerqon_entities::WorldQuery,
    ) -> crate::combat::Strike {
        let speed = self.sheet.value(a::ATTACK_SPEED) as f32;
        let base = self.sheet.value(a::ATTACK_DAMAGE) as f32;
        let strength = crate::combat::attack_strength(self.last_attack, tick, speed);
        let critical = strength > 0.9
            && self.falling
            && !self.gliding
            && !self.position.on_ground
            && !self.sprinting
            && !self.effects.has(14)
            && {
                let [x, y, z] = self.position.xyz.map(|value| value.floor() as i32);
                !world.water_at(x, y, z) && !world.climbable_at(x, y, z)
            };
        let normal = base * (0.2 + strength * strength * 0.8);
        let weapon = self.armor;
        let sharp = |against: Option<zerqon_entities::MobKind>| {
            let mut bonus = 0.0;
            if weapon.sharpness > 0 {
                bonus += 0.5 * (1.0 + f32::from(weapon.sharpness));
            }
            if against.is_some_and(|kind| kind.undead()) {
                bonus += 2.5 * f32::from(weapon.smite);
            }
            if against.is_some_and(|kind| kind.arthropod()) {
                bonus += 2.5 * f32::from(weapon.bane);
            }
            bonus * strength
        };
        let amount = if critical {
            normal * 1.5 + sharp(against)
        } else {
            normal + sharp(against)
        };
        let strong = strength > 0.9;
        let sweeps = strong
            && weapon.sword
            && !critical
            && !self.sprinting
            && self.position.on_ground
            && !self.falling;
        let ratio = self.sheet.value(a::SWEEPING) as f32;
        crate::combat::Strike {
            strength,
            critical,
            amount,
            weapon,
            push: 0.5 * self.knockback() + if strong && self.sprinting { 0.5 } else { 0.0 },
            yaw: self.position.yaw,
            sweep: sweeps.then(|| (1.0 + ratio * amount) * strength + sharp(None)),
        }
    }
    /// How hard blows push, from the attribute and the enchantment.
    fn knockback(&self) -> f64 {
        self.sheet.value(a::ATTACK_KNOCKBACK) + f64::from(self.armor.knockback)
    }

    /// Alive in this world and noticed by it, unlike a spectator.
    fn present_in(&self, dimension: Dimension) -> bool {
        self.active
            && self.health > 0.0
            && self.dimension == dimension
            && self.game_mode != GameMode::Spectator
    }

    /// The game mode, the eyes and how far the player reaches.
    fn combat_pose(&self, id: i32) -> Option<(GameMode, [f64; 3], f64)> {
        if self.id != id || !self.active || self.health <= 0.0 || self.sleep.is_some() {
            return None;
        }
        let mut eye = self.position.xyz;
        // Avatar dimensions in 26.3 are floats, even though positions are doubles.
        eye[1] += f64::from(if self.gliding {
            0.4_f32
        } else if self.sneaking {
            1.27_f32
        } else {
            1.62_f32
        });
        Some((self.game_mode, eye, self.sheet.value(a::ENTITY_RANGE)))
    }

    fn combat_size(&self) -> (f64, f64) {
        let (width, height) = if self.sleep.is_some() {
            (0.2_f32, 0.2_f32)
        } else if self.gliding {
            (0.6, 0.6)
        } else if self.sneaking {
            (0.6, 1.5)
        } else {
            (0.6, 1.8)
        };
        (f64::from(width), f64::from(height))
    }

    fn saved_location(&self) -> crate::player_record::SavedLocation {
        crate::player_record::SavedLocation {
            xyz: self.position.xyz,
            yaw: self.position.yaw,
            pitch: self.position.pitch,
            health: self.health,
            max_health: self.max_health(),
            effects: self.effects.clone(),
            hunger: self.hunger,
            dimension: self.dimension,
        }
    }

    fn health_packet(&self) -> Bytes {
        entity_packets::health(
            self.health,
            i32::from(self.hunger.level),
            self.hunger.saturation,
        )
        .into()
    }
}
pub struct Players {
    pub(crate) rules: crate::runtime::rules::Rules,
    inner: Mutex<BTreeMap<Uuid, Player>>,
    replicated: Mutex<tracking::Frame>,
    tracking_dirty: AtomicBool,
    guard: guard_hits::HitGuard,
    personal: Mutex<personal::Personal>,
    board: Mutex<crate::scoreboard::Board>,
    counted: tally::Counted,
    capacity: usize,
    radius: f64,
    player_type: i32,
    ids: Arc<EntityIds>,
    difficulty: std::sync::atomic::AtomicU8,
    ticks: AtomicU64,
    stalls: Mutex<crate::mobs::Stalls>,
}
pub struct PlayerHandle {
    players: Arc<Players>,
    uuid: Uuid,
    id: i32,
}

fn player_snapshot(player: &Player) -> PlayerSnapshot {
    PlayerSnapshot {
        uuid: player.identity.uuid,
        id: player.id,
        name: player.identity.name.clone(),
        position: player.position,
        dimension: player.dimension,
        spectator: player.game_mode == GameMode::Spectator,
    }
}

impl Players {
    pub(crate) fn stalls(&self) -> std::sync::MutexGuard<'_, crate::mobs::Stalls> {
        self.stalls
            .lock()
            .unwrap_or_else(|error| error.into_inner())
    }

    fn mutually_visible(&self, mut positions: impl Iterator<Item = (Dimension, Position)>) -> bool {
        let Some((dimension, first)) = positions.next() else {
            return false;
        };
        let [mut min_x, _, mut min_z] = first.xyz;
        let (mut max_x, mut max_z) = (min_x, min_z);
        positions.all(|(world, position)| {
            let [x, _, z] = position.xyz;
            min_x = min_x.min(x);
            max_x = max_x.max(x);
            min_z = min_z.min(z);
            max_z = max_z.max(z);
            world == dimension && max_x - min_x <= self.radius && max_z - min_z <= self.radius
        })
    }

    pub(crate) fn environment_targets(&self) -> Result<Vec<EnvironmentTarget>, PlayerError> {
        let inner = self.inner.lock().map_err(|_| PlayerError::Unavailable)?;
        Ok(inner
            .values()
            .filter(|p| {
                // Creative players do not need terrain samples. They can still
                // fall into the void or need a reset after changing modes.
                p.active
                    && p.health > 0.0
                    && (p.game_mode.mortal()
                        || p.position.xyz[1] < f64::from(p.dimension.min_y() - 64)
                        || p.air != MAX_AIR
                        || p.air_shown != MAX_AIR
                        || p.fire_ticks > 0
                        || p.frozen_ticks > 0
                        || p.flags_shown != shared_flags(p))
            })
            .map(|p| EnvironmentTarget {
                uuid: p.identity.uuid,
                id: p.id,
                dimension: p.dimension,
                xyz: p.position.xyz,
                survival: p.game_mode.mortal(),
            })
            .collect())
    }

    pub fn sleep_pose(
        &self,
        uuid: Uuid,
        id: i32,
        bed: Option<[i32; 3]>,
    ) -> Result<(), PlayerError> {
        let mut inner = self.inner.lock().map_err(|_| PlayerError::Unavailable)?;
        let Some(p) = inner.get_mut(&uuid).filter(|p| p.id == id) else {
            return Ok(());
        };
        if p.sleep == bed {
            return Ok(());
        }
        if bed.is_some() {
            self.deeds.count(uuid, "sleep_in_bed", 1);
            self.deeds.tell(uuid, crate::deeds::Deed::Slept);
        }
        p.sleep = bed;
        let pos = p.position;
        let dimension = p.dimension;
        let mut packets = vec![Bytes::from(entity_packets::sleep_pose(id, bed))];
        if bed.is_none() && p.sneaking {
            packets.push(movement_pose(id, shared_flags(p)));
        }
        for observer in inner
            .values()
            .filter(|p| p.active && p.dimension == dimension && self.visible(p.position, pos))
        {
            enqueue(observer, packets.clone());
        }
        self.tracking_dirty.store(true, Ordering::Relaxed);
        Ok(())
    }
    pub fn wake_at(&self, uuid: Uuid, id: i32, exit: Option<Position>) -> Result<(), PlayerError> {
        self.sleep_pose(uuid, id, None)?;
        let mut inner = self.inner.lock().map_err(|_| PlayerError::Unavailable)?;
        if let Some(p) = inner
            .get_mut(&uuid)
            .filter(|p| p.id == id && p.active && p.health > 0.0)
        {
            let exit = exit.unwrap_or(p.position);
            p.position = exit;
            p.wake.send_replace(Some(exit));
            self.tracking_dirty.store(true, Ordering::Relaxed);
        }
        Ok(())
    }
    pub fn change_game_mode(&self, uuid: Uuid, id: i32, mode: GameMode) -> Result<(), PlayerError> {
        {
            let mut inner = self.inner.lock().map_err(|_| PlayerError::Unavailable)?;
            let player = inner
                .get_mut(&uuid)
                .filter(|p| p.id == id && p.active)
                .ok_or(PlayerError::Unavailable)?;
            player.game_mode = mode;
            player.gliding = false;
            if player.camera.take().is_some() {
                enqueue(player, vec![personal::camera_packet(id)]);
            }
            player.profile = profile_packet(&player.identity, mode, player.list_name.as_deref());
        }
        // Others may have to lose or get back the sight of a spectator.
        self.tracking_dirty.store(true, Ordering::Relaxed);
        let mut tab = vec![71, 4, 1];
        tab.extend_from_slice(uuid.as_bytes());
        zerqon_protocol::codec::put_varint(i32::from(mode), &mut tab);
        self.broadcast(tab.into())?;
        self.dispatch_batches(vec![(
            uuid,
            id,
            vec![
                crate::packets::game_event(3, i32::from(mode) as f32).into(),
                crate::packets::abilities(mode, false).into(),
            ],
        )])?;
        Ok(())
    }
    pub fn saved_location(
        &self,
        uuid: Uuid,
        id: i32,
    ) -> Result<crate::player_record::SavedLocation, PlayerError> {
        let inner = self.inner.lock().map_err(|_| PlayerError::Unavailable)?;
        let player = inner
            .get(&uuid)
            .filter(|player| player.id == id)
            .ok_or(PlayerError::Unavailable)?;
        Ok(player.saved_location())
    }

    /// Periodic saves may race a disconnect or a new connection for the same UUID.
    pub(crate) fn active_saved_location(
        &self,
        uuid: Uuid,
        id: i32,
    ) -> Result<Option<crate::player_record::SavedLocation>, PlayerError> {
        let inner = self.inner.lock().map_err(|_| PlayerError::Unavailable)?;
        Ok(inner
            .get(&uuid)
            .filter(|player| player.active && player.id == id)
            .map(Player::saved_location))
    }
    pub(crate) fn is_sneaking(&self, uuid: Uuid, id: i32) -> Result<bool, PlayerError> {
        Ok(self
            .inner
            .lock()
            .map_err(|_| PlayerError::Unavailable)?
            .get(&uuid)
            .filter(|p| p.id == id)
            .is_some_and(|p| p.sneaking))
    }
    pub fn hunger_tick(&self) -> Result<(), PlayerError> {
        let difficulty = self.difficulty();
        let regen = self.rules.enabled(crate::runtime::rules::Rule::Regen);
        let tick = self.ticks.fetch_add(1, Ordering::Relaxed) + 1;
        let mut inner = self.inner.lock().map_err(|_| PlayerError::Unavailable)?;
        let mut updates = vitals::Updates::default();
        let mut starved = Vec::new();
        for player in inner.values_mut().filter(|p| p.active && p.health > 0.0) {
            player.tick_guard(&mut updates);
            player.tick_effects(tick, &mut updates, &mut starved);
            let max = player.max_health();
            if !player.game_mode.mortal() || player.health <= 0.0 {
                continue;
            }
            let before = (player.health, player.hunger.level, player.hunger.saturation);
            if regen && difficulty == crate::config::Difficulty::Peaceful {
                player.hunger.peaceful_tick(&mut player.health, max, tick);
            }
            player
                .hunger
                .tick(&mut player.health, max, difficulty, regen);
            let mut own = Vec::new();
            let mut others = Vec::new();
            if player.health == 0.0 {
                let message = format!("{} starved to death", player.identity.name);
                own.push(crate::blast_packets::combat_kill(player.id, &message).into());
                starved.push(message);
            }
            if before != (player.health, player.hunger.level, player.hunger.saturation) {
                own.push(player.health_packet());
            }
            if before.0 != player.health {
                others.push(entity_packets::mob_health(player.id, player.health).into());
                if before.0 > player.health {
                    let hurt =
                        Bytes::from(entity_packets::hurt(player.id, "minecraft:starve", None));
                    own.push(hurt.clone());
                    others.push(hurt);
                }
            }
            updates.record(player, own, others);
        }
        let starved = self.announced(starved)?;
        updates.publish(self, &inner, &starved);
        drop(inner);
        for message in starved {
            tracing::info!("[Chat] {message}");
        }
        Ok(())
    }
    pub fn environment_tick(
        &self,
        samples: &[(Uuid, i32, Surroundings)],
    ) -> Result<(), PlayerError> {
        if samples.is_empty() {
            return Ok(());
        }
        let now = std::time::Instant::now();
        let mut inner = self.inner.lock().map_err(|_| PlayerError::Unavailable)?;
        let mut updates = vitals::Updates::default();
        let mut deaths = Vec::new();
        for &(uuid, id, around) in samples {
            let Some(player) = inner
                .get_mut(&uuid)
                .filter(|p| p.id == id && p.active && p.health > 0.0)
            else {
                continue;
            };
            player.eyes_in_water = around.eyes_in_water;
            player.tally.wet = around.in_water;
            let survival = player.game_mode.mortal();
            if around.in_water || around.in_lava || player.effects.has(24) {
                player.gliding = false;
            }
            let mut hurt = None;
            let previous_frost = player.frozen_ticks;
            if around.below_world {
                hurt = Some((4.0, "out_of_world", false));
            }
            if survival {
                if around.border_damage > 0.0 {
                    hurt.get_or_insert((around.border_damage, "outside_border", false));
                }
                if around.eyes_in_water && !player.effects.has(12) && !player.effects.has(28) {
                    // Each level of Respiration makes losing air less likely.
                    let bonus = player.sheet.value(a::OXYGEN_BONUS);
                    let roll = f64::from(Uuid::new_v4().as_u128() as u32) / 4_294_967_296.0;
                    if bonus <= 0.0 || roll < 1.0 / (bonus + 1.0) {
                        player.air -= 1;
                    }
                    if player.air <= -20 {
                        player.air = 0;
                        hurt.get_or_insert((2.0, "drown", false));
                    }
                } else {
                    player.air = (player.air + 4).min(MAX_AIR);
                }
                if around.in_water || around.in_powder_snow {
                    player.fire_ticks = 0;
                }
                if around.in_lava && !player.effects.has(11) {
                    player.fire_ticks = player.fire_ticks.max(300);
                    hurt.get_or_insert((4.0, "lava", true));
                }
                if around.fire > 0 && !around.in_water && !player.effects.has(11) {
                    player.fire_ticks = player.fire_ticks.max(160);
                    hurt.get_or_insert((f32::from(around.fire), "in_fire", true));
                }
                if player.fire_ticks > 0 {
                    if player.fire_ticks % 20 == 0 && !player.effects.has(11) {
                        hurt.get_or_insert((1.0, "on_fire", false));
                    }
                    player.fire_ticks -= 1;
                }
                if around.cactus {
                    hurt.get_or_insert((1.0, "cactus", true));
                }
                if around.hot_floor
                    && player.position.on_ground
                    && !player.sneaking
                    && !player.effects.has(11)
                {
                    hurt.get_or_insert((1.0, "hot_floor", true));
                }
                if around.in_wall {
                    hurt.get_or_insert((1.0, "in_wall", false));
                }
                player.freeze_phase = (player.freeze_phase + 1) % FREEZE_DAMAGE_INTERVAL;
                player.frozen_ticks = if player.fire_ticks > 0 || around.in_lava || around.fire > 0
                {
                    0
                } else if around.in_powder_snow && !player.armor.freeze_immune {
                    (player.frozen_ticks + 1).min(FULLY_FROZEN)
                } else {
                    player.frozen_ticks.saturating_sub(2)
                };
                if player.frozen_ticks == FULLY_FROZEN && player.freeze_phase == 0 {
                    hurt.get_or_insert((1.0, "freeze", false));
                }
            } else {
                player.air = MAX_AIR;
                player.fire_ticks = 0;
                player.frozen_ticks = 0;
                player.freeze_phase = 0;
            }
            let mut own: Vec<Bytes> = Vec::new();
            let mut others: Vec<Bytes> = Vec::new();
            if player.frozen_ticks != previous_frost {
                let frost = frozen_packet(player.id, player.frozen_ticks);
                own.push(frost.clone());
                others.push(frost);
            }
            let slowdown = if around.frost_support {
                player.frozen_ticks
            } else {
                0
            };
            if slowdown != player.frost_slowdown {
                player.frost_slowdown = slowdown;
                own.extend(player.settle_attributes());
            }
            if player.air != player.air_shown {
                player.air_shown = player.air;
                own.push(air_packet(player.id, player.air));
            }
            if shared_flags(player) != player.flags_shown {
                player.flags_shown = shared_flags(player);
                let flags = flags_packets(player);
                own.push(flags[0].clone());
                others.extend(flags);
            }
            if let Some((amount, kind, armored)) = hurt
                && now >= player.invulnerable_until
                && match kind {
                    "drown" => self.rules.enabled(crate::runtime::rules::Rule::Drowning),
                    "freeze" => self.rules.enabled(crate::runtime::rules::Rule::Freeze),
                    "in_fire" | "on_fire" | "hot_floor" | "lava" => {
                        self.rules.enabled(crate::runtime::rules::Rule::Fire)
                    }
                    _ => true,
                }
            {
                if self.hits_wait() {
                    self.hold_hit(Hit {
                        victim: (uuid, id),
                        cause: guard_hits::cause(kind),
                        amount,
                        attacker: None,
                        land: Box::new(move |players, amount| {
                            players.surroundings_hurt((uuid, id), (amount, kind, armored))
                        }),
                    })?;
                } else {
                    let hurt = (amount, kind, armored);
                    let before = player.health;
                    hurt_by_surroundings(player, hurt, now, (&mut own, &mut others), &mut deaths);
                    self.tell_harm(player, kind, amount, before);
                }
            }
            updates.record(player, own, others);
        }
        let deaths = self.announced(deaths)?;
        updates.publish(self, &inner, &deaths);
        drop(inner);
        for message in deaths {
            tracing::info!("[Chat] {message}");
        }
        Ok(())
    }

    fn tell_harm(&self, player: &Player, kind: &str, amount: f32, before: f32) {
        let taken = Some(before - player.health);
        self.tell_hit(player, None, tally::blow(kind, amount, taken, None));
    }

    fn surroundings_hurt(
        &self,
        (uuid, id): (Uuid, i32),
        hurt: (f32, &'static str, bool),
    ) -> Result<(), PlayerError> {
        let mut inner = self.inner.lock().map_err(|_| PlayerError::Unavailable)?;
        let now = std::time::Instant::now();
        let Some(player) = inner.get_mut(&uuid).filter(|player| {
            player.id == id
                && player.active
                && player.health > 0.0
                && now >= player.invulnerable_until
        }) else {
            return Ok(());
        };
        let (mut own, mut others, mut deaths) = Default::default();
        let before = player.health;
        hurt_by_surroundings(player, hurt, now, (&mut own, &mut others), &mut deaths);
        self.tell_harm(player, hurt.1, hurt.0, before);
        let mut updates = vitals::Updates::default();
        updates.record(player, own, others);
        let deaths = self.announced(deaths)?;
        updates.publish(self, &inner, &deaths);
        Ok(())
    }

    pub fn exhaust(&self, uuid: Uuid, id: i32, amount: f32) -> Result<(), PlayerError> {
        let mut inner = self.inner.lock().map_err(|_| PlayerError::Unavailable)?;
        if let Some(player) = inner
            .get_mut(&uuid)
            .filter(|p| p.id == id && p.active && p.health > 0.0 && p.game_mode.mortal())
        {
            player.hunger.exhaust(amount);
        }
        Ok(())
    }
    #[cfg(test)]
    pub fn publish_meal(
        &self,
        uuid: Uuid,
        id: i32,
        hunger: crate::hunger::Hunger,
    ) -> Result<(), PlayerError> {
        let mut inner = self.inner.lock().map_err(|_| PlayerError::Unavailable)?;
        let player = inner
            .get_mut(&uuid)
            .filter(|p| p.id == id)
            .ok_or(PlayerError::Unavailable)?;
        player.hunger = hunger;
        enqueue(
            player,
            vec![
                entity_packets::entity_event(id, 9).into(),
                player.health_packet(),
            ],
        );
        Ok(())
    }
    pub fn set_use_flags(&self, uuid: Uuid, id: i32, flags: u8) -> Result<(), PlayerError> {
        let mut inner = self.inner.lock().map_err(|_| PlayerError::Unavailable)?;
        let player = inner
            .get_mut(&uuid)
            .filter(|p| p.id == id)
            .ok_or(PlayerError::Unavailable)?;
        player.guard.raised = None;
        player.guard.sync_release = false;
        if player.use_flags == flags {
            return Ok(());
        }
        player.use_flags = flags;
        let pos = player.position;
        let dimension = player.dimension;
        let update = Bytes::from(entity_packets::using_item(id, flags));
        for viewer in inner
            .values()
            .filter(|p| p.active && p.dimension == dimension && self.visible(p.position, pos))
        {
            enqueue(viewer, vec![update.clone()]);
        }
        Ok(())
    }
    pub(crate) fn combat_targets_in(
        &self,
        dimension: Dimension,
    ) -> Result<Vec<zerqon_entities::PlayerTarget>, PlayerError> {
        Ok(self
            .inner
            .lock()
            .map_err(|_| PlayerError::Unavailable)?
            .values()
            .filter(|p| p.present_in(dimension))
            .map(|p| zerqon_entities::PlayerTarget {
                id: p.id,
                position: p.position.xyz,
                attackable: p.game_mode.mortal(),
            })
            .collect())
    }

    pub(crate) fn combat_pose(
        &self,
        uuid: Uuid,
        id: i32,
    ) -> Result<Option<(GameMode, [f64; 3], f64)>, PlayerError> {
        let inner = self.inner.lock().map_err(|_| PlayerError::Unavailable)?;
        Ok(inner.get(&uuid).and_then(|player| player.combat_pose(id)))
    }

    pub(crate) fn begin_mob_attack(
        &self,
        uuid: Uuid,
        id: i32,
        against: Option<zerqon_entities::MobKind>,
        world: &impl zerqon_entities::WorldQuery,
    ) -> Result<crate::combat::Strike, PlayerError> {
        let mut inner = self.inner.lock().map_err(|_| PlayerError::Unavailable)?;
        let player = inner
            .get_mut(&uuid)
            .filter(|p| p.combat_pose(id).is_some())
            .ok_or(PlayerError::Unavailable)?;
        let now = self.ticks.load(Ordering::Relaxed);
        let strike = player.strike(now, against, world);
        if strike.amount > 0.0 {
            player.last_attack = Some(now);
        }
        Ok(strike)
    }

    /// None delegates a non-player target to mob combat. The terrain view must
    /// be an in-memory snapshot: the reach check runs under the players lock.
    pub(crate) fn attack_player(
        &self,
        attacker: (Uuid, i32),
        target: i32,
        pvp: bool,
        world: &impl zerqon_entities::WorldQuery,
    ) -> Result<Option<bool>, PlayerError> {
        let mut inner = self.inner.lock().map_err(|_| PlayerError::Unavailable)?;
        let now = std::time::Instant::now();
        let Some((&victim_uuid, victim)) = inner
            .iter()
            .find(|(_, player)| player.id == target && player.active)
        else {
            return Ok(None);
        };
        let Some(source) = inner.get(&attacker.0) else {
            return Ok(Some(false));
        };
        let Some((_, eye, reach)) = source.combat_pose(attacker.1) else {
            return Ok(Some(false));
        };
        if !pvp
            || victim_uuid == attacker.0
            || victim.dimension != source.dimension
            || victim.health <= 0.0
            || !victim.game_mode.mortal()
            || now < victim.invulnerable_until
        {
            return Ok(Some(false));
        }
        let (width, height) = victim.combat_size();
        if !crate::combat::can_reach(world, reach, eye, victim.position.xyz, width, height) {
            return Ok(Some(false));
        }
        let tick = self.ticks.load(Ordering::Relaxed);
        let crate::combat::Strike {
            strength,
            critical,
            amount,
            sweep,
            ..
        } = source.strike(tick, None, world);
        if amount <= 0.0 {
            return Ok(Some(false));
        }
        let blow = Blow {
            attacker,
            victim: (victim_uuid, target),
            dimension: source.dimension,
            origin: source.position,
            sprinting: source.sprinting,
            name: source.identity.name.clone(),
            weapon: source.armor,
            strength,
            push: source.knockback(),
            critical,
            swept: false,
        };
        // Everybody next to the victim gets a part of the blow.
        let mut swept = Vec::new();
        if let Some(part) = sweep {
            let origin = source.position.xyz;
            for (&uuid, other) in inner.iter() {
                let (wide, tall) = other.combat_size();
                let side = (width + wide) / 2.0 + 1.0;
                let [dx, dy, dz] =
                    [0, 1, 2].map(|axis| other.position.xyz[axis] - victim.position.xyz[axis]);
                let away: f64 = (0..3)
                    .map(|axis| (other.position.xyz[axis] - origin[axis]).powi(2))
                    .sum();
                if uuid != attacker.0
                    && uuid != victim_uuid
                    && other.present_in(source.dimension)
                    && other.game_mode.mortal()
                    && now >= other.invulnerable_until
                    && dx.abs() < side
                    && dz.abs() < side
                    && dy < height + 0.25
                    && dy + tall > -0.25
                    && away < 9.0
                {
                    let blow = Blow {
                        victim: (uuid, other.id),
                        weapon: ArmorStats::default(),
                        sprinting: false,
                        strength: 0.0,
                        push: 0.0,
                        critical: false,
                        swept: true,
                        name: blow.name.clone(),
                        ..blow
                    };
                    swept.push((blow, part));
                }
            }
        }
        if self.hits_wait() {
            if let Some(source) = inner.get_mut(&attacker.0) {
                source.last_attack = Some(tick);
            }
            drop(inner);
            for (blow, amount) in std::iter::once((blow, amount)).chain(swept) {
                self.hold_hit(Hit {
                    victim: blow.victim,
                    cause: if blow.swept {
                        "entity_sweep_attack"
                    } else {
                        "entity_attack"
                    },
                    amount,
                    attacker: Some(attacker.1),
                    land: Box::new(move |players, amount| {
                        let inner = players.inner.lock();
                        let inner = inner.map_err(|_| PlayerError::Unavailable)?;
                        players.land_blow(inner, blow, amount, tick)
                    }),
                })?;
            }
        } else {
            self.land_blow(inner, blow, amount, tick)?;
            for (blow, amount) in swept {
                let inner = self.inner.lock().map_err(|_| PlayerError::Unavailable)?;
                self.land_blow(inner, blow, amount, tick)?;
            }
        }
        Ok(Some(true))
    }

    fn land_blow(
        &self,
        mut inner: std::sync::MutexGuard<'_, BTreeMap<Uuid, Player>>,
        blow: Blow,
        amount: f32,
        tick: u64,
    ) -> Result<(), PlayerError> {
        let Blow {
            attacker,
            victim: (victim_uuid, target),
            dimension,
            origin,
            sprinting,
            name,
            weapon: weapon_effects,
            strength,
            push,
            critical,
            swept,
        } = blow;
        let now = std::time::Instant::now();
        let victim = inner
            .get_mut(&victim_uuid)
            .filter(|victim| victim.id == target && victim.active && victim.health > 0.0);
        let Some(victim) = victim else {
            return Ok(());
        };
        let by = Some(crate::deeds::Being::player(origin.xyz));
        if victim.block_with_shield(origin.xyz, amount, weapon_effects.axe) {
            let blow = tally::blow("minecraft:player_attack", amount, None, by);
            self.tell_hit(victim, Some(attacker.0), blow);
            if let Some(attacker) = inner.get_mut(&attacker.0) {
                attacker.last_attack = Some(tick);
            }
            return Ok(());
        }
        let knockback = (if sprinting && strength > 0.9 {
            0.9
        } else {
            0.4
        } + 0.5 * push * f64::from(strength))
            * victim.armor.knockback();
        if weapon_effects.fire_aspect > 0 && !victim.effects.has(11) {
            victim.ignite(i32::from(weapon_effects.fire_aspect) * 80);
        }
        let yaw = f64::from(origin.yaw).to_radians();
        let impulse = [
            -yaw.sin() * knockback,
            if victim.position.on_ground { 0.4 } else { 0.1 },
            yaw.cos() * knockback,
        ];
        let dealt = amount;
        let amount = wear_armor(victim, amount);
        let before = victim.health;
        victim.health = (victim.health - amount).max(0.0);
        let taken = Some(before - victim.health);
        let blow = tally::blow("minecraft:player_attack", dealt, taken, by.clone());
        self.tell_hit(victim, Some(attacker.0), blow);
        victim.hunger.exhaust(0.1);
        victim.invulnerable_until = now + std::time::Duration::from_millis(500);
        let death =
            (victim.health == 0.0).then(|| format!("{} was slain by {name}", victim.identity.name));
        if death.is_some() {
            victim.killer = Some(name.to_string());
            victim.slayer = by;
        }
        let mut packets: Vec<Bytes> = vec![
            victim.health_packet(),
            entity_packets::hurt(target, "minecraft:player_attack", Some(attacker.1)).into(),
            entity_packets::entity_motion(target, impulse)
                .map_err(|_| PlayerError::Invalid)?
                .into(),
        ];
        if let Some(message) = &death {
            packets.push(crate::blast_packets::combat_kill(target, message).into());
        }
        enqueue(victim, packets);
        let (position, health) = (victim.position, victim.health);
        if let Some(source) = inner.get_mut(&attacker.0).filter(|_| !swept) {
            source.last_attack = Some(tick);
            source.hunger.exhaust(0.1);
        }
        let sound = if swept {
            "minecraft:entity.player.attack.sweep"
        } else if critical {
            "minecraft:entity.player.attack.crit"
        } else if sprinting && strength > 0.9 {
            "minecraft:entity.player.attack.knockback"
        } else if strength > 0.9 {
            "minecraft:entity.player.attack.strong"
        } else {
            "minecraft:entity.player.attack.weak"
        };
        let mut shared: Vec<Bytes> = vec![
            Bytes::from(entity_packets::mob_health(target, health)),
            entity_packets::hurt(target, "minecraft:player_attack", Some(attacker.1)).into(),
        ];
        if let Some(packet) = entity_packets::sound_entity(
            sound,
            7,
            attacker.1,
            1.0,
            1.0,
            Uuid::new_v4().as_u128() as i64,
        ) {
            shared.push(packet.into());
        }
        if critical {
            let mut packet = vec![2];
            zerqon_protocol::codec::put_varint(target, &mut packet);
            packet.push(1);
            shared.push(packet.into());
        }
        for observer in inner.values().filter(|player| {
            player.active
                && player.id != target
                && player.dimension == dimension
                && self.visible(player.position, position)
        }) {
            enqueue(observer, shared.clone());
        }
        self.tracking_dirty.store(true, Ordering::Relaxed);
        drop(inner);
        if let Some(message) = death {
            self.announce_death(&message)?;
        }
        Ok(())
    }

    #[cfg(test)]
    pub(crate) fn mob_attack(
        &self,
        id: i32,
        origin: [f64; 3],
        damage: f32,
        attacker: (i32, &str, bool),
    ) -> Result<(), PlayerError> {
        self.mob_attack_with_effect(id, origin, damage, attacker, None)
    }

    pub(crate) fn mob_attack_with_effect(
        &self,
        id: i32,
        origin: [f64; 3],
        damage: f32,
        attacker: (i32, &str, bool),
        kind: Option<zerqon_entities::MobKind>,
    ) -> Result<(), PlayerError> {
        let damage = self.difficulty().scale_mob_damage(damage);
        self.mob_hit(id, origin, (damage, None), attacker, kind)
    }

    /// Something throws a player away without hurting.
    pub(crate) fn shove(&self, id: i32, push: [f64; 3]) -> Result<(), PlayerError> {
        let inner = self.inner.lock().map_err(|_| PlayerError::Unavailable)?;
        let mut players = inner.values();
        let Some(player) = players.find(|player| player.active && player.id == id) else {
            return Ok(());
        };
        let packet = entity_packets::entity_motion(id, push).map_err(|_| PlayerError::Invalid)?;
        enqueue(player, vec![packet.into()]);
        Ok(())
    }

    /// Lands a mob's hit. The second amount is what the plugins settled on.
    fn mob_hit(
        &self,
        id: i32,
        origin: [f64; 3],
        (damage, amount): (f32, Option<f32>),
        attacker: (i32, &str, bool),
        kind: Option<zerqon_entities::MobKind>,
    ) -> Result<(), PlayerError> {
        use crate::config::Difficulty;
        use zerqon_entities::MobKind;
        let (attacker_id, killer, ranged) = attacker;
        let difficulty = self.difficulty();
        if damage <= 0.0 {
            return Ok(());
        }
        let (damage_type, deed) = match kind {
            _ if !ranged => ("mob_attack", "slain by"),
            Some(MobKind::Blaze | MobKind::Ghast) => ("fireball", "fireballed by"),
            Some(MobKind::Wither) => ("wither_skull", "shot by a skull from"),
            Some(MobKind::Drowned) => ("trident", "impaled by"),
            Some(MobKind::Shulker) => ("mob_projectile", "slain by"),
            Some(MobKind::Llama | MobKind::TraderLlama) => ("spit", "slain by"),
            Some(MobKind::Breeze) => ("wind_charge", "slain by"),
            Some(MobKind::Evoker | MobKind::Guardian | MobKind::ElderGuardian) => {
                ("indirect_magic", "killed by")
            }
            Some(MobKind::Warden) => ("sonic_boom", "obliterated by"),
            _ => ("arrow", "shot by"),
        };
        // Neither a shield nor armor stops these.
        let magic = matches!(damage_type, "indirect_magic" | "sonic_boom");
        let damage_type = format!("minecraft:{damage_type}");
        let damage_type = damage_type.as_str();
        if !damage.is_finite() || damage <= 0.0 || origin.iter().any(|v| !v.is_finite()) {
            return Err(PlayerError::Invalid);
        }
        let mut inner = self.inner.lock().map_err(|_| PlayerError::Unavailable)?;
        let Some(player) = inner.values_mut().find(|p| {
            p.id == id
                && p.active
                && p.health > 0.0
                && p.game_mode.mortal()
                && std::time::Instant::now() >= p.invulnerable_until
        }) else {
            return Ok(());
        };
        if amount.is_none() && self.hits_wait() {
            let killer = killer.to_owned();
            return self.hold_hit(Hit {
                victim: (player.identity.uuid, id),
                cause: if ranged {
                    "projectile"
                } else {
                    "entity_attack"
                },
                amount: damage,
                attacker: Some(attacker_id),
                land: Box::new(move |players, amount| {
                    let attacker = (attacker_id, killer.as_str(), ranged);
                    players.mob_hit(id, origin, (damage, Some(amount)), attacker, kind)
                }),
            });
        }
        let damage = amount.unwrap_or(damage);
        let by = kind.map(|kind| crate::deeds::Being {
            kind: kind.identifier().to_owned(),
            at: origin,
            ..Default::default()
        });
        if !magic && player.block_with_shield(origin, damage, false) {
            self.tell_hit(player, None, tally::blow(damage_type, damage, None, by));
            return Ok(());
        }
        let dx = player.position.xyz[0] - origin[0];
        let dz = player.position.xyz[2] - origin[2];
        let length = dx.hypot(dz).max(0.01);
        let push = 0.4 * player.armor.knockback();
        let impulse = [dx / length * push, 0.35, dz / length * push];
        let projectile = if ranged {
            player.armor.projectile_protection
        } else {
            0
        };
        let dealt = damage;
        let damage = if magic {
            player.reduce_damage(damage)
        } else {
            wear_armor_with(player, damage, projectile)
        };
        if ranged && matches!(kind, Some(MobKind::Blaze | MobKind::Ghast)) {
            player.fire_ticks = player.fire_ticks.max(100);
        }
        let before = player.health;
        player.health = (player.health - damage).max(0.0);
        let taken = Some(before - player.health);
        let blow = tally::blow(damage_type, dealt, taken, by.clone());
        self.tell_hit(player, None, blow);
        if player.health == 0.0 {
            player.slayer = by;
        }
        player.hunger.exhaust(0.1);
        player.invulnerable_until =
            std::time::Instant::now() + std::time::Duration::from_millis(500);
        let mut packets: Vec<Bytes> = vec![
            player.health_packet(),
            entity_packets::hurt(id, damage_type, Some(attacker_id)).into(),
            entity_packets::entity_motion(id, impulse)
                .map_err(|_| PlayerError::Invalid)?
                .into(),
        ];
        let status = match (kind, ranged) {
            (Some(MobKind::Husk), false) => Some((16, 140 * i32::from(difficulty.id()))),
            (Some(MobKind::WitherSkeleton), false) => Some((19, 200)),
            (Some(MobKind::CaveSpider), false) => match difficulty {
                Difficulty::Normal => Some((18, 140)),
                Difficulty::Hard => Some((18, 300)),
                _ => None,
            },
            (Some(MobKind::Bee), false) => match difficulty {
                Difficulty::Normal => Some((18, 200)),
                Difficulty::Hard => Some((18, 360)),
                _ => None,
            },
            (Some(MobKind::Wither), true) => match difficulty {
                Difficulty::Normal => Some((19, 200)),
                Difficulty::Hard => Some((19, 800)),
                _ => None,
            },
            (Some(MobKind::Shulker), true) => Some((24, 200)),
            (Some(MobKind::Stray), true) => Some((1, 600)),
            (Some(MobKind::Bogged), true) => Some((18, 100)),
            (Some(MobKind::Parched), true) => Some((17, 600)),
            _ => None,
        };
        if let Some((effect, ticks)) = status {
            let strength = u8::from(kind == Some(MobKind::Wither));
            player.add_combat_effect(effect, strength, ticks, &mut packets);
        }
        let death = (player.health == 0.0).then(|| {
            let name = &player.identity.name;
            match damage_type {
                "minecraft:indirect_magic" => format!("{name} was {deed} {killer} using magic"),
                "minecraft:sonic_boom" => format!(
                    "{name} was obliterated by a sonically-charged shriek while trying to escape {killer}"
                ),
                _ => format!("{name} was {deed} {killer}"),
            }
        });
        if let Some(message) = &death {
            packets.push(crate::blast_packets::combat_kill(id, message).into());
        }
        enqueue(player, packets);
        let (position, health, dimension) = (player.position, player.health, player.dimension);
        for observer in inner.values().filter(|p| {
            p.active && p.id != id && p.dimension == dimension && self.visible(p.position, position)
        }) {
            enqueue(
                observer,
                vec![
                    Bytes::from(entity_packets::mob_health(id, health)),
                    entity_packets::hurt(id, damage_type, Some(attacker_id)).into(),
                    entity_packets::entity_motion(id, impulse)
                        .map_err(|_| PlayerError::Invalid)?
                        .into(),
                ],
            );
        }
        drop(inner);
        if let Some(message) = death {
            self.announce_death(&message)?;
        }
        Ok(())
    }
    pub fn teleport_in(
        &self,
        uuid: Uuid,
        dimension: Option<Dimension>,
        position: Position,
    ) -> Result<bool, PlayerError> {
        if !position.xyz.iter().all(|value| value.is_finite()) {
            return Err(PlayerError::Invalid);
        }
        let mut inner = self.inner.lock().map_err(|_| PlayerError::Unavailable)?;
        let Some(player) = inner
            .get_mut(&uuid)
            .filter(|player| player.active && player.health > 0.0)
        else {
            return Ok(false);
        };
        player.travel = dimension.filter(|dimension| *dimension != player.dimension);
        player.ride = None;
        player.falling = false;
        player.gliding = false;
        player.position = position;
        player.wake.send_replace(Some(position));
        self.tracking_dirty.store(true, Ordering::Relaxed);
        Ok(true)
    }

    pub fn damage(
        &self,
        uuid: Uuid,
        amount: f32,
        death_message: &str,
        kind: &str,
        force: bool,
    ) -> Result<bool, PlayerError> {
        if !amount.is_finite() || amount <= 0.0 {
            return Err(PlayerError::Invalid);
        }
        if !force && self.hits_wait() {
            let Some(id) = self.snapshot_of(uuid)?.map(|player| player.id) else {
                return Ok(false);
            };
            let (message, kind) = (death_message.to_owned(), kind.to_owned());
            self.hold_hit(Hit {
                victim: (uuid, id),
                cause: guard_hits::cause(&kind),
                amount,
                attacker: None,
                land: Box::new(move |players, amount| {
                    if players.damage_now(uuid, amount, &message, &kind, false)? {
                        players.announce_death(&message)?;
                    }
                    Ok(())
                }),
            })?;
            return Ok(false);
        }
        self.damage_now(uuid, amount, death_message, kind, force)
    }

    /// The same without asking plugins.
    pub(crate) fn damage_now(
        &self,
        uuid: Uuid,
        amount: f32,
        death_message: &str,
        kind: &str,
        force: bool,
    ) -> Result<bool, PlayerError> {
        let now = std::time::Instant::now();
        let mut inner = self.inner.lock().map_err(|_| PlayerError::Unavailable)?;
        let Some(player) = inner.get_mut(&uuid).filter(|player| {
            player.active
                && player.health > 0.0
                && (force || player.game_mode.mortal() && now >= player.invulnerable_until)
        }) else {
            return Ok(false);
        };
        let amount = if force {
            amount
        } else {
            let falls = matches!(kind, "minecraft:fall" | "minecraft:stalagmite");
            if falls && !self.rules.enabled(crate::runtime::rules::Rule::Fall) {
                return Ok(false);
            }
            let special = if falls || kind == "minecraft:ender_pearl" {
                player.armor.feather_falling
            } else {
                0
            };
            player.reduce_damage(player.armor.enchanted(amount, special))
        };
        if amount <= 0.0 {
            return Ok(false);
        }
        let before = player.health;
        player.health = (player.health - amount).max(0.0);
        self.tell_harm(player, kind, amount, before);
        if !force {
            player.invulnerable_until = now + std::time::Duration::from_millis(500);
            player.hunger.exhaust(0.1);
        }
        let id = player.id;
        let dead = player.health == 0.0;
        let mut packets: Vec<Bytes> = vec![
            player.health_packet(),
            entity_packets::hurt(id, kind, None).into(),
        ];
        if dead {
            packets.push(crate::blast_packets::combat_kill(id, death_message).into());
        }
        enqueue(player, packets);
        let (position, health, dimension) = (player.position, player.health, player.dimension);
        for observer in inner.values().filter(|p| {
            p.active && p.id != id && p.dimension == dimension && self.visible(p.position, position)
        }) {
            enqueue(
                observer,
                vec![
                    Bytes::from(entity_packets::mob_health(id, health)),
                    entity_packets::hurt(id, kind, None).into(),
                ],
            );
        }
        self.tracking_dirty.store(true, Ordering::Relaxed);
        Ok(dead)
    }

    pub(crate) fn is_alive(&self, uuid: Uuid, id: i32) -> Result<bool, PlayerError> {
        Ok(self
            .inner
            .lock()
            .map_err(|_| PlayerError::Unavailable)?
            .get(&uuid)
            .is_some_and(|player| player.id == id && player.active && player.health > 0.0))
    }

    pub(crate) fn blast_targets_in(
        &self,
        dimension: Dimension,
        center: [f64; 3],
        reach: f64,
    ) -> Result<Vec<(Uuid, i32)>, PlayerError> {
        let inner = self.inner.lock().map_err(|_| PlayerError::Unavailable)?;
        Ok(inner
            .values()
            .filter(|player| {
                player.active
                    && player.dimension == dimension
                    && player.health > 0.0
                    && player.game_mode.mortal()
                    && crate::blast_damage::within_blast(center, player.position.xyz, reach)
            })
            .map(|player| (player.identity.uuid, player.id))
            .collect())
    }

    pub(crate) fn apply_blast(
        &self,
        center: [f64; 3],
        view: &Arc<crate::blast_damage::BlastView>,
        targets: &[(Uuid, i32)],
    ) -> Result<(), PlayerError> {
        self.land_blast(center, view, targets, None)
    }

    fn land_blast(
        &self,
        center: [f64; 3],
        view: &Arc<crate::blast_damage::BlastView>,
        targets: &[(Uuid, i32)],
        amount: Option<f32>,
    ) -> Result<(), PlayerError> {
        let mut inner = self.inner.lock().map_err(|_| PlayerError::Unavailable)?;
        let mut notifications = Vec::new();
        let mut deaths = Vec::new();
        for &(uuid, id) in targets {
            let Some(player) = inner.get_mut(&uuid).filter(|player| {
                player.id == id
                    && player.active
                    && player.health > 0.0
                    && player.game_mode.mortal()
                    && std::time::Instant::now() >= player.invulnerable_until
            }) else {
                continue;
            };
            let Some(mut effect) = view.effect(
                center,
                player.position.xyz,
                [f64::from(0.6_f32), f64::from(1.8_f32)],
                f64::from(1.62_f32),
            ) else {
                continue;
            };
            if amount.is_none() && self.hits_wait() {
                let view = Arc::clone(view);
                self.hold_hit(Hit {
                    victim: (uuid, id),
                    cause: "entity_explosion",
                    amount: effect.damage,
                    attacker: None,
                    land: Box::new(move |players, amount| {
                        players.land_blast(center, &view, &[(uuid, id)], Some(amount))
                    }),
                })?;
                continue;
            }
            effect.damage = amount.unwrap_or(effect.damage);
            if player.block_with_shield(center, effect.damage, false) {
                continue;
            }
            let push = 1.0 - player.sheet.value(a::BLAST_RESISTANCE);
            effect.impulse = effect.impulse.map(|part| part * push);
            let blast = player.armor.blast_protection;
            let damage = wear_armor_with(player, effect.damage, blast);
            player.health = (player.health - damage).max(0.0);
            player.hunger.exhaust(0.1);
            let mut packets: Vec<Bytes> = vec![
                player.health_packet(),
                entity_packets::hurt(player.id, "minecraft:explosion", None).into(),
                entity_packets::entity_motion(player.id, effect.impulse)
                    .map_err(|_| PlayerError::Invalid)?
                    .into(),
            ];
            if player.health == 0.0 {
                packets.push(crate::blast_packets::death(player.id).into());
                deaths.push(format!("{} blew up", player.identity.name));
            }
            enqueue(player, packets);
            notifications.push((
                player.id,
                player.position,
                player.dimension,
                player.health,
                effect.impulse,
            ));
        }
        for (id, position, dimension, health, impulse) in notifications {
            let packets: Vec<Bytes> = vec![
                entity_packets::mob_health(id, health).into(),
                entity_packets::hurt(id, "minecraft:explosion", None).into(),
                entity_packets::entity_motion(id, impulse)
                    .map_err(|_| PlayerError::Invalid)?
                    .into(),
            ];
            for observer in inner.values().filter(|observer| {
                observer.active
                    && observer.id != id
                    && observer.dimension == dimension
                    && self.visible(observer.position, position)
            }) {
                enqueue(observer, packets.clone());
            }
        }
        drop(inner);
        for message in deaths {
            self.announce_death(&message)?;
        }
        Ok(())
    }

    /// What besides the tool decides how fast the player mines.
    pub(crate) fn digger(&self, uuid: Uuid, id: i32) -> Result<crate::mining::Digger, PlayerError> {
        let inner = self.inner.lock().map_err(|_| PlayerError::Unavailable)?;
        let player = inner
            .get(&uuid)
            .filter(|player| player.id == id && player.active)
            .ok_or(PlayerError::Unavailable)?;
        Ok(crate::mining::Digger {
            haste: player.effects.level(2).max(player.effects.level(28)),
            fatigue: player.effects.level(3),
            eyes_in_water: player.eyes_in_water,
            efficiency: player.sheet.value(a::MINING_EFFICIENCY) as f32,
            speed: player.sheet.value(a::BLOCK_BREAK_SPEED) as f32,
            underwater: player.sheet.value(a::SUBMERGED_MINING) as f32,
            on_ground: player.position.on_ground,
        })
    }

    /// `sheet` holds the attributes from commands and equipment.
    pub fn set_armor(
        &self,
        uuid: Uuid,
        id: i32,
        armor: ArmorStats,
        sheet: Sheet,
    ) -> Result<(), PlayerError> {
        let mut inner = self.inner.lock().map_err(|_| PlayerError::Unavailable)?;
        if let Some(player) = inner.get_mut(&uuid).filter(|player| player.id == id) {
            player.guard.equipment_changed(&armor);
            player.gliding &= armor.elytra;
            player.armor = armor;
            player.worn = sheet;
            let packets = player.settle_attributes();
            if !packets.is_empty() {
                enqueue(player, packets);
            }
        }
        Ok(())
    }

    #[cfg(test)]
    pub fn take_armor_wear(&self) -> Result<Vec<(Uuid, i32, u32)>, PlayerError> {
        Ok(self
            .take_wear()?
            .into_iter()
            .map(|(uuid, id, n, _)| (uuid, id, n))
            .collect())
    }

    pub(crate) fn take_wear(&self) -> Result<Vec<EquipmentWear>, PlayerError> {
        let mut inner = self.inner.lock().map_err(|_| PlayerError::Unavailable)?;
        Ok(inner
            .iter_mut()
            .filter(|(_, player)| player.armor_wear > 0 || player.guard.wear.is_some())
            .map(|(uuid, player)| {
                (
                    *uuid,
                    player.id,
                    std::mem::take(&mut player.armor_wear),
                    player.guard.wear.take(),
                )
            })
            .collect())
    }

    pub(crate) fn attribute(&self, uuid: Uuid, attribute: u8) -> Result<f64, PlayerError> {
        let inner = self.inner.lock().map_err(|_| PlayerError::Unavailable)?;
        let player = inner.get(&uuid).ok_or(PlayerError::Unavailable)?;
        Ok(player.sheet.value(attribute))
    }

    /// What a fall on this block does to the player.
    pub(crate) fn fall_damage(
        &self,
        uuid: Uuid,
        block: zerqon_blocks::State<'_>,
        height: f64,
    ) -> Result<f32, PlayerError> {
        let inner = self.inner.lock().map_err(|_| PlayerError::Unavailable)?;
        let player = inner.get(&uuid).ok_or(PlayerError::Unavailable)?;
        Ok(player.fall_damage(block, height))
    }

    /// All attributes of an online player.
    pub(crate) fn sheet(&self, uuid: Uuid) -> Result<Sheet, PlayerError> {
        let inner = self.inner.lock().map_err(|_| PlayerError::Unavailable)?;
        let player = inner.get(&uuid).ok_or(PlayerError::Unavailable)?;
        Ok(player.sheet.clone())
    }

    /// From the eyes to the middle of the farthest block that can be used.
    pub(crate) fn block_reach(&self, uuid: Uuid) -> Result<f64, PlayerError> {
        Ok(self.attribute(uuid, a::BLOCK_RANGE)?.max(4.5) + 1.5)
    }

    /// What the player wears and what the weapon in the main hand can do.
    pub(crate) fn weapon_of(&self, uuid: Uuid) -> Result<ArmorStats, PlayerError> {
        let inner = self.inner.lock().map_err(|_| PlayerError::Unavailable)?;
        Ok(inner
            .get(&uuid)
            .map(|player| player.armor)
            .unwrap_or_default())
    }

    pub fn set_equipment(&self, uuid: Uuid, id: i32, packet: Bytes) -> Result<(), PlayerError> {
        let mut inner = self.inner.lock().map_err(|_| PlayerError::Unavailable)?;
        let Some(player) = inner.get_mut(&uuid).filter(|player| player.id == id) else {
            return Ok(());
        };
        let mut header = packet.as_ref();
        if zerqon_protocol::codec::get_varint(&mut header).ok() != Some(104)
            || zerqon_protocol::codec::get_varint(&mut header).ok() != Some(id)
            || packet.len() > 256 * 1024
        {
            return Err(PlayerError::Invalid);
        }
        if player.equipment.as_ref() == Some(&packet) {
            return Ok(());
        }
        player.equipment = Some(packet);
        self.tracking_dirty.store(true, Ordering::Relaxed);
        Ok(())
    }

    pub fn tracking_tick(&self) -> Result<(), PlayerError> {
        let inner = self.inner.lock().map_err(|_| PlayerError::Unavailable)?;
        if !self.tracking_dirty.load(Ordering::Relaxed) {
            return Ok(());
        }
        let mut previous = self
            .replicated
            .lock()
            .map_err(|_| PlayerError::Unavailable)?;
        let mut destinations = Vec::with_capacity(inner.len());
        let current: BTreeMap<_, _> = inner
            .values()
            .filter(|player| player.active)
            .map(|player| {
                destinations.push((player.outbound.clone(), player.disconnect.clone()));
                (
                    player.identity.uuid,
                    ReplicatedPlayer {
                        dimension: player.dimension,
                        sleep: player.sleep,
                        id: player.id,
                        position: player.position,
                        equipment: player.equipment.clone(),
                        profile: player.profile.clone(),
                        latency: player.latency,
                        health: player.health,
                        shared_flags: shared_flags(player),
                        use_flags: player.use_flags,
                        spawn_revision: player.spawn_revision,
                    },
                )
            })
            .collect();
        self.tracking_dirty.store(false, Ordering::Relaxed);
        let spectators = personal::split_spectators(&inner);
        drop(inner);
        let mut hidden = self.personal().hidden.clone();
        personal::hide_spectators(&mut hidden, &spectators);
        tracking::publish(self, &mut previous, &current, hidden, &destinations);
        // Failed enqueues permanently disconnect their observer. Every remaining
        // observer has the same last-enqueued baseline, in its reliable FIFO.
        previous.members = current;
        Ok(())
    }
    pub fn snapshots_in(&self, dimension: Dimension) -> Result<Vec<PlayerSnapshot>, PlayerError> {
        let inner = self.inner.lock().map_err(|_| PlayerError::Unavailable)?;
        Ok(inner
            .values()
            .filter(|player| player.active && player.dimension == dimension)
            .map(player_snapshot)
            .collect())
    }
    pub fn snapshots(&self) -> Result<Vec<PlayerSnapshot>, PlayerError> {
        let inner = self.inner.lock().map_err(|_| PlayerError::Unavailable)?;
        Ok(inner
            .values()
            .filter(|player| player.active)
            .map(player_snapshot)
            .collect())
    }

    /// Names and pings in milliseconds.
    pub(crate) fn pings(&self) -> Result<Vec<(String, i32)>, PlayerError> {
        let inner = self.inner.lock().map_err(|_| PlayerError::Unavailable)?;
        Ok(inner
            .values()
            .filter(|player| player.active)
            .map(|player| (player.identity.name.clone(), player.latency))
            .collect())
    }

    /// Returns each death once. `only` limits the search to one session.
    pub(crate) fn take_deaths(&self, only: Option<(Uuid, i32)>) -> Result<Vec<Death>, PlayerError> {
        let mut inner = self.inner.lock().map_err(|_| PlayerError::Unavailable)?;
        Ok(inner
            .iter_mut()
            .filter(|(uuid, player)| {
                player.active
                    && player.health <= 0.0
                    && player.death != DeathStage::Settled
                    && only.is_none_or(|(wanted, id)| wanted == **uuid && id == player.id)
            })
            .map(|(_, player)| {
                let notify = player.death == DeathStage::Unhandled;
                player.death = DeathStage::Settled;
                Death {
                    player: player_snapshot(player),
                    notify,
                    killer: player.killer.take(),
                    slayer: player.slayer.take(),
                }
            })
            .collect())
    }

    /// The last known position of a registered session, active or already leaving.
    pub fn last_position(&self, uuid: Uuid, id: i32) -> Result<Option<Position>, PlayerError> {
        let inner = self.inner.lock().map_err(|_| PlayerError::Unavailable)?;
        Ok(inner
            .get(&uuid)
            .filter(|player| player.id == id)
            .map(|player| player.position))
    }

    pub fn snapshot_of(&self, uuid: Uuid) -> Result<Option<PlayerSnapshot>, PlayerError> {
        let inner = self.inner.lock().map_err(|_| PlayerError::Unavailable)?;
        Ok(inner
            .get(&uuid)
            .filter(|player| player.active)
            .map(player_snapshot))
    }

    /// A client discards a hook if its owner has not spawned there yet.
    /// Only include viewers from the last published player-tracking frame.
    pub(crate) fn fishing_view(
        &self,
        uuid: Uuid,
        id: i32,
        viewers: bool,
    ) -> Result<Option<crate::fishing::Owner>, PlayerError> {
        let inner = self.inner.lock().map_err(|_| PlayerError::Unavailable)?;
        let Some(player) = inner.get(&uuid).filter(|p| {
            p.id == id && p.active && p.health > 0.0 && p.travel.is_none() && p.sleep.is_none()
        }) else {
            return Ok(None);
        };
        let mut owner = crate::fishing::Owner {
            xyz: player.position.xyz,
            dimension: player.dimension,
            revision: player.spawn_revision,
            viewers: Vec::new(),
        };
        drop(inner);
        if viewers {
            owner.viewers.push((uuid, id, owner.revision));
            let frame = self
                .replicated
                .lock()
                .map_err(|_| PlayerError::Unavailable)?;
            if let Some(subject) = frame.members.get(&uuid).filter(|p| {
                p.id == id && p.dimension == owner.dimension && p.spawn_revision == owner.revision
            }) {
                owner
                    .viewers
                    .extend(frame.members.iter().filter_map(|(&key, p)| {
                        (key != uuid && self.sees(p, subject)).then_some((
                            key,
                            p.id,
                            p.spawn_revision,
                        ))
                    }));
            }
        }
        Ok(Some(owner))
    }

    pub fn query_snapshot(&self, uuid: Uuid) -> Result<Option<PlayerSnapshot>, PlayerError> {
        let inner = self
            .inner
            .try_lock()
            .map_err(|_| PlayerError::Unavailable)?;
        Ok(inner
            .get(&uuid)
            .filter(|player| player.active)
            .map(player_snapshot))
    }

    pub fn snapshots_bounded(&self, limit: usize) -> Result<Vec<PlayerSnapshot>, PlayerError> {
        let inner = self
            .inner
            .try_lock()
            .map_err(|_| PlayerError::Unavailable)?;
        if inner
            .values()
            .filter(|player| player.active)
            .take(limit.saturating_add(1))
            .count()
            > limit
        {
            return Err(PlayerError::Capacity);
        }
        Ok(inner
            .values()
            .filter(|player| player.active)
            .map(player_snapshot)
            .collect())
    }
    pub fn dispatch_batches<B: Into<PacketBatch>>(
        &self,
        batches: Vec<(Uuid, i32, B)>,
    ) -> Result<(), PlayerError> {
        self.dispatch_batches_in(None, batches)
    }

    fn dispatch_batches_in<B: Into<PacketBatch>>(
        &self,
        dimension: Option<Dimension>,
        batches: Vec<(Uuid, i32, B)>,
    ) -> Result<(), PlayerError> {
        let inner = self.inner.lock().map_err(|_| PlayerError::Unavailable)?;
        for (uuid, id, packets) in batches {
            let packets = packets.into();
            if packets.is_empty() {
                continue;
            }
            if let Some(player) = inner.get(&uuid).filter(|player| {
                player.active
                    && player.id == id
                    && dimension.is_none_or(|world| player.dimension == world)
            }) {
                enqueue(player, packets);
            }
        }
        Ok(())
    }
    pub fn new(capacity: usize, radius: f64, player_type: i32, ids: Arc<EntityIds>) -> Arc<Self> {
        Arc::new(Self {
            inner: Mutex::new(BTreeMap::new()),
            replicated: Mutex::new(tracking::Frame::default()),
            rules: Default::default(),
            tracking_dirty: AtomicBool::new(false),
            guard: guard_hits::HitGuard::default(),
            personal: Mutex::default(),
            board: Mutex::default(),
            counted: Default::default(),
            capacity,
            radius,
            player_type,
            ids,
            difficulty: std::sync::atomic::AtomicU8::new(crate::config::Difficulty::Normal.id()),
            ticks: AtomicU64::new(0),
            stalls: Mutex::default(),
        })
    }
    pub fn difficulty(&self) -> crate::config::Difficulty {
        crate::config::Difficulty::from_id(self.difficulty.load(Ordering::Relaxed))
    }
    pub fn set_difficulty(&self, difficulty: crate::config::Difficulty) -> Result<(), PlayerError> {
        self.difficulty.store(difficulty.id(), Ordering::Relaxed);
        self.broadcast(crate::packets::change_difficulty(difficulty.id()).into())
    }
    pub fn reserve(
        self: &Arc<Self>,
        identity: Identity,
        outbound: mpsc::Sender<PacketBatch>,
        disconnect: watch::Sender<bool>,
    ) -> Result<PlayerHandle, PlayerError> {
        if identity.name.is_empty()
            || identity.name.len() > 16
            || !identity
                .name
                .bytes()
                .all(|byte| byte.is_ascii_alphanumeric() || byte == b'_')
            || identity.uuid.is_nil()
            || identity.properties.len() > 16
        {
            return Err(PlayerError::Invalid);
        }
        let mut inner = self.inner.lock().map_err(|_| PlayerError::Unavailable)?;
        if inner.contains_key(&identity.uuid)
            || inner
                .values()
                .any(|player| player.identity.name.eq_ignore_ascii_case(&identity.name))
        {
            return Err(PlayerError::Duplicate);
        }
        if inner.len() >= self.capacity {
            return Err(PlayerError::Capacity);
        }
        let id = self.ids.next()?;
        let uuid = identity.uuid;
        let profile = profile_packet(&identity, GameMode::Creative, None);
        inner.insert(
            uuid,
            Player {
                dimension: Dimension::Overworld,
                chunk_center: (0, 0),
                travel: None,
                sleep: None,
                wake: watch::channel(None).0,
                identity,
                id,
                position: Position::default(),
                active: false,
                outbound,
                disconnect,
                equipment: None,
                profile,
                list_name: None,
                latency: 0,
                game_mode: GameMode::Creative,
                health: 20.0,
                hunger: Default::default(),
                sprinting: false,
                falling: false,
                gliding: false,
                use_flags: 0,
                tally: Default::default(),
                last_attack: None,
                effects: Effects::default(),
                last_swing: None,
                armor: ArmorStats::default(),
                armor_wear: 0,
                guard: Default::default(),
                air: MAX_AIR,
                air_shown: MAX_AIR,
                fire_ticks: 0,
                frozen_ticks: 0,
                frost_slowdown: 0,
                freeze_phase: 0,
                eyes_in_water: false,
                flags_shown: 0,
                invulnerable_until: std::time::Instant::now(),
                spawn_revision: 0,
                death: DeathStage::default(),
                killer: None,
                slayer: None,
                camera: None,
                sneaking: false,
                keys: 0,
                ride: None,
                worn: Sheet::default(),
                sheet: Sheet::default(),
                told: Sheet::default(),
            },
        );
        Ok(PlayerHandle {
            players: Arc::clone(self),
            uuid,
            id,
        })
    }
    pub fn count(&self) -> usize {
        self.inner.lock().map_or(0, |inner| {
            inner.values().filter(|player| player.active).count()
        })
    }
    pub fn try_count(&self) -> Result<usize, PlayerError> {
        self.inner
            .try_lock()
            .map(|inner| inner.values().filter(|player| player.active).count())
            .map_err(|_| PlayerError::Unavailable)
    }
    /// Never take the players' lock before this one: changes are sent while it is held.
    pub(crate) fn board(
        &self,
    ) -> crate::Result<std::sync::MutexGuard<'_, crate::scoreboard::Board>> {
        Ok(self.board.lock().map_err(|_| "Scoreboard lock poisoned")?)
    }

    /// Whether the team of two players forbids them to hurt each other.
    pub(crate) fn allies(&self, player: Uuid, other: i32) -> bool {
        let names = self.inner.lock().ok().and_then(|inner| {
            let own = inner.get(&player)?.identity.name.clone();
            let other = inner.values().find(|player| player.id == other)?;
            Some((own, other.identity.name.clone()))
        });
        names
            .is_some_and(|(own, other)| self.board().is_ok_and(|board| board.friends(&own, &other)))
    }

    pub(crate) fn armor_points(&self, uuid: Uuid) -> i32 {
        self.inner.lock().map_or(0, |inner| {
            inner
                .get(&uuid)
                .map_or(0, |player| player.armor.defense as i32)
        })
    }

    pub fn names(&self) -> Vec<String> {
        self.inner.lock().map_or_else(
            |_| Vec::new(),
            |inner| {
                inner
                    .values()
                    .filter(|player| player.active)
                    .map(|player| player.identity.name.clone())
                    .collect()
            },
        )
    }
    pub(crate) fn suggest_names(&self, prefix: &str, limit: usize) -> Vec<String> {
        if prefix.len() > 16
            || !prefix
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || b == b'_')
        {
            return Vec::new();
        }
        self.inner.lock().map_or_else(
            |_| Vec::new(),
            |inner| {
                inner
                    .values()
                    .filter(|player| player.active)
                    .map(|player| &player.identity.name)
                    .filter(|name| {
                        name.get(..prefix.len())
                            .is_some_and(|part| part.eq_ignore_ascii_case(prefix))
                    })
                    .take(limit)
                    .cloned()
                    .collect()
            },
        )
    }
    /// Who an online player is, with the skin.
    pub(crate) fn identity(&self, uuid: Uuid) -> Result<Option<Identity>, PlayerError> {
        let inner = self.inner.lock().map_err(|_| PlayerError::Unavailable)?;
        Ok(inner.get(&uuid).map(|player| player.identity.clone()))
    }

    pub fn send_to(&self, uuid: Uuid, packet: Bytes) -> Result<bool, PlayerError> {
        let inner = self.inner.lock().map_err(|_| PlayerError::Unavailable)?;
        let Some(player) = inner.get(&uuid).filter(|player| player.active) else {
            return Ok(false);
        };
        enqueue(player, vec![packet]);
        Ok(true)
    }
    pub fn kick(&self, uuid: Uuid, reason: &str) -> Result<bool, PlayerError> {
        self.kick_with(uuid, crate::packets::play_disconnect(reason).into())
    }
    /// Closes the connection after sending this disconnect packet.
    pub(crate) fn kick_with(&self, uuid: Uuid, packet: Bytes) -> Result<bool, PlayerError> {
        let inner = self.inner.lock().map_err(|_| PlayerError::Unavailable)?;
        let Some(player) = inner.get(&uuid) else {
            return Ok(false);
        };
        if player
            .outbound
            .try_send(PacketBatch::closing(packet))
            .is_err()
        {
            player.disconnect.send_replace(true);
        }
        Ok(true)
    }
    pub(crate) fn swing(
        &self,
        uuid: Uuid,
        id: i32,
        hand: zerqon_inventory::Hand,
        missed: bool,
    ) -> Result<(), PlayerError> {
        let mut inner = self.inner.lock().map_err(|_| PlayerError::Unavailable)?;
        let Some(actor) = inner.get_mut(&uuid).filter(|p| p.combat_pose(id).is_some()) else {
            return Ok(());
        };
        let tick = self.ticks.load(Ordering::Relaxed);
        if missed {
            actor.last_attack = Some(tick);
        }
        if actor
            .last_swing
            .is_some_and(|last| tick.saturating_sub(last) < 3)
        {
            return Ok(());
        }
        actor.last_swing = Some(tick);
        let (dimension, pos) = (actor.dimension, actor.position);
        let packet = Bytes::from(entity_packets::swing_hand(id, hand));
        for observer in inner.values().filter(|p| {
            p.active && p.id != id && p.dimension == dimension && self.visible(p.position, pos)
        }) {
            enqueue(observer, vec![packet.clone()]);
        }
        Ok(())
    }

    pub fn broadcast_in(&self, dimension: Dimension, packet: Bytes) -> Result<(), PlayerError> {
        let inner = self.inner.lock().map_err(|_| PlayerError::Unavailable)?;
        for player in inner
            .values()
            .filter(|player| player.active && player.dimension == dimension)
        {
            enqueue(player, vec![packet.clone()]);
        }
        Ok(())
    }
    pub fn dimension_of(&self, uuid: Uuid) -> Result<Option<Dimension>, PlayerError> {
        let inner = self.inner.lock().map_err(|_| PlayerError::Unavailable)?;
        Ok(inner.get(&uuid).map(|player| player.dimension))
    }
    pub fn change_dimension(
        &self,
        uuid: Uuid,
        id: i32,
        dimension: Dimension,
        position: Position,
        outbound: &mpsc::Receiver<PacketBatch>,
    ) -> Result<usize, PlayerError> {
        let mut inner = self.inner.lock().map_err(|_| PlayerError::Unavailable)?;
        let player = inner
            .get_mut(&uuid)
            .filter(|player| player.active && player.id == id)
            .ok_or(PlayerError::Unavailable)?;
        // tracking_tick publishes outside inner but holds replicated until
        // its last enqueue. Keep its lock order and never wait for socket I/O.
        let _publication = self
            .replicated
            .lock()
            .map_err(|_| PlayerError::Unavailable)?;
        // Unlike max_capacity - capacity, len excludes outstanding permits.
        // The connection is the sole reader until it drains this prefix.
        let before_change = outbound.len();
        player.dimension = dimension;
        player.ride = None;
        player.travel = None;
        player.falling = false;
        player.gliding = false;
        player.position = position;
        player.chunk_center = crate::world_view::center(position.xyz[0], position.xyz[2]);
        player.sleep = None;
        player.spawn_revision = player.spawn_revision.wrapping_add(1);
        self.tracking_dirty.store(true, Ordering::Relaxed);
        Ok(before_change)
    }
    pub fn broadcast(&self, packet: Bytes) -> Result<(), PlayerError> {
        let inner = self.inner.lock().map_err(|_| PlayerError::Unavailable)?;
        for player in inner.values().filter(|player| player.active) {
            enqueue(player, vec![packet.clone()]);
        }
        Ok(())
    }
    fn sees(&self, left: &ReplicatedPlayer, right: &ReplicatedPlayer) -> bool {
        left.dimension == right.dimension && self.visible(left.position, right.position)
    }
    fn visible(&self, left: Position, right: Position) -> bool {
        (left.xyz[0] - right.xyz[0]).abs() <= self.radius
            && (left.xyz[2] - right.xyz[2]).abs() <= self.radius
    }
}
impl PlayerHandle {
    /// Called after the old stream's unloads and before any new snapshot starts.
    pub(crate) fn begin_chunk_view(&self, center: (i32, i32)) -> Result<(), PlayerError> {
        let mut inner = self
            .players
            .inner
            .lock()
            .map_err(|_| PlayerError::Unavailable)?;
        let player = inner
            .get_mut(&self.uuid)
            .filter(|player| player.id == self.id && player.active)
            .ok_or(PlayerError::Unavailable)?;
        player.chunk_center = center;
        Ok(())
    }

    pub fn wake_events(&self) -> Result<watch::Receiver<Option<Position>>, PlayerError> {
        let inner = self
            .players
            .inner
            .lock()
            .map_err(|_| PlayerError::Unavailable)?;
        Ok(inner
            .get(&self.uuid)
            .filter(|p| p.id == self.id)
            .ok_or(PlayerError::Unavailable)?
            .wake
            .subscribe())
    }
    pub fn can_interact(&self) -> Result<bool, PlayerError> {
        let inner = self
            .players
            .inner
            .lock()
            .map_err(|_| PlayerError::Unavailable)?;
        Ok(inner
            .get(&self.uuid)
            .filter(|p| p.id == self.id)
            .is_some_and(|p| p.health > 0.0 && p.sleep.is_none()))
    }
    pub fn set_movement_input(&self, flags: u8) -> Result<(), PlayerError> {
        let mut inner = self
            .players
            .inner
            .lock()
            .map_err(|_| PlayerError::Unavailable)?;
        let player = inner
            .get_mut(&self.uuid)
            .filter(|p| p.id == self.id)
            .ok_or(PlayerError::Unavailable)?;
        player.keys = flags;
        player.sneaking = flags & 32 != 0;
        player.sprinting = flags & 64 != 0;
        if shared_flags(player) != player.flags_shown {
            player.flags_shown = shared_flags(player);
            let batch = PacketBatch::from(flags_packets(player));
            let position = player.position;
            let dimension = player.dimension;
            for observer in inner.values().filter(|p| {
                p.id != self.id
                    && p.active
                    && p.dimension == dimension
                    && self.players.visible(p.position, position)
            }) {
                enqueue(observer, batch.clone());
            }
        }
        Ok(())
    }
    pub fn health(&self) -> Result<f32, PlayerError> {
        self.players
            .inner
            .lock()
            .map_err(|_| PlayerError::Unavailable)?
            .get(&self.uuid)
            .filter(|player| player.id == self.id)
            .map(|player| player.health)
            .ok_or(PlayerError::Unavailable)
    }
    pub fn respawn(&self, position: Position) -> Result<bool, PlayerError> {
        if !crate::world_view::valid_position(position) {
            return Err(PlayerError::Invalid);
        }
        let mut inner = self
            .players
            .inner
            .lock()
            .map_err(|_| PlayerError::Unavailable)?;
        let player = inner
            .get_mut(&self.uuid)
            .filter(|player| player.id == self.id)
            .ok_or(PlayerError::Unavailable)?;
        if player.health > 0.0 {
            return Ok(false);
        }
        player.spawn_revision = player
            .spawn_revision
            .checked_add(1)
            .ok_or(PlayerError::Capacity)?;
        player.ride = None;
        player.effects = Effects::default();
        player.death = DeathStage::default();
        player.gliding = false;
        player.guard = Default::default();
        player.sleep = None;
        player.hunger = Default::default();
        player.sprinting = false;
        player.use_flags = 0;
        player.air = MAX_AIR;
        player.air_shown = MAX_AIR;
        player.fire_ticks = 0;
        player.frozen_ticks = 0;
        player.frost_slowdown = 0;
        player.freeze_phase = 0;
        player.flags_shown = 0;
        player.falling = false;
        // The game makes a new player and forgets all attributes.
        player.told = Sheet::default();
        let packets = player.settle_attributes();
        player.health = player.max_health();
        if !packets.is_empty() {
            enqueue(player, packets);
        }
        player.position = position;
        player.chunk_center = crate::world_view::center(position.xyz[0], position.xyz[2]);
        player.invulnerable_until = std::time::Instant::now() + std::time::Duration::from_secs(3);
        self.players.tracking_dirty.store(true, Ordering::Relaxed);
        Ok(true)
    }
    pub fn id(&self) -> i32 {
        self.id
    }
    pub fn initialize_game_mode(&self, game_mode: GameMode) -> Result<(), PlayerError> {
        let mut inner = self
            .players
            .inner
            .lock()
            .map_err(|_| PlayerError::Unavailable)?;
        let player = inner
            .get_mut(&self.uuid)
            .filter(|player| player.id == self.id)
            .ok_or(PlayerError::Unavailable)?;
        if player.active {
            return Err(PlayerError::Invalid);
        }
        player.profile = profile_packet(&player.identity, game_mode, player.list_name.as_deref());
        player.game_mode = game_mode;
        Ok(())
    }
    pub fn restore_health(
        &self,
        health: f32,
        hunger: crate::hunger::Hunger,
    ) -> Result<(), PlayerError> {
        if !health.is_finite() || !(0.0..=1024.0).contains(&health) || !hunger.valid() {
            return Err(PlayerError::Invalid);
        }
        let mut inner = self
            .players
            .inner
            .lock()
            .map_err(|_| PlayerError::Unavailable)?;
        let player = inner
            .get_mut(&self.uuid)
            .filter(|player| player.id == self.id && !player.active)
            .ok_or(PlayerError::Unavailable)?;
        player.health = health;
        player.hunger = hunger;
        if health <= 0.0 {
            player.death = DeathStage::Restored;
        }
        Ok(())
    }
    pub fn activate(&self) -> Result<(), PlayerError> {
        let mut inner = self
            .players
            .inner
            .lock()
            .map_err(|_| PlayerError::Unavailable)?;
        let player = inner
            .get_mut(&self.uuid)
            .filter(|player| player.id == self.id)
            .ok_or(PlayerError::Unavailable)?;
        if player.active {
            return Ok(());
        }
        let [x, _, z] = player.position.xyz;
        player.chunk_center = crate::world_view::center(x, z);
        player.active = true;
        player.send_initial_effects();
        self.players.tracking_dirty.store(true, Ordering::Relaxed);
        Ok(())
    }
    pub fn take_travel(&self) -> Result<Option<Dimension>, PlayerError> {
        let mut inner = self
            .players
            .inner
            .lock()
            .map_err(|_| PlayerError::Unavailable)?;
        Ok(inner
            .get_mut(&self.uuid)
            .filter(|player| player.id == self.id)
            .and_then(|player| player.travel.take()))
    }
    pub fn set_dimension(&self, dimension: Dimension) -> Result<(), PlayerError> {
        let mut inner = self
            .players
            .inner
            .lock()
            .map_err(|_| PlayerError::Unavailable)?;
        let player = inner
            .get_mut(&self.uuid)
            .filter(|player| player.id == self.id)
            .ok_or(PlayerError::Unavailable)?;
        player.dimension = dimension;
        Ok(())
    }
    pub fn move_to(&self, position: Position) -> Result<(), PlayerError> {
        if position.xyz.iter().any(|value| !value.is_finite())
            || position.xyz[0].abs() > 30_000_000.0
            || position.xyz[2].abs() > 30_000_000.0
            || position.xyz[1].abs() > 20_000_000.0
            || !position.yaw.is_finite()
            || !position.pitch.is_finite()
        {
            return Err(PlayerError::Invalid);
        }
        let mut inner = self
            .players
            .inner
            .lock()
            .map_err(|_| PlayerError::Unavailable)?;
        let player = inner
            .get_mut(&self.uuid)
            .filter(|player| player.id == self.id)
            .ok_or(PlayerError::Unavailable)?;
        if player.position == position {
            return Ok(());
        }
        player.count_step(position);
        if player.active && player.game_mode.mortal() && player.health > 0.0 {
            let sprinting = player.sprinting && !player.sneaking && player.hunger.level > 6;
            if position.on_ground && sprinting {
                let distance = (position.xyz[0] - player.position.xyz[0])
                    .hypot(position.xyz[2] - player.position.xyz[2]);
                player
                    .hunger
                    .exhaust((distance * 100.0).round() as f32 * 0.001);
            }
            if player.position.on_ground
                && !position.on_ground
                && position.xyz[1] > player.position.xyz[1]
            {
                player.hunger.exhaust(if sprinting { 0.2 } else { 0.05 });
                player.count_jump();
            }
        }
        if position.on_ground || position.xyz[1] != player.position.xyz[1] {
            player.falling = !position.on_ground && position.xyz[1] < player.position.xyz[1];
        }
        if position.on_ground {
            player.gliding = false;
        }
        player.position = position;
        self.players.tracking_dirty.store(true, Ordering::Relaxed);
        Ok(())
    }
    pub fn latency(&self, milliseconds: i32) -> Result<(), PlayerError> {
        let mut inner = self
            .players
            .inner
            .lock()
            .map_err(|_| PlayerError::Unavailable)?;
        let player = inner
            .get_mut(&self.uuid)
            .filter(|player| player.active && player.id == self.id)
            .ok_or(PlayerError::Unavailable)?;
        let milliseconds = milliseconds.max(0);
        if player.latency != milliseconds {
            player.latency = milliseconds;
            self.players.tracking_dirty.store(true, Ordering::Relaxed);
        }
        Ok(())
    }
}

impl Drop for PlayerHandle {
    fn drop(&mut self) {
        if let Ok(mut inner) = self.players.inner.lock()
            && inner
                .get(&self.uuid)
                .is_some_and(|player| player.id == self.id)
        {
            inner.remove(&self.uuid);
            self.players.forget_personal(self.uuid);
            self.players.tracking_dirty.store(true, Ordering::Relaxed);
        }
    }
}
fn enqueue(player: &Player, batch: impl Into<PacketBatch>) {
    send_or_disconnect(&player.outbound, &player.disconnect, batch);
}

fn send_or_disconnect(
    outbound: &mpsc::Sender<PacketBatch>,
    disconnect: &watch::Sender<bool>,
    batch: impl Into<PacketBatch>,
) {
    if *disconnect.borrow() {
        return;
    }
    if outbound.try_send(batch.into()).is_err() {
        disconnect.send_replace(true);
    }
}
fn profile_packet(identity: &Identity, game_mode: GameMode, list_name: Option<&[u8]>) -> Bytes {
    let properties: Vec<_> = identity
        .properties
        .iter()
        .map(|(name, value, signature)| (name.as_str(), value.as_str(), signature.as_deref()))
        .collect();
    let mut packet = entity_packets::player_info_add_properties(
        identity.uuid,
        &identity.name,
        true,
        &properties,
        game_mode,
    );
    if let Some(name) = list_name {
        // The display name stands before the last field, the hat.
        let hat = packet.pop();
        packet[1] |= 0x20;
        packet.push(1);
        packet.extend_from_slice(name);
        packet.extend(hat);
    }
    packet.into()
}
fn spawn_packets(uuid: Uuid, player: &ReplicatedPlayer, kind: i32) -> PacketBatch {
    let mut packets = vec![
        entity_packets::add_entity(
            player.id,
            uuid,
            kind,
            player.position.xyz,
            player.position.yaw,
            player.position.pitch,
        )
        .into(),
        entity_packets::player_metadata(player.id, 127).into(),
    ];
    if player.shared_flags != 0 {
        packets.extend(player_flag_packets(
            player.id,
            player.shared_flags,
            player.sleep.is_some(),
        ));
    }
    if player.use_flags != 0 {
        packets.push(entity_packets::using_item(player.id, player.use_flags).into());
    }
    if let Some(bed) = player.sleep {
        packets.push(entity_packets::sleep_pose(player.id, Some(bed)).into());
    }
    if player.health != 20.0 || player.spawn_revision > 0 {
        packets.push(entity_packets::mob_health(player.id, player.health).into());
    }
    if let Some(equipment) = &player.equipment {
        packets.push(equipment.clone());
    }
    packets.into()
}

#[cfg(test)]
mod tests {
    mod chunk_updates;
    mod melee;
    mod metadata;

    use super::*;
    use zerqon_protocol::codec::get_varint;

    #[test]
    fn fishing_owner_changes_on_round_trip_and_only_has_current_viewers() {
        let players = Players::new(2, 128., 0, Arc::new(EntityIds::default()));
        let (angler, incoming, _) = connect(&players, 9, "Angler");
        let (observer, _other, _) = connect(&players, 10, "Bank");
        angler.activate().unwrap();
        observer.activate().unwrap();
        let owner = || {
            players
                .fishing_view(angler.uuid, angler.id(), true)
                .unwrap()
                .unwrap()
        };
        assert_eq!(owner().viewers.len(), 1, "observer lacks the owner spawn");
        players.tracking_tick().unwrap();
        let cast = owner();
        assert_eq!(cast.viewers.len(), 2);
        for world in [Dimension::Nether, Dimension::Overworld] {
            players
                .change_dimension(
                    angler.uuid,
                    angler.id(),
                    world,
                    Position::default(),
                    &incoming,
                )
                .unwrap();
            let after = owner();
            assert_ne!(after.revision, cast.revision, "old cast must stay invalid");
            assert_eq!(after.viewers.len(), 1);
            players.tracking_tick().unwrap();
            assert_eq!(
                owner().viewers.len(),
                if world == Dimension::Overworld { 2 } else { 1 }
            );
        }
    }

    #[test]
    fn dimension_transition_rejects_late_source_batches_but_retains_global_traffic() {
        let players = Players::new(1, 128., 0, Arc::new(EntityIds::default()));
        let (handle, mut incoming, _) = connect(&players, 9, "Traveler");
        let uuid = handle.uuid;
        handle.activate().unwrap();
        while incoming.try_recv().is_ok() {}
        let before = WorldPlayers::new(Arc::clone(&players), Dimension::Overworld);
        let after = WorldPlayers::new(Arc::clone(&players), Dimension::Nether);
        let delayed = vec![(uuid, handle.id(), vec![Bytes::from_static(&[1])])];
        players
            .change_dimension(
                uuid,
                handle.id(),
                Dimension::Nether,
                Position::default(),
                &incoming,
            )
            .unwrap();
        before.dispatch_batches(delayed).unwrap();
        after
            .dispatch_batches(vec![(uuid, handle.id(), vec![Bytes::from_static(&[2])])])
            .unwrap();
        players
            .dispatch_batches(vec![(uuid, handle.id(), vec![Bytes::from_static(&[3])])])
            .unwrap();
        assert_eq!(
            drain(&mut incoming),
            [Bytes::from_static(&[2]), Bytes::from_static(&[3])]
        );
    }

    #[test]
    fn dimension_transition_counts_messages_not_reserved_capacity() {
        let players = Players::new(1, 128., 0, Arc::new(EntityIds::default()));
        let (sender, mut receiver) = mpsc::channel(32);
        let (disconnect, _) = watch::channel(false);
        let uuid = Uuid::from_u128(42);
        let player = players
            .reserve(
                Identity {
                    uuid,
                    name: "Traveler".into(),
                    properties: Vec::new(),
                },
                sender.clone(),
                disconnect,
            )
            .unwrap();
        player.activate().unwrap();
        while receiver.try_recv().is_ok() {}
        let pending = sender.try_reserve().unwrap();
        players
            .broadcast_in(Dimension::Overworld, Bytes::from_static(&[8]))
            .unwrap();
        let count = players
            .change_dimension(
                uuid,
                player.id(),
                Dimension::Nether,
                Position::default(),
                &receiver,
            )
            .unwrap();
        assert_eq!(count, 1);
        assert_eq!(receiver.try_recv().unwrap()[0].as_ref(), &[8]);
        pending.send(vec![Bytes::from_static(&[9])].into());
        assert_eq!(receiver.try_recv().unwrap()[0].as_ref(), &[9]);
    }

    type Peer = (
        PlayerHandle,
        mpsc::Receiver<PacketBatch>,
        watch::Receiver<bool>,
    );
    fn connect(players: &Arc<Players>, number: u128, name: &str) -> Peer {
        let (sender, receiver) = mpsc::channel(16);
        let (disconnect, closed) = watch::channel(false);
        let handle = players
            .reserve(
                Identity {
                    uuid: Uuid::from_u128(number),
                    name: name.into(),
                    properties: vec![],
                },
                sender,
                disconnect,
            )
            .unwrap();
        (handle, receiver, closed)
    }
    fn drain(receiver: &mut mpsc::Receiver<PacketBatch>) -> Vec<Bytes> {
        let mut packets = Vec::new();
        while let Ok(batch) = receiver.try_recv() {
            packets.extend(batch);
        }
        packets
    }

    #[test]
    fn chunk_updates_are_batched_in_view_and_dimension() {
        let players = Players::new(3, 16.0, 159, Arc::new(EntityIds::default()));
        let (one, mut local, _) = connect(&players, 1, "Local");
        let (two, mut other_world, _) = connect(&players, 2, "Nether");
        let (_three, mut inactive, _) = connect(&players, 3, "Inactive");
        one.activate().unwrap();
        two.set_dimension(Dimension::Nether).unwrap();
        two.activate().unwrap();
        let world = WorldPlayers::new(players, Dimension::Overworld);
        let center = Bytes::from_static(&[49, 0, 0]);
        let edge = Bytes::from_static(&[49, 1, 1]);
        world
            .send_chunk_updates(&[
                ((0, 0), center.clone()),
                ((-2, 0), Bytes::from_static(&[49])),
                ((1, 1), edge.clone()),
            ])
            .unwrap();
        assert_eq!(&local.try_recv().unwrap()[..], &[center, edge]);
        assert!(
            local.is_empty() && other_world.try_recv().is_err() && inactive.try_recv().is_err()
        );
    }

    #[test]
    fn initial_mode_is_sent_to_self_and_later_observers_and_cannot_change_after_activation() {
        fn mode(packets: &[Bytes], uuid: Uuid) -> i32 {
            let packet = packets
                .iter()
                .find(|packet| {
                    packet.first() == Some(&71)
                        && packet.get(1) == Some(&0x9d)
                        && packet.get(3..19) == Some(uuid.as_bytes().as_slice())
                })
                .unwrap();
            let mut body = &packet[19..];
            zerqon_protocol::codec::get_string(&mut body, 16).unwrap();
            assert_eq!(get_varint(&mut body).unwrap(), 0);
            get_varint(&mut body).unwrap()
        }
        let players = Players::new(2, 64.0, 159, Arc::new(EntityIds::default()));
        let (one, mut first, _) = connect(&players, 1, "One");
        one.initialize_game_mode(GameMode::Survival).unwrap();
        one.activate().unwrap();
        assert!(one.initialize_game_mode(GameMode::Creative).is_err());
        players.tracking_tick().unwrap();
        assert_eq!(mode(&drain(&mut first), Uuid::from_u128(1)), 0);
        let (two, mut second, _) = connect(&players, 2, "Two");
        two.activate().unwrap();
        players.tracking_tick().unwrap();
        let observed = drain(&mut second);
        assert_eq!(mode(&observed, Uuid::from_u128(1)), 0);
        assert_eq!(mode(&observed, Uuid::from_u128(2)), 1);
    }

    #[test]
    fn movement_only_resends_head_rotation_when_the_wire_angle_changes() {
        let players = Players::new(2, 64.0, 159, Arc::new(EntityIds::default()));
        let (one, mut rx, _) = connect(&players, 1, "One");
        let (two, _rx2, _) = connect(&players, 2, "Two");
        one.activate().unwrap();
        two.activate().unwrap();
        players.tracking_tick().unwrap();
        drain(&mut rx);
        for (z, yaw, rotated) in [
            (1., 0., false),
            (2., 0.1, false),
            (3., 90., true),
            (4., 450., false),
            (5., -90., true),
        ] {
            two.move_to(Position {
                xyz: [0., 64., z],
                yaw,
                ..Default::default()
            })
            .unwrap();
            players.tracking_tick().unwrap();
            let mut expected = vec![Bytes::from(entity_packets::position_sync(
                two.id(),
                [0., 64., z],
                yaw,
                0.,
                true,
            ))];
            if rotated {
                expected.push(Bytes::from(entity_packets::head_rotation(two.id(), yaw)));
            }
            assert_eq!(drain(&mut rx), expected);
        }
    }

    #[test]
    fn movement_burst_does_not_fill_an_observers_queue() {
        let players = Players::new(2, 64.0, 159, Arc::new(EntityIds::default()));
        let (one, mut rx, closed) = connect(&players, 1, "One");
        let (two, mut rx2, _) = connect(&players, 2, "Two");
        one.activate().unwrap();
        two.move_to(Position {
            yaw: 90.,
            ..Position::default()
        })
        .unwrap();
        two.activate().unwrap();
        players.tracking_tick().unwrap();
        drain(&mut rx);
        drain(&mut rx2);
        for index in 0..1000 {
            two.move_to(Position {
                xyz: [2.0 + f64::from(index) / 1000.0, 64.0, 3.0],
                ..Position::default()
            })
            .unwrap();
        }
        assert!(
            !*closed.borrow(),
            "one sender overflowed an ordinary observer"
        );
        assert!(rx.is_empty(), "movement must wait for the tracking tick");
        assert_eq!(
            players
                .query_snapshot(Uuid::from_u128(2))
                .unwrap()
                .unwrap()
                .position
                .xyz,
            [2.999, 64.0, 3.0]
        );
        players.tracking_tick().unwrap();
        assert_eq!(rx.len(), 1);
        assert_eq!(
            drain(&mut rx),
            [
                Bytes::from(entity_packets::position_sync(
                    two.id(),
                    [2.999, 64.0, 3.0],
                    0.0,
                    0.0,
                    true
                )),
                Bytes::from(entity_packets::head_rotation(two.id(), 0.0))
            ]
        );
        players.tracking_tick().unwrap();
        assert!(rx.is_empty());
    }

    #[test]
    fn latency_burst_does_not_fill_an_observers_queue() {
        let players = Players::new(2, 64.0, 159, Arc::new(EntityIds::default()));
        let (one, mut rx, closed) = connect(&players, 1, "One");
        one.activate().unwrap();
        players.tracking_tick().unwrap();
        drain(&mut rx);
        for latency in 0..1000 {
            one.latency(latency).unwrap();
        }
        assert!(!*closed.borrow());
        assert!(rx.is_empty());
        players.tracking_tick().unwrap();
        let packets = drain(&mut rx);
        assert_eq!(packets.len(), 1);
        assert_eq!(&packets[0][..3], &[71, 0x10, 1]);
        assert_eq!(get_varint(&mut &packets[0][19..]).unwrap(), 999);
    }

    #[test]
    fn simultaneous_movement_uses_both_old_and_current_observer_positions() {
        let players = Players::new(2, 16.0, 159, Arc::new(EntityIds::default()));
        let (one, mut rx, _) = connect(&players, 1, "One");
        let (two, mut rx2, _) = connect(&players, 2, "Two");
        for player in [&one, &two] {
            player
                .move_to(Position {
                    yaw: 90.,
                    ..Position::default()
                })
                .unwrap();
        }
        one.activate().unwrap();
        two.activate().unwrap();
        players.tracking_tick().unwrap();
        drain(&mut rx);
        drain(&mut rx2);
        for player in [&one, &two] {
            player
                .move_to(Position {
                    xyz: [100.0, 64.0, 0.0],
                    ..Position::default()
                })
                .unwrap();
        }
        players.tracking_tick().unwrap();
        for (receiver, expected) in [(&mut rx, two.id()), (&mut rx2, one.id())] {
            let packets = drain(receiver);
            assert_eq!(
                packets.iter().map(|packet| packet[0]).collect::<Vec<_>>(),
                [35, 85]
            );
            assert_eq!(get_varint(&mut &packets[0][1..]).unwrap(), expected);
        }
        two.move_to(Position::default()).unwrap();
        two.move_to(Position {
            xyz: [100.0, 64.0, 0.0],
            ..Position::default()
        })
        .unwrap();
        players.tracking_tick().unwrap();
        assert!(
            rx.is_empty() && rx2.is_empty(),
            "intermediate visibility must not flicker"
        );
    }

    #[test]
    fn activation_movement_and_leave_before_a_tick_do_not_publish_ghost_entities() {
        let players = Players::new(3, 16.0, 159, Arc::new(EntityIds::default()));
        let (one, mut rx, _) = connect(&players, 1, "One");
        one.activate().unwrap();
        players.tracking_tick().unwrap();
        drain(&mut rx);
        let (short, _rx2, _) = connect(&players, 2, "Short");
        short.activate().unwrap();
        drop(short);
        let (new, mut rx3, _) = connect(&players, 3, "New");
        let position = Position {
            xyz: [-8.5, -60.0, 3.5],
            yaw: 90.0,
            ..Position::default()
        };
        new.move_to(position).unwrap();
        new.activate().unwrap();
        one.move_to(Position {
            xyz: [-8.5, -60.0, 4.5],
            ..Position::default()
        })
        .unwrap();
        players.tracking_tick().unwrap();
        let packets = drain(&mut rx);
        assert_eq!(
            packets.iter().map(|packet| packet[0]).collect::<Vec<_>>(),
            [71, 1, 101]
        );
        assert_eq!(
            packets[1],
            entity_packets::add_entity(new.id(), Uuid::from_u128(3), 159, position.xyz, 90.0, 0.0)
        );
        let own = drain(&mut rx3);
        assert_eq!(own.iter().filter(|p| p[0] == 1).count(), 1);
        assert!(!own.iter().any(|p| matches!(p[0], 35 | 70 | 78)));
    }

    #[test]
    fn reconnect_removes_the_old_generation_before_publishing_the_new_one() {
        let players = Players::new(2, 16.0, 159, Arc::new(EntityIds::default()));
        let (one, mut rx, _) = connect(&players, 1, "One");
        let (two, mut rx2, _) = connect(&players, 2, "Two");
        one.activate().unwrap();
        two.activate().unwrap();
        players.tracking_tick().unwrap();
        drain(&mut rx);
        drain(&mut rx2);
        let stale = PlayerHandle {
            players: Arc::clone(&players),
            uuid: Uuid::from_u128(2),
            id: two.id(),
        };
        let old_id = two.id();
        drop(two);
        let (new, mut new_rx, _) = connect(&players, 2, "Two");
        new.activate().unwrap();
        let equipment = Bytes::from(vec![104, new.id() as u8, 0x80, 0, 1, 0]);
        players
            .set_equipment(Uuid::from_u128(2), new.id(), equipment.clone())
            .unwrap();
        assert_eq!(stale.activate(), Err(PlayerError::Unavailable));
        assert_eq!(stale.latency(500), Err(PlayerError::Unavailable));
        assert_eq!(
            stale.move_to(Position::default()),
            Err(PlayerError::Unavailable)
        );
        drop(stale);
        assert_eq!(
            players
                .query_snapshot(Uuid::from_u128(2))
                .unwrap()
                .unwrap()
                .id,
            new.id()
        );
        players.tracking_tick().unwrap();
        let packets = drain(&mut rx);
        assert_eq!(
            packets.iter().map(|p| p[0]).collect::<Vec<_>>(),
            [78, 70, 71, 1, 101, 104]
        );
        assert_eq!(packets[0], entity_packets::remove_entities(&[old_id]));
        assert_eq!(
            packets[1],
            entity_packets::player_info_remove(&[Uuid::from_u128(2)])
        );
        assert_eq!(get_varint(&mut &packets[3][1..]).unwrap(), new.id());
        assert_eq!(packets[5], equipment);
        assert!(!drain(&mut new_rx).iter().any(|p| matches!(p[0], 70 | 78)));
    }

    #[test]
    fn undelivered_tracking_batches_keep_reconnect_transitions_in_fifo_order() {
        let players = Players::new(2, 16.0, 159, Arc::new(EntityIds::default()));
        let (one, mut rx, closed) = connect(&players, 1, "One");
        let (two, _rx2, _) = connect(&players, 2, "Two");
        one.activate().unwrap();
        two.activate().unwrap();
        players.tracking_tick().unwrap();
        let old_id = two.id();
        drop(two);
        let (new, _rx3, _) = connect(&players, 2, "Two");
        new.activate().unwrap();
        players.tracking_tick().unwrap();
        assert_eq!(rx.len(), 2);
        assert!(!*closed.borrow());
        let initial = rx.try_recv().unwrap();
        let update = rx.try_recv().unwrap();
        assert!(initial.inventory_revision().is_none() && update.inventory_revision().is_none());
        let initial_spawn = initial.iter().find(|p| p[0] == 1).unwrap();
        assert_eq!(get_varint(&mut &initial_spawn[1..]).unwrap(), old_id);
        assert_eq!(update[0], entity_packets::remove_entities(&[old_id]));
        let next_spawn = update.iter().find(|p| p[0] == 1).unwrap();
        assert_eq!(get_varint(&mut &next_spawn[1..]).unwrap(), new.id());
    }

    #[test]
    fn hidden_equipment_updates_coalesce_and_reentry_keeps_tab_membership() {
        let players = Players::new(2, 16.0, 159, Arc::new(EntityIds::default()));
        let (one, mut rx, _) = connect(&players, 1, "One");
        let (two, mut rx2, _) = connect(&players, 2, "Two");
        one.activate().unwrap();
        two.activate().unwrap();
        players.tracking_tick().unwrap();
        drain(&mut rx);
        drain(&mut rx2);
        two.move_to(Position {
            xyz: [100.0, 64.0, 0.0],
            ..Position::default()
        })
        .unwrap();
        players.tracking_tick().unwrap();
        assert_eq!(
            drain(&mut rx),
            [Bytes::from(entity_packets::remove_entities(&[two.id()]))]
        );
        drain(&mut rx2);
        let mut latest = Bytes::new();
        for count in 1..=64 {
            latest = vec![104, two.id() as u8, 0x80, count, 1, 0, 0].into();
            players
                .set_equipment(Uuid::from_u128(2), two.id(), latest.clone())
                .unwrap();
        }
        players.tracking_tick().unwrap();
        assert!(rx.is_empty());
        two.move_to(Position::default()).unwrap();
        players.tracking_tick().unwrap();
        let packets = drain(&mut rx);
        assert_eq!(
            packets.iter().map(|p| p[0]).collect::<Vec<_>>(),
            [1, 101, 104]
        );
        assert_eq!(packets[2], latest);
    }

    #[test]
    fn tracking_preserves_reliable_inventory_and_block_batches_in_fifo_order() {
        let players = Players::new(2, 64.0, 159, Arc::new(EntityIds::default()));
        let (one, mut rx, _) = connect(&players, 1, "One");
        let (two, mut rx2, _) = connect(&players, 2, "Two");
        one.activate().unwrap();
        two.activate().unwrap();
        players.tracking_tick().unwrap();
        drain(&mut rx);
        drain(&mut rx2);
        let revision = InventoryRevision {
            uuid: Uuid::from_u128(1),
            entity_id: one.id(),
            generation: 11,
        };
        let inventory =
            PacketBatch::from(vec![Bytes::from_static(&[18, 0])]).with_inventory_revision(revision);
        let acknowledgement = PacketBatch::from(vec![Bytes::from_static(&[4, 17])]);
        players
            .dispatch_batches(vec![(revision.uuid, one.id(), inventory.clone())])
            .unwrap();
        for index in 0..1000 {
            two.move_to(Position {
                xyz: [2.0 + f64::from(index) / 1000.0, 64.0, 3.0],
                yaw: 90.,
                ..Position::default()
            })
            .unwrap();
        }
        players
            .dispatch_batches(vec![(revision.uuid, one.id(), acknowledgement.clone())])
            .unwrap();
        players.tracking_tick().unwrap();
        assert_eq!(rx.try_recv().unwrap(), inventory);
        assert_eq!(rx.try_recv().unwrap(), acknowledgement);
        let tracking = rx.try_recv().unwrap();
        assert!(tracking.inventory_revision().is_none());
        assert_eq!(tracking.iter().map(|p| p[0]).collect::<Vec<_>>(), [35, 85]);
        assert!(rx.is_empty());
    }

    #[test]
    fn a_genuinely_slow_observer_still_disconnects_without_affecting_other_observers() {
        let players = Players::new(3, 64.0, 159, Arc::new(EntityIds::default()));
        let (one, mut rx, slow_closed) = connect(&players, 1, "Slow");
        let (two, mut rx2, fast_closed) = connect(&players, 2, "Fast");
        let (three, mut rx3, _) = connect(&players, 3, "Mover");
        for player in [&one, &two, &three] {
            player.activate().unwrap();
        }
        players.tracking_tick().unwrap();
        drain(&mut rx);
        drain(&mut rx2);
        drain(&mut rx3);
        for index in 0..17 {
            three
                .move_to(Position {
                    xyz: [2.0 + f64::from(index) / 100.0, 64.0, 3.0],
                    ..Position::default()
                })
                .unwrap();
            players.tracking_tick().unwrap();
            assert_eq!(rx2.len(), 1);
            drain(&mut rx2);
            drain(&mut rx3);
        }
        assert!(*slow_closed.borrow());
        assert!(!*fast_closed.borrow());
        assert_eq!(rx.len(), 16);
        assert_eq!(
            players.count(),
            3,
            "disconnect notification is separate from player lifetime"
        );
        drain(&mut rx);
        three.move_to(Position::default()).unwrap();
        players.tracking_tick().unwrap();
        assert!(
            rx.is_empty(),
            "a failed observer cannot reuse the global baseline"
        );
        assert!(!rx2.is_empty());
    }

    #[test]
    fn joining_sixty_four_players_waits_for_one_tracking_batch() {
        let players = Players::new(64, 64.0, 159, Arc::new(EntityIds::default()));
        let mut peers: Vec<_> = (1..=64)
            .map(|id| {
                let peer = connect(&players, id, &format!("P{id}"));
                peer.0.activate().unwrap();
                peer
            })
            .collect();
        assert!(peers.iter().all(|(_, _, closed)| !*closed.borrow()));
        assert!(peers.iter().all(|(_, receiver, _)| receiver.is_empty()));
        players.tracking_tick().unwrap();
        for (_, receiver, closed) in &mut peers {
            assert!(!*closed.borrow());
            assert_eq!(receiver.len(), 1);
            let packets = drain(receiver);
            assert_eq!(packets.iter().filter(|p| p[0] == 71).count(), 64);
            assert_eq!(packets.iter().filter(|p| p[0] == 1).count(), 63);
        }
    }

    #[test]
    fn separated_groups_receive_local_motion_and_global_latency_including_self() {
        let players = Players::new(160, 16., 159, Arc::new(EntityIds::default()));
        let mut group: Vec<_> = (0..160)
            .map(|i| {
                let peer = connect(&players, 160 - i, &format!("P{i}"));
                peer.0
                    .move_to(Position {
                        xyz: [64. * (i / 20) as f64 + 8.5, 64., 8.5],
                        ..Default::default()
                    })
                    .unwrap();
                peer.0.activate().unwrap();
                peer
            })
            .collect();
        players.tracking_tick().unwrap();
        for (i, (peer, rx, _)) in group.iter_mut().enumerate() {
            drain(rx);
            peer.move_to(Position {
                xyz: [64. * (i / 20) as f64 + 9.5, 64., 8.5],
                ..Default::default()
            })
            .unwrap();
            peer.latency(1000 + i as i32).unwrap();
        }
        players.tracking_tick().unwrap();
        let ids: Vec<_> = group.iter().map(|p| p.0.id()).collect();
        for (i, (_, rx, closed)) in group.iter_mut().enumerate() {
            assert!(!*closed.borrow());
            let batch = rx.try_recv().unwrap();
            assert!(batch.shared.is_some());
            let mut latency = BTreeMap::new();
            let mut motion = Vec::new();
            for packet in batch.wire_packets() {
                let mut data = &packet[1..];
                match packet[0] {
                    71 => {
                        assert_eq!(data[0], 0x10);
                        data = &data[1..];
                        let count = get_varint(&mut data).unwrap();
                        assert!((1..=11).contains(&count));
                        for _ in 0..count {
                            let uuid = Uuid::from_slice(&data[..16]).unwrap();
                            data = &data[16..];
                            assert_eq!(latency.insert(uuid, get_varint(&mut data).unwrap()), None);
                        }
                        assert!(data.is_empty());
                    }
                    54 => {
                        motion.push(get_varint(&mut data).unwrap());
                        // Grounded, 1 block east, no vertical or Z motion.
                        assert_eq!(data, [1, 0x10, 0, 0, 0, 0, 0]);
                    }
                    _ => panic!("unexpected tracking packet"),
                }
            }
            assert_eq!(latency.len(), 160);
            for j in 0..160 {
                assert_eq!(latency[&Uuid::from_u128(160 - j)], 1000 + j as i32);
            }
            let expected: Vec<_> = (0..160)
                .rev()
                .filter(|&j| j / 20 == i / 20 && j != i)
                .map(|j| ids[j])
                .collect();
            assert_eq!(motion, expected);
        }
        group[0]
            .0
            .move_to(Position {
                xyz: [16., 64., 8.5],
                ..Default::default()
            })
            .unwrap();
        players.tracking_tick().unwrap();
        let movement = drain(&mut group[1].1);
        assert_eq!(movement.len(), 1);
        assert_eq!(movement[0][0], 54);
        let mut data = &movement[0][1..];
        assert_eq!(get_varint(&mut data).unwrap(), ids[0]);
        assert_eq!(data, [1, 0x68, 0, 0, 0, 0, 0]);
        assert!(group[20].1.is_empty());
    }

    #[test]
    #[ignore = "manual comparison of player replication workloads"]
    fn measure_tracking_fanout() {
        for (size, stride, moving) in [(1000, 0.0, 1), (1000, 192.0, 1000), (250, 0.0, 250)] {
            let players = Players::new(size, 64.0, 159, Arc::new(EntityIds::default()));
            let mut peers: Vec<_> = (0..size)
                .map(|i| {
                    let peer = connect(&players, i as u128 + 1, &format!("P{i}"));
                    peer.0
                        .move_to(Position {
                            xyz: [i as f64 * stride, 64.0, 0.0],
                            ..Default::default()
                        })
                        .unwrap();
                    peer.0.activate().unwrap();
                    peer
                })
                .collect();
            players.tracking_tick().unwrap();
            for (_, rx, _) in &mut peers {
                drop(rx.try_recv().unwrap());
            }
            let mut times = Vec::new();
            for tick in 1..=35 {
                for (i, (peer, _, _)) in peers.iter().take(moving).enumerate() {
                    peer.move_to(Position {
                        xyz: [i as f64 * stride, 64.0, f64::from(tick % 2)],
                        ..Default::default()
                    })
                    .unwrap();
                }
                let start = std::time::Instant::now();
                players.tracking_tick().unwrap();
                if tick > 5 {
                    times.push(start.elapsed());
                }
                for (i, (_, rx, closed)) in peers.iter_mut().enumerate() {
                    assert!(!*closed.borrow());
                    let len = rx.try_recv().map_or(0, |batch| batch.len());
                    let expected = if stride > 64.0 {
                        0
                    } else {
                        moving - usize::from(i < moving)
                    };
                    assert_eq!(len, expected, "peer {i}");
                }
            }
            times.sort_unstable();
            println!(
                "players={size} stride={stride} moving={moving} p50={:?} p95={:?}",
                times[14], times[28]
            );
        }
    }

    #[test]
    #[ignore = "manual optimized-profile tracking resource measurement"]
    fn measure_sixty_four_player_tracking_resource_cost() {
        let players = Players::new(64, 64.0, 159, Arc::new(EntityIds::default()));
        let mut peers: Vec<_> = (1..=64)
            .map(|id| {
                let peer = connect(&players, id, &format!("P{id}"));
                peer.0.activate().unwrap();
                peer
            })
            .collect();
        players.tracking_tick().unwrap();
        for (_, receiver, _) in &mut peers {
            drain(receiver);
        }
        let mut times = Vec::new();
        let mut payload_bytes = 0;
        let mut references = 0;
        let mut shared_payloads = 0;
        for tick in 0..220 {
            for (index, (handle, _, _)) in peers.iter().enumerate() {
                handle
                    .move_to(Position {
                        xyz: [
                            (index % 8) as f64 * 4.0 + f64::from(tick % 2) / 10.0,
                            64.0,
                            (index / 8) as f64 * 4.0,
                        ],
                        yaw: (tick % 2) as f32 * 90.,
                        ..Position::default()
                    })
                    .unwrap();
            }
            let start = std::time::Instant::now();
            players.tracking_tick().unwrap();
            if tick >= 20 {
                times.push(start.elapsed().as_secs_f64() * 1000.0);
            }
            let mut batches = Vec::new();
            for (_, receiver, closed) in &mut peers {
                assert!(!*closed.borrow());
                assert_eq!(receiver.len(), 1);
                batches.push(receiver.try_recv().unwrap());
            }
            if tick == 219 {
                payload_bytes = batches
                    .iter()
                    .flat_map(|batch| batch.iter())
                    .map(Bytes::len)
                    .sum::<usize>();
                references = batches.iter().map(|batch| batch.len()).sum::<usize>();
                shared_payloads = batches
                    .iter()
                    .flat_map(|batch| batch.iter())
                    .map(|packet| (packet.as_ptr(), packet.len()))
                    .collect::<std::collections::BTreeSet<_>>()
                    .len();
            }
        }
        times.sort_by(f64::total_cmp);
        assert_eq!(players.replicated.lock().unwrap().members.len(), 64);
        assert_eq!(references, 64 * 63 * 2);
        assert_eq!(shared_payloads, 128);
        println!(
            "players=64 measured_ticks=200 tracking_median_ms={:.6} tracking_p95_ms={:.6} retained_snapshot_entries=64 retained_record_bytes={} queued_batches_per_tick=64 packet_references={} unique_payloads={} payload_bytes_per_tick={}",
            times[100],
            times[189],
            std::mem::size_of::<ReplicatedPlayer>(),
            references,
            shared_payloads,
            payload_bytes
        );
    }

    #[test]
    fn bounded_queries_exclude_inactive_sessions_and_track_reconnect_identity() {
        let players = Players::new(4, 64.0, 159, Arc::new(EntityIds::default()));
        let uuid = Uuid::from_u128(1);
        let (first, _rx, _) = connect(&players, 1, "One");
        assert!(players.query_snapshot(uuid).unwrap().is_none());
        assert!(players.snapshots_bounded(0).unwrap().is_empty());
        first.activate().unwrap();
        let first_id = first.id();
        assert_eq!(players.query_snapshot(uuid).unwrap().unwrap().id, first_id);
        assert!(matches!(
            players.snapshots_bounded(0),
            Err(PlayerError::Capacity)
        ));
        assert_eq!(players.snapshots_bounded(1).unwrap().len(), 1);
        drop(first);
        assert!(players.query_snapshot(uuid).unwrap().is_none());
        let (second, _rx, _) = connect(&players, 1, "One");
        second.activate().unwrap();
        assert_ne!(second.id(), first_id);
        assert_eq!(
            players.query_snapshot(uuid).unwrap().unwrap().id,
            second.id()
        );
    }

    #[test]
    fn native_registry_reads_report_busy_instead_of_waiting_on_a_mutex() {
        let players = Players::new(4, 64.0, 159, Arc::new(EntityIds::default()));
        let held = players.inner.lock().unwrap();
        assert!(matches!(players.try_count(), Err(PlayerError::Unavailable)));
        assert!(matches!(
            players.query_snapshot(Uuid::from_u128(1)),
            Err(PlayerError::Unavailable)
        ));
        assert!(matches!(
            players.snapshots_bounded(4),
            Err(PlayerError::Unavailable)
        ));
        drop(held);
        assert_eq!(players.try_count().unwrap(), 0);
    }

    #[test]
    fn equipment_cache_is_applied_before_activation_and_on_visibility_reentry() {
        let players = Players::new(20, 32.0, 159, Arc::new(EntityIds::default()));
        let (first, mut first_rx, _) = connect(&players, 1, "One");
        let equipment = Bytes::from(vec![104, first.id() as u8, 0x80, 0, 1, 0]);
        players
            .set_equipment(Uuid::from_u128(1), first.id(), equipment.clone())
            .unwrap();
        first.activate().unwrap();
        players.tracking_tick().unwrap();
        drain(&mut first_rx);
        let (second, mut second_rx, _) = connect(&players, 2, "Two");
        second.activate().unwrap();
        players.tracking_tick().unwrap();
        assert!(drain(&mut second_rx).contains(&equipment));
        second
            .move_to(Position {
                xyz: [100.0, 64.0, 0.0],
                ..Position::default()
            })
            .unwrap();
        players.tracking_tick().unwrap();
        drain(&mut second_rx);
        second.move_to(Position::default()).unwrap();
        players.tracking_tick().unwrap();
        assert!(drain(&mut second_rx).contains(&equipment));
        let wrong = Bytes::from_static(&[104, 0]);
        players
            .set_equipment(Uuid::from_u128(1), first.id() + 100, wrong.clone())
            .unwrap();
        assert!(!drain(&mut second_rx).contains(&wrong));
    }

    #[test]
    fn mob_batches_use_active_snapshots_and_connection_generation() {
        let ids = Arc::new(EntityIds::default());
        ids.advance_past(100).unwrap();
        let players = Players::new(20, 64.0, 159, ids);
        let (first, mut rx, _) = connect(&players, 1, "One");
        first.activate().unwrap();
        players.tracking_tick().unwrap();
        drain(&mut rx);
        assert_eq!(first.id(), 101);
        let snapshot = players.snapshots().unwrap();
        assert_eq!(snapshot.len(), 1);
        assert_eq!(snapshot[0].name, "One");
        players
            .dispatch_batches(vec![(
                snapshot[0].uuid,
                first.id() + 1,
                vec![Bytes::from_static(&[1])],
            )])
            .unwrap();
        assert!(drain(&mut rx).is_empty());
        players
            .dispatch_batches(vec![(
                snapshot[0].uuid,
                first.id(),
                vec![Bytes::from_static(&[2]), Bytes::from_static(&[3])],
            )])
            .unwrap();
        assert_eq!(
            drain(&mut rx),
            [Bytes::from_static(&[2]), Bytes::from_static(&[3])]
        );
    }
    #[test]
    fn joining_players_receive_tab_entries_and_distinct_entity_ids() {
        let players = Players::new(20, 64.0, 159, Arc::new(EntityIds::default()));
        let (first, mut first_rx, _) = connect(&players, 1, "One");
        first.activate().unwrap();
        players.tracking_tick().unwrap();
        drain(&mut first_rx);
        let (second, mut second_rx, _) = connect(&players, 2, "Two");
        second.activate().unwrap();
        players.tracking_tick().unwrap();
        assert_ne!(first.id(), second.id());
        assert_eq!(players.count(), 2);
        let first_packets = drain(&mut first_rx);
        assert!(
            first_packets
                .iter()
                .any(|p| p[0] == 71 && p.windows(3).any(|s| s == b"Two"))
        );
        assert!(
            first_packets
                .iter()
                .any(|p| p[0] == 1 && get_varint(&mut &p[1..]).unwrap() == second.id())
        );
        let second_packets = drain(&mut second_rx);
        assert!(
            second_packets
                .iter()
                .any(|p| p[0] == 71 && p.windows(3).any(|s| s == b"One"))
        );
    }
    #[test]
    fn movement_and_leaving_update_other_players() {
        let players = Players::new(20, 64.0, 159, Arc::new(EntityIds::default()));
        let (first, mut first_rx, _) = connect(&players, 1, "One");
        first.activate().unwrap();
        let (second, mut second_rx, _) = connect(&players, 2, "Two");
        second.activate().unwrap();
        players.tracking_tick().unwrap();
        drain(&mut first_rx);
        drain(&mut second_rx);
        second
            .move_to(Position {
                xyz: [2.0, 64.0, 3.0],
                yaw: 90.0,
                ..Position::default()
            })
            .unwrap();
        players.tracking_tick().unwrap();
        assert!(drain(&mut first_rx).iter().any(|p| p[0] == 35));
        drop(second);
        players.tracking_tick().unwrap();
        let packets = drain(&mut first_rx);
        assert!(packets.iter().any(|p| p[0] == 70));
        assert!(packets.iter().any(|p| p[0] == 78));
        assert_eq!(players.count(), 1);
    }
    #[test]
    fn view_distance_removes_and_respawns_entities_without_removing_tab() {
        let players = Players::new(20, 16.0, 159, Arc::new(EntityIds::default()));
        let (one, mut rx, _) = connect(&players, 1, "One");
        one.activate().unwrap();
        let (two, mut rx2, _) = connect(&players, 2, "Two");
        two.activate().unwrap();
        players.tracking_tick().unwrap();
        drain(&mut rx);
        drain(&mut rx2);
        two.move_to(Position {
            xyz: [100.0, 64.0, 0.0],
            ..Position::default()
        })
        .unwrap();
        players.tracking_tick().unwrap();
        let packets = drain(&mut rx);
        assert!(packets.iter().any(|p| p[0] == 78));
        assert!(!packets.iter().any(|p| p[0] == 70));
        drain(&mut rx2);
        two.move_to(Position::default()).unwrap();
        players.tracking_tick().unwrap();
        assert!(drain(&mut rx).iter().any(|p| p[0] == 1));
        assert!(drain(&mut rx2).iter().any(|p| p[0] == 1));
    }
    #[test]
    fn duplicate_identity_and_capacity_are_rejected_without_kicking_original() {
        let players = Players::new(1, 64.0, 159, Arc::new(EntityIds::default()));
        let (one, _, closed) = connect(&players, 1, "One");
        let (sender, _) = mpsc::channel(1);
        let (stop, _) = watch::channel(false);
        assert!(matches!(
            players.reserve(
                Identity {
                    uuid: Uuid::from_u128(1),
                    name: "One".into(),
                    properties: vec![]
                },
                sender.clone(),
                stop.clone()
            ),
            Err(PlayerError::Duplicate)
        ));
        assert!(matches!(
            players.reserve(
                Identity {
                    uuid: Uuid::from_u128(2),
                    name: "Two".into(),
                    properties: vec![]
                },
                sender,
                stop
            ),
            Err(PlayerError::Capacity)
        ));
        assert!(!*closed.borrow());
        drop(one);
    }
    #[test]
    fn invalid_positions_cannot_poison_a_later_snapshot() {
        let players = Players::new(2, 64.0, 159, Arc::new(EntityIds::default()));
        let (one, _, _) = connect(&players, 1, "One");
        for coordinate in [f64::NAN, f64::INFINITY, 30_000_001.0] {
            assert_eq!(
                one.move_to(Position {
                    xyz: [coordinate, 64.0, 0.0],
                    ..Position::default()
                }),
                Err(PlayerError::Invalid)
            );
        }
    }
}

/// A dimension-scoped view: position queries and broadcasts only reach players inside it.
#[derive(Clone)]
pub struct WorldPlayers {
    players: Arc<Players>,
    dimension: Dimension,
}

impl WorldPlayers {
    pub(crate) fn rules(&self) -> &crate::runtime::rules::Rules {
        &self.players.rules
    }
    pub fn new(players: Arc<Players>, dimension: Dimension) -> Self {
        Self { players, dimension }
    }
    pub fn snapshots(&self) -> Result<Vec<PlayerSnapshot>, PlayerError> {
        self.players.snapshots_in(self.dimension)
    }
    pub fn broadcast(&self, packet: Bytes) -> Result<(), PlayerError> {
        self.players.broadcast_in(self.dimension, packet)
    }
    /// A world worker may finish after a viewer has moved to another world.
    /// Check membership at enqueue time under the same lock as travel.
    pub fn dispatch_batches<B: Into<PacketBatch>>(
        &self,
        batches: Vec<(Uuid, i32, B)>,
    ) -> Result<(), PlayerError> {
        self.players
            .dispatch_batches_in(Some(self.dimension), batches)
    }
    pub(crate) fn view_distance(&self) -> i32 {
        (self.players.radius / 16.0).ceil() as i32
    }

    pub(crate) fn living_count(&self) -> Result<usize, PlayerError> {
        let inner = self
            .players
            .inner
            .lock()
            .map_err(|_| PlayerError::Unavailable)?;
        Ok(inner
            .values()
            .filter(|p| p.present_in(self.dimension))
            .count())
    }

    pub(crate) fn living_positions(&self) -> Result<Vec<[f64; 3]>, PlayerError> {
        let inner = self
            .players
            .inner
            .lock()
            .map_err(|_| PlayerError::Unavailable)?;
        Ok(inner
            .values()
            .filter(|p| p.present_in(self.dimension))
            .map(|p| p.position.xyz)
            .collect())
    }

    /// Simulation follows current positions independently of client chunk delivery.
    pub(crate) fn simulation_centers(&self) -> Result<Vec<(i32, i32)>, PlayerError> {
        let inner = self
            .players
            .inner
            .lock()
            .map_err(|_| PlayerError::Unavailable)?;
        Ok(inner
            .values()
            .filter(|p| p.active && p.dimension == self.dimension)
            .map(|p| crate::world_view::center(p.position.xyz[0], p.position.xyz[2]))
            .collect())
    }

    pub(crate) fn chunk_centers(&self) -> Result<Vec<(i32, i32)>, PlayerError> {
        let inner = self
            .players
            .inner
            .lock()
            .map_err(|_| PlayerError::Unavailable)?;
        Ok(inner
            .values()
            .filter(|p| p.active && p.dimension == self.dimension)
            .map(|p| p.chunk_center)
            .collect())
    }

    pub(crate) fn send_chunk_updates(
        &self,
        updates: &[crate::edit_packets::ChunkUpdate],
    ) -> Result<(), PlayerError> {
        let Some(&((x, z), _)) = updates.first() else {
            return Ok(());
        };
        // Skip the complete batch outside the edited area. A fill may contain
        // hundreds of section packets, with multiple packets per column.
        let mut min = (x, z);
        let mut max = (x, z);
        for &((x, z), _) in &updates[1..] {
            min = (min.0.min(x), min.1.min(z));
            max = (max.0.max(x), max.1.max(z));
        }
        let radius = self.view_distance();
        let x_range = min.0.saturating_sub(radius)..=max.0.saturating_add(radius);
        let z_range = min.1.saturating_sub(radius)..=max.1.saturating_add(radius);
        let inner = self
            .players
            .inner
            .lock()
            .map_err(|_| PlayerError::Unavailable)?;
        for player in inner
            .values()
            .filter(|p| p.active && p.dimension == self.dimension)
        {
            let (cx, cz) = player.chunk_center;
            if !x_range.contains(&cx) || !z_range.contains(&cz) {
                continue;
            }
            if updates.len() == 1 {
                enqueue(player, vec![updates[0].1.clone()]);
                continue;
            }
            let packets: Vec<_> = updates
                .iter()
                .filter(|((x, z), _)| cx.abs_diff(*x).max(cz.abs_diff(*z)) <= radius as u32)
                .map(|(_, packet)| packet.clone())
                .collect();
            if !packets.is_empty() {
                enqueue(player, packets);
            }
        }
        Ok(())
    }
    pub(crate) fn blast_targets(
        &self,
        center: [f64; 3],
        reach: f64,
    ) -> Result<Vec<(Uuid, i32)>, PlayerError> {
        self.players.blast_targets_in(self.dimension, center, reach)
    }
    pub(crate) fn combat_targets(&self) -> Result<Vec<zerqon_entities::PlayerTarget>, PlayerError> {
        self.players.combat_targets_in(self.dimension)
    }
}

impl std::ops::Deref for WorldPlayers {
    type Target = Players;
    fn deref(&self) -> &Players {
        &self.players
    }
}
