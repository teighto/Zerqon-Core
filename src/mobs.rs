use crate::{
    Result,
    deeds::{Being, Blow, Deed},
    entity_packets,
    game_data::GameData,
    mob_store,
    players::{EntityIds, PacketBatch, PlayerSnapshot, WorldPlayers},
    runtime::World,
};
use bytes::Bytes;
use std::{
    collections::{BTreeMap, HashMap, HashSet},
    path::PathBuf,
    sync::{Arc, Mutex},
};
use uuid::Uuid;
use zerqon_entities::{
    BlockCollision, Care, DamageCause, EntityChange, EntityWorld, Igniter, Mob, MobKind, MobSound,
    Person, PlayerTarget, RemovalReason, Shot, WorldQuery,
};
use zerqon_world::Dimension;
use zerqon_world::{Chunk, MIN_Y, WORLD_HEIGHT};

pub struct MobConfig {
    pub path: PathBuf,
    pub capacity: usize,
    pub natural_spawning: bool,
    pub visibility_radius: f64,
}
pub struct Mobs {
    config: MobConfig,
    gameplay: Arc<tokio::sync::RwLock<()>>,
    world: Arc<World>,
    players: WorldPlayers,
    data: Arc<GameData>,
    blocks: Arc<zerqon_blocks::Catalog>,
    ids: Arc<EntityIds>,
    live: Arc<Mutex<LiveMobs>>,
    serial: tokio::sync::Mutex<()>,
    /// Until the next try of a wandering trader, and its chance.
    caravan: Mutex<(u32, u32)>,
    explosions: Mutex<Vec<Burst>>,
    landings: Mutex<Vec<([i32; 3], f64)>>,
    tasks: Mutex<Tasks>,
}
type Observer = (Uuid, i32);
type Dispatch = Vec<(Uuid, i32, PacketBatch)>;
#[derive(Default)]
struct Visibility {
    view: Option<[f64; 3]>,
    ids: Vec<i32>,
}

struct LiveMobs {
    engine: EntityWorld,
    visible: HashMap<Observer, Visibility>,
    last_head: BTreeMap<i32, u8>,
    arrows: Vec<Arrow>,
    /// What arrows may hit in the next tick besides players and mobs.
    things: projectiles::Things,
    dirty: bool,
    /// Who fed an animal last.
    feeders: HashMap<i32, Uuid>,
    tasks: Tasks,
    shops: trading::Shops,
    nests: nests::Nests,
    /// Dragons that fell and still fade.
    fallen: HashSet<i32>,
    knots: leads::Knots,
}

mod dragons;
mod effects;
mod eggs;
mod husbandry;
mod leads;
mod look;
mod nests;
mod projectiles;
mod rewards;
pub(crate) mod spawns;
mod tending;
mod trading;
pub(crate) use eggs::EggTarget;
pub(crate) use projectiles::shells::{Burst, Tasks, Throw};
use projectiles::{Arrow, shells::Range};
pub(crate) use tending::Reply;
pub(crate) use trading::{ShopNews, Stalls, craft_number};

/// Tells what a hit did to a mob, if it did anything.
fn tell_hit(
    engine: &EntityWorld,
    old: &Mob,
    cause: &str,
    from: [f64; 3],
    mut tell: impl FnMut(Deed),
) {
    let now = engine.get(old.id);
    let left = now.map_or(0.0, |mob| mob.health);
    if !old.alive() || left >= old.health {
        return;
    }
    let shot = cause == "minecraft:arrow";
    let player = Being::player(from);
    let blow = Blow {
        cause: cause.to_owned(),
        direct: Some(if shot {
            Being {
                kind: cause.to_owned(),
                at: from,
                ..Being::default()
            }
        } else {
            player.clone()
        }),
        source: Some(player),
        dealt: old.health - left,
        taken: old.health - left,
        blocked: false,
    };
    let victim = Being::mob(now.unwrap_or(old));
    tell(Deed::Hurt {
        victim: victim.clone(),
        blow: blow.clone(),
    });
    // A dragon is beaten before it falls.
    let beaten = |mob: &Mob| {
        mob.kind == MobKind::EnderDragon
            && mob.extra.phase == zerqon_entities::dragon::Phase::Dying as u8
    };
    if !now.is_some_and(|mob| mob.alive() && beaten(mob) == beaten(old)) {
        tell(Deed::Killed { victim, blow });
    }
}

pub fn display_name(kind: MobKind) -> &'static str {
    kind.title()
}

fn voice_name(mob: &Mob, event: &str) -> String {
    let small = mob.kind.sized() && mob.extra.size <= 1;
    let name = match (mob.kind, mob.is_baby()) {
        (MobKind::Chicken, true) => "baby_chicken",
        (MobKind::Pig, true) => "baby_pig",
        (MobKind::Cat, true) => "baby_cat",
        (MobKind::Wolf, true) => "baby_wolf",
        (MobKind::Horse, true) => "baby_horse",
        (MobKind::HappyGhast, true) => "ghastling",
        (MobKind::SulfurCube, true) => "small_sulfur_cube",
        (MobKind::CaveSpider, _) => "spider",
        (MobKind::Mooshroom, _) => "cow",
        (MobKind::TraderLlama, _) => "llama",
        (MobKind::Pufferfish, _) => "puffer_fish",
        (MobKind::Giant, _) => "hostile",
        _ => &mob.kind.identifier()["minecraft:".len()..],
    };
    let event = match (mob.kind, event) {
        (MobKind::Allay, "ambient") => "ambient_without_item",
        (MobKind::Axolotl, "ambient") => "idle_air",
        (MobKind::Turtle, "ambient") => "ambient_land",
        (MobKind::Breeze, "ambient") => "idle_ground",
        (MobKind::Goat, _) if mob.extra.variant != 0 && event != "step" => {
            return format!("minecraft:entity.goat.screaming.{event}");
        }
        (MobKind::Creaking, "hurt") => "sway",
        (MobKind::Shulker, "hurt") if !mob.aggressive => "hurt_closed",
        (MobKind::Slime | MobKind::MagmaCube, "hurt" | "death" | "squish") if small => {
            return format!("minecraft:entity.{name}.{event}_small");
        }
        _ => event,
    };
    format!("minecraft:entity.{name}.{event}")
}

fn voice_pitch(mob: &Mob) -> f32 {
    (noise() - noise()) * 0.2 + if mob.is_baby() { 1.5 } else { 1.0 }
}

/// A mob as Bukkit plugins read it.
pub(crate) fn plugin_entity(mob: &Mob) -> serde_json::Value {
    let [width, height] = mob.dimensions();
    let mut view = serde_json::json!({
        "uuid": mob.uuid, "id": mob.id, "type": mob.kind.identifier(),
        "x": mob.position[0], "y": mob.position[1], "z": mob.position[2],
        "motion_x": mob.velocity[0], "motion_y": mob.velocity[1], "motion_z": mob.velocity[2],
        "yaw": mob.yaw, "pitch": mob.pitch, "on_ground": mob.on_ground,
        "health": mob.health, "max_health": mob.maximum_health(),
        "width": width, "height": height, "age": mob.age, "fire": mob.fire_ticks,
        "fall_distance": mob.fall_distance, "aggressive": mob.aggressive,
        "sheared": mob.sheared,
    });
    let extra = &mob.extra;
    for (key, value) in [
        ("tamed", extra.tame),
        ("sitting", extra.sitting),
        ("saddled", extra.saddled),
        ("persistent", extra.persistent),
        ("silent", extra.silent),
        ("no_ai", extra.still),
    ] {
        if value {
            view[key] = true.into();
        }
    }
    if let Some(owner) = extra.owner {
        view["owner"] = owner.to_string().into();
    }
    if let Some(name) = &extra.name {
        view["custom_name"] = serde_json::from_str(name).unwrap_or_else(|_| name.as_str().into());
    }
    if mob.kind.sized() {
        view["size"] = extra.size.into();
    }
    if let Some(trade) = &extra.trade {
        view["villager"] = serde_json::json!([trade.home, trade.craft, trade.level]);
    }
    if mob.kind == MobKind::Sheep {
        view["color"] = dye_name(mob.coat).into();
    }
    view
}

/// Dye colors in the order of their identifiers.
const DYES: [&str; 16] = [
    "white",
    "orange",
    "magenta",
    "light_blue",
    "yellow",
    "lime",
    "pink",
    "gray",
    "light_gray",
    "cyan",
    "purple",
    "blue",
    "brown",
    "green",
    "red",
    "black",
];

fn dye_name(id: u8) -> &'static str {
    DYES[usize::from(id & 15)]
}

pub(crate) fn dye_id(name: &str) -> Option<u8> {
    DYES.iter().position(|dye| *dye == name).map(|id| id as u8)
}

fn voice_volume(mob: &Mob) -> f32 {
    if mob.kind == MobKind::EnderDragon {
        return 5.0;
    }
    if mob.kind == MobKind::SulfurCube {
        if mob.is_baby() { 0.4 } else { 0.8 }
    } else {
        1.0
    }
}

fn mob_sound(mob: &Mob, name: &str, volume: f32, pitch: f32) -> Option<Vec<u8>> {
    entity_packets::sound_entity(
        name,
        if mob.kind.hostile() { 5 } else { 6 },
        mob.id,
        volume,
        pitch,
        Uuid::new_v4().as_u128() as i64,
    )
}

fn sound_name(mob: &Mob, sound: MobSound) -> Option<String> {
    let kind = mob.kind;
    match sound {
        MobSound::Ambient if kind.has_ambient_sound() => Some(voice_name(mob, "ambient")),
        MobSound::Step if !kind.has_step_sound() => None,
        MobSound::Step => match kind {
            MobKind::ZombifiedPiglin => Some("minecraft:entity.zombie.step".into()),
            _ => Some(voice_name(mob, "step")),
        },
        MobSound::Primed => Some("minecraft:entity.creeper.primed".into()),
        MobSound::Jump => Some(voice_name(mob, "jump")),
        MobSound::Squish => Some(voice_name(mob, "squish")),
        MobSound::Shoot => Some("minecraft:entity.skeleton.shoot".into()),
        MobSound::Teleport => Some("minecraft:entity.enderman.teleport".into()),
        MobSound::Stare => Some("minecraft:entity.enderman.stare".into()),
        MobSound::Angry => match kind {
            MobKind::ZombifiedPiglin => Some("minecraft:entity.zombified_piglin.angry".into()),
            MobKind::Enderman => Some("minecraft:entity.enderman.scream".into()),
            MobKind::Wolf => Some("minecraft:entity.wolf.growl".into()),
            MobKind::Llama | MobKind::TraderLlama => Some("minecraft:entity.llama.angry".into()),
            _ => None,
        },
        _ => None,
    }
}

/// What is heard when a mob shoots.
fn shot_sound(kind: MobKind, shot: Shot) -> Option<&'static str> {
    Some(match shot {
        Shot::Arrow => "minecraft:item.crossbow.shoot",
        Shot::Trident => "minecraft:entity.drowned.shoot",
        Shot::SmallFireball => "minecraft:entity.blaze.shoot",
        Shot::LargeFireball => "minecraft:entity.ghast.shoot",
        Shot::DragonFireball => "minecraft:entity.ender_dragon.shoot",
        Shot::Skull => "minecraft:entity.wither.shoot",
        Shot::Snowball => "minecraft:entity.snow_golem.shoot",
        Shot::Potion => "minecraft:entity.witch.throw",
        Shot::Spit => "minecraft:entity.llama.spit",
        Shot::Bullet => "minecraft:entity.shulker.shoot",
        Shot::WindCharge => "minecraft:entity.breeze.shoot",
        Shot::Fangs if kind == MobKind::Evoker => "minecraft:entity.evoker.cast_spell",
        Shot::Boom => "minecraft:entity.warden.sonic_boom",
        Shot::Beam | Shot::Fangs => return None,
    })
}

fn damage_type(cause: DamageCause) -> (&'static str, Option<i32>) {
    match cause {
        DamageCause::Generic => ("minecraft:generic", None),
        DamageCause::Player(id) => ("minecraft:player_attack", Some(id)),
        DamageCause::Mob => ("minecraft:mob_attack", None),
        DamageCause::Fall => ("minecraft:fall", None),
        DamageCause::Fire => ("minecraft:on_fire", None),
        DamageCause::Explosion => ("minecraft:explosion", None),
        DamageCause::Arrow => ("minecraft:arrow", None),
        DamageCause::Drown => ("minecraft:drown", None),
        DamageCause::Magic => ("minecraft:magic", None),
        DamageCause::Wither => ("minecraft:wither", None),
        DamageCause::Lava => ("minecraft:lava", None),
    }
}

fn noise() -> f32 {
    (Uuid::new_v4().as_u128() as u32) as f32 / u32::MAX as f32
}

impl Mobs {
    pub(crate) fn active_count(&self) -> Option<usize> {
        self.live.try_lock().ok().map(|live| live.engine.len())
    }

    pub(crate) fn plugin_view(&self) -> Result<Vec<serde_json::Value>> {
        let live = self.live.lock().map_err(|_| "mob state lock poisoned")?;
        Ok(live.engine.entities().map(plugin_entity).collect())
    }

    /// Whether anything flies that could hit something.
    pub(crate) fn shooting(&self) -> Result<bool> {
        let live = self.live.lock().map_err(|_| "mob state lock poisoned")?;
        Ok(live.arrows.iter().any(Arrow::flies))
    }

    pub(crate) fn show_things(&self, things: projectiles::Things) -> Result<()> {
        let mut live = self.live.lock().map_err(|_| "mob state lock poisoned")?;
        live.things = things;
        Ok(())
    }

    /// What the mobs did in this tick and the server still has to carry out.
    pub(crate) fn take_tasks(&self) -> Result<Tasks> {
        let mut tasks = self.tasks.lock().map_err(|_| "mob task lock poisoned")?;
        Ok(std::mem::take(&mut *tasks))
    }

    pub(crate) fn take_explosions(&self) -> Result<Vec<Burst>> {
        Ok(std::mem::take(
            &mut *self
                .explosions
                .lock()
                .map_err(|_| "mob explosion lock poisoned")?,
        ))
    }
    pub(crate) fn world(&self) -> &Arc<World> {
        &self.world
    }
    /// Where something heavy came down, and from how high.
    pub(crate) fn take_landings(&self) -> Result<Vec<([i32; 3], f64)>> {
        let mut landings = self.landings.lock().map_err(|_| "mob lock poisoned")?;
        Ok(std::mem::take(&mut *landings))
    }
    pub(crate) fn unsafe_bed(&self, bed: [i32; 3]) -> Result<bool> {
        let live = self.live.lock().map_err(|_| "mob state lock poisoned")?;
        Ok(live.engine.entities().any(|mob| {
            mob.kind.hostile()
                && mob.health > 0.0
                && (0..3).all(|axis| {
                    (mob.position[axis] - f64::from(bed[axis]) - 0.5).abs()
                        <= if axis == 1 { 5.0 } else { 8.0 }
                })
        }))
    }
    /// Experience for the mobs that players killed or bred.
    pub(crate) fn take_rewards(&self) -> Result<Vec<([f64; 3], u32)>> {
        let mut live = self.live.lock().map_err(|_| "mob state lock poisoned")?;
        let rewards = live.engine.take_rewards();
        let rules = self.players.rules();
        Ok(if rules.enabled(crate::runtime::rules::Rule::MobDrops) {
            rewards
        } else {
            Vec::new()
        })
    }
    pub(crate) async fn deliver_loot(
        &self,
        drops: &Arc<crate::item_drops::ItemDrops>,
        recipes: Arc<crate::crafting_data::CraftingData>,
    ) -> Result<()> {
        if self
            .live
            .lock()
            .map_err(|_| "mob state lock poisoned")?
            .engine
            .pending_loot()
            .is_empty()
        {
            return Ok(());
        }
        let mut items = drops.reserve().await?;
        let gameplay = Arc::clone(&self.gameplay).write_owned().await;
        let live = Arc::clone(&self.live);
        let path = self.config.path.clone();
        let capacity = self.config.capacity;
        let wanted = self
            .players
            .rules()
            .enabled(crate::runtime::rules::Rule::MobDrops);
        self.world
            .execute(move || {
                let _gameplay = gameplay;
                let mut live = live.lock().map_err(|_| "mob state lock poisoned")?;
                let mut delivered = Vec::new();
                for (&id, drop) in live.engine.pending_loot().iter().take(16) {
                    // Shorn wool is not a drop of a dead mob.
                    let wanted = wanted || drop.death.is_none();
                    if wanted && !items.deliver_animal(id, *drop, &recipes.cooking)? {
                        break;
                    }
                    delivered.push(id);
                }
                if !delivered.is_empty() {
                    let before = live.engine.snapshot();
                    for id in delivered {
                        live.engine.confirm_loot(id);
                    }
                    persist_mutation(&mut live, &path, before, capacity)?;
                }
                Ok(())
            })
            .await
    }
    pub(crate) fn blast_targets(&self, center: [f64; 3], reach: f64) -> Result<Vec<(i32, Uuid)>> {
        let live = self.live.lock().map_err(|_| "mob state lock poisoned")?;
        Ok(live
            .engine
            .entities()
            .filter(|mob| {
                // The wings of a dragon reach far.
                let reach = if mob.kind == MobKind::EnderDragon {
                    reach + 12.0
                } else {
                    reach
                };
                mob.health > 0.0 && crate::blast_damage::within_blast(center, mob.position, reach)
            })
            .map(|mob| (mob.id, mob.uuid))
            .collect())
    }

    pub(crate) async fn apply_blast(
        &self,
        center: [f64; 3],
        view: Arc<crate::blast_damage::BlastView>,
        targets: Vec<(i32, Uuid)>,
    ) -> Result<()> {
        if targets.is_empty() {
            return Ok(());
        }
        let _serial = self.serial.lock().await;
        let gameplay = Arc::clone(&self.gameplay).read_owned().await;
        let observers = self.players.snapshots()?;
        let live = Arc::clone(&self.live);
        let data = Arc::clone(&self.data);
        let path = self.config.path.clone();
        let capacity = self.config.capacity;
        let radius = self.config.visibility_radius;
        let batches = self
            .world
            .execute(move || {
                let _gameplay = gameplay;
                let mut live = live.lock().map_err(|_| "mob state lock poisoned")?;
                let mut effects = Vec::new();
                for (id, uuid) in targets {
                    let Some(mob) = live
                        .engine
                        .get(id)
                        .filter(|mob| mob.uuid == uuid && mob.health > 0.0)
                    else {
                        continue;
                    };
                    if let Some(parts) = live.engine.parts(id) {
                        // It feels a blast where that hurts most.
                        let effects_on = parts.into_iter().filter_map(|(part, at, size)| {
                            Some((part, view.effect(center, at, size, size[1] * 0.85)?))
                        });
                        let worst = effects_on.max_by(|a, b| a.1.damage.total_cmp(&b.1.damage));
                        effects.extend(worst.map(|(part, effect)| (id, part, effect)));
                        continue;
                    }
                    let dimensions = mob.dimensions();
                    if let Some(effect) =
                        view.effect(center, mob.position, dimensions, dimensions[1] * 0.85)
                    {
                        effects.push((id, id, effect));
                    }
                }
                if effects.is_empty() {
                    return Ok(Vec::new());
                }
                let before = live.engine.snapshot();
                let mut changes = Vec::new();
                for (id, part, effect) in effects {
                    live.engine.aim_at(id, part);
                    let result = live
                        .engine
                        .damage_with_impulse(id, effect.damage, effect.impulse);
                    match result {
                        Ok(delta) => changes.extend(delta),
                        Err(error) => {
                            live.engine = EntityWorld::restore(before, capacity)?;
                            return Err(error.into());
                        }
                    }
                }
                persist_mutation(&mut live, &path, before, capacity)?;
                live.batches(&observers, &changes, &data, radius)
            })
            .await?;
        self.players.dispatch_batches(batches)?;
        Ok(())
    }

    pub(crate) fn living_bounds(&self) -> Result<Vec<zerqon_blocks::Aabb>> {
        let live = self.live.lock().map_err(|_| "mob state lock poisoned")?;
        Ok(live
            .engine
            .entities()
            .filter(|mob| mob.health > 0.0)
            .map(|mob| zerqon_entities::scaled_bounds(mob.position, mob.kind, mob.scale()))
            .collect())
    }

    /// Every living mob, as vehicles meet it.
    pub(crate) fn presences(&self) -> Result<Vec<crate::item_drops::Presence>> {
        let live = self.live.lock().map_err(|_| "mob state lock poisoned")?;
        Ok(live
            .engine
            .entities()
            .filter(|mob| mob.health > 0.0)
            .map(|mob| crate::item_drops::Presence {
                id: mob.id,
                uuid: mob.uuid,
                kind: mob.kind,
                position: mob.position,
                bounds: zerqon_entities::scaled_bounds(mob.position, mob.kind, mob.scale()),
                yaw: mob.yaw,
                animal: mob.kind.category() == zerqon_entities::Category::Creature,
            })
            .collect())
    }

    /// Mobs in vehicles stay in their seats.
    pub(crate) fn set_seats(
        &self,
        seats: &std::collections::BTreeMap<i32, [f64; 3]>,
    ) -> Result<()> {
        let mut live = self.live.lock().map_err(|_| "mob state lock poisoned")?;
        live.engine.set_seats(seats.clone());
        Ok(())
    }

    pub fn blockers_near(&self, position: [f64; 3]) -> Result<Vec<zerqon_blocks::Aabb>> {
        let live = self.live.lock().map_err(|_| "mob state lock poisoned")?;
        let mut blockers = Vec::new();
        for mob in live.engine.entities().filter(|mob| mob.health > 0.0) {
            let bounds = zerqon_entities::scaled_bounds(mob.position, mob.kind, mob.scale());
            if (0..3).all(|axis| {
                bounds.max[axis] >= position[axis] - 3.0 && bounds.min[axis] <= position[axis] + 4.0
            }) {
                if blockers.len() == 1024 {
                    return Err("too many nearby entities for block interaction".into());
                }
                blockers.push(bounds);
            }
        }
        Ok(blockers)
    }
    pub async fn open(
        config: MobConfig,
        world: Arc<World>,
        players: WorldPlayers,
        data: Arc<GameData>,
        blocks: Arc<zerqon_blocks::Catalog>,
        ids: Arc<EntityIds>,
        gameplay: Arc<tokio::sync::RwLock<()>>,
    ) -> Result<Arc<Self>> {
        for kind in MobKind::ALL {
            data.entity_type(kind.identifier())
                .ok_or("missing mob entity type in prepared data")?;
        }
        let path = config.path.clone();
        let capacity = config.capacity;
        let engine = world
            .execute(move || {
                Ok(mob_store::load(&path, capacity)?.unwrap_or(EntityWorld::new(0, capacity)?))
            })
            .await?;
        let mut engine = engine;
        engine.set_spawn_rules(match world.dimension {
            Dimension::Nether => zerqon_entities::SpawnRules::Nether,
            Dimension::End => zerqon_entities::SpawnRules::End,
            _ => zerqon_entities::SpawnRules::Overworld,
        });
        // The parts of a dragon have the next numbers.
        let last = |mob: &Mob| mob.id + room(mob.kind) - 1;
        if let Some(id) = engine.entities().map(last).max() {
            ids.advance_past(id)?;
        }
        Ok(Arc::new(Self {
            config,
            gameplay,
            world,
            players,
            data,
            blocks,
            ids,
            live: Arc::new(Mutex::new(LiveMobs {
                engine,
                visible: HashMap::new(),
                last_head: BTreeMap::new(),
                arrows: Vec::new(),
                things: Vec::new(),
                dirty: false,
                feeders: HashMap::new(),
                shops: Default::default(),
                nests: Default::default(),
                tasks: Tasks::default(),
                fallen: Default::default(),
                knots: Default::default(),
            })),
            serial: tokio::sync::Mutex::new(()),
            explosions: Mutex::new(Vec::new()),
            landings: Mutex::default(),
            tasks: Mutex::default(),
            caravan: Mutex::new((24_000, 25)),
        }))
    }

    #[cfg(test)]
    pub async fn tick(&self, tick: u64) -> Result<()> {
        self.tick_with_inventory(tick, None).await
    }

    pub async fn tick_with_inventory(
        &self,
        tick: u64,
        inventories: Option<&crate::player_inventory::InventoryService>,
    ) -> Result<()> {
        let _serial = self.serial.lock().await;
        let gameplay = Arc::clone(&self.gameplay).read_owned().await;
        let observers = self.players.snapshots()?;
        let forced = self.world.forced();
        if observers.is_empty() && forced.is_empty() {
            {
                let mut live = self.live.lock().map_err(|_| "mob state lock poisoned")?;
                live.visible.clear();
                live.arrows.clear();
            }
            return self.flush_locked().await;
        }
        let natural = self.config.natural_spawning
            && !observers.is_empty()
            && tick.is_multiple_of(4)
            && self
                .players
                .rules()
                .enabled(crate::runtime::rules::Rule::SpawnMobs);
        let no_work = {
            let live = self.live.lock().map_err(|_| "mob state lock poisoned")?;
            live.engine.is_empty()
                && live.arrows.is_empty()
                && !live.dirty
                && live.knots.is_empty()
                && live.visible.values().all(|visible| visible.ids.is_empty())
        };
        let nests = self.nests(tick, &observers)?;
        if no_work && !natural && nests.is_empty() && !self.world.has_newborn() {
            return Ok(());
        }
        // The player registry and LiveMobs locks are both released before
        // consulting the inventory's atomic tick views.
        let food = match inventories {
            Some(inventories) => inventories.food_targets(&observers)?,
            None => Vec::new(),
        };
        let live = Arc::clone(&self.live);
        let data = Arc::clone(&self.data);
        let blocks = Arc::clone(&self.blocks);
        let world = Arc::clone(&self.world);
        let ids = Arc::clone(&self.ids);
        let radius = self.config.visibility_radius;
        let path = self.config.path.clone();
        let capacity = self.config.capacity;
        let targets = self.players.combat_targets()?;
        let players = self.players.clone();
        let (batches, save_error, explosions, grazing, landings, tasks, broods) = self
            .world
            .execute(move || {
                let _gameplay = gameplay;
                let overworld = world.dimension == Dimension::Overworld;
                let (night, sunlight) = if overworld {
                    world.mob_daylight()?
                } else {
                    (true, false)
                };
                let mut chunks = world.chunk_index()?;
                if observers.is_empty() {
                    // Others may still be in memory, but nobody is there.
                    let kept = chunks
                        .iter()
                        .filter(|(column, _)| forced.contains(column))
                        .map(|(column, chunk)| (*column, Arc::clone(chunk)));
                    chunks = Arc::new(kept.collect());
                }
                let view = ChunkView {
                    chunks,
                    blocks,
                    daytime: !night,
                };
                let mut live = live.lock().map_err(|_| "mob state lock poisoned")?;
                live.engine
                    .set_peaceful(players.difficulty() == crate::config::Difficulty::Peaceful);
                live.engine.set_monsters(
                    players
                        .rules()
                        .enabled(crate::runtime::rules::Rule::SpawnMonsters),
                );
                live.engine
                    .set_hard(players.difficulty() == crate::config::Difficulty::Hard);
                live.update_gazes(&observers, &targets);
                live.engine.set_people(
                    observers
                        .iter()
                        .map(|player| Person {
                            uuid: player.uuid,
                            id: player.id,
                            position: player.position.xyz,
                            present: !player.spectator
                                && targets.iter().any(|target| target.id == player.id),
                        })
                        .collect(),
                );
                let mut changes = live.engine.tick_with_food(&view, &targets, &food);
                if tick.is_multiple_of(20) {
                    let zombies: Vec<_> = live
                        .engine
                        .entities()
                        .filter(|mob| {
                            mob.kind.burns_in_daylight()
                                || mob.kind == MobKind::Enderman
                                || mob.fire_ticks != 0
                        })
                        .map(|mob| (mob.id, mob.position, mob.kind.eye_height() * mob.scale()))
                        .collect();
                    for (id, pos, eye_height) in zombies {
                        let [x, y, z] = pos.map(|v| v.floor() as i32);
                        if !view.loaded_at(x, z)
                            || !targets.iter().any(|p| {
                                (p.position[0] - pos[0]).abs() <= radius
                                    && (p.position[2] - pos[2]).abs() <= radius
                            })
                        {
                            continue;
                        }
                        let open = overworld
                            && view.direct_sky(x, (pos[1] + eye_height).floor() as i32, z);
                        let wet = view.water_at(x, y, z)
                            || view.water_at(x, y + 1, z)
                            || (open && world.rain_at(x, y, z)?);
                        changes.extend(live.engine.zombie_sunlight(id, open && sunlight, wet)?);
                    }
                }
                let mut struck = Vec::new();
                for change in &changes {
                    if let EntityChange::AttackPlayer {
                        attacker,
                        player,
                        damage,
                    } = change
                        && let Some(mob) = live.engine.get(*attacker)
                    {
                        let source = (*attacker, display_name(mob.kind), false);
                        players.mob_attack_with_effect(
                            *player,
                            mob.position,
                            *damage,
                            source,
                            Some(mob.kind),
                        )?;
                        struck.push((*player, *attacker));
                    }
                }
                // Pets defend their owner.
                for (player, attacker) in struck {
                    if let Some(owner) = observers.iter().find(|viewer| viewer.id == player) {
                        live.engine.rally(owner.uuid, attacker);
                    }
                }
                for change in &changes {
                    if let EntityChange::ShootArrow {
                        shooter,
                        origin,
                        velocity,
                    } = change
                    {
                        let kind = live
                            .engine
                            .get(*shooter)
                            .map_or(MobKind::Skeleton, |mob| mob.kind);
                        if live.arrows.len() < projectiles::MAX_ARROWS {
                            live.arrows.push(Arrow::mob(
                                ids.next()?,
                                *shooter,
                                kind,
                                *origin,
                                *velocity,
                            ));
                        }
                    }
                }
                live.fire(
                    &Range {
                        view: &view,
                        players: &players,
                        targets: &targets,
                        ids: &ids,
                    },
                    &mut changes,
                )?;
                for change in &changes {
                    match change {
                        EntityChange::Breath { at, .. } => live.tasks.breaths.push((*at, false)),
                        EntityChange::Rammed { blocks, .. } => live.tasks.rammed.extend(blocks),
                        EntityChange::Died { id } => {
                            let dragon = live.engine.get(*id);
                            let dragon = dragon.filter(|mob| mob.kind == MobKind::EnderDragon);
                            let place = dragon.map(|dragon| dragon.position);
                            live.tasks.fallen.extend(place);
                        }
                        EntityChange::Shove { player, push } => players.shove(*player, *push)?,
                        _ => {}
                    }
                }
                let before_arrows = changes.len();
                let arrow_packets =
                    live.tick_arrows(&view, &observers, &data, radius, &players, &mut changes)?;
                let arrow_damage = changes.len() != before_arrows;
                for change in &changes {
                    if let EntityChange::PhysicsBlocked { id, reason } = change {
                        tracing::debug!(id,%reason,"Mob physics paused");
                    }
                }
                // Births and changes of shape need new identities.
                for wanted in live.engine.take_wanted() {
                    let id = ids.next()?;
                    let healed = wanted
                        .replaces
                        .and_then(|old| live.engine.get(old))
                        .filter(|old| {
                            old.kind == MobKind::ZombieVillager && wanted.kind == MobKind::Villager
                        })
                        .map(Being::mob);
                    let healer = wanted.extra.trade.as_ref().and_then(|trade| {
                        let best = trade.gossip.iter().max_by_key(|(_, value)| *value)?;
                        (best.1 > 100).then_some(best.0)
                    });
                    let mut born = live.engine.fulfil(id, Uuid::new_v4(), wanted)?;
                    if let Some(change @ EntityChange::Spawned(_)) = born.last_mut() {
                        live.settle_in(change, &world, &data);
                    }
                    if let (Some(zombie), Some(healer)) = (healed, healer)
                        && let Some(villager) = live.engine.get(id).map(Being::mob)
                    {
                        players.tell(healer, Deed::Cured { zombie, villager });
                    }
                    changes.extend(born);
                }
                let gifts = live.engine.take_gifts();
                live.tasks.gifts.extend(gifts);
                let pairs = live.engine.breeding_pairs();
                if !pairs.is_empty() {
                    let before = live.engine.snapshot();
                    let mut births = Vec::new();
                    for (first, second) in pairs {
                        if let Some(child) =
                            live.engine
                                .breed(first, second, ids.next()?, Uuid::new_v4(), &view)?
                        {
                            let feeders = [first, second].map(|id| live.feeders.remove(&id));
                            if let Some(feeder) = feeders.into_iter().flatten().next()
                                && let Some(parent) = live.engine.get(first)
                            {
                                let child = Being {
                                    baby: true,
                                    ..Being::mob(parent)
                                };
                                players.tell(feeder, Deed::Bred { child });
                            }
                            births.push(child);
                        }
                    }
                    if !births.is_empty() {
                        persist_mutation(&mut live, &path, before, capacity)?;
                        changes.extend(births);
                    }
                }
                if live.engine.len() < capacity {
                    let mut later = Vec::new();
                    for newborn in world.take_newborn(16)? {
                        let [x, _, z] = newborn.at.map(|axis| axis.floor() as i32);
                        if live.engine.len() >= capacity || !view.loaded_at(x, z) {
                            later.push(newborn);
                            continue;
                        }
                        let id = ids.next()?;
                        let habitat = husbandry::habitat(&world, &data, x, z);
                        if let Some(mut change) = live.house(id, newborn, &view, habitat)? {
                            live.settle_in(&mut change, &world, &data);
                            live.engage(&mut change, newborn);
                            changes.push(change);
                        }
                    }
                    world.keep_newborn(crate::structures::Arrivals {
                        mobs: later,
                        ..Default::default()
                    })?;
                }
                // Animals of new land leave some room for all others.
                if natural && !observers.is_empty() && live.engine.len() < capacity.div_ceil(4) * 3
                {
                    for (cx, cz) in world.take_new_chunks(8)? {
                        let (x, z) = (cx * 16 + 8, cz * 16 + 8);
                        let Some(biome) = data.biome_name(world.biome_at(x, z)) else {
                            continue;
                        };
                        let Some(table) = spawns::of(biome).filter(|_| view.loaded_at(x, z)) else {
                            continue;
                        };
                        let mut herd = live.engine.populate(
                            &view,
                            (cx, cz),
                            table,
                            spawns::herds(biome),
                            husbandry::habitat(&world, &data, x, z),
                            || Some((ids.next().ok()?, Uuid::new_v4())),
                        )?;
                        for change in &mut herd {
                            live.settle_in(change, &world, &data);
                        }
                        changes.extend(herd);
                    }
                }
                let mut broods = Vec::new();
                if !nests.is_empty() {
                    let habitat = |x, z| husbandry::habitat(&world, &data, x, z);
                    let identity = || Some((ids.next().ok()?, Uuid::new_v4()));
                    let (mut born, done) = live.hatch(nests, &view, capacity, habitat, identity)?;
                    for change in &mut born {
                        live.settle_in(change, &world, &data);
                    }
                    changes.extend(born);
                    broods = done;
                }
                if natural && live.engine.len() < capacity {
                    let habitat = |x, z| husbandry::habitat(&world, &data, x, z);
                    let table = |category, x, y, z| {
                        let building = view.building(&world, [x, y, z]);
                        let own = building.and_then(|name| spawns::inside(name, category));
                        own.or_else(|| spawns::of(data.biome_name(world.biome_in([x, y, z]))?))
                    };
                    let identity = || Some((ids.next().ok()?, Uuid::new_v4()));
                    let mut born = live.engine.spawn_naturally(
                        &view,
                        &targets,
                        tick.is_multiple_of(400),
                        table,
                        habitat,
                        identity,
                    )?;
                    for change in &mut born {
                        live.settle_in(change, &world, &data);
                    }
                    changes.extend(born);
                }
                let mut explosions: Vec<_> = changes
                    .iter()
                    .filter_map(|change| match change {
                        EntityChange::Exploded { position, mob, .. } => Some(Burst {
                            at: *position,
                            power: 3.0,
                            fire: false,
                            source: plugin_entity(mob),
                        }),
                        _ => None,
                    })
                    .collect();
                let mut tasks = std::mem::take(&mut live.tasks);
                explosions.append(&mut tasks.bursts);
                live.dirty = true;
                let save_error =
                    if arrow_damage || !explosions.is_empty() || tick.is_multiple_of(100) {
                        match mob_store::save(&path, &live.engine.snapshot()) {
                            Ok(()) => {
                                live.dirty = false;
                                None
                            }
                            Err(error) => Some(error),
                        }
                    } else {
                        None
                    };
                let around = (&*data, &*ids, radius);
                let mut batches = live.tend_knots(&observers, &view, around, &mut changes)?;
                batches.extend(live.batches(&observers, &changes, &data, radius)?);
                batches.extend(arrow_packets);
                let grazing = husbandry::grass_edits(&view, &live.engine, &changes);
                let landings: Vec<_> = changes
                    .iter()
                    .filter_map(|change| match change {
                        EntityChange::Landed { at, height } => Some((*at, *height)),
                        _ => None,
                    })
                    .collect();
                Ok((
                    batches, save_error, explosions, grazing, landings, tasks, broods,
                ))
            })
            .await?;
        self.players.dispatch_batches(batches)?;
        self.show_broods(broods)?;
        {
            let mut known = self.tasks.lock().map_err(|_| "mob task lock poisoned")?;
            known.throws.extend(tasks.throws);
            known.struck.extend(tasks.struck);
            known.sparks.extend(tasks.sparks);
            known.gifts.extend(tasks.gifts);
            known.breaths.extend(tasks.breaths);
            known.rammed.extend(tasks.rammed);
            known.fallen.extend(tasks.fallen);
            known.touched.extend(tasks.touched);
            known.leads.extend(tasks.leads);
        }
        if !landings.is_empty() {
            let mut known = self.landings.lock().map_err(|_| "mob lock poisoned")?;
            known.extend(landings);
        }
        if !explosions.is_empty() {
            self.explosions
                .lock()
                .map_err(|_| "mob explosion lock poisoned")?
                .extend(explosions);
        }
        if let Some(error) = save_error {
            return Err(error.into());
        }
        self.graze(grazing).await?;
        self.collect_arrows().await
    }

    pub async fn synchronize(&self, uuid: Uuid, id: i32) -> Result<()> {
        let _serial = self.serial.lock().await;
        let Some(observer) = self
            .players
            .snapshot_of(uuid)?
            .filter(|player| player.id == id && player.dimension == self.world.dimension)
        else {
            return Ok(());
        };
        let radius = self.config.visibility_radius;
        {
            let live = self.live.lock().map_err(|_| "mob state lock poisoned")?;
            if live.engine.is_empty() && !live.visible.contains_key(&(uuid, id)) {
                return Ok(());
            }
        }
        let live = Arc::clone(&self.live);
        let data = Arc::clone(&self.data);
        let batch = self
            .world
            .execute(move || {
                live.lock()
                    .map_err(|_| "mob state lock poisoned")?
                    .synchronize_viewer(&observer, &data, radius)
            })
            .await?;
        if !batch.is_empty() {
            self.players.dispatch_batches(vec![(uuid, id, batch)])?;
        }
        Ok(())
    }

    pub async fn summon(&self, kind: MobKind, position: [f64; 3]) -> Result<i32> {
        self.spawn_mob(kind, position, false).await
    }

    pub(crate) async fn hatch_chicken(&self, position: [f64; 3]) -> Result<i32> {
        self.spawn_mob(MobKind::Chicken, position, true).await
    }

    async fn spawn_mob(&self, kind: MobKind, position: [f64; 3], chick: bool) -> Result<i32> {
        if position.iter().any(|value| !value.is_finite())
            || position[0].abs() > 29_999_984.0
            || position[2].abs() > 29_999_984.0
            || !(-64.0..=318.0).contains(&position[1])
        {
            return Err("invalid summon coordinates".into());
        }
        let _serial = self.serial.lock().await;
        let gameplay = Arc::clone(&self.gameplay).read_owned().await;
        let habitat = husbandry::habitat(
            &self.world,
            &self.data,
            position[0].floor() as i32,
            position[2].floor() as i32,
        );
        let cx = (position[0].floor() as i32).div_euclid(16);
        let cz = (position[2].floor() as i32).div_euclid(16);
        let mut chunks = self.world.cached_chunks()?;
        for x in cx - 1..=cx + 1 {
            for z in cz - 1..=cz + 1 {
                match self.world.chunk(x, z).await {
                    Ok(chunk) => chunks.push(chunk),
                    Err(error) if World::missing_imported_chunk(error.as_ref()) => {}
                    Err(error) => return Err(error),
                }
            }
        }
        let observers = self.players.snapshots()?;
        let live = Arc::clone(&self.live);
        let data = Arc::clone(&self.data);
        let id = self.ids.next_of(room(kind))?;
        let blocks = Arc::clone(&self.blocks);
        let path = self.config.path.clone();
        let capacity = self.config.capacity;
        let radius = self.config.visibility_radius;
        let world = Arc::clone(&self.world);
        let batches = self
            .world
            .execute(move || {
                let _gameplay = gameplay;
                let view = ChunkView::new(chunks, blocks);
                let mut live = live.lock().map_err(|_| "mob state lock poisoned")?;
                let before = live.engine.snapshot();
                let mut change = if chick {
                    live.engine
                        .hatch_chicken(id, Uuid::new_v4(), position, &view)?
                } else {
                    live.engine
                        .spawn_in(id, Uuid::new_v4(), kind, position, &view, habitat)?
                };
                live.settle_in(&mut change, &world, &data);
                persist_mutation(&mut live, &path, before, capacity)?;
                live.batches(&observers, &[change], &data, radius)
            })
            .await?;
        self.players.dispatch_batches(batches)?;
        Ok(id)
    }

    /// The living mobs whose feet are where `there` says.
    pub(crate) fn standing(&self, there: impl Fn([f64; 3]) -> bool) -> Result<Vec<i32>> {
        let live = self.live.lock().map_err(|_| "mob state lock poisoned")?;
        Ok(live
            .engine
            .entities()
            .filter(|mob| mob.alive() && there(mob.position))
            .map(|mob| mob.id)
            .collect())
    }

    pub(crate) fn contains(&self, id: i32) -> bool {
        self.live
            .lock()
            .is_ok_and(|live| live.engine.get(id).is_some())
    }

    /// The kind of a living mob and what its loot table would be told now.
    pub(crate) fn death_of(&self, id: i32) -> Result<Option<(MobKind, zerqon_entities::Death)>> {
        let live = self.live.lock().map_err(|_| "mob state lock poisoned")?;
        Ok(live
            .engine
            .get(id)
            .filter(|mob| mob.health > 0.0)
            .map(|mob| {
                let death = zerqon_entities::Death {
                    burning: mob.fire_ticks > 0,
                    sheared: mob.sheared,
                    coat: mob.coat,
                    size: mob.extra.size,
                    ..Default::default()
                };
                (mob.kind, death)
            }))
    }

    pub(crate) fn place_of(&self, id: i32) -> Result<Option<crate::players::Position>> {
        let live = self.live.lock().map_err(|_| "mob state lock poisoned")?;
        Ok(live
            .engine
            .get(id)
            .filter(|mob| mob.health > 0.0)
            .map(|mob| crate::players::Position {
                xyz: mob.position,
                yaw: mob.yaw,
                pitch: mob.pitch,
                on_ground: mob.on_ground,
            }))
    }

    /// Applies a plugin's change to one mob and shows it to the players.
    pub(crate) async fn plugin_edit(&self, id: i32, edit: zerqon_entities::MobEdit) -> Result<()> {
        if self.edit_all(vec![id], edit).await? == 0 {
            return Err(zerqon_entities::EntityError::Missing.into());
        }
        Ok(())
    }

    /// Applies one change to several mobs. The answer is how many still exist.
    pub(crate) async fn edit_all(
        &self,
        ids: Vec<i32>,
        edit: zerqon_entities::MobEdit,
    ) -> Result<usize> {
        if ids.is_empty() {
            return Ok(0);
        }
        let _serial = self.serial.lock().await;
        let gameplay = Arc::clone(&self.gameplay).read_owned().await;
        let observers = self.players.snapshots()?;
        let live = Arc::clone(&self.live);
        let data = Arc::clone(&self.data);
        let path = self.config.path.clone();
        let capacity = self.config.capacity;
        let radius = self.config.visibility_radius;
        let (count, batches) = self
            .world
            .execute(move || {
                let _gameplay = gameplay;
                let mut live = live.lock().map_err(|_| "mob state lock poisoned")?;
                let before = live.engine.snapshot();
                let mut changes = Vec::new();
                let mut count = 0;
                for id in ids {
                    if live.engine.get(id).is_some() {
                        changes.extend(live.engine.edit(id, &edit)?);
                        count += 1;
                    }
                }
                persist_mutation(&mut live, &path, before, capacity)?;
                Ok((count, live.batches(&observers, &changes, &data, radius)?))
            })
            .await?;
        self.players.dispatch_batches(batches)?;
        Ok(count)
    }

    pub async fn attack(
        &self,
        uuid: Uuid,
        player_id: i32,
        target: i32,
        view: ChunkView,
        pvp: bool,
    ) -> Result<bool> {
        let _serial = self.serial.lock().await;
        let gameplay = Arc::clone(&self.gameplay).read_owned().await;
        let observers = self.players.snapshots()?;
        let attacker = observers
            .iter()
            .find(|player| player.uuid == uuid && player.id == player_id)
            .ok_or("attacker is no longer connected")?;
        let (attacker_position, name) = (attacker.position, attacker.name.clone());
        let attacker = attacker_position.xyz;
        let Some((_, eye, reach)) = self.players.combat_pose(uuid, player_id)? else {
            return Ok(false);
        };
        let players = self.players.clone();
        let live = Arc::clone(&self.live);
        let data = Arc::clone(&self.data);
        let path = self.config.path.clone();
        let capacity = self.config.capacity;
        let radius = self.config.visibility_radius;
        let batches = self
            .world
            .execute(move || {
                let _gameplay = gameplay;
                let mut live = live.lock().map_err(|_| "mob state lock poisoned")?;
                let observer = (uuid, player_id);
                let part = target;
                let target = live.engine.dragon_of(part).unwrap_or(part);
                if live.engine.get(target).is_none() {
                    let look = [attacker_position.yaw, attacker_position.pitch];
                    let by = (uuid, player_id, name.as_str());
                    // A large fireball is one block wide and high.
                    let returned = live.return_fireball(target, by, pvp, look, |at| {
                        crate::combat::can_reach(&view, reach, eye, at, 1.0, 1.0)
                    });
                    return Ok((returned.is_some(), returned.unwrap_or_default()));
                }
                if !live
                    .visible
                    .get(&observer)
                    .is_some_and(|visible| visible.ids.binary_search(&target).is_ok())
                    || live.engine.get(target).is_none_or(|mob| {
                        let parts = live.engine.parts(target);
                        let (at, [width, height]) = parts
                            .and_then(|parts| parts.into_iter().find(|(id, ..)| *id == part))
                            .map_or((mob.position, mob.dimensions()), |(_, at, size)| (at, size));
                        // Nobody hits the dragon itself, only one of its parts.
                        !mob.alive()
                            || mob.kind == MobKind::EnderDragon && part == target
                            || !crate::combat::can_reach(&view, reach, eye, at, width, height)
                    })
                {
                    return Ok((false, Vec::new()));
                }
                let kind = live.engine.get(target).map(|mob| mob.kind);
                let crate::combat::Strike {
                    strength,
                    critical,
                    amount,
                    weapon,
                    push,
                    yaw,
                    sweep,
                } = players.begin_mob_attack(uuid, player_id, kind, &view)?;
                if amount <= 0.0 {
                    return Ok((false, Vec::new()));
                }
                let before = live.engine.snapshot();
                let cause = DamageCause::Player(player_id);
                let hands = zerqon_entities::Weapon {
                    by_player: true,
                    looting: weapon.looting,
                    ..Default::default()
                };
                live.engine.set_weapon(zerqon_entities::Weapon {
                    fire: weapon.fire_aspect,
                    push,
                    yaw,
                    ..hands
                });
                live.engine.aim_at(target, part);
                let mut changes = live.engine.attacked(target, amount, attacker, cause)?;
                let sweep = sweep.filter(|_| !changes.is_empty());
                if let Some(amount) = sweep {
                    for id in live.engine.around(target, attacker) {
                        live.engine.set_weapon(hands);
                        changes.extend(live.engine.attacked(id, amount, attacker, cause)?);
                    }
                }
                if !changes.is_empty()
                    && let Some(victim) = before.entities.iter().find(|mob| mob.id == target)
                {
                    changes.extend(live.engine.blame(uuid, victim));
                }
                for old in &before.entities {
                    tell_hit(
                        &live.engine,
                        old,
                        "minecraft:player_attack",
                        attacker,
                        |deed| {
                            players.tell(uuid, deed);
                        },
                    );
                }
                persist_mutation(&mut live, &path, before, capacity)?;
                if changes.is_empty() {
                    return Ok((false, live.batches(&observers, &changes, &data, radius)?));
                }
                live.engine.rally(uuid, target);
                players.exhaust(uuid, player_id, 0.1)?;
                let sound = if sweep.is_some() {
                    "minecraft:entity.player.attack.sweep"
                } else if critical {
                    "minecraft:entity.player.attack.crit"
                } else if push > 0.0 && strength > 0.9 {
                    "minecraft:entity.player.attack.knockback"
                } else if strength > 0.9 {
                    "minecraft:entity.player.attack.strong"
                } else {
                    "minecraft:entity.player.attack.weak"
                };
                let mut extra: Vec<Bytes> = Vec::new();
                if let Some(packet) = entity_packets::sound_entity(
                    sound,
                    7,
                    player_id,
                    1.0,
                    1.0,
                    Uuid::new_v4().as_u128() as i64,
                ) {
                    extra.push(packet.into());
                }
                if sweep.is_some() {
                    extra.extend(crate::combat::sweep_particle(&data, attacker, yaw));
                }
                if critical {
                    let mut packet = vec![2];
                    zerqon_protocol::codec::put_varint(target, &mut packet);
                    packet.push(1);
                    extra.push(packet.into());
                }
                let mut batches = live.batches(&observers, &changes, &data, radius)?;
                if !extra.is_empty() {
                    for player in &observers {
                        if (player.position.xyz[0] - attacker[0]).abs() <= radius
                            && (player.position.xyz[2] - attacker[2]).abs() <= radius
                        {
                            batches.push((player.uuid, player.id, extra.clone().into()));
                        }
                    }
                }
                Ok((true, batches))
            })
            .await?;
        let (landed, batches) = batches;
        self.players.dispatch_batches(batches)?;
        Ok(landed)
    }

    pub async fn interact(
        &self,
        uuid: Uuid,
        player_id: i32,
        target: i32,
        hand: zerqon_inventory::Hand,
        inventory: &crate::player_inventory::InventoryHandle,
    ) -> Result<Reply> {
        let _serial = self.serial.lock().await;
        let stack = inventory.held_stack(hand)?;
        if self.knot(target)?.is_some() {
            let click = (hand, stack);
            return self
                .use_knot((uuid, player_id), target, click, inventory)
                .await;
        }
        let item = match &stack {
            Some(stack) => inventory.item_key(stack)?,
            None => "minecraft:air".to_owned(),
        };
        let gameplay = Arc::clone(&self.gameplay).read_owned().await;
        let Some((_, eye, reach)) = self.players.combat_pose(uuid, player_id)? else {
            return Ok(Reply::Nothing);
        };
        let sneaking = self.players.is_sneaking(uuid, player_id)?;
        self.meet(uuid)?;
        let tag = stack
            .as_ref()
            .filter(|_| item == "minecraft:name_tag")
            .and_then(|stack| inventory.name_on(stack));
        let view = ChunkView::new(
            self.world.nearby_chunks(eye[0], eye[2])?,
            Arc::clone(&self.blocks),
        );
        let igniter = match item.as_str() {
            "minecraft:flint_and_steel" => Some(Igniter::FlintAndSteel),
            "minecraft:fire_charge" => Some(Igniter::FireCharge),
            _ => None,
        };
        let (mob_id, capture, animal_action, care, with, tether) = {
            let live = self.live.lock().map_err(|_| "mob lock poisoned")?;
            let Some(mob) = live.engine.get(target) else {
                return Ok(Reply::Nothing);
            };
            let capture =
                (item == "minecraft:bucket" && mob.kind == MobKind::SulfurCube && mob.alive())
                    .then_some((mob.health, mob.age));
            let animal_action = mob.animal_action(&item);
            let care = match &tag {
                Some(name) => mob
                    .alive()
                    .then(|| Care::Name(serde_json::Value::from(name.as_str()).to_string())),
                None if animal_action.is_some() || capture.is_some() || igniter.is_some() => None,
                None => mob.care(uuid, &item, sneaking),
            };
            // An empty other hand is no second click.
            let care = care.filter(|care| {
                hand == zerqon_inventory::Hand::Main
                    || !matches!(care, Care::Sit | Care::Trade | Care::Mount)
            });
            let tether = match &tag {
                Some(_) => None,
                None => leads::Tether::of(&live.engine, mob, uuid, &item, sneaking),
            };
            let allowed = care.is_some()
                || tether.is_some()
                || animal_action.is_some()
                || (igniter.is_some() && mob.can_ignite())
                || capture.is_some()
                || (mob.kind.eats(&item) && mob.can_feed());
            let [width, height] = mob.dimensions();
            if !allowed
                || !live
                    .visible
                    .get(&(uuid, player_id))
                    .is_some_and(|visible| visible.ids.binary_search(&target).is_ok())
                || !crate::combat::can_reach(&view, reach, eye, mob.position, width, height)
            {
                return Ok(Reply::Nothing);
            }
            let with = Being::mob(mob);
            (mob.uuid, capture, animal_action, care, with, tether)
        };
        drop(gameplay);
        if let Some(tether) = tether {
            return self.tether(uuid, tether, (hand, stack), inventory).await;
        }
        if let Some(care) = care {
            return self
                .tend(uuid, (target, mob_id, with), care, hand, stack, inventory)
                .await;
        }
        let Some(stack) = stack else {
            return Ok(Reply::Nothing);
        };
        let held = stack.clone();
        let trade = if animal_action == Some(zerqon_entities::AnimalAction::Milk) {
            inventory.milk_cow(hand, stack).await?
        } else if animal_action == Some(zerqon_entities::AnimalAction::Shear) {
            inventory.use_shears(hand, stack).await?
        } else if capture.is_some() {
            inventory.exchange_mob_bucket(hand, stack, capture).await?
        } else if igniter.is_some() {
            inventory.consume_ignition(hand, stack).await?
        } else {
            inventory.consume_hand(hand, stack).await?
        };
        self.commit_interaction(inventory, trade, move |engine| {
            if !engine
                .get(target)
                .is_some_and(|m| m.uuid == mob_id && m.alive())
            {
                return Err("Mob is no longer available".into());
            }
            if capture.is_some() {
                return Ok(vec![engine.capture_sulfur_cube(target)?]);
            }
            if let Some(action) = animal_action {
                return Ok(vec![engine.animal_interaction(
                    target,
                    action,
                    Uuid::new_v4(),
                )?]);
            }
            Ok(match igniter {
                Some(tool) => vec![engine.ignite(target, tool)?],
                None => engine.feed(target)?,
            })
        })
        .await?;
        let bucket = match capture {
            Some(_) => Some(inventory.plain_item("minecraft:sulfur_cube_bucket")?),
            None => None,
        };
        self.players
            .tell(uuid, Deed::Count("minecraft:used", item, 1));
        if let Some(bucket) = bucket {
            self.players.tell(uuid, Deed::Filled(bucket));
        }
        self.tell_interaction(uuid, target, held, with)?;
        Ok(Reply::Done)
    }

    fn tell_interaction(
        &self,
        uuid: Uuid,
        target: i32,
        item: zerqon_inventory::ItemStack,
        with: Being,
    ) -> Result<()> {
        let mut live = self.live.lock().map_err(|_| "mob lock poisoned")?;
        if live
            .engine
            .get(target)
            .is_some_and(|mob| mob.love_ticks > 0)
        {
            let LiveMobs {
                feeders, engine, ..
            } = &mut *live;
            feeders.retain(|id, _| engine.get(*id).is_some());
            feeders.insert(target, uuid);
        }
        drop(live);
        let item = Some(item);
        self.players.tell(uuid, Deed::Interacted { item, with });
        Ok(())
    }

    pub(crate) async fn release_bucket(
        &self,
        uuid: Uuid,
        player_id: i32,
        hand: zerqon_inventory::Hand,
        inventory: &crate::player_inventory::InventoryHandle,
        rotation: [f32; 2],
    ) -> Result<bool> {
        let _serial = self.serial.lock().await;
        let Some(stack) = inventory.held_stack(hand)? else {
            return Ok(false);
        };
        let (health, age) = inventory.sulfur_cube_data(&stack)?;
        let gameplay = Arc::clone(&self.gameplay).read_owned().await;
        let Some((mode, eye, _)) = self.players.combat_pose(uuid, player_id)? else {
            return Ok(false);
        };
        let world = Arc::clone(&self.world);
        let blocks = Arc::clone(&self.blocks);
        let aim = move || -> Result<_> {
            let view = ChunkView::new(world.nearby_chunks(eye[0], eye[2])?, Arc::clone(&blocks));
            let cell = view.mob_bucket_target(world.dimension, mode, eye, rotation)?;
            Ok((view, cell))
        };
        let (_, Some(target)) = aim()? else {
            return Ok(false);
        };
        let id = self.ids.next()?;
        drop(gameplay);
        let trade = inventory.exchange_mob_bucket(hand, stack, None).await?;
        self.commit_interaction(inventory, trade, move |engine| {
            // The inventory commit released the world read lock. Recheck the
            // ray and collision against the current chunks before spawning.
            let (view, cell) = aim()?;
            if cell != Some(target) {
                return Err("Bucket target changed".into());
            }
            let position = [
                f64::from(target.x) + 0.5,
                f64::from(target.y),
                f64::from(target.z) + 0.5,
            ];
            Ok(vec![engine.release_sulfur_cube(
                id,
                Uuid::new_v4(),
                position,
                health,
                age,
                &view,
            )?])
        })
        .await?;
        Ok(true)
    }

    async fn commit_interaction(
        &self,
        inventory: &crate::player_inventory::InventoryHandle,
        trade: crate::player_inventory::MobTrade,
        mutate: impl FnOnce(&mut EntityWorld) -> Result<Vec<EntityChange>> + Send + 'static,
    ) -> Result<()> {
        match self.persist_interaction(mutate).await {
            Ok(batches) => self.players.dispatch_batches(batches?)?,
            Err(error) => {
                inventory.restore_mob_trade(trade).await.map_err(|rollback| {
                    format!("Mob interaction failed ({error}), inventory rollback failed ({rollback})")
                })?;
                return Err(error);
            }
        }
        Ok(())
    }

    // The outer error means no mob change was committed. A packet encoding
    // failure after persistence must never refund the item.
    async fn persist_interaction(
        &self,
        mutate: impl FnOnce(&mut EntityWorld) -> Result<Vec<EntityChange>> + Send + 'static,
    ) -> Result<Result<Dispatch>> {
        let gameplay = Arc::clone(&self.gameplay).read_owned().await;
        let live = Arc::clone(&self.live);
        let path = self.config.path.clone();
        let capacity = self.config.capacity;
        let data = Arc::clone(&self.data);
        let observers = self.players.snapshots()?;
        let radius = self.config.visibility_radius;
        self.world
            .execute(move || {
                let _gameplay = gameplay;
                let mut live = live.lock().map_err(|_| "mob lock poisoned")?;
                let before = live.engine.snapshot();
                let changes = mutate(&mut live.engine)?;
                persist_mutation(&mut live, &path, before, capacity)?;
                Ok(live.batches(&observers, &changes, &data, radius))
            })
            .await
    }

    pub async fn flush(&self) -> Result<()> {
        let _serial = self.serial.lock().await;
        self.flush_locked().await
    }
    async fn flush_locked(&self) -> Result<()> {
        if !self
            .live
            .lock()
            .map_err(|_| "mob state lock poisoned")?
            .dirty
        {
            return Ok(());
        }
        let live = Arc::clone(&self.live);
        let path = self.config.path.clone();
        self.world
            .execute(move || {
                let mut live = live.lock().map_err(|_| "mob state lock poisoned")?;
                if live.dirty {
                    mob_store::save(&path, &live.engine.snapshot())?;
                    live.dirty = false;
                }
                Ok(())
            })
            .await
    }
}

impl LiveMobs {
    fn update_gazes(&mut self, observers: &[PlayerSnapshot], targets: &[PlayerTarget]) {
        // Only living endermen consume gazes. Preserve observer order when
        // several eligible players look at the same mob on the same tick.
        if !self
            .engine
            .entities()
            .any(|m| m.kind == MobKind::Enderman && m.alive())
            || !targets.iter().any(|p| p.attackable)
        {
            self.engine.set_gazes(Vec::new());
            return;
        }
        let eligible: HashSet<_> = targets
            .iter()
            .filter(|p| p.attackable)
            .map(|p| p.id)
            .collect();
        self.engine.set_gazes(
            observers
                .iter()
                .filter(|p| eligible.contains(&p.id))
                .map(|player| {
                    let [x, y, z] = player.position.xyz;
                    let yaw = f64::from(player.position.yaw).to_radians();
                    let pitch = f64::from(player.position.pitch).to_radians();
                    (
                        player.id,
                        [x, y + 1.62, z],
                        [
                            -yaw.sin() * pitch.cos(),
                            -pitch.sin(),
                            yaw.cos() * pitch.cos(),
                        ],
                    )
                })
                .collect(),
        );
    }

    /// A tick can already have published spawns between activation and login
    /// synchronization. Only the full tick owns pruning other sessions.
    fn synchronize_viewer(
        &mut self,
        player: &PlayerSnapshot,
        data: &GameData,
        radius: f64,
    ) -> Result<PacketBatch> {
        let [x, _, z] = player.position.xyz;
        let key = (player.uuid, player.id);
        let previous = self.visible.get(&key);
        if previous.is_some_and(|visible| visible.view == Some([x, z, radius])) {
            return Ok(PacketBatch::default());
        }
        let previous = previous.map_or(&[][..], |v| v.ids.as_slice());
        let mut current = Vec::new();
        let mut spawned = Vec::new();
        for mob in self.engine.entities() {
            if (mob.position[0] - x).abs() <= radius && (mob.position[2] - z).abs() <= radius {
                current.push(mob.id);
                if previous.binary_search(&mob.id).is_err() {
                    spawned.extend(spawn_packets(mob, data)?);
                }
            }
        }
        current.sort_unstable();
        let removed: Vec<_> = previous
            .iter()
            .copied()
            .filter(|id| current.binary_search(id).is_err())
            .collect();
        if !removed.is_empty() {
            spawned.insert(0, entity_packets::remove_entities(&removed).into());
        }
        self.visible.insert(
            key,
            Visibility {
                view: Some([x, z, radius]),
                ids: current,
            },
        );
        Ok(spawned.into())
    }

    fn batches(
        &mut self,
        observers: &[PlayerSnapshot],
        changes: &[EntityChange],
        data: &GameData,
        radius: f64,
    ) -> Result<Dispatch> {
        let active: HashSet<_> = observers.iter().map(|p| (p.uuid, p.id)).collect();
        self.visible.retain(|observer, _| active.contains(observer));

        // Encode each change once. The sequence number restores the original
        // cross-entity order after selecting only an observer's previous IDs.
        let mut events = HashMap::<i32, Vec<(usize, Bytes)>>::new();
        let mut bucket_spawns = HashMap::<i32, Bytes>::new();
        let mut moved = HashSet::new();
        let mut sequence = 0;
        for change in changes {
            let mut emit = |id: i32, packet: Vec<u8>| {
                events
                    .entry(id)
                    .or_default()
                    .push((sequence, Bytes::from(packet)));
                sequence += 1;
            };
            match change {
                EntityChange::Spawned(mob) if mob.from_bucket => {
                    if let Some(packet) =
                        mob_sound(mob, "minecraft:item.bucket.empty_sulfur_cube", 1., 1.)
                    {
                        bucket_spawns.insert(mob.id, packet.into());
                    }
                }
                EntityChange::Removed {
                    id,
                    reason: RemovalReason::Bucket,
                    ..
                } => {
                    if let Some(packet) = entity_packets::sound_entity(
                        "minecraft:item.bucket.fill_sulfur_cube",
                        6,
                        *id,
                        1.,
                        1.,
                        Uuid::new_v4().as_u128() as i64,
                    ) {
                        emit(*id, packet);
                    }
                }
                EntityChange::Moved { id, .. } => {
                    moved.insert(*id);
                }
                EntityChange::Burning { id, .. } => {
                    if let Some(mob) = self.engine.get(*id) {
                        emit(*id, effects::flags(mob));
                    }
                }
                EntityChange::Effect { id, effect } => {
                    emit(*id, effects::update(*id, *effect));
                    if matches!(effect.id, 13 | 23)
                        && let Some(mob) = self.engine.get(*id)
                    {
                        emit(*id, effects::flags(mob));
                    }
                }
                EntityChange::EffectRemoved { id, effect } => {
                    emit(*id, effects::remove(*id, *effect));
                    if matches!(*effect, 13 | 23)
                        && let Some(mob) = self.engine.get(*id)
                    {
                        emit(*id, effects::flags(mob));
                    }
                }
                EntityChange::Look { id } => {
                    if let Some(mob) = self.engine.get(*id) {
                        if let Some(packet) = look::details(mob, data)? {
                            emit(*id, packet);
                        }
                        for packet in look::equipment(mob) {
                            emit(*id, packet.into());
                        }
                    }
                }
                EntityChange::Leash { id, event, lead } => {
                    let Some(mob) = self.engine.get(*id) else {
                        continue;
                    };
                    if *lead {
                        let lost = *event == zerqon_entities::LeashEvent::Lost;
                        self.tasks.leads.push((mob.position, lost));
                    }
                    let holder = match mob.extra.leash {
                        Some(leash) => self.knots.holder(&self.engine, leash),
                        None => Some(0),
                    };
                    if let Some(holder) = holder {
                        emit(*id, leads::link(*id, holder));
                    }
                    if let Some(name) = leads::sound(*event)
                        && let Some(sound) = mob_sound(mob, name, 1.0, 1.0)
                    {
                        emit(*id, sound);
                    }
                }
                EntityChange::Status { id, status } => {
                    emit(*id, entity_packets::entity_event(*id, *status));
                }
                EntityChange::Beam { id, target } => emit(*id, look::beam(*id, *target)),
                EntityChange::Laid { id } => {
                    if let Some(mob) = self.engine.get(*id)
                        && let Some(sound) = mob_sound(
                            mob,
                            "minecraft:entity.chicken.egg",
                            1.0,
                            (noise() - noise()) * 0.2 + 1.0,
                        )
                    {
                        emit(*id, sound);
                    }
                }
                EntityChange::Shoot { shooter, shot, .. } => {
                    if let Some(mob) = self.engine.get(*shooter)
                        && let Some(name) = shot_sound(mob.kind, *shot)
                        && let Some(sound) = mob_sound(
                            mob,
                            name,
                            if mob.kind == MobKind::Ghast {
                                10.0
                            } else {
                                1.0
                            },
                            1.0 / (noise() * 0.4 + 0.8),
                        )
                    {
                        emit(*shooter, sound);
                    }
                }
                EntityChange::Graze { id } => emit(*id, entity_packets::entity_event(*id, 10)),
                EntityChange::Coat { id } | EntityChange::AnimalAction { id, .. } => {
                    if let Some(mob) = self.engine.get(*id) {
                        if let Some(packet) = look::details(mob, data)? {
                            emit(*id, packet);
                        }
                        if let EntityChange::AnimalAction { action, .. } = change
                            && let Some(packet) =
                                mob_sound(mob, husbandry::sound(*action), 1.0, 1.0)
                        {
                            emit(*id, packet);
                        }
                    }
                }
                EntityChange::Love { id } => emit(*id, entity_packets::entity_event(*id, 18)),
                EntityChange::AgeChanged { id, baby } => {
                    if let Some(mob) = self.engine.get(*id)
                        && let Some(packet) = look::small(mob, *baby)
                    {
                        emit(*id, packet);
                    }
                    if let Some(mob) = self.engine.get(*id)
                        && mob.kind == MobKind::SulfurCube
                    {
                        emit(
                            *id,
                            entity_packets::sulfur_cube(*id, *baby, mob.from_bucket),
                        );
                    }
                }
                EntityChange::Health { id, health } => {
                    emit(*id, entity_packets::mob_health(*id, *health))
                }
                EntityChange::Hurt { id, cause } => {
                    let (name, source) = damage_type(*cause);
                    emit(*id, entity_packets::hurt(*id, name, source));
                    if let Some(mob) = self.engine.get(*id) {
                        emit(*id, entity_packets::entity_motion(*id, mob.velocity)?);
                        if let Some(sound) = mob_sound(
                            mob,
                            &voice_name(mob, "hurt"),
                            voice_volume(mob),
                            voice_pitch(mob),
                        ) {
                            emit(*id, sound);
                        }
                    }
                }
                EntityChange::Died { id }
                    if self
                        .engine
                        .get(*id)
                        .is_some_and(|mob| mob.kind == MobKind::EnderDragon) =>
                {
                    self.fallen.insert(*id);
                }
                EntityChange::Died { id } => {
                    if self
                        .engine
                        .get(*id)
                        .is_some_and(|mob| mob.kind == MobKind::Creeper)
                    {
                        emit(*id, entity_packets::creeper_ignited(*id, false));
                        emit(*id, entity_packets::creeper_swell(*id, false));
                    }
                    if let Some(mob) = self.engine.get(*id)
                        && let Some(sound) = mob_sound(
                            mob,
                            &voice_name(mob, "death"),
                            voice_volume(mob),
                            voice_pitch(mob),
                        )
                    {
                        emit(*id, sound);
                    }
                    emit(*id, entity_packets::entity_event(*id, 3));
                }
                EntityChange::Removed {
                    id,
                    reason: RemovalReason::Killed,
                    ..
                } => {
                    // Clients let a dragon go up in light themselves.
                    if !self.fallen.remove(id) {
                        emit(*id, entity_packets::entity_event(*id, 60));
                    }
                }
                EntityChange::Swing { id } => emit(*id, entity_packets::swing(*id)),
                EntityChange::Swell { id, active } => {
                    emit(*id, entity_packets::creeper_swell(*id, *active))
                }
                EntityChange::Ignited { id, igniter } => {
                    emit(*id, entity_packets::creeper_ignited(*id, true));
                    let name = match igniter {
                        Igniter::FlintAndSteel => "minecraft:item.flintandsteel.use",
                        Igniter::FireCharge => "minecraft:item.firecharge.use",
                    };
                    if let Some(mob) = self.engine.get(*id)
                        && let Some(sound) = mob_sound(mob, name, 1.0, noise() * 0.4 + 0.8)
                    {
                        emit(*id, sound);
                    }
                }
                EntityChange::Aggressive { id, active } => {
                    emit(*id, entity_packets::mob_flags(*id, *active));
                    if let Some(packet) = self
                        .engine
                        .get(*id)
                        .and_then(|mob| look::angry(mob, *active))
                    {
                        emit(*id, packet);
                    }
                    if self
                        .engine
                        .get(*id)
                        .is_some_and(|mob| mob.kind == MobKind::Enderman)
                    {
                        emit(*id, entity_packets::enderman_creepy(*id, *active));
                    }
                }
                EntityChange::Teleported { id, .. } => {
                    if let Some(mob) = self.engine.get(*id) {
                        emit(
                            *id,
                            entity_packets::position_sync(
                                *id,
                                mob.position,
                                mob.yaw,
                                mob.pitch,
                                mob.on_ground,
                            ),
                        );
                        emit(*id, entity_packets::entity_event(*id, 46));
                    }
                }
                EntityChange::Drawing { id, active } => {
                    emit(*id, entity_packets::using_item(*id, u8::from(*active)))
                }
                EntityChange::Sound { id, sound } => {
                    let Some(mob) = self.engine.get(*id) else {
                        continue;
                    };
                    if mob.kind == MobKind::Rabbit && *sound == MobSound::Jump {
                        emit(*id, entity_packets::entity_event(*id, 1));
                    }
                    let Some(name) = sound_name(mob, *sound) else {
                        continue;
                    };
                    let (volume, pitch) = match sound {
                        MobSound::Step => (0.15, 1.0),
                        MobSound::Jump | MobSound::Squish => (voice_volume(mob), voice_pitch(mob)),
                        MobSound::Primed => (1.0, 0.5),
                        MobSound::Shoot => (1.0, 1.0 / (noise() * 0.4 + 0.8)),
                        MobSound::Teleport => (1.0, 1.0),
                        MobSound::Stare => (2.5, 1.0),
                        MobSound::Angry => (
                            if mob.kind == MobKind::Enderman {
                                2.5
                            } else {
                                1.0
                            },
                            (noise() - noise()) * 0.2 + 1.0,
                        ),
                        MobSound::Ambient => (1.0, voice_pitch(mob)),
                    };
                    if let Some(packet) = mob_sound(mob, &name, volume, pitch) {
                        emit(*id, packet);
                    }
                }
                _ => {}
            }
        }

        // Every bin stores indices into a single borrowed view of the engine.
        // Querying nearby bins is only a broad phase. Exact visibility still
        // uses the configured X/Z bounds, including the boundary itself.
        let cell = |v: f64| (v / radius.max(1.)).floor() as i32;
        let mut bins = HashMap::<(i32, i32), Vec<usize>>::new();
        // For many more viewers than mobs, invert the usual 3x3 cell query.
        // Each candidate belongs to exactly nine possible query origins.
        // EntityWorld yields ascending IDs, so each list is already ordered.
        let inverted = observers.len() >= self.engine.len().saturating_mul(9) && radius >= 1.0;
        let mut frames = Vec::with_capacity(self.engine.len());
        for mob in self.engine.entities() {
            let key = (cell(mob.position[0]), cell(mob.position[2]));
            if inverted {
                for x in key.0 - 2..=key.0 {
                    for z in key.1 - 2..=key.1 {
                        bins.entry((x, z)).or_default().push(frames.len());
                    }
                }
            } else {
                bins.entry(key).or_default().push(frames.len());
            }
            let movement = moved.contains(&mob.id).then(|| {
                let position = Bytes::from(entity_packets::position_sync(
                    mob.id,
                    mob.position,
                    mob.yaw,
                    mob.pitch,
                    mob.on_ground,
                ));
                let head = (self.last_head.get(&mob.id) != Some(&head_angle(mob.head_yaw)))
                    .then(|| Bytes::from(entity_packets::head_rotation(mob.id, mob.head_yaw)));
                (position, head)
            });
            frames.push((mob, movement, None::<PacketBatch>));
        }

        let mut dispatch = Vec::new();
        let mut current = Vec::new();
        let mut selected: Vec<&(usize, Bytes)> = Vec::new();
        let mut removed = Vec::new();
        for player in observers {
            let observer = (player.uuid, player.id);
            let visibility = self.visible.entry(observer).or_default();
            let [x, _, z] = player.position.xyz;
            // Login synchronization runs between serialized mutations. Only a
            // new or moved viewer needs a fresh visibility query in that case.
            if changes.is_empty() && visibility.view == Some([x, z, radius]) {
                continue;
            }
            let previous = &mut visibility.ids;
            current.clear();
            let (x0, x1) = (cell(x - radius), cell(x + radius));
            let (z0, z1) = (cell(z - radius), cell(z + radius));
            let inside = |&i: &usize| {
                let position = frames[i].0.position;
                (position[0] - x).abs() <= radius && (position[2] - z).abs() <= radius
            };
            if inverted {
                if x1 - x0 == 2 && z1 - z0 == 2 {
                    if let Some(candidates) = bins.get(&(x0, z0)) {
                        current.extend(candidates.iter().copied().filter(inside));
                    }
                } else {
                    // Floating-point rounding can change the cell span on an edge.
                    current.extend((0..frames.len()).filter(|&i| {
                        let position = frames[i].0.position;
                        (x0..=x1).contains(&cell(position[0]))
                            && (z0..=z1).contains(&cell(position[2]))
                            && inside(&i)
                    }));
                }
            } else {
                for cx in x0..=x1 {
                    for cz in z0..=z1 {
                        if let Some(candidates) = bins.get(&(cx, cz)) {
                            current.extend(candidates.iter().copied().filter(inside));
                        }
                    }
                }
                current.sort_unstable_by_key(|&i| frames[i].0.id);
            }
            let mut batch = Vec::new();
            if !events.is_empty() {
                selected.clear();
                for id in previous.iter() {
                    if let Some(updates) = events.get(id) {
                        selected.extend(updates.iter());
                    }
                }
                selected.sort_unstable_by_key(|(index, _)| *index);
                batch.extend(selected.iter().map(|(_, bytes)| bytes.clone()));
            }
            removed.clear();
            let mut seen = 0;
            for &id in previous.iter() {
                while seen < current.len() && frames[current[seen]].0.id < id {
                    seen += 1;
                }
                if seen == current.len() || frames[current[seen]].0.id != id {
                    removed.push(id);
                }
            }
            if !removed.is_empty() {
                batch.push(entity_packets::remove_entities(&removed).into());
            }
            let mut old = previous.iter().copied().peekable();
            for &index in &current {
                let (mob, movement, spawn) = &mut frames[index];
                while old.peek().is_some_and(|&id| id < mob.id) {
                    old.next();
                }
                if old.peek() != Some(&mob.id) {
                    let packets = match spawn {
                        Some(packets) => packets,
                        None => {
                            let mut packets = spawn_packets(mob, data)?.to_vec();
                            let leash = mob.extra.leash;
                            let holder =
                                leash.and_then(|leash| self.knots.holder(&self.engine, leash));
                            packets.extend(holder.map(|id| leads::link(mob.id, id).into()));
                            spawn.insert(packets.into())
                        }
                    };
                    batch.extend(packets.iter().cloned());
                    batch.extend(bucket_spawns.get(&mob.id).cloned());
                } else if let Some((position, head)) = movement {
                    batch.push(position.clone());
                    batch.extend(head.iter().cloned());
                }
            }
            previous.clear();
            previous.extend(current.iter().map(|&i| frames[i].0.id));
            visibility.view = Some([x, z, radius]);
            if !batch.is_empty() {
                dispatch.push((player.uuid, player.id, batch.into()));
            }
        }
        self.last_head = frames
            .iter()
            .map(|(mob, _, _)| (mob.id, head_angle(mob.head_yaw)))
            .collect();
        Ok(dispatch)
    }
}

/// How many numbers a mob takes.
fn room(kind: MobKind) -> i32 {
    if kind == MobKind::EnderDragon { 9 } else { 1 }
}

fn head_angle(yaw: f32) -> u8 {
    (yaw * 256.0 / 360.0).floor() as i32 as u8
}

fn persist_mutation(
    live: &mut LiveMobs,
    path: &std::path::Path,
    before: zerqon_entities::Snapshot,
    capacity: usize,
) -> Result<()> {
    match mob_store::save(path, &live.engine.snapshot()) {
        Ok(()) => live.dirty = false,
        Err(error) if error.was_committed() => {
            live.dirty = true;
            tracing::warn!(%error,"Mob snapshot commit needs a durability retry");
        }
        Err(error) => {
            live.engine = EntityWorld::restore(before, capacity)?;
            return Err(error.into());
        }
    }
    Ok(())
}

fn spawn_packets(mob: &Mob, data: &GameData) -> Result<PacketBatch> {
    let kind = data
        .entity_type(mob.kind.identifier())
        .ok_or("missing mob entity type")?;
    let mut packets: Vec<Bytes> = vec![
        entity_packets::add_entity_with_motion(
            mob.id,
            mob.uuid,
            kind,
            mob.position,
            mob.velocity,
            mob.yaw,
            mob.pitch,
        )?
        .into(),
        entity_packets::mob_health(mob.id, mob.health).into(),
    ];
    if let Some(packet) = look::small(mob, mob.is_baby()) {
        packets.push(packet.into());
    }
    if let Some(packet) = look::details(mob, data)? {
        packets.push(packet.into());
    }
    if mob.kind == MobKind::SulfurCube {
        packets.push(entity_packets::sulfur_cube(mob.id, mob.is_baby(), mob.from_bucket).into());
    }
    if mob.fire_ticks > 0 || mob.effect_level(13) > 0.0 || mob.effect_level(23) > 0.0 {
        packets.push(effects::flags(mob).into());
    }
    for &effect in &mob.effects {
        packets.push(effects::update(mob.id, effect).into());
    }
    packets.push(entity_packets::head_rotation(mob.id, mob.head_yaw).into());
    packets.extend(look::equipment(mob));
    if mob.aggressive {
        packets.push(entity_packets::mob_flags(mob.id, true).into());
        packets.extend(look::angry(mob, true).map(Bytes::from));
        if mob.kind == MobKind::Enderman {
            packets.push(entity_packets::enderman_creepy(mob.id, true).into());
        }
    }
    if mob.kind == MobKind::Creeper && mob.fuse > 0 {
        packets.push(entity_packets::creeper_swell(mob.id, true).into());
    }
    if mob.ignited {
        packets.push(entity_packets::creeper_ignited(mob.id, true).into());
    }
    if mob.draw_ticks > 0 {
        packets.push(entity_packets::using_item(mob.id, 1).into());
    }
    Ok(packets.into())
}

fn is_fire(key: &str) -> bool {
    matches!(key, "minecraft:fire" | "minecraft:soul_fire")
}

/// The blocks of the tag `dragon_immune`.
fn dragon_proof(key: &str) -> bool {
    const PROOF: [&str; 19] = [
        "barrier",
        "bedrock",
        "end_portal",
        "end_portal_frame",
        "end_gateway",
        "command_block",
        "repeating_command_block",
        "chain_command_block",
        "structure_block",
        "jigsaw",
        "moving_piston",
        "obsidian",
        "crying_obsidian",
        "end_stone",
        "iron_bars",
        "respawn_anchor",
        "reinforced_deepslate",
        "test_block",
        "test_instance_block",
    ];
    let name = key.strip_prefix("minecraft:");
    name.is_some_and(|name| PROOF.contains(&name))
}

pub(crate) struct ChunkView {
    chunks: zerqon_world::ChunkIndex,
    blocks: Arc<zerqon_blocks::Catalog>,
    daytime: bool,
}
impl ChunkView {
    /// Whether a lead could be tied here. Unknown for land that is not loaded.
    fn fence_at(&self, [x, y, z]: [i32; 3]) -> Option<bool> {
        let chunk = self.chunks.get(&(x.div_euclid(16), z.div_euclid(16)))?;
        let id = chunk.get_block(x.rem_euclid(16) as u8, y, z.rem_euclid(16) as u8)?;
        let block = self.blocks.state(zerqon_blocks::StateId(id)).ok()?;
        Some(block.tagged("fences"))
    }
    fn direct_sky(&self, x: i32, y: i32, z: i32) -> bool {
        let Some(chunk) = self.chunks.get(&(x.div_euclid(16), z.div_euclid(16))) else {
            return false;
        };
        let mut below = 0;
        for height in y..MIN_Y + WORLD_HEIGHT as i32 {
            let Some(state) =
                chunk.get_block(x.rem_euclid(16) as u8, height, z.rem_euclid(16) as u8)
            else {
                return false;
            };
            let profile = zerqon_blocks::light_profile(state);
            if zerqon_blocks::light(state).1 != 0
                || zerqon_blocks::light_barriers(profile, below) & (1 << 4) != 0
            {
                return false;
            }
            below = profile;
        }
        true
    }

    fn mob_bucket_target(
        &self,
        dimension: Dimension,
        mode: crate::game_mode::GameMode,
        eye: [f64; 3],
        rotation: [f32; 2],
    ) -> Result<Option<zerqon_blocks::Position>> {
        use zerqon_blocks::{Bounds, Interaction, Position, StateId};
        let block = |p: Position| {
            self.chunks
                .get(&(p.x.div_euclid(16), p.z.div_euclid(16)))?
                .get_block(p.x.rem_euclid(16) as u8, p.y, p.z.rem_euclid(16) as u8)
                .map(StateId)
        };
        let interaction = Interaction {
            eye,
            block_range: 5.0,
            creative: mode == crate::game_mode::GameMode::Creative,
            operator: false,
            bounds: Bounds {
                min: Position::new(-30_000_000, dimension.min_y(), -30_000_000),
                max: Position::new(
                    30_000_000,
                    dimension.min_y() + dimension.height() as i32 - 1,
                    30_000_000,
                ),
            },
            blockers: &[],
        };
        Ok(self
            .blocks
            .mob_bucket_target(&block, &interaction, rotation)?)
    }

    /// The water that this look meets before anything else.
    pub(crate) fn water_ahead(
        &self,
        dimension: Dimension,
        mode: crate::game_mode::GameMode,
        eye: [f64; 3],
        rotation: [f32; 2],
    ) -> Result<Option<[i32; 3]>> {
        use zerqon_blocks::{Bounds, Interaction, Position, StateId};
        let block = |p: Position| {
            self.chunks
                .get(&(p.x.div_euclid(16), p.z.div_euclid(16)))?
                .get_block(p.x.rem_euclid(16) as u8, p.y, p.z.rem_euclid(16) as u8)
                .map(StateId)
        };
        let interaction = Interaction {
            eye,
            block_range: if mode == crate::game_mode::GameMode::Creative {
                5.0
            } else {
                4.5
            },
            creative: mode == crate::game_mode::GameMode::Creative,
            operator: false,
            bounds: Bounds {
                min: Position::new(-30_000_000, dimension.min_y(), -30_000_000),
                max: Position::new(
                    30_000_000,
                    dimension.min_y() + dimension.height() as i32 - 1,
                    30_000_000,
                ),
            },
            blockers: &[],
        };
        let plan = self
            .blocks
            .plan_bucket(&block, &interaction, rotation, "minecraft:bucket")?;
        Ok(plan
            .filter(|(_, filled)| *filled == "minecraft:water_bucket")
            .and_then(|(plan, _)| plan.changes().first().map(|change| change.position))
            .map(|at| [at.x, at.y, at.z]))
    }

    pub(crate) fn new(chunks: Vec<Arc<Chunk>>, blocks: Arc<zerqon_blocks::Catalog>) -> Self {
        Self {
            daytime: false,
            chunks: Arc::new(
                chunks
                    .into_iter()
                    .map(|chunk| ((chunk.x, chunk.z), chunk))
                    .collect(),
            ),
            blocks,
        }
    }
}
impl WorldQuery for ChunkView {
    fn grass_at(&self, position: [i32; 3]) -> bool {
        self.grass_edit(position).is_some()
    }
    fn rabbit_ground(&self, x: i32, y: i32, z: i32) -> bool {
        self.chunks
            .get(&(x.div_euclid(16), z.div_euclid(16)))
            .and_then(|chunk| chunk.get_block(x.rem_euclid(16) as u8, y, z.rem_euclid(16) as u8))
            .and_then(|id| self.blocks.state(zerqon_blocks::StateId(id)).ok())
            .is_some_and(|state| {
                matches!(
                    state.key(),
                    "minecraft:grass_block"
                        | "minecraft:snow"
                        | "minecraft:snow_block"
                        | "minecraft:sand"
                )
            })
    }
    fn landing(&self, x: i32, y: i32, z: i32) -> Option<[f64; 3]> {
        let id = self
            .chunks
            .get(&(x.div_euclid(16), z.div_euclid(16)))?
            .get_block(x.rem_euclid(16) as u8, y, z.rem_euclid(16) as u8)?;
        let block = self.blocks.state(zerqon_blocks::StateId(id)).ok()?;
        let landing = crate::landing::Landing::on(block, false);
        (!block.is_air()).then_some([landing.height, landing.extra, landing.harm])
    }
    fn climbable_at(&self, x: i32, y: i32, z: i32) -> bool {
        self.chunks
            .get(&(x.div_euclid(16), z.div_euclid(16)))
            .and_then(|c| c.get_block(x.rem_euclid(16) as u8, y, z.rem_euclid(16) as u8))
            .and_then(|id| self.blocks.state(zerqon_blocks::StateId(id)).ok())
            .is_some_and(|s| crate::landing::climbable(s.key()))
    }
    fn hazardous_ground(&self, x: i32, feet_y: i32, z: i32) -> bool {
        let Some(chunk) = self.chunks.get(&(x.div_euclid(16), z.div_euclid(16))) else {
            return true;
        };
        let (x, z) = (x.rem_euclid(16) as u8, z.rem_euclid(16) as u8);
        [feet_y, feet_y.saturating_sub(1)].into_iter().any(|y| {
            chunk
                .get_block(x, y, z)
                .and_then(|id| self.blocks.state(zerqon_blocks::StateId(id)).ok())
                .is_some_and(|state| match state.key() {
                    "minecraft:campfire" | "minecraft:soul_campfire" => {
                        state.property("lit") == Some("true")
                    }
                    "minecraft:fire"
                    | "minecraft:soul_fire"
                    | "minecraft:magma_block"
                    | "minecraft:cactus"
                    | "minecraft:lava"
                    | "minecraft:wither_rose"
                    | "minecraft:powder_snow" => true,
                    "minecraft:sweet_berry_bush" => state.property("age") != Some("0"),
                    _ => false,
                })
        })
    }

    // Kelp, seagrass and waterlogged blocks are as wet as water itself.
    fn water_at(&self, x: i32, y: i32, z: i32) -> bool {
        self.chunks
            .get(&(x.div_euclid(16), z.div_euclid(16)))
            .and_then(|c| c.get_block(x.rem_euclid(16) as u8, y, z.rem_euclid(16) as u8))
            .and_then(|id| self.blocks.state(zerqon_blocks::StateId(id)).ok())
            .is_some_and(|state| state.has_fluid() && state.key() != "minecraft:lava")
    }
    fn lava_at(&self, x: i32, y: i32, z: i32) -> bool {
        self.chunks
            .get(&(x.div_euclid(16), z.div_euclid(16)))
            .and_then(|c| c.get_block(x.rem_euclid(16) as u8, y, z.rem_euclid(16) as u8))
            .and_then(|id| self.blocks.state(zerqon_blocks::StateId(id)).ok())
            .is_some_and(|state| state.key() == "minecraft:lava")
    }
    fn breakable(&self, x: i32, y: i32, z: i32) -> Option<bool> {
        let id = self
            .chunks
            .get(&(x.div_euclid(16), z.div_euclid(16)))?
            .get_block(x.rem_euclid(16) as u8, y, z.rem_euclid(16) as u8)?;
        let block = self.blocks.state(zerqon_blocks::StateId(id)).ok()?;
        if block.is_air() || matches!(block.key(), "minecraft:light") || is_fire(block.key()) {
            return None;
        }
        Some(!dragon_proof(block.key()))
    }
    fn loaded_at(&self, x: i32, z: i32) -> bool {
        self.chunks
            .contains_key(&(x.div_euclid(16), z.div_euclid(16)))
    }
    fn block_solid(&self, x: i32, y: i32, z: i32) -> bool {
        match self.block_collision(x, y, z) {
            BlockCollision::Empty => false,
            BlockCollision::Static(boxes) => !boxes.is_empty(),
            _ => true,
        }
    }
    fn block_collision(&self, x: i32, y: i32, z: i32) -> BlockCollision<'_> {
        if !(MIN_Y..MIN_Y + WORLD_HEIGHT as i32).contains(&y) {
            return BlockCollision::Empty;
        }
        let Some(chunk) = self.chunks.get(&(x.div_euclid(16), z.div_euclid(16))) else {
            return BlockCollision::Unavailable;
        };
        let Some(state) = chunk.get_block(x.rem_euclid(16) as u8, y, z.rem_euclid(16) as u8) else {
            return BlockCollision::Unavailable;
        };
        let Ok(state) = self.blocks.state(zerqon_blocks::StateId(state)) else {
            return BlockCollision::Unsupported;
        };
        match state.collision() {
            Ok([]) => BlockCollision::Empty,
            Ok(boxes) => BlockCollision::Static(boxes),
            Err(_) => BlockCollision::Unsupported,
        }
    }
    fn surface_y(&self, x: i32, z: i32) -> Option<i32> {
        self.surface_height(x, z).map(|height| height.ceil() as i32)
    }
    fn floor_below(&self, x: i32, y: i32, z: i32, depth: i32) -> Option<f64> {
        let open = |y: i32| matches!(self.block_collision(x, y, z), BlockCollision::Empty);
        let top = y.min(MIN_Y + WORLD_HEIGHT as i32 - 3);
        for y in (top - depth.max(0)..=top).rev() {
            if y <= MIN_Y {
                return None;
            }
            if matches!(self.block_collision(x, y, z), BlockCollision::Full)
                && open(y + 1)
                && open(y + 2)
            {
                return Some(f64::from(y) + 1.0);
            }
            if let BlockCollision::Static(boxes) = self.block_collision(x, y, z)
                && boxes.iter().any(|bounds| {
                    bounds.max[1] >= 1.0
                        && bounds.min[0] <= 0.0
                        && bounds.max[0] >= 1.0
                        && bounds.min[2] <= 0.0
                        && bounds.max[2] >= 1.0
                })
                && open(y + 1)
                && open(y + 2)
            {
                return Some(f64::from(y) + 1.0);
            }
        }
        None
    }
    fn daylit_at(&self, x: i32, y: i32, z: i32) -> bool {
        if !self.daytime {
            return false;
        }
        // A high surface can be a tree or an overhang. Trace incoming light
        // back to a sky column. Seven lost levels still leave brightness 8.
        let mut queue = std::collections::VecDeque::from([([x, y, z], 0u8)]);
        let mut costs = HashMap::from([([x, y, z], 0u8)]);
        while let Some(([x, y, z], cost)) = queue.pop_front() {
            if self.direct_sky(x, y, z) {
                return true;
            }
            let state_at = |[x, y, z]: [i32; 3]| {
                self.chunks
                    .get(&(x.div_euclid(16), z.div_euclid(16)))?
                    .get_block(x.rem_euclid(16) as u8, y, z.rem_euclid(16) as u8)
            };
            let Some(state) = state_at([x, y, z]) else {
                continue;
            };
            let next = cost + zerqon_blocks::light(state).1.max(1);
            if next > 7 {
                continue;
            }
            let dest = zerqon_blocks::light_profile(state);
            for (direction, pos) in [
                [x + 1, y, z],
                [x - 1, y, z],
                [x, y, z + 1],
                [x, y, z - 1],
                [x, y + 1, z],
                [x, y - 1, z],
            ]
            .into_iter()
            .enumerate()
            {
                if costs.get(&pos).is_some_and(|old| *old <= next) {
                    continue;
                }
                let Some(source) = state_at(pos) else {
                    continue;
                };
                if zerqon_blocks::light(source).1 >= 15
                    || zerqon_blocks::light_barriers(zerqon_blocks::light_profile(source), dest)
                        & (1 << direction)
                        != 0
                {
                    continue;
                }
                costs.insert(pos, next);
                queue.push_back((pos, next));
            }
        }
        false
    }

    fn block_light_near(&self, x: i32, y: i32, z: i32) -> u8 {
        let mut brightest = 0u8;
        for dx in -14_i32..=14 {
            for dz in -14_i32..=14 {
                let flat = dx.abs() + dz.abs();
                if flat > 14 {
                    continue;
                }
                let Some(chunk) = self
                    .chunks
                    .get(&((x + dx).div_euclid(16), (z + dz).div_euclid(16)))
                else {
                    continue;
                };
                let (lx, lz) = ((x + dx).rem_euclid(16) as u8, (z + dz).rem_euclid(16) as u8);
                for dy in -(14 - flat)..=(14 - flat) {
                    let Some(state) = chunk.get_block(lx, y + dy, lz) else {
                        continue;
                    };
                    if state == 0 {
                        continue;
                    }
                    let emission = zerqon_blocks::light(state).0;
                    let distance = (flat + dy.abs()) as u8;
                    if emission > distance {
                        brightest = brightest.max(emission - distance);
                        if brightest >= 14 {
                            return brightest;
                        }
                    }
                }
            }
        }
        brightest
    }
    fn surface_height(&self, x: i32, z: i32) -> Option<f64> {
        if !self.loaded_at(x, z) {
            return None;
        }
        for y in (MIN_Y..MIN_Y + WORLD_HEIGHT as i32).rev() {
            match self.block_collision(x, y, z) {
                BlockCollision::Empty => {}
                BlockCollision::Full => return Some(f64::from(y) + 1.0),
                BlockCollision::Static(boxes) => {
                    if let Some(top) = boxes
                        .iter()
                        .filter(|bounds| {
                            bounds.min[0] <= 0.5
                                && bounds.max[0] >= 0.5
                                && bounds.min[2] <= 0.5
                                && bounds.max[2] >= 0.5
                        })
                        .map(|bounds| bounds.max[1])
                        .max_by(f64::total_cmp)
                    {
                        return Some(f64::from(y) + top);
                    }
                }
                BlockCollision::Unavailable | BlockCollision::Unsupported => return None,
            }
        }
        None
    }
}

#[cfg(test)]
mod interaction_tests;
#[cfg(test)]
mod trade_tests;

#[cfg(test)]
mod tests {
    use super::*;
    struct Floor;
    impl WorldQuery for Floor {
        fn block_solid(&self, _: i32, y: i32, _: i32) -> bool {
            y < 64
        }
        fn surface_y(&self, _: i32, _: i32) -> Option<i32> {
            Some(64)
        }
    }

    fn tracking_fixture(count: usize) -> (LiveMobs, GameData) {
        let data = GameData::load(
            &std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join(".cache/vanilla/26.3"),
        )
        .unwrap();
        let mut engine = EntityWorld::new(1, count).unwrap();
        for i in 0..count {
            engine
                .spawn(
                    i as i32 + 1,
                    Uuid::from_u128(i as u128 + 1),
                    MobKind::Pig,
                    [(i % 16) as f64 * 64.0, 64., (i / 16) as f64 * 64.0],
                    &Floor,
                )
                .unwrap();
        }
        (
            LiveMobs {
                engine,
                visible: HashMap::new(),
                last_head: BTreeMap::new(),
                fallen: HashSet::new(),
                knots: Default::default(),
                arrows: Vec::new(),
                things: Vec::new(),
                dirty: false,
                feeders: HashMap::new(),
                shops: Default::default(),
                nests: Default::default(),
                tasks: Tasks::default(),
            },
            data,
        )
    }

    fn viewer(index: usize, x: f64, z: f64) -> PlayerSnapshot {
        PlayerSnapshot {
            uuid: Uuid::from_u128(index as u128 + 10001),
            id: index as i32 + 10001,
            name: format!("MobViewer{index}"),
            position: crate::players::Position {
                xyz: [x, 64., z],
                ..Default::default()
            },
            dimension: Dimension::Overworld,
            spectator: false,
        }
    }

    #[test]
    #[ignore = "requires prepared official Minecraft 26.3 data"]
    fn mob_sounds_reach_attackers_and_nearby_viewers_once_for_each_species() {
        use zerqon_protocol::codec::{get_varint, take};
        let (mut live, data) = tracking_fixture(1);
        let registry: serde_json::Value = serde_json::from_slice(
            &std::fs::read(
                std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
                    .join(".cache/vanilla/26.3/generated/reports/registries.json"),
            )
            .unwrap(),
        )
        .unwrap();
        let sounds = &registry["minecraft:sound_event"]["entries"];
        let id = 300;
        let observers = [viewer(0, 0., 0.), viewer(1, 3., 0.), viewer(2, 20., 0.)];
        for kind in MobKind::ALL {
            live.engine = EntityWorld::new(1, 1).unwrap();
            live.visible.clear();
            live.engine
                .spawn(id, Uuid::from_u128(1), kind, [1., 64., 0.], &Floor)
                .unwrap();
            let initial = live.batches(&observers, &[], &data, 16.).unwrap();
            assert_eq!(initial.len(), 2);
            for (damage, suffix) in [(1.0, "hurt"), (1000., "death")] {
                let mob = live.engine.get(id).unwrap();
                // Small slimes and creakings do not survive any hit.
                if suffix == "hurt" && mob.health <= damage {
                    continue;
                }
                // A dragon falls slowly, and the whole server hears it.
                if suffix == "death" && kind == MobKind::EnderDragon {
                    continue;
                }
                let key = voice_name(mob, suffix);
                let hit = live
                    .engine
                    .attacked(
                        id,
                        damage,
                        [0., 64., 0.],
                        DamageCause::Player(observers[0].id),
                    )
                    .unwrap();
                let batches = live.batches(&observers, &hit, &data, 16.).unwrap();
                assert_eq!(batches.len(), 2);
                let expected = sounds[&key]["protocol_id"]
                    .as_i64()
                    .unwrap_or_else(|| panic!("no sound {key}"))
                    as i32;
                let mut previous = None;
                for ((uuid, player, batch), observer) in batches.iter().zip(&observers) {
                    assert_eq!((*uuid, *player), (observer.uuid, observer.id));
                    let packets: Vec<_> = batch.iter().filter(|p| p[0] == 118).collect();
                    assert_eq!(packets.len(), 1, "{key} for {player}");
                    let packet = packets[0];
                    let mut body = &packet[1..];
                    assert_eq!(get_varint(&mut body).unwrap(), expected + 1, "{key}");
                    assert_eq!(
                        get_varint(&mut body).unwrap(),
                        if kind.hostile() { 5 } else { 6 }
                    );
                    assert_eq!(get_varint(&mut body).unwrap(), id);
                    let volume = match kind {
                        MobKind::SulfurCube => 0.8f32,
                        MobKind::EnderDragon => 5.0,
                        _ => 1.0,
                    };
                    assert_eq!(take(&mut body, 4).unwrap(), volume.to_be_bytes());
                    let pitch = f32::from_be_bytes(take(&mut body, 4).unwrap().try_into().unwrap());
                    assert!((0.8..=1.2).contains(&pitch));
                    assert_eq!(body.len(), 8);
                    if let Some(first) = previous {
                        assert_eq!(packet, first, "all observers must hear the same sound");
                    }
                    previous = Some(packet);
                }
                let repeated = live
                    .engine
                    .attacked(
                        id,
                        damage,
                        [0., 64., 0.],
                        DamageCause::Player(observers[0].id),
                    )
                    .unwrap();
                assert!(repeated.is_empty());
                assert!(
                    live.batches(&observers, &repeated, &data, 16.)
                        .unwrap()
                        .is_empty()
                );
            }
        }
    }

    #[test]
    #[ignore = "requires prepared official Minecraft 26.3 data"]
    fn shared_mob_packets_preserve_order_radius_and_departures() {
        let (mut live, data) = tracking_fixture(2);
        let observers = [
            viewer(0, -64., 0.),
            viewer(1, 128., 0.),
            viewer(2, -128.001, 0.),
        ];
        let initial = live.batches(&observers, &[], &data, 128.).unwrap();
        assert_eq!(initial.len(), 2);
        assert_eq!(initial[0].2, initial[1].2);
        assert!(
            live.batches(&observers, &[], &data, 128.)
                .unwrap()
                .is_empty()
        );
        let changes = [
            EntityChange::Health { id: 2, health: 8. },
            EntityChange::Love { id: 1 },
            EntityChange::Health { id: 2, health: 7. },
            EntityChange::Moved {
                id: 1,
                position: [0., 64., 0.],
                yaw: 0.,
                pitch: 0.,
                on_ground: true,
            },
        ];
        let updates = live.batches(&observers, &changes, &data, 128.).unwrap();
        assert_eq!(updates.len(), 2);
        assert_eq!(
            updates[0].2.iter().map(|p| p[0]).collect::<Vec<_>>(),
            [101, 34, 101, 35]
        );
        let leaving = live
            .batches(&[viewer(0, -129., 0.)], &changes, &data, 128.)
            .unwrap();
        assert_eq!(
            leaving[0].2.iter().map(|p| p[0]).collect::<Vec<_>>(),
            [101, 34, 101, 78]
        );
        assert_eq!(live.visible.len(), 1);
        let returned = live
            .batches(&[viewer(0, -128., 0.)], &[], &data, 128.)
            .unwrap();
        assert_eq!(returned.len(), 1);
        assert_eq!(returned[0].2[0][0], 1);
        assert_eq!(live.visible.values().next().unwrap().ids, [1]);
        assert!(std::ptr::eq(
            initial[0].2[0].as_ptr(),
            initial[1].2[0].as_ptr()
        ));
        for (a, b) in updates[0].2.iter().zip(updates[1].2.iter()) {
            assert!(std::ptr::eq(a.as_ptr(), b.as_ptr()));
        }
    }

    #[test]
    #[ignore = "requires prepared official Minecraft 26.3 data"]
    fn login_sync_is_scoped_to_the_session_and_preserves_existing_observers() {
        let (mut live, data) = tracking_fixture(2);
        let existing = viewer(0, 0., 0.);
        let prior = (existing.uuid, existing.id);
        live.batches(std::slice::from_ref(&existing), &[], &data, 128.)
            .unwrap();
        let heads = live.last_head.clone();
        let mut joining = viewer(1, -128., 128.);
        let expected = spawn_packets(live.engine.get(1).unwrap(), &data).unwrap();
        assert_eq!(
            live.synchronize_viewer(&joining, &data, 128.).unwrap(),
            expected
        );
        assert!(
            live.synchronize_viewer(&joining, &data, 128.)
                .unwrap()
                .is_empty()
        );
        joining.position.xyz[2] = 128.01;
        let removal = live.synchronize_viewer(&joining, &data, 128.).unwrap();
        assert_eq!(removal[0], entity_packets::remove_entities(&[1]));
        joining.position.xyz[2] = 128.;
        assert_eq!(
            live.synchronize_viewer(&joining, &data, 128.).unwrap(),
            expected
        );
        let old = (joining.uuid, joining.id);
        joining.id += 100;
        assert_eq!(
            live.synchronize_viewer(&joining, &data, 128.).unwrap(),
            expected
        );
        assert_eq!(live.visible[&prior].ids, [1, 2]);
        assert_eq!(live.last_head, heads);
        let changes = [EntityChange::Love { id: 1 }];
        let next = live
            .batches(&[existing, joining], &changes, &data, 128.)
            .unwrap();
        assert_eq!(next.len(), 2);
        assert!(
            next.iter()
                .all(|(_, _, packets)| packets.len() == 1 && packets[0][0] == 34)
        );
        assert!(!live.visible.contains_key(&old));
    }

    #[test]
    #[ignore = "requires prepared official Minecraft 26.3 data"]
    fn gazes_keep_first_survival_player_and_ignore_creative_observers() {
        let (mut live, _) = tracking_fixture(1);
        let view = shape_view("minecraft:air", &[]);
        let mut observers = [
            viewer(0, 0.5, -4.5),
            viewer(2, 0.5, -4.5),
            viewer(1, 0.5, -4.5),
        ];
        for observer in &mut observers {
            observer.position.pitch = -10.55;
        }
        for attackable in [true, false] {
            live.engine = EntityWorld::new(1, 1).unwrap();
            live.engine
                .spawn(
                    7,
                    Uuid::from_u128(7),
                    MobKind::Enderman,
                    [0.5, 64., 0.5],
                    &view,
                )
                .unwrap();
            let mut targets = observers
                .iter()
                .enumerate()
                .map(|(index, observer)| PlayerTarget {
                    id: observer.id,
                    position: observer.position.xyz,
                    attackable: attackable && index > 0,
                })
                .collect::<Vec<_>>();
            targets.reverse();
            live.update_gazes(&observers, &targets);
            live.engine.tick(&view, &targets);
            assert_eq!(
                live.engine.snapshot().navigation[&7].anger_target,
                attackable.then_some(observers[1].id)
            );
        }
    }

    #[test]
    #[ignore = "requires prepared official Minecraft 26.3 data"]
    fn dense_mob_visibility_matches_direct_selection_including_boundaries() {
        let (mut live, data) = tracking_fixture(16);
        let mut observers: Vec<_> = (0..256)
            .map(|i| viewer(i, (i as f64 - 70.) * 6.25, ((i % 5) as f64 - 2.) * 64.))
            .collect();
        for (i, x) in [-128., -127.9999, -128.0001, -f64::EPSILON, 0., 128.]
            .into_iter()
            .enumerate()
        {
            observers.push(viewer(i + 256, x, 0.));
        }
        for radius in [128., 96., 16., 1.] {
            live.batches(&observers, &[], &data, radius).unwrap();
            for player in &observers {
                let [x, _, z] = player.position.xyz;
                let cell = |v: f64| (v / radius).floor() as i32;
                let expected: Vec<_> = live
                    .engine
                    .entities()
                    .filter(|mob| {
                        let [mx, _, mz] = mob.position;
                        (cell(x - radius)..=cell(x + radius)).contains(&cell(mx))
                            && (cell(z - radius)..=cell(z + radius)).contains(&cell(mz))
                            && (mx - x).abs() <= radius
                            && (mz - z).abs() <= radius
                    })
                    .map(|mob| mob.id)
                    .collect();
                assert_eq!(live.visible[&(player.uuid, player.id)].ids, expected);
            }
        }
    }

    #[test]
    #[ignore = "manual mob visibility measurement, requires prepared data"]
    fn measure_mob_fanout() {
        use std::time::Instant;
        let (mut live, data) = tracking_fixture(250);
        let observers: Vec<_> = (0..5000)
            .map(|i| viewer(i, ((i / 20) % 16) as f64 * 64., (i / 320) as f64 * 64.))
            .collect();
        let changes: Vec<_> = live
            .engine
            .entities()
            .map(|m| EntityChange::Moved {
                id: m.id,
                position: m.position,
                yaw: m.yaw,
                pitch: m.pitch,
                on_ground: m.on_ground,
            })
            .collect();
        let start = Instant::now();
        let initial = live.batches(&observers, &[], &data, 128.).unwrap();
        let spawn = start.elapsed();
        assert_eq!(initial.len(), 5000);
        drop(initial);
        let start = Instant::now();
        assert!(
            live.batches(&observers, &[], &data, 128.)
                .unwrap()
                .is_empty()
        );
        let sync = start.elapsed();
        let start = Instant::now();
        let mut count = 0;
        for _ in 0..3 {
            let updates = live.batches(&observers, &changes, &data, 128.).unwrap();
            assert_eq!(updates.len(), 5000);
            count += updates.iter().map(|(_, _, b)| b.len()).sum::<usize>();
        }
        println!(
            "5000 observers 250 mobs spawn={spawn:?} sync={sync:?} three_updates={:?} packets={count}",
            start.elapsed()
        );
        assert_eq!(count, 320280);
    }

    fn shape_view(state: &str, properties: &[(&str, &str)]) -> ChunkView {
        static BLOCKS: std::sync::OnceLock<Arc<zerqon_blocks::Catalog>> =
            std::sync::OnceLock::new();
        let blocks = Arc::clone(
            BLOCKS.get_or_init(|| Arc::new(zerqon_blocks::Catalog::embedded().unwrap())),
        );
        let id = |name: &str| blocks.resolve(name, &BTreeMap::new()).unwrap().0;
        let palette = zerqon_world::FlatPalette {
            air: id("minecraft:air"),
            bedrock: id("minecraft:bedrock"),
            stone: id("minecraft:stone"),
            dirt: id("minecraft:dirt"),
            grass: id("minecraft:grass_block"),
        };
        let mut chunks = Vec::new();
        for x in -1..=1 {
            for z in -1..=1 {
                chunks.push(Arc::new(Chunk::flat(x, z, palette)));
            }
        }
        let mut center = Chunk::flat(0, 0, palette);
        let properties = properties
            .iter()
            .map(|(key, value)| (key.to_string(), value.to_string()))
            .collect();
        center
            .set_block(1, 64, 1, blocks.resolve(state, &properties).unwrap().0)
            .unwrap();
        chunks.push(Arc::new(center));
        ChunkView::new(chunks, blocks)
    }

    #[test]
    fn hazardous_ground_checks_support_and_properties() {
        assert!(shape_view("minecraft:magma_block", &[]).hazardous_ground(1, 65, 1));
        assert!(!shape_view("minecraft:stone", &[]).hazardous_ground(1, 65, 1));
        for lit in ["true", "false"] {
            assert_eq!(
                shape_view("minecraft:campfire", &[("lit", lit)]).hazardous_ground(1, 64, 1),
                lit == "true"
            );
        }
    }

    #[test]
    fn zombie_detours_around_open_fire_on_a_flat_chunk() {
        let view = shape_view("minecraft:fire", &[]);
        let mut engine = EntityWorld::new(1, 1).unwrap();
        engine
            .spawn(
                9,
                Uuid::from_u128(9),
                MobKind::Zombie,
                [4.5, 64., 1.5],
                &view,
            )
            .unwrap();
        let player = PlayerTarget {
            id: 11,
            position: [-2.5, 64., 1.5],
            attackable: true,
        };
        let mut attacked = false;
        for _ in 0..160 {
            let changes = engine.tick(&view, &[player]);
            let [x, _, z] = engine.get(9).unwrap().position;
            assert!(!(x.floor() == 1.0 && z.floor() == 1.0), "walked into fire");
            attacked |= changes
                .iter()
                .any(|change| matches!(change, EntityChange::AttackPlayer { .. }));
        }
        assert!(attacked);
    }

    #[test]
    fn chunk_view_finds_cave_floors_and_torch_light() {
        let view = shape_view("minecraft:torch", &[]);
        assert_eq!(view.block_light_near(1, 65, 1), 13);
        assert_eq!(view.block_light_near(1, 64, 9), 6);
        assert_eq!(view.block_light_near(15, 64, 15), 0);
        assert_eq!(view.floor_below(6, 70, 6, 24), Some(64.0));
        assert_eq!(view.floor_below(6, 70, 6, 3), None);
    }

    #[test]
    fn chunk_view_uses_fractional_slab_surface_and_real_mob_collision() {
        let view = shape_view("minecraft:oak_slab", &[]);
        assert_eq!(view.surface_height(1, 1), Some(64.5));
        let mut engine = EntityWorld::new(1, 8).unwrap();
        engine
            .spawn(1, Uuid::from_u128(1), MobKind::Pig, [1.5, 64.5, 1.5], &view)
            .unwrap();
        engine.tick(&view, &[]);
        assert_eq!(engine.get(1).unwrap().position[1], 64.5);
        assert!(engine.get(1).unwrap().on_ground);
    }

    #[test]
    fn chunk_view_keeps_shapes_under_water_and_reports_unavailable_chunks() {
        let view = shape_view("minecraft:oak_fence", &[("waterlogged", "true")]);
        assert!(matches!(
            view.block_collision(1, 64, 1),
            BlockCollision::Static(_)
        ));
        assert!(view.water_at(1, 64, 1) && !view.lava_at(1, 64, 1));
        assert_eq!(view.surface_height(1, 1), Some(65.5));
        assert!(matches!(
            view.block_collision(128, 64, 128),
            BlockCollision::Unavailable
        ));
        assert!(matches!(
            view.block_collision(128, -65, 128),
            BlockCollision::Empty
        ));
    }
    #[tokio::test]
    #[ignore = "requires prepared official Minecraft 26.3 data"]
    async fn summon_inside_imported_chunk_does_not_require_unrelated_neighbors() {
        use crate::{
            config::{self, Properties, Settings},
            game_data::BlockResolver,
            runtime::State,
        };
        let directory = tempfile::tempdir().unwrap();
        config::initialize(directory.path()).unwrap();
        let source = directory.path().join("source");
        std::fs::create_dir_all(source.join("dimensions/minecraft/overworld/region")).unwrap();
        std::fs::create_dir_all(source.join("data/minecraft")).unwrap();
        let fixtures = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("crates/zerqon-world/tests/fixtures");
        for (from, to) in [
            ("metadata-level.dat", "level.dat"),
            (
                "metadata-world-gen-settings.dat",
                "data/minecraft/world_gen_settings.dat",
            ),
            ("metadata-game-rules.dat", "data/minecraft/game_rules.dat"),
            (
                "negative-3.mca",
                "dimensions/minecraft/overworld/region/r.-1.-2.mca",
            ),
        ] {
            std::fs::copy(fixtures.join(from), source.join(to)).unwrap();
        }
        let data = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join(".cache/vanilla/26.3");
        let resolver = BlockResolver::load(&data).unwrap();
        zerqon_world::anvil::import_world_blocks(
            &source,
            &directory.path().join("worlds/world"),
            &|name, properties| resolver.resolve(name, properties),
        )
        .unwrap();
        let settings = Settings {
            data_directory: data.to_string_lossy().into_owned(),
            java_plugins: false,
            update_check: false,
            spawn_mobs: false,
            ..Settings::default()
        };
        let (shutdown, _) = tokio::sync::watch::channel(false);
        let state = State::new(
            directory.path(),
            Properties::parse("online-mode=false\nview-distance=1\n").unwrap(),
            settings,
            false,
            shutdown,
            None,
        )
        .await
        .unwrap();
        let mobs = state.mobs.as_ref().unwrap();
        let id = mobs
            .summon(MobKind::Pig, [-8.5, 70.0, -520.5])
            .await
            .unwrap();
        assert_eq!(
            mobs.live.lock().unwrap().engine.get(id).unwrap().position,
            [-8.5, 70.0, -520.5]
        );
        let world = state.world.as_ref().unwrap();
        assert!(World::missing_imported_chunk(
            world.chunk(-2, -34).await.unwrap_err().as_ref()
        ));
    }
    #[tokio::test]
    #[ignore = "requires prepared 26.3 data and owned real vanilla flat-world fixture"]
    async fn console_summon_defaults_to_imported_world_spawn_height() {
        use crate::{
            config::{self, Properties, Settings},
            game_data::BlockResolver,
            runtime::{CommandSource, State},
        };
        let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR"));
        let data = root.join(".cache/vanilla/26.3");
        let source = root.join(".local/vanilla-world-filled/world");
        let directory = tempfile::tempdir().unwrap();
        config::initialize(directory.path()).unwrap();
        let resolver = BlockResolver::load(&data).unwrap();
        zerqon_world::anvil::import_world_blocks(
            &source,
            &directory.path().join("worlds/world"),
            &|name, properties| resolver.resolve(name, properties),
        )
        .unwrap();
        let settings = Settings {
            data_directory: data.to_string_lossy().into_owned(),
            java_plugins: false,
            update_check: false,
            spawn_mobs: false,
            ..Settings::default()
        };
        let (shutdown, _) = tokio::sync::watch::channel(false);
        let state = State::new(
            directory.path(),
            Properties::parse("online-mode=false\nview-distance=1\n").unwrap(),
            settings,
            false,
            shutdown,
            None,
        )
        .await
        .unwrap();
        let spawn = state.world.as_ref().unwrap().spawn();
        assert_eq!(spawn.position[1], -60);
        let replies = state
            .command(CommandSource::Console, "summon pig")
            .await
            .unwrap();
        assert!(
            replies
                .iter()
                .any(|reply| reply.contains("Summoned new Pig")),
            "{replies:?}"
        );
        let live = state.mobs.as_ref().unwrap().live.lock().unwrap();
        let pig = live.engine.entities().next().unwrap();
        assert_eq!(
            pig.position,
            [
                f64::from(spawn.position[0]),
                -60.0,
                f64::from(spawn.position[2])
            ]
        );
    }
    #[tokio::test]
    #[ignore = "requires prepared official Minecraft 26.3 data"]
    async fn failed_tick_save_still_removes_dead_mob_and_retries_dirty_snapshot() {
        use crate::{
            config::{self, Properties, Settings},
            players::Identity,
            runtime::State,
        };
        let directory = tempfile::tempdir().unwrap();
        config::initialize(directory.path()).unwrap();
        let settings = Settings {
            data_directory: std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
                .join(".cache/vanilla/26.3")
                .to_string_lossy()
                .into_owned(),
            java_plugins: false,
            update_check: false,
            spawn_mobs: false,
            ..Settings::default()
        };
        let (shutdown, _) = tokio::sync::watch::channel(false);
        let state = State::new(
            directory.path(),
            Properties::parse("online-mode=false\nview-distance=1\n").unwrap(),
            settings,
            false,
            shutdown,
            None,
        )
        .await
        .unwrap();
        let (sender, mut receiver) = tokio::sync::mpsc::channel(32);
        let (disconnect, _) = tokio::sync::watch::channel(false);
        let player = state
            .players
            .reserve(
                Identity {
                    uuid: Uuid::from_u128(1),
                    name: "Tester".into(),
                    properties: vec![],
                },
                sender,
                disconnect,
            )
            .unwrap();
        player.activate().unwrap();
        let mobs = state.mobs.as_ref().unwrap();
        let id = mobs.summon(MobKind::Pig, [2.5, 64.0, 0.5]).await.unwrap();
        while receiver.try_recv().is_ok() {}
        {
            let mut live = mobs.live.lock().unwrap();
            let mut snapshot = live.engine.snapshot();
            snapshot.entities[0].position[1] = -127.99;
            snapshot.entities[0].velocity[1] = -0.1;
            live.engine = EntityWorld::restore(snapshot, 128).unwrap();
        }
        std::fs::write(&mobs.config.path, b"corrupt snapshot").unwrap();
        assert!(mobs.tick(100).await.is_err());
        let packets: Vec<_> = std::iter::from_fn(|| receiver.try_recv().ok())
            .flatten()
            .collect();
        assert!(
            packets
                .iter()
                .any(|packet| packet.as_ref() == entity_packets::remove_entities(&[id])),
            "death removal was swallowed by snapshot save failure"
        );
        assert!(mobs.live.lock().unwrap().dirty);
        assert!(
            mobs.tick(200).await.is_err(),
            "empty engine skipped retrying dirty snapshot"
        );
        assert_eq!(
            std::fs::read(&mobs.config.path).unwrap(),
            b"corrupt snapshot"
        );
    }
}
