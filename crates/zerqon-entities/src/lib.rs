use serde::{Deserialize, Serialize};
use std::{
    collections::{BTreeMap, BTreeSet, HashSet},
    f64::consts::FRAC_1_SQRT_2,
};
use uuid::Uuid;
mod care;
pub mod dragon;
mod effects;
mod extra;
mod husbandry;
mod kind;
mod kinds;
mod leash;
mod spawning;
mod wild;
pub use care::Care;
pub use extra::{Extra, Offer, Trade};
pub use husbandry::{AnimalAction, WOOL};
mod navigation;
pub use effects::MobEffect;
/// What only stands or hangs somewhere.
pub const PROPS: [&str; 10] = [
    "minecraft:item_frame",
    "minecraft:glow_item_frame",
    "minecraft:painting",
    "minecraft:armor_stand",
    "minecraft:end_crystal",
    "minecraft:text_display",
    "minecraft:block_display",
    "minecraft:item_display",
    "minecraft:interaction",
    "minecraft:marker",
];
/// Minecarts and boats, which the server moves itself.
pub const VEHICLES: [&str; 27] = [
    "minecraft:minecart",
    "minecraft:chest_minecart",
    "minecraft:hopper_minecart",
    "minecraft:furnace_minecart",
    "minecraft:tnt_minecart",
    "minecraft:oak_boat",
    "minecraft:spruce_boat",
    "minecraft:birch_boat",
    "minecraft:jungle_boat",
    "minecraft:acacia_boat",
    "minecraft:cherry_boat",
    "minecraft:dark_oak_boat",
    "minecraft:pale_oak_boat",
    "minecraft:mangrove_boat",
    "minecraft:poplar_boat",
    "minecraft:oak_chest_boat",
    "minecraft:spruce_chest_boat",
    "minecraft:birch_chest_boat",
    "minecraft:jungle_chest_boat",
    "minecraft:acacia_chest_boat",
    "minecraft:cherry_chest_boat",
    "minecraft:dark_oak_chest_boat",
    "minecraft:pale_oak_chest_boat",
    "minecraft:mangrove_chest_boat",
    "minecraft:poplar_chest_boat",
    "minecraft:bamboo_raft",
    "minecraft:bamboo_chest_raft",
];

pub use kind::{Category, MobKind, Motion, Shot, Temper};
pub use leash::{Leash, LeashEvent, knot_position};
pub use navigation::Brain as NavigationState;
mod physics;
pub use physics::{
    Movement, PhysicsError, body_bounds, can_reach_box, clip_motion, clip_shapes, move_mob,
    scaled_bounds,
};
pub use spawning::{SpawnEntry, Spawns};
use wild::{Census, Foe};
pub use wild::{Gift, Person, Wanted};

pub const TICKS_PER_SECOND: u32 = 20;
const MAX_ENTITIES: usize = 10_000;
const ROUTES_PER_TICK: usize = 16;
const BORDER: f64 = 29_999_984.0;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum SpawnRules {
    #[default]
    Overworld,
    Nether,
    End,
}

#[derive(Clone, Copy, PartialEq, Eq, Debug, Default)]
pub enum SpawnHabitat {
    #[default]
    Temperate,
    Desert,
    Snow,
    Mountains,
    SoulSandValley,
}

pub const CREEPER_FUSE: u8 = 30;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Igniter {
    FlintAndSteel,
    FireCharge,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum DamageCause {
    Generic,
    Player(i32),
    Mob,
    Fall,
    Fire,
    Explosion,
    Arrow,
    Drown,
    Magic,
    Wither,
    Lava,
}

impl DamageCause {
    /// Armor does not help against falls, fire, water and magic.
    fn meets_armor(self) -> bool {
        matches!(
            self,
            Self::Player(_) | Self::Mob | Self::Explosion | Self::Arrow
        )
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum MobSound {
    Ambient,
    Step,
    Jump,
    Squish,
    Primed,
    Shoot,
    Teleport,
    Stare,
    Angry,
}

impl MobKind {
    const PASSIVE: [Self; 4] = [Self::Pig, Self::Cow, Self::Sheep, Self::Chicken];
    const HOSTILE: [Self; 4] = [Self::Zombie, Self::Spider, Self::Creeper, Self::Skeleton];
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Mob {
    pub id: i32,
    pub uuid: Uuid,
    pub kind: MobKind,
    #[serde(rename = "position_bits", with = "array_bits")]
    pub position: [f64; 3],
    #[serde(rename = "velocity_bits", with = "array_bits")]
    pub velocity: [f64; 3],
    #[serde(rename = "yaw_bits", with = "float_bits")]
    pub yaw: f32,
    #[serde(rename = "pitch_bits", with = "float_bits")]
    pub pitch: f32,
    #[serde(rename = "health_bits", with = "float_bits")]
    pub health: f32,
    pub on_ground: bool,
    #[serde(rename = "wander_target_bits", with = "array_bits")]
    pub wander_target: [f64; 2],
    pub wander_ticks: u16,
    pub attack_cooldown: u16,
    #[serde(default)]
    pub age: i32,
    #[serde(default)]
    pub forced_age: i32,
    #[serde(default)]
    pub love_ticks: u16,
    #[serde(default, skip_serializing_if = "zero_fire")]
    pub fire_ticks: u8,
    #[serde(default, skip_serializing_if = "zero_fire")]
    pub fuse: u8,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub ignited: bool,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub from_bucket: bool,
    #[serde(default, rename = "head_yaw_bits", with = "float_bits")]
    pub head_yaw: f32,
    #[serde(default, skip_serializing_if = "zero_fire")]
    pub hurt_ticks: u8,
    /// While this lasts, a death counts for the player who struck last.
    #[serde(default, skip_serializing_if = "zero_fire")]
    pub credit: u8,
    #[serde(default, rename = "last_damage_bits", with = "float_bits")]
    pub last_damage: f32,
    #[serde(default, skip_serializing_if = "zero_fire")]
    pub death_ticks: u8,
    #[serde(default, rename = "fall_bits", with = "float_bits")]
    pub fall_distance: f32,
    #[serde(default, skip_serializing_if = "zero_fire")]
    pub draw_ticks: u8,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub aggressive: bool,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub effects: Vec<MobEffect>,
    #[serde(default, skip_serializing_if = "zero_fire")]
    pub coat: u8,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub sheared: bool,
    #[serde(default, skip_serializing_if = "zero_fire")]
    pub grazing: u8,
    #[serde(default, skip_serializing_if = "Extra::is_plain")]
    pub extra: Extra,
}
fn zero_fire(ticks: &u8) -> bool {
    *ticks == 0
}

impl Mob {
    pub fn is_baby(&self) -> bool {
        self.age < 0
    }
    pub fn scale(&self) -> f64 {
        let young = if self.is_baby() {
            self.kind.young_scale()
        } else {
            1.0
        };
        young
            * match self.kind {
                MobKind::Phantom => 1.0 + 0.15 * f64::from(self.extra.size),
                kind if kind.sized() => f64::from(self.extra.size.max(1)),
                _ => 1.0,
            }
    }
    pub fn dimensions(&self) -> [f64; 2] {
        self.kind.dimensions().map(|value| value * self.scale())
    }
    pub fn can_feed(&self) -> bool {
        self.alive()
            && (self.kind.breeds() || self.kind.grows() && self.is_baby())
            && (self.age < 0 || (self.age == 0 && self.love_ticks == 0))
    }
    pub fn alive(&self) -> bool {
        self.death_ticks == 0 && self.health > 0.0
    }
    pub fn can_ignite(&self) -> bool {
        self.kind == MobKind::Creeper && self.alive() && !self.ignited
    }
    fn blank(id: i32, uuid: Uuid, kind: MobKind, position: [f64; 3], yaw: f32) -> Self {
        Self {
            id,
            uuid,
            kind,
            position,
            velocity: [0.0; 3],
            yaw,
            pitch: 0.0,
            health: kind.maximum_health(),
            on_ground: false,
            wander_target: [position[0], position[2]],
            wander_ticks: 0,
            attack_cooldown: 0,
            fuse: 0,
            ignited: false,
            from_bucket: false,
            age: 0,
            forced_age: 0,
            love_ticks: 0,
            fire_ticks: 0,
            head_yaw: yaw,
            hurt_ticks: 0,
            credit: 0,
            last_damage: 0.0,
            death_ticks: 0,
            fall_distance: 0.0,
            draw_ticks: 0,
            aggressive: false,
            effects: Vec::new(),
            coat: 0,
            sheared: false,
            grazing: 0,
            extra: Extra::default(),
        }
    }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Snapshot {
    pub schema: u32,
    pub tick: u64,
    pub random_state: u64,
    pub entities: Vec<Mob>,
    #[serde(default, deserialize_with = "deserialize_navigation")]
    pub navigation: BTreeMap<i32, NavigationState>,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub pending_loot: BTreeMap<Uuid, AnimalDrop>,
}

#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
pub struct AnimalDrop {
    pub kind: MobKind,
    #[serde(with = "array_bits")]
    pub position: [f64; 3],
    pub meat: u8,
    pub leather: u8,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub wool: Option<u8>,
    /// A dead mob leaves what its loot table says. Without this the counts
    /// above are meant, as for the wool of a shorn sheep.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub death: Option<Death>,
}

/// What a loot table asks about a death.
#[derive(Clone, Copy, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct Death {
    pub by_player: bool,
    pub burning: bool,
    pub smelts: bool,
    pub by_skeleton: bool,
    pub looting: u8,
    pub sheared: bool,
    pub coat: u8,
    /// Of slimes and magma cubes.
    pub size: u8,
}

/// What the next hit is made with, beyond its damage.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Weapon {
    pub by_player: bool,
    pub skeleton: bool,
    pub looting: u8,
    /// The level of fire aspect.
    pub fire: u8,
    /// A push along the look of the attacker, on top of the usual one.
    pub push: f64,
    pub yaw: f32,
}

#[derive(Clone, Copy, Debug)]
pub struct PlayerTarget {
    pub id: i32,
    pub position: [f64; 3],
    pub attackable: bool,
}

pub trait WorldQuery {
    fn grass_at(&self, _position: [i32; 3]) -> bool {
        false
    }
    fn rabbit_ground(&self, _x: i32, _y: i32, _z: i32) -> bool {
        false
    }

    /// True if standing in this cell or on its support would harm a ground mob.
    fn hazardous_ground(&self, _x: i32, _feet_y: i32, _z: i32) -> bool {
        false
    }

    fn water_at(&self, _x: i32, _y: i32, _z: i32) -> bool {
        false
    }
    fn lava_at(&self, _x: i32, _y: i32, _z: i32) -> bool {
        false
    }
    /// The part of the height of a fall that counts on this block, what the
    /// block adds to it and how much harm it does.
    fn landing(&self, _x: i32, _y: i32, _z: i32) -> Option<[f64; 3]> {
        None
    }
    fn climbable_at(&self, _x: i32, _y: i32, _z: i32) -> bool {
        false
    }
    fn block_solid(&self, x: i32, y: i32, z: i32) -> bool;
    /// Whether the dragon breaks this block. Nothing means that it flies
    /// through without noticing.
    fn breakable(&self, x: i32, y: i32, z: i32) -> Option<bool> {
        self.block_solid(x, y, z).then_some(true)
    }
    fn block_collision(&self, x: i32, y: i32, z: i32) -> BlockCollision<'_> {
        if self.block_solid(x, y, z) {
            BlockCollision::Full
        } else {
            BlockCollision::Empty
        }
    }
    fn surface_y(&self, x: i32, z: i32) -> Option<i32>;
    fn surface_height(&self, x: i32, z: i32) -> Option<f64> {
        self.surface_y(x, z).map(f64::from)
    }
    fn loaded_at(&self, _x: i32, _z: i32) -> bool {
        true
    }
    fn floor_below(&self, _x: i32, _y: i32, _z: i32, _depth: i32) -> Option<f64> {
        None
    }
    fn block_light_near(&self, _x: i32, _y: i32, _z: i32) -> u8 {
        0
    }
    /// True when daylight reaches a potential hostile spawn even under cover.
    fn daylit_at(&self, _x: i32, _y: i32, _z: i32) -> bool {
        false
    }
}

#[derive(Clone, Copy, Debug)]
pub enum BlockCollision<'a> {
    Empty,
    Full,
    Static(&'a [zerqon_blocks::Aabb]),
    Unavailable,
    Unsupported,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum RemovalReason {
    Killed,
    Bucket,
    Void,
    Explicit,
    Exploded,
    Despawned,
}

/// Changes to one mob that come from outside the simulation. Empty fields keep
/// their value.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct MobEdit {
    pub remove: bool,
    pub position: Option<[f64; 3]>,
    /// Yaw and pitch.
    pub rotation: Option<[f32; 2]>,
    pub velocity: Option<[f64; 3]>,
    pub health: Option<f32>,
    pub damage: Option<f32>,
    pub age: Option<i32>,
    pub fire: Option<i32>,
    pub coat: Option<u8>,
    pub sheared: Option<bool>,
}

#[derive(Clone, Debug, PartialEq)]
#[allow(clippy::large_enum_variant)]
pub enum EntityChange {
    AnimalAction {
        id: i32,
        action: AnimalAction,
    },
    /// Something that the client draws has changed.
    Look {
        id: i32,
    },
    /// A lead was tied or came off.
    Leash {
        id: i32,
        event: LeashEvent,
        /// Whether the lead falls down as an item.
        lead: bool,
    },
    /// An event that the client knows by its number.
    Status {
        id: i32,
        status: u8,
    },
    Laid {
        id: i32,
    },
    /// A guardian looks hard at somebody, or no longer.
    Beam {
        id: i32,
        target: i32,
    },
    Shoot {
        shooter: i32,
        shot: Shot,
        origin: [f64; 3],
        target: i32,
        aim: [f64; 3],
    },
    Graze {
        id: i32,
    },
    AteGrass {
        id: i32,
    },
    /// The dragon leaves a burning cloud on the ground.
    Breath {
        id: i32,
        at: [f64; 3],
    },
    /// The dragon flew through these blocks.
    Rammed {
        id: i32,
        blocks: Vec<[i32; 3]>,
    },
    /// Something throws a player away.
    Shove {
        player: i32,
        push: [f64; 3],
    },
    /// Something heavy came down on this block from that high.
    Landed {
        at: [i32; 3],
        height: f64,
    },
    Coat {
        id: i32,
    },
    PhysicsBlocked {
        id: i32,
        reason: PhysicsError,
    },
    Spawned(Mob),
    Moved {
        id: i32,
        position: [f64; 3],
        yaw: f32,
        pitch: f32,
        on_ground: bool,
    },
    Health {
        id: i32,
        health: f32,
    },
    Effect {
        id: i32,
        effect: MobEffect,
    },
    EffectRemoved {
        id: i32,
        effect: u8,
    },
    Burning {
        id: i32,
        active: bool,
    },
    Love {
        id: i32,
    },
    AgeChanged {
        id: i32,
        baby: bool,
    },
    GrowthFed {
        id: i32,
    },
    Removed {
        id: i32,
        uuid: Uuid,
        reason: RemovalReason,
    },
    Exploded {
        id: i32,
        position: [f64; 3],
        /// The mob as it was before.
        mob: Box<Mob>,
    },
    AttackPlayer {
        attacker: i32,
        player: i32,
        damage: f32,
    },
    Hurt {
        id: i32,
        cause: DamageCause,
    },
    Died {
        id: i32,
    },
    Sound {
        id: i32,
        sound: MobSound,
    },
    Swing {
        id: i32,
    },
    Swell {
        id: i32,
        active: bool,
    },
    Ignited {
        id: i32,
        igniter: Igniter,
    },
    Aggressive {
        id: i32,
        active: bool,
    },
    Drawing {
        id: i32,
        active: bool,
    },
    ShootArrow {
        shooter: i32,
        origin: [f64; 3],
        velocity: [f64; 3],
    },
    Teleported {
        id: i32,
        from: [f64; 3],
    },
}

#[derive(Debug, thiserror::Error)]
pub enum EntityError {
    #[error(transparent)]
    Physics(#[from] PhysicsError),
    #[error("invalid entity input: {0}")]
    Invalid(&'static str),
    #[error("entity capacity reached")]
    Capacity,
    #[error("entity identity already exists")]
    Duplicate,
    #[error("entity would intersect a solid block or another entity")]
    Collision,
    #[error("entity not found")]
    Missing,
}

pub struct EntityWorld {
    capacity: usize,
    tick: u64,
    random_state: u64,
    entities: BTreeMap<i32, Mob>,
    identities: HashSet<Uuid>,
    buckets: BTreeMap<(i32, i32), BTreeSet<i32>>,
    physics: physics::Scratch,
    search: navigation::Search,
    blocked: BTreeMap<i32, PhysicsError>,
    brains: BTreeMap<i32, navigation::Brain>,
    pending_loot: BTreeMap<Uuid, AnimalDrop>,
    spawn_rules: SpawnRules,
    peaceful: bool,
    monsters: bool,
    hard: bool,
    gazes: Vec<(i32, [f64; 3], [f64; 3])>,
    teleports: BTreeMap<i32, Option<[f64; 3]>>,
    weapon: Weapon,
    rewards: Vec<([f64; 3], u32)>,
    people: Vec<Person>,
    wanted: Vec<Wanted>,
    gifts: Vec<Gift>,
    busy: BTreeMap<i32, [f64; 3]>,
    seats: BTreeMap<i32, [f64; 3]>,
    flights: BTreeMap<i32, dragon::Flight>,
    den: dragon::Den,
    /// The part of the dragon that the next hit meets.
    part: Option<usize>,
    slain: Vec<Uuid>,
}
impl EntityWorld {
    /// Those that sit in something which moves them.
    pub fn set_seats(&mut self, seats: BTreeMap<i32, [f64; 3]>) {
        self.seats = seats;
    }
    /// Those that stand still and look at somebody, as traders do.
    pub fn set_busy(&mut self, busy: BTreeMap<i32, [f64; 3]>) {
        self.busy = busy;
    }
    /// Describes the hit that comes next.
    pub fn set_weapon(&mut self, weapon: Weapon) {
        self.weapon = weapon;
    }
    /// Experience for deaths and births since the last call.
    pub fn take_rewards(&mut self) -> Vec<([f64; 3], u32)> {
        std::mem::take(&mut self.rewards)
    }
    /// Turns a new mob and makes it a child.
    pub fn orient(&mut self, id: i32, yaw: f32, baby: bool) -> Option<Mob> {
        let mob = self.entities.get_mut(&id)?;
        mob.yaw = yaw;
        if baby && mob.kind.grows() {
            mob.age = -24_000;
        } else if baby && mob.kind.has_small_form() {
            mob.age = -1;
        }
        Some(mob.clone())
    }
    pub fn extra_mut(&mut self, id: i32) -> Option<&mut Extra> {
        Some(&mut self.entities.get_mut(&id)?.extra)
    }
    pub fn has_rewards(&self) -> bool {
        !self.rewards.is_empty()
    }
    pub fn set_spawn_rules(&mut self, rules: SpawnRules) {
        self.spawn_rules = rules;
    }
    pub fn set_peaceful(&mut self, peaceful: bool) {
        self.peaceful = peaceful;
    }
    /// Whether hostile mobs appear by themselves.
    pub fn set_monsters(&mut self, monsters: bool) {
        self.monsters = monsters;
    }
    pub fn set_hard(&mut self, hard: bool) {
        self.hard = hard;
    }
    pub fn set_gazes(&mut self, gazes: Vec<(i32, [f64; 3], [f64; 3])>) {
        self.gazes = gazes;
    }
    pub fn pending_loot(&self) -> &BTreeMap<Uuid, AnimalDrop> {
        &self.pending_loot
    }
    pub fn confirm_loot(&mut self, id: Uuid) {
        self.pending_loot.remove(&id);
    }
    pub fn new(seed: u64, capacity: usize) -> Result<Self, EntityError> {
        if !(1..=MAX_ENTITIES).contains(&capacity) {
            return Err(EntityError::Invalid("capacity must be 1..=10000"));
        }
        Ok(Self {
            capacity,
            tick: 0,
            random_state: seed,
            entities: BTreeMap::new(),
            identities: HashSet::new(),
            buckets: BTreeMap::new(),
            physics: physics::Scratch::default(),
            search: navigation::Search::default(),
            blocked: BTreeMap::new(),
            brains: BTreeMap::new(),
            pending_loot: BTreeMap::new(),
            spawn_rules: SpawnRules::Overworld,
            peaceful: false,
            monsters: true,
            hard: false,
            gazes: Vec::new(),
            teleports: BTreeMap::new(),
            weapon: Weapon::default(),
            rewards: Vec::new(),
            people: Vec::new(),
            wanted: Vec::new(),
            gifts: Vec::new(),
            busy: BTreeMap::new(),
            seats: BTreeMap::new(),
            flights: BTreeMap::new(),
            den: dragon::Den::default(),
            part: None,
            slain: Vec::new(),
        })
    }
    pub fn spawn(
        &mut self,
        id: i32,
        uuid: Uuid,
        kind: MobKind,
        position: [f64; 3],
        world: &impl WorldQuery,
    ) -> Result<EntityChange, EntityError> {
        self.spawn_in(id, uuid, kind, position, world, SpawnHabitat::Temperate)
    }

    pub fn spawn_in(
        &mut self,
        id: i32,
        uuid: Uuid,
        kind: MobKind,
        position: [f64; 3],
        world: &impl WorldQuery,
        habitat: SpawnHabitat,
    ) -> Result<EntityChange, EntityError> {
        if id <= 0 || !valid_position(position) {
            return Err(EntityError::Invalid("identity or position"));
        }
        if self.entities.contains_key(&id) || self.identities.contains(&uuid) {
            return Err(EntityError::Duplicate);
        }
        if self.len() == self.capacity {
            return Err(EntityError::Capacity);
        }
        if !self.spawn_space(position, kind, world)? {
            return Err(EntityError::Collision);
        }
        let yaw = (random(&mut self.random_state) % 360) as f32 - 180.0;
        let mut mob = Mob::blank(id, uuid, kind, position, yaw);
        mob.choose_coat(habitat, &mut self.random_state);
        mob.dress(&mut self.random_state);
        mob.velocity[1] = -0.0784;
        if kind == MobKind::EnderDragon {
            mob.extra.phase = dragon::Phase::Hovering as u8;
        }
        self.insert(mob.clone());
        Ok(EntityChange::Spawned(mob))
    }
    pub fn hatch_chicken(
        &mut self,
        id: i32,
        uuid: Uuid,
        position: [f64; 3],
        world: &impl WorldQuery,
    ) -> Result<EntityChange, EntityError> {
        if id <= 0 || uuid.is_nil() || !valid_position(position) {
            return Err(EntityError::Invalid("invalid chick identity or position"));
        }
        if self.entities.contains_key(&id) || self.identities.contains(&uuid) {
            return Err(EntityError::Duplicate);
        }
        if self.len() == self.capacity {
            return Err(EntityError::Capacity);
        }
        // A single egg may hatch four chicks together. Allow sibling overlap
        // at birth, but require the actual baby hitbox to fit the terrain.
        if physics::try_overlaps_scaled(position, MobKind::Chicken, 0.5, world)? {
            return Err(EntityError::Collision);
        }
        let yaw = (random(&mut self.random_state) % 360) as f32 - 180.0;
        let mut chick = Mob::blank(id, uuid, MobKind::Chicken, position, yaw);
        chick.age = -24000;
        self.insert(chick.clone());
        Ok(EntityChange::Spawned(chick))
    }

    pub fn release_sulfur_cube(
        &mut self,
        id: i32,
        uuid: Uuid,
        position: [f64; 3],
        health: f32,
        age: i32,
        world: &impl WorldQuery,
    ) -> Result<EntityChange, EntityError> {
        if !(-24000..=24000).contains(&age)
            || !health.is_finite()
            || health <= 0.0
            || health > if age < 0 { 4.0 } else { 8.0 }
        {
            return Err(EntityError::Invalid("invalid sulfur cube in bucket"));
        }
        self.spawn(id, uuid, MobKind::SulfurCube, position, world)?;
        let cube = self.entities.get_mut(&id).ok_or(EntityError::Missing)?;
        cube.age = age;
        cube.health = health;
        cube.from_bucket = true;
        Ok(EntityChange::Spawned(cube.clone()))
    }

    pub fn tick(&mut self, world: &impl WorldQuery, players: &[PlayerTarget]) -> Vec<EntityChange> {
        self.tick_with_food(world, players, &[])
    }

    pub fn tick_with_food(
        &mut self,
        world: &impl WorldQuery,
        players: &[PlayerTarget],
        food: &[(MobKind, PlayerTarget)],
    ) -> Vec<EntityChange> {
        self.tick = self.tick.wrapping_add(1);
        let targets = player_index(players);
        let mut changes = Vec::new();
        let mut void = Vec::new();
        let mut exploded = Vec::new();
        let mut finished = Vec::new();
        let mut despawned = Vec::new();
        let mut falls = Vec::new();
        let mut periodic = Vec::new();
        let mut strikes: Vec<(i32, i32, f32)> = Vec::new();
        let mut wanted = std::mem::take(&mut self.wanted);
        let mut gifts = std::mem::take(&mut self.gifts);
        let census = Census::take(self.entities.values().filter(|mob| mob.alive()));
        let watchers: Vec<bool> = {
            static WATCHERS: std::sync::OnceLock<Vec<bool>> = std::sync::OnceLock::new();
            WATCHERS
                .get_or_init(|| MobKind::ALL.map(MobKind::watches).to_vec())
                .clone()
        };
        let mut moved_buckets = Vec::new();
        let mut path_budget = ROUTES_PER_TICK;
        let mut teleports: Vec<(i32, Option<[f64; 3]>)> =
            std::mem::take(&mut self.teleports).into_iter().collect();
        let neighbors = ContactGrid::snapshot(self.entities.values().filter(|mob| mob.alive()));
        let mut mates = BTreeMap::<i32, (i32, [f64; 3])>::new();
        let mut parents = BTreeMap::<i32, [f64; 3]>::new();
        for mob in self
            .entities
            .values()
            .filter(|mob| mob.alive() && (mob.is_baby() || (mob.age == 0 && mob.love_ticks > 0)))
        {
            let at = bucket(mob.position);
            let mut best: Option<(i32, [f64; 3], f64)> = None;
            for x in at.0 - 1..=at.0 + 1 {
                for z in at.1 - 1..=at.1 + 1 {
                    if let Some(ids) = self.buckets.get(&(x, z)) {
                        for id in ids {
                            let other = &self.entities[id];
                            if other.id == mob.id
                                || other.kind != mob.kind
                                || other.is_baby()
                                || !other.alive()
                                || (!mob.is_baby() && (other.age != 0 || other.love_ticks == 0))
                            {
                                continue;
                            }
                            let distance = distance_squared(mob.position, other.position);
                            if distance < 64.0
                                && best.is_none_or(|(_, _, previous)| distance < previous)
                            {
                                best = Some((other.id, other.position, distance));
                            }
                        }
                    }
                }
            }
            if let Some((id, position, _)) = best {
                if mob.is_baby() {
                    parents.insert(mob.id, position);
                } else {
                    mates.insert(mob.id, (id, position));
                }
            }
        }
        let bodies = self.near_dragons(players);
        let anchors = self.anchors();
        // Rotate the first opportunity to spend the path budget. Deriving the
        // cursor from the persisted tick keeps snapshot replay deterministic.
        let offset = if self.entities.len() > ROUTES_PER_TICK {
            ((self.tick.wrapping_sub(1) % self.entities.len() as u64) as usize * ROUTES_PER_TICK)
                % self.entities.len()
        } else {
            0
        };
        let mut mobs = self.entities.values_mut();
        let deferred: Vec<_> = mobs.by_ref().take(offset).collect();
        for mob in mobs.chain(deferred) {
            if !world.loaded_at(
                mob.position[0].floor() as i32,
                mob.position[2].floor() as i32,
            ) {
                continue;
            }
            if mob.position[1] < -128.0 {
                void.push(mob.id);
                continue;
            }
            let old = (
                mob.position,
                mob.yaw.to_bits(),
                mob.head_yaw.to_bits(),
                mob.pitch.to_bits(),
                mob.on_ground,
            );
            mob.hurt_ticks = mob.hurt_ticks.saturating_sub(1);
            mob.credit = mob.credit.saturating_sub(1);
            if mob.kind == MobKind::EnderDragon {
                let flight = self.flights.entry(mob.id).or_default();
                let mut deeds = dragon::Deeds::default();
                if mob.death_ticks > 0 {
                    mob.death_ticks += 1;
                    if flight.die(mob, &self.den, &mut deeds) {
                        finished.push(mob.id);
                    }
                } else {
                    let sky = dragon::Sky {
                        den: &self.den,
                        world,
                        players,
                        bodies: &bodies,
                    };
                    flight.live(mob, &sky, &mut self.random_state, &mut deeds);
                }
                changes.append(&mut deeds.changes);
                self.rewards.append(&mut deeds.rewards);
                for (body, damage) in deeds.hits {
                    if body.player {
                        changes.push(EntityChange::AttackPlayer {
                            attacker: mob.id,
                            player: body.id,
                            damage,
                        });
                    } else {
                        strikes.push((mob.id, body.id, damage));
                    }
                }
                if !valid_position(mob.position) {
                    void.push(mob.id);
                    continue;
                }
                if bucket(old.0) != bucket(mob.position) {
                    moved_buckets.push((mob.id, bucket(old.0), bucket(mob.position)));
                }
                if (old.0, old.1) != (mob.position, mob.yaw.to_bits()) {
                    changes.push(EntityChange::Moved {
                        id: mob.id,
                        position: mob.position,
                        yaw: mob.yaw,
                        pitch: mob.pitch,
                        on_ground: false,
                    });
                }
                continue;
            }
            let dying = mob.death_ticks > 0;
            if dying {
                mob.death_ticks += 1;
                if mob.death_ticks >= 20 {
                    finished.push(mob.id);
                    continue;
                }
            }
            if mob.kind.hostile() && self.peaceful {
                despawned.push(mob.id);
                continue;
            }
            let mut led = None;
            if let Some(anchor) = anchors.get(&mob.id) {
                let brain = self.brains.entry(mob.id).or_default();
                let lost = match anchor {
                    Some(anchor) if !dying => match mob.pull(anchor, brain.tether) {
                        leash::Pull::Broken => Some(LeashEvent::Broken),
                        pull => {
                            led = Some((pull, anchor.position));
                            brain.tether = Some(anchor.position);
                            None
                        }
                    },
                    _ => Some(LeashEvent::Lost),
                };
                if let Some(event) = lost {
                    mob.extra.leash = None;
                    changes.push(EntityChange::Leash {
                        id: mob.id,
                        event,
                        lead: true,
                    });
                }
            }
            let keeps = mob.kind.stays()
                || led.is_some()
                || mob.extra.persistent
                || mob.extra.tame
                || mob.extra.name.is_some()
                || mob.from_bucket;
            if !dying && !mob.ignited && !keeps {
                let nearest = players
                    .iter()
                    .filter(|player| valid_position(player.position))
                    .map(|player| distance_squared(mob.position, player.position))
                    .min_by(f64::total_cmp);
                if let Some(distance) = nearest
                    && (distance > 128.0 * 128.0
                        || (distance > 32.0 * 32.0
                            && random(&mut self.random_state).is_multiple_of(800)))
                {
                    despawned.push(mob.id);
                    continue;
                }
            }
            let was_baby = mob.is_baby();
            if mob.age < 0 {
                // Small zombies stay small.
                mob.age += i32::from(mob.kind.grows());
            } else if mob.age > 0 {
                mob.age -= 1;
            }
            if was_baby && !mob.is_baby() {
                changes.push(EntityChange::AgeChanged {
                    id: mob.id,
                    baby: false,
                });
            }
            if mob.age != 0 || dying {
                mob.love_ticks = 0;
            } else if mob.love_ticks > 0 {
                mob.love_ticks -= 1;
                if mob.love_ticks > 0 && mob.love_ticks.is_multiple_of(10) {
                    changes.push(EntityChange::Love { id: mob.id });
                }
            }
            if !dying && !mob.effects.is_empty() {
                mob.tick_effects(&mut changes, &mut periodic);
            }
            let before = mob.clone();
            let random_before = self.random_state;
            let brain_before = self.brains.get(&mob.id).cloned();
            let changes_before = changes.len();
            let brain = self.brains.entry(mob.id).or_default();
            mob.attack_cooldown = mob.attack_cooldown.saturating_sub(1);
            if !dying {
                wild::live(
                    mob,
                    brain,
                    world,
                    &mut self.random_state,
                    &mut wild::Living {
                        periodic: &mut periodic,
                        wanted: &mut wanted,
                        gifts: &mut gifts,
                        gone: &mut despawned,
                        changes: &mut changes,
                    },
                );
            }
            let width = mob.dimensions()[0];
            let eye = [
                mob.position[0],
                mob.position[1] + mob.kind.eye_height() * mob.scale(),
                mob.position[2],
            ];
            if mob.kind == MobKind::Enderman
                && !dying
                && brain.anger_target.is_none()
                && let Some(&(player, _, _)) = self.gazes.iter().find(|(player, origin, look)| {
                    let to = [
                        mob.position[0] - origin[0],
                        mob.position[1] + mob.kind.eye_height() - origin[1],
                        mob.position[2] - origin[2],
                    ];
                    let length = to.iter().map(|v| v * v).sum::<f64>().sqrt();
                    length > 0.0
                        && length <= 64.0
                        && players
                            .iter()
                            .any(|target| target.id == *player && target.attackable)
                        && (to[0] * look[0] + to[1] * look[1] + to[2] * look[2]) / length
                            > 1.0 - 0.025 / length
                        && physics::line_clear(*origin, eye, world)
                })
            {
                brain.anger_target = Some(player);
                brain.anger_until = self.tick + 400 + random(&mut self.random_state) % 381;
                changes.push(EntityChange::Sound {
                    id: mob.id,
                    sound: MobSound::Stare,
                });
            }
            if brain.anger_until <= self.tick {
                brain.anger_target = None;
            }
            let previous_target = brain.target;
            let watches = watchers[mob.kind as usize];
            let looks = self.tick.wrapping_add(mob.id as u64).is_multiple_of(10);
            if brain.grudge_until <= self.tick {
                brain.grudge = None;
            }
            let tame = mob.extra.tame;
            let quiet = dying || mob.extra.still || mob.extra.sitting;
            // Another mob to fight: whoever struck first, then prey in sight.
            let mut rival = None;
            if !quiet && !mob.is_baby() && (watches || brain.grudge.is_some()) {
                let kept = brain
                    .grudge
                    .or(previous_target)
                    .and_then(|id| census.get(id))
                    .filter(|body| {
                        body.id != mob.id
                            && distance_squared(mob.position, body.position) <= 32.0 * 32.0
                            && (body.owner.is_none() || body.owner != mob.extra.owner)
                    });
                rival = kept.copied();
                if rival.is_none() && looks && watches && !tame {
                    rival = census
                        .nearest(mob.position, mob.kind.follow_range(), |body| {
                            body.id != mob.id
                                && mob.kind.hunts(body.kind, body.small)
                                && physics::line_clear(
                                    eye,
                                    [
                                        body.position[0],
                                        body.position[1] + body.eye,
                                        body.position[2],
                                    ],
                                    world,
                                )
                        })
                        .copied();
                }
            }
            if !dying
                && looks
                && watches
                && let Some(threat) =
                    census.nearest(mob.position, 8.0, |body| mob.kind.fears(body.kind))
            {
                brain.flee_from = threat.position;
                brain.panic_until = self.tick + 20;
                mob.wander_ticks = 0;
            }
            let fights = mob.kind.temper() != Temper::Timid;
            let target = if fights && !quiet && !tame {
                let range = mob.kind.follow_range();
                let locked = if mob.kind.neutral() {
                    brain.anger_target
                } else {
                    previous_target
                };
                let mut found = locked.and_then(|id| {
                    players.iter().find(|player| {
                        player.id == id
                            && player.attackable
                            && valid_position(player.position)
                            && distance_squared(mob.position, player.position) <= range * range
                    })
                });
                if mob.kind.neutral() {
                    if found.is_none() && previous_target.is_some() {
                        brain.anger_target = None;
                        brain.anger_until = 0;
                    }
                } else {
                    // Retain a target behind temporary cover, but allow another
                    // visible player to take priority after three seconds.
                    if brain.see_time <= -60 {
                        found = None;
                    }
                    if found.is_none() && self.tick.wrapping_add(mob.id as u64).is_multiple_of(10) {
                        found = nearest_player(mob.position, &targets, range, |player| {
                            physics::line_clear(eye, player_eye(player), world)
                        });
                    }
                }
                found
            } else {
                None
            };
            let target = target
                .map(Foe::player)
                .into_iter()
                .chain(rival.as_ref().map(Foe::body))
                .min_by(|a, b| {
                    distance_squared(mob.position, a.target.position)
                        .total_cmp(&distance_squared(mob.position, b.target.position))
                });
            brain.target = target.map(|foe| foe.target.id);
            if previous_target != brain.target {
                if brain.beam > 0 {
                    brain.beam = 0;
                    changes.push(EntityChange::Beam {
                        id: mob.id,
                        target: 0,
                    });
                }
                brain.see_time = 0;
                brain.teleport_time = 0;
                brain.path.clear();
                brain.goal = None;
                brain.next_path = 0;
                if mob.draw_ticks > 0 {
                    mob.draw_ticks = 0;
                    changes.push(EntityChange::Drawing {
                        id: mob.id,
                        active: false,
                    });
                }
            }
            let aggressive = target.is_some();
            if aggressive != mob.aggressive {
                mob.aggressive = aggressive;
                changes.push(EntityChange::Aggressive {
                    id: mob.id,
                    active: aggressive,
                });
            }
            let tempter = if quiet || target.is_some() {
                None
            } else {
                food.iter()
                    .filter(|(kind, player)| {
                        *kind == mob.kind && distance_squared(mob.position, player.position) < 100.0
                    })
                    .min_by(|(_, a), (_, b)| {
                        distance_squared(mob.position, a.position)
                            .total_cmp(&distance_squared(mob.position, b.position))
                    })
                    .map(|(_, player)| player)
            };
            if mob.kind == MobKind::Rabbit
                && !dying
                && tempter.is_none()
                && self.tick >= brain.panic_until
                && let Some(threat) = nearest_player(mob.position, &targets, 8.0, |player| {
                    physics::line_clear(eye, player_eye(player), world)
                })
            {
                brain.flee_from = threat.position;
                brain.panic_until = self.tick + 40;
                mob.wander_ticks = 0;
            }
            let panic = !dying && self.tick < brain.panic_until;
            if mob.kind == MobKind::Sheep {
                mob.tick_grazing(world, &mut self.random_state, dying || panic, &mut changes);
            }
            let mate = mates
                .get(&mob.id)
                .filter(|_| mob.age == 0 && mob.love_ticks > 0 && !panic && !dying);
            if let Some(&(partner, _)) = mate {
                if brain.partner == Some(partner) {
                    brain.courtship = brain.courtship.saturating_add(1).min(60);
                } else {
                    brain.partner = Some(partner);
                    brain.courtship = 1;
                }
            } else {
                brain.partner = None;
                brain.courtship = 0;
            }
            let animal_goal = mate.map(|(_, position)| *position).or_else(|| {
                if tempter.is_none() && !dying {
                    parents.get(&mob.id).copied()
                } else {
                    None
                }
            });
            let mut goal: Option<([f64; 3], f64, f64)> = None;
            let mut look: Option<([f64; 3], f32, f32)> = None;
            let mut swelling = mob.ignited;
            let owner = mob
                .extra
                .owner
                .filter(|_| tame && !quiet && led.is_none())
                .and_then(|owner| self.people.iter().find(|person| person.uuid == owner))
                .filter(|person| distance_squared(mob.position, person.position) > 100.0);
            if let Some(owner) = owner
                && looks
                && distance_squared(mob.position, owner.position) > 144.0
                && let Some(spot) = beside(
                    owner.position,
                    mob,
                    world,
                    &mut self.random_state,
                    &mut self.physics,
                )
            {
                mob.position = spot;
                mob.velocity = [0.0; 3];
                mob.fall_distance = 0.0;
                brain.path.clear();
                brain.goal = None;
                brain.hover = None;
            }
            let mut in_water = world.water_at(
                mob.position[0].floor() as i32,
                (mob.position[1] + mob.dimensions()[1] * 0.4).floor() as i32,
                mob.position[2].floor() as i32,
            );
            let afloat = mob.afloat(in_water);
            if quiet || mob.ignited || mob.grazing > 0 {
            } else if panic {
                if mob.wander_ticks == 0 || distance_xz(mob.position, mob.wander_target) < 1.0 {
                    let dx = mob.position[0] - brain.flee_from[0];
                    let dz = mob.position[2] - brain.flee_from[2];
                    let spread = (random(&mut self.random_state) % 90) as f64 - 45.0;
                    let angle = dz.atan2(dx) + spread.to_radians();
                    let reach = 5.0 + (random(&mut self.random_state) % 4) as f64;
                    mob.wander_target = [
                        (mob.position[0] + angle.cos() * reach).clamp(-BORDER, BORDER),
                        (mob.position[2] + angle.sin() * reach).clamp(-BORDER, BORDER),
                    ];
                    mob.wander_ticks = 100;
                }
                mob.wander_ticks = mob.wander_ticks.saturating_sub(1);
                goal = Some((
                    [mob.wander_target[0], mob.position[1], mob.wander_target[1]],
                    mob.kind.panic_modifier(),
                    0.0,
                ));
            } else if let Some(foe) = target {
                let player = &foe.target;
                let distance = distance_squared(mob.position, player.position);
                let sees = physics::line_clear(eye, foe.eye, world);
                brain.see_time = if sees {
                    brain.see_time.max(0).saturating_add(1).min(200)
                } else {
                    brain.see_time.min(0).saturating_sub(1).max(-200)
                };
                look = Some((foe.eye, 30.0, 30.0));
                match mob.kind {
                    _ if mob.armed().is_some_and(|(_, reach, _)| {
                        let close = f64::from(mob.bite()) > 0.0 && distance < 9.0;
                        !close && sees && distance <= reach * reach
                    }) =>
                    {
                        let (shot, reach, pause) = mob.armed().expect("checked above");
                        if distance > reach * reach * 0.6 {
                            goal = Some((player.position, 1.0, 0.0));
                        }
                        if shot == Shot::Beam {
                            if mob.attack_cooldown == 0 {
                                if brain.beam == 0 {
                                    changes.push(EntityChange::Beam {
                                        id: mob.id,
                                        target: player.id,
                                    });
                                }
                                brain.beam += 1;
                                goal = None;
                            }
                            if brain.beam >= pause {
                                brain.beam = 0;
                                mob.attack_cooldown = 60;
                                changes.push(EntityChange::Beam {
                                    id: mob.id,
                                    target: 0,
                                });
                                changes.push(EntityChange::Shoot {
                                    shooter: mob.id,
                                    shot,
                                    origin: eye,
                                    target: player.id,
                                    aim: foe.eye,
                                });
                            }
                        } else if mob.attack_cooldown == 0 && brain.see_time >= 5 {
                            // Blazes fire three times in a row, then rest.
                            brain.volley = (brain.volley + 1) % 3;
                            mob.attack_cooldown = if mob.kind == MobKind::Blaze && brain.volley != 0
                            {
                                6
                            } else {
                                pause
                            };
                            changes.push(EntityChange::Shoot {
                                shooter: mob.id,
                                shot,
                                origin: eye,
                                target: player.id,
                                aim: foe.eye,
                            });
                        }
                    }
                    MobKind::Creeper => {
                        let active = mob.fuse > 0 || distance < 9.0;
                        swelling = active && distance <= 49.0 && sees;
                        if !active {
                            goal = Some((player.position, 1.0, 0.0));
                        }
                    }
                    kind if kind.uses_bow() => {
                        if distance > 225.0 || brain.see_time < 20 {
                            goal = Some((player.position, 1.0, 0.0));
                        } else if distance < 225.0 * 0.25 {
                            let dx = mob.position[0] - player.position[0];
                            let dz = mob.position[2] - player.position[2];
                            let length = dx.hypot(dz).max(0.1);
                            goal = Some((
                                [
                                    mob.position[0] + dx / length * 4.0,
                                    mob.position[1],
                                    mob.position[2] + dz / length * 4.0,
                                ],
                                1.0,
                                0.0,
                            ));
                        }
                        if mob.draw_ticks > 0 {
                            if sees && mob.draw_ticks >= 20 {
                                mob.draw_ticks = 0;
                                mob.attack_cooldown = mob.kind.bow_cooldown(self.hard);
                                changes.push(EntityChange::Drawing {
                                    id: mob.id,
                                    active: false,
                                });
                                let origin = [
                                    mob.position[0],
                                    mob.position[1] + mob.kind.eye_height() - 0.1,
                                    mob.position[2],
                                ];
                                let aim = [
                                    player.position[0] - origin[0],
                                    player.position[1] + 0.6 - origin[1],
                                    player.position[2] - origin[2],
                                ];
                                let horizontal = aim[0].hypot(aim[2]);
                                let direction = [aim[0], aim[1] + horizontal * 0.2, aim[2]];
                                let length = direction.iter().map(|v| v * v).sum::<f64>().sqrt();
                                if length > 0.001 {
                                    let velocity = direction.map(|v| {
                                        (v / length
                                            + gaussian(&mut self.random_state) * 0.0075 * 6.0)
                                            * 1.6
                                    });
                                    changes.push(EntityChange::ShootArrow {
                                        shooter: mob.id,
                                        origin,
                                        velocity,
                                    });
                                    changes.push(EntityChange::Sound {
                                        id: mob.id,
                                        sound: MobSound::Shoot,
                                    });
                                }
                            } else {
                                mob.draw_ticks = mob.draw_ticks.saturating_add(1).min(20);
                            }
                        } else if mob.attack_cooldown == 0 && sees {
                            mob.draw_ticks = 1;
                            changes.push(EntityChange::Drawing {
                                id: mob.id,
                                active: true,
                            });
                        }
                    }
                    _ => {
                        goal = Some((player.position, mob.kind.charge_modifier(), 1.0));
                        if mob.kind == MobKind::Enderman {
                            if distance > 256.0 {
                                brain.teleport_time = brain.teleport_time.saturating_add(1);
                                if brain.teleport_time >= 30 {
                                    brain.teleport_time = 0;
                                    teleports.push((mob.id, Some(player_eye(player))));
                                }
                            } else {
                                brain.teleport_time = 0;
                            }
                        }
                        if mob.kind.climbs_walls()
                            && mob.on_ground
                            && (4.0..=16.0).contains(&distance)
                            && random(&mut self.random_state).is_multiple_of(10)
                        {
                            let dx = player.position[0] - mob.position[0];
                            let dz = player.position[2] - mob.position[2];
                            let length = dx.hypot(dz).max(0.0001);
                            mob.velocity[0] = dx / length * 0.32 + mob.velocity[0] * 0.2;
                            mob.velocity[2] = dz / length * 0.32 + mob.velocity[2] * 0.2;
                            mob.velocity[1] = 0.4;
                        }
                        if player.attackable
                            && mob.attack_cooldown == 0
                            && distance <= reach_squared(mob.kind, mob.scale())
                            && sees
                            && mob.melee_damage() > 0.0
                        {
                            changes.push(EntityChange::Swing { id: mob.id });
                            if foe.mob {
                                strikes.push((mob.id, player.id, mob.melee_damage()));
                            } else {
                                changes.push(EntityChange::AttackPlayer {
                                    attacker: mob.id,
                                    player: player.id,
                                    damage: mob.melee_damage(),
                                });
                            }
                            mob.attack_cooldown = 20;
                        }
                    }
                }
            } else if let Some(owner) = owner {
                goal = Some((owner.position, 1.0, 2.0));
            } else if let Some(position) = animal_goal {
                let stop = if mob.is_baby() { 3.0 } else { 1.5 };
                goal = Some((position, if mob.is_baby() { 1.1 } else { 1.0 }, stop));
                look = Some(([position[0], position[1] + 0.5, position[2]], 10.0, 40.0));
            } else if let Some(player) = tempter {
                goal = Some((player.position, mob.kind.tempt_modifier(), 2.5));
                look = Some((player_eye(player), 30.0, 40.0));
            } else if afloat {
                goal = mob
                    .wander_afloat(brain, world, &mut self.random_state, self.tick)
                    .map(|spot| (spot, 1.0, 0.0));
            } else if let Some(face) = self.busy.get(&mob.id) {
                mob.wander_ticks = 0;
                look = Some((*face, 30.0, 40.0));
            } else if mob.wander_ticks > 0 {
                mob.wander_ticks -= 1;
                let arrived = distance_xz(mob.position, mob.wander_target) < 0.6;
                let stuck =
                    brain.goal.is_some() && brain.path.is_empty() && self.tick >= brain.next_path;
                if arrived || stuck {
                    mob.wander_ticks = 0;
                } else {
                    goal = Some((
                        [mob.wander_target[0], mob.position[1], mob.wander_target[1]],
                        mob.kind.stroll_modifier(),
                        0.0,
                    ));
                }
            } else if random(&mut self.random_state).is_multiple_of(120) {
                let mut dx = (random(&mut self.random_state) % 21) as i32 - 10;
                let mut dz = (random(&mut self.random_state) % 21) as i32 - 10;
                // Villagers go back to their workplace again and again.
                if let Some(site) = mob.extra.trade.as_ref().and_then(|trade| trade.site)
                    && !random(&mut self.random_state).is_multiple_of(3)
                {
                    let way = |axis: usize, step: i32| {
                        let far = site[axis] - mob.position[axis].floor() as i32;
                        far.clamp(-12, 12) + step.rem_euclid(3) - 1
                    };
                    (dx, dz) = (way(0, dx), way(2, dz));
                }
                let x = mob.position[0].floor() as i32 + dx;
                let z = mob.position[2].floor() as i32 + dz;
                if let Some(spot) = navigation::standing(
                    world,
                    mob.kind,
                    mob.scale(),
                    x,
                    z,
                    mob.position[1],
                    &mut self.physics,
                ) && !world.water_at(x, spot[1].floor() as i32, z)
                {
                    mob.wander_target = [
                        spot[0].clamp(-BORDER, BORDER),
                        spot[2].clamp(-BORDER, BORDER),
                    ];
                    mob.wander_ticks = 120;
                    brain.next_path = 0;
                    brain.goal = None;
                }
            }
            if let Some((leash::Pull::Slack, holder)) = led
                && !panic
                && !quiet
                && mob.kind.stays_close()
            {
                goal = Some((holder, mob.kind.lead_speed(), 2.0));
            }
            if look.is_none() && !dying {
                let range = mob.kind.look_distance();
                if self.tick < brain.look_until {
                    if let Some(id) = brain.look_player {
                        match players.iter().find(|player| {
                            player.id == id
                                && valid_position(player.position)
                                && distance_squared(mob.position, player.position) <= range * range
                        }) {
                            Some(player) => look = Some((player_eye(player), 10.0, 40.0)),
                            None => {
                                brain.look_player = None;
                                brain.look_until = 0;
                            }
                        }
                    } else {
                        let yaw = f64::from(brain.look_yaw).to_radians();
                        look = Some(([eye[0] - yaw.sin(), eye[1], eye[2] + yaw.cos()], 10.0, 40.0));
                    }
                } else if random(&mut self.random_state).is_multiple_of(50) {
                    let watched = players
                        .iter()
                        .filter(|player| {
                            valid_position(player.position)
                                && distance_squared(mob.position, player.position) <= range * range
                        })
                        .min_by(|a, b| {
                            distance_squared(mob.position, a.position)
                                .total_cmp(&distance_squared(mob.position, b.position))
                        });
                    if let Some(player) = watched {
                        brain.look_player = Some(player.id);
                        brain.look_until = self.tick + 40 + random(&mut self.random_state) % 40;
                    }
                } else if goal.is_none() && random(&mut self.random_state).is_multiple_of(50) {
                    brain.look_player = None;
                    brain.look_yaw = (random(&mut self.random_state) % 360) as f32 - 180.0;
                    brain.look_until = self.tick + 20 + random(&mut self.random_state) % 20;
                }
            }
            if mob.kind == MobKind::Creeper {
                if swelling && mob.fuse == 0 {
                    changes.push(EntityChange::Sound {
                        id: mob.id,
                        sound: MobSound::Primed,
                    });
                }
                if swelling != brain.swelling {
                    brain.swelling = swelling;
                    changes.push(EntityChange::Swell {
                        id: mob.id,
                        active: swelling,
                    });
                }
                mob.fuse = if swelling {
                    mob.fuse.saturating_add(1)
                } else {
                    mob.fuse.saturating_sub(1)
                };
                if mob.fuse >= CREEPER_FUSE {
                    exploded.push(mob.id);
                }
            }
            let mut waypoint = None;
            let mut modifier = 0.0;
            if afloat {
                // Straight through the air or the water, without a path.
                let hover = f64::from(u8::from(target.is_some() && mob.armed().is_some())) * 2.0;
                let course = wild::Course {
                    goal: goal
                        .filter(|(point, _, stop)| {
                            *stop == 0.0 || distance_squared(mob.position, *point) >= stop * stop
                        })
                        .map(|([x, y, z], _, _)| [x, y + hover, z]),
                    speed: mob.kind.glide()
                        * goal.map_or(1.0, |(_, speed, _)| speed.min(2.0))
                        * if target.is_some() { 1.8 } else { 1.0 },
                };
                if !dying {
                    mob.steer(&course);
                }
                brain.path.clear();
                brain.goal = None;
            } else if let Some((point, speed, stop)) = goal
                && (stop == 0.0 || distance_squared(mob.position, point) >= stop * stop)
            {
                let goal_cell = [
                    point[0].floor() as i32,
                    point[1].floor() as i32,
                    point[2].floor() as i32,
                ];
                if path_budget > 0
                    && self.tick >= brain.next_path
                    && (brain.goal != Some(goal_cell) || brain.path.is_empty())
                {
                    let interval = if target.is_some() {
                        4 + random(&mut self.random_state) % 7
                    } else {
                        20
                    };
                    brain.path = navigation::route(
                        &mut self.search,
                        world,
                        mob.kind,
                        mob.scale(),
                        mob.position,
                        point,
                    );
                    brain.goal = Some(goal_cell);
                    brain.next_path = self.tick + interval;
                    path_budget -= 1;
                }
                let reach = if width > 0.75 {
                    width / 2.0
                } else {
                    0.75 - width / 2.0
                };
                while brain.path.front().is_some_and(|node| {
                    (node[0] - mob.position[0]).hypot(node[2] - mob.position[2]) < reach
                        && (node[1] - mob.position[1]).abs() < 1.0
                }) {
                    brain.path.pop_front();
                }
                waypoint = brain.path.front().copied().or_else(|| {
                    ((point[1] - mob.position[1]).abs() < 0.6
                        && distance_xz(mob.position, [point[0], point[2]]) < 2.0
                        && !world.hazardous_ground(goal_cell[0], goal_cell[1], goal_cell[2]))
                    .then_some(point)
                });
                modifier = speed;
            } else {
                brain.path.clear();
                brain.goal = None;
            }
            let mut forward = 0.0;
            let mut jump = false;
            if let Some(node) = waypoint {
                let dx = node[0] - mob.position[0];
                let dz = node[2] - mob.position[2];
                let horizontal = dx * dx + dz * dz;
                if horizontal > 2.5e-7 {
                    let wanted = (-dx).atan2(dz).to_degrees() as f32;
                    mob.yaw = approach(mob.yaw, wanted, 90.0);
                    forward = mob.movement_speed() * modifier;
                    if node[1] - mob.position[1] > f64::from(mob.kind.step_height())
                        && horizontal < width.powi(2).max(1.0)
                    {
                        jump = true;
                    }
                }
            }
            match look {
                Some((point, yaw_speed, pitch_limit)) => {
                    let dx = point[0] - eye[0];
                    let dy = point[1] - eye[1];
                    let dz = point[2] - eye[2];
                    let horizontal = dx.hypot(dz);
                    if horizontal > 1e-5 || dy.abs() > 1e-5 {
                        let wanted = (-dx).atan2(dz).to_degrees() as f32;
                        mob.head_yaw = approach(mob.head_yaw, wanted, yaw_speed);
                        mob.pitch = (-(dy.atan2(horizontal).to_degrees()) as f32)
                            .clamp(-pitch_limit, pitch_limit);
                    }
                }
                None => {
                    mob.head_yaw = approach(mob.head_yaw, mob.yaw, 10.0);
                    mob.pitch = 0.0;
                }
            }
            let turn = wrap_degrees(mob.head_yaw - mob.yaw);
            if forward > 0.0 {
                if turn.abs() > 75.0 {
                    mob.head_yaw = wrap_degrees(mob.yaw + 75.0 * turn.signum());
                }
            } else if turn.abs() > 50.0 {
                mob.yaw = approach(mob.yaw, mob.head_yaw, 10.0);
            }
            let in_lava = world.lava_at(
                mob.position[0].floor() as i32,
                (mob.position[1] + 0.1).floor() as i32,
                mob.position[2].floor() as i32,
            );
            // Fire and slow going, but striders walk on it.
            if in_lava {
                in_water = true;
                mob.fall_distance = 0.0;
                if !dying && !mob.fire_immune() && self.tick.is_multiple_of(10) {
                    periodic.push((mob.id, DamageCause::Lava));
                }
            }
            let mut jump_power = 0.42;
            if mob.kind == MobKind::Rabbit && !dying && !in_water && mob.on_ground && forward > 0.0
            {
                if mob.attack_cooldown == 0 || jump {
                    if !jump {
                        jump_power = if panic { 0.3 } else { 0.2 };
                    }
                    jump = true;
                    mob.attack_cooldown = if panic { 8 } else { 14 };
                    changes.push(EntityChange::Sound {
                        id: mob.id,
                        sound: MobSound::Jump,
                    });
                } else {
                    forward = 0.0;
                }
            }
            if matches!(
                mob.kind,
                MobKind::SulfurCube | MobKind::Slime | MobKind::MagmaCube
            ) && !dying
                && !in_water
                && mob.on_ground
            {
                jump = mob.attack_cooldown == 0;
                if jump {
                    let rest = 10 + random(&mut self.random_state) % 20;
                    mob.attack_cooldown = if target.is_some() { rest / 3 } else { rest } as u16;
                    if mob.kind == MobKind::MagmaCube {
                        jump_power += 0.1 * f64::from(mob.extra.size);
                    }
                    changes.push(EntityChange::Sound {
                        id: mob.id,
                        sound: MobSound::Jump,
                    });
                } else {
                    forward = 0.0;
                }
            }
            if dying {
                forward = 0.0;
                jump = false;
            }
            if in_water && mob.kind == MobKind::Enderman && !dying {
                teleports.push((mob.id, None));
            }
            if mob.kind.motion() == Motion::Swim && !in_water && mob.on_ground && !dying {
                // Out of the water, it flops about.
                if random(&mut self.random_state).is_multiple_of(10) {
                    let angle = (random(&mut self.random_state) % 360) as f64;
                    let (sin, cos) = angle.to_radians().sin_cos();
                    mob.velocity = [sin * 0.1, 0.4, cos * 0.1];
                }
                forward = 0.0;
                jump = false;
            }
            if mob.kind.motion() == Motion::Still || mob.extra.still {
                forward = 0.0;
                jump = false;
            }
            if in_water && !afloat {
                if !dying && !random(&mut self.random_state).is_multiple_of(5) {
                    mob.velocity[1] += 0.04;
                }
                jump = false;
            }
            if jump && mob.on_ground {
                mob.velocity[1] = (jump_power + 0.1 * f64::from(mob.effect_level(7))).min(3.9);
            }
            let acceleration = if in_water || !mob.on_ground {
                forward * 0.02
            } else {
                forward * forward
            };
            if acceleration > 0.0 {
                let yaw = f64::from(mob.yaw).to_radians();
                mob.velocity[0] += -yaw.sin() * acceleration;
                mob.velocity[2] += yaw.cos() * acceleration;
            }
            let seat = self.seats.get(&mob.id).copied();
            if !dying && seat.is_none() {
                neighbors.push_apart(mob);
            }
            let grounded = mob.on_ground;
            let motion = if let Some(position) = seat {
                mob.velocity = [0.0; 3];
                mob.fall_distance = 0.0;
                Ok(physics::Movement {
                    position,
                    displacement: [0.0; 3],
                    collided: [false; 3],
                    on_ground: true,
                })
            } else {
                physics::move_scaled_with_scratch(
                    mob.position,
                    mob.kind,
                    mob.scale(),
                    mob.velocity,
                    mob.on_ground,
                    world,
                    &mut self.physics,
                )
            };
            let failure = match motion {
                Ok(movement) => {
                    self.blocked.remove(&mob.id);
                    let hit = movement.collided;
                    let horizontal = movement.displacement[0].hypot(movement.displacement[2]);
                    mob.position = movement.position;
                    mob.on_ground = movement.on_ground;
                    for (axis, collided) in hit.into_iter().enumerate() {
                        if collided {
                            mob.velocity[axis] = 0.0;
                        }
                    }
                    if afloat {
                        mob.fall_distance = 0.0;
                        if dying {
                            mob.velocity[1] = (mob.velocity[1] - 0.04) * 0.9;
                        } else if hit[0] || hit[2] {
                            // Over or around the obstacle.
                            brain.hover = None;
                            mob.velocity[1] += 0.1;
                        }
                    } else if in_water {
                        mob.velocity[0] *= 0.8;
                        mob.velocity[2] *= 0.8;
                        mob.velocity[1] = mob.velocity[1] * 0.8 - 0.02;
                        mob.fall_distance = 0.0;
                    } else {
                        let friction = if grounded { 0.6 * 0.91 } else { 0.91 };
                        mob.velocity[0] *= friction;
                        mob.velocity[2] *= friction;
                        let gravity = if mob.velocity[1] <= 0.0 && mob.effect_level(27) > 0.0 {
                            mob.fall_distance = 0.0;
                            0.01
                        } else {
                            0.08
                        };
                        mob.velocity[1] = (mob.velocity[1] - gravity) * 0.98;
                        if mob.kind == MobKind::Chicken && !mob.on_ground && mob.velocity[1] < 0.0 {
                            mob.velocity[1] *= 0.6;
                        }
                    }
                    mob.velocity[1] = mob.velocity[1].max(-3.92);
                    for value in &mut mob.velocity {
                        if value.abs() < 0.003 {
                            *value = 0.0;
                        }
                    }
                    if mob.kind.climbs_walls() && (hit[0] || hit[2]) && !dying {
                        mob.velocity[1] = 0.2;
                        mob.fall_distance = 0.0;
                    }
                    if mob.on_ground {
                        if mob.fall_distance > 0.5 && !mob.kind.falls_softly() && !in_water {
                            let [x, y, z] = mob.position;
                            let cell = [x, y - 0.2, z].map(|axis| axis.floor() as i32);
                            let [width, tall] = mob.dimensions();
                            if width * width * tall > 0.512 {
                                changes.push(EntityChange::Landed {
                                    at: cell,
                                    height: f64::from(mob.fall_distance),
                                });
                            }
                            let landing = world.landing(cell[0], cell[1], cell[2]);
                            let [height, extra, harm] = landing.unwrap_or([1.0, 0.0, 1.0]);
                            let height = f64::from(mob.fall_distance) * height + extra + 1e-6;
                            let amount = ((height - mob.kind.safe_fall()) * harm).floor() as f32;
                            if amount > 0.0 {
                                falls.push((mob.id, amount));
                            }
                        }
                        mob.fall_distance = 0.0;
                    } else if movement.displacement[1] < 0.0 && !in_water {
                        mob.fall_distance =
                            (mob.fall_distance - movement.displacement[1] as f32).min(4096.0);
                    }
                    if matches!(
                        mob.kind,
                        MobKind::SulfurCube | MobKind::Slime | MobKind::MagmaCube
                    ) {
                        if !dying && !grounded && mob.on_ground {
                            changes.push(EntityChange::Sound {
                                id: mob.id,
                                sound: MobSound::Squish,
                            });
                        }
                    } else if !dying && mob.on_ground && !in_water && horizontal > 0.001 {
                        brain.walked += horizontal as f32 * 0.6;
                        if brain.walked >= 1.0 {
                            brain.walked = brain.walked.fract();
                            changes.push(EntityChange::Sound {
                                id: mob.id,
                                sound: MobSound::Step,
                            });
                        }
                    }
                    if (hit[0] || hit[2]) && forward > 0.0 {
                        if mob.on_ground
                            && waypoint.is_some_and(|node| node[1] > mob.position[1] + 0.5)
                        {
                            mob.velocity[1] = 0.42;
                        } else {
                            brain.path.clear();
                            brain.next_path = brain.next_path.min(self.tick + 5);
                        }
                    }
                    None
                }
                Err(reason) => Some(reason),
            };
            if let Some(reason) = failure {
                *mob = before;
                self.random_state = random_before;
                changes.truncate(changes_before);
                match brain_before {
                    Some(previous) => *brain = previous,
                    None => {
                        self.brains.remove(&mob.id);
                    }
                }
                exploded.retain(|id| *id != mob.id);
                if reason == PhysicsError::Intersecting
                    && let Some(position) = (1..=4).find_map(|step| {
                        let p = [
                            mob.position[0],
                            mob.position[1] + f64::from(step) * 0.5,
                            mob.position[2],
                        ];
                        physics::move_scaled_with_scratch(
                            p,
                            mob.kind,
                            mob.scale(),
                            [0.0, 0.0, 0.0],
                            false,
                            world,
                            &mut self.physics,
                        )
                        .ok()
                        .map(|_| p)
                    })
                {
                    mob.position = position;
                    mob.velocity = [0.0; 3];
                    changes.push(EntityChange::Moved {
                        id: mob.id,
                        position,
                        yaw: mob.yaw,
                        pitch: mob.pitch,
                        on_ground: false,
                    });
                }
                if self.blocked.insert(mob.id, reason) != Some(reason) {
                    changes.push(EntityChange::PhysicsBlocked { id: mob.id, reason });
                }
                continue;
            }
            if !dying && mob.kind.has_ambient_sound() {
                brain.ambient = brain.ambient.saturating_add(1).min(1000);
                if (random(&mut self.random_state) % 1000) < brain.ambient.max(0) as u64 {
                    brain.ambient = -80;
                    changes.push(EntityChange::Sound {
                        id: mob.id,
                        sound: if mob.kind.neutral() && brain.target.is_some() {
                            MobSound::Angry
                        } else {
                            MobSound::Ambient
                        },
                    });
                }
            }
            if bucket(old.0) != bucket(mob.position) {
                moved_buckets.push((mob.id, bucket(old.0), bucket(mob.position)));
            }
            if !valid_position(mob.position) || mob.position[1] < -128.0 {
                void.push(mob.id);
                continue;
            }
            if old
                != (
                    mob.position,
                    mob.yaw.to_bits(),
                    mob.head_yaw.to_bits(),
                    mob.pitch.to_bits(),
                    mob.on_ground,
                )
            {
                changes.push(EntityChange::Moved {
                    id: mob.id,
                    position: mob.position,
                    yaw: mob.yaw,
                    pitch: mob.pitch,
                    on_ground: mob.on_ground,
                });
            }
        }
        for (id, old, new) in moved_buckets {
            self.unindex(id, old);
            self.buckets.entry(new).or_default().insert(id);
        }
        for (id, amount) in falls {
            if let Ok((delta, _)) = self.hurt(id, amount, DamageCause::Fall) {
                changes.extend(delta);
            }
        }
        for (attacker, victim, damage) in strikes {
            let Some((from, kind)) = self.get(attacker).map(|mob| (mob.position, mob.kind)) else {
                continue;
            };
            self.weapon = Weapon::default();
            if let Ok(delta) = self.struck(victim, damage, from, attacker, kind) {
                changes.extend(delta);
            }
        }
        for (id, cause) in periodic {
            let amount = match cause {
                DamageCause::Lava => 4.0,
                DamageCause::Drown => 2.0,
                DamageCause::Magic => self
                    .get(id)
                    .map_or(0.0, |mob| (mob.health - 1.0).clamp(0.0, 1.0)),
                _ => 1.0,
            };
            if amount > 0.0
                && let Ok((delta, _)) = self.hurt(id, amount, cause)
            {
                changes.extend(delta);
            }
        }
        let mut teleported = BTreeSet::new();
        for (id, toward) in teleports {
            if teleported.insert(id) {
                changes.extend(self.teleport(id, toward, world));
            }
        }
        for id in void {
            if let Ok(change) = self.remove_with_reason(id, RemovalReason::Void) {
                changes.push(change);
            }
        }
        for id in finished {
            if let Some(mob) = self.entities.get(&id).cloned() {
                self.aftermath(&mob);
            }
            if let Ok(change) = self.remove_with_reason(id, RemovalReason::Killed) {
                changes.push(change);
            }
        }
        for id in self.with_caravan(despawned) {
            if let Ok(change) = self.remove_with_reason(id, RemovalReason::Despawned) {
                changes.push(change);
            }
        }
        for id in exploded {
            let Some(mob) = self.entities.get(&id).cloned().map(Box::new) else {
                continue;
            };
            if let Ok(change) = self.remove_with_reason(id, RemovalReason::Exploded) {
                changes.push(change);
                changes.push(EntityChange::Exploded {
                    id,
                    position: mob.position,
                    mob,
                });
            }
        }
        wanted.append(&mut self.wanted);
        self.wanted = wanted;
        gifts.append(&mut self.gifts);
        self.gifts = gifts;
        changes
    }

    /// A hit of one mob on another, which the other will not forget.
    pub fn struck(
        &mut self,
        victim: i32,
        damage: f32,
        from: [f64; 3],
        attacker: i32,
        kind: MobKind,
    ) -> Result<Vec<EntityChange>, EntityError> {
        let before = self.get(victim).cloned();
        let changes = self.attacked(victim, damage, from, DamageCause::Mob)?;
        let until = self.tick + 200;
        let Some(mob) = self.entities.get(&victim) else {
            return Ok(changes);
        };
        if changes.is_empty() || attacker <= 0 {
            return Ok(changes);
        }
        if !mob.alive() {
            if let Some(before) = before.filter(Mob::alive) {
                self.infected(&before, kind);
            }
        } else if mob.kind.temper() != Temper::Timid && mob.kind != kind {
            let brain = self.brains.entry(victim).or_default();
            brain.grudge = Some(attacker);
            brain.grudge_until = until;
        }
        Ok(changes)
    }
    /// What the dragon has to know about its world, before each tick.
    pub fn set_den(&mut self, den: dragon::Den) {
        self.den = den;
    }

    fn near_dragons(&self, players: &[PlayerTarget]) -> Vec<dragon::Body> {
        let mut dragons = self.entities.values();
        if !dragons.any(|mob| mob.kind == MobKind::EnderDragon) {
            return Vec::new();
        }
        let people = players.iter().filter(|player| player.attackable);
        let people = people.map(|player| dragon::Body {
            id: player.id,
            player: true,
            position: player.position,
            size: [0.6, 1.8],
        });
        let mobs = self.entities.values();
        let mobs = mobs.filter(|mob| mob.alive() && mob.kind != MobKind::EnderDragon);
        let mobs = mobs.map(|mob| dragon::Body {
            id: mob.id,
            player: false,
            position: mob.position,
            size: mob.dimensions(),
        });
        people.chain(mobs).collect()
    }

    /// The parts of a dragon by their numbers, with their feet, width and
    /// height.
    pub fn parts(&self, dragon: i32) -> Option<[dragon::Part; 8]> {
        let mob = self.entities.get(&dragon)?;
        if mob.kind != MobKind::EnderDragon {
            return None;
        }
        let parts = match self.flights.get(&dragon) {
            Some(flight) => flight.parts(mob),
            None => dragon::Flight::default().parts(mob),
        };
        Some(std::array::from_fn(|part| {
            let (at, size) = parts[part];
            (dragon + 1 + part as i32, at, size)
        }))
    }

    /// The dragon that this number is a part of.
    pub fn dragon_of(&self, part: i32) -> Option<i32> {
        if self.entities.contains_key(&part) {
            return None;
        }
        let mut before = self.entities.range(..part).rev();
        let (id, mob) = before.next()?;
        let part = dragon::part_of(part.checked_sub(*id)?);
        (mob.kind == MobKind::EnderDragon && part.is_some()).then_some(*id)
    }

    /// Every dragon that has already flown.
    pub fn dragons(&self) -> impl Iterator<Item = &Mob> {
        self.flights.keys().filter_map(|id| self.entities.get(id))
    }

    /// The dragons that died since the last call.
    pub fn take_slain(&mut self) -> Vec<Uuid> {
        std::mem::take(&mut self.slain)
    }

    /// The next hit meets this part of the dragon.
    pub fn aim_at(&mut self, dragon: i32, part: i32) {
        self.part = part.checked_sub(dragon).and_then(dragon::part_of);
    }

    pub fn set_dragon_phase(&mut self, id: i32, phase: dragon::Phase) -> Option<EntityChange> {
        let mob = self.entities.get_mut(&id)?;
        if mob.kind != MobKind::EnderDragon || !mob.alive() {
            return None;
        }
        let flight = self.flights.entry(id).or_default();
        dragon::new_phase(mob, flight, phase).then_some(EntityChange::Look { id })
    }

    /// Somebody destroyed a crystal, which the dragon of the fight feels.
    pub fn crystal_lost(
        &mut self,
        crystal: i32,
        by: Option<PlayerTarget>,
        world: &impl WorldQuery,
    ) -> Result<Vec<EntityChange>, EntityError> {
        let master = self.den.master;
        let mut dragons = self.entities.values_mut();
        let Some(mob) = dragons.find(|mob| Some(mob.uuid) == master && mob.alive()) else {
            return Ok(Vec::new());
        };
        let id = mob.id;
        let flight = self.flights.entry(id).or_default();
        let sky = dragon::Sky {
            den: &self.den,
            world,
            players: &[],
            bodies: &[],
        };
        let phase = mob.extra.phase;
        let hurts = flight.bereft(mob, crystal, by.as_ref(), &sky, &mut self.random_state);
        let mut changes = Vec::new();
        if mob.extra.phase != phase {
            changes.push(EntityChange::Look { id });
        }
        if hurts {
            self.part = Some(dragon::SKULL);
            changes.extend(self.hurt(id, 10.0, DamageCause::Explosion)?.0);
        }
        Ok(changes)
    }

    pub fn damage(&mut self, id: i32, amount: f32) -> Result<Vec<EntityChange>, EntityError> {
        self.hurt(id, amount, DamageCause::Generic)
            .map(|(changes, _)| changes)
    }
    pub fn hurt(
        &mut self,
        id: i32,
        amount: f32,
        cause: DamageCause,
    ) -> Result<(Vec<EntityChange>, bool), EntityError> {
        if !amount.is_finite() || amount <= 0.0 {
            return Err(EntityError::Invalid("damage must be finite and positive"));
        }
        let weapon = std::mem::take(&mut self.weapon);
        let part = self.part.take().unwrap_or(dragon::WHOLE);
        let mob = self.entities.get_mut(&id).ok_or(EntityError::Missing)?;
        let dragon = mob.kind == MobKind::EnderDragon;
        if !mob.alive()
            || (matches!(cause, DamageCause::Fire | DamageCause::Lava) && mob.fire_immune())
        {
            return Ok((Vec::new(), false));
        }
        let amount = if dragon {
            let ours = weapon.by_player
                || matches!(cause, DamageCause::Player(_) | DamageCause::Explosion);
            dragon::feels(mob, part, amount, (ours, cause == DamageCause::Arrow))
        } else {
            amount * (1.0 - 0.2 * mob.effect_level(10)).max(0.0)
        };
        if amount <= 0.0 {
            return Ok((Vec::new(), false));
        }
        if mob.kind == MobKind::Enderman {
            match cause {
                DamageCause::Arrow => {
                    self.teleports.insert(id, None);
                    return Ok((Vec::new(), false));
                }
                DamageCause::Player(_) | DamageCause::Mob => {}
                _ => {
                    if !random(&mut self.random_state).is_multiple_of(10) {
                        self.teleports.insert(id, None);
                    }
                }
            }
        }
        let amount = if cause.meets_armor() {
            // A shulker in its shell is nearly safe.
            let shell = mob.kind == MobKind::Shulker && !mob.aggressive;
            let extra = if shell { 0.2 } else { 1.0 };
            mob.kind.absorb(amount) * extra
        } else {
            amount
        };
        if weapon.by_player || matches!(cause, DamageCause::Player(_)) {
            mob.credit = 100;
        }
        let fresh = mob.hurt_ticks <= 10;
        let applied = if fresh {
            amount
        } else if amount > mob.last_damage {
            amount - mob.last_damage
        } else {
            return Ok((Vec::new(), false));
        };
        mob.last_damage = amount;
        if fresh {
            mob.hurt_ticks = 20;
        }
        if applied >= mob.health && !mob.is_baby() && !dragon {
            if self.pending_loot.len() >= MAX_ENTITIES {
                return Err(EntityError::Capacity);
            }
            let death = Death {
                by_player: mob.credit > 0,
                burning: mob.fire_ticks > 0 || cause == DamageCause::Fire,
                smelts: weapon.fire > 0,
                by_skeleton: weapon.skeleton,
                looting: weapon.looting,
                sheared: mob.sheared,
                coat: mob.coat,
                size: mob.extra.size,
            };
            self.pending_loot.insert(
                mob.uuid,
                AnimalDrop {
                    kind: mob.kind,
                    position: mob.position,
                    meat: 0,
                    leather: 0,
                    wool: None,
                    death: Some(death),
                },
            );
            if death.by_player {
                let luck = random(&mut self.random_state);
                let amount = mob.kind.bounty(mob.extra.size.max(1), luck);
                if amount > 0 {
                    self.rewards.push((mob.position, amount as u32));
                }
            }
        }
        let health = mob.health;
        mob.health = (mob.health - applied).max(0.0);
        mob.love_ticks = 0;
        let mut changes = Vec::new();
        if dragon {
            let flight = self.flights.entry(id).or_default();
            if dragon::endure(mob, flight, health) {
                changes.push(EntityChange::Look { id });
            }
        }
        changes.push(EntityChange::Health {
            id,
            health: mob.health,
        });
        if fresh && mob.health > 0.0 {
            changes.push(EntityChange::Hurt { id, cause });
        }
        if mob.health == 0.0 {
            mob.death_ticks = 1;
            mob.fuse = 0;
            mob.ignited = false;
            mob.draw_ticks = 0;
            mob.aggressive = false;
            if let Some(brain) = self.brains.get_mut(&id) {
                brain.path.clear();
                brain.target = None;
                brain.swelling = false;
            }
            changes.push(EntityChange::Died { id });
        }
        Ok((changes, fresh))
    }
    /// Advance one second of sunlight and water exposure for a loaded mob.
    pub fn zombie_sunlight(
        &mut self,
        id: i32,
        sun: bool,
        wet: bool,
    ) -> Result<Vec<EntityChange>, EntityError> {
        let mob = self.entities.get_mut(&id).ok_or(EntityError::Missing)?;
        let drown = mob.kind == MobKind::Enderman && wet && mob.alive();
        let was_burning = mob.fire_ticks > 0;
        if wet || mob.fire_immune() {
            mob.fire_ticks = 0;
        } else if sun
            && mob.kind.burns_in_daylight()
            && random(&mut self.random_state).is_multiple_of(3)
        {
            mob.fire_ticks = 160;
        }
        let damage = mob.fire_ticks > 0 && mob.alive();
        mob.fire_ticks = mob.fire_ticks.saturating_sub(20);
        let active = mob.fire_ticks > 0;
        let mut changes = if drown {
            self.hurt(id, 1.0, DamageCause::Drown)?.0
        } else if damage {
            self.hurt(id, 1.0, DamageCause::Fire)?.0
        } else {
            Vec::new()
        };
        if active != was_burning {
            changes.push(EntityChange::Burning { id, active });
        }
        Ok(changes)
    }
    pub fn ignite(&mut self, id: i32, igniter: Igniter) -> Result<EntityChange, EntityError> {
        let mob = self.entities.get_mut(&id).ok_or(EntityError::Missing)?;
        if !mob.can_ignite() {
            return Err(EntityError::Invalid("creeper cannot be ignited"));
        }
        mob.ignited = true;
        Ok(EntityChange::Ignited { id, igniter })
    }

    pub fn feed(&mut self, id: i32) -> Result<Vec<EntityChange>, EntityError> {
        let mob = self.entities.get_mut(&id).ok_or(EntityError::Missing)?;
        if !mob.can_feed() {
            return Err(EntityError::Invalid("animal cannot eat now"));
        }
        if mob.is_baby() {
            let growth = (((-mob.age / 20) as f32 * 0.1) as i32) * 20;
            let previous = mob.age;
            mob.age = (mob.age + growth).min(0);
            mob.forced_age = (mob.forced_age + mob.age - previous).min(24000);
            let mut changes = vec![EntityChange::GrowthFed { id }];
            if mob.age == 0 {
                mob.age = mob.forced_age;
                changes.push(EntityChange::AgeChanged { id, baby: false });
            }
            Ok(changes)
        } else {
            mob.love_ticks = 600;
            if let Some(brain) = self.brains.get_mut(&id) {
                brain.next_path = 0;
                brain.path.clear();
            }
            Ok(vec![EntityChange::Love { id }])
        }
    }

    pub fn breeding_pairs(&self) -> Vec<(i32, i32)> {
        let mut used = HashSet::new();
        let mut result = Vec::new();
        for (&id, brain) in &self.brains {
            let Some(partner) = brain.partner.filter(|_| brain.courtship >= 60) else {
                continue;
            };
            if used.contains(&id) || used.contains(&partner) {
                continue;
            }
            let (Some(a), Some(b)) = (self.entities.get(&id), self.entities.get(&partner)) else {
                continue;
            };
            if a.age == 0
                && b.age == 0
                && a.love_ticks > 0
                && b.love_ticks > 0
                && a.kind == b.kind
                && distance_squared(a.position, b.position) < 9.0
            {
                used.insert(id);
                used.insert(partner);
                result.push((id, partner));
            }
        }
        result
    }

    pub fn breed(
        &mut self,
        first: i32,
        second: i32,
        id: i32,
        uuid: Uuid,
        world: &impl WorldQuery,
    ) -> Result<Option<EntityChange>, EntityError> {
        if self.entities.len() >= self.capacity {
            return Ok(None);
        }
        if id <= 0
            || self.entities.contains_key(&id)
            || self.identities.contains(&uuid)
            || first == second
        {
            return Err(EntityError::Invalid("offspring identity"));
        }
        let a = self.entities.get(&first).ok_or(EntityError::Missing)?;
        let b = self.entities.get(&second).ok_or(EntityError::Missing)?;
        if !self
            .brains
            .get(&first)
            .is_some_and(|brain| brain.partner == Some(second) && brain.courtship >= 60)
        {
            return Ok(None);
        }
        if !a.kind.breeds()
            || a.kind != b.kind
            || a.age != 0
            || b.age != 0
            || a.love_ticks == 0
            || b.love_ticks == 0
            || distance_squared(a.position, b.position) >= 9.0
        {
            return Ok(None);
        }
        let position = a.position;
        if physics::move_scaled_with_scratch(
            position,
            a.kind,
            0.5,
            [0.0; 3],
            false,
            world,
            &mut self.physics,
        )
        .is_err()
        {
            return Ok(None);
        }
        let mut child = Mob::blank(id, uuid, a.kind, position, a.yaw);
        if matches!(child.kind, MobKind::Rabbit | MobKind::Sheep) {
            child.coat = if random(&mut self.random_state).is_multiple_of(2) {
                a.coat
            } else {
                b.coat
            };
        }
        child.extra.variant = if random(&mut self.random_state).is_multiple_of(2) {
            a.extra.variant
        } else {
            b.extra.variant
        };
        child.extra.mark = b.extra.mark;
        if a.extra.tame && !a.kind.horselike() {
            child.extra.tame = true;
            child.extra.owner = a.extra.owner;
        }
        if let (Some(first), Some(second)) = (a.extra.vigor, b.extra.vigor) {
            let luck = 15 + (random(&mut self.random_state) % 16) as u16;
            child.extra.vigor = Some((first + second + luck) / 3);
        }
        child.health = child.maximum_health();
        child.on_ground = a.on_ground;
        child.age = -24000;
        for parent in [first, second] {
            let mob = self.entities.get_mut(&parent).ok_or(EntityError::Missing)?;
            mob.age = 6000;
            mob.love_ticks = 0;
            if let Some(brain) = self.brains.get_mut(&parent) {
                brain.partner = None;
                brain.courtship = 0;
            }
        }
        self.insert(child.clone());
        let amount = 1 + random(&mut self.random_state) % 7;
        self.rewards.push((position, amount as u32));
        Ok(Some(EntityChange::Spawned(child)))
    }

    /// Apply the core's player hit and default living-entity knockback together.
    pub fn damage_with_knockback(
        &mut self,
        id: i32,
        amount: f32,
        attacker: [f64; 3],
    ) -> Result<Vec<EntityChange>, EntityError> {
        self.attacked(id, amount, attacker, DamageCause::Generic)
    }
    pub fn attacked(
        &mut self,
        id: i32,
        amount: f32,
        attacker: [f64; 3],
        cause: DamageCause,
    ) -> Result<Vec<EntityChange>, EntityError> {
        if !valid_position(attacker) {
            return Err(EntityError::Invalid("invalid attacker position"));
        }
        let weapon = self.weapon;
        let (mut changes, fresh) = self.hurt(id, amount, cause)?;
        if changes.is_empty() {
            return Ok(changes);
        }
        if weapon.fire > 0
            && let Some(mob) = self.entities.get_mut(&id)
            && mob.alive()
            && !mob.fire_immune()
        {
            if mob.fire_ticks == 0 {
                changes.push(EntityChange::Burning { id, active: true });
            }
            mob.fire_ticks = mob.fire_ticks.max(weapon.fire.min(2) * 80);
        }
        if let DamageCause::Player(player) = cause
            && let Some(mob) = self.entities.get(&id)
            && mob.kind.neutral()
            && !mob.extra.tame
        {
            let kind = mob.kind;
            let origin = mob.position;
            let mut angered = vec![id];
            if kind.calls_kin() {
                angered.extend(self.entities.values().filter_map(|other| {
                    (other.id != id
                        && other.kind == kind
                        && other.alive()
                        && (other.position[0] - origin[0]).abs() <= 35.0
                        && (other.position[2] - origin[2]).abs() <= 35.0
                        && (other.position[1] - origin[1]).abs() <= 10.0)
                        .then_some(other.id)
                }));
            }
            for other in angered {
                let until = self.tick + 400 + random(&mut self.random_state) % 381;
                let brain = self.brains.entry(other).or_default();
                if brain.anger_target.is_none() || other == id {
                    brain.anger_target = Some(player);
                    brain.anger_until = until;
                }
            }
        }
        if let Some(mob) = self.entities.get_mut(&id)
            && fresh
        {
            mob.extra.sitting = false;
            if mob.kind.temper() == Temper::Timid || mob.is_baby() && !mob.kind.hostile() {
                let brain = self.brains.entry(id).or_default();
                brain.panic_until = self.tick + 100;
                mob.wander_ticks = 0;
                brain.flee_from = attacker;
                brain.path.clear();
                brain.next_path = 0;
            }
            let dx = mob.position[0] - attacker[0];
            let dz = mob.position[2] - attacker[2];
            let length = dx.hypot(dz);
            let [away_x, away_z] = if length > 0.0032 {
                [dx / length, dz / length]
            } else {
                DIRECTIONS[(random(&mut self.random_state) % 8) as usize]
            };
            let push = if dragon::sits(mob) {
                0.0
            } else {
                0.4 * (1.0 - mob.kind.grip())
            };
            mob.velocity[0] = mob.velocity[0] * 0.5 + away_x * push;
            mob.velocity[2] = mob.velocity[2] * 0.5 + away_z * push;
            if mob.on_ground && push > 0.0 {
                mob.velocity[1] = (mob.velocity[1] * 0.5 + push).min(0.4);
            }
        }
        if weapon.push > 0.0
            && let Some(mob) = self.entities.get_mut(&id)
            && !dragon::sits(mob)
        {
            let push = weapon.push.min(3.0);
            let (sin, cos) = f64::from(weapon.yaw).to_radians().sin_cos();
            mob.velocity[0] = mob.velocity[0] * 0.5 - sin * push;
            mob.velocity[2] = mob.velocity[2] * 0.5 + cos * push;
            if mob.on_ground {
                mob.velocity[1] = (mob.velocity[1] * 0.5 + push).min(0.4);
            }
        }
        Ok(changes)
    }
    /// The other mobs that a sweeping blade reaches: close to the target and
    /// within three blocks of the attacker.
    pub fn around(&self, target: i32, attacker: [f64; 3]) -> Vec<i32> {
        let Some(center) = self.entities.get(&target) else {
            return Vec::new();
        };
        let [width, height] = center.dimensions();
        self.entities
            .values()
            .filter(|mob| {
                let [other, tall] = mob.dimensions();
                let side = (width + other) / 2.0 + 1.0;
                mob.id != target
                    && mob.alive()
                    && (mob.position[0] - center.position[0]).abs() < side
                    && (mob.position[2] - center.position[2]).abs() < side
                    && mob.position[1] < center.position[1] + height + 0.25
                    && mob.position[1] + tall > center.position[1] - 0.25
                    && distance_squared(mob.position, attacker) < 9.0
            })
            .map(|mob| mob.id)
            .collect()
    }
    pub fn damage_with_impulse(
        &mut self,
        id: i32,
        amount: f32,
        impulse: [f64; 3],
    ) -> Result<Vec<EntityChange>, EntityError> {
        if impulse
            .iter()
            .any(|value| !value.is_finite() || value.abs() > 4.0)
        {
            return Err(EntityError::Invalid("invalid explosion impulse"));
        }
        let changes = self.hurt(id, amount, DamageCause::Explosion)?.0;
        if let Some(mob) = self.entities.get_mut(&id) {
            for (velocity, impulse) in mob.velocity.iter_mut().zip(impulse) {
                *velocity = (*velocity + impulse).clamp(-4.0, 4.0);
            }
        }
        Ok(changes)
    }
    fn teleport(
        &mut self,
        id: i32,
        toward: Option<[f64; 3]>,
        world: &impl WorldQuery,
    ) -> Vec<EntityChange> {
        let Some(mob) = self.entities.get(&id).filter(|mob| mob.alive()) else {
            return Vec::new();
        };
        let (kind, from) = (mob.kind, mob.position);
        for _ in 0..16 {
            let unit = |state: &mut u64| (random(state) % 10_000) as f64 / 10_000.0;
            let [x, y, z] = match toward {
                Some(target) => {
                    let to = [
                        from[0] - target[0],
                        from[1] + kind.dimensions()[1] * 0.5 - target[1],
                        from[2] - target[2],
                    ];
                    let length = to.iter().map(|v| v * v).sum::<f64>().sqrt().max(1e-4);
                    [
                        from[0] + (unit(&mut self.random_state) - 0.5) * 8.0
                            - to[0] / length * 16.0,
                        from[1] + (random(&mut self.random_state) % 16) as f64
                            - 8.0
                            - to[1] / length * 16.0,
                        from[2] + (unit(&mut self.random_state) - 0.5) * 8.0
                            - to[2] / length * 16.0,
                    ]
                }
                None => [
                    from[0] + (unit(&mut self.random_state) - 0.5) * 64.0,
                    from[1] + (random(&mut self.random_state) % 64) as f64 - 32.0,
                    from[2] + (unit(&mut self.random_state) - 0.5) * 64.0,
                ],
            };
            let (bx, bz) = (x.floor() as i32, z.floor() as i32);
            if !world.loaded_at(bx, bz) {
                continue;
            }
            let Some(floor) = world.floor_below(bx, y.floor() as i32, bz, 48) else {
                continue;
            };
            let position = [f64::from(bx) + 0.5, floor, f64::from(bz) + 0.5];
            if !valid_position(position)
                || world.water_at(bx, floor.floor() as i32, bz)
                || world.water_at(bx, floor.floor() as i32 + 1, bz)
                || !matches!(self.spawn_space_except(position, kind, world, id), Ok(true))
            {
                continue;
            }
            let old = bucket(from);
            let Some(mob) = self.entities.get_mut(&id) else {
                return Vec::new();
            };
            mob.position = position;
            mob.velocity = [0.0; 3];
            mob.fall_distance = 0.0;
            mob.on_ground = true;
            let moved = EntityChange::Moved {
                id,
                position,
                yaw: mob.yaw,
                pitch: mob.pitch,
                on_ground: true,
            };
            if let Some(brain) = self.brains.get_mut(&id) {
                brain.path.clear();
                brain.next_path = 0;
                brain.goal = None;
            }
            if old != bucket(position) {
                self.unindex(id, old);
                self.buckets.entry(bucket(position)).or_default().insert(id);
            }
            return vec![
                moved,
                EntityChange::Teleported { id, from },
                EntityChange::Sound {
                    id,
                    sound: MobSound::Teleport,
                },
            ];
        }
        Vec::new()
    }
    pub fn reachable_from(&self, id: i32, position: [f64; 3], world: &impl WorldQuery) -> bool {
        let Some(mob) = self.get(id) else {
            return false;
        };
        if !valid_position(position) || !mob.alive() {
            return false;
        }
        let mut eye = position;
        eye[1] += f64::from(1.62_f32);
        let [width, height] = mob.dimensions();
        can_reach_box(eye, mob.position, width, height, 3.0, world)
    }
    pub fn remove(&mut self, id: i32) -> Result<EntityChange, EntityError> {
        self.remove_with_reason(id, RemovalReason::Explicit)
    }
    /// Applies an edit in full or not at all.
    pub fn edit(&mut self, id: i32, edit: &MobEdit) -> Result<Vec<EntityChange>, EntityError> {
        if edit.remove {
            return Ok(vec![self.remove(id)?]);
        }
        let mob = self.entities.get_mut(&id).ok_or(EntityError::Missing)?;
        let finite = |values: &[f64]| values.iter().all(|value| value.is_finite());
        let rotation = edit.rotation.unwrap_or([mob.yaw, mob.pitch]);
        if edit
            .position
            .is_some_and(|position| !valid_position(position))
            || edit.velocity.is_some_and(|velocity| {
                !finite(&velocity) || velocity.iter().any(|axis| axis.abs() > 100.0)
            })
            || !finite(&rotation.map(f64::from))
            || edit.health.is_some_and(|health| !health.is_finite())
        {
            return Err(EntityError::Invalid("invalid mob edit"));
        }
        let mut changes = Vec::new();
        let before = mob.position;
        if edit.position.is_some() || edit.rotation.is_some() {
            mob.position = edit.position.unwrap_or(before);
            [mob.yaw, mob.pitch] = rotation;
            mob.head_yaw = mob.yaw;
            mob.fall_distance = 0.0;
            if edit.position.is_some() {
                mob.velocity = [0.0; 3];
                mob.on_ground = false;
            }
            changes.push(EntityChange::Moved {
                id,
                position: mob.position,
                yaw: mob.yaw,
                pitch: mob.pitch,
                on_ground: mob.on_ground,
            });
        }
        if let Some(velocity) = edit.velocity {
            mob.velocity = velocity;
            mob.on_ground &= velocity[1] <= 0.0;
        }
        if let Some(coat) = edit.coat {
            mob.coat = coat & 15;
        }
        if let Some(sheared) = edit.sheared {
            mob.sheared = sheared;
        }
        if edit.coat.is_some() || edit.sheared.is_some() {
            changes.push(EntityChange::Coat { id });
        }
        if let Some(age) = edit.age {
            let baby = mob.is_baby();
            mob.age = age;
            if mob.is_baby() != baby {
                changes.push(EntityChange::AgeChanged {
                    id,
                    baby: mob.is_baby(),
                });
            }
        }
        if let Some(ticks) = edit.fire {
            let burning = mob.fire_ticks > 0;
            mob.fire_ticks = ticks.clamp(0, 255) as u8;
            if burning != (mob.fire_ticks > 0) {
                changes.push(EntityChange::Burning {
                    id,
                    active: mob.fire_ticks > 0,
                });
            }
        }
        let after = mob.position;
        let mut deadly = edit.damage;
        let end = edit.damage == Some(f32::MAX) || edit.health.is_some_and(|it| it <= 0.0);
        if mob.kind == MobKind::EnderDragon && end {
            // A command ends a dragon at once.
            changes.push(self.remove_with_reason(id, RemovalReason::Killed)?);
            return Ok(changes);
        }
        match edit.health {
            // Dying has consequences that only damage has.
            Some(health) if health <= 0.0 => deadly = Some(f32::MAX),
            Some(health) => {
                mob.health = health.min(mob.maximum_health());
                changes.push(EntityChange::Health {
                    id,
                    health: mob.health,
                });
            }
            None => {}
        }
        if bucket(before) != bucket(after) {
            self.unindex(id, bucket(before));
            self.buckets.entry(bucket(after)).or_default().insert(id);
        }
        if edit.position.is_some()
            && let Some(brain) = self.brains.get_mut(&id)
        {
            brain.path.clear();
            brain.next_path = 0;
        }
        if let Some(amount) = deadly.filter(|amount| *amount > 0.0) {
            changes.extend(self.damage(id, amount)?);
        }
        Ok(changes)
    }

    pub fn capture_sulfur_cube(&mut self, id: i32) -> Result<EntityChange, EntityError> {
        let mob = self.get(id).ok_or(EntityError::Missing)?;
        if mob.kind != MobKind::SulfurCube || !mob.alive() {
            return Err(EntityError::Invalid("sulfur cube cannot be captured"));
        }
        self.remove_with_reason(id, RemovalReason::Bucket)
    }
    pub fn get(&self, id: i32) -> Option<&Mob> {
        self.entities.get(&id)
    }
    pub fn entities(&self) -> impl Iterator<Item = &Mob> {
        self.entities.values()
    }
    pub fn len(&self) -> usize {
        self.entities.len()
    }
    pub fn is_empty(&self) -> bool {
        self.entities.is_empty()
    }
    pub fn nearby(&self, position: [f64; 3], radius: f64) -> Result<Vec<&Mob>, EntityError> {
        if !valid_position(position) || !radius.is_finite() || !(0.0..=128.0).contains(&radius) {
            return Err(EntityError::Invalid("query position or radius"));
        }
        let min = bucket([position[0] - radius, position[1], position[2] - radius]);
        let max = bucket([position[0] + radius, position[1], position[2] + radius]);
        let mut found = Vec::new();
        for x in min.0..=max.0 {
            for z in min.1..=max.1 {
                if let Some(ids) = self.buckets.get(&(x, z)) {
                    for id in ids {
                        if let Some(mob) = self.entities.get(id)
                            && distance_squared(position, mob.position) <= radius * radius
                        {
                            found.push(mob);
                        }
                    }
                }
            }
        }
        found.sort_by_key(|mob| mob.id);
        Ok(found)
    }
    pub fn snapshot(&self) -> Snapshot {
        Snapshot {
            schema: 2,
            tick: self.tick,
            random_state: self.random_state,
            entities: self.entities.values().cloned().collect(),
            navigation: self.brains.clone(),
            pending_loot: self.pending_loot.clone(),
        }
    }
    pub fn restore(snapshot: Snapshot, capacity: usize) -> Result<Self, EntityError> {
        if !matches!(snapshot.schema, 1 | 2) {
            return Err(EntityError::Invalid("unsupported entity snapshot schema"));
        }
        if snapshot.tick > u64::MAX - 60000
            || snapshot.navigation.len() > snapshot.entities.len()
            || (snapshot.schema == 1 && !snapshot.navigation.is_empty())
        {
            return Err(EntityError::Invalid("invalid navigation snapshot bounds"));
        }
        let mut world = Self::new(snapshot.random_state, capacity)?;
        if snapshot.pending_loot.len() > MAX_ENTITIES
            || (snapshot.schema == 1 && !snapshot.pending_loot.is_empty())
            || snapshot.pending_loot.iter().any(|(id, drop)| {
                id.is_nil()
                    || !valid_position(drop.position)
                    || (drop.death.is_some()
                        && (drop.meat, drop.leather, drop.wool) != (0, 0, None))
                    || drop.meat > 3
                    || (drop.kind != MobKind::Sheep && (drop.leather > 2 || drop.wool.is_some()))
                    || drop.death.is_none()
                        && (drop.meat == 0 && drop.leather == 0
                            || match drop.kind {
                                MobKind::Pig => drop.meat == 0 || drop.leather != 0,
                                MobKind::Cow => drop.meat == 0,
                                MobKind::Sheep => !drop.valid_wool(),
                                MobKind::Chicken => drop.meat != 1,
                                MobKind::Skeleton
                                | MobKind::Stray
                                | MobKind::Bogged
                                | MobKind::Parched => drop.meat > 2 || drop.leather > 2,
                                MobKind::WitherSkeleton | MobKind::CaveSpider => {
                                    drop.meat > 2 || drop.leather > 1
                                }
                                MobKind::ZombifiedPiglin | MobKind::Rabbit => {
                                    drop.meat > 1 || drop.leather > 1
                                }
                                MobKind::Enderman => drop.meat > 1 || drop.leather != 0,
                                MobKind::Zombie
                                | MobKind::Husk
                                | MobKind::Spider
                                | MobKind::Creeper => drop.meat > 2 || drop.leather != 0,
                                // The others never left counted items.
                                _ => true,
                            })
            })
        {
            return Err(EntityError::Invalid("invalid pending animal drops"));
        }
        world.pending_loot = snapshot.pending_loot;
        if snapshot.entities.len() > capacity {
            return Err(EntityError::Capacity);
        }
        for mob in snapshot.entities {
            if snapshot.schema == 1 && (mob.age != 0 || mob.forced_age != 0 || mob.love_ticks != 0)
            {
                return Err(EntityError::Invalid(
                    "legacy snapshot contains breeding state",
                ));
            }
            if mob.id <= 0
                || !valid_position(mob.position)
                || !mob.velocity.iter().all(|v| v.is_finite() && v.abs() <= 4.0)
                || !mob.yaw.is_finite()
                || !mob.pitch.is_finite()
                || !mob.health.is_finite()
                || mob.health < 0.0
                || (mob.health == 0.0) != (mob.death_ticks > 0)
                || mob.death_ticks
                    >= if mob.kind == MobKind::EnderDragon {
                        dragon::DEATH
                    } else {
                        20
                    }
                || mob.health > mob.maximum_health()
                || !mob.valid_extra()
                || !mob.head_yaw.is_finite()
                || !mob.last_damage.is_finite()
                || mob.last_damage < 0.0
                || !(0.0..=4096.0).contains(&mob.fall_distance)
                || mob.hurt_ticks > 20
                || mob.credit > 100
                || mob.draw_ticks > 20
                || mob.fuse >= CREEPER_FUSE
                || (mob.from_bucket && mob.kind != MobKind::SulfurCube)
                || ((mob.ignited || mob.fuse != 0)
                    && (mob.kind != MobKind::Creeper || !mob.alive()))
                || (!mob.kind.uses_bow() && mob.draw_ticks != 0)
                || !mob
                    .wander_target
                    .iter()
                    .all(|v| v.is_finite() && v.abs() <= BORDER)
                || mob.wander_ticks > 120
                || mob.attack_cooldown > 200
                || mob.fire_ticks > 160
                || (mob.fire_immune() && mob.fire_ticks != 0)
                || !mob.valid_effects()
                || !mob.valid_coat()
                || !(-24000..=24000).contains(&mob.age)
                || !(0..=24000).contains(&mob.forced_age)
                || mob.love_ticks > 600
                || (mob.age != 0 && mob.love_ticks != 0)
                || (!mob.kind.grows()
                    && (mob.age > 0
                        || mob.age < 0 && !mob.kind.has_small_form()
                        || mob.forced_age != 0
                        || mob.love_ticks != 0))
            {
                return Err(EntityError::Invalid("invalid entity snapshot state"));
            }
            if world.entities.contains_key(&mob.id)
                || world.identities.contains(&mob.uuid)
                || (mob.alive() && world.pending_loot.contains_key(&mob.uuid))
            {
                return Err(EntityError::Duplicate);
            }
            world.insert(mob);
        }
        world.tick = snapshot.tick;
        for (id, brain) in snapshot.navigation {
            let point_valid = |point: [f64; 3]| {
                point.iter().all(|v| v.is_finite())
                    && point[0].abs() <= 30_000_016.0
                    && point[2].abs() <= 30_000_016.0
                    && (-2048.0..=2048.0).contains(&point[1])
            };
            if !world.entities.contains_key(&id)
                || brain.path.len() > 128
                || brain.path.iter().any(|point| !point_valid(*point))
                || !point_valid(brain.flee_from)
                || brain
                    .goal
                    .is_some_and(|goal| !point_valid(goal.map(f64::from)))
                || brain
                    .partner
                    .is_some_and(|partner| partner <= 0 || partner == id)
                || brain.courtship > 60
                || brain.teleport_time > 30
                || brain.anger_target.is_some_and(|player| player <= 0)
                || brain.anger_until.saturating_sub(world.tick) > 800
                || brain.grudge_until.saturating_sub(world.tick) > 800
                || brain.hover_until.saturating_sub(world.tick) > 400
                || brain.hover.is_some_and(|spot| !point_valid(spot))
                || !brain.look_yaw.is_finite()
                || !brain.walked.is_finite()
                || [
                    brain.next_path,
                    brain.panic_until,
                    brain.rest_until,
                    brain.look_until,
                ]
                .into_iter()
                .any(|deadline| deadline.saturating_sub(world.tick) > 200)
            {
                return Err(EntityError::Invalid("invalid navigation snapshot state"));
            }
            world.brains.insert(id, brain);
        }
        Ok(world)
    }
    pub fn try_natural_spawn(
        &mut self,
        world: &impl WorldQuery,
        players: &[PlayerTarget],
        hostile_allowed: bool,
        identity: impl FnMut() -> (i32, Uuid),
    ) -> Result<Option<EntityChange>, EntityError> {
        self.try_natural_spawn_in(
            world,
            players,
            hostile_allowed,
            |_, _| SpawnHabitat::Temperate,
            identity,
        )
    }

    pub fn try_natural_spawn_in(
        &mut self,
        world: &impl WorldQuery,
        players: &[PlayerTarget],
        hostile_allowed: bool,
        habitat_at: impl Fn(i32, i32) -> SpawnHabitat,
        mut identity: impl FnMut() -> (i32, Uuid),
    ) -> Result<Option<EntityChange>, EntityError> {
        if self.len() == self.capacity {
            return Ok(None);
        }
        let mut players: Vec<_> = players
            .iter()
            .filter(|player| player.id > 0 && valid_position(player.position))
            .collect();
        players.sort_by_key(|player| player.id);
        if players.is_empty() {
            return Ok(None);
        }
        let hostile = self
            .entities
            .values()
            .filter(|mob| mob.kind.hostile())
            .count();
        let passive = self.entities.len() - hostile;
        let hostile_room = self.monsters && !self.peaceful && hostile < 30 * players.len();
        let passive_room = self.spawn_rules == SpawnRules::Overworld
            && passive < 12 * players.len()
            && (self.tick / 20).is_multiple_of(20);
        if self.spawn_rules != SpawnRules::Overworld && !hostile_room {
            return Ok(None);
        }
        for _ in 0..8 {
            let player = players[(random(&mut self.random_state) % players.len() as u64) as usize];
            let x = player.position[0].floor() as i32
                + (random(&mut self.random_state) % 97) as i32
                - 48;
            let z = player.position[2].floor() as i32
                + (random(&mut self.random_state) % 97) as i32
                - 48;
            let Some(surface) = world.surface_height(x, z) else {
                continue;
            };
            let cave = match self.spawn_rules {
                SpawnRules::Overworld => {
                    hostile_room && random(&mut self.random_state).is_multiple_of(2)
                }
                SpawnRules::Nether => true,
                SpawnRules::End => false,
            };
            let y = if cave {
                let start = player.position[1].floor() as i32 - 40
                    + (random(&mut self.random_state) % 56) as i32;
                match world.floor_below(x, start, z, 24) {
                    Some(y) if self.spawn_rules != SpawnRules::Overworld || y + 2.0 < surface => y,
                    _ => continue,
                }
            } else {
                surface
            };
            if world.water_at(x, y.floor() as i32, z) {
                continue;
            }
            let position = [f64::from(x) + 0.5, y, f64::from(z) + 0.5];
            if self.nearby(position, 32.0)?.len() >= 8 {
                continue;
            }
            if !valid_position(position)
                || players
                    .iter()
                    .any(|player| distance_squared(position, player.position) < 24.0 * 24.0)
            {
                continue;
            }
            let habitat = habitat_at(x, z);
            let kind = if self.spawn_rules == SpawnRules::Nether {
                if random(&mut self.random_state).is_multiple_of(20) {
                    MobKind::Enderman
                } else if habitat == SpawnHabitat::SoulSandValley {
                    if world.block_light_near(x, y.floor() as i32, z) > 0 {
                        continue;
                    }
                    MobKind::Skeleton
                } else {
                    MobKind::ZombifiedPiglin
                }
            } else if self.spawn_rules == SpawnRules::End {
                MobKind::Enderman
            } else if cave || (hostile_allowed && hostile_room) {
                let feet = y.floor() as i32;
                if world.daylit_at(x, feet, z) || world.block_light_near(x, feet, z) > 0 {
                    continue;
                }
                if random(&mut self.random_state).is_multiple_of(20) {
                    MobKind::Enderman
                } else {
                    let base = MobKind::HOSTILE
                        [(random(&mut self.random_state) % MobKind::HOSTILE.len() as u64) as usize];
                    match (base, habitat, cave) {
                        (MobKind::Zombie, SpawnHabitat::Desert, false)
                            if random(&mut self.random_state) % 99 < 80 =>
                        {
                            MobKind::Husk
                        }
                        (MobKind::Skeleton, SpawnHabitat::Desert, false)
                            if random(&mut self.random_state).is_multiple_of(2) =>
                        {
                            MobKind::Parched
                        }
                        (MobKind::Skeleton, SpawnHabitat::Snow, false)
                            if random(&mut self.random_state) % 5 < 4 =>
                        {
                            MobKind::Stray
                        }
                        _ => base,
                    }
                }
            } else if passive_room || (!hostile_allowed && passive < 12 * players.len()) {
                match habitat {
                    SpawnHabitat::Snow | SpawnHabitat::Desert => {
                        if !world.rabbit_ground(x, y.floor() as i32 - 1, z) {
                            continue;
                        }
                        MobKind::Rabbit
                    }
                    SpawnHabitat::Mountains => continue,
                    _ => {
                        MobKind::PASSIVE[(random(&mut self.random_state)
                            % MobKind::PASSIVE.len() as u64)
                            as usize]
                    }
                }
            } else {
                continue;
            };
            match self.spawn_space(position, kind, world) {
                Ok(true) => {}
                Ok(false) | Err(EntityError::Physics(_)) => continue,
                Err(error) => return Err(error),
            }
            if !physics::move_with_scratch(
                position,
                kind,
                [0.0, -0.001, 0.0],
                false,
                world,
                &mut self.physics,
            )
            .is_ok_and(|movement| movement.on_ground)
            {
                continue;
            }
            let (id, uuid) = identity();
            return self
                .spawn_in(id, uuid, kind, position, world, habitat)
                .map(Some);
        }
        Ok(None)
    }
    fn spawn_space(
        &self,
        position: [f64; 3],
        kind: MobKind,
        world: &impl WorldQuery,
    ) -> Result<bool, EntityError> {
        self.spawn_space_except(position, kind, world, 0)
    }
    fn spawn_space_except(
        &self,
        position: [f64; 3],
        kind: MobKind,
        world: &impl WorldQuery,
        except: i32,
    ) -> Result<bool, EntityError> {
        // Nothing stops a dragon.
        if kind == MobKind::EnderDragon {
            return Ok(true);
        }
        if physics::try_overlaps(position, kind, world)? {
            return Ok(false);
        }
        Ok(self.nearby(position, 4.0)?.into_iter().all(|other| {
            other.id == except
                || !physics::bodies_overlap(position, kind, other.position, other.kind)
        }))
    }
    fn insert(&mut self, mob: Mob) {
        self.buckets
            .entry(bucket(mob.position))
            .or_default()
            .insert(mob.id);
        self.identities.insert(mob.uuid);
        self.entities.insert(mob.id, mob);
    }
    fn unindex(&mut self, id: i32, at: (i32, i32)) {
        if let Some(ids) = self.buckets.get_mut(&at) {
            ids.remove(&id);
            if ids.is_empty() {
                self.buckets.remove(&at);
            }
        }
    }
    fn remove_with_reason(
        &mut self,
        id: i32,
        reason: RemovalReason,
    ) -> Result<EntityChange, EntityError> {
        let mob = self.entities.remove(&id).ok_or(EntityError::Missing)?;
        self.blocked.remove(&id);
        self.brains.remove(&id);
        self.flights.remove(&id);
        self.teleports.remove(&id);
        self.identities.remove(&mob.uuid);
        self.unindex(id, bucket(mob.position));
        if mob.kind == MobKind::EnderDragon && reason == RemovalReason::Killed {
            // Outside of the End nobody asks for them.
            self.slain.truncate(63);
            self.slain.push(mob.uuid);
        }
        Ok(EntityChange::Removed {
            id,
            uuid: mob.uuid,
            reason,
        })
    }
}

/// A free place next to an owner who went ahead.
fn beside(
    owner: [f64; 3],
    mob: &Mob,
    world: &impl WorldQuery,
    rng: &mut u64,
    scratch: &mut physics::Scratch,
) -> Option<[f64; 3]> {
    for _ in 0..10 {
        let dx = (random(rng) % 7) as i32 - 3;
        let dz = (random(rng) % 7) as i32 - 3;
        if dx.abs() < 2 && dz.abs() < 2 {
            continue;
        }
        let (x, z) = (owner[0].floor() as i32 + dx, owner[2].floor() as i32 + dz);
        if let Some(spot) =
            navigation::standing(world, mob.kind, mob.scale(), x, z, owner[1], scratch)
            && !world.water_at(x, spot[1].floor() as i32, z)
        {
            return Some(spot);
        }
    }
    None
}

fn reach_squared(kind: MobKind, scale: f64) -> f64 {
    let reach = kind.dimensions()[0] * scale * 2.0;
    (reach * reach + 0.6).max(3.24)
}

struct ContactBody {
    id: i32,
    position: [f64; 3],
    dimensions: [f64; 2],
}

/// Short-range contacts use much smaller cells than tracking or target selection.
/// All comparisons see the same start-of-tick positions.
struct ContactGrid {
    cells: BTreeMap<(i32, i32), Vec<ContactBody>>,
    max_width: f64,
}

impl ContactGrid {
    fn cell(value: f64) -> i32 {
        (value.floor() as i32).div_euclid(4)
    }

    fn snapshot<'a>(mobs: impl Iterator<Item = &'a Mob>) -> Self {
        let mut cells = BTreeMap::<_, Vec<_>>::new();
        let mut max_width = 0.0_f64;
        for mob in mobs {
            let [x, _, z] = mob.position;
            let dimensions = mob.dimensions();
            max_width = max_width.max(dimensions[0]);
            cells
                .entry((Self::cell(x), Self::cell(z)))
                .or_default()
                .push(ContactBody {
                    id: mob.id,
                    position: mob.position,
                    dimensions,
                });
        }
        Self { cells, max_width }
    }

    fn push_apart(&self, mob: &mut Mob) {
        let [x, y, z] = mob.position;
        let [width, height] = mob.dimensions();
        let reach = (width + self.max_width) / 2.0;
        for ix in Self::cell(x - reach)..=Self::cell(x + reach) {
            for iz in Self::cell(z - reach)..=Self::cell(z + reach) {
                let Some(neighbors) = self.cells.get(&(ix, iz)) else {
                    continue;
                };
                for other in neighbors {
                    if mob.id == other.id
                        || y >= other.position[1] + other.dimensions[1]
                        || y + height <= other.position[1]
                    {
                        continue;
                    }
                    let dx = x - other.position[0];
                    let dz = z - other.position[2];
                    let contact = (width + other.dimensions[0]) / 2.0;
                    let squared = dx * dx + dz * dz;
                    if squared >= contact * contact {
                        continue;
                    }
                    let [nx, nz] = if squared > 1e-4 {
                        let distance = squared.sqrt();
                        [dx / distance, dz / distance]
                    } else {
                        let direction = DIRECTIONS[(mob.id ^ other.id) as usize % DIRECTIONS.len()];
                        if mob.id < other.id {
                            direction
                        } else {
                            direction.map(|value| -value)
                        }
                    };
                    mob.velocity[0] += nx * 0.025;
                    mob.velocity[2] += nz * 0.025;
                }
            }
        }
        // Even a very dense group must remain inside the snapshot velocity bound.
        mob.velocity[0] = mob.velocity[0].clamp(-4.0, 4.0);
        mob.velocity[2] = mob.velocity[2].clamp(-4.0, 4.0);
    }
}

const DIRECTIONS: [[f64; 2]; 8] = [
    [1.0, 0.0],
    [FRAC_1_SQRT_2, FRAC_1_SQRT_2],
    [0.0, 1.0],
    [-FRAC_1_SQRT_2, FRAC_1_SQRT_2],
    [-1.0, 0.0],
    [-FRAC_1_SQRT_2, -FRAC_1_SQRT_2],
    [0.0, -1.0],
    [FRAC_1_SQRT_2, -FRAC_1_SQRT_2],
];

fn random(state: &mut u64) -> u64 {
    *state = state.wrapping_add(0x9e3779b97f4a7c15);
    let mut value = *state;
    value = (value ^ (value >> 30)).wrapping_mul(0xbf58476d1ce4e5b9);
    value = (value ^ (value >> 27)).wrapping_mul(0x94d049bb133111eb);
    value ^ (value >> 31)
}
fn valid_position(position: [f64; 3]) -> bool {
    position.iter().all(|value| value.is_finite())
        && position[0].abs() <= BORDER
        && position[2].abs() <= BORDER
        && (-2048.0..=2048.0).contains(&position[1])
}
fn bucket(position: [f64; 3]) -> (i32, i32) {
    (
        (position[0].floor() as i32).div_euclid(16),
        (position[2].floor() as i32).div_euclid(16),
    )
}
fn distance_squared(first: [f64; 3], second: [f64; 3]) -> f64 {
    first
        .into_iter()
        .zip(second)
        .map(|(a, b)| (a - b) * (a - b))
        .sum()
}
fn distance_xz(position: [f64; 3], target: [f64; 2]) -> f64 {
    (position[0] - target[0]).hypot(position[2] - target[1])
}
fn player_index(players: &[PlayerTarget]) -> BTreeMap<(i32, i32), Vec<&PlayerTarget>> {
    let mut result = BTreeMap::new();
    for player in players {
        if player.id > 0 && player.attackable && valid_position(player.position) {
            result
                .entry(bucket(player.position))
                .or_insert_with(Vec::new)
                .push(player);
        }
    }
    result
}
fn nearest_player<'a>(
    position: [f64; 3],
    players: &BTreeMap<(i32, i32), Vec<&'a PlayerTarget>>,
    range: f64,
    visible: impl Fn(&PlayerTarget) -> bool,
) -> Option<&'a PlayerTarget> {
    let at = bucket(position);
    let span = (range / 16.0).ceil() as i32;
    let mut nearest = None;
    let mut best = range * range;
    for x in at.0 - span..=at.0 + span {
        for z in at.1 - span..=at.1 + span {
            if let Some(candidates) = players.get(&(x, z)) {
                for &player in candidates {
                    let distance = distance_squared(position, player.position);
                    if (distance < best
                        || (distance == best
                            && nearest
                                .is_none_or(|previous: &PlayerTarget| player.id < previous.id)))
                        && visible(player)
                    {
                        best = distance;
                        nearest = Some(player);
                    }
                }
            }
        }
    }
    nearest
}
fn player_eye(player: &PlayerTarget) -> [f64; 3] {
    [
        player.position[0],
        player.position[1] + 1.62,
        player.position[2],
    ]
}
fn wrap_degrees(value: f32) -> f32 {
    let mut angle = value % 360.0;
    if angle >= 180.0 {
        angle -= 360.0;
    }
    if angle < -180.0 {
        angle += 360.0;
    }
    angle
}
fn approach(current: f32, target: f32, limit: f32) -> f32 {
    let delta = wrap_degrees(target - current).clamp(-limit, limit);
    wrap_degrees(current + delta)
}
fn gaussian(state: &mut u64) -> f64 {
    (0..4)
        .map(|_| (random(state) >> 11) as f64 / (1u64 << 53) as f64)
        .sum::<f64>()
        - 2.0
}
#[cfg(test)]
fn line_clear(first: [f64; 3], second: [f64; 3], world: &impl WorldQuery) -> bool {
    physics::line_clear(first, second, world)
}

mod array_bits {
    use serde::{Deserialize, Deserializer, Serialize, Serializer};
    pub fn serialize<S: Serializer, const N: usize>(
        value: &[f64; N],
        serializer: S,
    ) -> Result<S::Ok, S::Error>
    where
        [u64; N]: Serialize,
    {
        value.map(f64::to_bits).serialize(serializer)
    }
    pub fn deserialize<'de, D: Deserializer<'de>, const N: usize>(
        deserializer: D,
    ) -> Result<[f64; N], D::Error>
    where
        [u64; N]: Deserialize<'de>,
    {
        Ok(<[u64; N]>::deserialize(deserializer)?.map(f64::from_bits))
    }
}

fn deserialize_navigation<'de, D: serde::Deserializer<'de>>(
    deserializer: D,
) -> Result<BTreeMap<i32, NavigationState>, D::Error> {
    use serde::de::{Error, MapAccess, Visitor};
    struct NavigationVisitor;
    impl<'de> Visitor<'de> for NavigationVisitor {
        type Value = BTreeMap<i32, NavigationState>;
        fn expecting(&self, f: &mut std::fmt::Formatter) -> std::fmt::Result {
            f.write_str("bounded navigation states keyed by entity ID")
        }
        fn visit_map<A: MapAccess<'de>>(self, mut entries: A) -> Result<Self::Value, A::Error> {
            let mut result = BTreeMap::new();
            while let Some((id, state)) = entries.next_entry::<i32, NavigationState>()? {
                if result.len() >= MAX_ENTITIES || result.insert(id, state).is_some() {
                    return Err(A::Error::custom("duplicate or excessive navigation state"));
                }
            }
            Ok(result)
        }
    }
    deserializer.deserialize_map(NavigationVisitor)
}
mod float_bits {
    use serde::{Deserialize, Deserializer, Serialize, Serializer};
    pub fn serialize<S: Serializer>(value: &f32, serializer: S) -> Result<S::Ok, S::Error> {
        value.to_bits().serialize(serializer)
    }
    pub fn deserialize<'de, D: Deserializer<'de>>(deserializer: D) -> Result<f32, D::Error> {
        Ok(f32::from_bits(u32::deserialize(deserializer)?))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn line_of_sight_does_not_skip_thin_corner_intersections() {
        struct Corner;
        impl WorldQuery for Corner {
            fn block_solid(&self, x: i32, y: i32, z: i32) -> bool {
                [x, y, z] == [0, 0, 1]
            }
            fn surface_y(&self, _x: i32, _z: i32) -> Option<i32> {
                None
            }
        }
        assert!(!line_clear([0.4, 0.5, 0.4], [1.6, 0.5, 1.601], &Corner));
    }
}
