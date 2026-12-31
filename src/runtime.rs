use crate::rust_plugins::{ActorLimits, RustPlugins};
use crate::rust_plugins::{RustDelivery, RustRecipient};
use crate::{
    Result,
    auth::Authenticator,
    config::{Properties, Settings},
    game_data::GameData,
    java_plugins::{JavaPluginConfig, JavaPlugins},
    mobs::{MobConfig, Mobs},
    player_inventory::{InventoryHandle, InventoryService},
    players::{EntityIds, Players},
    server::TickStats,
    structures::{Arrivals, Builder, Hung, Newborn, Wagon},
};
use std::{
    collections::HashMap,
    path::Path,
    sync::{
        Arc, Mutex, OnceLock,
        atomic::{AtomicBool, AtomicU64, Ordering},
    },
    time::Duration,
};
use tokio::sync::{RwLock, Semaphore, watch};
use uuid::Uuid;
use zerqon_inventory::ItemCatalog;
use zerqon_plugin_api::Event;
use zerqon_plugin_api::native::{NativeCallbackContext, NativeSource};
use zerqon_plugins::Limits;
#[cfg(test)]
use zerqon_plugins::PluginManager;
use zerqon_world::{
    Chunk, ChunkCache, ChunkWorkers, Dimension, EndWorld, GenerationPolicy, LandGenerator, Layers,
    NetherGenerator, NormalGenerator, NormalVersion, Overworld, SpawnPoint, WorldStore,
};

mod admin;
mod anchor;
mod beacons;
mod biomes;
mod books;
mod border;
mod bottling;
pub(crate) mod bulk;
mod chunk_frames;
mod commands;
mod cooking;
mod farming;
mod feedback;
mod fluids;
pub(crate) mod forced;
mod garage;
mod gravity;
mod hanging;
mod hearths;
pub mod java_host;
mod journal;
pub(crate) use journal::LOOK_TICKS;
mod lair;
mod landing;
mod lightning;
mod redstone;
pub(crate) use redstone::CART_TICKS;
mod signs;
mod spawn_guard;
mod spawning;
mod spectating;
pub use bulk::BulkEditConflict;
pub use commands::console_help;
use commands::is_builtin;
#[cfg(test)]
mod blast_tests;
pub(crate) mod daylight;
mod mixed;
pub(crate) mod nature;
mod noise;
pub(crate) use noise::{Noise, eye_sound};
mod ore;
pub mod paper;
mod plugin_effects;
mod portal_read;
mod relight;
#[cfg(test)]
mod review_tests;
pub(crate) mod rules;
mod settle;
#[cfg(test)]
mod startup_tests;
pub(crate) mod touch;
#[cfg(test)]
mod uses_tests;
mod wild;

async fn startup_work<T: Send + 'static>(
    lifecycle: &crate::lifecycle::Lifecycle,
    stop: &crate::lifecycle::StopToken,
    label: &'static str,
    work: impl FnOnce() -> Result<T> + Send + 'static,
) -> Result<T> {
    crate::managed_tasks::blocking(lifecycle, stop, label, move |stop| {
        stop.check()?;
        let result = work()?;
        stop.check()?;
        Ok::<_, Box<dyn std::error::Error + Send + Sync>>(result)
    })
    .await?
}

async fn cleanup_startup_plugins(
    plugins: &RustPlugins,
    java: Option<&JavaPlugins>,
    lifecycle: &crate::lifecycle::Lifecycle,
) -> Result<()> {
    let mut failures = Vec::new();
    if let Some(java) = java {
        match java.shutdown().await {
            Ok(results) => {
                for result in results {
                    if let Some(error) = &result.error {
                        failures.push(format!("Java plugin {}: {error}", result.name));
                    }
                }
            }
            Err(error) => failures.push(format!("Java host: {error}")),
        }
    }
    let deadline = lifecycle
        .cleanup_deadline()
        .unwrap_or_else(|| tokio::time::Instant::now() + Duration::from_secs(5));
    for result in plugins.shutdown(deadline).await {
        if let Err(error) = result.result {
            failures.push(format!("Rust plugin {}: {error}", result.name));
        }
    }
    if failures.is_empty() {
        Ok(())
    } else {
        Err(failures.join("; ").into())
    }
}

#[derive(Clone, Copy)]
pub enum CommandSource<'a> {
    Console,
    Player {
        uuid: Uuid,
        session_id: i32,
        name: &'a str,
    },
}

pub enum BlockInteraction {
    Bucket {
        hand: zerqon_inventory::Hand,
        rotation: [f32; 2],
        item: zerqon_inventory::ItemStack,
    },
    Place(zerqon_inventory::UseOnRequest),
    Break(zerqon_inventory::PlayerActionRequest),
    /// The first hit on a block, before it is mined.
    Punch(zerqon_inventory::PlayerActionRequest),
    /// The button in the menu of a lectern.
    TakeBook(zerqon_inventory::PlayerActionRequest),
    Mined {
        request: zerqon_inventory::PlayerActionRequest,
        expected: u32,
        held: zerqon_inventory::Slot,
        /// Whether the block drops its items. Plugins can take them away.
        loot: bool,
    },
}
impl<'a> CommandSource<'a> {
    pub fn name(self) -> &'a str {
        match self {
            Self::Console => "CONSOLE",
            Self::Player { name, .. } => name,
        }
    }
}

pub struct State {
    pub properties: Properties,
    pub settings: Settings,
    pub stats: Mutex<TickStats>,
    pub spark: Arc<crate::spark::Spark>,
    pub tick: Arc<AtomicU64>,
    pub gameplay: Arc<RwLock<()>>,
    pub data: Option<Arc<GameData>>,
    pub world: Option<Arc<World>>,
    pub realms: Vec<Realm>,
    pub items: Option<Arc<ItemCatalog>>,
    pub blocks: Option<Arc<zerqon_blocks::Catalog>>,
    pub inventories: Option<Arc<InventoryService>>,
    pub mobs: Option<Arc<Mobs>>,
    pub auth: Option<Authenticator>,
    pub players: Arc<Players>,
    pub fishing: crate::fishing::Fishing,
    pub(crate) digs: noise::Digs,
    pub(crate) readers: books::Readers,
    memory: commands::functions::Memory,
    pub(crate) pace: commands::pace::Pace,
    pub throwables: crate::players::throwables::Throwables,
    pub(crate) lair: lair::Lair,
    pub queries: Arc<crate::server_queries::ServerQueries>,
    pub native_read_budget: crate::native_query_runtime::NativeReadBudget,
    pub player_control_budget: crate::player_control::ControlBudget,
    pub tnt: Option<Arc<crate::tnt::TntService>>,
    pub drops: Option<Arc<crate::item_drops::ItemDrops>>,
    pub lifecycle: crate::lifecycle::Lifecycle,
    pub sessions: crate::player_session::SessionRegistry,
    player_events: Mutex<HashMap<(Uuid, i32), PlayerEventReceipt>>,
    pub packet_budget: zerqon_protocol::inbound::PacketBudget,
    pub slots: Arc<Semaphore>,
    pub plugins: RustPlugins,
    pub commands: Mutex<HashMap<String, (String, Option<String>)>>,
    extensions: plugin_effects::Extensions,
    pub operators: Arc<Mutex<crate::operator_store::OperatorStore>>,
    pub access: Mutex<crate::access::AccessLists>,
    pub throttle: Mutex<crate::access::ConnectionThrottle>,
    pub addresses: Mutex<HashMap<Uuid, std::net::IpAddr>>,
    pub profiler: crate::profiling::ProfilerService,
    pub shutdown: watch::Sender<bool>,
    pub java: java_host::JavaHost,
    paper: paper::Paper,
    pub updates: Option<watch::Receiver<Option<crate::updates::UpdateAvailable>>>,
}

pub struct Realm {
    pub world: Arc<World>,
    pub drops: Option<Arc<crate::item_drops::ItemDrops>>,
    pub tnt: Option<Arc<crate::tnt::TntService>>,
    pub mobs: Option<Arc<Mobs>>,
}

impl State {
    pub fn world_in(&self, dimension: Dimension) -> Option<&Arc<World>> {
        if dimension == Dimension::Overworld {
            return self.world.as_ref();
        }
        self.realms
            .iter()
            .find(|realm| realm.world.dimension == dimension)
            .map(|realm| &realm.world)
    }
    pub fn drops_in(&self, dimension: Dimension) -> Option<&Arc<crate::item_drops::ItemDrops>> {
        if dimension == Dimension::Overworld {
            return self.drops.as_ref();
        }
        self.realms
            .iter()
            .find(|realm| realm.world.dimension == dimension)
            .and_then(|realm| realm.drops.as_ref())
    }
    pub fn mobs_in(&self, dimension: Dimension) -> Option<&Arc<Mobs>> {
        if dimension == Dimension::Overworld {
            return self.mobs.as_ref();
        }
        self.realms
            .iter()
            .find(|realm| realm.world.dimension == dimension)
            .and_then(|realm| realm.mobs.as_ref())
    }
    pub fn tnt_in(&self, dimension: Dimension) -> Option<&Arc<crate::tnt::TntService>> {
        if dimension == Dimension::Overworld {
            return self.tnt.as_ref();
        }
        self.realms
            .iter()
            .find(|realm| realm.world.dimension == dimension)
            .and_then(|realm| realm.tnt.as_ref())
    }
    pub fn dimension_of(&self, uuid: Uuid) -> Dimension {
        self.players
            .dimension_of(uuid)
            .ok()
            .flatten()
            .unwrap_or_default()
    }
}

/// The food that takes its eater somewhere else.
pub(crate) const SCATTERING: &str = "minecraft:chorus_fruit";

#[derive(Default)]
struct PlayerEventReceipt {
    java: Option<u64>,
    rust: Vec<RustRecipient>,
}

impl State {
    pub async fn finish_eating(
        &self,
        uuid: Uuid,
        id: i32,
        inventory: &InventoryHandle,
        hand: zerqon_inventory::Hand,
        expected: zerqon_inventory::ItemStack,
        slot: usize,
    ) -> Result<()> {
        let items = self.items.as_ref().ok_or("Items are unavailable")?;
        let scatters = items.item(expected.item())?.key == SCATTERING;
        mixed::edit_item(
            self,
            uuid,
            id,
            Some(inventory),
            mixed::ItemAction::Eat {
                hand,
                expected,
                slot,
            },
        )
        .await?;
        if scatters {
            self.scatter(uuid, id)?;
        }
        Ok(())
    }
    pub async fn tick_furnaces(&self, tick: u64) -> Result<()> {
        cooking::tick(self, tick).await?;
        self.tick_hearths(tick).await?;
        self.tick_beacons(tick).await
    }
    pub async fn close_inventory(
        &self,
        uuid: Uuid,
        id: i32,
        inventory: &InventoryHandle,
    ) -> Result<()> {
        mixed::edit_item(
            self,
            uuid,
            id,
            Some(inventory),
            mixed::ItemAction::CloseCurrent,
        )
        .await?;
        self.paper_close_menu(uuid, id).await;
        Ok(())
    }
    pub async fn refresh_menus(&self) -> Result<()> {
        if let Some(inventories) = &self.inventories {
            for (uuid, id) in inventories.open_menus()? {
                mixed::edit_item(self, uuid, id, None, mixed::ItemAction::RefreshMenu).await?;
            }
        }
        Ok(())
    }
    pub async fn inventory_packet(
        &self,
        uuid: Uuid,
        id: i32,
        inventory: &InventoryHandle,
        packet_id: i32,
        body: Vec<u8>,
        can_interact: bool,
    ) -> Result<()> {
        let anvil = if matches!(packet_id, 18 | 49) {
            inventory
                .prepare_anvil_change(
                    packet_id,
                    &body,
                    can_interact,
                    &self.settings.anvil,
                    self.java.current(),
                )
                .await?
        } else {
            None
        };
        if packet_id == 49 && anvil.is_none() {
            return Ok(());
        }
        mixed::edit_item(
            self,
            uuid,
            id,
            Some(inventory),
            mixed::ItemAction::Packet {
                id: packet_id,
                body,
                can_interact,
                anvil,
            },
        )
        .await
    }
    pub async fn drop_selected(
        &self,
        uuid: Uuid,
        id: i32,
        inventory: &InventoryHandle,
        all: bool,
    ) -> Result<()> {
        mixed::edit_item(
            self,
            uuid,
            id,
            Some(inventory),
            mixed::ItemAction::Throw { all },
        )
        .await
    }
    pub async fn empty_bundle(
        &self,
        uuid: Uuid,
        id: i32,
        inventory: &InventoryHandle,
        hand: zerqon_inventory::Hand,
    ) -> Result<()> {
        let action = mixed::ItemAction::EmptyBundle { hand };
        mixed::edit_item(self, uuid, id, Some(inventory), action).await
    }
    pub async fn pickup_item(&self, uuid: Uuid, id: i32, key: zerqon_world::DropKey) -> Result<()> {
        mixed::edit_item(self, uuid, id, None, mixed::ItemAction::Pickup(key)).await
    }
    pub async fn edit_block(
        &self,
        uuid: Uuid,
        entity_id: i32,
        inventory: &crate::player_inventory::InventoryHandle,
        mut action: BlockInteraction,
    ) -> Result<()> {
        let place = match &action {
            BlockInteraction::Break(request)
            | BlockInteraction::Punch(request)
            | BlockInteraction::TakeBook(request)
            | BlockInteraction::Mined { request, .. } => Some(request.block),
            BlockInteraction::Place(request) => Some(request.block),
            _ => None,
        };
        if let Some(place) = place
            && let Some(player) = self.players.snapshot_of(uuid)?
            && let Some(world) = self.world_in(player.dimension)
            && !world.border().contains([place.x, place.y, place.z])
        {
            return Err("This block lies outside the world border".into());
        }
        if let BlockInteraction::Break(request) | BlockInteraction::Mined { request, .. } = &action
        {
            let block = [request.block.x, request.block.y, request.block.z];
            if !self.break_allowed(uuid, entity_id, block).await? {
                return Err("A plugin refused to break this block".into());
            }
            let (allowed, drops) = self.paper_break(uuid, entity_id, block).await;
            if !allowed {
                return Err("A plugin refused to break this block".into());
            }
            if let BlockInteraction::Mined { loot, .. } = &mut action {
                *loot &= drops;
            }
        }
        if let BlockInteraction::Place(request) = &action {
            let secondary = self.players.is_sneaking(uuid, entity_id)?;
            let holding = inventory
                .held_stack(zerqon_inventory::Hand::Main)?
                .is_some()
                || inventory.held_stack(zerqon_inventory::Hand::Off)?.is_some();
            let dimension = self.dimension_of(uuid);
            if !(secondary && holding)
                && let (Some(world), Some(rules)) = (self.world_in(dimension), &self.blocks)
            {
                let position = [request.block.x, request.block.y, request.block.z];
                if let Some(player) = self.players.snapshot_of(uuid)?
                    && self
                        .use_sign(&player, inventory, position, request.hand)
                        .await?
                {
                    return Ok(());
                }
                if let Ok(values) = world.read_blocks(vec![position]).await
                    && let Ok(block) = rules.state(zerqon_blocks::StateId(values[0]))
                {
                    if request.hand == zerqon_inventory::Hand::Main
                        && block.tagged("fences")
                        && let Some(mobs) = self.mobs_in(dimension)
                        && mobs.tie_to_post((uuid, entity_id), position).await?
                    {
                        return Ok(());
                    }
                    if block.key().ends_with("_bed") && dimension != Dimension::Overworld {
                        return self.explode_bed(world, position, block).await;
                    }
                    if block.key() == "minecraft:respawn_anchor"
                        && self
                            .use_anchor(uuid, entity_id, inventory, request.hand, position, block)
                            .await?
                    {
                        return Ok(());
                    }
                    if block.key().ends_with("_bed") {
                        return mixed::edit_item(
                            self,
                            uuid,
                            entity_id,
                            Some(inventory),
                            mixed::ItemAction::Bed { position },
                        )
                        .await;
                    }
                    if block.key() == "minecraft:lectern"
                        && request.hand == zerqon_inventory::Hand::Main
                        && self
                            .read_lectern(uuid, entity_id, inventory, position)
                            .await?
                    {
                        return Ok(());
                    }
                    if matches!(
                        block.key(),
                        "minecraft:crafting_table" | "minecraft:stonecutter"
                    ) || zerqon_inventory::Workstation::from_block(block.key()).is_some()
                        || crate::menus::anvil_block(block.key())
                        || crate::menus::container_block(block.key())
                        || block.key() == crate::menus::ENDER_CHEST
                    {
                        return mixed::edit_item(
                            self,
                            uuid,
                            entity_id,
                            Some(inventory),
                            mixed::ItemAction::OpenMenu { position },
                        )
                        .await;
                    }
                }
            }
            let held = inventory.held_stack(request.hand)?;
            if !self.paper_place(uuid, entity_id, request, &held).await? {
                return Err("A plugin refused to place this block".into());
            }
            if let (Some(stack), Some(items)) = (&held, &self.items)
                && crate::decor::is_sign(&items.item(stack.item())?.key)
                && let Some(face) = zerqon_blocks::Direction::from_id(request.face as u8)
                && let Some(world) = self.world_in(self.dimension_of(uuid))
            {
                let clicked = [request.block.x, request.block.y, request.block.z];
                let beside = zerqon_blocks::Position::new(clicked[0], clicked[1], clicked[2])
                    .relative(face)
                    .map_or(clicked, |place| [place.x, place.y, place.z]);
                let places = if beside == clicked {
                    vec![clicked]
                } else {
                    vec![clicked, beside]
                };
                if let Ok(before) = world.read_blocks(places).await {
                    mixed::edit_block(self, uuid, entity_id, inventory, action).await?;
                    return self
                        .write_placed_sign(uuid, [clicked, beside], &before)
                        .await;
                }
            }
        }
        mixed::edit_block(self, uuid, entity_id, inventory, action).await
    }

    #[cfg(test)]
    pub async fn new(
        directory: &Path,
        properties: Properties,
        settings: Settings,
        status_only: bool,
        shutdown: watch::Sender<bool>,
        updates: Option<watch::Receiver<Option<crate::updates::UpdateAvailable>>>,
    ) -> Result<Arc<Self>> {
        let lifecycle = crate::lifecycle::Lifecycle::from_shutdown(shutdown);
        Self::new_with_lifecycle(
            directory,
            properties,
            settings,
            status_only,
            updates,
            &lifecycle,
            &lifecycle.token(),
        )
        .await
    }

    pub async fn new_with_lifecycle(
        directory: &Path,
        properties: Properties,
        settings: Settings,
        status_only: bool,
        updates: Option<watch::Receiver<Option<crate::updates::UpdateAvailable>>>,
        lifecycle: &crate::lifecycle::Lifecycle,
        stop: &crate::lifecycle::StopToken,
    ) -> Result<Arc<Self>> {
        let directory = directory.to_owned();
        let owner = lifecycle.clone();
        crate::managed_tasks::run(
            lifecycle,
            stop,
            "initialize runtime",
            move |stop| async move {
                Self::build_runtime(
                    &directory,
                    properties,
                    settings,
                    status_only,
                    updates,
                    &owner,
                    &stop,
                )
                .await
            },
        )
        .await?
    }

    async fn build_runtime(
        directory: &Path,
        properties: Properties,
        settings: Settings,
        status_only: bool,
        updates: Option<watch::Receiver<Option<crate::updates::UpdateAvailable>>>,
        lifecycle: &crate::lifecycle::Lifecycle,
        stop: &crate::lifecycle::StopToken,
    ) -> Result<Arc<Self>> {
        stop.check()?;
        let shutdown = lifecycle.shutdown_sender();
        let packet_budget =
            zerqon_protocol::inbound::PacketBudget::new(settings.packet_memory_mib * 1024 * 1024)?;
        let spark = Arc::new(crate::spark::Spark::new(directory));
        let profiler = crate::profiling::ProfilerService::new(
            directory.to_owned(),
            zerqon_profiler::ProfileConfig::default(),
        )?;
        let gameplay = Arc::new(RwLock::new(()));
        let items = if status_only {
            None
        } else {
            let path = directory.join(&settings.data_directory);
            let custom = settings.anvil.custom_enchantments.clone();
            Some(Arc::new(
                startup_work(lifecycle, stop, "load item catalog", move || {
                    let mut catalog = ItemCatalog::load(&path)?;
                    catalog.register_custom_enchantments(&custom)?;
                    Ok(catalog)
                })
                .await?,
            ))
        };
        let data = if status_only {
            None
        } else {
            let path = directory.join(&settings.data_directory);
            let custom = settings.anvil.custom_enchantments.clone();
            Some(Arc::new(
                startup_work(lifecycle, stop, "load game data", move || {
                    Ok(if custom.is_empty() {
                        GameData::load(&path)?
                    } else {
                        GameData::load_with_custom(&path, &custom)?
                    })
                })
                .await?,
            ))
        };
        let auth = if properties.online_mode && !status_only {
            Some(Authenticator::new().await?)
        } else {
            None
        };
        let crafting = if let Some(catalog) = &items {
            let path = directory.join(&settings.data_directory);
            let catalog = Arc::clone(catalog);
            Some(Arc::new(
                startup_work(lifecycle, stop, "load crafting data", move || {
                    Ok(crate::crafting_data::CraftingData::load(&path, &catalog)?)
                })
                .await?,
            ))
        } else {
            None
        };
        stop.check()?;
        let operator_path = directory.join("ops.json");
        let operators = startup_work(lifecycle, stop, "load operators", move || {
            Ok(crate::operator_store::OperatorStore::load(&operator_path)?)
        })
        .await?;
        tracing::info!(
            count = operators.entries().len(),
            "Loaded UUID operator records"
        );
        let operators = Arc::new(Mutex::new(operators));
        let access_directory = directory.to_owned();
        let whitelist = properties.white_list;
        let access = startup_work(lifecycle, stop, "load access lists", move || {
            Ok(crate::access::AccessLists::load(
                &access_directory,
                whitelist,
            )?)
        })
        .await?;
        let throttle_window = Duration::from_millis(settings.connection_throttle_ms);
        let entity_ids = Arc::new(EntityIds::default());
        let players = Players::new(
            properties.max_players,
            f64::from(properties.view_distance) * 16.0,
            data.as_ref()
                .and_then(|data| data.entity_type("minecraft:player"))
                .unwrap_or(0),
            Arc::clone(&entity_ids),
        );
        players.set_difficulty(properties.difficulty)?;
        let blocks = if status_only {
            None
        } else {
            Some(Arc::new(
                startup_work(lifecycle, stop, "load block catalog", || {
                    Ok(zerqon_blocks::Catalog::embedded()?)
                })
                .await?,
            ))
        };
        let shelf = match (&data, &blocks, &items) {
            (Some(data), Some(blocks), Some(items)) => {
                Some(Arc::new(crate::structures::Shelf::new(
                    directory.join(&settings.data_directory),
                    Arc::clone(blocks),
                    Arc::clone(data),
                    Arc::clone(items),
                )))
            }
            _ => None,
        };
        let world = if let Some(data) = &data {
            let shelf = shelf.clone();
            let structures = properties.generate_structures;
            let path = settings.world_path(directory, &properties.level_name);
            let normal = properties.level_type == crate::config::LevelType::Normal;
            let configured = properties.level_seed;
            let palette = if normal {
                Some(
                    data.normal
                        .zip(data.land.clone())
                        .ok_or("normal world requires the complete block and biome registries")?,
                )
            } else {
                None
            };
            let level_name = properties.level_name.clone();
            let level_type = properties.level_type.as_str();
            let settings = settings.clone();
            let data = Arc::clone(data);
            let gameplay = Arc::clone(&gameplay);
            let players = Arc::clone(&players);
            let shutdown = shutdown.clone();
            let world_lifecycle = lifecycle.clone();
            Some(Arc::new(
                startup_work(lifecycle, stop, "open world", move || {
                    let prepared = crate::world_generation::prepare(&path, normal, configured)?;
                    let seed = prepared.seed;
                    tracing::info!(level = %level_name, generator = level_type, version = ?prepared.normal_version, seed = seed as i64, "Opening world");
                    let store = WorldStore::open(&path)?;
                    let land = match (palette, prepared.normal_version) {
                        (None, None) => None,
                        (Some((_, palette)), Some(NormalVersion::V3)) => {
                            Some(Overworld::Land(LandGenerator::new(seed, palette)))
                        }
                        (Some((palette, _)), Some(version)) => Some(Overworld::Simple(
                            NormalGenerator::with_version(seed, palette, version),
                        )),
                        _ => return Err("world generator and biome palette disagree".into()),
                    };
                    let spawn = land.as_ref().map(|land| normal_spawn(land, &data));
                    let builder = Builder::on(shelf, store.uuid()?, seed, spawn);
                    let natural = builder.clone().filter(|_| structures);
                    let generator = match land {
                        Some(land) => Generator::Normal(land, natural),
                        None => Generator::Flat,
                    };
                    let world = World::new(
                        seed,
                        Dimension::Overworld,
                        store,
                        &settings,
                        data,
                        gameplay,
                        crate::players::WorldPlayers::new(players, Dimension::Overworld),
                        shutdown,
                        world_lifecycle,
                        generator,
                    )?;
                    if let Some(builder) = builder {
                        let _ = world.architect.set(builder);
                    }
                    Ok(world)
                })
                .await?,
            ))
        } else {
            None
        };
        let inventories = if let Some(catalog) = &items {
            let crafting = crafting.as_ref().ok_or("crafting data unavailable")?;
            let world = world.as_ref().ok_or("world unavailable")?;
            let storage = Arc::new(crate::player_storage::PlayerStorage::new(
                Arc::clone(&world.store),
                Arc::clone(catalog),
                properties.game_mode,
            )?);
            Some(InventoryService::new(
                storage,
                Arc::clone(&players),
                properties.max_players,
                Arc::clone(&gameplay),
                lifecycle.clone(),
                Arc::clone(crafting),
            )?)
        } else {
            None
        };
        let mobs = match (&world, &data, &blocks) {
            (Some(world), Some(data), Some(blocks)) => Some(
                Mobs::open(
                    MobConfig {
                        path: settings
                            .world_path(directory, &properties.level_name)
                            .join("entities.zqe"),
                        capacity: settings.max_entities,
                        natural_spawning: settings.spawn_mobs,
                        visibility_radius: f64::from(properties.view_distance) * 16.0,
                    },
                    Arc::clone(world),
                    world.players.clone(),
                    Arc::clone(data),
                    Arc::clone(blocks),
                    Arc::clone(&entity_ids),
                    Arc::clone(&gameplay),
                )
                .await?,
            ),
            _ => None,
        };
        let drops = match (&world, &data, &items, &blocks) {
            (Some(world), Some(data), Some(items), Some(blocks))
                if data.entity_type("minecraft:item").is_some() =>
            {
                Some(
                    crate::item_drops::ItemDrops::open(
                        Arc::clone(world),
                        world.players.clone(),
                        Arc::clone(data),
                        Arc::clone(items),
                        Arc::clone(blocks),
                        Arc::clone(&entity_ids),
                        crate::item_drops::ItemConfig {
                            maximum: settings.max_item_entities,
                            memory: settings.item_memory_mib * 1024 * 1024,
                            stop: stop.clone(),
                        },
                    )
                    .await?,
                )
            }
            _ => None,
        };
        let tnt = match (&world, &data) {
            (Some(world), Some(data)) if data.default_block_state("minecraft:tnt").is_some() => {
                let blocks = blocks.as_ref().ok_or("block catalog unavailable")?;
                let damage = Arc::new(crate::blast_damage::BlastDamage::new(
                    Arc::clone(world),
                    world.players.clone(),
                    mobs.clone(),
                    Arc::clone(blocks),
                    Arc::clone(&gameplay),
                ));
                Some(Arc::new(
                    crate::tnt::TntService::new(
                        Arc::clone(world),
                        world.players.clone(),
                        Arc::clone(data),
                        Arc::clone(&entity_ids),
                        settings.tnt_explosions_per_tick,
                        Arc::clone(blocks),
                        damage,
                    )?
                    .dropping(drops.clone(), items.clone()),
                ))
            }
            _ => None,
        };
        let mut realms = Vec::new();
        if let (Some(overworld), Some(data), Some(items), Some(blocks)) =
            (&world, &data, &items, &blocks)
            && !status_only
        {
            for dimension in [Dimension::Nether, Dimension::End] {
                let enabled = match dimension {
                    Dimension::Nether => properties.allow_nether,
                    _ => settings.allow_end,
                };
                let known = match dimension {
                    Dimension::Nether => data.nether.is_some(),
                    _ => data.end.is_some(),
                };
                if !known || !enabled {
                    continue;
                }
                let shelf = shelf.clone();
                let structures = properties.generate_structures;
                let path = settings.world_path(
                    directory,
                    &format!("{}{}", properties.level_name, dimension.folder_suffix()),
                );
                let seed = overworld.seed;
                let mob_path = path.join("entities.zqe");
                let base = Arc::clone(&overworld.store);
                let world_settings = settings.clone();
                let world_data = Arc::clone(data);
                let world_gameplay = Arc::clone(&gameplay);
                let view = crate::players::WorldPlayers::new(Arc::clone(&players), dimension);
                let world_shutdown = shutdown.clone();
                let world_lifecycle = lifecycle.clone();
                let realm_world = Arc::new(
                    startup_work(lifecycle, stop, "open dimension", move || {
                        let store = base.open_dimension(dimension, &path)?;
                        let builder = Builder::on(shelf, store.uuid()?, seed, None);
                        let natural = builder.clone().filter(|_| structures);
                        let generator = match (dimension, world_data.nether, world_data.end) {
                            (Dimension::Nether, Some(palette), _) => {
                                Generator::Nether(NetherGenerator::new(seed, palette), natural)
                            }
                            (_, _, Some(palette)) => {
                                let end = crate::world_generation::end(&store, seed, palette)?;
                                Generator::End(end, natural)
                            }
                            _ => return Err("the dimension has no palette".into()),
                        };
                        let world = World::new(
                            seed,
                            dimension,
                            store,
                            &world_settings,
                            world_data,
                            world_gameplay,
                            view,
                            world_shutdown,
                            world_lifecycle,
                            generator,
                        )?;
                        if let Some(builder) = builder {
                            let _ = world.architect.set(builder);
                        }
                        Ok(world)
                    })
                    .await?,
                );
                // Saved mobs keep their numbers, so they come before all that get
                // new ones.
                let realm_mobs = Mobs::open(
                    MobConfig {
                        path: mob_path,
                        capacity: settings.max_entities,
                        natural_spawning: settings.spawn_mobs,
                        visibility_radius: f64::from(properties.view_distance) * 16.0,
                    },
                    Arc::clone(&realm_world),
                    realm_world.players.clone(),
                    Arc::clone(data),
                    Arc::clone(blocks),
                    Arc::clone(&entity_ids),
                    Arc::clone(&gameplay),
                )
                .await?;
                let drops = if data.entity_type("minecraft:item").is_some() {
                    Some(
                        crate::item_drops::ItemDrops::open(
                            Arc::clone(&realm_world),
                            realm_world.players.clone(),
                            Arc::clone(data),
                            Arc::clone(items),
                            Arc::clone(blocks),
                            Arc::clone(&entity_ids),
                            crate::item_drops::ItemConfig {
                                maximum: settings.max_item_entities,
                                memory: settings.item_memory_mib * 1024 * 1024,
                                stop: stop.clone(),
                            },
                        )
                        .await?,
                    )
                } else {
                    None
                };
                let tnt = if data.default_block_state("minecraft:tnt").is_some() {
                    let damage = Arc::new(crate::blast_damage::BlastDamage::new(
                        Arc::clone(&realm_world),
                        realm_world.players.clone(),
                        Some(Arc::clone(&realm_mobs)),
                        Arc::clone(blocks),
                        Arc::clone(&gameplay),
                    ));
                    Some(Arc::new(
                        crate::tnt::TntService::new(
                            Arc::clone(&realm_world),
                            realm_world.players.clone(),
                            Arc::clone(data),
                            Arc::clone(&entity_ids),
                            settings.tnt_explosions_per_tick,
                            Arc::clone(blocks),
                            damage,
                        )?
                        .dropping(drops.clone(), Some(Arc::clone(items))),
                    ))
                } else {
                    None
                };
                tracing::info!(dimension = dimension.key(), "Opened dimension");
                realms.push(Realm {
                    world: realm_world,
                    drops,
                    tnt,
                    mobs: Some(realm_mobs),
                });
            }
        }
        if let Some(catalog) = &blocks {
            for level in world.iter().chain(realms.iter().map(|realm| &realm.world)) {
                level.redstone.bind(catalog);
            }
        }
        let tick = Arc::new(AtomicU64::new(0));
        let levels: Vec<Arc<World>> = world
            .iter()
            .chain(realms.iter().map(|realm| &realm.world))
            .cloned()
            .collect();
        let worlds: Arc<[crate::plugin_services::NativeWorld]> = levels
            .iter()
            .map(|world| world.descriptor(&properties.level_name))
            .collect::<Result<Vec<_>>>()?
            .into();
        let storage_path = directory.join("plugins/rust-data");
        let plugin_storage = Arc::new(
            startup_work(lifecycle, stop, "open plugin storage", move || {
                crate::plugin_storage::PluginStorage::open(storage_path)
            })
            .await?,
        );
        let queries = Arc::new(crate::server_queries::ServerQueries {
            players: Arc::clone(&players),
            tick: Arc::clone(&tick),
            max_players: u32::try_from(properties.max_players)?,
            shutdown: shutdown.subscribe(),
            operators: Arc::clone(&operators),
            worlds,
            access: crate::server_queries::ServerAccess {
                levels,
                blocks: blocks.clone(),
                storage: Arc::clone(&plugin_storage),
            },
        });
        let native_read_budget = crate::native_query_runtime::NativeReadBudget::new(
            crate::native_query_runtime::DEFAULT_READ_BUDGET_BYTES,
        )?;
        let native_reads = crate::native_query_runtime::NativeQueryRuntime::new(
            queries.clone(),
            native_read_budget.clone(),
            lifecycle.clone(),
            crate::native_query_runtime::NativeProviderContract::future_owned(
                crate::native_query_runtime::MAX_PROVIDER_WORKING_SET_BYTES,
            )?,
        );
        let java_present = if status_only {
            false
        } else {
            let directory = directory.to_owned();
            crate::managed_tasks::blocking(
                lifecycle,
                stop,
                "inspect runtime Java plugins",
                move |_| crate::java_plugins::plugins_present(&directory),
            )
            .await??
        };
        let java_config = if settings.java_plugins && java_present {
            let path = directory.join("libraries/paper");
            let extra_classpath =
                startup_work(lifecycle, stop, "verify Paper libraries", move || {
                    Ok(crate::paper_libraries::classpath(&path)?)
                })
                .await?;
            Some(JavaPluginConfig {
                java: settings.java_executable.clone().into(),
                host_jar: directory.join("libraries/zerqon-java-host-0.0.1.jar"),
                gson_jar: directory.join("libraries/gson-2.13.2.jar"),
                extra_classpath,
                directory: directory.join("plugins/java-plugins"),
                server_version: env!("CARGO_PKG_VERSION").into(),
                request_timeout: Duration::from_millis(settings.java_request_timeout_ms),
                startup_timeout: Duration::from_secs(settings.java_startup_timeout_seconds),
                queue_capacity: 32,
                heap_mib: settings.java_heap_mib,
                paper_directory: Some(directory.join("plugins")),
                game_data: Some(directory.join(&settings.data_directory)),
            })
        } else {
            None
        };
        stop.check()?;
        let plugins = RustPlugins::new(
            Limits {
                fuel_per_event: settings.plugin_fuel,
                memory_bytes: settings.plugin_memory_mib * 1024 * 1024,
                ..Limits::default()
            },
            native_reads.clone(),
            lifecycle.clone(),
            ActorLimits {
                cpu_jobs: settings.world_threads.min(2),
                ..ActorLimits::default()
            },
        )?;
        let loaded = if status_only {
            Vec::new()
        } else {
            plugins
                .load_directory(
                    &directory.join("plugins/rust-plugins"),
                    stop,
                    tokio::time::Instant::now() + Duration::from_secs(20),
                )
                .await?
        };
        if java_present && !settings.java_plugins {
            tracing::warn!("Java plugins are disabled in server.settings");
        }
        let paper_link = Arc::new(paper::PaperLink::default());
        let state = Arc::new(Self {
            slots: Arc::new(Semaphore::new(properties.max_players)),
            tnt,
            drops,
            realms,
            packet_budget,
            properties,
            settings,
            stats: Mutex::new(TickStats::new()),
            spark,
            tick,
            gameplay,
            data,
            world,
            items,
            blocks,
            inventories,
            mobs,
            auth,
            players,
            throwables: crate::players::throwables::Throwables::new(Arc::clone(&entity_ids)),
            lair: lair::Lair::default(),
            fishing: crate::fishing::Fishing::new(entity_ids),
            digs: noise::Digs::default(),
            readers: books::Readers::default(),
            memory: commands::functions::Memory::default(),
            pace: commands::pace::Pace::default(),
            queries,
            native_read_budget,
            player_control_budget: crate::player_control::ControlBudget::default(),
            lifecycle: lifecycle.clone(),
            sessions: crate::player_session::SessionRegistry::default(),
            player_events: Mutex::new(HashMap::new()),
            plugins,
            commands: Mutex::new(HashMap::new()),
            extensions: plugin_effects::Extensions::new(plugin_storage),
            operators,
            access: Mutex::new(access),
            throttle: Mutex::new(crate::access::ConnectionThrottle::new(throttle_window)),
            addresses: Mutex::new(HashMap::new()),
            profiler,
            shutdown,
            java: java_host::JavaHost::new(java_config.map(|config| java_host::Launch {
                config,
                queries: native_reads,
                paper: paper_link.clone(),
            })),
            paper: paper::Paper::new(paper_link.clone()),
            updates,
        });
        if let Some(items) = &state.items {
            tracing::info!(
                items = items.item_count(),
                components = items.component_count(),
                "Loaded item catalog"
            );
        }
        for loaded in loaded {
            let name = loaded
                .path
                .file_stem()
                .and_then(|name| name.to_str())
                .unwrap_or("invalid");
            match loaded.result {
                Ok(actions) => {
                    state.apply_rust_output(name, &actions).await;
                    tracing::info!("Loaded Rust plugin {name}");
                }
                Err(error) => tracing::error!(%error,plugin=name,"Plugin failed to load"),
            }
        }
        // Bukkit plugins ask about the server while they load, so it exists before them.
        let started = match state.open_commands().await {
            Ok(()) => java_host::start(&state, stop).await,
            Err(error) => Err(error),
        };
        if started.is_err() || stop.is_stopped() {
            let java = state.java.current();
            let cleanup = cleanup_startup_plugins(&state.plugins, java.as_deref(), lifecycle).await;
            return match (started, cleanup) {
                (Err(error), Ok(())) => Err(error),
                (Err(error), Err(cleanup)) => Err(format!("{error}; {cleanup}").into()),
                (Ok(()), Err(cleanup)) => Err(cleanup),
                (Ok(()), Ok(())) => Err(crate::lifecycle::Stopped.into()),
            };
        }
        java_host::supervise(&state);
        Ok(state)
    }

    pub fn online(&self) -> usize {
        self.players.count()
    }

    pub fn tick_report(&self) -> String {
        let report = self.stats.lock().map_or_else(
            |_| "Tick metrics unavailable".into(),
            |stats| stats.report(),
        );
        let packets = self.packet_budget.snapshot();
        let light = self
            .world
            .iter()
            .chain(self.realms.iter().map(|r| &r.world))
            .map(|w| w.light_queue.pending_columns())
            .sum::<Option<usize>>();
        let waiting = light.map_or_else(|| "busy".to_owned(), |columns| columns.to_string());
        let cached = self.world.as_ref().map_or_else(
            || "offline".to_owned(),
            |world| {
                world.cache.try_lock().map_or_else(
                    |_| "busy".to_owned(),
                    |cache| format!("{} chunks {} bytes", cache.len(), cache.resident_bytes()),
                )
            },
        );
        let frames = self
            .world
            .as_ref()
            .and_then(|w| w.frames.try_lock().ok().map(|f| f.status()))
            .unwrap_or_else(|| "busy".into());
        let mobs = self
            .mobs
            .as_ref()
            .and_then(|m| m.active_count())
            .map_or_else(|| "busy".to_owned(), |count| count.to_string());
        format!(
            "{report} | light queued {waiting} | packet bytes live/peak/limit {}/{}/{} | overworld cache {cached} | chunk frames {frames} | mobs {mobs}",
            packets.used_bytes, packets.peak_bytes, packets.limit_bytes
        )
    }

    pub fn report(&self) -> String {
        let report = self.tick_report();
        let tnt = self
            .tnt
            .as_ref()
            .map(|tnt| format!(" | {}", tnt.status()))
            .unwrap_or_default();
        format!(
            "{report} | items {}{tnt}",
            self.drops.as_ref().map_or(0, |drops| drops.count())
        )
    }
    pub fn is_operator(&self, uuid: Uuid) -> bool {
        self.operators.lock().is_ok_and(|ops| ops.is_operator(uuid))
    }
    #[cfg(test)]
    pub fn update_operator(&self, name: &str, add: bool) -> Result<bool> {
        let online = self
            .players
            .snapshots()?
            .into_iter()
            .find(|player| player.name.eq_ignore_ascii_case(name));
        let mut operators = self
            .operators
            .lock()
            .map_err(|_| "operator lock poisoned")?;
        if add {
            let player =
                online.ok_or("The player must be connected before receiving operator access")?;
            Ok(operators.grant(player.uuid, &player.name, 4)?)
        } else {
            let uuid = Uuid::parse_str(name)
                .ok()
                .or_else(|| operators.lookup_by_name(name).map(|entry| entry.uuid))
                .or_else(|| online.map(|player| player.uuid))
                .ok_or("Operator not found")?;
            Ok(operators.revoke(uuid)?)
        }
    }
    /// The output stays with the caller, whose lease covers the actions until they are done.
    fn apply_rust_output<'a>(
        &'a self,
        plugin: &'a str,
        output: &crate::rust_plugins::RustCallbackOutput,
    ) -> impl Future<Output = plugin_effects::Applied> + Send + use<'a> {
        let usage = output.stats();
        tracing::debug!(
            plugin,
            fuel = usage.fuel_consumed,
            native_calls = usage.native_calls,
            segments = usage.segments,
            "Rust callback completed"
        );
        self.apply_actions(plugin, output.actions().to_vec())
    }

    pub async fn event(&self, event: Event) -> Result<()> {
        self.event_with_context(
            event,
            None,
            NativeCallbackContext {
                source: NativeSource::Server,
            },
        )
        .await
    }

    async fn player_context(
        &self,
        uuid: Uuid,
        session: Option<i32>,
    ) -> Result<crate::plugin_services::NativeEventContext> {
        let deadline = tokio::time::Instant::now() + Duration::from_millis(250);
        loop {
            let attempt = match session {
                Some(session) => self.queries.player_context(uuid, session),
                None => match self.players.snapshot_of(uuid) {
                    Ok(Some(player)) => self.queries.player_context(uuid, player.id),
                    Ok(None) => Err(crate::plugin_services::NativeQueryError::new(
                        crate::plugin_services::NativeErrorCode::StaleSession,
                        "Player is not connected",
                    )),
                    Err(_) => Err(crate::plugin_services::NativeQueryError::new(
                        crate::plugin_services::NativeErrorCode::Unavailable,
                        "Player registry is busy",
                    )),
                },
            };
            match attempt {
                Ok(context) => return Ok(context),
                Err(error)
                    if error.code == crate::plugin_services::NativeErrorCode::Unavailable
                        && tokio::time::Instant::now() < deadline =>
                {
                    tokio::time::sleep(Duration::from_millis(1)).await;
                }
                Err(error) => return Err(error.into()),
            }
        }
    }

    pub async fn player_event(
        &self,
        uuid: Uuid,
        session: i32,
        name: &str,
        joining: bool,
    ) -> Result<()> {
        let result = if joining {
            self.player_join(uuid, session, name).await
        } else {
            self.player_quit(uuid, session, name).await
        };
        self.paper_session(uuid, session, joining).await;
        result
    }

    async fn player_join(&self, uuid: Uuid, session: i32, name: &str) -> Result<()> {
        let deadline = tokio::time::Instant::now() + Duration::from_secs(10);
        let admission = self.lifecycle.token();
        admission.check()?;
        match self.players.snapshot_of(uuid)? {
            Some(player) if player.id == session && player.name == name => {}
            _ => return Err("player Join identity is no longer active".into()),
        }
        admission.check()?;
        let admission = admission.admitted_child();
        let recipients = self.plugins.recipients();
        {
            let mut receipts = self
                .player_events
                .lock()
                .map_err(|_| "player event receipt lock poisoned")?;
            if receipts.len() >= self.properties.max_players
                || receipts.contains_key(&(uuid, session))
            {
                return Err("player Join is already active or its capacity is exhausted".into());
            }
            receipts.insert((uuid, session), PlayerEventReceipt::default());
        }
        let event = Event::PlayerJoin {
            uuid: uuid.to_string(),
            name: name.into(),
        };
        let context = NativeCallbackContext {
            source: NativeSource::Player {
                uuid,
                session_id: session,
            },
        };
        let mut failures = Vec::new();
        if let Some(java) = self.java.current() {
            let player = self.player_context(uuid, Some(session)).await?;
            match java
                .dispatch_admitted_join(event.clone(), player, &admission)
                .await
            {
                Ok(results) => {
                    self.player_events
                        .lock()
                        .map_err(|_| "player event receipt lock poisoned")?
                        .get_mut(&(uuid, session))
                        .ok_or("player Join receipt disappeared")?
                        .java = Some(java.generation());
                    for result in results {
                        if let Some(error) = &result.error {
                            tracing::error!(plugin=result.name,%error,"Java Join callback failed");
                        }
                        self.apply_java(result).await;
                    }
                }
                Err(error) => {
                    tracing::warn!(%error,"Java Join delivery failed");
                    if matches!(
                        error,
                        crate::java_plugins::JavaPluginError::QueueFull
                            | crate::java_plugins::JavaPluginError::Timeout
                            | crate::java_plugins::JavaPluginError::RequestTooLarge
                            | crate::java_plugins::JavaPluginError::Rejected
                            | crate::java_plugins::JavaPluginError::Cancelled(_)
                    ) {
                        failures.push(error.to_string());
                    }
                }
            }
        }
        for recipient in recipients {
            let results = self
                .plugins
                .dispatch_admitted_join(
                    &event,
                    &context,
                    std::slice::from_ref(&recipient),
                    &admission,
                    deadline,
                )
                .await?;
            for result in results {
                match result.result {
                    Ok(output) => {
                        let recipient = result
                            .recipient
                            .ok_or("delivered Rust Join has no recipient")?;
                        if recipient.name() != result.name {
                            return Err("Rust Join recipient identity mismatch".into());
                        }
                        tracing::debug!(
                            plugin = recipient.name(),
                            generation = recipient.generation(),
                            "Rust Join delivered"
                        );
                        self.player_events
                            .lock()
                            .map_err(|_| "player event receipt lock poisoned")?
                            .get_mut(&(uuid, session))
                            .ok_or("player Join receipt disappeared")?
                            .rust
                            .push(recipient);
                        self.apply_rust_output(&result.name, &output).await;
                    }
                    Err(error) => {
                        tracing::warn!(plugin=result.name,%error,delivery=?result.delivery,"Rust Join delivery failed");
                        if result.delivery == RustDelivery::NotAdmitted {
                            failures.push(format!("Rust plugin {}: {error}", result.name));
                        }
                    }
                }
            }
        }
        if failures.is_empty() {
            Ok(())
        } else {
            Err(failures.join("; ").into())
        }
    }

    async fn player_quit(&self, uuid: Uuid, session: i32, name: &str) -> Result<()> {
        let deadline = tokio::time::Instant::now() + Duration::from_secs(10);
        let deadline = self
            .lifecycle
            .cleanup_deadline()
            .map_or(deadline, |cleanup| cleanup.min(deadline));
        let receipt = self
            .player_events
            .lock()
            .map_err(|_| "player event receipt lock poisoned")?
            .remove(&(uuid, session));
        let Some(receipt) = receipt else {
            return Ok(());
        };
        let event = Event::PlayerQuit {
            uuid: uuid.to_string(),
            name: name.into(),
        };
        let source = NativeCallbackContext {
            source: NativeSource::Player {
                uuid,
                session_id: session,
            },
        };
        let mut failures = Vec::new();
        if let Some(java) = self
            .java
            .current()
            .filter(|java| receipt.java == Some(java.generation()))
        {
            match self.player_context(uuid, Some(session)).await {
                Ok(context) => match java
                    .dispatch_with_context(event.clone(), None, context)
                    .await
                {
                    Ok(results) => {
                        for result in results {
                            if let Some(error) = &result.error {
                                tracing::error!(plugin=result.name,%error,"Java Quit callback failed");
                            }
                            self.apply_java(result).await;
                        }
                    }
                    Err(error) => {
                        tracing::warn!(%error,"Java Quit delivery failed");
                        failures.push(error.to_string());
                    }
                },
                Err(error) => failures.push(format!("Java player quit context: {error}")),
            }
        }
        let stop = self.lifecycle.cleanup_token();
        for recipient in receipt.rust {
            match self
                .plugins
                .dispatch_to_recipients(
                    &event,
                    &source,
                    std::slice::from_ref(&recipient),
                    &stop,
                    deadline,
                )
                .await
            {
                Ok(results) => {
                    for result in results {
                        match result.result {
                            Ok(output) => {
                                self.apply_rust_output(&result.name, &output).await;
                            }
                            Err(error) => {
                                tracing::warn!(plugin=result.name,%error,delivery=?result.delivery,"Rust Quit delivery failed");
                                if result.delivery == RustDelivery::NotAdmitted {
                                    failures
                                        .push(format!("Rust player quit {}: {error}", result.name));
                                }
                            }
                        }
                    }
                }
                Err(error) => failures.push(error.to_string()),
            }
        }
        if failures.is_empty() {
            Ok(())
        } else {
            Err(failures.join("; ").into())
        }
    }

    async fn event_with_context(
        &self,
        event: Event,
        context: Option<crate::plugin_services::NativeEventContext>,
        source: NativeCallbackContext,
    ) -> Result<()> {
        if let Event::Tick { tick } = &event {
            self.tick.fetch_max(*tick, Ordering::Release);
        }
        let disabling = matches!(event, Event::Disable);
        let mut failures = Vec::new();
        if let Some(java) = self.java.current() {
            let results = if disabling {
                java.shutdown().await
            } else if let Some(context) = context {
                java.dispatch_with_context(event.clone(), None, context)
                    .await
            } else {
                java.dispatch(event.clone(), None).await
            };
            match results {
                Ok(results) => {
                    for result in results {
                        if let Some(error) = &result.error {
                            tracing::error!(plugin=result.name,%error,"Java plugin callback failed");
                            if disabling {
                                failures.push(format!("Java plugin {}: {error}", result.name));
                            }
                        }
                        self.apply_java(result).await;
                    }
                }
                Err(error) => {
                    tracing::warn!(%error,"Java plugin event failed");
                    if disabling {
                        failures.push(format!("Java host: {error}"));
                    }
                }
            }
        }
        if let Err(error) = self.dispatch_rust_event(event, source).await {
            failures.push(error.to_string());
        }
        if failures.is_empty() {
            Ok(())
        } else {
            Err(failures.join("; ").into())
        }
    }

    async fn dispatch_rust_event(&self, event: Event, source: NativeCallbackContext) -> Result<()> {
        let disabling = matches!(event, Event::Disable);
        let deadline =
            tokio::time::Instant::now() + Duration::from_secs(if disabling { 5 } else { 1 });
        let results = if disabling {
            self.plugins.shutdown(deadline).await
        } else {
            let stop = if matches!(event, Event::PlayerQuit { .. }) {
                self.lifecycle.cleanup_token()
            } else {
                self.lifecycle.token()
            };
            self.plugins
                .dispatch(&event, &source, None, &stop, deadline)
                .await
        };
        let mut failures = Vec::new();
        for result in results {
            match result.result {
                Ok(output) => {
                    self.apply_rust_output(&result.name, &output).await;
                }
                Err(error) => {
                    tracing::error!(%error,plugin=result.name,"Rust plugin callback failed");
                    if disabling {
                        failures.push(format!("Rust plugin {}: {error}", result.name));
                    }
                }
            }
        }
        if failures.is_empty() {
            Ok(())
        } else {
            Err(failures.join("; ").into())
        }
    }
}

/// A block position as packets carry it.
pub(crate) fn packed_position([x, y, z]: [i32; 3]) -> i64 {
    ((i64::from(x) & 0x3ffffff) << 38) | ((i64::from(z) & 0x3ffffff) << 12) | (i64::from(y) & 0xfff)
}

pub fn block_update(x: i32, y: i32, z: i32, state: u32) -> Vec<u8> {
    let mut packet = vec![8];
    packet.extend_from_slice(&packed_position([x, y, z]).to_be_bytes());
    zerqon_protocol::codec::put_varint(state as i32, &mut packet);
    packet
}

pub struct PreparedChunk {
    bytes: bytes::Bytes,
    pub(crate) framed: bool,
    version: Option<zerqon_world::NeighborhoodVersion>,
    _output: tokio::sync::OwnedSemaphorePermit,
    _completion: PreparedChunkCompletion,
}

#[derive(Clone, Default)]
pub struct ChunkSnapshotFence(Arc<AtomicBool>);

impl ChunkSnapshotFence {
    pub fn started(&self) -> bool {
        self.0.load(Ordering::Acquire)
    }

    fn mark(&self) {
        self.0.store(true, Ordering::Release);
    }
}

enum ChunkPreparation {
    Ready(PreparedChunk),
    Missing,
    Expired,
}

impl PreparedChunk {
    pub fn bytes(&self) -> &[u8] {
        &self.bytes
    }
}

impl std::fmt::Debug for PreparedChunk {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter
            .debug_struct("PreparedChunk")
            .field("bytes", &self.bytes.len())
            .finish()
    }
}

struct PreparedChunkCompletion(Option<crate::lifecycle::JobGuard>);

impl Drop for PreparedChunkCompletion {
    fn drop(&mut self) {
        if let Some(job) = self.0.take() {
            job.finish(Ok(()));
        }
    }
}

pub struct World {
    pub(crate) seed: u64,
    pub(crate) portals: crate::portals::PortalIndex,
    pub(crate) gates: crate::gateways::Gates,
    daylight: Mutex<daylight::Daylight>,
    border: Mutex<border::Border>,
    forced: Mutex<forced::Forced>,
    cooking_epoch: u64,
    new_chunks: Arc<NewChunks>,
    hearths: hearths::Hearths,
    beacons: beacons::Beacons,
    pub(crate) dimension: Dimension,
    generator: Generator,
    /// Builds structures for commands, in any kind of world.
    architect: OnceLock<Arc<Builder>>,
    generated_spawn: [i32; 3],
    pub(crate) players: crate::players::WorldPlayers,
    shutdown: watch::Sender<bool>,
    failed: Arc<AtomicBool>,
    gameplay: Arc<RwLock<()>>,
    pub(crate) store: Arc<WorldStore>,
    cache: Arc<Mutex<ChunkCache>>,
    frames: Mutex<chunk_frames::Frames>,
    light_queue: Arc<relight::Queue>,
    fluids: Arc<fluids::Queue>,
    gravity: Arc<gravity::Queue>,
    redstone: Arc<redstone::Queue>,
    environment_loading: AtomicBool,
    workers: ChunkWorkers,
    inflight: Arc<Semaphore>,
    packet_output: Arc<Semaphore>,
    data: Arc<GameData>,
    stripes: Arc<[Mutex<()>; 64]>,
    lifecycle: crate::lifecycle::Lifecycle,
}
impl World {
    pub(crate) fn native_spawn(&self) -> crate::plugin_services::NativePosition {
        let spawn = self.spawn();
        crate::plugin_services::NativePosition {
            x: f64::from(spawn.position[0]),
            y: f64::from(spawn.position[1]),
            z: f64::from(spawn.position[2]),
            yaw: spawn.yaw,
            pitch: spawn.pitch,
        }
    }
    pub fn descriptor(&self, name: &str) -> Result<crate::plugin_services::NativeWorld> {
        use crate::plugin_services::{NativeEnvironment, NativeWorld};
        let min_height = self.dimension.min_y();
        let descriptor = NativeWorld {
            uuid: self.store.uuid()?,
            name: format!("{name}{}", self.dimension.folder_suffix()),
            key: self.dimension.key().into(),
            dimension: self.dimension.key().into(),
            environment: match self.dimension {
                Dimension::Overworld => NativeEnvironment::Normal,
                Dimension::Nether => NativeEnvironment::Nether,
                Dimension::End => NativeEnvironment::TheEnd,
            },
            min_height,
            max_height: min_height + self.dimension.height() as i32,
            spawn: self.native_spawn(),
        };
        if !descriptor.valid() {
            return Err("invalid native world descriptor".into());
        }
        Ok(descriptor)
    }
    pub fn check_available(&self) -> Result<()> {
        let stopping = *self.shutdown.borrow();
        self.check_health()?;
        if stopping {
            return Err(crate::lifecycle::Stopped.into());
        }
        Ok(())
    }
    pub async fn gameplay_read(&self) -> tokio::sync::OwnedRwLockReadGuard<()> {
        Arc::clone(&self.gameplay).read_owned().await
    }
    pub(crate) fn storage(&self) -> Arc<WorldStore> {
        Arc::clone(&self.store)
    }
    pub(crate) fn stop_after_storage_failure(&self) {
        fail_world(&self.failed, &self.shutdown);
    }
    pub fn check_health(&self) -> Result<()> {
        self.store.check_available()?;
        if self.failed.load(Ordering::Acquire) {
            return Err(zerqon_world::WorldError::StorageUnavailable.into());
        }
        Ok(())
    }
    pub fn spawn(&self) -> SpawnPoint {
        if self.dimension == Dimension::Overworld
            && let Some(spawn) = self.players.rules().spawn()
        {
            return spawn;
        }
        self.store.metadata().map_or_else(
            || SpawnPoint {
                dimension: "minecraft:overworld".into(),
                position: self.generated_spawn,
                yaw: 0.0,
                pitch: 0.0,
            },
            |metadata| metadata.spawn.clone(),
        )
    }
    pub fn existing_only(&self) -> bool {
        self.store.generation_policy() == GenerationPolicy::ExistingOnly
    }
    fn generate(&self, x: i32, z: i32) -> Chunk {
        generate_chunk(x, z, &self.data, &self.generator)
    }
    pub fn missing_imported_chunk(error: &(dyn std::error::Error + 'static)) -> bool {
        matches!(
            error.downcast_ref::<zerqon_world::WorldError>(),
            Some(zerqon_world::WorldError::MissingImportedChunk { .. })
        )
    }
    pub async fn execute<T: Send + 'static>(
        &self,
        job: impl FnOnce() -> Result<T> + Send + 'static,
    ) -> Result<T> {
        let permit = Arc::clone(&self.inflight).acquire_owned().await?;
        let ticket = self.workers.try_submit(move || Ok(job()))?;
        tokio::task::spawn_blocking(move || {
            let _permit = permit;
            ticket.wait()
        })
        .await??
    }
    pub(crate) fn nearby_chunks(&self, x: f64, z: f64) -> Result<Vec<Arc<Chunk>>> {
        self.check_available()?;
        let (cx, cz) = crate::world_view::center(x, z);
        let mut cache = self.cache.lock().map_err(|_| "chunk cache lock poisoned")?;
        let mut chunks = Vec::with_capacity(9);
        for dx in -1..=1 {
            for dz in -1..=1 {
                if let Some(chunk) = cache.get(cx + dx, cz + dz) {
                    chunks.push(chunk);
                }
            }
        }
        Ok(chunks)
    }

    pub(crate) fn chunk_index(&self) -> Result<zerqon_world::ChunkIndex> {
        self.check_available()?;
        Ok(self
            .cache
            .lock()
            .map_err(|_| "chunk cache lock poisoned")?
            .indexed_snapshot())
    }

    pub fn cached_chunks(&self) -> Result<Vec<Arc<Chunk>>> {
        self.check_available()?;
        Ok(self
            .cache
            .lock()
            .map_err(|_| "chunk cache lock poisoned")?
            .snapshot())
    }
    /// Sample only the columns occupied by survival players. A column might
    /// have been evicted after delivery. Refill from the world worker without
    /// waiting on disk in the tick or keeping a second, unbounded cache.
    pub(crate) fn environment_view(
        self: &Arc<Self>,
        targets: &[crate::players::EnvironmentTarget],
        tick: u64,
    ) -> Result<crate::environment::Columns> {
        self.check_available()?;
        let mut chunks = crate::environment::Columns::new();
        let mut missing = std::collections::BTreeSet::new();
        {
            let mut cache = self.cache.lock().map_err(|_| "chunk cache lock poisoned")?;
            for player in targets
                .iter()
                .filter(|p| p.survival && p.dimension == self.dimension)
            {
                for (x, z) in crate::environment::columns(player.xyz) {
                    if let std::collections::hash_map::Entry::Vacant(slot) = chunks.entry((x, z))
                        && !missing.contains(&(x, z))
                    {
                        if let Some(chunk) = cache.get(x, z) {
                            slot.insert(chunk);
                        } else {
                            missing.insert((x, z));
                        }
                    }
                }
            }
        }
        if !missing.is_empty() && !self.environment_loading.load(Ordering::Acquire) {
            let job = self.lifecycle.register("refresh player surroundings")?;
            if self.environment_loading.swap(true, Ordering::AcqRel) {
                job.finish(Ok(()));
                return Ok(chunks);
            }
            let world = Arc::clone(self);
            let offset = tick as usize % missing.len();
            let limit = missing.len().min(8);
            let missing: Vec<_> = missing
                .iter()
                .copied()
                .cycle()
                .skip(offset)
                .take(limit)
                .collect();
            tokio::spawn(async move {
                for (x, z) in missing {
                    if *world.shutdown.borrow() {
                        break;
                    }
                    if let Err(error) = world.chunk(x, z).await
                        && !World::missing_imported_chunk(error.as_ref())
                    {
                        tracing::warn!(x,z,%error,"Could not restore player surroundings");
                    }
                }
                world.environment_loading.store(false, Ordering::Release);
                job.finish(Ok(()));
            });
        }
        Ok(chunks)
    }

    /// Structures that a command wants, if the official files are there.
    pub(crate) fn architect(&self) -> Option<&Arc<Builder>> {
        self.architect.get()
    }

    /// The building whose own mobs appear here instead of those of the biome.
    pub(crate) fn building_at(&self, at: [i32; 3], bricks: bool) -> Option<&'static str> {
        let builder = self.generator.builder()?;
        builder.inhabited(at, bricks, &self.land())
    }

    /// The names of the structures that have a room here.
    pub(crate) fn structures_at(&self, at: [i32; 3]) -> Vec<String> {
        let builder = self.generator.builder();
        builder.map_or_else(Vec::new, |builder| builder.rooms_at(at, &self.land()))
    }

    /// Whether new chunks get structures.
    pub(crate) fn has_structures(&self) -> bool {
        self.generator.builder().is_some()
    }

    pub(crate) fn land(&self) -> Land<'_> {
        self.generator.land(&self.data)
    }

    /// The inhabitants of new structures. Those without room come later.
    pub(crate) fn take_newborn(&self, most: usize) -> Result<Vec<Newborn>> {
        let mut list = self
            .new_chunks
            .born
            .lock()
            .map_err(|_| "chunk list lock poisoned")?;
        let count = list.mobs.len().min(most);
        Ok(list.mobs.drain(..count).collect())
    }

    /// The carts of new structures whose chunk is loaded.
    pub(crate) fn take_wagons(&self, most: usize) -> Result<Vec<Wagon>> {
        let mut list = self
            .new_chunks
            .born
            .lock()
            .map_err(|_| "chunk list lock poisoned")?;
        if list.carts.is_empty() {
            return Ok(Vec::new());
        }
        let loaded = self.chunk_index()?;
        let mut taken = Vec::new();
        list.carts.retain(|wagon| {
            let [x, _, z] = wagon.at.map(|axis| axis.div_euclid(16));
            let ready = taken.len() < most && loaded.contains_key(&(x, z));
            if ready {
                taken.push(*wagon);
            }
            !ready
        });
        Ok(taken)
    }

    /// The framed items of new structures whose chunk is loaded.
    pub(crate) fn take_frames(&self, most: usize) -> Result<Vec<Hung>> {
        let list = self.new_chunks.born.lock();
        let mut list = list.map_err(|_| "chunk list lock poisoned")?;
        if list.frames.is_empty() {
            return Ok(Vec::new());
        }
        let loaded = self.chunk_index()?;
        let mut taken = Vec::new();
        list.frames.retain(|hung| {
            let [x, _, z] = hung.at.map(|axis| axis.div_euclid(16));
            let ready = taken.len() < most && loaded.contains_key(&(x, z));
            if ready {
                taken.push(*hung);
            }
            !ready
        });
        Ok(taken)
    }

    /// Whether the land itself put a gateway here, which leads back to the middle.
    pub(crate) fn natural_gateway(&self, at: [i32; 3]) -> bool {
        let Generator::End(end, _) = &self.generator else {
            return false;
        };
        end.gateway_in(at[0].div_euclid(16), at[2].div_euclid(16)) == Some(at)
    }

    pub(crate) fn has_newborn(&self) -> bool {
        self.new_chunks
            .born
            .lock()
            .is_ok_and(|list| !list.mobs.is_empty())
    }

    pub(crate) fn keep_newborn(&self, newborn: Arrivals) -> Result<()> {
        let list = self.new_chunks.born.lock();
        let mut list = list.map_err(|_| "chunk list lock poisoned")?;
        enqueue(&mut list, newborn);
        Ok(())
    }

    /// Chunks that wait for their first animals.
    pub(crate) fn take_new_chunks(&self, most: usize) -> Result<Vec<(i32, i32)>> {
        let mut list = self
            .new_chunks
            .list
            .lock()
            .map_err(|_| "chunk list lock poisoned")?;
        let kept = list.len().saturating_sub(most);
        Ok(list.split_off(kept))
    }

    pub async fn chunk(&self, x: i32, z: i32) -> Result<Arc<Chunk>> {
        self.check_available()?;
        let redstone = Arc::clone(&self.redstone);
        let store = Arc::clone(&self.store);
        let cache = Arc::clone(&self.cache);
        let data = Arc::clone(&self.data);
        let generator = self.generator.clone();
        let stripes = Arc::clone(&self.stripes);
        let new_chunks = Arc::clone(&self.new_chunks);
        self.execute(move || {
            let _guard = stripes[stripe(x, z)]
                .lock()
                .map_err(|_| "chunk lock poisoned")?;
            store.check_available()?;
            let cached = cache.lock().map_err(|_| "cache lock poisoned")?.get(x, z);
            if let Some(chunk) = cached {
                return Ok(chunk);
            }
            let chunk = load_or_generate(&store, x, z, &data, &generator, &new_chunks)?;
            let chunk = Arc::new(chunk);
            validate_chunk(&chunk, &data)?;
            redstone.loaded(&chunk, &data);
            cache
                .lock()
                .map_err(|_| "cache lock poisoned")?
                .insert(Arc::clone(&chunk));
            Ok(chunk)
        })
        .await
    }
    #[expect(clippy::too_many_arguments)]
    fn new(
        seed: u64,
        dimension: Dimension,
        store: WorldStore,
        settings: &Settings,
        data: Arc<GameData>,
        gameplay: Arc<RwLock<()>>,
        players: crate::players::WorldPlayers,
        shutdown: watch::Sender<bool>,
        lifecycle: crate::lifecycle::Lifecycle,
        generator: Generator,
    ) -> Result<Self> {
        let path = store.root().to_owned();
        let path = path.as_path();
        let store = Arc::new(store);
        if dimension == Dimension::Overworld {
            players.rules().open(&store)?;
            *players.board()? = crate::scoreboard::Board::open(&store)?;
        }
        let failed = Arc::new(AtomicBool::new(false));
        if settings.world_sync_interval_ms > 0 {
            store.set_deferred_sync(true);
            spawn_world_sync(
                Arc::downgrade(&store),
                Duration::from_millis(settings.world_sync_interval_ms),
                Arc::clone(&failed),
                shutdown.clone(),
            )?;
        }
        let daylight = Mutex::new(daylight::Daylight::open(
            path,
            store.uuid()?,
            store.metadata().map_or(0, |m| m.source_game_time),
        )?);
        if let Some(metadata) = store.metadata() {
            let [x, _, z] = metadata.spawn.position;
            let spawn = store
                .load(x.div_euclid(16), z.div_euclid(16))?
                .ok_or("imported spawn chunk is unavailable")?;
            validate_chunk(&spawn, &data)?;
        }
        let forced = forced::Forced::open(path)?;
        let mut cache = ChunkCache::with_limits(settings.chunk_cache_capacity, 256 * 1024 * 1024)?;
        cache.pin(forced.all().iter().copied().collect());
        Ok(Self {
            seed,
            portals: crate::portals::PortalIndex::open(path),
            gates: crate::gateways::Gates::open(path),
            fluids: Arc::new(fluids::Queue::open(path, store.uuid()?, dimension)?),
            gravity: Arc::default(),
            redstone: Arc::new(redstone::Queue::open(path, store.uuid()?, dimension)?),
            cooking_epoch: Uuid::new_v4().as_u128() as u64,
            new_chunks: Arc::new(NewChunks {
                seed,
                painted: AtomicBool::new(false),
                list: Mutex::default(),
                born: Mutex::default(),
            }),
            hearths: hearths::Hearths::default(),
            beacons: beacons::Beacons::default(),
            daylight,
            border: Mutex::new(border::Border::open(path)?),
            dimension,
            generated_spawn: generator.spawn(&data),
            generator,
            architect: OnceLock::new(),
            players,
            shutdown,
            failed,
            gameplay,
            store,
            cache: Arc::new(Mutex::new(cache)),
            forced: Mutex::new(forced),
            light_queue: Arc::default(),
            frames: Mutex::default(),
            environment_loading: AtomicBool::new(false),
            workers: ChunkWorkers::new(settings.world_threads, settings.work_queue_capacity)?,
            inflight: Arc::new(Semaphore::new(settings.work_queue_capacity)),
            packet_output: Arc::new(Semaphore::new(32 * 1024 * 1024)),
            data,
            stripes: Arc::new(std::array::from_fn(|_| Mutex::new(()))),
            lifecycle,
        })
    }
    pub async fn packet(self: &Arc<Self>, x: i32, z: i32) -> Result<Vec<u8>> {
        let prepared = self
            .prepare_packet(
                x,
                z,
                &self.lifecycle.token(),
                tokio::time::Instant::now() + Duration::from_secs(30),
            )
            .await?;
        Ok(prepared.bytes.to_vec())
    }

    pub async fn prepare_packet(
        self: &Arc<Self>,
        x: i32,
        z: i32,
        parent: &crate::lifecycle::StopToken,
        deadline: tokio::time::Instant,
    ) -> Result<PreparedChunk> {
        self.prepare_packet_with_fence(x, z, parent, deadline, ChunkSnapshotFence::default())
            .await
    }

    pub async fn prepare_packet_with_fence(
        self: &Arc<Self>,
        x: i32,
        z: i32,
        parent: &crate::lifecycle::StopToken,
        deadline: tokio::time::Instant,
        snapshot: ChunkSnapshotFence,
    ) -> Result<PreparedChunk> {
        self.check_available()?;
        parent.check()?;
        if tokio::time::Instant::now() >= deadline {
            return Err(zerqon_world::WorldError::Timeout.into());
        }
        let world = Arc::clone(self);
        let operation = crate::managed_tasks::run(
            &self.lifecycle,
            parent,
            "prepare chunk packet",
            move |stop| async move {
                let output = crate::managed_tasks::cancellable(&stop, async {
                    Ok::<_, Box<dyn std::error::Error + Send + Sync>>(
                        Arc::clone(&world.packet_output)
                            .acquire_many_owned(4 * 1024 * 1024)
                            .await?,
                    )
                })
                .await?;
                let permit = crate::managed_tasks::cancellable(&stop, async {
                    Ok::<_, Box<dyn std::error::Error + Send + Sync>>(
                        Arc::clone(&world.inflight).acquire_owned().await?,
                    )
                })
                .await?;
                stop.check()?;
                world.check_available()?;
                if tokio::time::Instant::now() >= deadline {
                    return Ok(ChunkPreparation::Expired);
                }
                let completion = PreparedChunkCompletion(Some(
                    world.lifecycle.register_cleanup("prepared chunk packet")?,
                ));
                tokio::task::spawn_blocking(move || {
                    let work_permit = permit;
                    stop.check()?;
                    world.check_available()?;
                    if tokio::time::Instant::now() >= deadline {
                        return Ok(ChunkPreparation::Expired);
                    }
                    let store = Arc::clone(&world.store);
                    let cache = Arc::clone(&world.cache);
                    let data = Arc::clone(&world.data);
                    let stripes = Arc::clone(&world.stripes);
                    let failed = Arc::clone(&world.failed);
                    let generator = world.generator.clone();
                    let dimension = world.dimension;
                    let redstone = Arc::clone(&world.redstone);
                    let new_chunks = Arc::clone(&world.new_chunks);
                    let ticket = world.workers.try_submit(move || {
                        snapshot.mark();
                        let _guard = stripes[stripe(x, z)].lock().map_err(|_| {
                            zerqon_world::WorldError::Corrupt("chunk lock poisoned")
                        })?;
                        store.check_available()?;
                        if failed.load(Ordering::Acquire) {
                            return Err(zerqon_world::WorldError::StorageUnavailable);
                        }
                        let cached = cache
                            .lock()
                            .map_err(|_| zerqon_world::WorldError::Corrupt("cache lock poisoned"))?
                            .get(x, z);
                        let chunk = if let Some(chunk) = cached {
                            chunk
                        } else {
                            let chunk =
                                load_or_generate(&store, x, z, &data, &generator, &new_chunks)?;
                            let chunk = Arc::new(chunk);
                            validate_chunk(&chunk, &data)?;
                            redstone.loaded(&chunk, &data);
                            cache
                                .lock()
                                .map_err(|_| {
                                    zerqon_world::WorldError::Corrupt("cache lock poisoned")
                                })?
                                .insert(Arc::clone(&chunk));
                            chunk
                        };
                        let version = cache
                            .lock()
                            .map_err(|_| zerqon_world::WorldError::Corrupt("cache lock poisoned"))?
                            .neighborhood_version(&chunk);
                        let neighbors = relight::neighborhood(x, z, |nx, nz| {
                            if (nx, nz) == (x, z) {
                                Ok(Some(Arc::clone(&chunk)))
                            } else {
                                light_neighbor(&store, &cache, nx, nz, &data, &generator)
                            }
                        })?;
                        let light = crate::lighting::compute(&neighbors, dimension);
                        let packet = generator.encode(&chunk, &data, dimension, Some(&light));
                        packet
                            .map(|bytes| (bytes, version))
                            .map_err(|_| zerqon_world::WorldError::Corrupt("unknown block state"))
                    })?;
                    let result = ticket.wait();
                    drop(work_permit);
                    let (bytes, version) = match result {
                        Ok(bytes) => bytes,
                        Err(zerqon_world::WorldError::MissingImportedChunk { .. }) => {
                            return Ok(ChunkPreparation::Missing);
                        }
                        Err(error) => return Err(error.into()),
                    };
                    if bytes.len() > 2_097_151 {
                        return Err("chunk packet exceeds protocol length limit".into());
                    }
                    Ok::<_, Box<dyn std::error::Error + Send + Sync>>(ChunkPreparation::Ready(
                        PreparedChunk {
                            bytes: bytes.into(),
                            framed: false,
                            version,
                            _output: output,
                            _completion: completion,
                        },
                    ))
                })
                .await?
            },
        );
        tokio::pin!(operation);
        tokio::select! {
            biased;
            result = &mut operation => match result?? {
                ChunkPreparation::Ready(packet) => Ok(packet),
                ChunkPreparation::Missing => Err(zerqon_world::WorldError::MissingImportedChunk { x, z }.into()),
                ChunkPreparation::Expired => Err(zerqon_world::WorldError::Timeout.into()),
            },
            _ = parent.cancelled() => Err(crate::lifecycle::Stopped.into()),
            _ = tokio::time::sleep_until(deadline) => Err(zerqon_world::WorldError::Timeout.into()),
        }
    }
    #[cfg(test)]
    pub async fn set_block(&self, x: i32, y: i32, z: i32, block: u32) -> Result<()> {
        self.check_available()?;
        let gameplay = Arc::clone(&self.gameplay).write_owned().await;
        if x.unsigned_abs() > 30_000_000
            || z.unsigned_abs() > 30_000_000
            || !self.data.is_valid_state(block)
        {
            return Err("invalid block position or state".into());
        }
        let players = self.players.clone();
        let light_queue = Arc::clone(&self.light_queue);
        let fluids = Arc::clone(&self.fluids);
        let redstone = Arc::clone(&self.redstone);
        let gravity = Arc::clone(&self.gravity);
        let dimension = self.dimension;
        let shutdown = self.shutdown.clone();
        let failed = Arc::clone(&self.failed);
        let permit = Arc::clone(&self.inflight).acquire_owned().await?;
        let store = Arc::clone(&self.store);
        let cache = Arc::clone(&self.cache);
        let data = Arc::clone(&self.data);
        let generator = self.generator.clone();
        let stripes = Arc::clone(&self.stripes);
        let ticket = self.workers.try_submit(move || {
            let _gameplay = gameplay;
            let stopping = *shutdown.borrow();
            store.check_available()?;
            if failed.load(Ordering::Acquire) {
                return Err(zerqon_world::WorldError::StorageUnavailable);
            }
            if stopping {
                return Err(zerqon_world::WorldError::Cancelled);
            }
            let cx = x.div_euclid(16);
            let cz = z.div_euclid(16);
            let _guard = stripes[stripe(cx, cz)]
                .lock()
                .map_err(|_| zerqon_world::WorldError::Corrupt("chunk lock poisoned"))?;
            let cached = cache
                .lock()
                .map_err(|_| zerqon_world::WorldError::Corrupt("cache lock poisoned"))?
                .get(cx, cz);
            let mut chunk = if let Some(chunk) = cached {
                (*chunk).clone()
            } else {
                store
                    .load(cx, cz)?
                    .unwrap_or_else(|| generate_chunk(cx, cz, &data, &generator))
            };
            validate_chunk(&chunk, &data)?;
            let old = chunk
                .get_block(x.rem_euclid(16) as u8, y, z.rem_euclid(16) as u8)
                .ok_or(zerqon_world::WorldError::OutOfBounds)?;
            if old != block {
                chunk.set_block_entity(x.rem_euclid(16) as u8, y, z.rem_euclid(16) as u8, None)?;
            }
            if let Some(kind) = data.container_key(block)
                && chunk
                    .block_entity(x.rem_euclid(16) as u8, y, z.rem_euclid(16) as u8)
                    .is_none()
            {
                let payload = crate::menus::empty_container(store.uuid()?, [x, y, z], kind)
                    .map_err(|error| zerqon_world::WorldError::Storage(error.to_string()))?;
                chunk.set_block_entity(
                    x.rem_euclid(16) as u8,
                    y,
                    z.rem_euclid(16) as u8,
                    Some(payload),
                )?;
            }
            chunk.set_block(x.rem_euclid(16) as u8, y, z.rem_euclid(16) as u8, block)?;
            if let Err(error) = store.save(&chunk) {
                if store.check_available().is_err() {
                    fail_world(&failed, &shutdown);
                }
                return Err(error);
            }
            match cache.lock() {
                Ok(mut cache) => {
                    cache.insert(Arc::new(chunk));
                    if old != block {
                        let pos = [x, y, z];
                        if fluids.changed(&data, &mut cache, [(pos, block)]).is_err()
                            || redstone.changed(&mut cache, [(pos, old, block)]).is_err()
                        {
                            fail_world(&failed, &shutdown);
                            return Err(zerqon_world::WorldError::StorageUnavailable);
                        }
                        gravity.changed(pos);
                    }
                }
                Err(_) => {
                    fail_world(&failed, &shutdown);
                    return Err(zerqon_world::WorldError::StorageUnavailable);
                }
            }
            let mut changes = relight::Changes::default();
            changes.record(dimension, [x, y, z], old, block);
            if players
                .send_chunk_updates(&[((cx, cz), block_update(x, y, z, block).into())])
                .is_err()
                || light_queue.submit(changes, &players).is_err()
            {
                fail_world(&failed, &shutdown);
                return Err(zerqon_world::WorldError::StorageUnavailable);
            }
            Ok(())
        })?;
        let result = tokio::task::spawn_blocking(move || {
            let _permit = permit;
            ticket.wait()
        })
        .await?;
        match result {
            Ok(()) => Ok(()),
            Err(zerqon_world::WorldError::Cancelled) => Err(crate::lifecycle::Stopped.into()),
            Err(error) => Err(error.into()),
        }
    }
}

/// The land of a dimension and, if the server wants them, its structures.
#[derive(Clone, Debug)]
pub(crate) enum Generator {
    Flat,
    Normal(Overworld, Option<Arc<Builder>>),
    Nether(NetherGenerator, Option<Arc<Builder>>),
    End(EndWorld, Option<Arc<Builder>>),
}

/// The bare land, as structures ask for it.
pub(crate) struct Land<'a> {
    generator: &'a Generator,
    data: &'a GameData,
}

impl crate::structures::Terrain for Land<'_> {
    fn surface(&self, x: i32, z: i32) -> i32 {
        match self.generator {
            Generator::Normal(..) => self.floor(x, z).max(zerqon_world::NORMAL_SEA_LEVEL),
            _ => self.floor(x, z),
        }
    }
    fn floor(&self, x: i32, z: i32) -> i32 {
        let (x, z) = (i64::from(x), i64::from(z));
        match self.generator {
            Generator::Flat => 63,
            Generator::Normal(generator, _) => generator.surface_height(x, z),
            // The first free layer is known there.
            Generator::Nether(generator, _) => generator.floor_at(x, z).map_or(31, |y| y - 1),
            Generator::End(generator, _) => generator.surface_at(x, z).unwrap_or(0),
        }
    }
    fn biome(&self, x: i32, z: i32) -> &str {
        let biome = self.generator.biome(x, z, self.data);
        self.data.biome_name(biome).unwrap_or_default()
    }
    fn biome_in(&self, at: [i32; 3]) -> &str {
        let biome = self.generator.biome_in(at, self.data);
        self.data.biome_name(biome).unwrap_or_default()
    }
    fn biomes(&self) -> Vec<&str> {
        let tag = match self.generator {
            Generator::Flat => return vec!["minecraft:plains"],
            Generator::Normal(land, _) => {
                let ids = land.biomes().into_iter();
                return ids.filter_map(|id| self.data.biome_name(id)).collect();
            }
            Generator::Nether(..) => "minecraft:is_nether",
            Generator::End(..) => "minecraft:is_end",
        };
        let biomes = self.data.biome_tag(tag).into_iter().flatten();
        biomes.map(String::as_str).collect()
    }
    fn heights(&self) -> [i32; 2] {
        match self.generator {
            Generator::Flat | Generator::Normal(..) => [zerqon_world::MIN_Y, 319],
            Generator::Nether(..) => [0, zerqon_world::NETHER_CEILING],
            Generator::End(..) => [0, 255],
        }
    }
}

impl Generator {
    pub(crate) fn land<'a>(&'a self, data: &'a GameData) -> Land<'a> {
        Land {
            generator: self,
            data,
        }
    }
    pub(crate) fn builder(&self) -> Option<&Arc<Builder>> {
        match self {
            Self::Flat => None,
            Self::Normal(_, builder) | Self::Nether(_, builder) | Self::End(_, builder) => {
                builder.as_ref()
            }
        }
    }
    /// A new chunk with its structures, and the mobs that live in them.
    pub(crate) fn generate(&self, x: i32, z: i32, data: &GameData) -> (Chunk, Arrivals) {
        let land = self.land(data);
        let builder = self.builder();
        let sites = builder.map(|builder| builder.near(x, z, &land));
        let sites = sites.unwrap_or_default();
        let chunk = match self {
            Self::Flat => Chunk::flat(x, z, data.flat),
            Self::Normal(generator, Some(builder)) if !sites.is_empty() => {
                generator.generate_shaped(x, z, &builder.shape(&sites))
            }
            Self::Normal(generator, _) => generator.generate(x, z),
            Self::Nether(generator, _) => generator.generate(x, z),
            Self::End(generator, builder) => generator.generate_beside(x, z, &|x, z| {
                builder.as_ref().is_some_and(|builder| {
                    let sites = builder.near(x.div_euclid(16), z.div_euclid(16), &land);
                    sites.iter().any(|site| site.covers(x, z))
                })
            }),
        };
        let rooms = match self {
            Self::Normal(generator, Some(_)) => generator.dungeons(x, z),
            _ => Vec::new(),
        };
        match builder {
            Some(builder) if !sites.is_empty() || !rooms.is_empty() => {
                builder.raise(chunk, &sites, &rooms)
            }
            _ => (chunk, Arrivals::default()),
        }
    }
    fn biome(&self, x: i32, z: i32, data: &GameData) -> i32 {
        let (x, z) = (i64::from(x), i64::from(z));
        match self {
            Self::Flat => data.plains_biome,
            Self::Normal(generator, _) => generator.biome_at(x, z),
            Self::Nether(generator, _) => generator.biome_at(x, z),
            Self::End(generator, _) => generator.biome_at(x, z),
        }
    }
    fn biome_in(&self, [x, y, z]: [i32; 3], data: &GameData) -> i32 {
        match self {
            Self::Normal(generator, _) => {
                let cell = |axis: i32| i64::from(axis.div_euclid(4) * 4);
                generator
                    .layers(cell(x), cell(z))
                    .at(y.div_euclid(4) * 4 + 2)
            }
            _ => self.biome(x, z, data),
        }
    }
    fn persistent(&self) -> bool {
        !matches!(self, Self::Flat)
    }
    fn encode(
        &self,
        chunk: &Chunk,
        data: &GameData,
        dimension: Dimension,
        light: Option<&crate::lighting::ChunkLight>,
    ) -> std::result::Result<Vec<u8>, crate::packets::PacketError> {
        let layers = || {
            light.map(|light| crate::packets::LightLayers {
                sky: light.sky.as_deref(),
                block: &light.block,
            })
        };
        let land = self.layers();
        crate::packets::chunk_in(chunk, data, dimension, land.as_deref(), layers())
    }
    /// The biomes of a chunk alone, for clients that have it already.
    fn encode_biomes(&self, chunk: &Chunk, data: &GameData, dimension: Dimension) -> Vec<u8> {
        crate::packets::chunk_biomes(chunk, data, dimension, self.layers().as_deref())
    }
    /// The biomes of any place. A flat world has only one.
    fn layers<'a>(&'a self) -> Option<Box<dyn Fn(i64, i64) -> Layers<'a> + 'a>> {
        Some(match self {
            Self::Flat => return None,
            Self::Normal(generator, _) => Box::new(|x, z| generator.layers(x, z)),
            Self::Nether(generator, _) => Box::new(|x, z| Layers::flat(generator.biome_at(x, z))),
            Self::End(generator, _) => Box::new(|x, z| Layers::flat(generator.biome_at(x, z))),
        })
    }
    fn spawn(&self, data: &GameData) -> [i32; 3] {
        match self {
            Self::Flat => [0, 64, 0],
            Self::Normal(generator, _) => normal_spawn(generator, data),
            Self::Nether(generator, _) => [0, generator.floor_at(0, 0).unwrap_or(64), 0],
            Self::End(..) => zerqon_world::END_SPAWN,
        }
    }
}

fn generate_chunk(x: i32, z: i32, data: &GameData, generator: &Generator) -> Chunk {
    generator.generate(x, z, data).0
}

fn light_neighbor(
    store: &WorldStore,
    cache: &Mutex<zerqon_world::ChunkCache>,
    x: i32,
    z: i32,
    data: &GameData,
    generator: &Generator,
) -> std::result::Result<Option<Arc<Chunk>>, zerqon_world::WorldError> {
    use zerqon_world::WorldError;
    if let Some(chunk) = cache
        .lock()
        .map_err(|_| WorldError::Corrupt("cache lock poisoned"))?
        .get(x, z)
    {
        return Ok(Some(chunk));
    }
    match store.load(x, z) {
        Ok(Some(chunk)) => {
            validate_chunk(&chunk, data)?;
            Ok(Some(Arc::new(chunk)))
        }
        Ok(None) if store.generation_policy() != GenerationPolicy::ExistingOnly => {
            Ok(Some(Arc::new(generate_chunk(x, z, data, generator))))
        }
        Ok(None) | Err(WorldError::MissingImportedChunk { .. }) => Ok(None),
        Err(error) => Err(error),
    }
}

fn load_or_generate(
    store: &WorldStore,
    x: i32,
    z: i32,
    data: &GameData,
    generator: &Generator,
    new_chunks: &NewChunks,
) -> std::result::Result<Chunk, zerqon_world::WorldError> {
    if let Some(chunk) = store.load(x, z)? {
        new_chunks.notice_biomes(&chunk);
        return Ok(chunk);
    }
    let (chunk, born) = generator.generate(x, z, data);
    validate_chunk(&chunk, data)?;
    let herd = begins_with_animals(new_chunks.seed, x, z, data, generator);
    // Without a record of it the same chunk would get its animals again.
    if generator.persistent() || herd || !born.is_empty() {
        store.save(&chunk)?;
    }
    if herd {
        let list = new_chunks.list.lock();
        let mut list =
            list.map_err(|_| zerqon_world::WorldError::Corrupt("chunk list poisoned"))?;
        if list.len() < 4096 {
            list.push((x, z));
        }
    }
    if !born.is_empty() {
        let list = new_chunks.born.lock();
        let mut list =
            list.map_err(|_| zerqon_world::WorldError::Corrupt("chunk list poisoned"))?;
        enqueue(&mut list, born);
    }
    Ok(chunk)
}

/// The most inhabitants that wait for their chunk.
const MAX_NEWBORN: usize = 4096;

/// Those that have waited longest make room, because their chunk is far away by now.
fn enqueue(list: &mut Arrivals, newborn: Arrivals) {
    list.mobs.extend(newborn.mobs);
    list.carts.extend(newborn.carts);
    let excess = list.mobs.len().saturating_sub(MAX_NEWBORN);
    list.mobs.drain(..excess);
    let excess = list.carts.len().saturating_sub(MAX_NEWBORN);
    list.carts.drain(..excess);
    list.frames.extend(newborn.frames);
    let excess = list.frames.len().saturating_sub(MAX_NEWBORN);
    list.frames.drain(..excess);
}

/// What is known of chunks since they were loaded or made.
struct NewChunks {
    seed: u64,
    /// Whether one of them has other biomes than those of the generator.
    painted: AtomicBool,
    /// Chunks that nobody has seen before and that begin with animals.
    list: Mutex<Vec<(i32, i32)>>,
    /// The inhabitants of new structures.
    born: Mutex<Arrivals>,
}

/// The same chunk always has the same luck, however often it is made.
fn begins_with_animals(seed: u64, x: i32, z: i32, data: &GameData, generator: &Generator) -> bool {
    let biome = generator.biome(x * 16 + 8, z * 16 + 8, data);
    let Some(name) = data.biome_name(biome) else {
        return false;
    };
    let mut mix = seed ^ (x as u32 as u64) << 32 ^ z as u32 as u64;
    for factor in [0xbf58_476d_1ce4_e5b9_u64, 0x94d0_49bb_1331_11eb] {
        mix = (mix ^ mix >> 31).wrapping_mul(factor);
    }
    let luck = (mix >> 11) as f64 / (1_u64 << 53) as f64;
    luck < crate::mobs::spawns::herds(name)
}

fn normal_spawn(generator: &Overworld, data: &GameData) -> [i32; 3] {
    // Far enough to leave an ocean behind.
    for radius in 0i32..=128 {
        for dx in -radius..=radius {
            for dz in -radius..=radius {
                if dx.abs().max(dz.abs()) != radius {
                    continue;
                }
                let (x, z) = (dx * 16 + 8, dz * 16 + 8);
                let y = generator.surface_height(i64::from(x), i64::from(z));
                if !(zerqon_world::NORMAL_SEA_LEVEL + 1..=140).contains(&y) {
                    continue;
                }
                let chunk = generator.generate(dx, dz);
                if (1..=2).all(|dy| {
                    chunk
                        .get_block(8, y + dy, 8)
                        .is_some_and(|state| data.is_air(state))
                }) {
                    return [x, y + 1, z];
                }
            }
        }
    }
    [
        0,
        generator
            .surface_height(0, 0)
            .max(zerqon_world::NORMAL_SEA_LEVEL)
            + 12,
        0,
    ]
}

fn spawn_world_sync(
    store: std::sync::Weak<WorldStore>,
    interval: Duration,
    failed: Arc<AtomicBool>,
    shutdown: watch::Sender<bool>,
) -> std::io::Result<()> {
    std::thread::Builder::new()
        .name("zerqon-world-sync".into())
        .spawn(move || {
            loop {
                std::thread::sleep(interval);
                let Some(store) = store.upgrade() else {
                    return;
                };
                if !store.autosave() {
                    continue;
                }
                if let Err(error) = store.sync() {
                    tracing::error!(%error, "World sync failed; stopping to protect saved data");
                    fail_world(&failed, &shutdown);
                    return;
                }
            }
        })
        .map(drop)
}

fn fail_world(failed: &AtomicBool, shutdown: &watch::Sender<bool>) {
    failed.store(true, Ordering::Release);
    shutdown.send_replace(true);
}
fn validate_chunk(
    chunk: &Chunk,
    data: &GameData,
) -> std::result::Result<(), zerqon_world::WorldError> {
    for section in chunk.sections() {
        if let Some(state) = section.uniform_state() {
            if !data.is_valid_state(state) {
                return Err(zerqon_world::WorldError::Corrupt("unknown block state"));
            }
        } else if section.iter().any(|state| !data.is_valid_state(state)) {
            return Err(zerqon_world::WorldError::Corrupt("unknown block state"));
        }
    }
    Ok(())
}
fn stripe(x: i32, z: i32) -> usize {
    ((x as u32).wrapping_mul(31) ^ (z as u32)) as usize % 64
}

#[cfg(test)]
mod authorization_tests {
    use super::*;
    #[tokio::test]
    async fn a_reused_operator_name_does_not_authorize_another_uuid() {
        let directory = tempfile::tempdir().unwrap();
        crate::config::initialize(directory.path()).unwrap();
        std::fs::write(directory.path().join("ops.json"),serde_json::to_vec(&serde_json::json!([{"uuid":Uuid::from_u128(1),"name":"Admin","level":4,"bypassesPlayerLimit":false}])).unwrap()).unwrap();
        let (shutdown, receiver) = watch::channel(false);
        let state = State::new(
            directory.path(),
            Properties::parse("online-mode=false").unwrap(),
            Settings::default(),
            true,
            shutdown,
            None,
        )
        .await
        .unwrap();
        let reply = state
            .command(
                CommandSource::Player {
                    session_id: 1,
                    uuid: Uuid::from_u128(2),
                    name: "Admin",
                },
                "stop",
            )
            .await
            .unwrap();
        assert_eq!(reply, vec![commands::DENIED]);
        assert!(!*receiver.borrow());
    }

    #[tokio::test]
    async fn operator_rights_follow_uuid_after_a_name_change() {
        let directory = tempfile::tempdir().unwrap();
        crate::config::initialize(directory.path()).unwrap();
        let mut operators =
            crate::operator_store::OperatorStore::load(&directory.path().join("ops.json")).unwrap();
        operators.grant(Uuid::from_u128(1), "OldName", 4).unwrap();
        let (shutdown, receiver) = watch::channel(false);
        let state = State::new(
            directory.path(),
            Properties::parse("online-mode=false").unwrap(),
            Settings::default(),
            true,
            shutdown,
            None,
        )
        .await
        .unwrap();
        state
            .command(
                CommandSource::Player {
                    session_id: 1,
                    uuid: Uuid::from_u128(1),
                    name: "NewName",
                },
                "stop",
            )
            .await
            .unwrap();
        assert!(*receiver.borrow());
    }

    #[tokio::test]
    async fn low_level_operator_cannot_stop_server_or_start_profiler() {
        let directory = tempfile::tempdir().unwrap();
        crate::config::initialize(directory.path()).unwrap();
        let mut operators =
            crate::operator_store::OperatorStore::load(&directory.path().join("ops.json")).unwrap();
        operators.grant(Uuid::from_u128(1), "Builder", 2).unwrap();
        let (shutdown, receiver) = watch::channel(false);
        let state = State::new(
            directory.path(),
            Properties::parse("online-mode=false").unwrap(),
            Settings::default(),
            true,
            shutdown,
            None,
        )
        .await
        .unwrap();
        let source = CommandSource::Player {
            session_id: 1,
            uuid: Uuid::from_u128(1),
            name: "Builder",
        };
        assert_eq!(
            state.command(source, "stop").await.unwrap(),
            vec![commands::DENIED]
        );
        assert_eq!(
            state
                .command(source, "spark profiler start")
                .await
                .unwrap_err()
                .to_string(),
            "I'm sorry, but you do not have permission to perform this command."
        );
        assert!(!*receiver.borrow());
        assert!(state.is_operator(Uuid::from_u128(1)));
    }
}
