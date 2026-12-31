use super::{BlockInteraction, State, World, block_update, fail_world, stripe, validate_chunk};
use crate::{
    Result,
    holder::Holder,
    managed_tasks::CleanupError,
    player_control::SessionKey,
    player_inventory::{InventoryHandle, MixedInventoryLease},
};
use std::{
    collections::{BTreeMap, BTreeSet},
    sync::{Arc, Mutex},
};
use tokio::sync::{OwnedRwLockWriteGuard, OwnedSemaphorePermit};
use uuid::Uuid;
use zerqon_blocks::{
    Aabb, Bounds, BuildError, Direction, Interaction, Placement, Position, StateId,
};
use zerqon_world::{
    ChunkKey, ChunkWrite, CommitError, DropKey, DropWrite, GenerationPolicy, PlayerKey,
};

mod holders;
#[cfg(test)]
mod tests;
mod uses;
pub(super) use holders::{Tune, chain as shelf_chain};
pub(super) use uses::note_sounds;

#[derive(Clone, Copy, PartialEq, Eq)]
enum Phase {
    Preparing,
    Committing,
    Committed,
    Published,
}

struct BlockEdit {
    key: SessionKey,
    action: BlockInteraction,
    rules: Arc<zerqon_blocks::Catalog>,
    actor_position: crate::players::Position,
    blockers: Vec<Aabb>,
    secondary_use: bool,
    operator: bool,
    /// Where even a bucket does nothing.
    forbidden: super::spawn_guard::Forbidden,
    /// Experience that the broken block gives.
    experience: Arc<std::sync::atomic::AtomicU32>,
    loot_key: DropKey,
    #[cfg(test)]
    after_commit: Option<Box<dyn FnOnce() + Send>>,
}

pub(super) enum ItemAction {
    Bed {
        position: [i32; 3],
    },
    Eat {
        hand: zerqon_inventory::Hand,
        expected: zerqon_inventory::ItemStack,
        slot: usize,
    },
    SetGameMode(crate::game_mode::GameMode),
    OpenMenu {
        position: [i32; 3],
    },
    /// A working station without its block, as a plugin opens it.
    OpenStation {
        block: String,
    },
    /// The goods of a trader, under this title.
    Trade {
        market: Box<zerqon_inventory::Market>,
        title: serde_json::Value,
    },
    /// The goods have changed while the window is open.
    Goods(Box<zerqon_inventory::Market>),
    CloseCurrent,
    /// Empties the inventory of a dead player onto the ground.
    Death,
    RefreshMenu,
    Throw {
        all: bool,
    },
    /// Drops one stack out of the bundle in a hand.
    EmptyBundle {
        hand: zerqon_inventory::Hand,
    },
    Pickup(DropKey),
    /// Opens the hold of a minecart or a boat.
    OpenCargo {
        vehicle: DropKey,
    },
    /// Puts the vehicle in a hand into the world.
    Launch {
        vehicle: Box<crate::vehicles::Vehicle>,
        hand: zerqon_inventory::Hand,
        expected: zerqon_inventory::ItemStack,
    },
    /// Fuels a cart with a furnace, or only turns it around.
    Stoke {
        vehicle: DropKey,
        hand: zerqon_inventory::Hand,
    },
    /// Puts the frame, painting, stand or crystal in a hand into the world.
    Exhibit {
        prop: Box<crate::props::Prop>,
        hand: zerqon_inventory::Hand,
        expected: zerqon_inventory::ItemStack,
    },
    /// Fills the bottle in a hand.
    Bottle {
        hand: zerqon_inventory::Hand,
        expected: zerqon_inventory::ItemStack,
        result: zerqon_inventory::ItemStack,
    },
    /// Dresses a stand, or fills or turns a frame.
    Furnish {
        prop: DropKey,
        hand: zerqon_inventory::Hand,
        height: f64,
    },
    Packet {
        id: i32,
        body: Vec<u8>,
        can_interact: bool,
        anvil: Option<Box<crate::player_inventory::AnvilChange>>,
    },
}
struct ItemEdit {
    bed_danger: bool,
    key: SessionKey,
    action: ItemAction,
    position: crate::players::Position,
    new_key: DropKey,
    rules: Option<Arc<zerqon_blocks::Catalog>>,
    alive: bool,
    tick: u64,
}
enum Operation {
    Block(BlockEdit),
    Item(ItemEdit),
}

/// Own the physical operation and all asynchronous leases outside catch_unwind.
/// Cancelling result delivery cannot release gameplay or inventory admission.
struct OwnedMixedJob {
    world: Arc<World>,
    gameplay: Option<OwnedRwLockWriteGuard<()>>,
    permit: Option<OwnedSemaphorePermit>,
    inventory: Option<MixedInventoryLease>,
    ignition: Option<crate::tnt::IgnitionReservation>,
    drops: Option<crate::item_drops::DropLease>,
    operation: Option<Operation>,
    phase: Phase,
}

impl OwnedMixedJob {
    fn run(mut self) -> Result<()> {
        let operation = self.operation.take().expect("owned mixed operation");
        let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| match operation {
            Operation::Block(operation) => operation.run(
                &self.world,
                self.inventory.as_ref().expect("owned admission"),
                &mut self.phase,
                &mut self.ignition,
                &mut self.drops,
            ),
            Operation::Item(operation) => operation.run(
                &self.world,
                self.inventory.as_ref().expect("owned admission"),
                &mut self.phase,
                self.drops.as_mut().expect("owned item lease"),
            ),
        }));
        let result = match result {
            Ok(result) => result,
            Err(payload) => {
                let cause = payload
                    .downcast_ref::<String>()
                    .map(String::as_str)
                    .or_else(|| payload.downcast_ref::<&str>().copied())
                    .unwrap_or("non-string panic");
                Err(CleanupError(format!("mixed world worker panicked: {cause}")).into())
            }
        };
        let terminal = result.as_ref().err().is_some_and(|error| {
            matches!(self.phase, Phase::Committing | Phase::Committed)
                || crate::managed_tasks::is_cleanup_failure(error.as_ref())
                || self.world.check_health().is_err()
        });
        let cleanup = if terminal {
            Err(format!(
                "mixed world operation failed: {}",
                result.as_ref().unwrap_err()
            ))
        } else {
            Ok(())
        };
        if result.is_ok() {
            self.phase = Phase::Published;
        }
        // Return a typed terminal error so callers cannot send rollback/sync packets.
        let result = if let Err(cause) = &cleanup {
            Err(CleanupError(cause.clone()).into())
        } else {
            result
        };
        self.settle(cleanup);
        result
    }

    fn settle(&mut self, cleanup: std::result::Result<(), String>) {
        if let Err(cause) = &cleanup {
            fail_world(&self.world.failed, &self.world.shutdown);
            if let Some(inventory) = &self.inventory {
                inventory.poison(cause);
            }
        }
        drop(self.operation.take());
        drop(self.permit.take());
        drop(self.gameplay.take());
        drop(self.ignition.take());
        drop(self.drops.take());
        if let Some(inventory) = self.inventory.take() {
            inventory.settle(cleanup);
        }
    }

    fn reject_unsubmitted(mut self) {
        drop(self.operation.take());
        drop(self.permit.take());
        drop(self.gameplay.take());
        drop(self.ignition.take());
        drop(self.drops.take());
        if let Some(inventory) = self.inventory.take() {
            inventory.reject_unsubmitted();
        }
    }
}

impl Drop for OwnedMixedJob {
    fn drop(&mut self) {
        if self.inventory.is_some() {
            self.settle(Err(
                "accepted mixed world operation ended before settling".into()
            ));
        }
    }
}

pub(super) async fn edit_block(
    state: &State,
    uuid: Uuid,
    entity_id: i32,
    inventory: &InventoryHandle,
    action: BlockInteraction,
) -> Result<()> {
    let mined = match &action {
        BlockInteraction::Mined { request, .. } => Some(request.block),
        _ => None,
    };
    let dimension = state.dimension_of(uuid);
    let experience = Arc::default();
    let job = prepare(state, uuid, entity_id, inventory, action, &experience).await?;
    submit(job).await?;
    let amount = experience.load(std::sync::atomic::Ordering::Acquire);
    if let Some(block) = mined
        && amount > 0
    {
        let middle = [block.x, block.y, block.z].map(|axis| f64::from(axis) + 0.5);
        state
            .throwables
            .drop_experience(dimension, middle, amount)?;
    }
    Ok(())
}

pub(super) async fn edit_item(
    state: &State,
    uuid: Uuid,
    entity_id: i32,
    inventory: Option<&InventoryHandle>,
    action: ItemAction,
) -> Result<()> {
    let dimension = state.dimension_of(uuid);
    let world = Arc::clone(state.world_in(dimension).ok_or("World unavailable")?);
    let finishing = matches!(
        &action,
        ItemAction::Packet { id: 19, .. } | ItemAction::CloseCurrent
    );
    let service = state
        .drops_in(dimension)
        .ok_or("Item entities unavailable")?;
    let drops = if finishing {
        service.reserve_cleanup().await?
    } else {
        service.reserve().await?
    };
    if let ItemAction::Pickup(key) = &action
        && drops.item(*key).is_none()
    {
        return Ok(());
    }
    let gameplay = Arc::clone(&state.gameplay).write_owned().await;
    let bed_danger = if let ItemAction::Bed { position } = &action
        && dimension == zerqon_world::Dimension::Overworld
        && let Some(mobs) = &state.mobs
    {
        mobs.unsafe_bed(*position)?
    } else {
        false
    };
    if finishing {
        world.check_health()?;
    } else {
        world.check_available()?;
    }
    let alive = state.players.is_alive(uuid, entity_id)?;
    if !finishing && !matches!(&action, ItemAction::RefreshMenu | ItemAction::Death) && !alive {
        return if matches!(&action, ItemAction::Pickup(_)) {
            Ok(())
        } else {
            Err("Player is dead or no longer connected".into())
        };
    }
    let position = match state
        .players
        .snapshot_of(uuid)?
        .filter(|p| p.id == entity_id)
    {
        Some(player) => player.position,
        None if finishing => state
            .players
            .last_position(uuid, entity_id)?
            .ok_or("Player session ended")?,
        None => return Err("Player session ended".into()),
    };
    let permit = Arc::clone(&world.inflight).acquire_owned().await?;
    let key = SessionKey {
        uuid,
        session_id: entity_id,
    };
    let inventory = if let Some(inventory) = inventory {
        let permit = inventory.reserve_mixed_io().await?;
        inventory.admit_mixed(key, permit)?
    } else {
        let Some(lease) = state
            .inventories
            .as_ref()
            .ok_or("Inventory unavailable")?
            .reserve_passive(uuid, entity_id)
            .await?
        else {
            return Ok(());
        };
        lease
    };
    if !inventory.same_world(&world.store) {
        inventory.reject_unsubmitted();
        return Err("Inventory belongs to another world".into());
    }
    submit(OwnedMixedJob {
        world,
        gameplay: Some(gameplay),
        permit: Some(permit),
        inventory: Some(inventory),
        ignition: None,
        drops: Some(drops),
        operation: Some(Operation::Item(ItemEdit {
            bed_danger,
            key,
            action,
            position,
            new_key: DropKey::new(Uuid::new_v4()),
            rules: state.blocks.clone(),
            alive,
            tick: state.tick.load(std::sync::atomic::Ordering::Relaxed),
        })),
        phase: Phase::Preparing,
    })
    .await
}

mod item;
pub(super) use item::storage_positions;

async fn submit(job: OwnedMixedJob) -> Result<()> {
    let world = Arc::clone(&job.world);
    // try_submit destroys the closure on rejection. Keep ownership recoverable
    // until acceptance, so QueueFull is ordinary rejection rather than abandonment.
    let handoff = Arc::new(Mutex::new(Some(job)));
    let worker_handoff = Arc::clone(&handoff);
    let ticket = match world.workers.try_submit(move || {
        let job = worker_handoff
            .lock()
            .unwrap_or_else(|error| error.into_inner())
            .take()
            .expect("single mixed worker owner");
        Ok(job.run())
    }) {
        Ok(ticket) => ticket,
        Err(error) => {
            if let Some(job) = handoff
                .lock()
                .unwrap_or_else(|error| error.into_inner())
                .take()
            {
                job.reject_unsubmitted();
            }
            return Err(error.into());
        }
    };
    drop(handoff);
    // The waiter owns only result delivery; physical leases stay in the worker.
    tokio::task::spawn_blocking(move || ticket.wait()).await???;
    Ok(())
}

async fn prepare(
    state: &State,
    uuid: Uuid,
    entity_id: i32,
    inventory: &InventoryHandle,
    action: BlockInteraction,
    experience: &Arc<std::sync::atomic::AtomicU32>,
) -> Result<OwnedMixedJob> {
    let dimension = state.dimension_of(uuid);
    let world = Arc::clone(state.world_in(dimension).ok_or("world unavailable")?);
    world.check_available()?;
    let rules = Arc::clone(state.blocks.as_ref().ok_or("block rules unavailable")?);
    // Even a placed block can push others off their support.
    let drops = match state.drops_in(dimension) {
        Some(drops) => Some(drops.reserve().await?),
        None if matches!(&action, BlockInteraction::Place(_)) => None,
        None => return Err("Item entities unavailable".into()),
    };
    let ignition = if matches!(&action, BlockInteraction::Place(_)) {
        match state.tnt_in(dimension) {
            Some(tnt) => Some(tnt.reserve_ignition().await?),
            None => None,
        }
    } else {
        None
    };
    let gameplay = Arc::clone(&state.gameplay).write_owned().await;
    let permit = Arc::clone(&world.inflight).acquire_owned().await?;
    let inventory_permit = inventory.reserve_mixed_io().await?;
    world.check_available()?;
    if !state.players.is_alive(uuid, entity_id)? {
        return Err("Player is dead or no longer connected".into());
    }
    let observers = state.players.snapshots_in(dimension)?;
    let actor_position = observers
        .iter()
        .find(|player| player.uuid == uuid && player.id == entity_id)
        .ok_or("player session is no longer active")?
        .position;
    let secondary_use = state.players.is_sneaking(uuid, entity_id)?;
    let clicked = match &action {
        BlockInteraction::Bucket { .. } => actor_block(actor_position),
        BlockInteraction::Place(request) => request.block,
        BlockInteraction::Break(request)
        | BlockInteraction::Punch(request)
        | BlockInteraction::TakeBook(request)
        | BlockInteraction::Mined { request, .. } => request.block,
    };
    let near = [
        f64::from(clicked.x),
        f64::from(clicked.y),
        f64::from(clicked.z),
    ];
    let mut blockers: Vec<Aabb> = observers
        .iter()
        .filter(|player| !player.spectator)
        .filter_map(|player| {
            let xyz = player.position.xyz;
            let bounds = Aabb {
                min: [xyz[0] - 0.3, xyz[1], xyz[2] - 0.3],
                max: [xyz[0] + 0.3, xyz[1] + 1.8, xyz[2] + 0.3],
            };
            (0..3)
                .all(|axis| {
                    bounds.max[axis] >= near[axis] - 3.0 && bounds.min[axis] <= near[axis] + 4.0
                })
                .then_some(bounds)
        })
        .collect();
    if let Some(mobs) = state.mobs_in(dimension) {
        blockers.extend(mobs.blockers_near(near)?);
    }
    if blockers.len() > 1024 {
        return Err("too many nearby entities for block interaction".into());
    }
    let key = SessionKey {
        uuid,
        session_id: entity_id,
    };
    let forbidden = state.forbidden(uuid, &world);
    let lease = inventory.admit_mixed(key, inventory_permit)?;
    if !lease.same_world(&world.store) {
        lease.reject_unsubmitted();
        return Err("inventory belongs to a different world store".into());
    }
    Ok(OwnedMixedJob {
        world,
        gameplay: Some(gameplay),
        permit: Some(permit),
        inventory: Some(lease),
        ignition,
        drops,
        operation: Some(Operation::Block(BlockEdit {
            key,
            action,
            rules,
            actor_position,
            blockers,
            secondary_use,
            operator: state.is_operator(uuid),
            forbidden,
            experience: Arc::clone(experience),
            loot_key: DropKey::new(Uuid::new_v4()),
            #[cfg(test)]
            after_commit: None,
        })),
        phase: Phase::Preparing,
    })
}
/// Whether a bucket changed the world, not a hand or a tool.
fn own_bucket(action: &BlockInteraction) -> bool {
    matches!(action, BlockInteraction::Bucket { .. })
}
fn actor_block(position: crate::players::Position) -> zerqon_inventory::BlockPosition {
    let [x, y, z] = position.xyz.map(|v| v.floor() as i32);
    zerqon_inventory::BlockPosition { x, y, z }
}

/// The block properties that an item carries to the block it places.
pub(super) fn item_properties(held: &zerqon_inventory::ItemStack) -> BTreeMap<String, String> {
    held.patch()
        .added()
        .values()
        .find_map(|value| match value {
            zerqon_inventory::ComponentValue::BlockState(value) => Some(value.clone()),
            _ => None,
        })
        .unwrap_or_default()
}

impl BlockEdit {
    fn run(
        self,
        world: &World,
        inventory: &MixedInventoryLease,
        phase: &mut Phase,
        ignition: &mut Option<crate::tnt::IgnitionReservation>,
        drops: &mut Option<crate::item_drops::DropLease>,
    ) -> Result<()> {
        world.check_available()?;
        let (clicked, hand) = match &self.action {
            BlockInteraction::Bucket { hand, .. } => (actor_block(self.actor_position), *hand),
            BlockInteraction::Place(request) => (request.block, request.hand),
            BlockInteraction::Break(request)
            | BlockInteraction::Punch(request)
            | BlockInteraction::TakeBook(request)
            | BlockInteraction::Mined { request, .. } => {
                (request.block, zerqon_inventory::Hand::Main)
            }
        };
        let target = Position::new(clicked.x, clicked.y, clicked.z);
        let center = ChunkKey::new(clicked.x.div_euclid(16), clicked.z.div_euclid(16));
        let keys: Vec<_> = (-1..=1)
            .flat_map(|x| (-1..=1).map(move |z| ChunkKey::new(center.x + x, center.z + z)))
            .collect();
        let io = inventory.lock_io()?;
        let lock_ids: BTreeSet<_> = keys.iter().map(|key| stripe(key.x, key.z)).collect();
        let _locks: Vec<_> = lock_ids
            .iter()
            .map(|id| {
                world.stripes[*id]
                    .lock()
                    .map_err(|_| CleanupError("chunk lock poisoned".into()))
            })
            .collect::<std::result::Result<_, _>>()?;
        let mut player = io.lock_player()?;
        let mut reads = world
            .store
            .snapshot_domain(
                &keys,
                &[PlayerKey::new(self.key.uuid)],
                if drops.is_some() {
                    std::slice::from_ref(&self.loot_key)
                } else {
                    &[]
                },
            )
            .map_err(|error| CleanupError(format!("mixed world snapshot failed: {error}")))?;
        player.check_snapshot(&reads.players[0])?;
        let record = &player.current().record;
        let held = match hand {
            zerqon_inventory::Hand::Main => record.inventory.selected_stack(),
            zerqon_inventory::Hand::Off => &record.inventory.slots()[45],
        };
        let chunks: BTreeMap<_, _> = reads
            .chunks
            .iter()
            .filter_map(|snapshot| {
                let key = snapshot.key();
                snapshot
                    .chunk()
                    .cloned()
                    .or_else(|| {
                        (world.store.generation_policy() == GenerationPolicy::NativeFlat)
                            .then(|| Arc::new(world.generate(key.x, key.z)))
                    })
                    .map(|chunk| (key, chunk))
            })
            .collect();
        for chunk in chunks.values() {
            validate_chunk(chunk, &world.data).map_err(|error| {
                CleanupError(format!("mixed world chunk failed validation: {error}"))
            })?;
        }
        let view = |position: Position| {
            chunks
                .get(&ChunkKey::new(
                    position.x.div_euclid(16),
                    position.z.div_euclid(16),
                ))
                .and_then(|chunk| {
                    chunk.get_block(
                        position.x.rem_euclid(16) as u8,
                        position.y,
                        position.z.rem_euclid(16) as u8,
                    )
                })
                .map(StateId)
        };
        let interaction = Interaction {
            eye: [
                self.actor_position.xyz[0],
                self.actor_position.xyz[1] + 1.62,
                self.actor_position.xyz[2],
            ],
            block_range: 5.0,
            creative: record.game_mode == crate::game_mode::GameMode::Creative,
            operator: self.operator && record.game_mode == crate::game_mode::GameMode::Creative,
            bounds: Bounds {
                min: zerqon_blocks::Position::new(
                    -30_000_000,
                    world.dimension.min_y(),
                    -30_000_000,
                ),
                max: zerqon_blocks::Position::new(
                    30_000_000,
                    world.dimension.min_y() + world.dimension.height() as i32 - 1,
                    30_000_000,
                ),
            },
            blockers: &self.blockers,
        };
        let correction_face = match &self.action {
            BlockInteraction::Place(request) => Direction::from_id(request.face as u8),
            BlockInteraction::Break(_)
            | BlockInteraction::Punch(_)
            | BlockInteraction::TakeBook(_)
            | BlockInteraction::Mined { .. }
            | BlockInteraction::Bucket { .. } => None,
        };
        let main_hand = hand == zerqon_inventory::Hand::Main;
        let other = if main_hand {
            &record.inventory.slots()[45]
        } else {
            record.inventory.selected_stack()
        };
        // Sneaking only holds back the block for the sake of an item.
        let secondary_use = self.secondary_use && (held.is_some() || other.is_some());
        let kind = |name: &str| world.data.block_type(name);
        let stored = |at: Position| {
            let key = ChunkKey::new(at.x.div_euclid(16), at.z.div_euclid(16));
            let (x, z) = (at.x.rem_euclid(16) as u8, at.z.rem_euclid(16) as u8);
            let chunk = chunks.get(&key)?;
            let block = self
                .rules
                .state(StateId(chunk.get_block(x, at.y, z)?))
                .ok()?;
            let record = chunk.block_entity(x, at.y, z);
            Holder::read(block.key(), record, inventory.catalog())
        };
        let mut click = uses::Click {
            rules: &self.rules,
            items: inventory.catalog(),
            view: &view,
            target,
            face: correction_face.unwrap_or(Direction::Up),
            hit: [0.5; 3],
            held,
            main_hand,
            other,
            by: self.key.uuid,
            yaw: self.actor_position.yaw,
            hungry: interaction.creative
                || world
                    .players
                    .saved_location(self.key.uuid, self.key.session_id)?
                    .hunger
                    .level
                    < 20,
            kind: &kind,
            creative: interaction.creative,
            hotbar: &record.inventory.slots()[36..45],
            selected: usize::from(record.inventory.selected()),
            kept: &stored,
            book: &inventory.crafting().cooking,
            data: &world.data,
        };
        let mut dice = crate::loot::Dice::random();
        let mut answer: Option<uses::Use> = None;
        let mut ignite_tnt = false;
        let mut lit = false;
        let mut bucket_result = None;
        let mut used_block = false;
        let mut used_hoe = false;
        let plan = (|| -> std::result::Result<zerqon_blocks::EditPlan, BuildError> {
            if let BlockInteraction::Mined {
                expected,
                held: original,
                ..
            } = &self.action
            {
                let expected = self.rules.state(StateId(*expected))?;
                let current = self
                    .rules
                    .state(view(target).ok_or(BuildError::Missing(target))?)?;
                // A random tick can turn off the ore while the player is still
                // mining it. Its material and the tool must still match.
                if original != held
                    || (current.id() != expected.id()
                        && !(expected.redstone_ore() && current.key() == expected.key()))
                {
                    return Err(BuildError::Invalid);
                }
            }
            if matches!(&self.action, BlockInteraction::Break(_)) && !interaction.creative {
                return Err(BuildError::Survival);
            }
            // Adventure players only use blocks: doors, buttons, chests.
            if !record.game_mode.builds()
                && !matches!(
                    &self.action,
                    BlockInteraction::Place(_)
                        | BlockInteraction::Punch(_)
                        | BlockInteraction::TakeBook(_)
                )
            {
                return Err(BuildError::Survival);
            }
            match &self.action {
                BlockInteraction::Bucket { rotation, item, .. } => {
                    if held.as_ref() != Some(item) {
                        return Err(BuildError::Invalid);
                    }
                    let name = &self.rules.item(item.item().0)?.key;
                    let allowed = |plan: &zerqon_blocks::EditPlan| {
                        plan.changes().iter().all(|change| {
                            let Position { x, y, z } = change.position;
                            !self.forbidden.covers([x, y, z])
                        })
                    };
                    if let Some((plan, result)) =
                        self.rules
                            .plan_bucket(&view, &interaction, *rotation, name)?
                    {
                        if allowed(&plan) {
                            bucket_result = Some(result);
                            Ok(plan)
                        } else {
                            Ok(zerqon_blocks::EditPlan::unchanged())
                        }
                    } else if let Some(plan) = self
                        .rules
                        .plan_float(&view, &interaction, *rotation, item.item().0)?
                        .filter(allowed)
                    {
                        Ok(plan)
                    } else {
                        Ok(zerqon_blocks::EditPlan::unchanged())
                    }
                }
                BlockInteraction::Place(request) => {
                    let face = Direction::from_id(request.face as u8).ok_or(BuildError::Invalid)?;
                    if request.hit.iter().any(|value| {
                        !value.is_finite() || (f64::from(*value) - 0.5).abs() >= 1.0000001
                    }) {
                        return Err(BuildError::Invalid);
                    }
                    let clicked = self
                        .rules
                        .state(view(target).ok_or(BuildError::Missing(target))?)?;
                    let placing_on_ore = clicked.redstone_ore()
                        && matches!(held, Some(stack) if self.rules.item_block(stack.item().0)?.is_some());
                    click.hit = request.hit;
                    if !secondary_use
                        && let Some(used) =
                            click.on_block(&mut dice).map_err(|_| BuildError::Invalid)?
                    {
                        let plan =
                            self.rules
                                .plan_set(&view, &interaction, target, &used.changes)?;
                        answer = Some(used);
                        return Ok(plan);
                    }
                    if !secondary_use
                        && !placing_on_ore
                        && let Some(plan) = self.rules.plan_use(&view, &interaction, target)?
                    {
                        used_block = true;
                        return Ok(plan);
                    }
                    let Some(held) = held.as_ref().filter(|_| record.game_mode.builds()) else {
                        return Ok(zerqon_blocks::EditPlan::unchanged());
                    };
                    let item = self.rules.item(held.item().0)?;
                    if matches!(
                        item.key.as_str(),
                        "minecraft:bucket" | "minecraft:lava_bucket" | "minecraft:water_bucket"
                    ) {
                        return Ok(zerqon_blocks::EditPlan::unchanged());
                    }
                    if let Some(used) = click
                        .with_item(&mut dice)
                        .map_err(|_| BuildError::Invalid)?
                    {
                        let plan =
                            self.rules
                                .plan_set(&view, &interaction, target, &used.changes)?;
                        answer = Some(used);
                        return Ok(plan);
                    }
                    if let Some(plan) = self.rules.plan_farm(
                        &view,
                        &interaction,
                        target,
                        face,
                        &item.key,
                        self.loot_key.uuid.as_u128() as u32,
                    )? {
                        used_hoe = item.key.ends_with("_hoe");
                        return Ok(plan);
                    }
                    if item.key.ends_with("_hoe")
                        || item.key == "minecraft:bone_meal"
                        || (inventory.catalog().food(held.item()).is_some()
                            && self.rules.item_block(held.item().0)?.is_none())
                    {
                        return Ok(zerqon_blocks::EditPlan::unchanged());
                    }
                    if crate::ignition_item::is_igniter(inventory.catalog(), held) {
                        if clicked.key() == "minecraft:tnt" {
                            if !world
                                .players
                                .rules()
                                .enabled(super::rules::Rule::TntExplodes)
                            {
                                return Ok(zerqon_blocks::EditPlan::unchanged());
                            }
                            let plan = self.rules.plan_ignite_tnt(&view, &interaction, target)?;
                            ignite_tnt = true;
                            return Ok(plan);
                        }
                        let plan = self.rules.plan_ignite(&view, &interaction, target, face)?;
                        lit = !plan.changes().is_empty();
                        return Ok(plan);
                    }
                    let properties = item_properties(held);
                    let plan = self.rules.plan_placement(
                        &view,
                        &interaction,
                        &Placement {
                            clicked: target,
                            face,
                            local_hit: request.hit,
                            look: [self.actor_position.yaw, self.actor_position.pitch],
                            item: held.item().0,
                            secondary_use,
                            properties: &properties,
                        },
                    )?;
                    if item.key == "minecraft:powder_snow_bucket" {
                        bucket_result = Some("minecraft:bucket");
                    }
                    Ok(plan)
                }
                BlockInteraction::Punch(_) | BlockInteraction::TakeBook(_) => {
                    let used = if matches!(self.action, BlockInteraction::Punch(_)) {
                        click.punch(&mut dice)
                    } else {
                        click.take_book()
                    };
                    let used = used.map_err(|_| BuildError::Invalid)?.unwrap_or_default();
                    let plan = self
                        .rules
                        .plan_set(&view, &interaction, target, &used.changes)?;
                    answer = Some(used);
                    Ok(plan)
                }
                BlockInteraction::Break(_) | BlockInteraction::Mined { .. } => {
                    let silk = held.as_ref().is_some_and(|stack| {
                        crate::loot::level(inventory.catalog(), stack, "minecraft:silk_touch")
                            .is_ok_and(|level| level > 0)
                    });
                    self.rules.plan_harvest(
                        &view,
                        &interaction,
                        target,
                        held.as_ref().map(|stack| stack.item().0),
                        !interaction.creative
                            && !silk
                            && world.dimension != zerqon_world::Dimension::Nether,
                    )
                }
            }
        })();
        // The client can predict either the clicked block or its neighbor.
        // Correct the unchanged half before the sequence ACK, even on a
        // successful merge. Changed cells already have authoritative updates.
        let correct_prediction = |changes: &[zerqon_blocks::BlockChange]| -> Result<()> {
            let corrections = std::iter::once(target)
                .chain(correction_face.and_then(|face| target.relative(face)))
                .filter(|position| !changes.iter().any(|change| change.position == *position))
                .filter_map(|position| {
                    view(position).map(|state| {
                        bytes::Bytes::from(block_update(
                            position.x, position.y, position.z, state.0,
                        ))
                    })
                })
                .collect::<Vec<_>>();
            if !corrections.is_empty() {
                world.players.dispatch_batches(vec![(
                    self.key.uuid,
                    self.key.session_id,
                    corrections,
                )])?;
            }
            Ok(())
        };
        let plan = match plan {
            Ok(plan) => plan,
            Err(error) => {
                correct_prediction(&[])?;
                return Err(error.into());
            }
        };
        if plan.changes().is_empty() && !answer.as_ref().is_some_and(uses::Use::acts) {
            if correction_face.is_some() {
                correct_prediction(&[])?;
            }
            return Ok(());
        }
        let mut drop_writes = Vec::new();
        let mut noises = Vec::new();
        let mut meal = None;
        let answered = answer.is_some();
        let deeds = {
            let done = uses::Done {
                action: &self.action,
                held: held.as_ref(),
                plan: &plan,
                answer: answer.as_ref(),
                switched: used_block,
                tool: used_hoe || lit || ignite_tnt,
                filled: bucket_result.filter(|_| own_bucket(&self.action)),
                creative: interaction.creative,
                dimension: world.dimension,
            };
            done.deeds(&self.rules, inventory.catalog(), target, &view)?
        };
        let mut tune = None;
        let mut stored_items = Vec::new();
        let mut after = if let Some(mut used) = answer {
            noises.append(&mut used.noises);
            tune = used.tune;
            stored_items.append(&mut used.records);
            let block = [target.x, target.y, target.z];
            for spill in used.spill.drain(..) {
                let rules = world.players.rules();
                if !spill.always && !rules.enabled(super::rules::Rule::BlockDrops) {
                    continue;
                }
                let key = DropKey::new(Uuid::new_v4());
                let lease = drops.as_mut().ok_or("Item reservation missing")?;
                drop_writes.push(lease.stage(key, spill.record(key, block))?);
            }
            let mut next = record.clone();
            for rest in used.settle(&mut next, inventory.catalog(), hand, interaction.creative)? {
                let key = DropKey::new(Uuid::new_v4());
                let item =
                    crate::item_drops::thrown_record(key, rest, self.actor_position, self.key.uuid);
                let lease = drops.as_mut().ok_or("Item reservation missing")?;
                drop_writes.push(lease.stage(key, item)?);
            }
            if used.ate_cake {
                let mut location = world
                    .players
                    .saved_location(self.key.uuid, self.key.session_id)?;
                location.hunger.eat_cake();
                meal = Some(location.clone());
                next.location = Some(location);
            }
            used.pays().then_some(next)
        } else if let Some(result) = bucket_result {
            let mut next = record.clone();
            let catalog = inventory.catalog();
            let original = held.as_ref().ok_or("Missing bucket")?;
            let result = zerqon_inventory::ItemStack::new(
                catalog.item_id(result).ok_or("Missing bucket item")?,
                1,
                Default::default(),
            )?;
            let index = match hand {
                zerqon_inventory::Hand::Main => 36 + usize::from(next.inventory.selected()),
                zerqon_inventory::Hand::Off => 45,
            };
            let policy = zerqon_inventory::InventoryPolicy {
                creative: interaction.creative,
                can_interact: true,
                allow_drops: true,
            };
            if !interaction.creative && original.count() == 1 {
                next.inventory
                    .set_slot(catalog, index as i16, Some(result))?;
            } else if !interaction.creative
                || (inventory.catalog().item(original.item())?.key == "minecraft:bucket"
                    && !next.inventory.slots()[9..]
                        .iter()
                        .flatten()
                        .any(|stack| stack.item() == result.item()))
            {
                if !interaction.creative {
                    next.inventory.set_slot(
                        catalog,
                        index as i16,
                        Some(original.with_count(original.count() - 1)?),
                    )?;
                }
                if let Some(remainder) = next
                    .inventory
                    .insert_pickup(catalog, &result, policy)?
                    .remainder
                {
                    drop_writes.push(
                        drops
                            .as_mut()
                            .ok_or("Bucket item reservation missing")?
                            .stage(
                                self.loot_key,
                                crate::item_drops::thrown_record(
                                    self.loot_key,
                                    remainder,
                                    self.actor_position,
                                    self.key.uuid,
                                ),
                            )?,
                    );
                }
            }
            Some(next)
        } else if ignite_tnt || lit {
            if ignite_tnt {
                ignition
                    .as_mut()
                    .ok_or("TNT simulation unavailable")?
                    .stage([target.x, target.y, target.z])?;
            }
            let old = held.as_ref().ok_or("ignition item disappeared")?;
            let replacement = crate::ignition_item::after_ignition(
                inventory.catalog(),
                old,
                interaction.creative,
            )?;
            if &replacement != held {
                let mut next = record.clone();
                let slot = match hand {
                    zerqon_inventory::Hand::Main => 36 + i16::from(next.inventory.selected()),
                    zerqon_inventory::Hand::Off => 45,
                };
                next.inventory.creative_set(
                    inventory.catalog(),
                    &zerqon_inventory::CreativeSlotRequest {
                        slot,
                        stack: replacement,
                    },
                    zerqon_inventory::InventoryPolicy {
                        creative: true,
                        can_interact: true,
                        allow_drops: false,
                    },
                )?;
                Some(next)
            } else {
                None
            }
        } else if !interaction.creative && !used_block {
            let mut next = record.clone();
            let slot = match hand {
                zerqon_inventory::Hand::Main => 36 + i16::from(next.inventory.selected()),
                zerqon_inventory::Hand::Off => 45,
            };
            let replacement = match &self.action {
                BlockInteraction::Place(_) | BlockInteraction::Bucket { .. } => {
                    let stack = held.as_ref().ok_or("No held block")?;
                    if used_hoe {
                        crate::ignition_item::wear_tool(inventory.catalog(), stack)?
                    } else if stack.count() > 1 {
                        Some(stack.with_count(stack.count() - 1)?)
                    } else {
                        None
                    }
                }
                BlockInteraction::Mined { expected, .. } => {
                    let block = self.rules.state(StateId(*expected))?;
                    let digger = crate::mining::Digger::STANDING;
                    let profile = crate::mining::profile(block, held, inventory.catalog(), digger)?;
                    match held {
                        Some(stack) if profile.wear > 0 => crate::ignition_item::wear_item(
                            inventory.catalog(),
                            stack,
                            profile.wear,
                        )?,
                        _ => held.clone(),
                    }
                }
                BlockInteraction::Break(_)
                | BlockInteraction::Punch(_)
                | BlockInteraction::TakeBook(_) => {
                    return Err("Survival mining requires a completed dig".into());
                }
            };
            next.inventory.creative_set(
                inventory.catalog(),
                &zerqon_inventory::CreativeSlotRequest {
                    slot,
                    stack: replacement,
                },
                zerqon_inventory::InventoryPolicy {
                    creative: true,
                    can_interact: true,
                    allow_drops: false,
                },
            )?;
            Some(next)
        } else {
            None
        };
        let breaks = matches!(
            &self.action,
            BlockInteraction::Break(_) | BlockInteraction::Mined { .. }
        );
        for change in plan.changes() {
            let own = change.position == target;
            let taken = own && (used_block || answered || lit || ignite_tnt)
                || !breaks && plan.target() == Some(change.position);
            let state = self.rules.state(change.expected)?;
            let left = self.rules.state(change.replacement)?;
            let nest = own && breaks && state.key() == left.key();
            let washed = matches!(
                left.key(),
                "minecraft:water" | "minecraft:lava" | "minecraft:bubble_column"
            ) && !matches!(state.key(), "minecraft:water" | "minecraft:lava");
            // Emptied and filled cells of a bucket keep or lose only fluid.
            let filled = own_bucket(&self.action) && state.has_fluid();
            if used_block {
                let states = [change.expected.0, change.replacement.0];
                let at = [change.position.x, change.position.y, change.position.z];
                noises.extend(super::noise::Noise::switched(
                    &self.rules,
                    at,
                    states,
                    Some(self.key.uuid),
                ));
            }
            if taken || filled || state.is_air() || !(left.is_air() || washed || nest) {
                continue;
            }
            let pos = [change.position.x, change.position.y, change.position.z];
            noises.push(super::noise::Noise::destroyed(
                pos,
                change.expected.0,
                (own && breaks).then_some(self.key.uuid),
            ));
            let tool = if own && breaks { held } else { &None };
            if own && breaks {
                let BlockInteraction::Mined { loot, .. } = &self.action else {
                    continue;
                };
                let digger = crate::mining::Digger::STANDING;
                let profile = crate::mining::profile(state, held, inventory.catalog(), digger)?;
                if !loot || !profile.harvests {
                    continue;
                }
                let silk = match held {
                    Some(stack) => {
                        crate::loot::level(inventory.catalog(), stack, "minecraft:silk_touch")? > 0
                    }
                    None => false,
                };
                let mut dice = crate::loot::Dice::new(self.loot_key.uuid.as_u64_pair().1);
                self.experience.store(
                    crate::loot::block_experience(state.key(), silk, &mut dice),
                    std::sync::atomic::Ordering::Release,
                );
            } else if interaction.creative
                && breaks
                && self
                    .rules
                    .state(view(target).ok_or(BuildError::Missing(target))?)?
                    .same_body(state)
            {
                // Creative players take doors, beds and pistons apart silently.
                continue;
            } else if matches!(&self.action, BlockInteraction::Mined { loot: false, .. }) {
                continue;
            }
            let beside = |offset: [i32; 3]| {
                let position = Position::new(
                    change.position.x + offset[0],
                    change.position.y + offset[1],
                    change.position.z + offset[2],
                );
                // The block falls apart after its neighbor is gone.
                let replaced = plan
                    .changes()
                    .iter()
                    .find(|other| !own && other.position == position)
                    .map(|other| other.replacement);
                self.rules.state(replaced.or_else(|| view(position))?).ok()
            };
            let cause = crate::loot::Cause {
                items: inventory.catalog(),
                block: Some(state),
                beside: &beside,
                tool,
                explosion: None,
                by_entity: own && breaks,
                scene: Default::default(),
            };
            let mut dice = crate::loot::Dice::random();
            let mut stacks = crate::loot::block_drops(&self.rules, &cause, &mut dice)?;
            let shatters = own
                && breaks
                && state.key() == crate::decor::POT
                && match held {
                    Some(stack) => shatters_pots(inventory.catalog(), stack)?,
                    None => false,
                };
            if shatters {
                let (x, z) = (pos[0].rem_euclid(16) as u8, pos[2].rem_euclid(16) as u8);
                let record = chunks
                    .get(&crate::menus::chunk_key(pos))
                    .and_then(|chunk| chunk.block_entity(x, pos[1], z));
                stacks = crate::decor::Decor::sherds(record, inventory.catalog())?;
            }
            let kept = crate::decor::keeps_item(state.key())
                .then(|| {
                    let record = chunks
                        .get(&ChunkKey::new(pos[0].div_euclid(16), pos[2].div_euclid(16)))?
                        .block_entity(
                            pos[0].rem_euclid(16) as u8,
                            pos[1],
                            pos[2].rem_euclid(16) as u8,
                        )?;
                    crate::decor::Decor::item(record, inventory.catalog())
                })
                .flatten();
            if !world
                .players
                .rules()
                .enabled(super::rules::Rule::BlockDrops)
            {
                continue;
            }
            let record = crate::menus::container_block(state.key())
                .then(|| {
                    let (x, z) = (pos[0].rem_euclid(16) as u8, pos[2].rem_euclid(16) as u8);
                    chunks
                        .get(&crate::menus::chunk_key(pos))?
                        .block_entity(x, pos[1], z)
                })
                .flatten();
            for mut stack in stacks {
                if let Some(kept) = &kept
                    && kept.item() == stack.item()
                {
                    stack = kept.clone();
                }
                if let Some(record) = record
                    && inventory.catalog().item(stack.item())?.key == state.key()
                {
                    let place = (world.store.uuid()?, pos);
                    let items = inventory.catalog();
                    stack = crate::carried::taken(stack, state.key(), record, place, items)?;
                }
                let key = DropKey::new(Uuid::new_v4());
                let item = crate::item_drops::mined_record(key, stack, pos);
                let Some(drops) = drops.as_mut() else {
                    continue;
                };
                drop_writes.push(drops.stage(key, item)?);
            }
        }
        let tool = match held {
            Some(stack) => inventory.catalog().item(stack.item())?.key.as_str(),
            None => "",
        };
        // Everybody hears tools, but the player's own client was faster.
        let worked = if used_hoe {
            Some(("item.hoe.till", 1.0, Some(self.key.uuid)))
        } else if lit && tool == "minecraft:fire_charge" {
            let pitch = 1.0 + (dice.unit() - dice.unit()) as f32 * 0.2;
            Some(("item.firecharge.use", pitch, None))
        } else if lit {
            let pitch = 0.8 + dice.unit() as f32 * 0.4;
            Some(("item.flintandsteel.use", pitch, Some(self.key.uuid)))
        } else {
            None
        };
        if let Some((name, pitch, except)) = worked {
            noises.push(super::noise::Noise::sound(
                name,
                super::noise::BLOCK_SOUNDS,
                [target.x, target.y, target.z],
                [1.0, pitch],
                except,
            ));
        }
        if let (BlockInteraction::Place(_), Some(placed)) = (&self.action, plan.target())
            && let Some(change) = plan
                .changes()
                .iter()
                .find(|change| change.position == placed)
            && bucket_result.is_none()
        {
            noises.push(super::noise::Noise::placed(
                self.rules.state(change.replacement)?,
                [placed.x, placed.y, placed.z],
                self.key.uuid,
            ));
        }
        if let (Some(result), Some(change)) = (bucket_result, plan.changes().first()) {
            let from = self.rules.state(change.expected)?.key();
            let to = self.rules.state(change.replacement)?.key();
            let sound = match (result, from, to) {
                ("minecraft:bucket", _, "minecraft:lava") => "item.bucket.empty_lava",
                ("minecraft:bucket", _, "minecraft:powder_snow") => "item.bucket.empty_powder_snow",
                ("minecraft:bucket", ..) => "item.bucket.empty",
                ("minecraft:lava_bucket", ..) => "item.bucket.fill_lava",
                ("minecraft:powder_snow_bucket", ..) => "item.bucket.fill_powder_snow",
                _ => "item.bucket.fill",
            };
            let at = change.position;
            noises.push(super::noise::Noise::sound(
                sound,
                super::noise::BLOCK_SOUNDS,
                [at.x, at.y, at.z],
                [1.0, 1.0],
                Some(self.key.uuid),
            ));
        }
        let read_keys: BTreeSet<_> = plan
            .reads()
            .iter()
            .map(|(position, _)| {
                ChunkKey::new(position.x.div_euclid(16), position.z.div_euclid(16))
            })
            .chain(stored_items.iter().map(|(position, _)| {
                ChunkKey::new(position.x.div_euclid(16), position.z.div_euclid(16))
            }))
            .collect();
        reads
            .chunks
            .retain(|snapshot| read_keys.contains(&snapshot.key()));
        let mut changed = BTreeMap::new();
        let mut shown: Vec<crate::edit_packets::ChunkUpdate> = Vec::new();
        for change in plan.changes() {
            let key = ChunkKey::new(
                change.position.x.div_euclid(16),
                change.position.z.div_euclid(16),
            );
            let chunk = changed.entry(key).or_insert_with(|| {
                (**chunks
                    .get(&key)
                    .expect("planner read set includes every changed chunk"))
                .clone()
            });
            let old = self.rules.state(change.expected)?.key();
            let new = self.rules.state(change.replacement)?.key();
            let x = change.position.x.rem_euclid(16) as u8;
            let z = change.position.z.rem_euclid(16) as u8;
            // A chest of copper keeps its items when it is waxed or scraped.
            let stays = crate::menus::container_block(old)
                && crate::menus::storage_kind(old) == crate::menus::storage_kind(new);
            if old != new && !stays {
                if crate::menus::container_block(old)
                    && chunk.block_entity(x, change.position.y, z).is_none()
                    && (!crate::menus::late_container(old) || world.existing_only())
                {
                    return Err(
                        "This container has no item record; its imported contents are unavailable"
                            .into(),
                    );
                }
                if let Some(holder) = chunk
                    .block_entity(x, change.position.y, z)
                    .and_then(|kept| Holder::read(old, Some(kept), inventory.catalog()))
                {
                    let at = [change.position.x, change.position.y, change.position.z];
                    for stack in holder.slots.into_iter().flatten() {
                        let key = DropKey::new(Uuid::new_v4());
                        let item = crate::item_drops::mined_record(key, stack, at);
                        let lease = drops
                            .as_mut()
                            .ok_or("Stored items require an item reservation")?;
                        drop_writes.push(lease.stage(key, item)?);
                    }
                }
                if !crate::menus::container_block(old) {
                    chunk.set_block_entity(x, change.position.y, z, None)?;
                }
                if new == crate::decor::BEACON {
                    let record = crate::decor::idle_beacon()?;
                    chunk.set_block_entity(x, change.position.y, z, Some(record))?;
                }
                if crate::decor::keeps_item(new)
                    && let (BlockInteraction::Place(_), Some(stack)) = (&self.action, held)
                    && let Some(decor) = crate::decor::Decor::of_item(stack, inventory.catalog())?
                {
                    let record = decor.encode()?;
                    if let Some(kind) = world.data.block_entity_type(change.replacement.0) {
                        let at = [change.position.x, change.position.y, change.position.z];
                        let packet = crate::decor::update_packet(at, kind, Some(&record));
                        shown.push(((key.x, key.z), packet.into()));
                    }
                    chunk.set_block_entity(x, change.position.y, z, Some(record))?;
                }
                if let Some(payload) = chunk
                    .block_entity(x, change.position.y, z)
                    .filter(|_| crate::menus::container_block(old))
                {
                    let (stacks, mut cooking) = crate::menus::decode_container_state(
                        payload,
                        world.store.uuid()?,
                        [change.position.x, change.position.y, change.position.z],
                        old,
                        inventory.catalog(),
                    )?;
                    if let Some(progress) = &mut cooking {
                        let xp = progress.claim_experience(
                            &inventory.crafting().cooking,
                            self.loot_key.uuid.as_u128() as u64,
                        )?;
                        if xp > 0 {
                            let next = after.get_or_insert_with(|| record.clone());
                            next.experience = next
                                .experience
                                .checked_add(xp)
                                .filter(|value| *value <= i32::MAX as u32)
                                .ok_or("Player experience limit exceeded")?;
                        }
                    }
                    let boxed = crate::menus::storage_kind(old) == Some(crate::menus::SHULKER_BOX);
                    let mut fallen: Vec<_> = stacks.into_iter().flatten().collect();
                    if boxed {
                        // Mining already gave the box with its items. Creative
                        // players get it only if there is something in it.
                        let lost = !interaction.creative
                            || !matches!(self.action, BlockInteraction::Break(_))
                            || fallen.is_empty();
                        fallen.clear();
                        if !lost {
                            let items = inventory.catalog();
                            let item = items.item_id(old).ok_or("unknown shulker box")?;
                            let at = [change.position.x, change.position.y, change.position.z];
                            fallen.push(crate::carried::taken(
                                zerqon_inventory::ItemStack::new(item, 1, Default::default())?,
                                old,
                                payload,
                                (world.store.uuid()?, at),
                                items,
                            )?);
                        }
                    }
                    for stack in fallen {
                        let key = DropKey::new(Uuid::new_v4());
                        drop_writes.push(
                            drops
                                .as_mut()
                                .ok_or("Container contents require an item reservation")?
                                .stage(
                                    key,
                                    crate::item_drops::mined_record(
                                        key,
                                        stack,
                                        [change.position.x, change.position.y, change.position.z],
                                    ),
                                )?,
                        );
                    }
                    chunk.set_block_entity(x, change.position.y, z, None)?;
                }
                if crate::menus::container_block(new) {
                    let place = (
                        world.store.uuid()?,
                        [change.position.x, change.position.y, change.position.z],
                    );
                    let payload = match (&self.action, held) {
                        (BlockInteraction::Place(_), Some(stack)) => {
                            crate::carried::placed(stack, new, place, inventory.catalog())?
                        }
                        _ => crate::menus::empty_container(place.0, place.1, new)?,
                    };
                    chunk.set_block_entity(x, change.position.y, z, Some(payload))?;
                }
            }
            chunk.set_block(
                change.position.x.rem_euclid(16) as u8,
                change.position.y,
                change.position.z.rem_euclid(16) as u8,
                change.replacement.0,
            )?;
        }
        for (at, holder) in stored_items {
            let key = ChunkKey::new(at.x.div_euclid(16), at.z.div_euclid(16));
            let chunk = changed
                .entry(key)
                .or_insert_with(|| (**chunks.get(&key).expect("a stored block was read")).clone());
            let (x, z) = (at.x.rem_euclid(16) as u8, at.z.rem_euclid(16) as u8);
            let kept = holder.encode(inventory.catalog())?;
            let block = chunk.get_block(x, at.y, z);
            if let Some(kind) = block.and_then(|id| world.data.block_entity_type(id)) {
                let packet = crate::decor::update_packet([at.x, at.y, at.z], kind, Some(&kept));
                shown.push(((key.x, key.z), packet.into()));
            }
            // A block without items or numbers needs no record.
            let blank = block
                .and_then(|id| self.rules.state(StateId(id)).ok())
                .and_then(|state| Holder::empty(state.key()))
                .is_some_and(|empty| empty == holder);
            let kept = (!blank).then_some(kept);
            chunk.set_block_entity(x, at.y, z, kept)?;
        }
        let writes: Vec<_> = changed
            .into_iter()
            .map(|(key, chunk)| ChunkWrite {
                key,
                replacement: Arc::new(chunk),
            })
            .collect();
        if !drop_writes.is_empty() {
            let drop_keys: Vec<_> = drop_writes.iter().map(|write| write.key).collect();
            let keys: Vec<_> = reads.chunks.iter().map(|read| read.key()).collect();
            reads =
                world
                    .store
                    .snapshot_domain(&keys, &[PlayerKey::new(self.key.uuid)], &drop_keys)?;
            if reads.drops.iter().any(|read| read.revision() != 0) {
                return Err("New item identity already exists".into());
            }
        }
        let prepared_player = after
            .map(|record| player.prepare_after(record))
            .transpose()?;
        let updates: Vec<_> = plan
            .changes()
            .iter()
            .map(|change| {
                let p = change.position;
                crate::edit_packets::block_change([p.x, p.y, p.z], change.replacement.0)
            })
            .chain(shown)
            .collect();
        let tell = || {
            for deed in deeds {
                world.players.deeds.tell(self.key.uuid, deed);
            }
        };
        if writes.is_empty() && prepared_player.is_none() && drop_writes.is_empty() {
            tell();
            // A bell or a note only sounds. There is nothing to store.
            world.make_noise(&noises)?;
            if correction_face.is_some() {
                correct_prediction(&[])?;
            }
            return Ok(());
        }
        *phase = Phase::Committing;
        let player_writes = prepared_player
            .as_ref()
            .map(|change| std::slice::from_ref(change.write()))
            .unwrap_or(&[]);
        let receipt = match world.store.commit_domain(
            Uuid::new_v4(),
            &reads,
            &writes,
            player_writes,
            &drop_writes,
        ) {
            Ok(receipt) => {
                *phase = Phase::Committed;
                receipt
            }
            Err(error @ (CommitError::Conflict | CommitError::Indeterminate { .. })) => {
                return Err(CleanupError(format!("mixed world commit failed: {error}")).into());
            }
            Err(error) => {
                *phase = Phase::Preparing;
                return Err(error.into());
            }
        };
        let inventory_publication = prepared_player.map(|change| change.publish(receipt.revision));
        if let Some(meal) = meal {
            world
                .players
                .apply_meal(self.key.uuid, self.key.session_id, meal)?;
        }
        if matches!(self.action, BlockInteraction::Mined { .. }) && !interaction.creative {
            world
                .players
                .exhaust(self.key.uuid, self.key.session_id, 0.005)?;
        }
        #[cfg(test)]
        if let Some(after_commit) = self.after_commit {
            after_commit();
        }
        {
            let mut cache = world
                .cache
                .lock()
                .map_err(|_| "world edit committed but cache publication failed")?;
            for write in writes {
                cache.insert(write.replacement);
            }
            world.fluids.changed(
                &world.data,
                &mut cache,
                plan.changes().iter().map(|change| {
                    let p = change.position;
                    ([p.x, p.y, p.z], change.replacement.0)
                }),
            )?;
            world.redstone.changed(
                &mut cache,
                plan.changes().iter().map(|change| {
                    let p = change.position;
                    ([p.x, p.y, p.z], change.expected.0, change.replacement.0)
                }),
            )?;
            for change in plan.changes() {
                let p = change.position;
                world.gravity.changed([p.x, p.y, p.z]);
            }
        }
        if let Some(tune) = tune {
            world.redstone.tune([target.x, target.y, target.z], tune)?;
        }
        // Every in-memory projection is now ready; only now may success updates escape.
        tell();
        world.players.send_chunk_updates(&updates)?;
        world.make_noise(&noises)?;
        if correction_face.is_some() {
            correct_prediction(plan.changes())?;
        }
        let mut lighting = super::relight::Changes::default();
        for change in plan.changes() {
            let pos = change.position;
            lighting.record(
                world.dimension,
                [pos.x, pos.y, pos.z],
                change.expected.0,
                change.replacement.0,
            );
        }
        world.light_queue.submit(lighting, &world.players)?;
        if let Some(publication) = inventory_publication {
            publication.enqueue()?;
        }
        if ignite_tnt {
            ignition
                .take()
                .ok_or("TNT ignition reservation disappeared")?
                .publish()?;
        }
        if !drop_writes.is_empty() {
            drops
                .as_mut()
                .ok_or("Committed item reservation disappeared")?
                .publish_new(receipt.revision)?;
        }
        Ok(())
    }
}

/// Tools break a pot into its sherds unless they are careful.
fn shatters_pots(
    items: &zerqon_inventory::ItemCatalog,
    tool: &zerqon_inventory::ItemStack,
) -> Result<bool> {
    let name = &items.item(tool.item())?.key;
    let hard = ["_sword", "_axe", "_pickaxe", "_shovel", "_hoe"]
        .iter()
        .any(|kind| name.ends_with(kind))
        || matches!(name.as_str(), "minecraft:trident" | "minecraft:mace");
    Ok(hard && crate::loot::level(items, tool, "minecraft:silk_touch")? == 0)
}
