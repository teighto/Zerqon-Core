use crate::{
    Result,
    blast_blocks::{Area, Ruins, Terms},
    blast_damage::BlastDamage,
    entity_packets,
    game_data::GameData,
    item_drops::{DropLease, ItemDrops, ItemsFull},
    players::{EntityIds, PacketBatch, PlayerSnapshot, WorldPlayers},
    runtime::{BulkEditConflict, State, World, bulk::BulkDrops, paper::PaperLink, rules::Rule},
    tnt_packets,
    tnt_physics::{Body, Terrain},
};
use bytes::Bytes;
use std::{
    collections::{BTreeMap, BTreeSet, HashMap},
    sync::{
        Arc, OnceLock,
        atomic::{AtomicU64, AtomicUsize, Ordering},
    },
};
use tokio::sync::{Mutex, OwnedMutexGuard};
use uuid::Uuid;
use zerqon_blocks::Position;

const MAX_ACTIVE: usize = 4096;
const FUSE: u16 = 80;
/// The largest power that plugins can give to an explosion.
const MAX_POWER: f64 = 100.0;
const RANGE: f64 = 64.0;
type Observer = (Uuid, i32);

pub(crate) struct IgnitionReservation {
    service: Arc<TntService>,
    live: OwnedMutexGuard<Live>,
    prepared: Vec<Primed>,
}

impl IgnitionReservation {
    pub(crate) fn has_room(&self, count: usize) -> bool {
        self.live.active.len() + self.prepared.len() + count <= MAX_ACTIVE
    }

    pub(crate) fn stage(&mut self, position: [i32; 3]) -> Result<()> {
        if self.live.active.len() + self.prepared.len() >= MAX_ACTIVE {
            return Err("TNT active limit reached".into());
        }
        self.prepared.push(self.service.primed(position, FUSE)?);
        Ok(())
    }

    pub(crate) fn publish(mut self) -> Result<()> {
        if self.prepared.is_empty() {
            return Err("TNT ignition was not prepared".into());
        }
        for entity in std::mem::take(&mut self.prepared) {
            self.publish_one(entity)?;
        }
        Ok(())
    }

    fn publish_one(&mut self, entity: Primed) -> Result<()> {
        // Every way to light TNT uses the same fuse. Only the committed
        // change plays the sound, never a later resync.
        let sound = entity_packets::sound_entity(
            "minecraft:entity.tnt.primed",
            4, // BLOCKS
            entity.id,
            1.0,
            1.0,
            entity.uuid.as_u128() as i64,
        )
        .map(|packet| (entity.id, Bytes::from(packet)));
        self.live.active.insert(entity.id, entity);
        self.service.counters(&self.live);
        self.service.synchronize(&mut self.live, false, sound)
    }
}

#[derive(Clone)]
struct Primed {
    id: i32,
    uuid: Uuid,
    body: Body,
    fuse: u16,
    paused: bool,
    motion_changed: bool,
}
impl Primed {
    /// This TNT as Bukkit plugins read it.
    fn plugin_view(&self) -> serde_json::Value {
        let ([x, y, z], [dx, dy, dz]) = (self.body.position, self.body.velocity);
        serde_json::json!({
            "uuid": self.uuid, "id": self.id, "type": "minecraft:tnt",
            "x": x, "y": y, "z": z, "motion_x": dx, "motion_y": dy, "motion_z": dz,
            "on_ground": self.body.on_ground, "fuse": self.fuse,
            "width": 0.98, "height": 0.98,
        })
    }

    fn client_velocity(&self) -> [f64; 3] {
        if self.paused || self.fuse == 0 {
            [0.; 3]
        } else {
            self.body.velocity
        }
    }

    fn metadata(&self) -> Bytes {
        if self.paused || self.fuse == 0 {
            tnt_packets::motion_metadata(self.id, self.fuse.max(20), true).into()
        } else {
            tnt_packets::metadata(self.id, self.fuse).into()
        }
    }

    fn position(&self) -> [f64; 3] {
        self.body.position
    }
}

#[derive(Default)]
struct Live {
    active: BTreeMap<i32, Primed>,
    visible: HashMap<Observer, BTreeSet<i32>>,
    load_cursor: usize,
    /// The last explosion had no room for the items of a container.
    crowded: bool,
}

pub struct TntService {
    world: Arc<World>,
    players: WorldPlayers,
    data: Arc<GameData>,
    ids: Arc<EntityIds>,
    blocks: Arc<zerqon_blocks::Catalog>,
    damage: Arc<BlastDamage>,
    type_id: i32,
    explosions_per_tick: usize,
    drops: Option<(Arc<ItemDrops>, Arc<zerqon_inventory::ItemCatalog>)>,
    plugins: OnceLock<Arc<PaperLink>>,
    live: Arc<Mutex<Live>>,
    active: AtomicUsize,
    ready: AtomicUsize,
    detonated: AtomicU64,
    destroyed: AtomicU64,
    paused: AtomicUsize,
}

impl TntService {
    /// Primed TNT as Bukkit plugins read it.
    pub(crate) async fn plugin_view(&self) -> crate::Result<Vec<serde_json::Value>> {
        let live = self.live.lock().await;
        Ok(live.active.values().map(Primed::plugin_view).collect())
    }

    /// Lets Bukkit plugins decide about explosions.
    pub(crate) fn connect(&self, state: Arc<PaperLink>) {
        // A second call would name the same server.
        let _ = self.plugins.set(state);
    }

    fn plugins(&self, event: &str) -> Option<Arc<State>> {
        let state = self.plugins.get()?.state()?;
        state.paper_wants(event).then_some(state)
    }

    /// The bridge looks an entity up in its world.
    fn placed(&self, entity: &serde_json::Value) -> serde_json::Value {
        let mut entity = entity.clone();
        if !entity.is_null() {
            entity["dimension"] = self.world.dimension.key().into();
        }
        entity
    }

    /// The explosion after plugins had a look at it, or nothing if one of them
    /// stopped it.
    async fn prime(&self, mut blast: Blast, entity: &serde_json::Value) -> Option<Blast> {
        let Some(state) = self
            .plugins("explosion_prime")
            .filter(|_| !entity.is_null())
        else {
            return Some(blast);
        };
        let verdict = state
            .paper_asks(serde_json::json!({
                "event": "explosion_prime", "entity": self.placed(entity),
                "dimension": self.world.dimension.key(), "power": blast.power, "fire": blast.fire,
            }))
            .await;
        if let Some(change) = verdict.explosion {
            if let Some(power) = change["power"].as_f64().filter(|power| power.is_finite()) {
                blast.power = power.clamp(0.0, MAX_POWER) as f32;
            }
            blast.fire = change["fire"].as_bool().unwrap_or(blast.fire);
        }
        (!verdict.cancelled).then_some(blast)
    }

    /// Lets plugins change which blocks break. False if they stop it all.
    async fn ask(
        &self,
        terms: &mut Terms,
        broken: &mut BTreeSet<Position>,
        entity: &serde_json::Value,
    ) -> bool {
        let Some(state) = self.plugins("explosion") else {
            return true;
        };
        let blocks: Vec<_> = broken.iter().map(|at| [at.x, at.y, at.z]).collect();
        let [x, y, z] = terms.center;
        let verdict = state
            .paper_asks(serde_json::json!({
                "event": "explosion", "dimension": self.world.dimension.key(),
                "entity": self.placed(entity),
                "x": x, "y": y, "z": z, "blocks": blocks,
                "yield": terms.decay.map_or(1.0, f32::recip), "decay": terms.decay.is_some(),
            }))
            .await;
        if let Some(change) = verdict.explosion {
            if let Ok(blocks) = serde_json::from_value::<Vec<[i32; 3]>>(change["blocks"].clone()) {
                *broken = blocks
                    .into_iter()
                    .map(|[x, y, z]| Position::new(x, y, z))
                    .collect();
            }
            if let Some(share) = change["yield"].as_f64() {
                terms.decay = (share < 1.0).then(|| share.max(0.0).recip() as f32);
            }
        }
        !verdict.cancelled
    }

    pub fn new(
        world: Arc<World>,
        players: WorldPlayers,
        data: Arc<GameData>,
        ids: Arc<EntityIds>,
        explosions_per_tick: usize,
        blocks: Arc<zerqon_blocks::Catalog>,
        damage: Arc<BlastDamage>,
    ) -> Result<Self> {
        if !(1..=MAX_ACTIVE).contains(&explosions_per_tick) {
            return Err("TNT explosions per tick must be 1..4096".into());
        }
        data.default_block_state("minecraft:tnt")
            .ok_or("TNT state missing from registry")?;
        let type_id = data
            .entity_type("minecraft:tnt")
            .ok_or("TNT entity missing from registry")?;
        Ok(Self {
            world,
            players,
            data,
            ids,
            blocks,
            damage,
            type_id,
            explosions_per_tick,
            drops: None,
            plugins: OnceLock::new(),
            live: Arc::new(Mutex::new(Live::default())),
            active: AtomicUsize::new(0),
            ready: AtomicUsize::new(0),
            detonated: AtomicU64::new(0),
            destroyed: AtomicU64::new(0),
            paused: AtomicUsize::new(0),
        })
    }

    /// Broken blocks leave their items here. Without it they leave nothing.
    pub(crate) fn dropping(
        mut self,
        drops: Option<Arc<ItemDrops>>,
        items: Option<Arc<zerqon_inventory::ItemCatalog>>,
    ) -> Self {
        self.drops = drops.zip(items);
        self
    }

    pub fn status(&self) -> String {
        format!(
            "TNT: active={} ready={} detonated={} per_tick={} blocks_changed={} paused={} capacity={MAX_ACTIVE}",
            self.active.load(Ordering::Relaxed),
            self.ready.load(Ordering::Relaxed),
            self.detonated.load(Ordering::Relaxed),
            self.explosions_per_tick,
            self.destroyed.load(Ordering::Relaxed),
            self.paused.load(Ordering::Relaxed)
        )
    }

    pub(crate) async fn reserve_ignition(self: &Arc<Self>) -> Result<IgnitionReservation> {
        self.world.check_available()?;
        Ok(IgnitionReservation {
            service: Arc::clone(self),
            live: Arc::clone(&self.live).lock_owned().await,
            prepared: Vec::new(),
        })
    }

    /// Removes primed TNT by entity number.
    pub(crate) async fn remove(&self, ids: &std::collections::BTreeSet<i32>) -> Result<usize> {
        let mut live = self.live.lock().await;
        let before = live.active.len();
        live.active.retain(|id, _| !ids.contains(id));
        let count = before - live.active.len();
        if count > 0 {
            self.counters(&live);
            self.synchronize(&mut live, false, None)?;
        }
        Ok(count)
    }

    pub(crate) async fn summon(&self, position: [f64; 3], fuse: u16) -> Result<i32> {
        if !position
            .iter()
            .all(|value| value.is_finite() && value.abs() < 30_000_000.0)
        {
            return Err("TNT position is outside the world".into());
        }
        self.world.check_available()?;
        let mut live = self.live.lock().await;
        if live.active.len() >= MAX_ACTIVE {
            return Err("TNT active limit reached".into());
        }
        let mut entity = self.primed(position.map(|value| value.floor() as i32), fuse)?;
        entity.body.position = position;
        if fuse == 0 {
            entity.body.velocity = [0.; 3];
        }
        let id = entity.id;
        live.active.insert(id, entity);
        self.counters(&live);
        self.synchronize(&mut live, false, None)?;
        Ok(id)
    }

    pub async fn tick(&self, tick: u64) -> Result<()> {
        let due: Vec<_> = {
            let mut live = self.live.lock().await;
            if live.active.is_empty() && live.visible.is_empty() {
                return Ok(());
            }
            self.world.check_available()?;
            self.advance(&mut live).await?;
            live.active
                .values()
                .filter(|entity| entity.fuse == 0 && !entity.paused)
                .take(self.explosions_per_tick)
                .cloned()
                .collect()
        };
        let mut effects = Vec::with_capacity(due.len());
        for entity in due {
            let center = entity.body.explosion_center();
            let view = entity.plugin_view();
            let Some(blast) = self.prime(Blast::TNT, &view).await else {
                self.live.lock().await.active.remove(&entity.id);
                continue;
            };
            if let Some(Burst::Seen(reached)) =
                self.burst(center, blast, Some(entity.id), &view).await?
            {
                let packet = Bytes::from(tnt_packets::explosion(center, blast.power, reached));
                effects.push((entity, packet));
            }
        }
        let mut live = self.live.lock().await;
        self.counters(&live);
        let batches = self
            .players
            .snapshots()?
            .into_iter()
            .filter_map(|player| {
                let packets: Vec<_> = effects
                    .iter()
                    .filter(|(entity, _)| nearby(&player, entity))
                    .map(|(_, packet)| packet.clone())
                    .collect();
                (!packets.is_empty()).then_some((
                    player.uuid,
                    player.id,
                    PacketBatch::from(packets),
                ))
            })
            .collect();
        self.players.dispatch_batches(batches)?;
        self.synchronize(&mut live, tick.is_multiple_of(10), None)
    }

    fn primed(&self, block: [i32; 3], fuse: u16) -> Result<Primed> {
        let uuid = Uuid::new_v4();
        let random =
            ((uuid.as_u128() as u64 & 0x3fff_ffff_ffff_ffff) >> 9) as f64 / (1u64 << 53) as f64;
        let angle = random * f64::from(std::f32::consts::TAU);
        Ok(Primed {
            id: self.ids.next()?,
            uuid,
            body: Body {
                position: [
                    f64::from(block[0]) + 0.5,
                    f64::from(block[1]),
                    f64::from(block[2]) + 0.5,
                ],
                velocity: [-angle.sin() * 0.02, f64::from(0.2f32), -angle.cos() * 0.02],
                on_ground: false,
            },
            fuse,
            paused: false,
            motion_changed: false,
        })
    }

    async fn advance(&self, live: &mut Live) -> Result<()> {
        let keys: Vec<_> = live
            .active
            .values()
            .filter(|entity| entity.fuse > 0)
            .flat_map(|entity| {
                let swept = entity.body.swept();
                let min = [
                    (swept.min[0].floor() as i32 - 1).div_euclid(16),
                    (swept.min[2].floor() as i32 - 1).div_euclid(16),
                ];
                let max = [
                    (swept.max[0].ceil() as i32).div_euclid(16),
                    (swept.max[2].ceil() as i32).div_euclid(16),
                ];
                (min[0]..=max[0]).flat_map(move |x| (min[1]..=max[1]).map(move |z| (x, z)))
            })
            .collect::<BTreeSet<_>>()
            .into_iter()
            .collect();
        let gameplay = self.world.gameplay_read().await;
        self.world.check_available()?;
        let mut chunks: HashMap<_, _> = self
            .world
            .cached_chunks()?
            .into_iter()
            .filter(|chunk| keys.binary_search(&(chunk.x, chunk.z)).is_ok())
            .map(|chunk| ((chunk.x, chunk.z), chunk))
            .collect();
        let mut loaded = Vec::new();
        if !keys.is_empty() {
            for offset in 0..keys.len().min(256) {
                let (x, z) = keys[(live.load_cursor + offset) % keys.len()];
                if !chunks.contains_key(&(x, z)) {
                    match self.world.chunk(x, z).await {
                        Ok(chunk) => loaded.push(chunk),
                        Err(error) if World::missing_imported_chunk(error.as_ref()) => {}
                        Err(error) => return Err(error),
                    }
                }
            }
            live.load_cursor = (live.load_cursor + 256) % keys.len();
        }
        chunks.extend(loaded.into_iter().map(|chunk| ((chunk.x, chunk.z), chunk)));
        let terrain = Terrain {
            chunks,
            catalog: Arc::clone(&self.blocks),
        };
        let bodies: Vec<_> = live
            .active
            .values()
            .filter(|entity| entity.fuse > 0)
            .map(|entity| (entity.id, entity.body))
            .collect();
        let motions = self
            .world
            .execute(move || {
                let _gameplay = gameplay;
                let mut scratch = Vec::new();
                bodies
                    .into_iter()
                    .map(
                        |(id, mut body)| match terrain.step(&mut body, &mut scratch) {
                            Ok(()) => Ok((id, Some(body))),
                            Err(
                                zerqon_entities::PhysicsError::Unavailable(_)
                                | zerqon_entities::PhysicsError::Unsupported(_)
                                | zerqon_entities::PhysicsError::Limit,
                            ) => Ok((id, None)),
                            Err(error) => Err(error.into()),
                        },
                    )
                    .collect::<Result<Vec<_>>>()
            })
            .await?;
        let mut paused = 0;
        for (id, motion) in motions {
            if let Some(entity) = live.active.get_mut(&id) {
                if let Some(body) = motion {
                    entity.motion_changed |= entity.paused
                        || entity.fuse == 1
                        || entity.body.on_ground != body.on_ground
                        || entity.body.velocity.iter().any(|speed| speed.abs() > 0.5)
                        || [0, 2].into_iter().any(|axis| {
                            entity.body.velocity[axis] != 0.0 && body.velocity[axis] == 0.0
                        });
                    entity.body = body;
                    entity.fuse = entity.fuse.saturating_sub(1);
                    entity.paused = false;
                } else {
                    paused += 1;
                    entity.motion_changed |= !entity.paused;
                    entity.paused = true;
                }
            }
        }
        live.active
            .retain(|_, entity| entity.body.position[1] >= f64::from(zerqon_world::MIN_Y - 64));
        self.paused.store(paused, Ordering::Relaxed);
        Ok(())
    }

    /// An explosion without a TNT block, such as that of a creeper. The entity
    /// that caused it, or null, is told to plugins.
    pub(crate) async fn explode(
        &self,
        center: [f64; 3],
        blast: Blast,
        entity: &serde_json::Value,
    ) -> Result<()> {
        if !blast.power.is_finite() || blast.power < 0.0 {
            return Err("invalid explosion power".into());
        }
        // Plugins do not have to agree to what one of them did itself.
        let asked = match blast.source {
            Source::Plugin => Some(blast),
            _ => self.prime(blast, entity).await,
        };
        let Some(blast) = asked else {
            return Ok(());
        };
        let mut changed = None;
        // The world may change between reading it and breaking it.
        for _ in 0..3 {
            changed = self.burst(center, blast, None, entity).await?;
            if changed.is_some() {
                break;
            }
        }
        let Burst::Seen(changed) =
            changed.ok_or("The world around the explosion keeps changing")?
        else {
            return Ok(());
        };
        let packet = Bytes::from(tnt_packets::explosion(center, blast.power, changed));
        let batches = self
            .players
            .snapshots()?
            .into_iter()
            .filter(|player| {
                [0, 2]
                    .into_iter()
                    .all(|axis| (player.position.xyz[axis] - center[axis]).abs() <= RANGE)
            })
            .map(|player| (player.uuid, player.id, vec![packet.clone()]))
            .collect();
        self.players.dispatch_batches(batches)?;
        let mut live = self.live.lock().await;
        self.counters(&live);
        self.synchronize(&mut live, false, None)
    }

    /// Which blocks break, and what they leave.
    async fn plan(
        &self,
        center: [f64; 3],
        blast: Blast,
        crowded: bool,
        entity: &serde_json::Value,
    ) -> Result<Ruins> {
        let rules = self.players.rules();
        let (breaks, decay) = match blast.source {
            Source::Tnt | Source::Cart => (true, rules.enabled(Rule::TntDecay)),
            Source::Mob => (
                rules.enabled(Rule::MobGriefing),
                rules.enabled(Rule::MobDecay),
            ),
            Source::Block => (true, rules.enabled(Rule::BlockDecay)),
            Source::Plugin => (true, false),
        };
        if !blast.breaks || !breaks || blast.power <= 0.0 {
            return Ok(Ruins::default());
        }
        let terms = Terms {
            center,
            power: blast.power,
            fire: blast.fire,
            decay: decay.then_some(blast.power),
            drops: rules.enabled(Rule::BlockDrops),
            spare_containers: crowded,
            spare_rails: blast.source == Source::Cart,
        };
        let area = Area::load(
            &self.world,
            Arc::clone(&self.blocks),
            Arc::clone(&self.data),
            self.drops.as_ref().map(|(_, items)| Arc::clone(items)),
            center,
            blast.power,
        )
        .await?;
        let (area, mut hit, mut terms) = self
            .world
            .execute(move || {
                let hit = area.hit(&terms, &mut crate::loot::Dice::random());
                Ok((area, hit, terms))
            })
            .await?;
        if !self.ask(&mut terms, &mut hit.broken, entity).await {
            return Ok(Ruins {
                silent: true,
                ..Ruins::default()
            });
        }
        let mut ruins = self
            .world
            .execute(move || area.ruin(hit, &terms, &mut crate::loot::Dice::random()))
            .await?;
        // One transaction holds a limited number of chunks. Only the largest
        // craters at a corner come near it, and lose their outermost blocks.
        let mut chunks: Vec<_> = ruins
            .edits
            .iter()
            .map(|(at, ..)| (at[0].div_euclid(16), at[2].div_euclid(16)))
            .collect::<BTreeSet<_>>()
            .into_iter()
            .collect();
        if chunks.len() > crate::runtime::bulk::MAX_EDIT_CHUNKS {
            chunks.sort_by_key(|(x, z)| {
                let far = |chunk: i32, axis: usize| {
                    (f64::from(chunk * 16 + 8) - center[axis]).powi(2) as i64
                };
                far(*x, 0) + far(*z, 2)
            });
            let near = &chunks[..crate::runtime::bulk::MAX_EDIT_CHUNKS];
            let kept = |at: &[i32; 3]| near.contains(&(at[0].div_euclid(16), at[2].div_euclid(16)));
            ruins.edits.retain(|(at, ..)| kept(at));
            ruins.lit.retain(kept);
            ruins.items.retain(|(at, _)| kept(at));
        }
        Ok(ruins)
    }

    /// Returns nothing if the world changed meanwhile and the explosion has to
    /// be tried again.
    async fn burst(
        &self,
        center: [f64; 3],
        blast: Blast,
        source: Option<i32>,
        entity: &serde_json::Value,
    ) -> Result<Option<Burst>> {
        let crowded = self.live.lock().await.crowded;
        let ruins = self.plan(center, blast, crowded, entity).await?;
        // Item drops come before primed TNT, in the order that players use.
        let lease = match &self.drops {
            Some((drops, _)) => Some(drops.reserve().await?),
            None => None,
        };
        let mut live = self.live.lock().await;
        if source.is_some_and(|id| !live.active.contains_key(&id)) {
            return Ok(None);
        }
        let free = MAX_ACTIVE
            .saturating_sub(live.active.len())
            .saturating_add(usize::from(source.is_some()));
        let mut edits = ruins.edits;
        let mut chain = Vec::new();
        for position in ruins.lit {
            if !self.players.rules().enabled(Rule::TntExplodes) {
                continue;
            }
            if chain.len() == free {
                edits.retain(|edit| edit.0 != position);
                continue;
            }
            let mut primed = self.primed(position, FUSE)?;
            // Use different random bits from the launch angle, not a
            // pattern fixed to the coordinates of the TNT blocks.
            primed.fuse = FUSE / 8 + ((primed.uuid.as_u128() >> 96) % u128::from(FUSE / 4)) as u16;
            chain.push(primed);
        }
        let reach = f64::from(blast.power) * 2.0;
        // Exposure must see the terrain before destruction. TNT blocks
        // primed by this blast only participate in subsequent explosions.
        let targets: Vec<_> = live
            .active
            .values()
            .filter(|other| {
                other.fuse > 0 && crate::blast_damage::within_blast(center, other.position(), reach)
            })
            .map(|other| other.id)
            .collect();
        let vehicles = self
            .drops
            .as_ref()
            .map(|(drops, _)| drops)
            .filter(|drops| drops.has_vehicles() || drops.has_props());
        let damage = self
            .damage
            .prepare_reaching(center, reach, !targets.is_empty() || vehicles.is_some())
            .await?;
        let changed = if edits.is_empty() {
            drop(lease);
            0
        } else {
            let drops = lease
                .map(|lease| self.fallen(lease, ruins.items))
                .transpose()?;
            match self.world.edit_blocks_with_drops_if(edits, drops).await {
                Ok(changed) => changed,
                Err(error) if error.is::<BulkEditConflict>() => return Ok(None),
                Err(error) if error.is::<ItemsFull>() && !crowded => {
                    live.crowded = true;
                    return Ok(None);
                }
                Err(error) => return Err(error),
            }
        };
        live.crowded = false;
        if let Some(id) = source {
            live.active.remove(&id);
        }
        for id in targets {
            if let Some(other) = live.active.get_mut(&id)
                && let Some(impulse) = damage.tnt_impulse(other.position())
                && impulse != [0.; 3]
            {
                other.body.push(impulse);
                other.motion_changed = true;
            }
        }
        for primed in chain {
            live.active.insert(primed.id, primed);
        }
        drop(live);
        self.detonated.fetch_add(1, Ordering::Relaxed);
        self.destroyed.fetch_add(changed as u64, Ordering::Relaxed);
        if let Some(drops) = vehicles {
            drops.blast(|bounds| damage.strength(bounds)).await?;
            drops.blast_props(|bounds| damage.strength(bounds)).await?;
        }
        self.damage.apply(damage).await?;
        Ok(Some(match ruins.silent {
            true => Burst::Silent,
            false => Burst::Seen(ruins.reached),
        }))
    }

    /// Puts the items of broken blocks into the world, as many as fit.
    fn fallen(
        &self,
        mut lease: DropLease,
        items: Vec<([i32; 3], zerqon_inventory::ItemStack)>,
    ) -> Result<BulkDrops> {
        let mut writes = Vec::new();
        for (at, stack) in items {
            let key = zerqon_world::DropKey::new(Uuid::new_v4());
            match lease.stage(key, crate::item_drops::mined_record(key, stack, at)) {
                Ok(write) => writes.push(write),
                Err(error) if error.is::<ItemsFull>() => break,
                Err(error) => return Err(error),
            }
        }
        Ok(BulkDrops {
            lease,
            writes,
            spill: self.drops.as_ref().map(|(_, items)| Arc::clone(items)),
            lossy: true,
        })
    }

    fn counters(&self, live: &Live) {
        self.active.store(live.active.len(), Ordering::Relaxed);
        self.ready.store(
            live.active
                .values()
                .filter(|entity| entity.fuse == 0)
                .count(),
            Ordering::Relaxed,
        );
    }

    fn synchronize(
        &self,
        live: &mut Live,
        refresh_fuses: bool,
        ignition: Option<(i32, Bytes)>,
    ) -> Result<()> {
        let players = self.players.snapshots()?;
        let observers: BTreeSet<_> = players
            .iter()
            .map(|player| (player.uuid, player.id))
            .collect();
        live.visible
            .retain(|observer, _| observers.contains(observer));
        let mut batches = Vec::new();
        for player in players {
            let current: BTreeSet<_> = live
                .active
                .values()
                .filter(|entity| nearby(&player, entity))
                .map(|entity| entity.id)
                .collect();
            let previous = live.visible.entry((player.uuid, player.id)).or_default();
            let mut packets: Vec<Bytes> = Vec::new();
            let removed: Vec<_> = previous.difference(&current).copied().collect();
            if !removed.is_empty() {
                packets.push(entity_packets::remove_entities(&removed).into());
            }
            for id in &current {
                let entity = &live.active[id];
                if !previous.contains(id) {
                    packets.push(
                        entity_packets::add_entity_with_motion(
                            entity.id,
                            entity.uuid,
                            self.type_id,
                            entity.position(),
                            entity.client_velocity(),
                            0.0,
                            0.0,
                        )?
                        .into(),
                    );
                    packets.push(entity.metadata());
                    if let Some((source, sound)) = &ignition
                        && source == id
                    {
                        packets.push(sound.clone());
                    }
                } else if refresh_fuses || entity.motion_changed {
                    packets.push(
                        entity_packets::position_sync(
                            entity.id,
                            entity.position(),
                            0.0,
                            0.0,
                            entity.body.on_ground,
                        )
                        .into(),
                    );
                    packets.push(
                        entity_packets::entity_motion(entity.id, entity.client_velocity())?.into(),
                    );
                    packets.push(entity.metadata());
                }
            }
            *previous = current;
            if !packets.is_empty() {
                batches.push((player.uuid, player.id, PacketBatch::from(packets)));
            }
        }
        self.players.dispatch_batches(batches)?;
        for entity in live.active.values_mut() {
            entity.motion_changed = false;
        }
        Ok(())
    }
}

fn nearby(player: &PlayerSnapshot, entity: &Primed) -> bool {
    (player.position.xyz[0] - entity.body.position[0]).abs() <= RANGE
        && (player.position.xyz[2] - entity.body.position[2]).abs() <= RANGE
}

/// How an explosion ended.
enum Burst {
    /// The number of blocks in reach, which players are told.
    Seen(usize),
    /// A plugin stopped it.
    Silent,
}

/// Who set off an explosion. Game rules depend on it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Source {
    Tnt,
    /// A minecart with TNT that somebody lit. It spares the rails.
    Cart,
    Mob,
    /// Beds and respawn anchors.
    Block,
    Plugin,
}

/// How strong an explosion is and what it does to blocks.
#[derive(Clone, Copy, Debug)]
pub(crate) struct Blast {
    pub power: f32,
    pub breaks: bool,
    pub fire: bool,
    pub source: Source,
}

impl Blast {
    const TNT: Self = Self {
        power: 4.0,
        breaks: true,
        fire: false,
        source: Source::Tnt,
    };
    #[cfg(test)]
    pub(crate) const CREEPER: Self = Self {
        power: 3.0,
        breaks: true,
        fire: false,
        source: Source::Mob,
    };
}
