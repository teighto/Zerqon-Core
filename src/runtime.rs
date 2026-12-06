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
};
use std::{
    collections::HashMap,
    path::Path,
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, AtomicU64, Ordering},
    },
    time::Duration,
};
use tokio::sync::{RwLock, Semaphore, watch};
use uuid::Uuid;
use zerqon_inventory::ItemCatalog;
use zerqon_plugin_api::native::{NativeCallbackContext, NativeSource};
use zerqon_plugin_api::{Action, Event, LogLevel, SenderKind};
use zerqon_plugins::Limits;
#[cfg(test)]
use zerqon_plugins::PluginManager;
use zerqon_world::{
    Chunk, ChunkCache, ChunkWorkers, GenerationPolicy, NormalGenerator, SpawnPoint, WorldStore,
};

mod bulk;
mod cooking;
pub(crate) mod farming;
pub use bulk::{BulkEditConflict, MAX_EDIT_BLOCKS, MAX_EDIT_CHUNKS};
pub(crate) mod daylight;
mod mixed;
#[cfg(test)]
mod review_tests;
#[cfg(test)]
mod startup_tests;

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
                    if let Some(error) = result.error {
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
    Mined {
        request: zerqon_inventory::PlayerActionRequest,
        expected: u32,
        held: zerqon_inventory::Slot,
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
    pub tick: Arc<AtomicU64>,
    pub gameplay: Arc<RwLock<()>>,
    pub data: Option<Arc<GameData>>,
    pub world: Option<Arc<World>>,
    pub items: Option<Arc<ItemCatalog>>,
    pub blocks: Option<Arc<zerqon_blocks::Catalog>>,
    pub inventories: Option<Arc<InventoryService>>,
    pub mobs: Option<Arc<Mobs>>,
    pub auth: Option<Authenticator>,
    pub players: Arc<Players>,
    pub queries: Arc<crate::server_queries::ServerQueries>,
    pub native_read_budget: crate::native_query_runtime::NativeReadBudget,
    pub player_control_budget: crate::player_control::ControlBudget,
    pub flight_speed: Arc<crate::flight_speed::FlightSpeedPlugin>,
    pub world_edit: crate::world_edit::WorldEditPlugin,
    pub tnt: Option<Arc<crate::tnt::TntService>>,
    pub drops: Option<Arc<crate::item_drops::ItemDrops>>,
    pub lifecycle: crate::lifecycle::Lifecycle,
    pub sessions: crate::player_session::SessionRegistry,
    player_events: Mutex<HashMap<(Uuid, i32), PlayerEventReceipt>>,
    pub packet_budget: zerqon_protocol::inbound::PacketBudget,
    pub slots: Arc<Semaphore>,
    pub plugins: RustPlugins,
    pub commands: Mutex<HashMap<String, (String, Option<String>)>>,
    pub operators: Arc<Mutex<crate::operator_store::OperatorStore>>,
    pub profiler: crate::profiling::ProfilerService,
    pub shutdown: watch::Sender<bool>,
    pub java: Option<JavaPlugins>,
    pub updates: Option<watch::Receiver<Option<crate::updates::UpdateAvailable>>>,
}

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
        .await
    }
    pub async fn tick_furnaces(&self, tick: u64) -> Result<()> {
        cooking::tick(self, tick).await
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
        .await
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
        mixed::edit_item(
            self,
            uuid,
            id,
            Some(inventory),
            mixed::ItemAction::Packet {
                id: packet_id,
                body,
                can_interact,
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
    pub async fn pickup_item(&self, uuid: Uuid, id: i32, key: zerqon_world::DropKey) -> Result<()> {
        mixed::edit_item(self, uuid, id, None, mixed::ItemAction::Pickup(key)).await
    }
    pub async fn edit_block(
        &self,
        uuid: Uuid,
        entity_id: i32,
        inventory: &crate::player_inventory::InventoryHandle,
        action: BlockInteraction,
    ) -> Result<()> {
        if let BlockInteraction::Place(request) = &action {
            let secondary = self.players.is_sneaking(uuid, entity_id)?;
            let holding = inventory
                .held_stack(zerqon_inventory::Hand::Main)?
                .is_some()
                || inventory.held_stack(zerqon_inventory::Hand::Off)?.is_some();
            if !(secondary && holding)
                && let (Some(world), Some(rules)) = (&self.world, &self.blocks)
            {
                let position = [request.block.x, request.block.y, request.block.z];
                let values = world.read_blocks(vec![position]).await?;
                let block = rules.state(zerqon_blocks::StateId(values[0]))?;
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
                if block.key() == "minecraft:crafting_table"
                    || crate::menus::container_block(block.key())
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
        let profiler = crate::profiling::ProfilerService::new(
            directory.to_owned(),
            zerqon_profiler::ProfileConfig::default(),
        )?;
        let gameplay = Arc::new(RwLock::new(()));
        let data = if status_only {
            None
        } else {
            let path = directory.join(&settings.data_directory);
            Some(Arc::new(
                startup_work(lifecycle, stop, "load game data", move || {
                    Ok(GameData::load(&path)?)
                })
                .await?,
            ))
        };
        let items = if status_only {
            None
        } else {
            let path = directory.join(&settings.data_directory);
            Some(Arc::new(
                startup_work(lifecycle, stop, "load item catalog", move || {
                    Ok(ItemCatalog::load(&path)?)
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
        let entity_ids = Arc::new(EntityIds::default());
        let players = Players::new(
            properties.max_players,
            f64::from(properties.view_distance) * 16.0,
            data.as_ref()
                .and_then(|data| data.entity_type("minecraft:player"))
                .unwrap_or(0),
            Arc::clone(&entity_ids),
        );
        let world = if let Some(data) = &data {
            let path = directory.join(&properties.level_name);
            tracing::info!(level = %properties.level_name, generator = properties.level_type.as_str(), seed = properties.level_seed, "Opening world");
            let normal = properties.level_type == crate::config::LevelType::Normal;
            let seed = properties.level_seed;
            let generator = if normal {
                Some(NormalGenerator::new(
                    seed,
                    data.normal
                        .ok_or("normal world requires the complete block and biome registries")?,
                ))
            } else {
                None
            };
            let settings = settings.clone();
            let data = Arc::clone(data);
            let gameplay = Arc::clone(&gameplay);
            let players = Arc::clone(&players);
            let shutdown = shutdown.clone();
            let world_lifecycle = lifecycle.clone();
            Some(Arc::new(
                startup_work(lifecycle, stop, "open world", move || {
                    crate::world_generation::prepare(&path, normal, seed)?;
                    World::new(
                        &path,
                        &settings,
                        data,
                        gameplay,
                        players,
                        shutdown,
                        world_lifecycle,
                        generator,
                    )
                })
                .await?,
            ))
        } else {
            None
        };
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
                        path: directory.join(&properties.level_name).join("entities.zqe"),
                        capacity: settings.max_entities,
                        natural_spawning: settings.spawn_mobs,
                        visibility_radius: f64::from(properties.view_distance) * 16.0,
                    },
                    Arc::clone(world),
                    Arc::clone(&players),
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
                        Arc::clone(&players),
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
                    Arc::clone(&players),
                    mobs.clone(),
                    Arc::clone(blocks),
                    Arc::clone(&gameplay),
                ));
                Some(Arc::new(crate::tnt::TntService::new(
                    Arc::clone(world),
                    Arc::clone(&players),
                    Arc::clone(data),
                    entity_ids,
                    settings.tnt_explosions_per_tick,
                    Arc::clone(blocks),
                    damage,
                )?))
            }
            _ => None,
        };
        let tick = Arc::new(AtomicU64::new(0));
        let worlds: Arc<[crate::plugin_services::NativeWorld]> = world
            .as_ref()
            .map(|world| world.descriptor(&properties.level_name))
            .transpose()?
            .into_iter()
            .collect::<Vec<_>>()
            .into();
        let queries = Arc::new(crate::server_queries::ServerQueries {
            players: Arc::clone(&players),
            tick: Arc::clone(&tick),
            max_players: u32::try_from(properties.max_players)?,
            shutdown: shutdown.subscribe(),
            operators: Arc::clone(&operators),
            worlds,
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
            let path = directory.join("plugins/java-plugins");
            crate::managed_tasks::blocking(
                lifecycle,
                stop,
                "inspect runtime Java plugins",
                move |stop| {
                    for entry in std::fs::read_dir(path)? {
                        stop.check()?;
                        if entry?.path().extension().is_some_and(|ext| ext == "jar") {
                            return Ok::<_, Box<dyn std::error::Error + Send + Sync>>(true);
                        }
                    }
                    Ok(false)
                },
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
                request_timeout: Duration::from_secs(2),
                startup_timeout: Duration::from_secs(20),
                queue_capacity: 32,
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
        let java_start: Result<Option<JavaPlugins>> = async {
            if let Some(config) = java_config {
                Ok(Some(
                    JavaPlugins::spawn_with_query_runtime(
                        config,
                        native_reads.clone(),
                        lifecycle,
                        stop,
                    )
                    .await?,
                ))
            } else {
                Ok(None)
            }
        }
        .await;
        let mut java = match java_start {
            Ok(java) => java,
            Err(error) => {
                let cleanup = cleanup_startup_plugins(&plugins, None, lifecycle).await;
                return match cleanup {
                    Ok(()) => Err(error),
                    Err(cleanup) => Err(format!("{error}; {cleanup}").into()),
                };
            }
        };
        if stop.is_stopped() {
            cleanup_startup_plugins(&plugins, java.as_ref(), lifecycle).await?;
            return Err(crate::lifecycle::Stopped.into());
        }
        if java_present && !settings.java_plugins {
            tracing::warn!("Java plugins are disabled in server.settings");
        }
        let java_loaded = java
            .as_mut()
            .map(JavaPlugins::take_startup_results)
            .unwrap_or_default();
        let state = Arc::new(Self {
            slots: Arc::new(Semaphore::new(properties.max_players)),
            flight_speed: Arc::new(crate::flight_speed::FlightSpeedPlugin::new(
                properties.max_players,
            )),
            world_edit: crate::world_edit::WorldEditPlugin::new(properties.max_players),
            tnt,
            drops,
            packet_budget,
            properties,
            settings,
            stats: Mutex::new(TickStats::new()),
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
            queries,
            native_read_budget,
            player_control_budget: crate::player_control::ControlBudget::default(),
            lifecycle: lifecycle.clone(),
            sessions: crate::player_session::SessionRegistry::default(),
            player_events: Mutex::new(HashMap::new()),
            plugins,
            commands: Mutex::new(HashMap::new()),
            operators,
            profiler,
            shutdown,
            java,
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
                    state.apply_rust_output(name, &actions);
                    tracing::info!("Loaded Rust plugin {name}");
                }
                Err(error) => tracing::error!(%error,plugin=name,"Plugin failed to load"),
            }
        }
        for result in java_loaded {
            if let Some(error) = result.error {
                tracing::error!(plugin=result.name,%error,"Java plugin failed to load");
            } else {
                state.apply_actions(&format!("java:{}", result.name), result.actions);
                tracing::info!(plugin = result.name, "Loaded Java plugin");
            }
        }
        Ok(state)
    }

    pub fn online(&self) -> usize {
        self.players.count()
    }

    pub fn report(&self) -> String {
        let report = self.stats.lock().map_or_else(
            |_| "Tick metrics unavailable".into(),
            |stats| stats.report(),
        );
        format!(
            "{report} | items {}",
            self.drops.as_ref().map_or(0, |drops| drops.count())
        )
    }
    pub fn is_operator(&self, uuid: Uuid) -> bool {
        self.operators.lock().is_ok_and(|ops| ops.is_operator(uuid))
    }
    fn permission_level(&self, source: CommandSource<'_>) -> u8 {
        match source {
            CommandSource::Console => 4,
            CommandSource::Player { uuid, .. } => {
                self.operators.lock().map_or(0, |ops| ops.level(uuid))
            }
        }
    }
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
    fn apply_actions(
        &self,
        plugin: &str,
        actions: impl IntoIterator<Item = Action>,
    ) -> Vec<String> {
        let mut replies = Vec::new();
        for action in actions {
            match action {
                Action::Log { level, message } => match level {
                    LogLevel::Info => tracing::info!(%plugin,"{message}"),
                    LogLevel::Warn => tracing::warn!(%plugin,"{message}"),
                    LogLevel::Error => tracing::error!(%plugin,"{message}"),
                },
                Action::Reply { message } => replies.push(message),
                Action::RegisterCommand {
                    name, permission, ..
                } => {
                    if let Ok(mut commands) = self.commands.lock() {
                        if is_builtin(&name) || commands.contains_key(&name) {
                            tracing::warn!(%plugin,%name,"Command name already registered");
                        } else {
                            commands.insert(name, (plugin.to_owned(), permission));
                        }
                    }
                }
            }
        }
        replies
    }

    fn apply_rust_output(
        &self,
        plugin: &str,
        output: &crate::rust_plugins::RustCallbackOutput,
    ) -> Vec<String> {
        let usage = output.stats();
        tracing::debug!(
            plugin,
            fuel = usage.fuel_consumed,
            native_calls = usage.native_calls,
            segments = usage.segments,
            "Rust callback completed"
        );
        self.apply_actions(plugin, output.actions().iter().cloned())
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
                None => match self.players.query_snapshot(uuid) {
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
        if joining {
            self.player_join(uuid, session, name).await
        } else {
            self.player_quit(uuid, session, name).await
        }
    }

    async fn player_join(&self, uuid: Uuid, session: i32, name: &str) -> Result<()> {
        let deadline = tokio::time::Instant::now() + Duration::from_secs(10);
        let admission = self.lifecycle.token();
        admission.check()?;
        let validation_deadline = tokio::time::Instant::now() + Duration::from_millis(250);
        loop {
            match self.players.query_snapshot(uuid) {
                Ok(Some(player)) if player.id == session && player.name == name => break,
                Ok(_) => return Err("player Join identity is no longer active".into()),
                Err(_) if tokio::time::Instant::now() < validation_deadline => {
                    tokio::time::sleep(Duration::from_millis(1)).await
                }
                Err(error) => return Err(error.into()),
            }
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
        if let Some(java) = &self.java {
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
                        if let Some(error) = result.error {
                            tracing::error!(plugin=result.name,%error,"Java Join callback failed");
                        }
                        self.apply_actions(&format!("java:{}", result.name), result.actions);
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
                        self.apply_rust_output(&result.name, &output);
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
        self.world_edit.unregister(uuid, session);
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
            .as_ref()
            .filter(|java| receipt.java == Some(java.generation()))
        {
            match self.player_context(uuid, Some(session)).await {
                Ok(context) => match java
                    .dispatch_with_context(event.clone(), None, context)
                    .await
                {
                    Ok(results) => {
                        for result in results {
                            if let Some(error) = result.error {
                                tracing::error!(plugin=result.name,%error,"Java Quit callback failed");
                            }
                            self.apply_actions(&format!("java:{}", result.name), result.actions);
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
                                self.apply_rust_output(&result.name, &output);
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
        if let Some(java) = &self.java {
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
                        if let Some(error) = result.error {
                            tracing::error!(plugin=result.name,%error,"Java plugin callback failed");
                            if disabling {
                                failures.push(format!("Java plugin {}: {error}", result.name));
                            }
                        }
                        self.apply_actions(&format!("java:{}", result.name), result.actions);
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
                    self.apply_rust_output(&result.name, &output);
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

    pub async fn command(&self, source: CommandSource<'_>, input: &str) -> Result<Vec<String>> {
        let sender = source.name();
        let level = self.permission_level(source);
        let authorized = level > 0;
        let mut words = input.trim_start_matches('/').split_whitespace();
        let Some(name) = words.next() else {
            return Ok(vec![]);
        };
        let name = name.to_ascii_lowercase();
        let args: Vec<String> = words.map(str::to_owned).collect();
        if name == "time" {
            return daylight::command(self, &args, level).await;
        }
        if name == "weather" {
            return daylight::weather_command(self, &args, level).await;
        }
        if matches!(
            name.as_str(),
            "pos1" | "pos2" | "size" | "set" | "replace" | "desel"
        ) {
            if level < 2 {
                return Ok(vec!["Permission denied".into()]);
            }
            return self.world_edit.execute(self, source, &name, &args).await;
        }
        if matches!(name.as_str(), "ignite" | "tntstatus" | "tntcancel") {
            if level < 2 {
                return Ok(vec!["Permission denied".into()]);
            }
            if !args.is_empty() {
                return Ok(vec![format!("Usage: //{name}")]);
            }
            let tnt = self.tnt.as_ref().ok_or("TNT simulation unavailable")?;
            return match name.as_str() {
                "ignite" => {
                    let count = tnt
                        .ignite(self.world_edit.selection_positions(source)?)
                        .await?;
                    Ok(vec![format!("Primed {count} TNT")])
                }
                "tntcancel" => {
                    tnt.cancel().await?;
                    Ok(vec!["Pending TNT cancelled".into()])
                }
                _ => Ok(vec![tnt.status()]),
            };
        }
        if name == "gamemode" {
            if level < 2 {
                return Ok(vec!["Permission denied".into()]);
            }
            if !(1..=2).contains(&args.len()) {
                return Ok(vec!["Usage: /gamemode creative|survival [player]".into()]);
            }
            let mode = match args[0].as_str() {
                "creative" | "1" => crate::game_mode::GameMode::Creative,
                "survival" | "0" => crate::game_mode::GameMode::Survival,
                _ => return Ok(vec!["Use creative or survival".into()]),
            };
            let target = args.get(1).map(String::as_str).unwrap_or(sender);
            let player = self
                .players
                .snapshots()?
                .into_iter()
                .find(|player| player.name.eq_ignore_ascii_case(target))
                .ok_or("Player is not connected")?;
            mixed::edit_item(
                self,
                player.uuid,
                player.id,
                None,
                mixed::ItemAction::SetGameMode(mode),
            )
            .await?;
            return Ok(vec![format!(
                "Set {} to {}",
                player.name,
                if mode == crate::game_mode::GameMode::Creative {
                    "creative"
                } else {
                    "survival"
                }
            )]);
        }
        match name.as_str(){
            "tps"=>Ok(vec![self.report()]),
            "spark"=>Ok(self.profiler.execute(&args,level>=4).await?),
            "list"=>Ok(vec![format!("Players ({}): {}",self.online(),self.players.names().join(", "))]),
            "version"=>Ok(vec![format!("Zerqon {} | Minecraft 26.3 | teighto",env!("CARGO_PKG_VERSION"))]),
            "help"=>Ok(vec!["Commands: /help /version /tps /tpsbar /plugins; editor: //pos1 //pos2 //set //replace //ignite //tntstatus; operator: /gamemode creative|survival [player], /give player item [count], /speed 1..10 [player], /summon pig|cow|zombie [x y z], /setblock x y z state, /stop".into()]),
            "plugins"=>{let rust=self.plugins.list().iter().map(|plugin|format!("{} ({})",plugin.name,if plugin.enabled{"enabled"}else{"disabled"})).collect::<Vec<_>>().join(", ");let java=if let Some(java)=&self.java{java.list().await?.iter().map(|plugin|format!("{} ({})",plugin.name,if plugin.enabled{"enabled"}else{"disabled"})).collect::<Vec<_>>().join(", ")}else{"disabled".into()};let callbacks=self.plugins.stats();let reads=self.native_read_budget.snapshot();let controls=self.player_control_budget.snapshot();Ok(vec![format!("Rust: {rust}; Java: {java} | Built-in Rust: {}, {} | Rust callbacks: {}; event bytes: {}; native read memory: {}/{} bytes; control memory: {}/{} bytes",crate::flight_speed::PLUGIN_NAME,crate::world_edit::PLUGIN_NAME,callbacks.callbacks,callbacks.bytes,reads.reserved_bytes,reads.limit_bytes,controls.reserved_bytes,controls.limit_bytes)])},
            "stop"=>{if level<4{return Ok(vec!["Permission denied".into()]);}let _=self.shutdown.send(true);Ok(vec!["Stopping Zerqon".into()])},
            "setblock"=>{
                if level<2{return Ok(vec!["Permission denied".into()]);}
                if args.len()!=4{return Ok(vec!["Usage: /setblock x y z state-id".into()]);}
                let x=args[0].parse::<i32>()?;let y=args[1].parse::<i32>()?;let z=args[2].parse::<i32>()?;let block=args[3].parse::<u32>()?;
                let world=self.world.as_ref().ok_or("world unavailable")?;
                world.set_block(x,y,z,block).await?;
                Ok(vec![format!("Block set at {x} {y} {z}")])
            },
            "give"=>{
                if level<2{return Ok(vec!["Permission denied".into()]);}
                if !(2..=3).contains(&args.len()){return Ok(vec!["Usage: /give player minecraft:item [count 1..4096]".into()]);}
                let count=if args.len()==3{args[2].parse::<u32>()?}else{1};
                let player=self.players.snapshots()?.into_iter().find(|player|player.name.eq_ignore_ascii_case(&args[0])).ok_or("Player is not connected")?;
                self.inventories.as_ref().ok_or("Inventory service unavailable")?.give(player.uuid,player.id,&args[1],count).await?;
                Ok(vec![format!("Gave {count} {} to {}",args[1],player.name)])
            },
            "speed"=>{
                if level<2{return Ok(vec!["Permission denied".into()]);}
                if !(1..=2).contains(&args.len()){return Ok(vec!["Usage: /speed 1..10 [player]".into()]);}
                let speed=crate::flight_speed::FlightSpeed::parse(&args[0])?;
                let player=if args.len()==2 {
                    self.players.snapshots()?.into_iter().find(|player|player.name.eq_ignore_ascii_case(&args[1])).ok_or("Player is not connected")?
                } else {
                    match source {
                        CommandSource::Console=>return Ok(vec!["Usage: /speed 1..10 player".into()]),
                        CommandSource::Player{uuid,session_id,..}=>self.players.query_snapshot(uuid)?.filter(|player|player.id==session_id).ok_or("Player is not connected")?,
                    }
                };
                self.flight_speed.set(player.uuid,player.id,speed)?;
                Ok(vec![format!("Flight speed for {}: {}",player.name,speed.level())])
            },
            "summon"=>{
                if level<2{return Ok(vec!["Permission denied".into()]);}
                if args.len()!=1&&args.len()!=4{return Ok(vec!["Usage: /summon pig|cow|zombie [x y z]".into()]);}
                let kind=match args[0].strip_prefix("minecraft:").unwrap_or(&args[0]){"pig"=>zerqon_entities::MobKind::Pig,"cow"=>zerqon_entities::MobKind::Cow,"zombie"=>zerqon_entities::MobKind::Zombie,_=>return Ok(vec!["Supported mobs: pig, cow, zombie".into()])};
                let position=if args.len()==4{[args[1].parse::<f64>()?,args[2].parse::<f64>()?,args[3].parse::<f64>()?]}else{match source {
                    CommandSource::Player{uuid,..}=>self.players.query_snapshot(uuid)?.ok_or("Player is not connected")?.position.xyz,
                    CommandSource::Console=>{let spawn=self.world.as_ref().ok_or("World unavailable")?.spawn();[f64::from(spawn.position[0])+0.5,f64::from(spawn.position[1]),f64::from(spawn.position[2])+0.5]},
                }};
                let mobs=self.mobs.as_ref().ok_or("mob simulation unavailable")?;
                let id=mobs.summon(kind,position).await?;
                Ok(vec![format!("Summoned {} (entity {id})",kind.identifier())])
            },
            _=>{
                let registered=self.commands.lock().map_err(|_|"command lock poisoned")?.get(&name).cloned();
                let Some((plugin,permission))=registered else{return Ok(vec!["Unknown command; use /help".into()]);};
                if permission.is_some()&&!authorized&&!plugin.starts_with("java:"){return Ok(vec!["Permission denied".into()]);}
                let mut event=Event::Command{sender:sender.into(),operator:authorized,sender_kind:if matches!(source,CommandSource::Console){SenderKind::Console}else{SenderKind::Player},command:name,args};
                if let Some(name)=plugin.strip_prefix("java:"){let java=self.java.as_ref().ok_or("Java plugins unavailable")?;let results=match source {
                    CommandSource::Player{uuid,session_id,..}=>{
                        let context=self.player_context(uuid,Some(session_id)).await?;
                        if let Event::Command {operator,..}=&mut event { *operator=context.player.operator; }
                        java.dispatch_with_context(event,Some(name.into()),context).await?
                    },
                    CommandSource::Console=>java.dispatch(event,Some(name.into())).await?,
                };let mut replies=Vec::new();for result in results{if let Some(error)=result.error{return Err(error.into());}replies.extend(self.apply_actions(&plugin,result.actions));}return Ok(replies);}
                let source_context=match source {
                    CommandSource::Console=>NativeCallbackContext{source:NativeSource::Console},
                    CommandSource::Player{uuid,session_id,..}=>{
                        let context=self.player_context(uuid,Some(session_id)).await?;
                        if let Event::Command{operator,..}=&mut event{*operator=context.player.operator;}
                        if permission.is_some()&&!context.player.operator{return Ok(vec!["Permission denied".into()]);}
                        NativeCallbackContext{source:NativeSource::Player{uuid,session_id}}
                    },
                };
                let results=self.plugins.dispatch(&event,&source_context,Some(&plugin),&self.lifecycle.token(),tokio::time::Instant::now()+Duration::from_secs(1)).await;
                let mut replies=Vec::new();
                for result in results{let output=match result.result {Err(crate::rust_plugins::RustPluginError::Stopped|crate::rust_plugins::RustPluginError::Cancelled) if self.lifecycle.token().is_stopped()=>return Err(crate::lifecycle::Stopped.into()), result=>result?};replies.extend(self.apply_rust_output(&result.name,&output));}
                Ok(replies)
            }
        }
    }
}

fn is_builtin(name: &str) -> bool {
    matches!(
        name,
        "help"
            | "list"
            | "version"
            | "tps"
            | "tpsbar"
            | "plugins"
            | "stop"
            | "setblock"
            | "spark"
            | "summon"
            | "give"
            | "speed"
            | "pos1"
            | "pos2"
            | "size"
            | "set"
            | "replace"
            | "desel"
            | "ignite"
            | "tntstatus"
            | "tntcancel"
            | "op"
            | "deop"
    )
}

pub fn block_update(x: i32, y: i32, z: i32, state: u32) -> Vec<u8> {
    let mut packet = vec![8];
    let position = ((i64::from(x) & 0x3ffffff) << 38)
        | ((i64::from(z) & 0x3ffffff) << 12)
        | (i64::from(y) & 0xfff);
    packet.extend_from_slice(&position.to_be_bytes());
    zerqon_protocol::codec::put_varint(state as i32, &mut packet);
    packet
}

pub struct PreparedChunk {
    bytes: Vec<u8>,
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
    daylight: Mutex<daylight::Daylight>,
    cooking_epoch: u64,
    generator: Option<NormalGenerator>,
    generated_spawn: [i32; 3],
    players: Arc<Players>,
    shutdown: watch::Sender<bool>,
    failed: Arc<AtomicBool>,
    gameplay: Arc<RwLock<()>>,
    store: Arc<WorldStore>,
    cache: Arc<Mutex<ChunkCache>>,
    workers: ChunkWorkers,
    inflight: Arc<Semaphore>,
    packet_output: Arc<Semaphore>,
    data: Arc<GameData>,
    stripes: Arc<[Mutex<()>; 64]>,
    lifecycle: crate::lifecycle::Lifecycle,
}
impl World {
    pub fn descriptor(&self, name: &str) -> Result<crate::plugin_services::NativeWorld> {
        use crate::plugin_services::{NativeEnvironment, NativePosition, NativeWorld};
        let spawn = self.spawn();
        let descriptor = NativeWorld {
            uuid: self.store.uuid()?,
            name: name.into(),
            key: spawn.dimension.clone(),
            dimension: spawn.dimension,
            environment: NativeEnvironment::Normal,
            min_height: zerqon_world::MIN_Y,
            max_height: zerqon_world::MIN_Y + zerqon_world::WORLD_HEIGHT as i32,
            spawn: NativePosition {
                x: f64::from(spawn.position[0]),
                y: f64::from(spawn.position[1]),
                z: f64::from(spawn.position[2]),
                yaw: spawn.yaw,
                pitch: spawn.pitch,
            },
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
        generate_chunk(x, z, &self.data, self.generator)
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
    pub fn cached_chunks(&self) -> Result<Vec<Arc<Chunk>>> {
        self.check_available()?;
        Ok(self
            .cache
            .lock()
            .map_err(|_| "chunk cache lock poisoned")?
            .snapshot())
    }
    pub async fn chunk(&self, x: i32, z: i32) -> Result<Arc<Chunk>> {
        self.check_available()?;
        let store = Arc::clone(&self.store);
        let cache = Arc::clone(&self.cache);
        let data = Arc::clone(&self.data);
        let generator = self.generator;
        let stripes = Arc::clone(&self.stripes);
        self.execute(move || {
            let _guard = stripes[stripe(x, z)]
                .lock()
                .map_err(|_| "chunk lock poisoned")?;
            store.check_available()?;
            let cached = cache.lock().map_err(|_| "cache lock poisoned")?.get(x, z);
            if let Some(chunk) = cached {
                return Ok(chunk);
            }
            let chunk = Arc::new(load_or_generate(&store, x, z, &data, generator)?);
            validate_chunk(&chunk, &data)?;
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
        path: &Path,
        settings: &Settings,
        data: Arc<GameData>,
        gameplay: Arc<RwLock<()>>,
        players: Arc<Players>,
        shutdown: watch::Sender<bool>,
        lifecycle: crate::lifecycle::Lifecycle,
        generator: Option<NormalGenerator>,
    ) -> Result<Self> {
        let store = WorldStore::open(path)?;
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
        Ok(Self {
            cooking_epoch: Uuid::new_v4().as_u128() as u64,
            daylight,
            generator,
            generated_spawn: generator
                .map_or([0, 64, 0], |generator| normal_spawn(generator, &data)),
            players,
            shutdown,
            failed: Arc::new(AtomicBool::new(false)),
            gameplay,
            store: Arc::new(store),
            cache: Arc::new(Mutex::new(ChunkCache::with_limits(
                settings.chunk_cache_capacity,
                256 * 1024 * 1024,
            )?)),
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
        Ok(prepared.bytes)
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
                    let generator = world.generator;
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
                            let chunk = Arc::new(load_or_generate(&store, x, z, &data, generator)?);
                            validate_chunk(&chunk, &data)?;
                            cache
                                .lock()
                                .map_err(|_| {
                                    zerqon_world::WorldError::Corrupt("cache lock poisoned")
                                })?
                                .insert(Arc::clone(&chunk));
                            chunk
                        };
                        let packet = if generator.is_some() {
                            crate::packets::chunk_with_generator(&chunk, &data, generator)
                        } else {
                            crate::packets::chunk(&chunk, &data)
                        };
                        packet.map_err(|_| zerqon_world::WorldError::Corrupt("unknown block state"))
                    })?;
                    let result = ticket.wait();
                    drop(work_permit);
                    let bytes = match result {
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
                            bytes,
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
    pub async fn set_block(&self, x: i32, y: i32, z: i32, block: u32) -> Result<()> {
        self.check_available()?;
        let gameplay = Arc::clone(&self.gameplay).write_owned().await;
        if x.unsigned_abs() > 30_000_000
            || z.unsigned_abs() > 30_000_000
            || !self.data.is_valid_state(block)
        {
            return Err("invalid block position or state".into());
        }
        let players = Arc::clone(&self.players);
        let shutdown = self.shutdown.clone();
        let failed = Arc::clone(&self.failed);
        let permit = Arc::clone(&self.inflight).acquire_owned().await?;
        let store = Arc::clone(&self.store);
        let cache = Arc::clone(&self.cache);
        let data = Arc::clone(&self.data);
        let generator = self.generator;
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
                    .unwrap_or_else(|| generate_chunk(cx, cz, &data, generator))
            };
            validate_chunk(&chunk, &data)?;
            if chunk.get_block(x.rem_euclid(16) as u8, y, z.rem_euclid(16) as u8) != Some(block)
                && chunk
                    .block_entity(x.rem_euclid(16) as u8, y, z.rem_euclid(16) as u8)
                    .is_some()
            {
                return Err(zerqon_world::WorldError::Storage(
                    "Break containers by hand before replacing them".into(),
                ));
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
                }
                Err(_) => {
                    fail_world(&failed, &shutdown);
                    return Err(zerqon_world::WorldError::StorageUnavailable);
                }
            }
            if players
                .broadcast(block_update(x, y, z, block).into())
                .is_err()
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

fn generate_chunk(x: i32, z: i32, data: &GameData, generator: Option<NormalGenerator>) -> Chunk {
    generator.map_or_else(
        || Chunk::flat(x, z, data.flat),
        |generator| generator.generate(x, z),
    )
}

fn load_or_generate(
    store: &WorldStore,
    x: i32,
    z: i32,
    data: &GameData,
    generator: Option<NormalGenerator>,
) -> std::result::Result<Chunk, zerqon_world::WorldError> {
    if let Some(chunk) = store.load(x, z)? {
        return Ok(chunk);
    }
    let chunk = generate_chunk(x, z, data, generator);
    validate_chunk(&chunk, data)?;
    if generator.is_some() {
        store.save(&chunk)?;
    }
    Ok(chunk)
}

fn normal_spawn(generator: NormalGenerator, data: &GameData) -> [i32; 3] {
    for radius in 0i32..=32 {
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
        assert_eq!(reply, vec!["Permission denied"]);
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
            vec!["Permission denied"]
        );
        assert_eq!(
            state
                .command(source, "spark profiler start")
                .await
                .unwrap_err()
                .to_string(),
            "Permission denied"
        );
        assert!(!*receiver.borrow());
        assert!(state.is_operator(Uuid::from_u128(1)));
    }
}
