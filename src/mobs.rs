use crate::{
    Result, entity_packets,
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
    time::{Duration, Instant},
};
use uuid::Uuid;
use zerqon_entities::{
    BlockCollision, DamageCause, EntityChange, EntityWorld, Mob, MobKind, MobSound, PlayerTarget,
    RemovalReason, WorldQuery,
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
    explosions: Mutex<Vec<[f64; 3]>>,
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
    last_attack: HashMap<Observer, Instant>,
    arrows: Vec<Arrow>,
    dirty: bool,
}

struct Arrow {
    id: i32,
    owner: i32,
    kind: MobKind,
    position: [f64; 3],
    velocity: [f64; 3],
    age: u16,
    stuck: bool,
    viewers: Vec<Observer>,
}

pub fn display_name(kind: MobKind) -> &'static str {
    match kind {
        MobKind::Pig => "Pig",
        MobKind::Cow => "Cow",
        MobKind::Zombie => "Zombie",
        MobKind::Sheep => "Sheep",
        MobKind::Chicken => "Chicken",
        MobKind::Spider => "Spider",
        MobKind::Creeper => "Creeper",
        MobKind::Skeleton => "Skeleton",
        MobKind::ZombifiedPiglin => "Zombified Piglin",
        MobKind::Enderman => "Enderman",
    }
}

fn sound_name(kind: MobKind, sound: MobSound) -> Option<String> {
    let name = &kind.identifier()["minecraft:".len()..];
    match sound {
        MobSound::Ambient if kind.has_ambient_sound() => {
            Some(format!("minecraft:entity.{name}.ambient"))
        }
        MobSound::Step => match kind {
            MobKind::Creeper | MobKind::Enderman => None,
            MobKind::ZombifiedPiglin => Some("minecraft:entity.zombie.step".into()),
            _ => Some(format!("minecraft:entity.{name}.step")),
        },
        MobSound::Primed => Some("minecraft:entity.creeper.primed".into()),
        MobSound::Shoot => Some("minecraft:entity.skeleton.shoot".into()),
        MobSound::Teleport => Some("minecraft:entity.enderman.teleport".into()),
        MobSound::Stare => Some("minecraft:entity.enderman.stare".into()),
        MobSound::Angry => match kind {
            MobKind::ZombifiedPiglin => Some("minecraft:entity.zombified_piglin.angry".into()),
            MobKind::Enderman => Some("minecraft:entity.enderman.scream".into()),
            _ => None,
        },
        _ => None,
    }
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
    }
}

fn noise() -> f32 {
    (Uuid::new_v4().as_u128() as u32) as f32 / u32::MAX as f32
}

pub fn weapon(item: Option<&str>) -> (f32, f32) {
    let Some(item) = item else {
        return (1.0, 4.0);
    };
    let name = item.strip_prefix("minecraft:").unwrap_or(item);
    let tier = |prefix: &str| -> Option<usize> {
        [
            "wooden",
            "golden",
            "stone",
            "copper",
            "iron",
            "diamond",
            "netherite",
        ]
        .iter()
        .position(|material| prefix == *material)
    };
    let Some((material, tool)) = name.rsplit_once('_') else {
        return match name {
            "trident" => (9.0, 1.1),
            "mace" => (6.0, 0.6),
            _ => (1.0, 4.0),
        };
    };
    let Some(index) = tier(material) else {
        return (1.0, 4.0);
    };
    match tool {
        "sword" => ([4.0, 4.0, 5.0, 5.0, 6.0, 7.0, 8.0][index], 1.6),
        "axe" => (
            [7.0, 7.0, 9.0, 9.0, 9.0, 9.0, 10.0][index],
            [0.8, 1.0, 0.8, 0.8, 0.9, 1.0, 1.0][index],
        ),
        "pickaxe" => ([2.0, 2.0, 3.0, 3.0, 4.0, 5.0, 6.0][index], 1.2),
        "shovel" => ([2.5, 2.5, 3.5, 3.5, 4.5, 5.5, 6.5][index], 1.0),
        "hoe" => (1.0, [1.0, 1.0, 2.0, 2.0, 3.0, 4.0, 4.0][index]),
        _ => (1.0, 4.0),
    }
}

impl Mobs {
    pub(crate) fn active_count(&self) -> Option<usize> {
        self.live.try_lock().ok().map(|live| live.engine.len())
    }

    pub(crate) fn take_explosions(&self) -> Result<Vec<[f64; 3]>> {
        Ok(std::mem::take(
            &mut *self
                .explosions
                .lock()
                .map_err(|_| "mob explosion lock poisoned")?,
        ))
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
    pub(crate) async fn deliver_loot(
        &self,
        drops: &Arc<crate::item_drops::ItemDrops>,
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
        self.world
            .execute(move || {
                let _gameplay = gameplay;
                let mut live = live.lock().map_err(|_| "mob state lock poisoned")?;
                let mut delivered = Vec::new();
                for (&id, drop) in live.engine.pending_loot().iter().take(16) {
                    if !items.deliver_animal(id, *drop)? {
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
    pub(crate) fn blast_targets(&self, center: [f64; 3]) -> Result<Vec<(i32, Uuid)>> {
        let live = self.live.lock().map_err(|_| "mob state lock poisoned")?;
        Ok(live
            .engine
            .entities()
            .filter(|mob| {
                mob.health > 0.0 && crate::blast_damage::within_blast(center, mob.position)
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
                    let dimensions = mob.dimensions();
                    if let Some(effect) =
                        view.effect(center, mob.position, dimensions, dimensions[1] * 0.85)
                    {
                        effects.push((id, effect));
                    }
                }
                if effects.is_empty() {
                    return Ok(Vec::new());
                }
                let before = live.engine.snapshot();
                let mut changes = Vec::new();
                for (id, effect) in effects {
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
        if let Some(id) = engine.entities().map(|mob| mob.id).max() {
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
                last_attack: HashMap::new(),
                arrows: Vec::new(),
                dirty: false,
            })),
            serial: tokio::sync::Mutex::new(()),
            explosions: Mutex::new(Vec::new()),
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
        if observers.is_empty() {
            {
                let mut live = self.live.lock().map_err(|_| "mob state lock poisoned")?;
                live.visible.clear();
                live.last_attack.clear();
            }
            return self.flush_locked().await;
        }
        let natural = self.config.natural_spawning && tick.is_multiple_of(20);
        let no_work = {
            let live = self.live.lock().map_err(|_| "mob state lock poisoned")?;
            live.engine.is_empty()
                && live.arrows.is_empty()
                && !live.dirty
                && live.visible.values().all(|visible| visible.ids.is_empty())
        };
        if no_work && !natural {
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
        let (batches, save_error, explosions) = self
            .world
            .execute(move || {
                let _gameplay = gameplay;
                let view = ChunkView::new(world.cached_chunks()?, blocks);
                let mut live = live.lock().map_err(|_| "mob state lock poisoned")?;
                live.engine
                    .set_peaceful(players.difficulty() == crate::config::Difficulty::Peaceful);
                live.update_gazes(&observers, &targets);
                let mut changes = live.engine.tick_with_food(&view, &targets, &food);
                let overworld = world.dimension == Dimension::Overworld;
                let dark = !overworld || world.dark_outside()?;
                if tick.is_multiple_of(20) {
                    let zombies: Vec<_> = live
                        .engine
                        .entities()
                        .filter(|mob| mob.kind.burns_in_daylight() || mob.kind == MobKind::Enderman)
                        .map(|mob| (mob.id, mob.position))
                        .collect();
                    for (id, pos) in zombies {
                        let [x, y, z] = pos.map(|v| v.floor() as i32);
                        if !view.loaded_at(x, z)
                            || !targets.iter().any(|p| {
                                (p.position[0] - pos[0]).abs() <= radius
                                    && (p.position[2] - pos[2]).abs() <= radius
                            })
                        {
                            continue;
                        }
                        let open = view
                            .surface_height(x, z)
                            .is_some_and(|top| top <= pos[1] + 1.74);
                        let wet = view.water_at(x, y, z)
                            || view.water_at(x, y + 1, z)
                            || (open && world.rain_at(x, z)?);
                        changes.extend(live.engine.zombie_sunlight(id, open && !dark, wet)?);
                    }
                }
                for change in &changes {
                    if let EntityChange::AttackPlayer {
                        attacker,
                        player,
                        damage,
                    } = change
                        && let Some(mob) = live.engine.get(*attacker)
                    {
                        players.mob_attack(
                            *player,
                            mob.position,
                            *damage,
                            (*attacker, display_name(mob.kind), false),
                        )?;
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
                        live.arrows.push(Arrow {
                            id: ids.next()?,
                            owner: *shooter,
                            kind,
                            position: *origin,
                            velocity: *velocity,
                            age: 0,
                            stuck: false,
                            viewers: Vec::new(),
                        });
                    }
                }
                let arrow_packets =
                    live.tick_arrows(&view, &targets, &observers, &data, radius, &players)?;
                for change in &changes {
                    if let EntityChange::PhysicsBlocked { id, reason } = change {
                        tracing::debug!(id,%reason,"Mob physics paused");
                    }
                }
                let mut spawned = false;
                let pairs = live.engine.breeding_pairs();
                if !pairs.is_empty() {
                    let before = live.engine.snapshot();
                    let mut births = Vec::new();
                    for (first, second) in pairs {
                        if let Some(child) =
                            live.engine
                                .breed(first, second, ids.next()?, Uuid::new_v4(), &view)?
                        {
                            births.push(child);
                        }
                    }
                    if !births.is_empty() {
                        persist_mutation(&mut live, &path, before, capacity)?;
                        changes.extend(births);
                    }
                }
                if natural && live.engine.len() < capacity {
                    let id = ids.next()?;
                    if let Some(change) =
                        live.engine
                            .try_natural_spawn(&view, &targets, dark, || (id, Uuid::new_v4()))?
                    {
                        changes.push(change);
                        spawned = true;
                    }
                }
                let explosions: Vec<_> = changes
                    .iter()
                    .filter_map(|change| match change {
                        EntityChange::Exploded { position, .. } => Some(*position),
                        _ => None,
                    })
                    .collect();
                live.dirty = true;
                let save_error = if spawned || !explosions.is_empty() || tick.is_multiple_of(100) {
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
                let mut batches = live.batches(&observers, &changes, &data, radius)?;
                batches.extend(arrow_packets);
                Ok((batches, save_error, explosions))
            })
            .await?;
        self.players.dispatch_batches(batches)?;
        if !explosions.is_empty() {
            self.explosions
                .lock()
                .map_err(|_| "mob explosion lock poisoned")?
                .extend(explosions);
        }
        if let Some(error) = save_error {
            return Err(error.into());
        }
        Ok(())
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
        if position.iter().any(|value| !value.is_finite())
            || position[0].abs() > 29_999_984.0
            || position[2].abs() > 29_999_984.0
            || !(-64.0..=318.0).contains(&position[1])
        {
            return Err("invalid summon coordinates".into());
        }
        let _serial = self.serial.lock().await;
        let gameplay = Arc::clone(&self.gameplay).read_owned().await;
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
        let id = self.ids.next()?;
        let blocks = Arc::clone(&self.blocks);
        let path = self.config.path.clone();
        let capacity = self.config.capacity;
        let radius = self.config.visibility_radius;
        let batches = self
            .world
            .execute(move || {
                let _gameplay = gameplay;
                let view = ChunkView::new(chunks, blocks);
                let mut live = live.lock().map_err(|_| "mob state lock poisoned")?;
                let before = live.engine.snapshot();
                let change = live
                    .engine
                    .spawn(id, Uuid::new_v4(), kind, position, &view)?;
                persist_mutation(&mut live, &path, before, capacity)?;
                live.batches(&observers, &[change], &data, radius)
            })
            .await?;
        self.players.dispatch_batches(batches)?;
        Ok(id)
    }

    pub async fn remove_all(&self, kind: Option<MobKind>) -> Result<usize> {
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
                let ids: Vec<_> = live
                    .engine
                    .entities()
                    .filter(|mob| kind.is_none_or(|kind| mob.kind == kind))
                    .map(|mob| mob.id)
                    .collect();
                if ids.is_empty() {
                    return Ok((0, Vec::new()));
                }
                let before = live.engine.snapshot();
                let mut changes = Vec::with_capacity(ids.len());
                for id in &ids {
                    changes.push(live.engine.remove(*id)?);
                }
                persist_mutation(&mut live, &path, before, capacity)?;
                Ok((
                    ids.len(),
                    live.batches(&observers, &changes, &data, radius)?,
                ))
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
        held: Option<String>,
    ) -> Result<bool> {
        let _serial = self.serial.lock().await;
        let gameplay = Arc::clone(&self.gameplay).read_owned().await;
        let observers = self.players.snapshots()?;
        let attacker_position = observers
            .iter()
            .find(|player| player.uuid == uuid && player.id == player_id)
            .ok_or("attacker is no longer connected")?
            .position;
        let attacker = attacker_position.xyz;
        let (base, speed) = weapon(held.as_deref());
        let players = self.players.clone();
        let live = Arc::clone(&self.live);
        let data = Arc::clone(&self.data);
        let blocks = Arc::clone(&self.blocks);
        let world = Arc::clone(&self.world);
        let path = self.config.path.clone();
        let capacity = self.config.capacity;
        let radius = self.config.visibility_radius;
        let batches = self
            .world
            .execute(move || {
                let _gameplay = gameplay;
                let view = ChunkView::new(world.cached_chunks()?, blocks);
                let mut live = live.lock().map_err(|_| "mob state lock poisoned")?;
                let observer = (uuid, player_id);
                if !live
                    .visible
                    .get(&observer)
                    .is_some_and(|visible| visible.ids.binary_search(&target).is_ok())
                    || !live.engine.reachable_from(target, attacker, &view)
                    || live.engine.get(target).is_none_or(|mob| !mob.alive())
                {
                    return Ok((false, Vec::new()));
                }
                let elapsed = live
                    .last_attack
                    .get(&observer)
                    .map_or(Duration::from_secs(60), Instant::elapsed);
                let ticks = elapsed.as_secs_f32() * 20.0;
                let strength = ((ticks + 0.5) / (20.0 / speed)).clamp(0.0, 1.0);
                let critical = strength > 0.9 && !attacker_position.on_ground;
                let mut amount = base * (0.2 + strength * strength * 0.8);
                if critical {
                    amount *= 1.5;
                }
                let before = live.engine.snapshot();
                let changes = live.engine.attacked(
                    target,
                    amount,
                    attacker,
                    DamageCause::Player(player_id),
                )?;
                persist_mutation(&mut live, &path, before, capacity)?;
                live.last_attack.insert(observer, Instant::now());
                if changes.is_empty() {
                    return Ok((false, live.batches(&observers, &changes, &data, radius)?));
                }
                players.exhaust(uuid, player_id, 0.1)?;
                let sound = if critical {
                    "minecraft:entity.player.attack.crit"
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
                if critical {
                    let mut packet = vec![2];
                    zerqon_protocol::codec::put_varint(target, &mut packet);
                    packet.push(4);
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
    ) -> Result<bool> {
        let _serial = self.serial.lock().await;
        let Some(stack) = inventory.held_stack(hand)? else {
            return Ok(false);
        };
        let item = inventory.item_key(&stack)?;
        let gameplay = Arc::clone(&self.gameplay).read_owned().await;
        if !self.players.is_alive(uuid, player_id)? {
            return Ok(false);
        }
        let actor = self
            .players
            .snapshot_of(uuid)?
            .filter(|p| p.id == player_id)
            .ok_or("Player is no longer connected")?;
        let view = ChunkView::new(self.world.cached_chunks()?, Arc::clone(&self.blocks));
        let mob_id = {
            let live = self.live.lock().map_err(|_| "mob lock poisoned")?;
            let Some(mob) = live.engine.get(target) else {
                return Ok(false);
            };
            let food = mob.kind.eats(&item);
            if !food
                || !mob.can_feed()
                || !live
                    .engine
                    .reachable_from(target, actor.position.xyz, &view)
            {
                return Ok(false);
            }
            mob.uuid
        };
        drop(gameplay);
        inventory.consume_hand(hand, stack).await?;
        let gameplay = Arc::clone(&self.gameplay).read_owned().await;
        let live = Arc::clone(&self.live);
        let path = self.config.path.clone();
        let capacity = self.config.capacity;
        let data = Arc::clone(&self.data);
        let observers = self.players.snapshots()?;
        let radius = self.config.visibility_radius;
        let batches = self
            .world
            .execute(move || {
                let _gameplay = gameplay;
                let mut live = live.lock().map_err(|_| "mob lock poisoned")?;
                if !live.engine.get(target).is_some_and(|m| m.uuid == mob_id) {
                    return Err("Animal is no longer available".into());
                }
                let before = live.engine.snapshot();
                let changes = live.engine.feed(target)?;
                persist_mutation(&mut live, &path, before, capacity)?;
                live.batches(&observers, &changes, &data, radius)
            })
            .await?;
        self.players.dispatch_batches(batches)?;
        Ok(true)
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
        self.last_attack
            .retain(|observer, _| active.contains(observer));

        // Encode each change once. The sequence number restores the original
        // cross-entity order after selecting only an observer's previous IDs.
        let mut events = HashMap::<i32, Vec<(usize, Bytes)>>::new();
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
                EntityChange::Moved { id, .. } => {
                    moved.insert(*id);
                }
                EntityChange::Burning { id, active } => {
                    emit(*id, entity_packets::on_fire(*id, *active))
                }
                EntityChange::Love { id } => emit(*id, entity_packets::entity_event(*id, 18)),
                EntityChange::AgeChanged { id, baby } => {
                    emit(*id, entity_packets::animal_age(*id, *baby))
                }
                EntityChange::Health { id, health } => {
                    emit(*id, entity_packets::mob_health(*id, *health))
                }
                EntityChange::Hurt { id, cause } => {
                    let (name, source) = damage_type(*cause);
                    emit(*id, entity_packets::hurt(*id, name, source));
                    if let Some(mob) = self.engine.get(*id) {
                        emit(*id, entity_packets::entity_motion(*id, mob.velocity)?);
                    }
                }
                EntityChange::Died { id } => emit(*id, entity_packets::entity_event(*id, 3)),
                EntityChange::Removed {
                    id,
                    reason: RemovalReason::Killed,
                    ..
                } => emit(*id, entity_packets::entity_event(*id, 60)),
                EntityChange::Swing { id } => emit(*id, entity_packets::swing(*id)),
                EntityChange::Swell { id, active } => {
                    emit(*id, entity_packets::creeper_swell(*id, *active))
                }
                EntityChange::Aggressive { id, active } => {
                    emit(*id, entity_packets::mob_flags(*id, *active));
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
                    let Some(name) = sound_name(mob.kind, *sound) else {
                        continue;
                    };
                    let (volume, pitch) = match sound {
                        MobSound::Step => (0.15, 1.0),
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
                        MobSound::Ambient => (
                            1.0,
                            (noise() - noise()) * 0.2 + if mob.is_baby() { 1.5 } else { 1.0 },
                        ),
                    };
                    let source = if mob.kind.hostile() { 5 } else { 6 };
                    if let Some(packet) = entity_packets::sound_entity(
                        &name,
                        source,
                        *id,
                        volume,
                        pitch,
                        Uuid::new_v4().as_u128() as i64,
                    ) {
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
                        None => spawn.insert(spawn_packets(mob, data)?),
                    };
                    batch.extend(packets.iter().cloned());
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

    fn tick_arrows(
        &mut self,
        view: &ChunkView,
        targets: &[PlayerTarget],
        observers: &[PlayerSnapshot],
        data: &GameData,
        radius: f64,
        players: &WorldPlayers,
    ) -> Result<Dispatch> {
        let mut packets: HashMap<Observer, Vec<Bytes>> = HashMap::new();
        let arrow_type = data.entity_type("minecraft:arrow");
        let mut remaining = Vec::with_capacity(self.arrows.len());
        for mut arrow in std::mem::take(&mut self.arrows) {
            if arrow.age == 0 {
                let Some(kind) = arrow_type else {
                    continue;
                };
                let spawn: Bytes = entity_packets::add_projectile(
                    arrow.id,
                    Uuid::new_v4(),
                    kind,
                    arrow.position,
                    arrow.velocity,
                    arrow.owner,
                )?
                .into();
                for player in observers {
                    if (player.position.xyz[0] - arrow.position[0]).abs() <= radius
                        && (player.position.xyz[2] - arrow.position[2]).abs() <= radius
                    {
                        let observer = (player.uuid, player.id);
                        arrow.viewers.push(observer);
                        packets.entry(observer).or_default().push(spawn.clone());
                    }
                }
            }
            arrow.age = arrow.age.saturating_add(1);
            let mut removed = arrow.age > if arrow.stuck { 600 } else { 200 };
            if arrow.stuck {
                if arrow.age.is_multiple_of(20) && !point_blocked(view, arrow.position) {
                    removed = true;
                }
            } else if !removed {
                let start = arrow.position;
                let end = [
                    start[0] + arrow.velocity[0],
                    start[1] + arrow.velocity[1],
                    start[2] + arrow.velocity[2],
                ];
                let hit_player = targets
                    .iter()
                    .filter_map(|player| {
                        segment_box(start, end, player.position).map(|t| (t, player))
                    })
                    .min_by(|a, b| a.0.total_cmp(&b.0));
                let length = arrow.velocity.iter().map(|v| v * v).sum::<f64>().sqrt();
                let steps = (length / 0.1).ceil().max(1.0) as usize;
                let mut block_hit = None;
                for step in 1..=steps {
                    let t = step as f64 / steps as f64;
                    let point = [
                        start[0] + arrow.velocity[0] * t,
                        start[1] + arrow.velocity[1] * t,
                        start[2] + arrow.velocity[2] * t,
                    ];
                    if point_blocked(view, point) {
                        let back = (step - 1) as f64 / steps as f64;
                        block_hit = Some((
                            t,
                            [
                                start[0] + arrow.velocity[0] * back,
                                start[1] + arrow.velocity[1] * back,
                                start[2] + arrow.velocity[2] * back,
                            ],
                        ));
                        break;
                    }
                }
                match (hit_player, block_hit) {
                    (Some((t, player)), block) if block.is_none_or(|(b, _)| t <= b) => {
                        if player.attackable {
                            let damage = (length as f32 * 2.0).ceil().clamp(1.0, 20.0);
                            players.mob_attack(
                                player.id,
                                [
                                    start[0] - arrow.velocity[0],
                                    start[1],
                                    start[2] - arrow.velocity[2],
                                ],
                                damage,
                                (arrow.owner, display_name(arrow.kind), true),
                            )?;
                        }
                        removed = true;
                    }
                    (_, Some((_, point))) => {
                        arrow.position = point;
                        arrow.velocity = [0.0; 3];
                        arrow.stuck = true;
                        arrow.age = 1;
                        let sync: Bytes =
                            entity_packets::position_sync(arrow.id, point, 0.0, 0.0, false).into();
                        let ground: Bytes = entity_packets::arrow_in_ground(arrow.id).into();
                        let sound = entity_packets::sound_entity(
                            "minecraft:entity.arrow.hit",
                            5,
                            arrow.id,
                            1.0,
                            1.2 / (noise() * 0.2 + 0.9),
                            Uuid::new_v4().as_u128() as i64,
                        );
                        for viewer in &arrow.viewers {
                            let batch = packets.entry(*viewer).or_default();
                            batch.push(sync.clone());
                            batch.push(ground.clone());
                            if let Some(sound) = &sound {
                                batch.push(sound.clone().into());
                            }
                        }
                    }
                    _ => {
                        arrow.position = end;
                        arrow.velocity = arrow.velocity.map(|v| v * 0.99);
                        arrow.velocity[1] -= 0.05;
                        if !arrow.position.iter().all(|v| v.is_finite())
                            || arrow.position[1] < -128.0
                        {
                            removed = true;
                        }
                    }
                }
            }
            if removed {
                let packet: Bytes = entity_packets::remove_entities(&[arrow.id]).into();
                for viewer in &arrow.viewers {
                    packets.entry(*viewer).or_default().push(packet.clone());
                }
            } else {
                remaining.push(arrow);
            }
        }
        self.arrows = remaining;
        Ok(packets
            .into_iter()
            .map(|((uuid, id), batch)| (uuid, id, batch.into()))
            .collect())
    }
}

fn head_angle(yaw: f32) -> u8 {
    (yaw * 256.0 / 360.0).floor() as i32 as u8
}

fn point_blocked(view: &ChunkView, point: [f64; 3]) -> bool {
    let cell = point.map(|v| v.floor() as i32);
    match view.block_collision(cell[0], cell[1], cell[2]) {
        BlockCollision::Empty => false,
        BlockCollision::Full | BlockCollision::Unavailable | BlockCollision::Unsupported => true,
        BlockCollision::Static(boxes) => {
            let local = [
                point[0] - f64::from(cell[0]),
                point[1] - f64::from(cell[1]),
                point[2] - f64::from(cell[2]),
            ];
            boxes.iter().any(|bounds| {
                (0..3).all(|axis| (bounds.min[axis]..=bounds.max[axis]).contains(&local[axis]))
            })
        }
    }
}

fn segment_box(start: [f64; 3], end: [f64; 3], feet: [f64; 3]) -> Option<f64> {
    let min = [feet[0] - 0.55, feet[1] - 0.25, feet[2] - 0.55];
    let max = [feet[0] + 0.55, feet[1] + 2.05, feet[2] + 0.55];
    let mut low = 0.0_f64;
    let mut high = 1.0_f64;
    for axis in 0..3 {
        let delta = end[axis] - start[axis];
        if delta.abs() < 1e-9 {
            if start[axis] < min[axis] || start[axis] > max[axis] {
                return None;
            }
        } else {
            let a = (min[axis] - start[axis]) / delta;
            let b = (max[axis] - start[axis]) / delta;
            low = low.max(a.min(b));
            high = high.min(a.max(b));
            if low > high {
                return None;
            }
        }
    }
    Some(low)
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
    if !mob.kind.hostile() {
        packets.push(entity_packets::animal_age(mob.id, mob.is_baby()).into());
    }
    if mob.fire_ticks > 0 {
        packets.push(entity_packets::on_fire(mob.id, true).into());
    }
    packets.push(entity_packets::head_rotation(mob.id, mob.head_yaw).into());
    let weapon = match mob.kind {
        MobKind::Skeleton => Some("minecraft:bow"),
        MobKind::ZombifiedPiglin => Some("minecraft:golden_sword"),
        _ => None,
    };
    if let Some(weapon) = weapon
        && let Some(packet) = entity_packets::main_hand(mob.id, weapon)
    {
        packets.push(packet.into());
    }
    if mob.aggressive {
        packets.push(entity_packets::mob_flags(mob.id, true).into());
        if mob.kind == MobKind::Enderman {
            packets.push(entity_packets::enderman_creepy(mob.id, true).into());
        }
    }
    if mob.kind == MobKind::Creeper && mob.fuse > 0 {
        packets.push(entity_packets::creeper_swell(mob.id, true).into());
    }
    if mob.draw_ticks > 0 {
        packets.push(entity_packets::using_item(mob.id, 1).into());
    }
    Ok(packets.into())
}

struct ChunkView {
    chunks: HashMap<(i32, i32), Arc<Chunk>>,
    blocks: Arc<zerqon_blocks::Catalog>,
}
impl ChunkView {
    fn new(chunks: Vec<Arc<Chunk>>, blocks: Arc<zerqon_blocks::Catalog>) -> Self {
        Self {
            chunks: chunks
                .into_iter()
                .map(|chunk| ((chunk.x, chunk.z), chunk))
                .collect(),
            blocks,
        }
    }
}
impl WorldQuery for ChunkView {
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

    fn water_at(&self, x: i32, y: i32, z: i32) -> bool {
        self.chunks
            .get(&(x.div_euclid(16), z.div_euclid(16)))
            .and_then(|c| c.get_block(x.rem_euclid(16) as u8, y, z.rem_euclid(16) as u8))
            .and_then(|id| self.blocks.state(zerqon_blocks::StateId(id)).ok())
            .is_some_and(|state| state.key() == "minecraft:water")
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
        if state.has_fluid() && state.key() != "minecraft:water" {
            return BlockCollision::Unsupported;
        }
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
mod tests {
    use super::*;
    fn tracking_fixture(count: usize) -> (LiveMobs, GameData) {
        struct Floor;
        impl WorldQuery for Floor {
            fn block_solid(&self, _: i32, y: i32, _: i32) -> bool {
                y < 64
            }
            fn surface_y(&self, _: i32, _: i32) -> Option<i32> {
                Some(64)
            }
        }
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
                last_attack: HashMap::new(),
                arrows: Vec::new(),
                dirty: false,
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
        live.last_attack.insert(prior, Instant::now());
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
        assert!(live.last_attack.contains_key(&prior));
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
    fn chunk_view_refuses_fluid_physics_and_reports_unavailable_chunks() {
        let view = shape_view("minecraft:oak_fence", &[("waterlogged", "true")]);
        assert!(matches!(
            view.block_collision(1, 64, 1),
            BlockCollision::Unsupported
        ));
        assert_eq!(view.surface_height(1, 1), None);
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
                .any(|reply| reply.contains("Summoned minecraft:pig")),
            "{replies:?}"
        );
        let live = state.mobs.as_ref().unwrap().live.lock().unwrap();
        let pig = live.engine.entities().next().unwrap();
        assert_eq!(
            pig.position,
            [
                f64::from(spawn.position[0]) + 0.5,
                -60.0,
                f64::from(spawn.position[2]) + 0.5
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
