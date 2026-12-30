use crate::{
    attributes::{self as a, Sheet},
    crafting_data::CraftingData,
    game_mode::GameMode,
    lifecycle::{JobGuard, Lifecycle, RegistrationError},
    player_control::SessionKey,
    player_record::PlayerRecord,
    player_storage::{PersistedPlayer, PlayerStorage, PlayerStorageError},
    players::{InventoryRevision, PacketBatch, Players},
};
use bytes::Bytes;
use std::{
    collections::HashMap,
    sync::{
        Arc, Mutex, MutexGuard,
        atomic::{AtomicBool, AtomicU64, Ordering},
    },
    time::{Duration, Instant},
};
use tokio::sync::{Notify, OwnedRwLockReadGuard, OwnedSemaphorePermit, RwLock, Semaphore};
use uuid::Uuid;
use zerqon_inventory::{
    CreativeSlotRequest, DecodeLimits, InventoryPolicy, ItemCatalog, ItemId, ItemStack, Modifier,
    Operation, PlayerInventory, ValidatedPatch, decode_carried_slot, decode_click,
    decode_creative_slot, encode_content_body, encode_held_slot_body, encode_server_stack,
};

pub const MAX_INVENTORY_SYNC_BYTES: usize = 256 * 1024;
const CHECKPOINT_PERIOD: u64 = 100;
const MENU_OPEN: u64 = 1 << 63;
const _: () = assert!(zerqon_entities::MobKind::EATERS.len() <= 63);
mod admin;
mod anvil;
mod fishing;
mod projectiles;
pub(crate) mod ranged;
pub(crate) use fishing::Rod;
mod mob_bucket;
pub(crate) use anvil::AnvilChange;
pub(crate) use mob_bucket::MobTrade;

#[derive(Debug, thiserror::Error)]
pub enum InventoryServiceError {
    #[error("inventory admission is closed")]
    AdmissionClosed,
    #[error("{failures} player checkpoints failed, first failure: {first}")]
    Checkpoint {
        failures: usize,
        #[source]
        first: Box<Self>,
    },
    #[error("player inventory is unavailable: {0}")]
    Unavailable(&'static str),
    #[error("inventory resource limit exceeded: {0}")]
    Limit(&'static str),
    #[error("inventory mutations are rate limited; retry shortly")]
    RateLimited,
    #[error(transparent)]
    Item(#[from] zerqon_inventory::ItemError),
    #[error(transparent)]
    Inventory(#[from] zerqon_inventory::InventoryError),
    #[error("{0}")]
    Store(#[from] PlayerStorageError),
    #[error(transparent)]
    Player(#[from] crate::players::PlayerError),
    #[error("inventory worker task failed: {0}")]
    Worker(#[from] tokio::task::JoinError),
    #[error("{0}")]
    Registration(#[from] RegistrationError),
    #[error("{0}")]
    Cleanup(#[from] crate::managed_tasks::CleanupError),
}

pub struct InventoryService {
    pub gameplay: Arc<RwLock<()>>,
    catalog: Arc<ItemCatalog>,
    store: Arc<PlayerStorage>,
    players: Arc<Players>,
    sessions: Mutex<HashMap<Uuid, Arc<Session>>>,
    stripes: Arc<[Mutex<()>; 64]>,
    inflight: Arc<Semaphore>,
    capacity: usize,
    lifecycle: Lifecycle,
    crafting: Arc<CraftingData>,
}
struct Session {
    uuid: Uuid,
    id: i32,
    // Mirror only committed equipment and menu state. Tick readers must never
    // wait for the inventory mutex while a storage transaction is in progress.
    tick_view: AtomicU64,
    inventory: Mutex<Option<SessionInventory>>,
    closed: AtomicBool,
    generation: AtomicU64,
    rate: Mutex<MutationRate>,
    activity: Arc<InventoryActivity>,
}

/// Changes that a Bukkit plugin made to a player in one callback.
#[derive(Default)]
pub(crate) struct PluginChange {
    pub slots: std::collections::BTreeMap<usize, zerqon_inventory::Slot>,
    pub ender: std::collections::BTreeMap<usize, zerqon_inventory::Slot>,
    pub held: Option<u8>,
    pub experience: Option<u32>,
}

/// Bukkit counts the hotbar first, then the backpack, boots to helmet and the
/// other hand. The window begins with crafting and has the armor the other way.
fn window_slot(slot: usize) -> usize {
    match slot {
        0..=8 => 36 + slot,
        36..=39 => 8 - (slot - 36),
        40 => 45,
        slot => slot,
    }
}

#[derive(Clone)]
struct SessionInventory(PersistedPlayer);

impl std::ops::Deref for SessionInventory {
    type Target = PlayerInventory;

    fn deref(&self) -> &Self::Target {
        &self.0.record.inventory
    }
}

impl std::ops::DerefMut for SessionInventory {
    fn deref_mut(&mut self) -> &mut Self::Target {
        &mut self.0.record.inventory
    }
}

fn storage_result<T>(
    store: &PlayerStorage,
    result: Result<T, PlayerStorageError>,
) -> Result<T, InventoryServiceError> {
    result.map_err(|error| {
        let terminal = matches!(
            &error,
            PlayerStorageError::CorruptRecord(_)
                | PlayerStorageError::Commit(
                    zerqon_world::CommitError::Conflict
                        | zerqon_world::CommitError::Indeterminate { .. }
                )
        );
        if terminal || store.check_available().is_err() {
            crate::managed_tasks::CleanupError(format!("durable player storage failed: {error}"))
                .into()
        } else {
            error.into()
        }
    })
}

#[derive(Default)]
struct InventoryAdmission {
    closed: bool,
    owner_dropped: bool,
    active: usize,
    failure: Option<String>,
    finalization: InventoryFinalization,
}

#[derive(Default, Clone, Copy, PartialEq, Eq)]
enum InventoryFinalization {
    #[default]
    Pending,
    Running,
    Finished,
}

#[derive(Default)]
struct InventoryActivity {
    admission: Mutex<InventoryAdmission>,
    changed: Notify,
}

struct InventoryWork {
    service: Option<Arc<InventoryService>>,
    session: Option<Arc<Session>>,
    activity: Arc<InventoryActivity>,
    permit: Option<OwnedSemaphorePermit>,
    gameplay: Option<OwnedRwLockReadGuard<()>>,
    job: Option<JobGuard>,
    finalizing: bool,
}

impl InventoryWork {
    fn admit(
        service: &Arc<InventoryService>,
        session: &Arc<Session>,
        permit: OwnedSemaphorePermit,
        gameplay: Option<OwnedRwLockReadGuard<()>>,
        opening: bool,
    ) -> Result<Self, InventoryServiceError> {
        let mut admission = session
            .activity
            .admission
            .lock()
            .unwrap_or_else(|error| error.into_inner());
        if admission.closed {
            return Err(InventoryServiceError::AdmissionClosed);
        }
        // Existing sessions may finish accepted commands while shutdown drains.
        // Their private admission gate remains the authority for continuation.
        let job = if opening {
            service.lifecycle.register("inventory worker")?
        } else {
            service.lifecycle.register_cleanup("inventory worker")?
        };
        admission.active += 1;
        Ok(Self {
            service: Some(Arc::clone(service)),
            session: Some(Arc::clone(session)),
            activity: Arc::clone(&session.activity),
            permit: Some(permit),
            gameplay,
            job: Some(job),
            finalizing: false,
        })
    }

    fn admit_finalizer(
        service: &Arc<InventoryService>,
        session: &Arc<Session>,
        permit: OwnedSemaphorePermit,
        gameplay: OwnedRwLockReadGuard<()>,
    ) -> Option<Self> {
        let mut admission = session
            .activity
            .admission
            .lock()
            .unwrap_or_else(|error| error.into_inner());
        if !admission.closed
            || admission.active != 0
            || admission.failure.is_some()
            || admission.finalization != InventoryFinalization::Pending
        {
            return None;
        }
        let job = match service.lifecycle.register_cleanup("inventory finalizer") {
            Ok(job) => job,
            Err(error) => {
                admission.failure =
                    Some(format!("inventory finalizer registration failed: {error}"));
                admission.finalization = InventoryFinalization::Finished;
                drop(gameplay);
                drop(permit);
                drop(admission);
                session.activity.changed.notify_waiters();
                return None;
            }
        };
        admission.active = 1;
        admission.finalization = InventoryFinalization::Running;
        Some(Self {
            service: Some(Arc::clone(service)),
            session: Some(Arc::clone(session)),
            activity: Arc::clone(&session.activity),
            permit: Some(permit),
            gameplay: Some(gameplay),
            job: Some(job),
            finalizing: true,
        })
    }

    fn finish(mut self, cleanup: Result<(), String>) {
        self.settle(cleanup);
    }

    fn settle(&mut self, cleanup: Result<(), String>) {
        drop(self.gameplay.take());
        drop(self.permit.take());
        let mut admission = self
            .activity
            .admission
            .lock()
            .unwrap_or_else(|error| error.into_inner());
        if let Err(error) = &cleanup {
            admission.failure.get_or_insert_with(|| error.clone());
            admission.closed = true;
        }
        if self.finalizing {
            admission.finalization = InventoryFinalization::Finished;
        }
        admission.active -= 1;
        let service = self.service.take();
        let session = self.session.take();
        if admission.owner_dropped
            && admission.active == 0
            && let (Some(service), Some(session)) = (&service, &session)
        {
            retire_session(service, session);
        }
        drop(session);
        drop(service);
        // A drain already being polled must not pass the gate before the
        // lifecycle acknowledgement, even without a notification wake.
        if let Some(job) = self.job.take() {
            job.finish(cleanup);
        }
        drop(admission);
        self.activity.changed.notify_waiters();
    }
}

impl Drop for InventoryWork {
    fn drop(&mut self) {
        if self.job.is_some() {
            self.settle(Err("inventory worker ended before settling".into()));
        }
    }
}

struct OwnedInventoryWork<F> {
    operation: Option<F>,
    completion: Option<InventoryWork>,
}

impl<F> OwnedInventoryWork<F> {
    fn run<T>(mut self) -> Result<T, InventoryServiceError>
    where
        F: FnOnce() -> Result<T, InventoryServiceError>,
    {
        let finalizing = self
            .completion
            .as_ref()
            .is_some_and(|completion| completion.finalizing);
        let operation = self
            .operation
            .take()
            .expect("inventory worker owns its operation");
        let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(operation));
        let (result, cleanup) = match result {
            Ok(Err(error)) if finalizing || crate::managed_tasks::is_cleanup_failure(&error) => {
                let cleanup = Err(error.to_string());
                (Err(error), cleanup)
            }
            Ok(result) => (result, Ok(())),
            Err(payload) => {
                let cause = payload
                    .downcast_ref::<String>()
                    .map(String::as_str)
                    .or_else(|| payload.downcast_ref::<&str>().copied())
                    .unwrap_or("non-string panic");
                let message = format!("inventory worker panicked: {cause}");
                (
                    Err(crate::managed_tasks::CleanupError(message.clone()).into()),
                    Err(message),
                )
            }
        };
        if let Some(completion) = self.completion.take() {
            completion.finish(cleanup);
        }
        result
    }
}

impl<F> Drop for OwnedInventoryWork<F> {
    fn drop(&mut self) {
        // The operation owns its original packet. Free it before acknowledging
        // even a queued worker abandoned by the executor.
        drop(self.operation.take());
        drop(self.completion.take());
    }
}

async fn inventory_worker<T, F>(
    completion: InventoryWork,
    operation: F,
) -> Result<T, InventoryServiceError>
where
    T: Send + 'static,
    F: FnOnce() -> Result<T, InventoryServiceError> + Send + 'static,
{
    let work = OwnedInventoryWork {
        operation: Some(operation),
        completion: Some(completion),
    };
    tokio::task::spawn_blocking(move || work.run()).await?
}
pub struct InventoryHandle {
    service: Arc<InventoryService>,
    session: Arc<Session>,
}

#[derive(Clone, Debug, PartialEq)]
pub(crate) struct Equipment {
    packet: Bytes,
    armor: crate::players::ArmorStats,
    attributes: crate::attributes::Sheet,
    food_mask: u64,
}

impl Equipment {
    fn tick_view(&self, record: &PlayerRecord) -> u64 {
        self.food_mask | if record.menu.is_some() { MENU_OPEN } else { 0 }
    }
}

fn publish_equipment(
    players: &Players,
    uuid: Uuid,
    id: i32,
    equipment: Equipment,
) -> Result<(), crate::players::PlayerError> {
    players.set_armor(uuid, id, equipment.armor, equipment.attributes)?;
    players.set_equipment(uuid, id, equipment.packet)
}

/// Reservation without a gameplay read lock; mixed jobs already own its write lock.
/// The service binding prevents a caller from spending another inventory's quota.
pub(crate) struct MixedIoPermit {
    service: Arc<InventoryService>,
    permit: OwnedSemaphorePermit,
}

/// Private session admission retained by the physical world worker, not its waiter.
pub(crate) struct MixedInventoryLease {
    work: InventoryWork,
}

pub(crate) struct MixedIoGuard<'a> {
    lease: &'a MixedInventoryLease,
    _stripe: MutexGuard<'a, ()>,
}

pub(crate) struct MixedPlayerGuard<'a> {
    lease: &'a MixedInventoryLease,
    current: MutexGuard<'a, Option<SessionInventory>>,
}

/// Prepared bytes and packets borrow their exact locked participant through commit.
pub(crate) struct PreparedPlayerChange<'guard, 'lease> {
    player: &'guard mut MixedPlayerGuard<'lease>,
    record: PlayerRecord,
    write: zerqon_world::PlayerWrite,
    generation: u64,
    batch: PacketBatch,
    equipment: Equipment,
    screen: Vec<Bytes>,
}

pub(crate) struct MixedPlayerPublication {
    players: Arc<Players>,
    key: SessionKey,
    batch: PacketBatch,
    equipment: Equipment,
    screen: Vec<Bytes>,
}

impl MixedInventoryLease {
    pub(crate) fn apply_packet(
        &self,
        record: &mut PlayerRecord,
        id: i32,
        body: &[u8],
        can_interact: bool,
    ) -> Result<Vec<ItemStack>, InventoryServiceError> {
        let service = self.service();
        let catalog = &service.catalog;
        let crafting = &service.crafting;
        let policy = InventoryPolicy {
            creative: record.game_mode == GameMode::Creative,
            can_interact,
            allow_drops: true,
        };
        if body.len() > 65536 {
            return Err(InventoryServiceError::Limit("inventory packet bytes"));
        }
        if id != 19 && !can_interact {
            return Err(zerqon_inventory::InventoryError::InteractionDenied.into());
        }
        let result = match id {
            17 => {
                use zerqon_inventory::{InventoryError, ItemError};
                use zerqon_protocol::codec::get_varint;
                let mut data = body;
                let container = get_varint(&mut data).map_err(ItemError::from)?;
                let index = usize::try_from(get_varint(&mut data).map_err(ItemError::from)?)
                    .map_err(|_| InventoryError::InvalidButton)?;
                let menu = record
                    .menu
                    .as_mut()
                    .filter(|menu| menu.id == container)
                    .ok_or(InventoryError::WrongContainer)?;
                if !data.is_empty() {
                    return Err(InventoryError::InvalidButton.into());
                }
                let selected = match &mut menu.kind {
                    crate::menus::MenuKind::Workstation {
                        kind: zerqon_inventory::Workstation::Enchanting,
                        power,
                        ..
                    } => {
                        let mut offers = catalog.enchanting_offers(
                            &record.table[0],
                            *power,
                            record.enchantment_seed,
                        )?;
                        let offer = offers
                            .get_mut(index)
                            .and_then(Option::take)
                            .ok_or(InventoryError::InvalidButton)?;
                        if !policy.creative {
                            let cost = (index + 1) as u8;
                            let lapis = record.table[1]
                                .as_ref()
                                .filter(|s| {
                                    s.count() >= cost
                                        && Some(s.item())
                                            == catalog.item_id("minecraft:lapis_lazuli")
                                })
                                .ok_or(InventoryError::InteractionDenied)?;
                            if crate::menus::experience_level(record.experience)
                                < u32::from(offer.cost)
                            {
                                return Err(InventoryError::InteractionDenied.into());
                            }
                            record.experience =
                                crate::menus::spend_levels(record.experience, u32::from(cost))
                                    .ok_or(InventoryError::InteractionDenied)?;
                            record.table[1] = if lapis.count() == cost {
                                None
                            } else {
                                Some(lapis.with_count(lapis.count() - cost)?)
                            };
                        }
                        record.table[0] = Some(offer.output);
                        record.enchantment_seed = Uuid::new_v4().as_u128() as i32;
                        menu.view = Default::default();
                        record.inventory.advance_state_id();
                        return Ok(Vec::new());
                    }
                    crate::menus::MenuKind::Stonecutter { selected, .. } => {
                        if crafting
                            .stonecutting
                            .output(&record.table[0], Some(index))
                            .is_none()
                        {
                            return Err(InventoryError::InvalidButton.into());
                        }
                        selected
                    }
                    crate::menus::MenuKind::Workstation {
                        kind: zerqon_inventory::Workstation::Loom,
                        selected,
                        ..
                    } => {
                        if index
                            >= crafting
                                .workstations
                                .loom_options(catalog, &record.table[..3])?
                        {
                            return Err(InventoryError::InvalidButton.into());
                        }
                        selected
                    }
                    _ => return Err(InventoryError::WrongContainer.into()),
                };
                *selected = Some(index);
                menu.view = Default::default();
                record.inventory.advance_state_id();
                return Ok(Vec::new());
            }
            52 => {
                use zerqon_inventory::InventoryError;
                let mut data = body;
                let index = zerqon_protocol::codec::get_varint(&mut data)
                    .map_err(zerqon_inventory::ItemError::from)?;
                let menu = record.menu.as_mut().ok_or(InventoryError::WrongContainer)?;
                let layout = menu.layout();
                let market = menu
                    .market
                    .as_deref_mut()
                    .ok_or(InventoryError::WrongContainer)?;
                let index = usize::try_from(index)
                    .ok()
                    .filter(|_| data.is_empty())
                    .ok_or(InventoryError::InvalidButton)?;
                let slots = zerqon_inventory::MenuSlots {
                    contents: &mut record.table[..2],
                    view: &mut menu.view,
                    layout,
                };
                record
                    .inventory
                    .choose_deal(slots, catalog, policy, market, index)?
            }
            18 => {
                let request = decode_click(body, catalog, DecodeLimits::default())?;
                if let Some(menu) = &mut record.menu {
                    if request.container_id != menu.id
                        || menu.layout() == zerqon_inventory::MenuLayout::Anvil
                    {
                        return Err(zerqon_inventory::InventoryError::WrongContainer.into());
                    }
                    let layout = menu.layout();
                    if layout == zerqon_inventory::MenuLayout::Brewing {
                        let effects = record.inventory.click_brewing(
                            zerqon_inventory::MenuSlots {
                                contents: &mut menu.contents,
                                view: &mut menu.view,
                                layout,
                            },
                            catalog,
                            &request,
                            policy,
                            &crafting.workstations.brewing,
                        )?;
                        let progress =
                            menu.cooking
                                .as_mut()
                                .ok_or(InventoryServiceError::Unavailable(
                                    "missing brewing progress",
                                ))?;
                        crafting.workstations.brewing.invalidate(
                            catalog,
                            &menu.contents,
                            progress,
                        )?;
                        return Ok(effects.drops);
                    }
                    if let crate::menus::MenuKind::Workstation { kind, selected, .. } =
                        &mut menu.kind
                    {
                        let (effects, cost) = record.inventory.click_workstation(
                            zerqon_inventory::MenuSlots {
                                contents: &mut record.table[..kind.inputs()],
                                view: &mut menu.view,
                                layout,
                            },
                            catalog,
                            &request,
                            policy,
                            &crafting.workstations,
                            selected,
                            menu.market.as_deref_mut(),
                        )?;
                        if cost > 0 {
                            let half = cost.div_ceil(2);
                            let points =
                                half + (Uuid::new_v4().as_u128() % u128::from(half)) as u32;
                            record.experience = record
                                .experience
                                .checked_add(points)
                                .filter(|value| *value <= i32::MAX as u32)
                                .ok_or(InventoryServiceError::Limit("player experience limit"))?;
                        }
                        return Ok(effects.drops);
                    }
                    if let crate::menus::MenuKind::Stonecutter { selected, .. } = &mut menu.kind {
                        let effects = record.inventory.click_stonecutter(
                            zerqon_inventory::MenuSlots {
                                contents: &mut record.table[..1],
                                view: &mut menu.view,
                                layout,
                            },
                            catalog,
                            &request,
                            policy,
                            &crafting.stonecutting,
                            selected,
                        )?;
                        return Ok(effects.drops);
                    }
                    let cooking = menu.cooking_kind();
                    let contents = if layout == zerqon_inventory::MenuLayout::Crafting {
                        &mut record.table
                    } else {
                        &mut menu.contents
                    };
                    record.inventory.click_menu(
                        zerqon_inventory::MenuSlots {
                            contents,
                            view: &mut menu.view,
                            layout,
                        },
                        catalog,
                        &request,
                        policy,
                        cooking.map_or(&crafting.table_recipes, |kind| {
                            crafting.cooking.recipes(kind)
                        }),
                        &crafting.remainders,
                    )?
                } else {
                    record.inventory.click_with_crafting(
                        catalog,
                        &request,
                        policy,
                        &crafting.recipes,
                        &crafting.remainders,
                    )?
                }
            }
            57 if record.menu.as_ref().is_some_and(|menu| {
                matches!(
                    menu.layout(),
                    zerqon_inventory::MenuLayout::Anvil
                        | zerqon_inventory::MenuLayout::Stonecutter
                        | zerqon_inventory::MenuLayout::Workstation(_)
                        | zerqon_inventory::MenuLayout::Brewing
                )
            }) =>
            {
                return Err(zerqon_inventory::InventoryError::WrongContainer.into());
            }
            57 => record.inventory.creative_set_with_crafting(
                catalog,
                &decode_creative_slot(body, catalog, DecodeLimits::default())?,
                policy,
                &crafting.recipes,
            )?,
            20 => {
                let mut rest = body;
                let mut number = || {
                    zerqon_protocol::codec::get_varint(&mut rest)
                        .map_err(zerqon_inventory::ItemError::from)
                };
                let (slot, id) = (number()?, number()?);
                let &[open] = rest else {
                    return Err(zerqon_inventory::InventoryError::InvalidButton.into());
                };
                if let Some(menu) = &mut record.menu
                    && menu.id == id
                    && matches!(menu.layout(), zerqon_inventory::MenuLayout::Crafter(_))
                    && let Ok(slot) = usize::try_from(slot)
                    && menu.contents.get(slot).is_some_and(Option::is_none)
                {
                    let bit = 1 << slot;
                    menu.closed = if open == 0 {
                        menu.closed | bit
                    } else {
                        menu.closed & !bit
                    };
                    record.inventory.advance_state_id();
                }
                return Ok(Vec::new());
            }
            19 => {
                let mut remaining = body;
                let id = zerqon_protocol::codec::get_varint(&mut remaining)
                    .map_err(zerqon_inventory::ItemError::from)?;
                if id != record.menu.as_ref().map_or(0, |menu| menu.id) || !remaining.is_empty() {
                    return Err(zerqon_inventory::InventoryError::WrongContainer.into());
                }
                return Ok(crate::menus::close_owned(record, catalog, true)?);
            }
            _ => {
                return Err(InventoryServiceError::Unavailable(
                    "unsupported item transaction",
                ));
            }
        };
        Ok(result.drops)
    }
    /// A click on a recipe in the recipe book.
    pub(crate) fn place_recipe(
        &self,
        record: &mut PlayerRecord,
        mut body: &[u8],
        can_interact: bool,
        known: Option<&std::collections::BTreeSet<String>>,
    ) -> Result<Vec<ItemStack>, InventoryServiceError> {
        use zerqon_inventory::{InventoryError, ItemError, MenuLayout, MenuSlots, Placing};
        use zerqon_protocol::codec::get_varint;
        let service = self.service();
        let crafting = &service.crafting;
        let container = get_varint(&mut body).map_err(ItemError::from)?;
        let page = get_varint(&mut body).map_err(ItemError::from)?;
        let &[all] = body else {
            return Err(InventoryError::InvalidButton.into());
        };
        let creative = record.game_mode == GameMode::Creative;
        let policy = InventoryPolicy {
            creative,
            can_interact,
            allow_drops: true,
        };
        if container != record.menu.as_ref().map_or(0, |menu| menu.id) {
            return Err(InventoryError::WrongContainer.into());
        }
        let book = &crafting.book;
        let Some(recipe) = book
            .page(page)
            .filter(|name| known.is_some_and(|known| known.contains(*name)))
            .and_then(|name| book.get(name))
        else {
            // The client may still show a recipe that was just taken away.
            return Ok(Vec::new());
        };
        let (menu, recipes) = match &mut record.menu {
            None => (None, &crafting.recipes),
            Some(menu) => {
                let layout = menu.layout();
                let recipes = match (layout, menu.cooking_kind()) {
                    (MenuLayout::Crafting, _) => &crafting.table_recipes,
                    (MenuLayout::Cooking, Some(kind)) => crafting.cooking.recipes(kind),
                    _ => return Err(InventoryError::WrongContainer.into()),
                };
                let contents = if layout == MenuLayout::Crafting {
                    &mut record.table
                } else {
                    &mut menu.contents
                };
                let slots = MenuSlots {
                    contents,
                    view: &mut menu.view,
                    layout,
                };
                (Some(slots), recipes)
            }
        };
        let (placing, effects) = record.inventory.place_recipe(
            menu,
            &service.catalog,
            recipe,
            all != 0,
            policy,
            recipes,
        )?;
        if placing == Placing::Ghost
            && let Some(packet) = book.ghost_packet(container, page)
        {
            service
                .players
                .send_to(self.session().uuid, packet.into())?;
        }
        Ok(effects.drops)
    }
    pub(crate) fn catalog(&self) -> &ItemCatalog {
        &self.service().catalog
    }
    pub(crate) fn crafting(&self) -> &CraftingData {
        &self.service().crafting
    }

    pub(crate) fn refresh_storage(
        &self,
        menu: &crate::menus::OpenMenu,
    ) -> Result<(), InventoryServiceError> {
        self.service().refresh_storage(self.session().uuid, menu)
    }

    pub(crate) fn storage_viewers(
        &self,
        position: [i32; 3],
    ) -> Result<usize, InventoryServiceError> {
        let sessions = self
            .service()
            .sessions
            .lock()
            .map_err(|_| InventoryServiceError::Unavailable("session lock poisoned"))?
            .values()
            .filter(|session| {
                session.uuid != self.session().uuid && !session.closed.load(Ordering::Acquire)
            })
            .cloned()
            .collect::<Vec<_>>();
        let mut count = 0;
        for session in sessions {
            if session
                .inventory
                .lock()
                .map_err(|_| InventoryServiceError::Unavailable("inventory lock poisoned"))?
                .as_ref()
                .and_then(|player| player.0.record.menu.as_ref())
                .is_some_and(|menu| {
                    matches!(
                        menu.kind,
                        crate::menus::MenuKind::Storage { .. }
                            | crate::menus::MenuKind::EnderChest { .. }
                    ) && menu.positions().contains(&position)
                })
            {
                count += 1;
            }
        }
        Ok(count)
    }

    fn service(&self) -> &InventoryService {
        self.work.service.as_ref().expect("unsettled mixed lease")
    }

    fn session(&self) -> &Session {
        self.work.session.as_ref().expect("unsettled mixed lease")
    }

    pub(crate) fn same_world(&self, world: &Arc<zerqon_world::WorldStore>) -> bool {
        self.service().store.same_world(world)
    }

    pub(crate) fn lock_io(&self) -> Result<MixedIoGuard<'_>, InventoryServiceError> {
        let guard = self.service().stripes[stripe(self.session().uuid)]
            .lock()
            .map_err(|_| {
                crate::managed_tasks::CleanupError("inventory I/O lock poisoned".into())
            })?;
        ensure_open(self.session())?;
        Ok(MixedIoGuard {
            lease: self,
            _stripe: guard,
        })
    }

    /// Latch before releasing gameplay write: close must never save a stale image.
    pub(crate) fn poison(&self, cause: &str) {
        let mut admission = self
            .work
            .activity
            .admission
            .lock()
            .unwrap_or_else(|error| error.into_inner());
        admission.closed = true;
        admission.failure.get_or_insert_with(|| cause.to_owned());
    }

    pub(crate) fn settle(self, cleanup: Result<(), String>) {
        self.work.finish(cleanup);
    }

    pub(crate) fn reject_unsubmitted(self) {
        self.settle(Ok(()));
    }
}

impl MixedIoGuard<'_> {
    /// Acquire after the sorted chunk locks; callers cannot outlive the UUID lock.
    pub(crate) fn lock_player(&self) -> Result<MixedPlayerGuard<'_>, InventoryServiceError> {
        ensure_open(self.lease.session())?;
        let current =
            self.lease.session().inventory.lock().map_err(|_| {
                crate::managed_tasks::CleanupError("inventory lock poisoned".into())
            })?;
        if current.is_none() {
            return Err(InventoryServiceError::Unavailable("inventory is loading"));
        }
        Ok(MixedPlayerGuard {
            lease: self.lease,
            current,
        })
    }
}

impl<'lease> MixedPlayerGuard<'lease> {
    pub(crate) fn current(&self) -> &PersistedPlayer {
        &self.current.as_ref().expect("locked loaded participant").0
    }

    /// Preview slot 0, state id and drag state are transient, not owned contents.
    pub(crate) fn check_snapshot(
        &self,
        snapshot: &zerqon_world::PlayerSnapshot,
    ) -> Result<(), InventoryServiceError> {
        let durable = self
            .lease
            .service()
            .store
            .decode_existing_snapshot(self.lease.session().uuid, snapshot)
            .map_err(|error| {
                crate::managed_tasks::CleanupError(format!(
                    "mixed player snapshot failed validation: {error}"
                ))
            })?;
        let current = self.current();
        if durable.revision != current.revision
            || durable.record.game_mode != current.record.game_mode
            || durable.record.previous_game_mode != current.record.previous_game_mode
            || durable.record.inventory.slots()[1..] != current.record.inventory.slots()[1..]
            || durable.record.inventory.cursor() != current.record.inventory.cursor()
            || durable.record.inventory.selected() != current.record.inventory.selected()
            || durable.record.table != current.record.table
            || durable.record.ender != current.record.ender
            || durable.record.location != current.record.location
            || durable.record.experience != current.record.experience
            || durable.record.enchantment_seed != current.record.enchantment_seed
            || durable.record.respawn_bed != current.record.respawn_bed
            || durable.record.forced_spawn != current.record.forced_spawn
            || durable.record.respawn_dimension != current.record.respawn_dimension
            || durable.record.attributes != current.record.attributes.lasting()
        {
            return Err(crate::managed_tasks::CleanupError(
                "mixed player snapshot diverged from the locked session".into(),
            )
            .into());
        }
        Ok(())
    }

    pub(crate) fn prepare_after<'guard>(
        &'guard mut self,
        record: PlayerRecord,
    ) -> Result<PreparedPlayerChange<'guard, 'lease>, InventoryServiceError> {
        let service = self.lease.service();
        let session = self.lease.session();
        let write = service.store.encode_write(session.uuid, &record)?;
        let (batch, equipment) =
            record_packets(session.id, &record, &service.catalog, &service.crafting)?;
        let before = self.current().record.menu.as_ref().map(|menu| menu.id);
        let after = record.menu.as_ref().map(|menu| menu.id);
        let screen = if before != after {
            if let Some(menu) = &record.menu {
                vec![crate::menus::open_packet(menu).into()]
            } else {
                before
                    .map(|id| vec![crate::menus::close_packet(id).into()])
                    .unwrap_or_default()
            }
        } else {
            Vec::new()
        };
        let generation = session
            .generation
            .load(Ordering::Relaxed)
            .checked_add(1)
            .ok_or(InventoryServiceError::Limit("session generation exhausted"))?;
        Ok(PreparedPlayerChange {
            player: self,
            record,
            write,
            generation,
            batch,
            equipment,
            screen,
        })
    }
}

impl PreparedPlayerChange<'_, '_> {
    pub(crate) fn write(&self) -> &zerqon_world::PlayerWrite {
        &self.write
    }

    /// All fallible validation/encoding precedes commit; publication never rereads disk.
    pub(crate) fn publish(self, revision: u64) -> MixedPlayerPublication {
        let session = self.player.lease.session();
        let tick_view = self.equipment.tick_view(&self.record);
        *self.player.current = Some(SessionInventory(PersistedPlayer {
            record: self.record,
            revision,
        }));
        session.tick_view.store(tick_view, Ordering::Release);
        session.generation.store(self.generation, Ordering::Release);
        MixedPlayerPublication {
            players: Arc::clone(&self.player.lease.service().players),
            key: SessionKey {
                uuid: session.uuid,
                session_id: session.id,
            },
            batch: self.batch.with_inventory_revision(InventoryRevision {
                uuid: session.uuid,
                entity_id: session.id,
                generation: self.generation,
            }),
            equipment: self.equipment,
            screen: self.screen,
        }
    }
}

impl MixedPlayerPublication {
    pub(crate) fn enqueue(self) -> Result<(), InventoryServiceError> {
        if !self.screen.is_empty() {
            self.players.dispatch_batches(vec![(
                self.key.uuid,
                self.key.session_id,
                self.screen,
            )])?;
        }
        publish_equipment(
            &self.players,
            self.key.uuid,
            self.key.session_id,
            self.equipment,
        )?;
        self.players
            .dispatch_batches(vec![(self.key.uuid, self.key.session_id, self.batch)])?;
        Ok(())
    }
}
struct MutationRate {
    started: Instant,
    count: u32,
}
impl MutationRate {
    fn admit(&mut self, now: Instant) -> Result<(), InventoryServiceError> {
        if now.saturating_duration_since(self.started) >= Duration::from_secs(1) {
            self.started = now;
            self.count = 0;
        }
        if self.count >= 32 {
            return Err(InventoryServiceError::RateLimited);
        }
        self.count += 1;
        Ok(())
    }
}
impl InventoryService {
    pub(crate) fn crafting(&self) -> Arc<CraftingData> {
        Arc::clone(&self.crafting)
    }
    pub async fn checkpoint_all(self: &Arc<Self>) -> Result<(), InventoryServiceError> {
        self.checkpoint_batch(None).await?;
        self.export_player_data(None).await
    }

    pub(crate) async fn checkpoint_tick(
        self: &Arc<Self>,
        tick: u64,
    ) -> Result<(), InventoryServiceError> {
        self.checkpoint_batch(Some(tick % CHECKPOINT_PERIOD))
            .await?;
        self.export_player_data(Some(tick)).await
    }

    // Export at most one bucket every five ticks, staggered across five minutes.
    // The database checkpoints remain independent and far more frequent.
    async fn export_player_data(
        self: &Arc<Self>,
        tick: Option<u64>,
    ) -> Result<(), InventoryServiceError> {
        if tick.is_some_and(|t| !t.is_multiple_of(5)) {
            return Ok(());
        }
        let sessions: Vec<_> = self
            .sessions
            .lock()
            .map_err(|_| InventoryServiceError::Unavailable("session lock poisoned"))?
            .values()
            .filter(|s| {
                !s.closed.load(Ordering::Acquire)
                    && tick.is_none_or(|t| s.id as u64 % 1200 == (t / 5) % 1200)
            })
            .cloned()
            .collect();
        if sessions.is_empty() {
            return Ok(());
        }
        let service = self.clone();
        let result=tokio::task::spawn_blocking(move ||{
            let mut failed=false;
            for session in sessions {
                let _stripe=service.stripes[stripe(session.uuid)].lock().map_err(|_|InventoryServiceError::Unavailable("inventory I/O lock poisoned"))?;
                let snapshot=session.inventory.lock().map_err(|_|InventoryServiceError::Unavailable("inventory lock poisoned"))?.as_ref().map(|p|p.0.clone());
                if let Some(record)=snapshot && let Err(error)=service.store.export_dat(session.uuid,&record){
                    tracing::warn!(%error,"Could not export playerdata; the world record remains authoritative");
                    failed=true;
                }
            }
            Ok::<_,InventoryServiceError>(failed)
        }).await??;
        if result && tick.is_none() {
            return Err(InventoryServiceError::Unavailable(
                "one or more playerdata exports failed",
            ));
        }
        Ok(())
    }

    async fn checkpoint_batch(
        self: &Arc<Self>,
        bucket: Option<u64>,
    ) -> Result<(), InventoryServiceError> {
        let sessions: Vec<_> = self
            .sessions
            .lock()
            .map_err(|_| InventoryServiceError::Unavailable("session lock poisoned"))?
            .values()
            .filter(|session| {
                bucket.is_none_or(|slot| session.id as u64 % CHECKPOINT_PERIOD == slot)
            })
            .filter(|session| !session.closed.load(Ordering::Acquire))
            .cloned()
            .collect();
        let mut first = None;
        let mut failures = 0;
        let mut report = |error| {
            failures += 1;
            if first.is_none() {
                first = Some(error);
            } else {
                tracing::error!(%error, "Additional player checkpoint failure");
            }
        };
        let mut dirty = Vec::new();
        for session in sessions {
            match self.checkpoint_needed(&session) {
                Ok(true) => dirty.push(session),
                Ok(false) => {}
                Err(error) => report(error),
            }
        }
        // Seven maximum-size records still fit the 16 MiB domain write cap.
        // The entire group reserves its quota at once, never waiting on a
        // second permit while holding another session's admission.
        for group in dirty.chunks(self.capacity.min(7)) {
            if group.len() > 1 {
                match self.checkpoint_group(group).await {
                    Ok(true) => continue,
                    Ok(false) => {}
                    Err(error) => {
                        report(error);
                        continue;
                    }
                }
            }
            for session in group {
                if let Err(error) = self.checkpoint_active(session.clone()).await {
                    report(error);
                }
            }
        }
        match first {
            Some(first) => Err(InventoryServiceError::Checkpoint {
                failures,
                first: Box::new(first),
            }),
            None => Ok(()),
        }
    }

    fn checkpoint_needed(&self, session: &Session) -> Result<bool, InventoryServiceError> {
        let Some(location) = self
            .players
            .active_saved_location(session.uuid, session.id)?
        else {
            return Ok(false);
        };
        {
            let gate = session.activity.admission.lock().map_err(|_| {
                InventoryServiceError::Unavailable("inventory admission unavailable")
            })?;
            if let Some(error) = &gate.failure {
                return Err(crate::managed_tasks::CleanupError(error.clone()).into());
            }
            if gate.closed {
                return Ok(false);
            }
        }
        // A busy writer may publish a different snapshot. Let the blocking
        // worker recheck it under the UUID stripe instead of skipping this save.
        match session.inventory.try_lock() {
            Ok(state)
                if state
                    .as_ref()
                    .is_none_or(|p| p.0.record.location.as_ref() == Some(&location)) =>
            {
                return Ok(false);
            }
            Err(std::sync::TryLockError::Poisoned(_)) => {
                return Err(InventoryServiceError::Unavailable(
                    "inventory lock poisoned",
                ));
            }
            _ => {}
        }
        Ok(true)
    }

    async fn checkpoint_group(
        self: &Arc<Self>,
        group: &[Arc<Session>],
    ) -> Result<bool, InventoryServiceError> {
        let gameplay = Arc::clone(&self.gameplay).read_owned().await;
        let mut permits = Arc::clone(&self.inflight)
            .acquire_many_owned(group.len() as u32)
            .await
            .map_err(|_| InventoryServiceError::Unavailable("I/O workers stopped"))?;
        let mut work: Vec<InventoryWork> = Vec::with_capacity(group.len());
        for session in group {
            let permit = permits.split(1).expect("reserved one permit per session");
            match InventoryWork::admit(self, session, permit, None, false) {
                Ok(admitted) => work.push(admitted),
                Err(error) => {
                    for admitted in work {
                        admitted.finish(Ok(()));
                    }
                    return match error {
                        InventoryServiceError::AdmissionClosed => Ok(false),
                        error => Err(error),
                    };
                }
            }
        }
        let service = self.clone();
        let sessions = group.to_vec();
        // Physical ownership survives cancellation of the awaiting tick. A
        // panic or executor abandonment drops all unsettled guards fail-closed.
        tokio::task::spawn_blocking(move || {
            let result = service.write_checkpoint_group(&sessions);
            drop(gameplay);
            for admitted in work {
                let cleanup = match &result {
                    Err(error) if crate::managed_tasks::is_cleanup_failure(error) => {
                        Err(error.to_string())
                    }
                    _ => Ok(()),
                };
                admitted.finish(cleanup);
            }
            result
        })
        .await?
    }

    fn write_checkpoint_group(
        &self,
        sessions: &[Arc<Session>],
    ) -> Result<bool, InventoryServiceError> {
        let mut stripes: Vec<_> = sessions.iter().map(|s| stripe(s.uuid)).collect();
        stripes.sort_unstable();
        stripes.dedup();
        let _locks = stripes
            .iter()
            .map(|&index| {
                self.stripes[index]
                    .lock()
                    .map_err(|_| InventoryServiceError::Unavailable("inventory I/O lock poisoned"))
            })
            .collect::<Result<Vec<_>, _>>()?;
        // All UUID stripes are held before taking any inventory lock. Another
        // grouped save therefore cannot acquire the same players in reverse.
        let mut current = Vec::new();
        let mut changes = Vec::new();
        for session in sessions {
            if let Err(error) = ensure_open(session) {
                tracing::warn!(%error, "Checking interrupted checkpoint individually");
                return Ok(false);
            }
            let Some(location) = self
                .players
                .active_saved_location(session.uuid, session.id)?
            else {
                continue;
            };
            let locked = session
                .inventory
                .lock()
                .map_err(|_| InventoryServiceError::Unavailable("inventory lock poisoned"))?;
            let Some(player) = locked.as_ref() else {
                continue;
            };
            if player.0.record.location.as_ref() == Some(&location) {
                continue;
            }
            let mut candidate = player.0.clone();
            candidate.record.location = Some(location);
            changes.push((session.uuid, candidate));
            current.push(locked);
        }
        if changes.is_empty() {
            return Ok(true);
        }
        let Some(revision) = storage_result(&self.store, self.store.save_batch(&changes))? else {
            return Ok(false);
        };
        for (mut locked, (_, mut candidate)) in current.into_iter().zip(changes) {
            candidate.revision = revision;
            *locked = Some(SessionInventory(candidate));
        }
        Ok(true)
    }

    async fn checkpoint_active(
        self: &Arc<Self>,
        session: Arc<Session>,
    ) -> Result<(), InventoryServiceError> {
        match self.checkpoint_session(session.clone(), true).await {
            Err(InventoryServiceError::AdmissionClosed) => {
                let gate = session.activity.admission.lock().map_err(|_| {
                    InventoryServiceError::Unavailable("inventory admission unavailable")
                })?;
                if let Some(error) = &gate.failure {
                    return Err(crate::managed_tasks::CleanupError(error.clone()).into());
                }
                Ok(())
            }
            result => result,
        }
    }
    async fn checkpoint_session(
        self: &Arc<Self>,
        session: Arc<Session>,
        active_only: bool,
    ) -> Result<(), InventoryServiceError> {
        let gameplay = Arc::clone(&self.gameplay).read_owned().await;
        let permit = Arc::clone(&self.inflight)
            .acquire_owned()
            .await
            .map_err(|_| InventoryServiceError::Unavailable("I/O workers stopped"))?;
        let completion = InventoryWork::admit(self, &session, permit, Some(gameplay), false)?;
        let service = Arc::clone(self);
        inventory_worker(completion, move || {
            let _stripe = service.stripes[stripe(session.uuid)]
                .lock()
                .map_err(|_| InventoryServiceError::Unavailable("inventory I/O lock poisoned"))?;
            ensure_open(&session)?;
            let mut locked = session
                .inventory
                .lock()
                .map_err(|_| InventoryServiceError::Unavailable("inventory lock poisoned"))?;
            let Some(current) = locked.as_mut() else {
                return Ok(());
            };
            let location = if active_only {
                let Some(location) = service
                    .players
                    .active_saved_location(session.uuid, session.id)?
                else {
                    return Ok(());
                };
                location
            } else {
                service.players.saved_location(session.uuid, session.id)?
            };
            if current.0.record.location.as_ref() != Some(&location) {
                let mut next = current.0.record.clone();
                next.location = Some(location);
                let revision = storage_result(
                    &service.store,
                    service.store.save(session.uuid, current.0.revision, &next),
                )?;
                current.0 = PersistedPlayer {
                    record: next,
                    revision,
                };
            }
            Ok(())
        })
        .await
    }
    pub(crate) fn open_menus(&self) -> Result<Vec<(Uuid, i32)>, InventoryServiceError> {
        Ok(self
            .sessions
            .lock()
            .map_err(|_| InventoryServiceError::Unavailable("session lock poisoned"))?
            .values()
            .filter(|s| {
                !s.closed.load(Ordering::Acquire)
                    && s.tick_view.load(Ordering::Acquire) & MENU_OPEN != 0
            })
            .map(|s| (s.uuid, s.id))
            .collect())
    }

    pub(crate) fn refresh_storage(
        &self,
        except: Uuid,
        source: &crate::menus::OpenMenu,
    ) -> Result<(), InventoryServiceError> {
        let crate::menus::MenuKind::Storage { positions, block } = &source.kind else {
            return Ok(());
        };
        let sessions = self
            .sessions
            .lock()
            .map_err(|_| InventoryServiceError::Unavailable("session lock poisoned"))?
            .values()
            .cloned()
            .collect::<Vec<_>>();
        for session in sessions
            .iter()
            .filter(|session| session.uuid != except && !session.closed.load(Ordering::Acquire))
        {
            let mut locked = session
                .inventory
                .lock()
                .map_err(|_| InventoryServiceError::Unavailable("inventory lock poisoned"))?;
            let Some(player) = locked.as_mut() else {
                continue;
            };
            let Some(menu) = &mut player.0.record.menu else {
                continue;
            };
            let crate::menus::MenuKind::Storage {
                positions: other,
                block: other_block,
            } = &menu.kind
            else {
                continue;
            };
            if block != other_block {
                continue;
            }
            let mut changed = false;
            let mut slot_changed = false;
            let width = crate::menus::container_slots(block);
            for (part, position) in other.iter().enumerate() {
                if let Some(source_part) = positions.iter().position(|p| p == position) {
                    let data = &source.contents[source_part * width..source_part * width + width];
                    if &menu.contents[part * width..part * width + width] != data {
                        menu.contents[part * width..part * width + width].clone_from_slice(data);
                        changed = true;
                        slot_changed = true;
                    }
                    if menu.closed != source.closed {
                        menu.closed = source.closed;
                        changed = true;
                    }
                    if menu.cooking != source.cooking {
                        menu.cooking = source.cooking.clone();
                        changed = true;
                    }
                }
            }
            if changed {
                if slot_changed && block == "minecraft:brewing_stand" {
                    player.0.record.inventory.advance_state_id();
                }
                let (batch, _) =
                    record_packets(session.id, &player.0.record, &self.catalog, &self.crafting)?;
                let generation = session.generation.fetch_add(1, Ordering::AcqRel) + 1;
                self.players.dispatch_batches(vec![(
                    session.uuid,
                    session.id,
                    batch.with_inventory_revision(InventoryRevision {
                        uuid: session.uuid,
                        entity_id: session.id,
                        generation,
                    }),
                )])?;
            }
        }
        Ok(())
    }
    pub(crate) async fn reserve_passive(
        self: &Arc<Self>,
        uuid: Uuid,
        id: i32,
    ) -> Result<Option<MixedInventoryLease>, InventoryServiceError> {
        let session = self
            .sessions
            .lock()
            .map_err(|_| InventoryServiceError::Unavailable("session lock poisoned"))?
            .get(&uuid)
            .filter(|session| session.id == id)
            .cloned();
        let Some(session) = session else {
            return Ok(None);
        };
        let permit = Arc::clone(&self.inflight)
            .acquire_owned()
            .await
            .map_err(|_| InventoryServiceError::Unavailable("inventory workers stopped"))?;
        if session.closed.load(Ordering::Acquire)
            || session
                .activity
                .admission
                .lock()
                .map_err(|_| InventoryServiceError::Unavailable("inventory admission unavailable"))?
                .closed
        {
            return Ok(None);
        }
        Ok(Some(MixedInventoryLease {
            work: InventoryWork::admit(self, &session, permit, None, false)?,
        }))
    }
    pub fn food_targets(
        &self,
        players: &[crate::players::PlayerSnapshot],
    ) -> Result<Vec<(zerqon_entities::MobKind, zerqon_entities::PlayerTarget)>, InventoryServiceError>
    {
        if players.is_empty() {
            return Ok(Vec::new());
        }
        let sessions = self
            .sessions
            .lock()
            .map_err(|_| InventoryServiceError::Unavailable("session lock poisoned"))?;
        let mut result = Vec::new();
        for player in players.iter().filter(|player| !player.spectator) {
            let Some(session) = sessions
                .get(&player.uuid)
                .filter(|s| s.id == player.id && !s.closed.load(Ordering::Acquire))
            else {
                continue;
            };
            let mut mask = session.tick_view.load(Ordering::Acquire) & !MENU_OPEN;
            while mask != 0 {
                let kind = zerqon_entities::MobKind::EATERS[mask.trailing_zeros() as usize];
                mask &= mask - 1;
                result.push((
                    kind,
                    zerqon_entities::PlayerTarget {
                        id: player.id,
                        position: player.position.xyz,
                        attackable: false,
                    },
                ));
            }
        }
        Ok(result)
    }
    pub fn new(
        store: Arc<PlayerStorage>,
        players: Arc<Players>,
        capacity: usize,
        gameplay: Arc<RwLock<()>>,
        lifecycle: Lifecycle,
        crafting: Arc<CraftingData>,
    ) -> Result<Arc<Self>, InventoryServiceError> {
        if !(1..=65_536).contains(&capacity) {
            return Err(InventoryServiceError::Limit("player capacity"));
        }
        Ok(Arc::new(Self {
            gameplay,
            catalog: Arc::clone(store.catalog()),
            store,
            players,
            sessions: Mutex::new(HashMap::new()),
            stripes: Arc::new(std::array::from_fn(|_| Mutex::new(()))),
            inflight: Arc::new(Semaphore::new(capacity.min(64))),
            capacity,
            lifecycle,
            crafting,
        }))
    }
    pub async fn open(
        self: &Arc<Self>,
        uuid: Uuid,
        id: i32,
    ) -> Result<InventoryHandle, InventoryServiceError> {
        if uuid.is_nil() || id <= 0 {
            return Err(InventoryServiceError::Unavailable("invalid identity"));
        }
        let session = Arc::new(Session {
            uuid,
            id,
            tick_view: AtomicU64::new(0),
            inventory: Mutex::new(None),
            closed: AtomicBool::new(false),
            generation: AtomicU64::new(0),
            rate: Mutex::new(MutationRate {
                started: Instant::now(),
                count: 0,
            }),
            activity: Arc::new(InventoryActivity::default()),
        });
        {
            let mut sessions = self
                .sessions
                .lock()
                .map_err(|_| InventoryServiceError::Unavailable("session lock poisoned"))?;
            if sessions.contains_key(&uuid) {
                return Err(InventoryServiceError::Unavailable("duplicate session"));
            }
            if sessions.len() >= self.capacity {
                return Err(InventoryServiceError::Limit("player capacity"));
            }
            sessions.insert(uuid, Arc::clone(&session));
        }
        let handle = InventoryHandle {
            service: Arc::clone(self),
            session: Arc::clone(&session),
        };
        let permit = Arc::clone(&self.inflight)
            .acquire_owned()
            .await
            .map_err(|_| InventoryServiceError::Unavailable("I/O workers stopped"))?;
        let store = Arc::clone(&self.store);
        let catalog = Arc::clone(&self.catalog);
        let stripes = Arc::clone(&self.stripes);
        let players = Arc::clone(&self.players);
        let crafting = Arc::clone(&self.crafting);
        let completion = InventoryWork::admit(self, &session, permit, None, true)?;
        inventory_worker(completion, move || {
            let _stripe = stripes[stripe(uuid)]
                .lock()
                .map_err(|_| InventoryServiceError::Unavailable("inventory I/O lock poisoned"))?;
            ensure_open(&session)?;
            let mut inventory = SessionInventory(storage_result(&store, store.load(uuid))?);
            if inventory.slots()[1..5].iter().any(Option::is_some) {
                inventory.refresh_crafting(&catalog, &crafting.recipes)?;
            }
            let (_, equipment) = record_packets(id, &inventory.0.record, &catalog, &crafting)?;
            ensure_open(&session)?;
            let tick_view = equipment.tick_view(&inventory.0.record);
            *session
                .inventory
                .lock()
                .map_err(|_| InventoryServiceError::Unavailable("inventory lock poisoned"))? =
                Some(inventory);
            session.tick_view.store(tick_view, Ordering::Release);
            publish_equipment(&players, uuid, id, equipment)?;
            Ok::<_, InventoryServiceError>(())
        })
        .await?;
        Ok(handle)
    }
    fn session_of(&self, uuid: Uuid, id: i32) -> Result<Arc<Session>, InventoryServiceError> {
        self.sessions
            .lock()
            .map_err(|_| InventoryServiceError::Unavailable("session lock poisoned"))?
            .get(&uuid)
            .filter(|session| session.id == id)
            .cloned()
            .ok_or(InventoryServiceError::Unavailable(
                "player is not connected",
            ))
    }

    /// Moves a held armor piece into its slot; returns its equip sound when it moved.
    pub async fn equip(
        self: &Arc<Self>,
        uuid: Uuid,
        id: i32,
        hand: zerqon_inventory::Hand,
    ) -> Result<Option<String>, InventoryServiceError> {
        let session = self.session_of(uuid, id)?;
        let sound = Arc::new(std::sync::Mutex::new(None));
        let result = Arc::clone(&sound);
        let batch = self
            .change(session, move |inventory, catalog| {
                if inventory.0.record.menu.is_some() {
                    return Ok(());
                }
                let creative = inventory.0.record.game_mode == crate::game_mode::GameMode::Creative;
                let index = match hand {
                    zerqon_inventory::Hand::Main => 36 + usize::from(inventory.selected()),
                    zerqon_inventory::Hand::Off => 45,
                };
                let Some(stack) = inventory.slots()[index].clone() else {
                    return Ok(());
                };
                let Some(armor) = catalog.armor(stack.item()) else {
                    return Ok(());
                };
                let target = armor.slot.index();
                let current = inventory.slots()[target].clone();
                if !armor.swappable && current.is_some() {
                    return Ok(());
                }
                if creative {
                    inventory.0.record.inventory.set_slot(
                        catalog,
                        target as i16,
                        Some(stack.with_count(1)?),
                    )?;
                } else if stack.count() == 1 {
                    inventory
                        .0
                        .record
                        .inventory
                        .set_slot(catalog, target as i16, Some(stack))?;
                    inventory
                        .0
                        .record
                        .inventory
                        .set_slot(catalog, index as i16, current)?;
                } else if current.is_none() {
                    inventory.0.record.inventory.set_slot(
                        catalog,
                        target as i16,
                        Some(stack.with_count(1)?),
                    )?;
                    inventory.0.record.inventory.set_slot(
                        catalog,
                        index as i16,
                        Some(stack.with_count(stack.count() - 1)?),
                    )?;
                } else {
                    return Ok(());
                }
                *result
                    .lock()
                    .map_err(|_| InventoryServiceError::Unavailable("equip lock poisoned"))? =
                    Some(armor.equip_sound.clone().unwrap_or_default());
                Ok(())
            })
            .await?;
        self.players.dispatch_batches(vec![(uuid, id, batch)])?;
        let sound = sound
            .lock()
            .map_err(|_| InventoryServiceError::Unavailable("equip lock poisoned"))?
            .take();
        Ok(sound)
    }

    pub(crate) async fn wear_shield(
        self: &Arc<Self>,
        uuid: Uuid,
        id: i32,
        slot: u8,
        cost: u32,
    ) -> Result<bool, InventoryServiceError> {
        let session = self.session_of(uuid, id)?;
        let (batch, broke) = self
            .change_with_result(session, None, move |inv, catalog| {
                let Some(stack) = inv.slots()[slot as usize].as_ref() else {
                    return Ok(false);
                };
                if catalog.item(stack.item())?.key != "minecraft:shield"
                    || inv.0.record.game_mode == GameMode::Creative
                {
                    return Ok(false);
                }
                let worn = crate::ignition_item::wear_item(catalog, stack, cost)?;
                let broken = worn.is_none();
                inv.set_slot(catalog, i16::from(slot), worn)?;
                Ok(broken)
            })
            .await?;
        self.players.dispatch_batches(vec![(uuid, id, batch)])?;
        Ok(broke)
    }

    /// Wears the main-hand weapon after a landed hit, as its `minecraft:weapon` component says.
    pub async fn wear_weapon(
        self: &Arc<Self>,
        uuid: Uuid,
        id: i32,
    ) -> Result<(), InventoryServiceError> {
        let session = self.session_of(uuid, id)?;
        let batch = self
            .change(session, move |inventory, catalog| {
                if inventory.0.record.game_mode == crate::game_mode::GameMode::Creative
                    || inventory.0.record.menu.is_some()
                {
                    return Ok(());
                }
                let index = 36 + usize::from(inventory.selected());
                let Some(stack) = inventory.slots()[index].clone() else {
                    return Ok(());
                };
                let Some(amount) = catalog.weapon_wear(stack.item()) else {
                    return Ok(());
                };
                let worn = crate::ignition_item::wear_item(catalog, &stack, amount)?;
                inventory
                    .0
                    .record
                    .inventory
                    .set_slot(catalog, index as i16, worn)?;
                Ok(())
            })
            .await?;
        self.players.dispatch_batches(vec![(uuid, id, batch)])?;
        Ok(())
    }

    /// Wears every worn armor piece by `amount`; returns the slots whose piece broke.
    pub async fn wear_armor(
        self: &Arc<Self>,
        uuid: Uuid,
        id: i32,
        amount: u32,
    ) -> Result<Vec<usize>, InventoryServiceError> {
        let session = self.session_of(uuid, id)?;
        let broken = Arc::new(std::sync::Mutex::new(Vec::new()));
        let result = Arc::clone(&broken);
        let batch = self
            .change(session, move |inventory, catalog| {
                if inventory.0.record.game_mode == crate::game_mode::GameMode::Creative {
                    return Ok(());
                }
                for index in 5..=8 {
                    let Some(stack) = inventory.slots()[index].clone() else {
                        continue;
                    };
                    if !catalog
                        .armor(stack.item())
                        .is_some_and(|armor| armor.wears && armor.slot.index() == index)
                    {
                        continue;
                    }
                    let worn = crate::ignition_item::wear_item(catalog, &stack, amount)?;
                    if worn.is_none() {
                        result
                            .lock()
                            .map_err(|_| InventoryServiceError::Unavailable("wear lock poisoned"))?
                            .push(index);
                    }
                    inventory
                        .0
                        .record
                        .inventory
                        .set_slot(catalog, index as i16, worn)?;
                }
                Ok(())
            })
            .await?;
        self.players.dispatch_batches(vec![(uuid, id, batch)])?;
        let broken = std::mem::take(
            &mut *broken
                .lock()
                .map_err(|_| InventoryServiceError::Unavailable("wear lock poisoned"))?,
        );
        Ok(broken)
    }

    pub(crate) async fn enchant_main_hand(
        self: &Arc<Self>,
        uuid: Uuid,
        id: i32,
        key: String,
        level: u8,
    ) -> Result<(), InventoryServiceError> {
        let session = self.session_of(uuid, id)?;
        let batch = self
            .change(session, move |inv, catalog| {
                let index = 36 + usize::from(inv.selected());
                let stack =
                    inv.slots()[index]
                        .as_ref()
                        .ok_or(InventoryServiceError::Unavailable(
                            "Hold an item in your hand",
                        ))?;
                let next = catalog.enchant_held(stack, &key, level)?;
                inv.set_slot(catalog, index as i16, Some(next))?;
                Ok(())
            })
            .await?;
        self.players.dispatch_batches(vec![(uuid, id, batch)])?;
        Ok(())
    }

    pub(crate) async fn experience_command(
        self: &Arc<Self>,
        uuid: Uuid,
        id: i32,
        action: &str,
        levels: bool,
        value: i32,
    ) -> Result<u32, InventoryServiceError> {
        let session = self.session_of(uuid, id)?;
        if action == "query" {
            let guard = session
                .inventory
                .lock()
                .map_err(|_| InventoryServiceError::Unavailable("inventory lock poisoned"))?;
            let total = guard
                .as_ref()
                .ok_or(InventoryServiceError::Unavailable("inventory is loading"))?
                .0
                .record
                .experience;
            return Ok(if levels {
                crate::menus::experience_level(total)
            } else {
                crate::menus::experience_points(total)
            });
        }
        let add = action == "add";
        let (batch, n) = self
            .change_with_result(session, None, move |inv, _| {
                let current = inv.0.record.experience;
                let mut next = if levels {
                    crate::menus::experience_level(current)
                } else {
                    current
                };
                next = if add {
                    next.saturating_add_signed(value)
                } else {
                    u32::try_from(value)
                        .map_err(|_| InventoryServiceError::Limit("negative experience"))?
                };
                let total = if levels {
                    crate::menus::at_level(current, next)
                } else if add {
                    Some(next)
                } else {
                    crate::menus::set_points(current, next)
                };
                inv.0.record.experience =
                    total
                        .filter(|n| *n <= i32::MAX as u32)
                        .ok_or(InventoryServiceError::Limit(
                            "experience exceeds level or protocol limit",
                        ))?;
                Ok(next)
            })
            .await?;
        self.players.dispatch_batches(vec![(uuid, id, batch)])?;
        Ok(n)
    }

    pub(crate) async fn change_attributes<R: Send + 'static>(
        self: &Arc<Self>,
        uuid: Uuid,
        id: i32,
        edit: impl FnOnce(&mut crate::attributes::Changes) -> R + Send + 'static,
    ) -> Result<R, InventoryServiceError> {
        let session = self.session_of(uuid, id)?;
        let (batch, result) = self
            .change_with_result(session, None, move |player, _| {
                let changes = &mut player.0.record.attributes;
                let result = edit(changes);
                if !changes.valid() {
                    return Err(InventoryServiceError::Limit("invalid attributes"));
                }
                Ok(result)
            })
            .await?;
        self.players.dispatch_batches(vec![(uuid, id, batch)])?;
        Ok(result)
    }

    pub(crate) async fn set_spawnpoint(
        self: &Arc<Self>,
        uuid: Uuid,
        id: i32,
        dimension: zerqon_world::Dimension,
        pos: [i32; 3],
        forced: bool,
    ) -> Result<(), InventoryServiceError> {
        let session = self.session_of(uuid, id)?;
        let batch = self
            .change(session, move |inv, _| {
                inv.0.record.respawn_bed = Some(pos);
                inv.0.record.forced_spawn = forced;
                inv.0.record.respawn_dimension = dimension;
                Ok(())
            })
            .await?;
        self.players.dispatch_batches(vec![(uuid, id, batch)])?;
        Ok(())
    }

    /// The 41 slots in the order Bukkit numbers them, and the held one.
    pub(crate) fn plugin_slots(
        &self,
        uuid: Uuid,
    ) -> Result<(Vec<zerqon_inventory::Slot>, u8), InventoryServiceError> {
        self.read_player(uuid, |player| {
            let slots = player.slots();
            let picked = (0..41)
                .map(|slot| slots[window_slot(slot)].clone())
                .collect();
            (picked, player.selected())
        })
    }

    /// Takes one item from a hand if it still holds the expected stack.
    pub(crate) async fn spend_held(
        self: &Arc<Self>,
        uuid: Uuid,
        id: i32,
        hand: zerqon_inventory::Hand,
        expected: zerqon_inventory::ItemStack,
    ) -> Result<(), InventoryServiceError> {
        let batch = self
            .change(self.session_of(uuid, id)?, move |player, catalog| {
                let slot = match hand {
                    zerqon_inventory::Hand::Main => 36 + i16::from(player.selected()),
                    zerqon_inventory::Hand::Off => 45,
                };
                if player.slots()[slot as usize].as_ref() == Some(&expected) {
                    let rest = (expected.count() > 1)
                        .then(|| expected.with_count(expected.count() - 1))
                        .transpose()?;
                    player.set_slot(catalog, slot, rest)?;
                }
                Ok(())
            })
            .await?;
        self.players.dispatch_batches(vec![(uuid, id, batch)])?;
        Ok(())
    }

    pub(crate) fn plugin_ender_chest(
        &self,
        uuid: Uuid,
    ) -> Result<Vec<zerqon_inventory::Slot>, InventoryServiceError> {
        self.read_player(uuid, |player| player.0.record.ender.clone())
    }

    pub(crate) fn plugin_experience(&self, uuid: Uuid) -> Result<u32, InventoryServiceError> {
        self.read_player(uuid, |player| player.0.record.experience)
    }

    fn read_player<T>(
        &self,
        uuid: Uuid,
        read: impl FnOnce(&SessionInventory) -> T,
    ) -> Result<T, InventoryServiceError> {
        let session = self
            .sessions
            .lock()
            .map_err(|_| InventoryServiceError::Unavailable("session lock poisoned"))?
            .get(&uuid)
            .cloned()
            .ok_or(InventoryServiceError::Unavailable(
                "player is not connected",
            ))?;
        let player = session
            .inventory
            .lock()
            .map_err(|_| InventoryServiceError::Unavailable("inventory lock poisoned"))?;
        player
            .as_ref()
            .map(read)
            .ok_or(InventoryServiceError::Unavailable("inventory is loading"))
    }

    /// Writes slots by their Bukkit number, selects a hotbar slot and sets the
    /// experience as one change, which the client receives together.
    pub(crate) async fn plugin_change(
        self: &Arc<Self>,
        uuid: Uuid,
        id: i32,
        change: PluginChange,
    ) -> Result<(), InventoryServiceError> {
        let batch = self
            .change(self.session_of(uuid, id)?, move |player, catalog| {
                for (slot, stack) in change.slots {
                    if slot > 40 {
                        return Err(InventoryServiceError::Limit("unknown inventory slot"));
                    }
                    player.set_slot(catalog, window_slot(slot) as i16, stack)?;
                }
                let record = &mut player.0.record;
                for (slot, stack) in change.ender {
                    let place = record
                        .ender
                        .get_mut(slot)
                        .ok_or(InventoryServiceError::Limit("unknown ender chest slot"))?;
                    if let Some(menu) = &mut record.menu
                        && matches!(menu.kind, crate::menus::MenuKind::EnderChest { .. })
                    {
                        menu.contents[slot].clone_from(&stack);
                    }
                    *place = stack;
                }
                if let Some(held) = change.held {
                    player.select_hotbar(i16::from(held))?;
                }
                if let Some(experience) = change.experience {
                    player.0.record.experience = experience;
                }
                Ok(())
            })
            .await?;
        let mut batch: Vec<bytes::Bytes> = batch.into_iter().collect();
        if let Some(held) = change.held {
            batch.push(vec![107, held].into());
        }
        self.players.dispatch_batches(vec![(uuid, id, batch)])?;
        Ok(())
    }

    pub async fn set_levels(
        self: &Arc<Self>,
        uuid: Uuid,
        id: i32,
        levels: u32,
    ) -> Result<(), InventoryServiceError> {
        let batch = self
            .change(self.session_of(uuid, id)?, move |player, _| {
                let record = &mut player.0.record;
                record.experience = crate::menus::at_level(record.experience, levels).ok_or(
                    InventoryServiceError::Limit("experience exceeds protocol limit"),
                )?;
                Ok(())
            })
            .await?;
        self.players.dispatch_batches(vec![(uuid, id, batch)])?;
        Ok(())
    }

    pub async fn give_book(
        self: &Arc<Self>,
        uuid: Uuid,
        id: i32,
        spec: &str,
    ) -> Result<usize, InventoryServiceError> {
        let mut values = std::collections::BTreeMap::new();
        for pair in spec.split(',') {
            let (name, level) = pair
                .split_once('=')
                .ok_or(InventoryServiceError::Unavailable(
                    "expected enchantment=level",
                ))?;
            let level = level.parse::<u8>().ok().filter(|level| *level > 0).ok_or(
                InventoryServiceError::Limit("enchantment level must be 1..255"),
            )?;
            if self.catalog.enchantment_id(name).is_none()
                || values.insert(name.to_owned(), level).is_some()
            {
                return Err(InventoryServiceError::Unavailable(
                    "unknown or duplicate enchantment",
                ));
            }
        }
        let count = values.len();
        let component = self
            .catalog
            .component_id("minecraft:stored_enchantments")
            .ok_or(InventoryServiceError::Unavailable(
                "missing stored enchantments component",
            ))?;
        let patch = ValidatedPatch::new(
            [(
                component,
                zerqon_inventory::ComponentValue::StoredEnchantments(values),
            )]
            .into(),
            Default::default(),
            &self.catalog,
        )?;
        let item = self.catalog.item_id("minecraft:enchanted_book").ok_or(
            InventoryServiceError::Unavailable("missing enchanted book item"),
        )?;
        let seed = ItemStack::new(item, 1, patch)?;
        let batch = self
            .change(self.session_of(uuid, id)?, move |player, catalog| {
                grant_stack(player, catalog, seed, 1)
            })
            .await?;
        self.players.dispatch_batches(vec![(uuid, id, batch)])?;
        Ok(count)
    }

    pub async fn give(
        self: &Arc<Self>,
        uuid: Uuid,
        id: i32,
        item: &str,
        count: u32,
    ) -> Result<(), InventoryServiceError> {
        if !(1..=4096).contains(&count) {
            return Err(InventoryServiceError::Limit("give count must be 1..4096"));
        }
        let key = if item.contains(':') {
            item.to_owned()
        } else {
            format!("minecraft:{item}")
        };
        let item = self
            .catalog
            .item_id(&key)
            .ok_or(InventoryServiceError::Unavailable(
                "unknown item registry name",
            ))?;
        let session = self
            .sessions
            .lock()
            .map_err(|_| InventoryServiceError::Unavailable("session lock poisoned"))?
            .get(&uuid)
            .filter(|session| session.id == id)
            .cloned()
            .ok_or(InventoryServiceError::Unavailable(
                "player is not connected",
            ))?;
        let batch = self
            .change(session, move |inventory, catalog| {
                grant(inventory, catalog, item, count)
            })
            .await?;
        self.players.dispatch_batches(vec![(uuid, id, batch)])?;
        Ok(())
    }
    /// Puts items into the inventory. The answer is how many found no place.
    pub(crate) async fn give_stack(
        self: &Arc<Self>,
        uuid: Uuid,
        id: i32,
        stack: ItemStack,
        count: u32,
    ) -> Result<u32, InventoryServiceError> {
        let session = self.session_of(uuid, id)?;
        let (batch, left) = self
            .change_with_result(session, None, move |inventory, catalog| {
                grant_part(inventory, catalog, stack, count)
            })
            .await?;
        self.players.dispatch_batches(vec![(uuid, id, batch)])?;
        Ok(left)
    }
    async fn change<F>(
        self: &Arc<Self>,
        session: Arc<Session>,
        operation: F,
    ) -> Result<PacketBatch, InventoryServiceError>
    where
        F: FnOnce(&mut SessionInventory, &ItemCatalog) -> Result<(), InventoryServiceError>
            + Send
            + 'static,
    {
        self.change_with_result(session, None, operation)
            .await
            .map(|(batch, ())| batch)
    }

    async fn change_with_result<T: Send + 'static>(
        self: &Arc<Self>,
        session: Arc<Session>,
        undo: Option<InventoryRevision>,
        operation: impl FnOnce(&mut SessionInventory, &ItemCatalog) -> Result<T, InventoryServiceError>
        + Send
        + 'static,
    ) -> Result<(PacketBatch, T), InventoryServiceError> {
        let gameplay = Arc::clone(&self.gameplay).read_owned().await;
        let permit = Arc::clone(&self.inflight)
            .acquire_owned()
            .await
            .map_err(|_| InventoryServiceError::Unavailable("I/O workers stopped"))?;
        let store = Arc::clone(&self.store);
        let catalog = Arc::clone(&self.catalog);
        let stripes = Arc::clone(&self.stripes);
        let players = Arc::clone(&self.players);
        let crafting = Arc::clone(&self.crafting);
        let completion = InventoryWork::admit(self, &session, permit, Some(gameplay), false)?;
        inventory_worker(completion, move||{
            let _stripe=stripes[stripe(session.uuid)].lock().map_err(|_|InventoryServiceError::Unavailable("inventory I/O lock poisoned"))?;
            ensure_open(&session)?;
            let mut current=session.inventory.lock().map_err(|_|InventoryServiceError::Unavailable("inventory lock poisoned"))?;
            let mut candidate=current.as_ref().ok_or(InventoryServiceError::Unavailable("inventory is loading"))?.clone();
            if undo.is_some_and(|revision| revision.uuid != session.uuid
                || revision.entity_id != session.id
                || revision.generation != session.generation.load(Ordering::Relaxed)) {
                return Err(InventoryServiceError::Unavailable("inventory changed before rollback"));
            }
            let result = operation(&mut candidate,&catalog)?;
            candidate.0.record.keep_ender_chest();
            let (packets,equipment)=record_packets(session.id,&candidate.0.record,&catalog,&crafting)?;
            let generation=session.generation.load(Ordering::Relaxed).checked_add(1).ok_or(InventoryServiceError::Limit("session generation exhausted"))?;
            let previous=current.as_ref().ok_or(InventoryServiceError::Unavailable("inventory is loading"))?;
            if previous.slots()!=candidate.slots()||previous.cursor()!=candidate.cursor()||previous.selected()!=candidate.selected()
                || previous.0.record.table != candidate.0.record.table
                || previous.0.record.ender != candidate.0.record.ender
                || previous.0.record.experience != candidate.0.record.experience
                || previous.0.record.enchantment_seed != candidate.0.record.enchantment_seed
                || previous.0.record.respawn_bed != candidate.0.record.respawn_bed || previous.0.record.forced_spawn != candidate.0.record.forced_spawn || previous.0.record.respawn_dimension != candidate.0.record.respawn_dimension
                || previous.0.record.location != candidate.0.record.location || previous.0.record.game_mode != candidate.0.record.game_mode || previous.0.record.previous_game_mode != candidate.0.record.previous_game_mode {
                // A failed operation must be reversible even on the last allowed write.
                if undo.is_none() {
                    session.rate.lock().map_err(|_|InventoryServiceError::Unavailable("rate limiter poisoned"))?.admit(Instant::now())?;
                }
                candidate.0.revision = storage_result(&store, store.save(session.uuid,previous.0.revision,&candidate.0.record))?;
            }
            let tick_view=equipment.tick_view(&candidate.0.record);
            *current=Some(candidate);
            session.tick_view.store(tick_view,Ordering::Release);
            session.generation.store(generation,Ordering::Release);
            drop(current);
            if let Err(error)=publish_equipment(&players,session.uuid,session.id,equipment) { tracing::warn!(%error,uuid=%session.uuid,"Inventory committed but equipment delivery failed"); }
            Ok::<_,InventoryServiceError>((packets.with_inventory_revision(InventoryRevision{uuid:session.uuid,entity_id:session.id,generation}), result))
        }).await
    }
}
/// The bed, the anchor or the point of a command where a player comes back.
#[derive(Clone, Copy, Debug)]
pub struct RespawnPlace {
    pub dimension: zerqon_world::Dimension,
    pub position: [i32; 3],
    pub forced: bool,
}

impl InventoryHandle {
    pub(crate) fn uuid(&self) -> Uuid {
        self.session.uuid
    }
    pub fn respawn_place(&self) -> Result<Option<RespawnPlace>, InventoryServiceError> {
        let guard = self
            .session
            .inventory
            .lock()
            .map_err(|_| InventoryServiceError::Unavailable("inventory lock poisoned"))?;
        let record = &guard
            .as_ref()
            .ok_or(InventoryServiceError::Unavailable("inventory is loading"))?
            .0
            .record;
        Ok(record.respawn_bed.map(|position| RespawnPlace {
            dimension: record.respawn_dimension,
            position,
            forced: record.forced_spawn,
        }))
    }
    pub fn saved_location(
        &self,
    ) -> Result<Option<crate::player_record::SavedLocation>, InventoryServiceError> {
        let current = self
            .session
            .inventory
            .lock()
            .map_err(|_| InventoryServiceError::Unavailable("inventory lock poisoned"))?;
        Ok(current
            .as_ref()
            .ok_or(InventoryServiceError::Unavailable("inventory is loading"))?
            .0
            .record
            .location
            .clone())
    }
    pub fn has_pending_table(&self) -> Result<bool, InventoryServiceError> {
        let current = self
            .session
            .inventory
            .lock()
            .map_err(|_| InventoryServiceError::Unavailable("inventory lock poisoned"))?;
        Ok(current
            .as_ref()
            .ok_or(InventoryServiceError::Unavailable("inventory is loading"))?
            .0
            .record
            .table
            .iter()
            .any(Option::is_some))
    }
    pub async fn checkpoint(&self) -> Result<(), InventoryServiceError> {
        self.service
            .checkpoint_session(Arc::clone(&self.session), false)
            .await
    }
    pub(crate) async fn reserve_mixed_io(&self) -> Result<MixedIoPermit, InventoryServiceError> {
        let permit = Arc::clone(&self.service.inflight)
            .acquire_owned()
            .await
            .map_err(|_| InventoryServiceError::Unavailable("I/O workers stopped"))?;
        Ok(MixedIoPermit {
            service: Arc::clone(&self.service),
            permit,
        })
    }

    pub(crate) fn admit_mixed(
        &self,
        key: SessionKey,
        permit: MixedIoPermit,
    ) -> Result<MixedInventoryLease, InventoryServiceError> {
        if key.uuid != self.session.uuid
            || key.session_id != self.session.id
            || !Arc::ptr_eq(&permit.service, &self.service)
        {
            return Err(InventoryServiceError::Unavailable(
                "mixed inventory identity differs",
            ));
        }
        // Retirement takes admission before the map; never nest in the inverse order.
        let registered = self
            .service
            .sessions
            .lock()
            .map_err(|_| InventoryServiceError::Unavailable("session lock poisoned"))?
            .get(&key.uuid)
            .is_some_and(|session| Arc::ptr_eq(session, &self.session));
        if !registered {
            return Err(InventoryServiceError::Unavailable(
                "mixed inventory session is stale",
            ));
        }
        let work = InventoryWork::admit(&self.service, &self.session, permit.permit, None, false)?;
        Ok(MixedInventoryLease { work })
    }

    #[cfg(test)]
    pub(crate) fn test_admission_closed(&self) -> bool {
        self.session.activity.admission.lock().unwrap().closed
    }

    #[cfg(test)]
    pub(crate) async fn test_blocked_change(
        &self,
        started: tokio::sync::oneshot::Sender<()>,
        release: std::sync::mpsc::Receiver<()>,
    ) -> Result<PacketBatch, InventoryServiceError> {
        self.service
            .change(Arc::clone(&self.session), move |inventory, _| {
                let _ = started.send(());
                release
                    .recv_timeout(Duration::from_secs(5))
                    .map_err(|_| InventoryServiceError::Unavailable("test barrier timed out"))?;
                inventory.select_hotbar(3)?;
                Ok(())
            })
            .await
    }

    pub(crate) async fn close_and_drain(&self) -> Result<(), InventoryServiceError> {
        self.session
            .activity
            .admission
            .lock()
            .unwrap_or_else(|error| error.into_inner())
            .closed = true;
        loop {
            let changed = self.session.activity.changed.notified();
            tokio::pin!(changed);
            changed.as_mut().enable();
            let finalize = {
                let admission = self
                    .session
                    .activity
                    .admission
                    .lock()
                    .unwrap_or_else(|error| error.into_inner());
                if admission.active == 0 {
                    if let Some(error) = &admission.failure {
                        return Err(crate::managed_tasks::CleanupError(error.clone()).into());
                    }
                    if admission.finalization == InventoryFinalization::Finished {
                        return Ok(());
                    }
                    admission.finalization == InventoryFinalization::Pending
                } else {
                    false
                }
            };
            if finalize {
                let gameplay = Arc::clone(&self.service.gameplay).read_owned().await;
                let permit = match Arc::clone(&self.service.inflight).acquire_owned().await {
                    Ok(permit) => permit,
                    Err(error) => {
                        let mut admission = self
                            .session
                            .activity
                            .admission
                            .lock()
                            .unwrap_or_else(|error| error.into_inner());
                        if admission.finalization == InventoryFinalization::Pending {
                            admission.failure = Some(format!(
                                "inventory finalizer could not acquire I/O quota: {error}"
                            ));
                            admission.finalization = InventoryFinalization::Finished;
                        }
                        drop(gameplay);
                        drop(admission);
                        self.session.activity.changed.notify_waiters();
                        continue;
                    }
                };
                let Some(completion) =
                    InventoryWork::admit_finalizer(&self.service, &self.session, permit, gameplay)
                else {
                    continue;
                };
                let session = Arc::clone(&self.session);
                let store = Arc::clone(&self.service.store);
                let catalog = Arc::clone(&self.service.catalog);
                let stripes = Arc::clone(&self.service.stripes);
                let players = Arc::clone(&self.service.players);
                // The completion owns the terminal outcome. Reading it through the
                // gate gives every closer the same result, including after abort.
                let _ = inventory_worker(completion, move || {
                    let _stripe = stripes[stripe(session.uuid)].lock().map_err(|_| {
                        InventoryServiceError::Unavailable("inventory I/O lock poisoned")
                    })?;
                    ensure_open(&session)?;
                    let mut current = session.inventory.lock().map_err(|_| {
                        InventoryServiceError::Unavailable("inventory lock poisoned")
                    })?;
                    let mut candidate = current
                        .as_ref()
                        .ok_or(InventoryServiceError::Unavailable("inventory is loading"))?
                        .clone();
                    let creative = candidate.0.record.game_mode == GameMode::Creative;
                    match candidate.close_crafting(
                        &catalog,
                        InventoryPolicy {
                            creative,
                            can_interact: true,
                            allow_drops: false,
                        },
                    ) {
                        Ok(_) | Err(zerqon_inventory::InventoryError::DroppingUnavailable) => {}
                        Err(error) => return Err(error.into()),
                    }
                    let equipment = equipment(session.id, &candidate.0.record, &catalog)?;
                    let generation = session
                        .generation
                        .load(Ordering::Relaxed)
                        .checked_add(1)
                        .ok_or(InventoryServiceError::Limit("session generation exhausted"))?;
                    // Close is durable cleanup, independent of the mutation rate.
                    // DroppingUnavailable leaves the original grid/cursor intact.
                    candidate.0.revision = storage_result(
                        &store,
                        store.save(session.uuid, candidate.0.revision, &candidate.0.record),
                    )?;
                    let export=candidate.0.clone();
                    *current = Some(candidate);
                    session.tick_view.store(0, Ordering::Release);
                    session.generation.store(generation, Ordering::Release);
                    drop(current);
                    if let Err(error)=store.export_dat(session.uuid,&export){
                        tracing::warn!(%error,"Could not export playerdata at disconnect; player retained in world database");
                    }
                    publish_equipment(&players, session.uuid, session.id, equipment)?;
                    Ok::<_, InventoryServiceError>(())
                })
                .await;
                continue;
            }
            changed.await;
        }
    }

    pub fn modes(&self) -> Result<(GameMode, Option<GameMode>), InventoryServiceError> {
        ensure_open(&self.session)?;
        let current = self
            .session
            .inventory
            .lock()
            .map_err(|_| InventoryServiceError::Unavailable("inventory lock poisoned"))?;
        let current = current
            .as_ref()
            .ok_or(InventoryServiceError::Unavailable("inventory is loading"))?;
        Ok((
            current.0.record.game_mode,
            current.0.record.previous_game_mode,
        ))
    }

    /// The player scrolled to an item inside a bundle.
    pub fn choose_from_bundle(&self, slot: i32, item: i32) -> Result<(), InventoryServiceError> {
        ensure_open(&self.session)?;
        let mut current = self
            .session
            .inventory
            .lock()
            .map_err(|_| InventoryServiceError::Unavailable("inventory lock poisoned"))?;
        current
            .as_mut()
            .ok_or(InventoryServiceError::Unavailable("inventory is loading"))?
            .choose_from_bundle(slot, item);
        Ok(())
    }

    pub fn held_bundle(&self, hand: zerqon_inventory::Hand) -> Result<bool, InventoryServiceError> {
        let held = self.held_stack(hand)?;
        Ok(held.is_some_and(|stack| self.service.catalog.is_bundle(&stack)))
    }

    #[cfg(test)]
    fn record_now(&self) -> Result<PlayerRecord, InventoryServiceError> {
        let current = self.session.inventory.lock().unwrap();
        let current = current.as_ref();
        let current = current.ok_or(InventoryServiceError::Unavailable("inventory is loading"))?;
        Ok(current.0.record.clone())
    }

    #[cfg(test)]
    pub(crate) fn window(&self) -> Result<(i32, i32), InventoryServiceError> {
        let record = self.record_now()?;
        let menu = record.menu.map_or(0, |menu| menu.id);
        Ok((menu, i32::from(record.inventory.state_id())))
    }

    #[cfg(test)]
    pub(crate) fn open_market(
        &self,
    ) -> Result<Option<Box<zerqon_inventory::Market>>, InventoryServiceError> {
        let record = self.record_now()?;
        Ok(record.menu.and_then(|menu| menu.market))
    }

    /// How many of these a player has, whatever they are called.
    #[cfg(test)]
    pub(crate) fn count_of(&self, stack: &ItemStack) -> Result<u32, InventoryServiceError> {
        let record = self.record_now()?;
        let slots = record
            .inventory
            .slots()
            .iter()
            .chain(&record.table)
            .flatten();
        let same = slots.filter(|slot| slot.item() == stack.item());
        Ok(same.map(|slot| u32::from(slot.count())).sum())
    }

    pub fn held_stack(
        &self,
        hand: zerqon_inventory::Hand,
    ) -> Result<zerqon_inventory::Slot, InventoryServiceError> {
        ensure_open(&self.session)?;
        let current = self
            .session
            .inventory
            .lock()
            .map_err(|_| InventoryServiceError::Unavailable("inventory lock poisoned"))?;
        let current = current
            .as_ref()
            .ok_or(InventoryServiceError::Unavailable("inventory is loading"))?;
        Ok(match hand {
            zerqon_inventory::Hand::Main => current.selected_stack().clone(),
            zerqon_inventory::Hand::Off => current.slots()[45].clone(),
        })
    }
    /// The name that somebody gave to an item.
    pub(crate) fn name_on(&self, stack: &ItemStack) -> Option<String> {
        stack
            .patch()
            .added()
            .values()
            .find_map(|component| match component {
                zerqon_inventory::ComponentValue::CustomName(name) => Some(name.clone()),
                _ => None,
            })
    }
    /// One item of a kind without anything special.
    pub(crate) fn plain_item(&self, name: &str) -> Result<ItemStack, InventoryServiceError> {
        let id = self.service.catalog.item_id(name);
        let id = id.ok_or(InventoryServiceError::Unavailable("unknown item"))?;
        Ok(ItemStack::new(id, 1, Default::default())?)
    }
    pub fn item_key(
        &self,
        stack: &zerqon_inventory::ItemStack,
    ) -> Result<String, InventoryServiceError> {
        Ok(self.service.catalog.item(stack.item())?.key.clone())
    }
    pub fn mining_profile(
        &self,
        block: zerqon_blocks::State<'_>,
        held: &zerqon_inventory::Slot,
    ) -> crate::Result<crate::mining::Profile> {
        let digger = self
            .service
            .players
            .digger(self.session.uuid, self.session.id)?;
        crate::mining::profile(block, held, &self.service.catalog, digger)
    }
    pub fn armor_in_hand(
        &self,
        hand: zerqon_inventory::Hand,
    ) -> Result<bool, InventoryServiceError> {
        Ok(self
            .held_stack(hand)?
            .is_some_and(|stack| self.service.catalog.armor(stack.item()).is_some()))
    }

    pub fn food_in_hand(
        &self,
        hand: zerqon_inventory::Hand,
    ) -> Result<Option<(usize, ItemStack, zerqon_inventory::Food)>, InventoryServiceError> {
        ensure_open(&self.session)?;
        let current = self
            .session
            .inventory
            .lock()
            .map_err(|_| InventoryServiceError::Unavailable("inventory lock poisoned"))?;
        let current = current
            .as_ref()
            .ok_or(InventoryServiceError::Unavailable("inventory is loading"))?;
        if current.0.record.menu.is_some() {
            return Ok(None);
        }
        let slot = match hand {
            zerqon_inventory::Hand::Main => 36 + usize::from(current.selected()),
            zerqon_inventory::Hand::Off => 45,
        };
        Ok(current.slots()[slot].as_ref().and_then(|stack| {
            self.service
                .catalog
                .food(stack.item())
                .map(|food| (slot, stack.clone(), food.clone()))
        }))
    }
    pub fn allow_outbound(&self, batch: &PacketBatch) -> bool {
        batch.inventory_revision().is_none_or(|revision| {
            let admission = self
                .session
                .activity
                .admission
                .lock()
                .unwrap_or_else(|error| error.into_inner());
            admission.failure.is_none()
                && !self.session.closed.load(Ordering::Acquire)
                && revision.uuid == self.session.uuid
                && revision.entity_id == self.session.id
                && revision.generation == self.session.generation.load(Ordering::Acquire)
        })
    }
    pub async fn swap_offhand(
        &self,
        policy: InventoryPolicy,
    ) -> Result<PacketBatch, InventoryServiceError> {
        self.service
            .change(Arc::clone(&self.session), move |inventory, catalog| {
                let policy = InventoryPolicy {
                    creative: inventory.0.record.game_mode == GameMode::Creative,
                    ..policy
                };
                let request = zerqon_inventory::ClickRequest {
                    container_id: 0,
                    state_id: i32::from(inventory.state_id()),
                    slot: 36 + i16::from(inventory.selected()),
                    button: 40,
                    mode: zerqon_inventory::ClickMode::Swap,
                    changed_slots: Vec::new(),
                    carried: zerqon_inventory::HashedStack::Empty,
                };
                inventory.click(
                    catalog,
                    &request,
                    InventoryPolicy {
                        allow_drops: false,
                        ..policy
                    },
                )?;
                Ok(())
            })
            .await
    }
    pub async fn full_sync(&self) -> Result<PacketBatch, InventoryServiceError> {
        let session = Arc::clone(&self.session);
        let catalog = Arc::clone(&self.service.catalog);
        let crafting = Arc::clone(&self.service.crafting);
        let permit = Arc::clone(&self.service.inflight)
            .acquire_owned()
            .await
            .map_err(|_| InventoryServiceError::Unavailable("I/O workers stopped"))?;
        let completion = InventoryWork::admit(&self.service, &session, permit, None, false)?;
        inventory_worker(completion, move || {
            ensure_open(&session)?;
            let inventory = session
                .inventory
                .lock()
                .map_err(|_| InventoryServiceError::Unavailable("inventory lock poisoned"))?;
            let inventory = inventory
                .as_ref()
                .ok_or(InventoryServiceError::Unavailable("inventory is loading"))?;
            record_packets(session.id, &inventory.0.record, &catalog, &crafting).map(
                |(packets, _)| {
                    packets.with_inventory_revision(InventoryRevision {
                        uuid: session.uuid,
                        entity_id: session.id,
                        generation: session.generation.load(Ordering::Acquire),
                    })
                },
            )
        })
        .await
    }
    pub async fn apply_inbound_packet(
        &self,
        id: i32,
        packet: zerqon_protocol::inbound::InboundPacket,
        body_offset: usize,
        policy: InventoryPolicy,
    ) -> Result<PacketBatch, InventoryServiceError> {
        self.apply_owned_packet(id, packet, body_offset, policy)
            .await
    }

    async fn apply_owned_packet<B: std::ops::Deref<Target = [u8]> + Send + 'static>(
        &self,
        id: i32,
        packet: B,
        body_offset: usize,
        policy: InventoryPolicy,
    ) -> Result<PacketBatch, InventoryServiceError> {
        let body = packet
            .get(body_offset..)
            .ok_or(InventoryServiceError::Limit("inventory packet offset"))?;
        if body.len() > 65_536 {
            return Err(InventoryServiceError::Limit("inventory packet bytes"));
        }
        if !matches!(id, 18 | 19 | 54 | 57) {
            return Err(InventoryServiceError::Unavailable(
                "unsupported inventory packet",
            ));
        }
        let crafting = Arc::clone(&self.service.crafting);
        self.service
            .change(Arc::clone(&self.session), move |inventory, catalog| {
                let policy = InventoryPolicy {
                    creative: inventory.0.record.game_mode == GameMode::Creative,
                    ..policy
                };
                let body = packet
                    .get(body_offset..)
                    .ok_or(InventoryServiceError::Limit("inventory packet offset"))?;
                if id != 19 && !policy.can_interact {
                    return Err(zerqon_inventory::InventoryError::InteractionDenied.into());
                }
                match id {
                    19 => {
                        let mut remaining = body;
                        let container = zerqon_protocol::codec::get_varint(&mut remaining)
                            .map_err(zerqon_inventory::ItemError::from)?;
                        if !remaining.is_empty() {
                            return Err(zerqon_inventory::ItemError::Invalid(
                                "trailing container close bytes",
                            )
                            .into());
                        }
                        if container != 0 {
                            return Err(zerqon_inventory::InventoryError::WrongContainer.into());
                        }
                        inventory.close_crafting(
                            catalog,
                            InventoryPolicy {
                                allow_drops: false,
                                ..policy
                            },
                        )?;
                    }
                    57 => {
                        let request = decode_creative_slot(body, catalog, DecodeLimits::default())?;
                        inventory.creative_set_with_crafting(
                            catalog,
                            &request,
                            InventoryPolicy {
                                allow_drops: false,
                                ..policy
                            },
                            &crafting.recipes,
                        )?;
                    }
                    54 => {
                        inventory.select_hotbar(i16::from(decode_carried_slot(body)?))?;
                    }
                    18 => {
                        let request = decode_click(body, catalog, DecodeLimits::default())?;
                        inventory.click_with_crafting(
                            catalog,
                            &request,
                            InventoryPolicy {
                                allow_drops: false,
                                ..policy
                            },
                            &crafting.recipes,
                            &crafting.remainders,
                        )?;
                    }
                    _ => {
                        return Err(InventoryServiceError::Unavailable(
                            "unsupported inventory packet",
                        ));
                    }
                }
                Ok(())
            })
            .await
    }
}

impl Drop for InventoryHandle {
    fn drop(&mut self) {
        let mut admission = self
            .session
            .activity
            .admission
            .lock()
            .unwrap_or_else(|error| error.into_inner());
        admission.closed = true;
        admission.owner_dropped = true;
        if admission.active == 0 {
            retire_session(&self.service, &self.session);
        }
    }
}

fn retire_session(service: &InventoryService, session: &Arc<Session>) {
    session.closed.store(true, Ordering::Release);
    let mut sessions = service
        .sessions
        .lock()
        .unwrap_or_else(|error| error.into_inner());
    if sessions
        .get(&session.uuid)
        .is_some_and(|current| Arc::ptr_eq(current, session))
    {
        sessions.remove(&session.uuid);
    }
}

fn ensure_open(session: &Session) -> Result<(), InventoryServiceError> {
    if session.closed.load(Ordering::Acquire) {
        Err(InventoryServiceError::Unavailable("session is closed"))
    } else if let Some(error) = session
        .activity
        .admission
        .lock()
        .unwrap_or_else(|error| error.into_inner())
        .failure
        .clone()
    {
        Err(crate::managed_tasks::CleanupError(error).into())
    } else {
        Ok(())
    }
}
fn stripe(uuid: Uuid) -> usize {
    let value = uuid.as_u128();
    ((value ^ (value >> 64)) as usize) % 64
}

fn record_packets(
    id: i32,
    record: &PlayerRecord,
    catalog: &ItemCatalog,
    crafting: &CraftingData,
) -> Result<(PacketBatch, Equipment), InventoryServiceError> {
    let inventory = &record.inventory;
    let contents = record
        .menu
        .as_ref()
        .map(|menu| {
            let mut slots = inventory.menu_contents(
                match menu.layout() {
                    zerqon_inventory::MenuLayout::Crafting => &record.table,
                    zerqon_inventory::MenuLayout::Anvil => &record.table[..2],
                    zerqon_inventory::MenuLayout::Stonecutter => &record.table[..1],
                    zerqon_inventory::MenuLayout::Workstation(kind) => {
                        &record.table[..kind.inputs()]
                    }
                    _ => &menu.contents,
                },
                menu.layout(),
                catalog,
                &crafting.table_recipes,
            )?;
            if let Some(offer) = &menu.offer {
                slots[2] = Some(offer.client_preview(catalog)?);
            }
            if let crate::menus::MenuKind::Workstation { kind, selected, .. } = menu.kind
                && kind.has_result()
            {
                let laid = &record.table[..kind.inputs()];
                slots[kind.inputs()] = match &menu.market {
                    Some(market) => market.result(catalog, laid)?,
                    None => crafting
                        .workstations
                        .preview(catalog, kind, laid, selected)?,
                };
            }
            if let crate::menus::MenuKind::Stonecutter { selected, .. } = menu.kind {
                slots[1] = crafting
                    .stonecutting
                    .output(&record.table[0], selected)
                    .cloned();
            }
            Ok::<_, zerqon_inventory::InventoryError>(slots)
        })
        .transpose()?;
    let mut content = vec![18];
    content.extend(encode_content_body(
        record.menu.as_ref().map_or(0, |menu| menu.id),
        inventory.state_id(),
        contents.as_deref().unwrap_or(inventory.slots()),
        inventory.cursor(),
        catalog,
    )?);
    let mut held = vec![107];
    held.extend(encode_held_slot_body(inventory.selected())?);
    let equipment = equipment(id, record, catalog)?;
    if content.len() + held.len() + equipment.packet.len() > MAX_INVENTORY_SYNC_BYTES {
        return Err(InventoryServiceError::Limit(
            "combined inventory snapshot exceeds 256 KiB",
        ));
    }
    let mut batch = vec![content.into(), held.into()];
    if let Some(menu) = &record.menu
        && let crate::menus::MenuKind::Workstation {
            kind,
            selected,
            power,
            ..
        } = menu.kind
    {
        let property = match kind {
            zerqon_inventory::Workstation::Enchanting => {
                let offers =
                    catalog.enchanting_offers(&record.table[0], power, record.enchantment_seed)?;
                batch.push(
                    crate::menus::property_packet(menu.id, 3, record.enchantment_seed as i16)
                        .into(),
                );
                for (i, offer) in offers.iter().enumerate() {
                    let (cost, clue, level) = offer.as_ref().map_or((0, -1, -1), |entry| {
                        (
                            i16::from(entry.cost),
                            entry.clue_id,
                            i16::from(entry.clue_level),
                        )
                    });
                    for (offset, value) in [(0, cost), (4, clue), (7, level)] {
                        batch.push(
                            crate::menus::property_packet(menu.id, offset + i as i16, value).into(),
                        );
                    }
                }
                None
            }
            zerqon_inventory::Workstation::Loom => Some(selected.map_or(-1, |index| index as i16)),
            zerqon_inventory::Workstation::Smithing => Some(i16::from(
                record.table[..3].iter().all(Option::is_some)
                    && contents.as_ref().is_some_and(|slots| slots[3].is_none()),
            )),
            zerqon_inventory::Workstation::Grindstone => None,
            zerqon_inventory::Workstation::Merchant => {
                if let Some(market) = &menu.market {
                    let mut packet = vec![53];
                    market.encode(menu.id, catalog, &mut packet)?;
                    batch.push(packet.into());
                }
                None
            }
            zerqon_inventory::Workstation::Beacon => {
                for (index, effect) in (1..).zip(menu.powers) {
                    let value = effect.map_or(0, |id| i16::from(id) + 1);
                    batch.push(crate::menus::property_packet(menu.id, index, value).into());
                }
                Some(i16::from(power))
            }
        };
        if let Some(value) = property {
            batch.push(crate::menus::property_packet(menu.id, 0, value).into());
        }
    }
    if let Some(menu) = &record.menu
        && let crate::menus::MenuKind::Stonecutter { selected, .. } = menu.kind
    {
        batch.push(
            crate::menus::property_packet(menu.id, 0, selected.map_or(-1, |id| id as i16)).into(),
        );
    }
    if let Some(menu) = &record.menu
        && menu.layout() == zerqon_inventory::MenuLayout::Anvil
    {
        let display = menu.offer.as_ref().map_or(0, |offer| offer.display_cost());
        batch.push(crate::menus::property_packet(menu.id, 0, display).into());
        if let Some(offer) = &menu.offer
            && offer.cost >= 40
            && record.game_mode != GameMode::Creative
        {
            let levels = crate::menus::experience_level(record.experience);
            let mut message = crate::packets::system_chat(&format!(
                "Anvil cost: {} levels (you have {levels})",
                offer.cost
            ));
            if let Some(overlay) = message.last_mut() {
                *overlay = 1;
            }
            batch.push(message.into());
        }
    }
    if let Some(menu) = &record.menu
        && let zerqon_inventory::MenuLayout::Crafter(closed) = menu.layout()
    {
        for slot in 0..9 {
            let value = i16::from(closed & 1 << slot != 0);
            batch.push(crate::menus::property_packet(menu.id, slot, value).into());
        }
        let powered = i16::from(menu.powered);
        batch.push(crate::menus::property_packet(menu.id, 9, powered).into());
    }
    if let Some(menu) = &record.menu
        && let Some(progress) = &menu.cooking
    {
        let values = if menu.layout() == zerqon_inventory::MenuLayout::Brewing {
            let remaining = if progress.recipe.is_some() {
                progress.total.saturating_sub(progress.elapsed)
            } else {
                0
            };
            [
                remaining,
                progress.fuel_left,
                progress.total,
                progress.fuel_total,
            ]
        } else {
            [
                progress.fuel_left,
                progress.fuel_total,
                progress.elapsed,
                progress.total,
            ]
        };
        for (index, value) in values.into_iter().enumerate() {
            batch.push(crate::menus::property_packet(menu.id, index as i16, value as i16).into());
        }
    }
    batch.push(crate::menus::experience_packet(record.experience).into());
    batch.push(equipment.packet.clone());
    if batch.iter().map(Bytes::len).sum::<usize>() > MAX_INVENTORY_SYNC_BYTES {
        return Err(InventoryServiceError::Limit(
            "combined inventory snapshot exceeds 256 KiB",
        ));
    }
    Ok((batch.into(), equipment))
}

/// Enchantments that change an attribute: the name, where they count, the
/// attribute and the amount of a level.
type Enchanted = (&'static str, &'static str, u8, Operation, fn(f64) -> f64);
const ENCHANTED: [Enchanted; 8] = {
    use Operation::{AddMultipliedBase, AddMultipliedTotal, AddValue};
    [
        (
            "efficiency",
            "mainhand",
            a::MINING_EFFICIENCY,
            AddValue,
            |level| level * level + 1.0,
        ),
        (
            "sweeping_edge",
            "mainhand",
            a::SWEEPING,
            AddValue,
            |level| level / (level + 1.0),
        ),
        (
            "depth_strider",
            "feet",
            a::WATER_MOVEMENT,
            AddValue,
            |level| level / 3.0,
        ),
        (
            "swift_sneak",
            "legs",
            a::SNEAKING_SPEED,
            AddValue,
            |level| 0.15 * level,
        ),
        ("respiration", "head", a::OXYGEN_BONUS, AddValue, |level| {
            level
        }),
        (
            "aqua_affinity",
            "head",
            a::SUBMERGED_MINING,
            AddMultipliedTotal,
            |level| 4.0 * level,
        ),
        (
            "blast_protection",
            "armor",
            a::BLAST_RESISTANCE,
            AddValue,
            |level| 0.15 * level,
        ),
        (
            "fire_protection",
            "armor",
            a::BURNING_TIME,
            AddMultipliedBase,
            |level| -0.15 * level,
        ),
    ]
};

fn equipment(
    id: i32,
    record: &PlayerRecord,
    catalog: &ItemCatalog,
) -> Result<Equipment, InventoryServiceError> {
    let inventory = &record.inventory;
    let mut packet = vec![104];
    zerqon_protocol::codec::put_varint(id, &mut packet);
    packet.push(0x80);
    encode_server_stack(inventory.selected_stack(), catalog, &mut packet)?;
    packet.push(0x81);
    encode_server_stack(&inventory.slots()[45], catalog, &mut packet)?;
    for (slot, index) in [(2_u8, 8_usize), (3, 7), (4, 6), (5, 5)] {
        packet.push(if slot == 5 { slot } else { slot | 0x80 });
        encode_server_stack(&inventory.slots()[index], catalog, &mut packet)?;
    }
    let mut armor = crate::players::ArmorStats::default();
    if let Some(chest) = &inventory.slots()[6]
        && catalog.item(chest.item())?.key == "minecraft:elytra"
    {
        let damage = catalog
            .effective_component(chest, "minecraft:damage")?
            .and_then(|v| v.as_u64())
            .unwrap_or(0);
        let maximum = catalog
            .effective_component(chest, "minecraft:max_damage")?
            .and_then(|v| v.as_u64())
            .unwrap_or(432);
        armor.elytra = damage.saturating_add(1) < maximum;
    }
    let enchantments = catalog.component_id("minecraft:enchantments");
    let level = |stack: &ItemStack, name: &str| {
        if let Some(zerqon_inventory::ComponentValue::Enchantments(values)) =
            enchantments.and_then(|id| stack.patch().added().get(&id))
        {
            values.get(name).copied().unwrap_or_default()
        } else {
            0
        }
    };
    for (hand, slot) in [36 + inventory.selected(), 45].into_iter().enumerate() {
        if let Some(stack) = &inventory.slots()[usize::from(slot)] {
            let key = &catalog.item(stack.item())?.key;
            if key == "minecraft:shield" {
                armor.shield_slots[hand] = Some(slot);
            }
            if hand == 0 {
                armor.axe = key.ends_with("_axe");
                armor.sword = key.ends_with("_sword");
                armor.sharpness = level(stack, "minecraft:sharpness");
                armor.smite = level(stack, "minecraft:smite");
                armor.bane = level(stack, "minecraft:bane_of_arthropods");
                armor.looting = level(stack, "minecraft:looting");
                armor.fire_aspect = level(stack, "minecraft:fire_aspect");
                armor.knockback = level(stack, "minecraft:knockback").min(10);
            }
        }
    }
    for index in 5..=8 {
        if let Some(stack) = &inventory.slots()[index]
            && let Some(piece) = catalog.armor(stack.item())
            && piece.slot.index() == index
        {
            armor.protection = armor
                .protection
                .saturating_add(level(stack, "minecraft:protection"));
            armor.fire_protection = armor
                .fire_protection
                .saturating_add(level(stack, "minecraft:fire_protection").saturating_mul(2));
            armor.blast_protection = armor
                .blast_protection
                .saturating_add(level(stack, "minecraft:blast_protection").saturating_mul(2));
            armor.projectile_protection = armor
                .projectile_protection
                .saturating_add(level(stack, "minecraft:projectile_protection").saturating_mul(2));
            if index == 8 {
                armor.feather_falling = level(stack, "minecraft:feather_falling").saturating_mul(3);
            }
            armor.worn |= piece.wears && catalog.item(stack.item())?.max_damage.is_some();
            armor.freeze_immune |= matches!(
                catalog.item(stack.item())?.key.as_str(),
                "minecraft:leather_boots"
                    | "minecraft:leather_leggings"
                    | "minecraft:leather_chestplate"
                    | "minecraft:leather_helmet"
            );
        }
    }
    let creative = record.game_mode == GameMode::Creative;
    let mut attributes = Sheet::new(&record.attributes, creative);
    for (slot, index) in [
        ("mainhand", 36 + usize::from(inventory.selected())),
        ("offhand", 45),
        ("feet", 8),
        ("legs", 7),
        ("chest", 6),
        ("head", 5),
    ] {
        let Some(stack) = &inventory.slots()[index] else {
            continue;
        };
        // Armor in the hands changes nothing.
        let fits = catalog
            .armor(stack.item())
            .is_none_or(|piece| piece.slot.index() == index);
        for item in catalog.attribute_modifiers(stack) {
            if fits
                && item.applies(slot)
                && let Some(attribute) = zerqon_inventory::attribute_id(&item.attribute)
            {
                attributes.add(attribute, item.modifier());
            }
        }
        for (name, place, attribute, operation, amount) in ENCHANTED {
            let level = f64::from(level(stack, &format!("minecraft:{name}")));
            if level > 0.0 && (place == slot || place == "armor" && index < 9) {
                let id = format!("minecraft:enchantment.{name}/{slot}");
                attributes.add(attribute, Modifier::new(id, amount(level), operation));
            }
        }
    }
    let mut food_mask = 0;
    for stack in [inventory.selected_stack(), &inventory.slots()[45]]
        .into_iter()
        .flatten()
    {
        let item = &catalog.item(stack.item())?.key;
        for (index, kind) in zerqon_entities::MobKind::EATERS.iter().enumerate() {
            if kind.eats(item) {
                food_mask |= 1u64 << index;
            }
        }
    }
    Ok(Equipment {
        packet: packet.into(),
        armor,
        attributes,
        food_mask,
    })
}

fn grant(
    inventory: &mut PlayerInventory,
    catalog: &ItemCatalog,
    item: ItemId,
    count: u32,
) -> Result<(), InventoryServiceError> {
    let seed = ItemStack::new(item, 1, ValidatedPatch::default())?;
    grant_stack(inventory, catalog, seed, count)
}

fn grant_stack(
    inventory: &mut PlayerInventory,
    catalog: &ItemCatalog,
    seed: ItemStack,
    count: u32,
) -> Result<(), InventoryServiceError> {
    match grant_part(inventory, catalog, seed, count)? {
        0 => Ok(()),
        _ => Err(InventoryServiceError::Limit(
            "inventory is full; no items were given",
        )),
    }
}

/// Gives what fits and tells how many items are left.
fn grant_part(
    inventory: &mut PlayerInventory,
    catalog: &ItemCatalog,
    seed: ItemStack,
    count: u32,
) -> Result<u32, InventoryServiceError> {
    catalog.validate_stack(&seed)?;
    let maximum = catalog.effective_max_stack(&seed)?;
    let mut remaining = count;
    let selected = 36 + usize::from(inventory.selected());
    let merge_order = std::iter::once(selected)
        .chain(std::iter::once(45))
        .chain((36..45).filter(|index| *index != selected))
        .chain(9..36);
    for index in merge_order {
        let Some(stack) = inventory.slots()[index].clone() else {
            continue;
        };
        if !catalog.same_kind(&stack, &seed)? {
            continue;
        }
        let amount = remaining.min(u32::from(maximum.saturating_sub(stack.count()))) as u8;
        if amount != 0 {
            inventory.creative_set(
                catalog,
                &CreativeSlotRequest {
                    slot: index as i16,
                    stack: Some(stack.with_count(stack.count() + amount)?),
                },
                InventoryPolicy {
                    creative: true,
                    can_interact: true,
                    allow_drops: false,
                },
            )?;
            remaining -= u32::from(amount);
        }
        if remaining == 0 {
            return Ok(0);
        }
    }
    for index in (36..45).chain(9..36) {
        if inventory.slots()[index].is_none() {
            let amount = remaining.min(u32::from(maximum)) as u8;
            inventory.creative_set(
                catalog,
                &CreativeSlotRequest {
                    slot: index as i16,
                    stack: Some(seed.with_count(amount)?),
                },
                InventoryPolicy {
                    creative: true,
                    can_interact: true,
                    allow_drops: false,
                },
            )?;
            remaining -= u32::from(amount);
            if remaining == 0 {
                return Ok(0);
            }
        }
    }
    Ok(remaining)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::players::{EntityIds, Identity};
    use std::collections::{BTreeMap, BTreeSet};
    use tokio::sync::{mpsc, watch};
    use zerqon_inventory::{
        ComponentDef, ComponentId, ComponentValue, CreativeSlotRequest, ItemDef, ItemId, ItemStack,
        PlayerInventory, ValidatedPatch, encode_creative_slot_body,
    };

    fn test_service(
        directory: std::path::PathBuf,
        catalog: Arc<ItemCatalog>,
        players: Arc<Players>,
        capacity: usize,
        gameplay: Arc<RwLock<()>>,
        lifecycle: Lifecycle,
        crafting: Arc<CraftingData>,
    ) -> Result<Arc<InventoryService>, InventoryServiceError> {
        let world = Arc::new(
            zerqon_world::WorldStore::open(directory.join("world"))
                .map_err(PlayerStorageError::from)?,
        );
        let store = Arc::new(PlayerStorage::new(world, catalog, GameMode::Creative)?);
        InventoryService::new(store, players, capacity, gameplay, lifecycle, crafting)
    }

    fn durable_inventory(service: &InventoryService, uuid: Uuid) -> PlayerInventory {
        service.store.load(uuid).unwrap().record.inventory
    }

    fn save_fixture(service: &InventoryService, session: &Session, state: &mut SessionInventory) {
        state.0.revision = service
            .store
            .save(session.uuid, state.0.revision, &state.0.record)
            .unwrap();
    }

    impl InventoryHandle {
        async fn apply_packet(
            &self,
            id: i32,
            body: &[u8],
            policy: InventoryPolicy,
        ) -> Result<PacketBatch, InventoryServiceError> {
            self.apply_owned_packet(id, body.to_vec(), 0, policy).await
        }
    }

    fn test_crafting_data() -> Arc<CraftingData> {
        Arc::new(CraftingData {
            book: Default::default(),
            recipes: zerqon_inventory::CraftingRecipes::default(),
            table_recipes: zerqon_inventory::CraftingRecipes::default(),
            remainders: zerqon_inventory::CraftingRemainders::default(),
            cooking: zerqon_inventory::CookingBook::default(),
            stonecutting: zerqon_inventory::StonecuttingBook::default(),
            workstations: zerqon_inventory::WorkstationBook::default(),
        })
    }

    fn catalog() -> Arc<ItemCatalog> {
        Arc::new(
            ItemCatalog::from_definitions(
                vec![
                    ItemDef {
                        id: ItemId(0),
                        key: "minecraft:air".into(),
                        max_stack: 64,
                        max_damage: None,
                    },
                    ItemDef {
                        id: ItemId(1),
                        key: "minecraft:stone".into(),
                        max_stack: 64,
                        max_damage: None,
                    },
                ],
                vec![
                    ComponentDef {
                        id: ComponentId(6),
                        key: "minecraft:custom_name".into(),
                    },
                    ComponentDef {
                        id: ComponentId(9),
                        key: "minecraft:item_name".into(),
                    },
                ],
            )
            .unwrap(),
        )
    }
    fn reserve(
        players: &Arc<Players>,
        uuid: Uuid,
    ) -> (crate::players::PlayerHandle, mpsc::Receiver<PacketBatch>) {
        let (sender, receiver) = mpsc::channel(32);
        let (disconnect, _) = watch::channel(false);
        (
            players
                .reserve(
                    Identity {
                        uuid,
                        name: format!("Tester{}", uuid.as_u128()),
                        properties: Vec::new(),
                    },
                    sender,
                    disconnect,
                )
                .unwrap(),
            receiver,
        )
    }
    fn policy() -> InventoryPolicy {
        InventoryPolicy {
            creative: true,
            can_interact: true,
            allow_drops: false,
        }
    }

    struct WorkFixture {
        world: Arc<zerqon_world::WorldStore>,
        service: Arc<InventoryService>,
        handle: Arc<InventoryHandle>,
        _player: crate::players::PlayerHandle,
        _outbound: mpsc::Receiver<PacketBatch>,
        _directory: tempfile::TempDir,
    }

    impl WorkFixture {
        async fn new() -> Self {
            Self::with_mode(GameMode::Creative).await
        }

        async fn with_mode(mode: GameMode) -> Self {
            let directory = tempfile::tempdir().unwrap();
            let players = Players::new(2, 64.0, 159, Arc::new(EntityIds::default()));
            let (player, outbound) = reserve(&players, Uuid::from_u128(31));
            let world =
                Arc::new(zerqon_world::WorldStore::open(directory.path().join("world")).unwrap());
            let store = Arc::new(PlayerStorage::new(Arc::clone(&world), catalog(), mode).unwrap());
            let service = InventoryService::new(
                store,
                players,
                2,
                Arc::new(RwLock::new(())),
                Lifecycle::new(),
                test_crafting_data(),
            )
            .unwrap();
            let handle = Arc::new(
                service
                    .open(Uuid::from_u128(31), player.id())
                    .await
                    .unwrap(),
            );
            Self {
                _directory: directory,
                world,
                service,
                handle,
                _player: player,
                _outbound: outbound,
            }
        }
    }

    #[tokio::test]
    async fn checkpoints_coalesce_same_stripe_and_keep_sessions_after_caller_abort() {
        let f = WorkFixture::new().await;
        f._player.activate().unwrap();
        let uuid = Uuid::from_u128(95);
        assert_eq!(stripe(uuid), stripe(f.handle.session.uuid));
        let (second, _receiver) = reserve(&f.service.players, uuid);
        let handle = f.service.open(uuid, second.id()).await.unwrap();
        second.activate().unwrap();
        let (tx, rx) = std::sync::mpsc::channel();
        let (started, waiting) = tokio::sync::oneshot::channel();
        let stripes = f.service.stripes.clone();
        let holder = std::thread::spawn(move || {
            let _held = stripes[stripe(uuid)].lock().unwrap();
            started.send(()).unwrap();
            rx.recv_timeout(Duration::from_secs(8)).unwrap();
        });
        waiting.await.unwrap();
        let service = f.service.clone();
        let worker = tokio::spawn(async move { service.checkpoint_all().await });
        tokio::time::timeout(Duration::from_secs(3), async {
            while f.service.inflight.available_permits() != 0 {
                tokio::task::yield_now().await
            }
        })
        .await
        .unwrap();
        worker.abort();
        assert!(worker.await.unwrap_err().is_cancelled());
        assert_eq!(
            f.handle.session.activity.admission.lock().unwrap().active,
            1
        );
        assert_eq!(handle.session.activity.admission.lock().unwrap().active, 1);
        tx.send(()).unwrap();
        holder.join().unwrap();
        let permits =
            tokio::time::timeout(Duration::from_secs(4), f.service.inflight.acquire_many(2))
                .await
                .unwrap()
                .unwrap();
        let a = f.service.store.load(f.handle.session.uuid).unwrap();
        let b = f.service.store.load(uuid).unwrap();
        assert_eq!(a.revision, b.revision);
        assert!(a.record.location.is_some() && b.record.location.is_some());
        assert_eq!(f.handle.saved_location().unwrap(), a.record.location);
        assert_eq!(handle.saved_location().unwrap(), b.record.location);
        drop(permits);
        f.handle.close_and_drain().await.unwrap();
        handle.close_and_drain().await.unwrap();
    }

    #[tokio::test]
    async fn checkpoints_cover_each_tick_bucket_without_delaying_save_all() {
        let f = WorkFixture::new().await;
        f._player.activate().unwrap();
        let uuid = f.handle.session.uuid;
        let id = f.handle.session.id;
        let slot = (id as u64) % CHECKPOINT_PERIOD;
        let read = || f.service.store.load(uuid).unwrap().record.location;
        f.service.checkpoint_tick(slot + 1).await.unwrap();
        assert_eq!(read(), None);
        f.service
            .checkpoint_tick(slot + CHECKPOINT_PERIOD)
            .await
            .unwrap();
        assert_eq!(
            read(),
            Some(f.service.players.saved_location(uuid, id).unwrap())
        );
        f._player
            .move_to(crate::players::Position {
                xyz: [500., 78., 0.],
                ..Default::default()
            })
            .unwrap();
        f.service.checkpoint_all().await.unwrap();
        assert_eq!(read().unwrap().xyz, [500., 78., 0.]);
        f._player
            .move_to(crate::players::Position {
                xyz: [501., 78., 0.],
                ..Default::default()
            })
            .unwrap();
        f.handle.checkpoint().await.unwrap();
        f.handle.close_and_drain().await.unwrap();
        assert_eq!(read().unwrap().xyz, [501., 78., 0.]);
    }

    #[tokio::test]
    async fn checkpoints_report_storage_errors_and_finish_remaining_sessions() {
        let f = WorkFixture::new().await;
        f._player.activate().unwrap();
        let uuid = Uuid::from_u128(32);
        let (second, _receiver) = reserve(&f.service.players, uuid);
        let handle = f.service.open(uuid, second.id()).await.unwrap();
        second.activate().unwrap();
        let failed_uuid = f.handle.session.uuid;
        let original = f.service.store.load(failed_uuid).unwrap();
        let mut winner = original.record.clone();
        winner.experience = 99;
        f.service
            .store
            .save(failed_uuid, original.revision, &winner)
            .unwrap();
        let error = f.service.checkpoint_all().await.unwrap_err();
        assert!(crate::managed_tasks::is_cleanup_failure(&error));
        assert_eq!(
            f.service.store.load(failed_uuid).unwrap().record.experience,
            99
        );
        assert!(
            f.service
                .store
                .load(uuid)
                .unwrap()
                .record
                .location
                .is_some()
        );
        assert!(f.handle.close_and_drain().await.is_err());
        handle.close_and_drain().await.unwrap();
    }

    #[tokio::test]
    async fn checkpoints_ignore_a_reconnected_uuid_with_different_session_id() {
        let f = WorkFixture::new().await;
        let uuid = f.handle.session.uuid;
        drop(f._player);
        let (replacement, _receiver) = reserve(&f.service.players, uuid);
        replacement.activate().unwrap();
        f.service.checkpoint_all().await.unwrap();
        assert!(
            f.service
                .store
                .load(uuid)
                .unwrap()
                .record
                .location
                .is_none()
        );
    }

    #[tokio::test]
    async fn tick_views_read_only_published_main_hand_offhand_and_menu_while_writer_is_busy() {
        use zerqon_entities::MobKind;
        let directory = tempfile::tempdir().unwrap();
        let players = Players::new(1, 64.0, 159, Arc::new(EntityIds::default()));
        let catalog = Arc::new(
            ItemCatalog::from_definitions(
                ["minecraft:wheat", "minecraft:carrot"]
                    .into_iter()
                    .enumerate()
                    .map(|(i, name)| ItemDef {
                        id: ItemId(i as u32 + 1),
                        key: name.into(),
                        max_stack: 64,
                        max_damage: None,
                    })
                    .collect(),
                vec![],
            )
            .unwrap(),
        );
        let service = test_service(
            directory.path().to_owned(),
            catalog,
            players.clone(),
            1,
            Arc::new(RwLock::new(())),
            Lifecycle::new(),
            test_crafting_data(),
        )
        .unwrap();
        let uuid = Uuid::from_u128(100);
        let (player, _receiver) = reserve(&players, uuid);
        let handle = Arc::new(service.open(uuid, player.id()).await.unwrap());
        player.activate().unwrap();
        service.give(uuid, player.id(), "wheat", 1).await.unwrap();
        service
            .change(handle.session.clone(), |inv, catalog| {
                inv.set_slot(
                    catalog,
                    45,
                    Some(ItemStack::new(ItemId(2), 1, ValidatedPatch::default())?),
                )?;
                inv.0.record.menu = Some(crate::menus::OpenMenu {
                    id: 1,
                    kind: crate::menus::MenuKind::Crafting {
                        position: [0, 64, 0],
                    },
                    view: Default::default(),
                    contents: vec![],
                    cooking: None,
                    menu_type: 1,
                    title: "container.crafting".into(),
                    name: None,
                    rename: None,
                    offer: None,
                    offer_host: None,
                    closed: 0,
                    powered: false,
                    powers: [None; 2],
                    market: None,
                });
                Ok(())
            })
            .await
            .unwrap();
        let snapshots = players.snapshots().unwrap();
        let mut stale = snapshots.clone();
        stale[0].id += 1;
        assert!(service.food_targets(&stale).unwrap().is_empty());
        let (start_tx, start_rx) = tokio::sync::oneshot::channel();
        let (release_tx, release_rx) = std::sync::mpsc::channel();
        let sender = handle.clone();
        let task =
            tokio::spawn(async move { sender.test_blocked_change(start_tx, release_rx).await });
        start_rx.await.unwrap();
        let targets = || {
            service
                .food_targets(&snapshots)
                .unwrap()
                .into_iter()
                .map(|(kind, _)| kind)
                .collect::<Vec<_>>()
        };
        assert_eq!(
            targets(),
            vec![
                MobKind::Cow,
                MobKind::Mooshroom,
                MobKind::Sheep,
                MobKind::Goat,
                MobKind::Rabbit,
                MobKind::Pig,
            ]
        );
        assert_eq!(service.open_menus().unwrap(), vec![(uuid, player.id())]);
        release_tx.send(()).unwrap();
        task.await.unwrap().unwrap();
        assert_eq!(targets(), vec![MobKind::Rabbit, MobKind::Pig]);
        handle.close_and_drain().await.unwrap();
        assert!(targets().is_empty());
        assert!(service.open_menus().unwrap().is_empty());
        drop(handle);
        let restored = service.open(uuid, player.id()).await.unwrap();
        assert_eq!(targets(), vec![MobKind::Rabbit, MobKind::Pig]);
        restored.close_and_drain().await.unwrap();
    }

    #[tokio::test]
    async fn checkpoints_continue_after_an_ordinary_close() {
        let f = WorkFixture::new().await;
        f._player.activate().unwrap();
        let uuid = Uuid::from_u128(32);
        let (second, _receiver) = reserve(&f.service.players, uuid);
        let handle = f.service.open(uuid, second.id()).await.unwrap();
        second.activate().unwrap();
        f.handle.close_and_drain().await.unwrap();
        f.service.checkpoint_all().await.unwrap();
        let saved = f.service.store.load(uuid).unwrap().record.location;
        assert_eq!(
            saved,
            Some(f.service.players.saved_location(uuid, second.id()).unwrap())
        );
        handle.close_and_drain().await.unwrap();
    }

    #[tokio::test]
    async fn unchanged_checkpoints_do_not_consume_a_worker_permit() {
        let f = WorkFixture::new().await;
        f._player.activate().unwrap();
        f.service.checkpoint_all().await.unwrap();
        let permits = f.service.inflight.acquire_many(2).await.unwrap();
        tokio::time::timeout(Duration::from_millis(100), f.service.checkpoint_all())
            .await
            .expect("stationary session queued I/O")
            .unwrap();
        drop(permits);
    }

    #[tokio::test]
    #[ignore = "local comparison of a 50-record checkpoint with deferred sync"]
    async fn measure_fifty_dirty_checkpoints() {
        let directory = tempfile::tempdir().unwrap();
        let world =
            Arc::new(zerqon_world::WorldStore::open(directory.path().join("world")).unwrap());
        world.set_deferred_sync(true);
        let storage =
            Arc::new(PlayerStorage::new(world.clone(), catalog(), GameMode::Creative).unwrap());
        let ids = Arc::new(EntityIds::default());
        let players = Players::new(50, 64.0, 159, ids.clone());
        let service = InventoryService::new(
            storage,
            players.clone(),
            50,
            Arc::new(RwLock::new(())),
            Lifecycle::new(),
            test_crafting_data(),
        )
        .unwrap();
        let mut online = Vec::new();
        for i in 0..50 {
            ids.advance_past(i * 100).unwrap();
            let uuid = Uuid::from_u128((i + 1) as u128);
            let (player, rx) = reserve(&players, uuid);
            assert_eq!(player.id() % 100, 1);
            let handle = service.open(uuid, player.id()).await.unwrap();
            player.activate().unwrap();
            online.push((player, handle, rx));
        }
        let mut measurements = [Vec::new(), Vec::new()];
        for round in 0..40 {
            let x = round as f64 + 0.5;
            for (p, _, _) in &online {
                p.move_to(crate::players::Position {
                    xyz: [x, 64., 0.5],
                    ..Default::default()
                })
                .unwrap();
            }
            let started = Instant::now();
            if round % 2 == 0 {
                for (_, h, _) in &online {
                    if service.checkpoint_needed(&h.session).unwrap() {
                        service.checkpoint_active(h.session.clone()).await.unwrap();
                    }
                }
            } else {
                service.checkpoint_tick(1).await.unwrap();
            }
            measurements[round as usize % 2].push(started.elapsed());
            world.sync().unwrap();
            let revisions: std::collections::BTreeSet<_> = online
                .iter()
                .map(|(_, h, _)| {
                    let saved = service.store.load(h.session.uuid).unwrap();
                    assert_eq!(saved.record.location.unwrap().xyz[0], x);
                    saved.revision
                })
                .collect();
            assert_eq!(revisions.len(), if round % 2 == 0 { 50 } else { 8 });
        }
        for (mode, mut times) in ["individual", "grouped"].into_iter().zip(measurements) {
            times.sort();
            eprintln!(
                "50 dirty records, 20 rounds, deferred, {mode}: p50={:?} p95={:?} max={:?}",
                times[9], times[18], times[19]
            );
        }
        assert!(service.lifecycle.pending().is_empty());
    }

    #[tokio::test]
    #[ignore = "local 1000-session storage and inventory scan measurement"]
    async fn measure_inventory_maintenance() {
        let directory = tempfile::tempdir().unwrap();
        let players = Players::new(1000, 64.0, 159, Arc::new(EntityIds::default()));
        let world =
            Arc::new(zerqon_world::WorldStore::open(directory.path().join("world")).unwrap());
        let storage =
            Arc::new(PlayerStorage::new(world.clone(), catalog(), GameMode::Creative).unwrap());
        let service = InventoryService::new(
            storage,
            players.clone(),
            1000,
            Arc::new(RwLock::new(())),
            Lifecycle::new(),
            test_crafting_data(),
        )
        .unwrap();
        let mut online = Vec::new();
        for n in 1..=1000 {
            let uuid = Uuid::from_u128(n);
            let (player, receiver) = reserve(&players, uuid);
            let handle = service.open(uuid, player.id()).await.unwrap();
            player.activate().unwrap();
            online.push((player, handle, receiver));
        }
        let snapshots = players.snapshots().unwrap();
        let started = Instant::now();
        service.checkpoint_all().await.unwrap();
        let dirty = started.elapsed();
        let mut idle = Vec::new();
        for _ in 0..7 {
            let started = Instant::now();
            service.checkpoint_all().await.unwrap();
            idle.push(started.elapsed());
        }
        idle.sort();
        let started = Instant::now();
        for _ in 0..100 {
            assert!(service.food_targets(&snapshots).unwrap().is_empty());
        }
        let food = started.elapsed();
        let started = Instant::now();
        for _ in 0..100 {
            assert!(service.open_menus().unwrap().is_empty());
        }
        let menus = started.elapsed();
        eprintln!(
            "1000 sessions: first checkpoint {dirty:?}, idle median {:?}, 100 food scans {food:?}, 100 menu scans {menus:?}",
            idle[3]
        );
        for deferred in [false, true] {
            world.set_deferred_sync(deferred);
            let (stop, ended) = std::sync::mpsc::channel::<()>();
            let sync = deferred.then(|| {
                let store = world.clone();
                std::thread::spawn(move || {
                    while matches!(
                        ended.recv_timeout(Duration::from_millis(50)),
                        Err(std::sync::mpsc::RecvTimeoutError::Timeout)
                    ) {
                        store.sync().unwrap();
                    }
                    store.sync().unwrap();
                })
            });
            for (player, _, _) in &online {
                player
                    .move_to(crate::players::Position {
                        xyz: [if deferred { 2. } else { 1. }, 65., 1.],
                        ..Default::default()
                    })
                    .unwrap();
            }
            let mut ticks = Vec::new();
            for tick in 1..=CHECKPOINT_PERIOD {
                let started = Instant::now();
                service.checkpoint_tick(tick).await.unwrap();
                ticks.push(started.elapsed());
                if deferred {
                    tokio::time::sleep(Duration::from_millis(50).saturating_sub(started.elapsed()))
                        .await;
                }
            }
            drop(stop);
            if let Some(sync) = sync {
                sync.join().unwrap();
            }
            for (player, handle, _) in &online {
                let saved = service
                    .store
                    .load(handle.session.uuid)
                    .unwrap()
                    .record
                    .location;
                assert_eq!(
                    saved,
                    Some(
                        players
                            .saved_location(handle.session.uuid, player.id())
                            .unwrap()
                    )
                );
            }
            ticks.sort();
            eprintln!(
                "1000 dirty sessions in 100 ticks, deferred={deferred}: p50={:?} p95={:?} p99={:?} max={:?}",
                ticks[49], ticks[94], ticks[98], ticks[99]
            );
        }
        assert_eq!(online.len(), 1000);
        assert!(service.lifecycle.pending().is_empty());
    }

    fn mixed_key(fixture: &WorkFixture) -> SessionKey {
        SessionKey {
            uuid: fixture.handle.session.uuid,
            session_id: fixture.handle.session.id,
        }
    }

    #[tokio::test]
    async fn mixed_admission_requires_exact_session_and_its_own_service_quota() {
        let fixture = WorkFixture::new().await;
        let foreign = WorkFixture::new().await;
        let key = mixed_key(&fixture);
        for wrong in [
            SessionKey {
                uuid: Uuid::from_u128(999),
                ..key
            },
            SessionKey {
                session_id: key.session_id + 1,
                ..key
            },
        ] {
            let permit = fixture.handle.reserve_mixed_io().await.unwrap();
            assert!(fixture.handle.admit_mixed(wrong, permit).is_err());
        }
        let permit = foreign.handle.reserve_mixed_io().await.unwrap();
        assert!(fixture.handle.admit_mixed(key, permit).is_err());
        assert_eq!(fixture.service.inflight.available_permits(), 2);
        assert_eq!(foreign.service.inflight.available_permits(), 2);
        assert_eq!(
            fixture
                .handle
                .session
                .activity
                .admission
                .lock()
                .unwrap()
                .active,
            0
        );
        assert!(fixture.service.lifecycle.pending().is_empty());
        fixture.handle.full_sync().await.unwrap();
    }

    #[tokio::test]
    async fn mixed_rejection_releases_admission_without_poisoning() {
        let fixture = WorkFixture::new().await;
        let permit = fixture.handle.reserve_mixed_io().await.unwrap();
        let lease = fixture
            .handle
            .admit_mixed(mixed_key(&fixture), permit)
            .unwrap();
        assert_eq!(fixture.service.inflight.available_permits(), 1);
        assert_eq!(
            fixture
                .handle
                .session
                .activity
                .admission
                .lock()
                .unwrap()
                .active,
            1
        );
        lease.reject_unsubmitted();
        assert_eq!(fixture.service.inflight.available_permits(), 2);
        assert!(fixture.service.lifecycle.pending().is_empty());
        fixture.handle.close_and_drain().await.unwrap();
    }

    #[tokio::test]
    async fn mixed_admission_rejects_stale_session_object_even_when_key_is_reused() {
        let fixture = WorkFixture::new().await;
        let key = mixed_key(&fixture);
        fixture.service.sessions.lock().unwrap().remove(&key.uuid);
        let replacement = fixture
            .service
            .open(key.uuid, key.session_id)
            .await
            .unwrap();
        let permit = fixture.handle.reserve_mixed_io().await.unwrap();
        assert!(fixture.handle.admit_mixed(key, permit).is_err());
        assert_eq!(fixture.service.inflight.available_permits(), 2);
        assert!(fixture.service.lifecycle.pending().is_empty());
        drop(fixture.handle);
        assert!(Arc::ptr_eq(
            fixture
                .service
                .sessions
                .lock()
                .unwrap()
                .get(&key.uuid)
                .unwrap(),
            &replacement.session,
        ));
        replacement.close_and_drain().await.unwrap();
    }

    #[tokio::test]
    async fn mixed_abandoned_admission_latches_failure_and_skips_close_save() {
        let fixture = WorkFixture::new().await;
        let before = fixture
            .service
            .store
            .load(fixture.handle.session.uuid)
            .unwrap()
            .revision;
        let permit = fixture.handle.reserve_mixed_io().await.unwrap();
        let lease = fixture
            .handle
            .admit_mixed(mixed_key(&fixture), permit)
            .unwrap();
        drop(lease);
        let error = fixture.handle.close_and_drain().await.unwrap_err();
        assert!(crate::managed_tasks::is_cleanup_failure(&error));
        assert_eq!(
            fixture
                .service
                .store
                .load(fixture.handle.session.uuid)
                .unwrap()
                .revision,
            before
        );
        assert_eq!(fixture.service.inflight.available_permits(), 2);
        assert!(fixture.service.lifecycle.pending().is_empty());
        assert!(
            fixture
                .service
                .lifecycle
                .drain(tokio::time::Instant::now() + Duration::from_secs(1))
                .await
                .is_err()
        );
    }

    #[tokio::test]
    async fn mixed_snapshot_rejects_stale_mode_held_content_and_revision() {
        for mismatch in 0..3 {
            let fixture = WorkFixture::new().await;
            {
                let mut lock = fixture.handle.session.inventory.lock().unwrap();
                let current = lock.as_mut().unwrap();
                match mismatch {
                    0 => current.0.record.game_mode = GameMode::Survival,
                    1 => current
                        .set_slot(
                            &fixture.service.catalog,
                            36,
                            Some(ItemStack::new(ItemId(1), 1, ValidatedPatch::default()).unwrap()),
                        )
                        .unwrap(),
                    _ => current.0.revision += 1,
                }
            }
            let permit = fixture.handle.reserve_mixed_io().await.unwrap();
            let lease = fixture
                .handle
                .admit_mixed(mixed_key(&fixture), permit)
                .unwrap();
            assert!(lease.same_world(&fixture.world));
            let io = lease.lock_io().unwrap();
            let player = io.lock_player().unwrap();
            let snapshot = fixture
                .world
                .snapshot_domain(
                    &[],
                    &[zerqon_world::PlayerKey::new(fixture.handle.session.uuid)],
                    &[],
                )
                .unwrap();
            let error = player.check_snapshot(&snapshot.players[0]).unwrap_err();
            assert!(crate::managed_tasks::is_cleanup_failure(&error));
            drop(player);
            drop(io);
            lease.settle(Ok(()));
        }
    }

    #[tokio::test]
    async fn mixed_snapshot_ignores_preview_and_transient_state() {
        let fixture = WorkFixture::new().await;
        {
            let mut lock = fixture.handle.session.inventory.lock().unwrap();
            lock.as_mut()
                .unwrap()
                .set_slot(
                    &fixture.service.catalog,
                    0,
                    Some(ItemStack::new(ItemId(1), 7, ValidatedPatch::default()).unwrap()),
                )
                .unwrap();
        }
        let permit = fixture.handle.reserve_mixed_io().await.unwrap();
        let lease = fixture
            .handle
            .admit_mixed(mixed_key(&fixture), permit)
            .unwrap();
        let io = lease.lock_io().unwrap();
        let player = io.lock_player().unwrap();
        let snapshot = fixture
            .world
            .snapshot_domain(
                &[],
                &[zerqon_world::PlayerKey::new(fixture.handle.session.uuid)],
                &[],
            )
            .unwrap();
        player.check_snapshot(&snapshot.players[0]).unwrap();
        drop(player);
        drop(io);
        lease.settle(Ok(()));
    }

    #[tokio::test]
    async fn mixed_prepared_player_publishes_receipt_revision_and_preencoded_packets() {
        let mut fixture = WorkFixture::new().await;
        fixture._player.activate().unwrap();
        let before = fixture.handle.full_sync().await.unwrap();
        let gameplay = Arc::clone(&fixture.service.gameplay).write_owned().await;
        let permit = fixture.handle.reserve_mixed_io().await.unwrap();
        let lease = fixture
            .handle
            .admit_mixed(mixed_key(&fixture), permit)
            .unwrap();
        let io = lease.lock_io().unwrap();
        let mut player = io.lock_player().unwrap();
        let snapshot = fixture
            .world
            .snapshot_domain(
                &[],
                &[zerqon_world::PlayerKey::new(fixture.handle.session.uuid)],
                &[],
            )
            .unwrap();
        player.check_snapshot(&snapshot.players[0]).unwrap();
        let mut candidate = player.current().record.clone();
        candidate.game_mode = GameMode::Survival;
        candidate.previous_game_mode = Some(GameMode::Creative);
        candidate
            .inventory
            .set_slot(
                &fixture.service.catalog,
                36,
                Some(ItemStack::new(ItemId(1), 17, ValidatedPatch::default()).unwrap()),
            )
            .unwrap();
        let prepared = player.prepare_after(candidate).unwrap();
        assert_eq!(
            fixture
                .service
                .store
                .load(fixture.handle.session.uuid)
                .unwrap()
                .record
                .game_mode,
            GameMode::Creative
        );
        let receipt = fixture
            .world
            .commit_domain(
                Uuid::new_v4(),
                &snapshot,
                &[],
                std::slice::from_ref(prepared.write()),
                &[],
            )
            .unwrap();
        let publication = prepared.publish(receipt.revision);
        assert_eq!(player.current().revision, receipt.revision);
        assert_eq!(player.current().record.game_mode, GameMode::Survival);
        publication.enqueue().unwrap();
        assert!(!fixture.handle.allow_outbound(&before));
        let batch = fixture._outbound.try_recv().unwrap();
        assert!(fixture.handle.allow_outbound(&batch));
        drop(player);
        drop(io);
        drop(gameplay);
        lease.settle(Ok(()));
        let durable = fixture
            .service
            .store
            .load(fixture.handle.session.uuid)
            .unwrap();
        assert_eq!(durable.revision, receipt.revision);
        assert_eq!(
            durable
                .record
                .inventory
                .selected_stack()
                .as_ref()
                .unwrap()
                .count(),
            17
        );
    }

    #[tokio::test]
    async fn stored_survival_mode_cannot_be_overridden_by_caller_creative_policy() {
        let fixture = WorkFixture::with_mode(GameMode::Survival).await;
        let before = fixture
            .service
            .store
            .load(fixture.handle.session.uuid)
            .unwrap()
            .revision;
        let body = encode_creative_slot_body(
            &CreativeSlotRequest {
                slot: 36,
                stack: Some(ItemStack::new(ItemId(1), 4, ValidatedPatch::default()).unwrap()),
            },
            &fixture.service.catalog,
        )
        .unwrap();
        let result = fixture.handle.apply_packet(57, &body, policy()).await;
        assert!(
            matches!(
                result,
                Err(InventoryServiceError::Inventory(
                    zerqon_inventory::InventoryError::CreativeRequired
                ))
            ),
            "caller-supplied creative flag changed stored survival authority"
        );
        assert_eq!(
            fixture
                .service
                .store
                .load(fixture.handle.session.uuid)
                .unwrap()
                .revision,
            before
        );
        assert_eq!(fixture.handle.modes().unwrap(), (GameMode::Survival, None));
        fixture
            .service
            .give(
                fixture.handle.session.uuid,
                fixture.handle.session.id,
                "stone",
                2,
            )
            .await
            .unwrap();
        fixture
            .handle
            .apply_packet(54, &[0, 2], policy())
            .await
            .unwrap();
        assert_eq!(fixture.handle.modes().unwrap(), (GameMode::Survival, None));
        assert!(fixture.service.lifecycle.pending().is_empty());
    }

    #[tokio::test]
    async fn stored_creative_mode_and_previous_mode_survive_caller_policy_and_receipt_publication()
    {
        let fixture = WorkFixture::new().await;
        {
            let mut current = fixture.handle.session.inventory.lock().unwrap();
            let state = current.as_mut().unwrap();
            state.0.record.previous_game_mode = Some(GameMode::Survival);
            save_fixture(&fixture.service, &fixture.handle.session, state);
        }
        let before = fixture
            .service
            .store
            .load(fixture.handle.session.uuid)
            .unwrap()
            .revision;
        let body = encode_creative_slot_body(
            &CreativeSlotRequest {
                slot: 36,
                stack: Some(ItemStack::new(ItemId(1), 4, ValidatedPatch::default()).unwrap()),
            },
            &fixture.service.catalog,
        )
        .unwrap();
        fixture
            .handle
            .apply_packet(
                57,
                &body,
                InventoryPolicy {
                    creative: false,
                    ..policy()
                },
            )
            .await
            .unwrap();
        let durable = fixture
            .service
            .store
            .load(fixture.handle.session.uuid)
            .unwrap();
        assert!(durable.revision > before);
        assert_eq!(
            fixture
                .handle
                .session
                .inventory
                .lock()
                .unwrap()
                .as_ref()
                .unwrap()
                .0
                .revision,
            durable.revision
        );
        assert_eq!(
            fixture.handle.modes().unwrap(),
            (GameMode::Creative, Some(GameMode::Survival))
        );
        assert_eq!(durable.record.game_mode, GameMode::Creative);
        assert_eq!(durable.record.previous_game_mode, Some(GameMode::Survival));
        assert_eq!(
            durable.record.inventory.slots()[36]
                .as_ref()
                .unwrap()
                .count(),
            4
        );
    }

    #[tokio::test]
    async fn mode_only_candidates_preserve_record_revision_coherence() {
        let fixture = WorkFixture::new().await;
        let uuid = fixture.handle.session.uuid;
        let initial = fixture.service.store.load(uuid).unwrap().revision;
        fixture
            .service
            .change(Arc::clone(&fixture.handle.session), |state, _| {
                state.0.record.game_mode = GameMode::Survival;
                state.0.record.previous_game_mode = Some(GameMode::Creative);
                Ok(())
            })
            .await
            .unwrap();
        let first = fixture.service.store.load(uuid).unwrap();
        assert!(first.revision > initial);
        assert_eq!(
            fixture.handle.modes().unwrap(),
            (GameMode::Survival, Some(GameMode::Creative))
        );
        assert_eq!(
            fixture
                .handle
                .session
                .inventory
                .lock()
                .unwrap()
                .as_ref()
                .unwrap()
                .0
                .revision,
            first.revision
        );
        fixture
            .service
            .change(Arc::clone(&fixture.handle.session), |state, _| {
                state.0.record.previous_game_mode = None;
                Ok(())
            })
            .await
            .unwrap();
        let second = fixture.service.store.load(uuid).unwrap();
        assert!(second.revision > first.revision);
        assert_eq!(second.record.game_mode, GameMode::Survival);
        assert_eq!(second.record.previous_game_mode, None);
        assert_eq!(fixture.handle.modes().unwrap(), (GameMode::Survival, None));
        assert_eq!(
            fixture
                .handle
                .session
                .inventory
                .lock()
                .unwrap()
                .as_ref()
                .unwrap()
                .0
                .revision,
            second.revision
        );
    }

    #[tokio::test]
    async fn unknown_commit_error_preserves_applied_state_and_never_autosaves_stale_ram() {
        let fixture = WorkFixture::new().await;
        let uuid = fixture.handle.session.uuid;
        let store = Arc::clone(&fixture.service.store);
        let result = fixture
            .service
            .change(
                Arc::clone(&fixture.handle.session),
                move |state, catalog| {
                    let mut applied = state.0.record.clone();
                    applied.inventory.set_slot(
                        catalog,
                        36,
                        Some(ItemStack::new(ItemId(1), 40, ValidatedPatch::default()).unwrap()),
                    )?;
                    store.save(uuid, state.0.revision, &applied).unwrap();
                    storage_result(
                        &store,
                        Err(PlayerStorageError::Commit(
                            zerqon_world::CommitError::Indeterminate {
                                operation: Uuid::new_v4(),
                                cause: "controlled lost acknowledgement".into(),
                            },
                        )),
                    )
                },
            )
            .await;
        assert!(matches!(result, Err(error) if crate::managed_tasks::is_cleanup_failure(&error)));
        assert!(
            fixture
                .handle
                .session
                .inventory
                .lock()
                .unwrap()
                .as_ref()
                .unwrap()
                .slots()[36]
                .is_none()
        );
        let committed = fixture.service.store.load(uuid).unwrap();
        assert_eq!(
            committed.record.inventory.slots()[36]
                .as_ref()
                .unwrap()
                .count(),
            40
        );
        assert!(fixture.handle.close_and_drain().await.is_err());
        assert!(fixture.handle.full_sync().await.is_err());
        assert_eq!(
            fixture.service.store.load(uuid).unwrap().revision,
            committed.revision
        );
        assert_eq!(
            durable_inventory(&fixture.service, uuid).slots()[36]
                .as_ref()
                .unwrap()
                .count(),
            40
        );
    }

    #[tokio::test]
    async fn corrupt_canonical_player_record_is_terminal_without_overwriting_it() {
        let fixture = WorkFixture::new().await;
        let uuid = fixture.handle.session.uuid;
        let key = zerqon_world::PlayerKey::new(uuid);
        let before = fixture
            .handle
            .session
            .inventory
            .lock()
            .unwrap()
            .as_ref()
            .unwrap()
            .0
            .revision;
        let reads = fixture.world.snapshot_domain(&[], &[key], &[]).unwrap();
        fixture
            .world
            .commit_domain(
                Uuid::new_v4(),
                &reads,
                &[],
                &[zerqon_world::PlayerWrite {
                    key,
                    replacement: Arc::from(b"invalid player record".as_slice()),
                }],
                &[],
            )
            .unwrap();
        let result = fixture
            .service
            .give(uuid, fixture.handle.session.id, "stone", 1)
            .await;
        assert!(matches!(result, Err(error) if crate::managed_tasks::is_cleanup_failure(&error)));
        assert!(
            fixture.world.check_available().is_ok(),
            "semantic record error is distinct from a redb I/O latch"
        );
        assert!(fixture.handle.full_sync().await.is_err());
        assert!(fixture.handle.modes().is_err());
        assert!(fixture.handle.close_and_drain().await.is_err());
        assert_eq!(
            fixture
                .handle
                .session
                .inventory
                .lock()
                .unwrap()
                .as_ref()
                .unwrap()
                .0
                .revision,
            before
        );
        assert_eq!(
            fixture
                .world
                .snapshot_domain(&[], &[key], &[])
                .unwrap()
                .players[0]
                .data()
                .unwrap()
                .as_ref(),
            b"invalid player record"
        );
    }

    #[tokio::test]
    async fn all_inventory_writes_use_domain_and_leave_imported_legacy_bytes_unchanged() {
        let directory = tempfile::tempdir().unwrap();
        let catalog = catalog();
        let uuid = Uuid::from_u128(123);
        let world =
            Arc::new(zerqon_world::WorldStore::open(directory.path().join("world")).unwrap());
        let legacy = crate::player_store::PlayerStore::new(
            world.root().join("playerdata"),
            Arc::clone(&catalog),
        )
        .unwrap();
        let mut old = PlayerInventory::new();
        old.set_slot(
            &catalog,
            1,
            Some(ItemStack::new(ItemId(1), 2, ValidatedPatch::default()).unwrap()),
        )
        .unwrap();
        old.set_slot(
            &catalog,
            37,
            Some(ItemStack::new(ItemId(1), 4, ValidatedPatch::default()).unwrap()),
        )
        .unwrap();
        old.set_cursor(
            &catalog,
            Some(ItemStack::new(ItemId(1), 3, ValidatedPatch::default()).unwrap()),
        )
        .unwrap();
        old.select_hotbar(1).unwrap();
        legacy.save(uuid, &old).unwrap();
        let path = world.root().join("playerdata").join(format!("{uuid}.zinv"));
        let original = std::fs::read(&path).unwrap();
        let players = Players::new(2, 64.0, 159, Arc::new(EntityIds::default()));
        let (player, _outbound) = reserve(&players, uuid);
        let store = Arc::new(PlayerStorage::new(world, catalog, GameMode::Survival).unwrap());
        let service = InventoryService::new(
            store,
            players,
            2,
            Arc::new(RwLock::new(())),
            Lifecycle::new(),
            test_crafting_data(),
        )
        .unwrap();
        let handle = service.open(uuid, player.id()).await.unwrap();
        assert_eq!(
            handle.modes().unwrap(),
            (GameMode::Creative, None),
            "legacy mode was replaced by the fresh-player default"
        );
        service.give(uuid, player.id(), "stone", 6).await.unwrap();
        handle.apply_packet(54, &[0, 2], policy()).await.unwrap();
        handle.swap_offhand(policy()).await.unwrap();
        handle.close_and_drain().await.unwrap();
        assert_eq!(std::fs::read(&path).unwrap(), original);
        let saved = service.store.load(uuid).unwrap();
        assert_eq!(saved.record.game_mode, GameMode::Creative);
        assert!(
            saved.record.inventory.slots()[..5]
                .iter()
                .all(Option::is_none)
        );
        assert!(saved.record.inventory.cursor().is_none());
        assert_eq!(
            saved
                .record
                .inventory
                .slots()
                .iter()
                .flatten()
                .map(|stack| usize::from(stack.count()))
                .sum::<usize>(),
            15
        );
        drop(handle);
        let reopened = service.open(uuid, player.id()).await.unwrap();
        assert_eq!(reopened.modes().unwrap(), (GameMode::Creative, None));
        assert_eq!(durable_inventory(&service, uuid).selected(), 2);
        assert_eq!(std::fs::read(path).unwrap(), original);
    }

    #[tokio::test]
    async fn inventory_close_returns_grid_and_cursor_before_persisting_even_when_rate_limited() {
        let fixture = WorkFixture::new().await;
        let catalog = &fixture.service.catalog;
        {
            let mut current = fixture.handle.session.inventory.lock().unwrap();
            let inventory = current.as_mut().unwrap();
            inventory
                .set_slot(
                    catalog,
                    0,
                    Some(ItemStack::new(ItemId(1), 64, ValidatedPatch::default()).unwrap()),
                )
                .unwrap();
            inventory
                .set_slot(
                    catalog,
                    1,
                    Some(ItemStack::new(ItemId(1), 2, ValidatedPatch::default()).unwrap()),
                )
                .unwrap();
            inventory
                .set_cursor(
                    catalog,
                    Some(ItemStack::new(ItemId(1), 3, ValidatedPatch::default()).unwrap()),
                )
                .unwrap();
            save_fixture(&fixture.service, &fixture.handle.session, inventory);
        }
        {
            let mut rate = fixture.handle.session.rate.lock().unwrap();
            rate.started = Instant::now();
            rate.count = 32;
        }
        fixture.handle.close_and_drain().await.unwrap();
        let saved = fixture
            .service
            .store
            .load(fixture.handle.session.uuid)
            .unwrap()
            .record
            .inventory;
        assert!(
            saved.slots()[..5].iter().all(Option::is_none),
            "close left crafting inputs in persistent grid"
        );
        assert!(saved.cursor().is_none(), "close left persistent cursor");
        assert_eq!(
            saved.slots()[36].as_ref().unwrap().count(),
            5,
            "derived result became a real returned item"
        );
        assert_eq!(fixture.handle.session.rate.lock().unwrap().count, 32);
        let before = fixture
            .service
            .store
            .load(fixture.handle.session.uuid)
            .unwrap()
            .revision;
        fixture.service.lifecycle.stop();
        fixture
            .service
            .lifecycle
            .drain(tokio::time::Instant::now() + Duration::from_secs(2))
            .await
            .unwrap();
        let (first, second) = tokio::join!(
            fixture.handle.close_and_drain(),
            fixture.handle.close_and_drain()
        );
        first.unwrap();
        second.unwrap();
        assert_eq!(
            fixture
                .service
                .store
                .load(fixture.handle.session.uuid)
                .unwrap()
                .revision,
            before
        );
    }

    #[tokio::test]
    async fn inventory_close_preserves_overflowing_grid_and_cursor_without_inventing_drops() {
        let fixture = WorkFixture::new().await;
        let catalog = &fixture.service.catalog;
        let before = {
            let mut current = fixture.handle.session.inventory.lock().unwrap();
            let inventory = current.as_mut().unwrap();
            for slot in 9..=45 {
                inventory
                    .set_slot(
                        catalog,
                        slot,
                        Some(ItemStack::new(ItemId(1), 64, ValidatedPatch::default()).unwrap()),
                    )
                    .unwrap();
            }
            inventory
                .set_slot(
                    catalog,
                    0,
                    Some(ItemStack::new(ItemId(1), 64, ValidatedPatch::default()).unwrap()),
                )
                .unwrap();
            inventory
                .set_slot(
                    catalog,
                    1,
                    Some(ItemStack::new(ItemId(1), 2, ValidatedPatch::default()).unwrap()),
                )
                .unwrap();
            inventory
                .set_cursor(
                    catalog,
                    Some(ItemStack::new(ItemId(1), 3, ValidatedPatch::default()).unwrap()),
                )
                .unwrap();
            save_fixture(&fixture.service, &fixture.handle.session, inventory);
            inventory.clone()
        };
        fixture.handle.close_and_drain().await.unwrap();
        let saved = fixture
            .service
            .store
            .load(fixture.handle.session.uuid)
            .unwrap()
            .record
            .inventory;
        assert_eq!(&saved.slots()[1..], &before.slots()[1..]);
        assert_eq!(saved.cursor(), before.cursor());
        assert!(saved.slots()[0].is_none());
        let current = fixture.handle.session.inventory.lock().unwrap();
        let current = current.as_ref().unwrap();
        assert_eq!(current.slots(), before.slots());
        assert_eq!(current.cursor(), before.cursor());
    }

    #[tokio::test]
    async fn inventory_close_is_owned_across_caller_abort_and_blocks_reopen_until_saved() {
        let WorkFixture {
            _directory,
            world: _world,
            service,
            handle,
            _player,
            _outbound,
        } = WorkFixture::new().await;
        let session = Arc::clone(&handle.session);
        let uuid = session.uuid;
        let id = session.id;
        {
            let mut current = session.inventory.lock().unwrap();
            let inventory = current.as_mut().unwrap();
            inventory
                .set_slot(
                    &service.catalog,
                    1,
                    Some(ItemStack::new(ItemId(1), 7, ValidatedPatch::default()).unwrap()),
                )
                .unwrap();
            inventory
                .set_cursor(
                    &service.catalog,
                    Some(ItemStack::new(ItemId(1), 2, ValidatedPatch::default()).unwrap()),
                )
                .unwrap();
            save_fixture(&service, &session, inventory);
        }
        let stripes = Arc::clone(&service.stripes);
        let (started, held) = tokio::sync::oneshot::channel();
        let (release, released) = std::sync::mpsc::channel();
        let holder = std::thread::spawn(move || {
            let _stripe = stripes[stripe(uuid)].lock().unwrap();
            let _ = started.send(());
            let _ = released.recv_timeout(Duration::from_secs(5));
        });
        held.await.unwrap();
        let first_handle = Arc::clone(&handle);
        let first = tokio::spawn(async move { first_handle.close_and_drain().await });
        tokio::time::timeout(Duration::from_secs(2), async {
            while session.activity.admission.lock().unwrap().finalization
                != InventoryFinalization::Running
            {
                tokio::task::yield_now().await;
            }
        })
        .await
        .unwrap();
        let second_handle = Arc::clone(&handle);
        let (started, running) = tokio::sync::oneshot::channel();
        let second = tokio::spawn(async move {
            let _ = started.send(());
            second_handle.close_and_drain().await
        });
        running.await.unwrap();
        first.abort();
        second.abort();
        assert!(first.await.unwrap_err().is_cancelled());
        assert!(second.await.unwrap_err().is_cancelled());
        drop(handle);
        assert_eq!(session.activity.admission.lock().unwrap().active, 1);
        assert_eq!(service.lifecycle.pending(), ["inventory finalizer"]);
        assert!(matches!(
            service.open(uuid, id).await,
            Err(InventoryServiceError::Unavailable("duplicate session"))
        ));
        release.send(()).unwrap();
        holder.join().unwrap();
        tokio::time::timeout(Duration::from_secs(2), async {
            loop {
                let changed = session.activity.changed.notified();
                tokio::pin!(changed);
                changed.as_mut().enable();
                if session.activity.admission.lock().unwrap().active == 0 {
                    break;
                }
                changed.await;
            }
        })
        .await
        .unwrap();
        assert_eq!(
            session.generation.load(Ordering::Acquire),
            1,
            "concurrent close ran finalization twice"
        );
        assert!(service.lifecycle.pending().is_empty());
        let reopened = service.open(uuid, id).await.unwrap();
        let saved = service.store.load(uuid).unwrap().record.inventory;
        assert!(saved.slots()[..5].iter().all(Option::is_none));
        assert!(saved.cursor().is_none());
        assert_eq!(saved.slots()[36].as_ref().unwrap().count(), 9);
        drop(reopened);
    }

    #[tokio::test]
    async fn inventory_close_persistence_failure_is_terminal_and_replayed() {
        let fixture = WorkFixture::new().await;
        {
            let mut current = fixture.handle.session.inventory.lock().unwrap();
            current
                .as_mut()
                .unwrap()
                .set_slot(
                    &fixture.service.catalog,
                    1,
                    Some(ItemStack::new(ItemId(1), 4, ValidatedPatch::default()).unwrap()),
                )
                .unwrap();
            save_fixture(
                &fixture.service,
                &fixture.handle.session,
                current.as_mut().unwrap(),
            );
        }
        let mut winner = fixture
            .service
            .store
            .load(fixture.handle.session.uuid)
            .unwrap();
        winner.record.inventory.select_hotbar(2).unwrap();
        winner.revision = fixture
            .service
            .store
            .save(fixture.handle.session.uuid, winner.revision, &winner.record)
            .unwrap();
        let first = fixture.handle.close_and_drain().await.unwrap_err();
        assert!(crate::managed_tasks::is_cleanup_failure(&first));
        {
            let current = fixture.handle.session.inventory.lock().unwrap();
            assert_eq!(
                current.as_ref().unwrap().slots()[1]
                    .as_ref()
                    .unwrap()
                    .count(),
                4
            );
            assert!(current.as_ref().unwrap().slots()[36].is_none());
        }
        *fixture.handle.session.inventory.lock().unwrap() = Some(SessionInventory(winner.clone()));
        let second = fixture.handle.close_and_drain().await.unwrap_err();
        assert_eq!(first.to_string(), second.to_string());
        assert_eq!(
            fixture
                .service
                .store
                .load(fixture.handle.session.uuid)
                .unwrap()
                .revision,
            winner.revision,
            "failed finalization was silently retried"
        );
        fixture.service.lifecycle.stop();
        assert!(matches!(
            fixture
                .service
                .lifecycle
                .drain(tokio::time::Instant::now() + Duration::from_secs(2))
                .await,
            Err(crate::lifecycle::DrainError::Cleanup { .. })
        ));
    }

    #[tokio::test]
    async fn inventory_close_waiters_recheck_finalization_after_acquiring_quota() {
        let fixture = WorkFixture::new().await;
        let quota = Arc::clone(&fixture.service.inflight)
            .acquire_many_owned(2)
            .await
            .unwrap();
        let mut first = Box::pin(fixture.handle.close_and_drain());
        let mut second = Box::pin(fixture.handle.close_and_drain());
        std::future::poll_fn(|context| {
            assert!(std::future::Future::poll(first.as_mut(), context).is_pending());
            assert!(std::future::Future::poll(second.as_mut(), context).is_pending());
            std::task::Poll::Ready(())
        })
        .await;
        drop(quota);
        let (first, second) = tokio::join!(first, second);
        first.unwrap();
        second.unwrap();
        assert_eq!(fixture.handle.session.generation.load(Ordering::Acquire), 1);
        assert!(
            fixture
                .handle
                .session
                .activity
                .admission
                .lock()
                .unwrap()
                .finalization
                == InventoryFinalization::Finished
        );
        assert_eq!(fixture.service.inflight.available_permits(), 2);
        assert!(fixture.service.lifecycle.pending().is_empty());
    }

    #[tokio::test]
    async fn inventory_close_closed_quota_records_terminal_error_and_releases_gameplay() {
        let fixture = WorkFixture::new().await;
        fixture.service.inflight.close();
        let first = fixture.handle.close_and_drain().await.unwrap_err();
        let second = fixture.handle.close_and_drain().await.unwrap_err();
        assert_eq!(first.to_string(), second.to_string());
        assert!(crate::managed_tasks::is_cleanup_failure(&first));
        assert!(
            fixture
                .handle
                .session
                .activity
                .admission
                .lock()
                .unwrap()
                .finalization
                == InventoryFinalization::Finished
        );
        assert!(fixture.service.gameplay.try_write().is_ok());
        assert!(fixture.service.lifecycle.pending().is_empty());
    }

    #[tokio::test]
    async fn inventory_close_after_lifecycle_seal_records_one_terminal_failure() {
        let fixture = WorkFixture::new().await;
        fixture
            .service
            .lifecycle
            .drain(tokio::time::Instant::now() + Duration::from_secs(2))
            .await
            .unwrap();
        let first = fixture.handle.close_and_drain().await.unwrap_err();
        let second = fixture.handle.close_and_drain().await.unwrap_err();
        assert!(crate::managed_tasks::is_cleanup_failure(&first));
        assert_eq!(first.to_string(), second.to_string());
        assert!(
            fixture
                .handle
                .session
                .activity
                .admission
                .lock()
                .unwrap()
                .finalization
                == InventoryFinalization::Finished
        );
        assert_eq!(fixture.handle.session.generation.load(Ordering::Acquire), 0);
        assert_eq!(fixture.service.inflight.available_permits(), 2);
        assert!(fixture.service.gameplay.try_write().is_ok());
    }

    #[tokio::test]
    async fn cancelled_inventory_open_holds_session_reservation_until_worker_finishes() {
        let fixture = WorkFixture::new().await;
        let uuid = Uuid::from_u128(32);
        let (player, _outbound) = reserve(&fixture.service.players, uuid);
        let id = player.id();
        let stripes = Arc::clone(&fixture.service.stripes);
        let (started, held) = tokio::sync::oneshot::channel();
        let (release, released) = std::sync::mpsc::channel();
        let holder = std::thread::spawn(move || {
            let _stripe = stripes[stripe(uuid)].lock().unwrap();
            let _ = started.send(());
            let _ = released.recv_timeout(Duration::from_secs(5));
        });
        held.await.unwrap();
        let service = Arc::clone(&fixture.service);
        let caller = tokio::spawn(async move { service.open(uuid, id).await });
        tokio::time::timeout(Duration::from_secs(2), async {
            loop {
                let active = fixture
                    .service
                    .sessions
                    .lock()
                    .unwrap()
                    .get(&uuid)
                    .map(|session| session.activity.admission.lock().unwrap().active)
                    .unwrap_or(0);
                if active == 1 {
                    break;
                }
                tokio::task::yield_now().await;
            }
        })
        .await
        .unwrap();
        caller.abort();
        assert!(matches!(caller.await, Err(error) if error.is_cancelled()));
        assert!(matches!(
            fixture.service.open(uuid, id).await,
            Err(InventoryServiceError::Unavailable("duplicate session"))
        ));
        fixture.service.lifecycle.stop();
        let mut draining = Box::pin(
            fixture
                .service
                .lifecycle
                .drain(tokio::time::Instant::now() + Duration::from_secs(5)),
        );
        std::future::poll_fn(|context| {
            assert!(std::future::Future::poll(draining.as_mut(), context).is_pending());
            std::task::Poll::Ready(())
        })
        .await;
        release.send(()).unwrap();
        holder.join().unwrap();
        draining.await.unwrap();
        assert!(!fixture.service.sessions.lock().unwrap().contains_key(&uuid));
        assert_eq!(fixture.service.inflight.available_permits(), 2);
    }

    #[tokio::test]
    async fn cancelled_inventory_sync_stays_tracked_until_snapshot_lock_is_released() {
        let fixture = WorkFixture::new().await;
        let session = Arc::clone(&fixture.handle.session);
        let (started, held) = tokio::sync::oneshot::channel();
        let (release, released) = std::sync::mpsc::channel();
        let holder = std::thread::spawn(move || {
            let _inventory = session.inventory.lock().unwrap();
            let _ = started.send(());
            let _ = released.recv_timeout(Duration::from_secs(5));
        });
        held.await.unwrap();
        let handle = Arc::clone(&fixture.handle);
        let caller = tokio::spawn(async move { handle.full_sync().await });
        tokio::time::timeout(Duration::from_secs(2), async {
            while fixture
                .handle
                .session
                .activity
                .admission
                .lock()
                .unwrap()
                .active
                == 0
            {
                tokio::task::yield_now().await;
            }
        })
        .await
        .unwrap();
        caller.abort();
        assert!(caller.await.unwrap_err().is_cancelled());
        fixture.service.lifecycle.stop();
        let mut draining = Box::pin(fixture.handle.close_and_drain());
        std::future::poll_fn(|context| {
            assert!(std::future::Future::poll(draining.as_mut(), context).is_pending());
            std::task::Poll::Ready(())
        })
        .await;
        release.send(()).unwrap();
        holder.join().unwrap();
        draining.await.unwrap();
        fixture
            .service
            .lifecycle
            .drain(tokio::time::Instant::now() + Duration::from_secs(2))
            .await
            .unwrap();
        assert_eq!(fixture.service.inflight.available_permits(), 2);
    }

    #[tokio::test]
    async fn closed_inventory_admission_rejects_mutation_and_sync_without_new_workers() {
        let fixture = WorkFixture::new().await;
        let lifecycle = &fixture.service.lifecycle;
        let owner = lifecycle.register("test admitted session").unwrap();
        lifecycle.stop();
        fixture
            .service
            .give(
                fixture.handle.session.uuid,
                fixture.handle.session.id,
                "stone",
                1,
            )
            .await
            .unwrap();
        assert!(
            fixture
                .service
                .open(Uuid::from_u128(32), fixture.handle.session.id + 1)
                .await
                .is_err()
        );
        fixture.handle.close_and_drain().await.unwrap();
        assert!(
            fixture
                .service
                .give(
                    fixture.handle.session.uuid,
                    fixture.handle.session.id,
                    "stone",
                    1
                )
                .await
                .is_err()
        );
        assert!(fixture.handle.full_sync().await.is_err());
        assert!(
            fixture
                .handle
                .apply_packet(54, &[0, 2], policy())
                .await
                .is_err()
        );
        assert_eq!(fixture.service.inflight.available_permits(), 2);
        assert_eq!(
            fixture
                .handle
                .session
                .activity
                .admission
                .lock()
                .unwrap()
                .active,
            0
        );
        assert_eq!(lifecycle.pending(), ["test admitted session"]);
        owner.finish(Ok(()));
        lifecycle
            .drain(tokio::time::Instant::now() + Duration::from_secs(2))
            .await
            .unwrap();
    }

    #[tokio::test]
    async fn unobserved_domain_error_does_not_fail_inventory_cleanup() {
        let fixture = WorkFixture::new().await;
        let service = Arc::clone(&fixture.service);
        let session = Arc::clone(&fixture.handle.session);
        let (started, running) = tokio::sync::oneshot::channel();
        let (release, released) = std::sync::mpsc::channel();
        let caller = tokio::spawn(async move {
            service
                .change(session, move |_, _| {
                    let _ = started.send(());
                    released.recv_timeout(Duration::from_secs(5)).unwrap();
                    Err(zerqon_inventory::InventoryError::InteractionDenied.into())
                })
                .await
        });
        running.await.unwrap();
        caller.abort();
        assert!(caller.await.unwrap_err().is_cancelled());
        release.send(()).unwrap();
        fixture.handle.close_and_drain().await.unwrap();
        assert!(
            fixture
                .service
                .store
                .load(fixture.handle.session.uuid)
                .unwrap()
                .record
                .inventory
                .slots()
                .iter()
                .all(Option::is_none)
        );
        fixture.service.lifecycle.stop();
        fixture
            .service
            .lifecycle
            .drain(tokio::time::Instant::now() + Duration::from_secs(2))
            .await
            .unwrap();
    }

    #[tokio::test]
    async fn panicking_inventory_worker_reports_cleanup_failure_and_closes_admission() {
        let fixture = WorkFixture::new().await;
        let result = fixture
            .service
            .change(Arc::clone(&fixture.handle.session), |_, _| {
                panic!("controlled inventory panic")
            })
            .await;
        assert!(matches!(result, Err(error) if crate::managed_tasks::is_cleanup_failure(&error)));
        assert!(fixture.handle.close_and_drain().await.is_err());
        assert!(fixture.handle.full_sync().await.is_err());
        assert_eq!(fixture.service.inflight.available_permits(), 2);
        assert_eq!(
            fixture
                .handle
                .session
                .activity
                .admission
                .lock()
                .unwrap()
                .active,
            0
        );
        fixture.service.lifecycle.stop();
        assert!(matches!(
            fixture
                .service
                .lifecycle
                .drain(tokio::time::Instant::now() + Duration::from_secs(2))
                .await,
            Err(crate::lifecycle::DrainError::Cleanup { .. })
        ));
    }

    #[derive(Debug, PartialEq)]
    struct WorkObservation {
        active: usize,
        job_pending: bool,
        permits: usize,
        gameplay_free: bool,
        input_bytes: usize,
    }

    struct WorkWakeProbe {
        service: Arc<InventoryService>,
        session: Arc<Session>,
        input: zerqon_protocol::inbound::ConnectionBudget,
        observed: Mutex<Option<WorkObservation>>,
        changed: Notify,
    }

    impl WorkWakeProbe {
        fn observe(&self) {
            let observation = WorkObservation {
                active: self
                    .session
                    .activity
                    .admission
                    .try_lock()
                    .map_or(usize::MAX, |admission| admission.active),
                job_pending: self
                    .service
                    .lifecycle
                    .pending()
                    .contains(&"inventory worker"),
                permits: self.service.inflight.available_permits(),
                gameplay_free: self.service.gameplay.try_write().is_ok(),
                input_bytes: self.input.snapshot().used_bytes,
            };
            self.observed.lock().unwrap().get_or_insert(observation);
            self.changed.notify_one();
        }
    }

    impl std::task::Wake for WorkWakeProbe {
        fn wake(self: Arc<Self>) {
            self.observe();
        }
        fn wake_by_ref(self: &Arc<Self>) {
            self.observe();
        }
    }

    #[tokio::test]
    async fn abandoned_inventory_owner_releases_packet_and_resources_before_drain_wakes() {
        use zerqon_protocol::{
            codec::write_frame,
            inbound::{PacketBudget, read_frame_budgeted},
        };
        let fixture = WorkFixture::new().await;
        let global = PacketBudget::new(64).unwrap();
        let account = global.connection(64).unwrap();
        let mut wire = Vec::new();
        write_frame(&mut wire, &[54, 0, 3], None).await.unwrap();
        let packet = read_frame_budgeted(&mut wire.as_slice(), 64, None, &account)
            .await
            .unwrap();
        let completion = InventoryWork::admit(
            &fixture.service,
            &fixture.handle.session,
            Arc::clone(&fixture.service.inflight)
                .acquire_owned()
                .await
                .unwrap(),
            Some(Arc::clone(&fixture.service.gameplay).read_owned().await),
            false,
        )
        .unwrap();
        let work = OwnedInventoryWork {
            operation: Some(move || {
                drop(packet);
                Ok::<_, InventoryServiceError>(())
            }),
            completion: Some(completion),
        };
        let probe = Arc::new(WorkWakeProbe {
            service: Arc::clone(&fixture.service),
            session: Arc::clone(&fixture.handle.session),
            input: account,
            observed: Mutex::new(None),
            changed: Notify::new(),
        });
        let waker = std::task::Waker::from(Arc::clone(&probe));
        let mut context = std::task::Context::from_waker(&waker);
        let mut draining = Box::pin(fixture.handle.close_and_drain());
        assert!(std::future::Future::poll(draining.as_mut(), &mut context).is_pending());
        drop(work);
        assert!(draining.await.is_err());
        assert_eq!(
            *probe.observed.lock().unwrap(),
            Some(WorkObservation {
                active: 0,
                job_pending: false,
                permits: 2,
                gameplay_free: true,
                input_bytes: 0,
            })
        );
        fixture.service.lifecycle.stop();
        assert!(matches!(
            fixture
                .service
                .lifecycle
                .drain(tokio::time::Instant::now() + Duration::from_secs(2))
                .await,
            Err(crate::lifecycle::DrainError::Cleanup { .. })
        ));
    }

    struct PacketDropBarrier {
        packet: Option<zerqon_protocol::inbound::InboundPacket>,
        freed: Option<tokio::sync::oneshot::Sender<()>>,
        release: std::sync::mpsc::Receiver<()>,
    }

    impl std::ops::Deref for PacketDropBarrier {
        type Target = [u8];
        fn deref(&self) -> &[u8] {
            self.packet.as_ref().unwrap().as_slice()
        }
    }

    impl Drop for PacketDropBarrier {
        fn drop(&mut self) {
            drop(self.packet.take());
            if let Some(freed) = self.freed.take() {
                let _ = freed.send(());
            }
            let _ = self.release.recv_timeout(Duration::from_secs(5));
        }
    }

    #[tokio::test]
    async fn packet_quota_ends_when_buffer_is_freed_and_completion_wakes_after_worker_settles() {
        use zerqon_protocol::{
            codec::write_frame,
            inbound::{PacketBudget, read_frame_budgeted},
        };
        let fixture = WorkFixture::new().await;
        let global = PacketBudget::new(64).unwrap();
        let account = global.connection(64).unwrap();
        let mut wire = Vec::new();
        write_frame(&mut wire, &[54, 0, 3], None).await.unwrap();
        let packet = read_frame_budgeted(&mut wire.as_slice(), 64, None, &account)
            .await
            .unwrap();
        let (freed, buffer_freed) = tokio::sync::oneshot::channel();
        let (release, released) = std::sync::mpsc::channel();
        let packet = PacketDropBarrier {
            packet: Some(packet),
            freed: Some(freed),
            release: released,
        };
        let probe = Arc::new(WorkWakeProbe {
            service: Arc::clone(&fixture.service),
            session: Arc::clone(&fixture.handle.session),
            input: account.clone(),
            observed: Mutex::new(None),
            changed: Notify::new(),
        });
        let waker = std::task::Waker::from(Arc::clone(&probe));
        let mut context = std::task::Context::from_waker(&waker);
        let mut work = Box::pin(fixture.handle.apply_owned_packet(54, packet, 1, policy()));
        assert!(std::future::Future::poll(work.as_mut(), &mut context).is_pending());
        buffer_freed.await.unwrap();
        assert_eq!(account.snapshot().used_bytes, 0);
        assert_eq!(
            fixture
                .handle
                .session
                .activity
                .admission
                .lock()
                .unwrap()
                .active,
            1
        );
        assert!(
            fixture
                .service
                .lifecycle
                .pending()
                .contains(&"inventory worker")
        );
        assert_eq!(fixture.service.inflight.available_permits(), 1);
        assert!(fixture.service.gameplay.try_write().is_err());
        release.send(()).unwrap();
        tokio::time::timeout(Duration::from_secs(2), probe.changed.notified())
            .await
            .unwrap();
        work.await.unwrap();
        assert_eq!(
            *probe.observed.lock().unwrap(),
            Some(WorkObservation {
                active: 0,
                job_pending: false,
                permits: 2,
                gameplay_free: true,
                input_bytes: 0,
            })
        );
        assert_eq!(
            fixture
                .service
                .store
                .load(fixture.handle.session.uuid)
                .unwrap()
                .record
                .inventory
                .selected(),
            3
        );
    }

    #[tokio::test]
    async fn rejected_inventory_frames_release_memory_without_changing_saved_data() {
        use zerqon_protocol::{
            codec::write_frame,
            inbound::{PacketBudget, read_frame_budgeted},
        };
        let directory = tempfile::tempdir().unwrap();
        let uuid = Uuid::from_u128(29);
        let players = Players::new(2, 64.0, 159, Arc::new(EntityIds::default()));
        let (player, _receiver) = reserve(&players, uuid);
        let service = test_service(
            directory.path().into(),
            catalog(),
            players,
            2,
            Arc::new(RwLock::new(())),
            Lifecycle::new(),
            test_crafting_data(),
        )
        .unwrap();
        let handle = service.open(uuid, player.id()).await.unwrap();
        let global = PacketBudget::new(64).unwrap();
        let initial_revision = service.store.load(uuid).unwrap().revision;
        let account = global.connection(64).unwrap();
        for (id, offset, selected, allowed) in [
            (255, 1, 3, true),
            (54, 4, 3, true),
            (54, 1, 9, true),
            (54, 1, 3, false),
        ] {
            let mut wire = Vec::new();
            write_frame(&mut wire, &[54, 0, selected], None)
                .await
                .unwrap();
            let packet = read_frame_budgeted(&mut wire.as_slice(), 64, None, &account)
                .await
                .unwrap();
            assert_eq!(account.snapshot().used_bytes, 3);
            let policy = InventoryPolicy {
                can_interact: allowed,
                ..policy()
            };
            assert!(
                handle
                    .apply_inbound_packet(id, packet, offset, policy)
                    .await
                    .is_err()
            );
            assert_eq!(account.snapshot().used_bytes, 0);
            assert_eq!(global.snapshot().used_bytes, 0);
            assert_eq!(service.store.load(uuid).unwrap().revision, initial_revision);
            assert_eq!(
                handle
                    .session
                    .inventory
                    .lock()
                    .unwrap()
                    .as_ref()
                    .unwrap()
                    .selected(),
                0
            );
        }
    }

    #[tokio::test]
    async fn accepted_inventory_work_keeps_inbound_memory_after_its_caller_is_cancelled() {
        use zerqon_protocol::{
            codec::write_frame,
            inbound::{PacketBudget, read_frame_budgeted},
        };
        let directory = tempfile::tempdir().unwrap();
        let uuid = Uuid::from_u128(27);
        let players = Players::new(2, 64.0, 159, Arc::new(EntityIds::default()));
        let (player, _receiver) = reserve(&players, uuid);
        let service = test_service(
            directory.path().into(),
            catalog(),
            players,
            2,
            Arc::new(RwLock::new(())),
            Lifecycle::new(),
            test_crafting_data(),
        )
        .unwrap();
        let handle = Arc::new(service.open(uuid, player.id()).await.unwrap());
        let global = PacketBudget::new(64).unwrap();
        let account = global.connection(64).unwrap();
        let mut wire = Vec::new();
        write_frame(&mut wire, &[54, 0, 3], None).await.unwrap();
        let packet = read_frame_budgeted(&mut wire.as_slice(), 64, None, &account)
            .await
            .unwrap();
        let stripes = Arc::clone(&service.stripes);
        let (held_tx, held_rx) = tokio::sync::oneshot::channel();
        let (release_tx, release_rx) = std::sync::mpsc::channel();
        let holder = std::thread::spawn(move || {
            let _guard = stripes[stripe(uuid)].lock().unwrap();
            held_tx.send(()).unwrap();
            let _ = release_rx.recv_timeout(Duration::from_secs(5));
        });
        held_rx.await.unwrap();
        let pending_handle = Arc::clone(&handle);
        let pending = tokio::spawn(async move {
            pending_handle
                .apply_inbound_packet(54, packet, 1, policy())
                .await
        });
        tokio::time::timeout(Duration::from_secs(2), async {
            while service.inflight.available_permits() == 2 {
                tokio::task::yield_now().await;
            }
        })
        .await
        .unwrap();
        pending.abort();
        assert!(pending.await.unwrap_err().is_cancelled());
        let retained_bytes = account.snapshot().used_bytes;
        service.lifecycle.stop();
        let mut draining = Box::pin(
            service
                .lifecycle
                .drain(tokio::time::Instant::now() + Duration::from_secs(5)),
        );
        std::future::poll_fn(|context| {
            assert!(
                std::future::Future::poll(draining.as_mut(), context).is_pending(),
                "shutdown passed a blocked physical inventory worker"
            );
            std::task::Poll::Ready(())
        })
        .await;
        release_tx.send(()).unwrap();
        holder.join().unwrap();
        tokio::time::timeout(Duration::from_secs(2), async {
            while service.inflight.available_permits() != 2 || account.snapshot().used_bytes != 0 {
                tokio::task::yield_now().await;
            }
        })
        .await
        .unwrap();
        draining.await.unwrap();
        assert_eq!(
            service
                .store
                .load(uuid)
                .unwrap()
                .record
                .inventory
                .selected(),
            3
        );
        assert_eq!(
            retained_bytes, 3,
            "accepted worker lost the inbound packet reservation"
        );
        assert_eq!(global.snapshot().used_bytes, 0);
    }

    #[tokio::test]
    async fn inventory_changes_wait_for_an_exclusive_world_edit_without_blocking_the_executor() {
        let directory = tempfile::tempdir().unwrap();
        let catalog = catalog();
        let uuid = Uuid::from_u128(76);
        let players = Players::new(20, 64.0, 159, Arc::new(EntityIds::default()));
        let (player, _receiver) = reserve(&players, uuid);
        let service = test_service(
            directory.path().into(),
            catalog,
            players,
            20,
            Arc::new(RwLock::new(())),
            Lifecycle::new(),
            test_crafting_data(),
        )
        .unwrap();
        let _handle = service.open(uuid, player.id()).await.unwrap();
        let initial_revision = service.store.load(uuid).unwrap().revision;
        let lease = Arc::clone(&service.gameplay).write_owned().await;
        let pending_service = Arc::clone(&service);
        let id = player.id();
        let mut pending =
            tokio::spawn(async move { pending_service.give(uuid, id, "stone", 1).await });
        assert!(
            tokio::time::timeout(Duration::from_millis(50), &mut pending)
                .await
                .is_err()
        );
        assert_eq!(service.store.load(uuid).unwrap().revision, initial_revision);
        drop(lease);
        tokio::time::timeout(Duration::from_secs(2), pending)
            .await
            .unwrap()
            .unwrap()
            .unwrap();
        let loaded = service.store.load(uuid).unwrap().record.inventory;
        assert_eq!(loaded.slots()[36].as_ref().unwrap().count(), 1);
    }

    #[tokio::test]
    async fn writes_are_persisted_by_uuid_before_success_and_reload_restores_selection() {
        let directory = tempfile::tempdir().unwrap();
        let catalog = catalog();
        let uuid = Uuid::from_u128(7);
        let players = Players::new(20, 64.0, 159, Arc::new(EntityIds::default()));
        let (player, _receiver) = reserve(&players, uuid);
        let service = test_service(
            directory.path().into(),
            Arc::clone(&catalog),
            players,
            20,
            Arc::new(RwLock::new(())),
            Lifecycle::new(),
            test_crafting_data(),
        )
        .unwrap();
        let handle = service.open(uuid, player.id()).await.unwrap();
        let bytes = encode_creative_slot_body(
            &CreativeSlotRequest {
                slot: 38,
                stack: Some(ItemStack::new(ItemId(1), 23, ValidatedPatch::default()).unwrap()),
            },
            &catalog,
        )
        .unwrap();
        let update = handle.apply_packet(57, &bytes, policy()).await.unwrap();
        assert!(update.iter().any(|packet| packet[0] == 18));
        assert!(update.iter().any(|packet| packet[0] == 104));
        handle.apply_packet(54, &[0, 2], policy()).await.unwrap();
        let store = &service.store;
        let saved = store.load(uuid).unwrap().record.inventory;
        assert_eq!(saved.selected(), 2);
        assert_eq!(saved.slots()[38].as_ref().unwrap().count(), 23);
        drop(handle);
        let reopened = service.open(uuid, player.id()).await.unwrap();
        let packets = reopened.full_sync().await.unwrap();
        assert!(packets.iter().any(|packet| packet.as_ref() == [107, 2]));
    }

    #[tokio::test]
    async fn aggregate_packet_budget_rejects_mutation_and_invalid_saved_reload() {
        let directory = tempfile::tempdir().unwrap();
        let catalog = catalog();
        let uuid = Uuid::from_u128(8);
        let players = Players::new(20, 64.0, 159, Arc::new(EntityIds::default()));
        let (player, _receiver) = reserve(&players, uuid);
        let service = test_service(
            directory.path().into(),
            Arc::clone(&catalog),
            players,
            20,
            Arc::new(RwLock::new(())),
            Lifecycle::new(),
            test_crafting_data(),
        )
        .unwrap();
        let handle = service.open(uuid, player.id()).await.unwrap();
        let text = "\0".repeat(4096);
        let patch = ValidatedPatch::new(
            BTreeMap::from([
                (ComponentId(6), ComponentValue::CustomName(text.clone())),
                (ComponentId(9), ComponentValue::ItemName(text)),
            ]),
            BTreeSet::new(),
            &catalog,
        )
        .unwrap();
        let item = Some(ItemStack::new(ItemId(1), 1, patch).unwrap());
        let store = &service.store;
        let mut rejected = false;
        for slot in 9..45 {
            let before = store.load(uuid).unwrap().record.inventory;
            let body = encode_creative_slot_body(
                &CreativeSlotRequest {
                    slot,
                    stack: item.clone(),
                },
                &catalog,
            )
            .unwrap();
            match handle.apply_packet(57, &body, policy()).await {
                Ok(_) => {}
                Err(InventoryServiceError::Limit(_)) => {
                    let after = store.load(uuid).unwrap().record.inventory;
                    assert_eq!(after.slots(), before.slots());
                    rejected = true;
                    break;
                }
                Err(error) => panic!("unexpected error: {error}"),
            }
        }
        assert!(
            rejected,
            "combined legal stacks must exceed snapshot budget"
        );
        drop(handle);
        let mut oversized = PlayerInventory::new();
        for slot in 1..=30 {
            oversized.set_slot(&catalog, slot, item.clone()).unwrap();
        }
        let mut record = store.load(uuid).unwrap();
        record.record.inventory = oversized;
        store.save(uuid, record.revision, &record.record).unwrap();
        assert!(matches!(
            service.open(uuid, player.id()).await,
            Err(InventoryServiceError::Limit(_))
        ));
    }

    #[test]
    fn mutation_admission_is_bounded_and_recovers_in_the_next_window() {
        let now = Instant::now();
        let mut rate = MutationRate {
            started: now,
            count: 0,
        };
        for _ in 0..32 {
            rate.admit(now).unwrap();
        }
        assert!(matches!(
            rate.admit(now),
            Err(InventoryServiceError::RateLimited)
        ));
        rate.admit(now + Duration::from_secs(1)).unwrap();
    }

    #[tokio::test]
    async fn stale_queued_give_snapshots_are_suppressed_without_dropping_other_equipment() {
        let directory = tempfile::tempdir().unwrap();
        let catalog = catalog();
        let uuid = Uuid::from_u128(9);
        let other_uuid = Uuid::from_u128(10);
        let players = Players::new(20, 64.0, 159, Arc::new(EntityIds::default()));
        let (player, mut rx) = reserve(&players, uuid);
        let (other, mut other_rx) = reserve(&players, other_uuid);
        let service = test_service(
            directory.path().into(),
            Arc::clone(&catalog),
            Arc::clone(&players),
            20,
            Arc::new(RwLock::new(())),
            Lifecycle::new(),
            test_crafting_data(),
        )
        .unwrap();
        let handle = service.open(uuid, player.id()).await.unwrap();
        let _other_handle = service.open(other_uuid, other.id()).await.unwrap();
        player.activate().unwrap();
        other.activate().unwrap();
        players.tracking_tick().unwrap();
        while rx.try_recv().is_ok() {}
        while other_rx.try_recv().is_ok() {}
        service
            .give(uuid, player.id(), "minecraft:stone", 1)
            .await
            .unwrap();
        let old = rx.recv().await.unwrap();
        let body = encode_creative_slot_body(
            &CreativeSlotRequest {
                slot: 36,
                stack: Some(ItemStack::new(ItemId(1), 5, ValidatedPatch::default()).unwrap()),
            },
            &catalog,
        )
        .unwrap();
        let latest = handle.apply_packet(57, &body, policy()).await.unwrap();
        assert!(!handle.allow_outbound(&old));
        assert!(handle.allow_outbound(&latest));
        service
            .give(other_uuid, other.id(), "minecraft:stone", 2)
            .await
            .unwrap();
        players.tracking_tick().unwrap();
        let equipment = rx.recv().await.unwrap();
        assert_eq!(equipment[0][0], 104);
        assert!(handle.allow_outbound(&equipment));
        let selected = handle.apply_packet(54, &[0, 2], policy()).await.unwrap();
        assert!(!handle.allow_outbound(&latest));
        assert!(handle.allow_outbound(&selected));
    }

    #[tokio::test]
    async fn offhand_swap_uses_authoritative_selected_slot_and_noop_clicks_do_not_write() {
        let directory = tempfile::tempdir().unwrap();
        let catalog = catalog();
        let uuid = Uuid::from_u128(11);
        let players = Players::new(20, 64.0, 159, Arc::new(EntityIds::default()));
        let (player, _rx) = reserve(&players, uuid);
        let service = test_service(
            directory.path().into(),
            Arc::clone(&catalog),
            players,
            20,
            Arc::new(RwLock::new(())),
            Lifecycle::new(),
            test_crafting_data(),
        )
        .unwrap();
        let handle = service.open(uuid, player.id()).await.unwrap();
        let initial_revision = service.store.load(uuid).unwrap().revision;
        handle.session.rate.lock().unwrap().count = 32;
        handle
            .apply_packet(18, &[0, 0, 0, 9, 0, 0, 0, 0], policy())
            .await
            .unwrap();
        assert_eq!(service.store.load(uuid).unwrap().revision, initial_revision);
        let body = encode_creative_slot_body(
            &CreativeSlotRequest {
                slot: 36,
                stack: Some(ItemStack::new(ItemId(1), 5, ValidatedPatch::default()).unwrap()),
            },
            &catalog,
        )
        .unwrap();
        assert!(matches!(
            handle.apply_packet(57, &body, policy()).await,
            Err(InventoryServiceError::RateLimited)
        ));
        handle.session.rate.lock().unwrap().count = 0;
        handle.apply_packet(57, &body, policy()).await.unwrap();
        handle.swap_offhand(policy()).await.unwrap();
        let saved = durable_inventory(&service, uuid);
        assert!(saved.slots()[36].is_none());
        assert_eq!(saved.slots()[45].as_ref().unwrap().count(), 5);
    }

    #[tokio::test]
    async fn retiring_session_keeps_admitted_write_and_blocks_reopen_until_completion() {
        let directory = tempfile::tempdir().unwrap();
        let catalog = catalog();
        let uuid = Uuid::from_u128(12);
        let players = Players::new(20, 64.0, 159, Arc::new(EntityIds::default()));
        let (player, _rx) = reserve(&players, uuid);
        let service = test_service(
            directory.path().into(),
            Arc::clone(&catalog),
            players,
            20,
            Arc::new(RwLock::new(())),
            Lifecycle::new(),
            test_crafting_data(),
        )
        .unwrap();
        let handle = service.open(uuid, player.id()).await.unwrap();
        service.give(uuid, player.id(), "stone", 1).await.unwrap();
        let (ready_tx, ready_rx) = std::sync::mpsc::channel();
        let (release_tx, release_rx) = std::sync::mpsc::channel();
        let stripes = Arc::clone(&service.stripes);
        let blocker = std::thread::spawn(move || {
            let _guard = stripes[stripe(uuid)].lock().unwrap();
            ready_tx.send(()).unwrap();
            let _ = release_rx.recv_timeout(Duration::from_secs(5));
        });
        ready_rx.recv_timeout(Duration::from_secs(2)).unwrap();
        let old_session = Arc::clone(&handle.session);
        let operation_service = Arc::clone(&service);
        let old = tokio::spawn(async move {
            operation_service
                .change(old_session, |inventory, catalog| {
                    grant(inventory, catalog, ItemId(1), 20)
                })
                .await
        });
        tokio::time::timeout(Duration::from_secs(2), async {
            while handle.session.activity.admission.lock().unwrap().active == 0 {
                tokio::task::yield_now().await;
            }
        })
        .await
        .unwrap();
        drop(handle);
        let id = player.id();
        let premature = tokio::time::timeout(Duration::from_secs(2), service.open(uuid, id)).await;
        release_tx.send(()).unwrap();
        blocker.join().unwrap();
        old.await.unwrap().unwrap();
        assert!(matches!(
            premature,
            Ok(Err(InventoryServiceError::Unavailable("duplicate session")))
        ));
        let _new_handle = service.open(uuid, id).await.unwrap();
        let saved = durable_inventory(&service, uuid);
        assert_eq!(saved.slots()[36].as_ref().unwrap().count(), 21);
    }

    #[tokio::test]
    async fn overflowing_give_has_no_partial_effect() {
        let directory = tempfile::tempdir().unwrap();
        let catalog = catalog();
        let uuid = Uuid::from_u128(13);
        let players = Players::new(20, 64.0, 159, Arc::new(EntityIds::default()));
        let (player, _rx) = reserve(&players, uuid);
        let service = test_service(
            directory.path().into(),
            Arc::clone(&catalog),
            players,
            20,
            Arc::new(RwLock::new(())),
            Lifecycle::new(),
            test_crafting_data(),
        )
        .unwrap();
        let handle = service.open(uuid, player.id()).await.unwrap();
        let before = handle.full_sync().await.unwrap();
        let initial_revision = service.store.load(uuid).unwrap().revision;
        assert!(matches!(
            service.give(uuid, player.id(), "stone", 4096).await,
            Err(InventoryServiceError::Limit(_))
        ));
        assert_eq!(handle.full_sync().await.unwrap(), before);
        assert_eq!(service.store.load(uuid).unwrap().revision, initial_revision);
    }

    #[tokio::test]
    async fn durable_conflict_keeps_the_winner_and_closes_stale_session_admission() {
        let directory = tempfile::tempdir().unwrap();
        let catalog = catalog();
        let uuid = Uuid::from_u128(14);
        let players = Players::new(20, 64.0, 159, Arc::new(EntityIds::default()));
        let (player, _rx) = reserve(&players, uuid);
        let service = test_service(
            directory.path().into(),
            catalog,
            players,
            20,
            Arc::new(RwLock::new(())),
            Lifecycle::new(),
            test_crafting_data(),
        )
        .unwrap();
        let handle = service.open(uuid, player.id()).await.unwrap();
        service.give(uuid, player.id(), "stone", 1).await.unwrap();
        let old_revision = handle
            .session
            .inventory
            .lock()
            .unwrap()
            .as_ref()
            .unwrap()
            .0
            .revision;
        let mut winner = service.store.load(uuid).unwrap();
        winner
            .record
            .inventory
            .set_slot(
                &service.catalog,
                36,
                Some(ItemStack::new(ItemId(1), 40, ValidatedPatch::default()).unwrap()),
            )
            .unwrap();
        winner.revision = service
            .store
            .save(uuid, winner.revision, &winner.record)
            .unwrap();
        let result = service.give(uuid, player.id(), "stone", 1).await;
        assert!(matches!(result, Err(error) if crate::managed_tasks::is_cleanup_failure(&error)));
        {
            let current = handle.session.inventory.lock().unwrap();
            let current = current.as_ref().unwrap();
            assert_eq!(current.0.revision, old_revision);
            assert_eq!(current.slots()[36].as_ref().unwrap().count(), 1);
        }
        assert!(handle.full_sync().await.is_err());
        assert!(handle.modes().is_err());
        assert!(handle.held_stack(zerqon_inventory::Hand::Main).is_err());
        assert!(handle.close_and_drain().await.is_err());
        assert_eq!(service.store.load(uuid).unwrap().revision, winner.revision);
        assert_eq!(
            durable_inventory(&service, uuid).slots()[36]
                .as_ref()
                .unwrap()
                .count(),
            40
        );
        drop(handle);
        let reopened = service.open(uuid, player.id()).await.unwrap();
        assert_eq!(
            reopened
                .held_stack(zerqon_inventory::Hand::Main)
                .unwrap()
                .unwrap()
                .count(),
            40
        );
    }
}
