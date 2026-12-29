use super::{BlockInteraction, State, World, block_update, fail_world, stripe, validate_chunk};
use crate::{
    Result,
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

#[cfg(test)]
mod tests;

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
    CloseCurrent,
    RefreshMenu,
    Throw {
        all: bool,
    },
    Pickup(DropKey),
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
    let job = prepare(state, uuid, entity_id, inventory, action).await?;
    submit(job).await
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
    if !finishing && !matches!(&action, ItemAction::RefreshMenu) && !alive {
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
) -> Result<OwnedMixedJob> {
    let dimension = state.dimension_of(uuid);
    let world = Arc::clone(state.world_in(dimension).ok_or("world unavailable")?);
    world.check_available()?;
    let rules = Arc::clone(state.blocks.as_ref().ok_or("block rules unavailable")?);
    let drops = if matches!(
        &action,
        BlockInteraction::Mined { .. }
            | BlockInteraction::Break(_)
            | BlockInteraction::Bucket { .. }
    ) {
        Some(
            state
                .drops_in(dimension)
                .ok_or("Item entities unavailable")?
                .reserve()
                .await?,
        )
    } else {
        None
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
        BlockInteraction::Break(request) | BlockInteraction::Mined { request, .. } => request.block,
    };
    let near = [
        f64::from(clicked.x),
        f64::from(clicked.y),
        f64::from(clicked.z),
    ];
    let mut blockers: Vec<Aabb> = observers
        .iter()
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
            loot_key: DropKey::new(Uuid::new_v4()),
            #[cfg(test)]
            after_commit: None,
        })),
        phase: Phase::Preparing,
    })
}
fn actor_block(position: crate::players::Position) -> zerqon_inventory::BlockPosition {
    let [x, y, z] = position.xyz.map(|v| v.floor() as i32);
    zerqon_inventory::BlockPosition { x, y, z }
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
            BlockInteraction::Break(request) | BlockInteraction::Mined { request, .. } => {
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
            | BlockInteraction::Mined { .. }
            | BlockInteraction::Bucket { .. } => None,
        };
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
            match &self.action {
                BlockInteraction::Bucket { rotation, item, .. } => {
                    if held.as_ref() != Some(item) {
                        return Err(BuildError::Invalid);
                    }
                    let name = &self.rules.item(item.item().0)?.key;
                    if let Some((plan, result)) =
                        self.rules
                            .plan_bucket(&view, &interaction, *rotation, name)?
                    {
                        bucket_result = Some(result);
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
                    if !self.secondary_use
                        && !placing_on_ore
                        && let Some(plan) = self.rules.plan_use(&view, &interaction, target)?
                    {
                        used_block = true;
                        return Ok(plan);
                    }
                    let Some(held) = held.as_ref() else {
                        return Ok(zerqon_blocks::EditPlan::unchanged());
                    };
                    let item = self.rules.item(held.item().0)?;
                    if matches!(
                        item.key.as_str(),
                        "minecraft:bucket" | "minecraft:lava_bucket" | "minecraft:water_bucket"
                    ) {
                        return Ok(zerqon_blocks::EditPlan::unchanged());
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
                        || zerqon_blocks::Catalog::farm_item(&item.key)
                        || (inventory.catalog().food(held.item()).is_some()
                            && self.rules.item_block(held.item().0)?.is_none())
                    {
                        return Ok(zerqon_blocks::EditPlan::unchanged());
                    }
                    if crate::ignition_item::is_igniter(inventory.catalog(), held) {
                        if clicked.key() == "minecraft:tnt" {
                            let plan = self.rules.plan_ignite_tnt(&view, &interaction, target)?;
                            ignite_tnt = true;
                            return Ok(plan);
                        }
                        let plan = self.rules.plan_ignite(&view, &interaction, target, face)?;
                        lit = !plan.changes().is_empty();
                        return Ok(plan);
                    }
                    let mut properties = held
                        .patch()
                        .added()
                        .values()
                        .find_map(|value| match value {
                            zerqon_inventory::ComponentValue::BlockState(value) => {
                                Some(value.clone())
                            }
                            _ => None,
                        })
                        .unwrap_or_default();
                    let facing = match ((self.actor_position.yaw as f64 / 90.0 + 0.5).floor()
                        as i64)
                        .rem_euclid(4)
                    {
                        0 => Direction::South,
                        1 => Direction::West,
                        2 => Direction::North,
                        _ => Direction::East,
                    };
                    if matches!(
                        item.key.as_str(),
                        "minecraft:barrel"
                            | "minecraft:piston"
                            | "minecraft:sticky_piston"
                            | "minecraft:observer"
                    ) && !properties.contains_key("facing")
                    {
                        let pitch = self.actor_position.pitch.to_radians();
                        let yaw = self.actor_position.yaw.to_radians();
                        let horizontal = yaw.sin().abs().max(yaw.cos().abs()) * pitch.cos().abs();
                        let look = if pitch.sin().abs() <= horizontal {
                            facing
                        } else if pitch.sin() > 0.0 {
                            Direction::Down
                        } else {
                            Direction::Up
                        };
                        let direction = if item.key == "minecraft:observer" {
                            look
                        } else {
                            look.opposite()
                        };
                        properties.insert("facing".into(), direction.name().into());
                    }
                    let plan = self.rules.plan_placement(
                        &view,
                        &interaction,
                        &Placement {
                            clicked: target,
                            face,
                            local_hit: request.hit,
                            facing,
                            item: held.item().0,
                            secondary_use: self.secondary_use,
                            properties: &properties,
                        },
                    )?;
                    if item.key == "minecraft:powder_snow_bucket" {
                        bucket_result = Some("minecraft:bucket");
                    }
                    Ok(plan)
                }
                BlockInteraction::Break(_) | BlockInteraction::Mined { .. } => {
                    self.rules.plan_break(
                        &view,
                        &interaction,
                        target,
                        held.as_ref().map(|stack| stack.item().0),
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
        if plan.changes().is_empty() {
            if correction_face.is_some() {
                correct_prediction(&[])?;
            }
            return Ok(());
        }
        let mut drop_writes = Vec::new();
        let mut after = if let Some(result) = bucket_result {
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
                BlockInteraction::Place(_) => {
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
                    let profile = crate::mining::profile(
                        self.rules.state(StateId(*expected))?.key(),
                        held,
                        inventory.catalog(),
                    )?;
                    let replacement = if profile.wear {
                        held.as_ref()
                            .map(|stack| {
                                crate::ignition_item::wear_tool(inventory.catalog(), stack)
                            })
                            .transpose()?
                            .flatten()
                    } else {
                        held.clone()
                    };
                    let mut first = true;
                    for change in plan.changes() {
                        let state = self.rules.state(change.expected)?;
                        let pos = change.position;
                        let harvest = crate::mining::harvest(
                            state,
                            held,
                            inventory.catalog(),
                            self.loot_key.uuid.as_u128() as u64,
                        )?;
                        let stacks = match harvest {
                            Some(stacks) if self.rules.state(change.replacement)?.is_air() => {
                                stacks
                            }
                            None if pos != target
                                && state
                                    .matches_piston_head(self.rules.state(StateId(*expected))?) =>
                            {
                                let item = &self.rules.item(state.item())?.key;
                                vec![zerqon_inventory::ItemStack::new(
                                    inventory
                                        .catalog()
                                        .item_id(item)
                                        .ok_or("missing piston item")?,
                                    1,
                                    Default::default(),
                                )?]
                            }
                            None if pos == target
                                && matches!(
                                    state.key(),
                                    "minecraft:redstone_wire" | "minecraft:redstone_wall_torch"
                                ) =>
                            {
                                let item = &self.rules.item(state.item())?.key;
                                vec![zerqon_inventory::ItemStack::new(
                                    inventory
                                        .catalog()
                                        .item_id(item)
                                        .ok_or("missing circuit item")?,
                                    1,
                                    Default::default(),
                                )?]
                            }
                            None if pos == target => profile.drop.iter().cloned().collect(),
                            _ => continue,
                        };
                        for stack in stacks {
                            let key = if first {
                                first = false;
                                self.loot_key
                            } else {
                                DropKey::new(Uuid::new_v4())
                            };
                            let item =
                                crate::item_drops::mined_record(key, stack, [pos.x, pos.y, pos.z]);
                            drop_writes.push(
                                drops
                                    .as_mut()
                                    .ok_or("Item reservation missing")?
                                    .stage(key, item)?,
                            );
                        }
                    }
                    if replacement == *held {
                        next.inventory.slots()[slot as usize].clone()
                    } else {
                        replacement
                    }
                }
                BlockInteraction::Break(_) => {
                    return Err("Survival mining requires a completed dig".into());
                }
                BlockInteraction::Bucket { .. } => return Err("Missing bucket exchange".into()),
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
        let read_keys: BTreeSet<_> = plan
            .reads()
            .iter()
            .map(|(position, _)| {
                ChunkKey::new(position.x.div_euclid(16), position.z.div_euclid(16))
            })
            .collect();
        reads
            .chunks
            .retain(|snapshot| read_keys.contains(&snapshot.key()));
        let mut changed = BTreeMap::new();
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
            if old != new {
                if crate::menus::container_block(old)
                    && chunk.block_entity(x, change.position.y, z).is_none()
                {
                    return Err(
                        "This container has no item record; its imported contents are unavailable"
                            .into(),
                    );
                }
                if let Some(payload) = chunk.block_entity(x, change.position.y, z) {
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
                    for stack in stacks.into_iter().flatten() {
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
                    let payload = crate::menus::empty_container(
                        world.store.uuid()?,
                        [change.position.x, change.position.y, change.position.z],
                        new,
                    )?;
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
            .collect();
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
        // Every in-memory projection is now ready; only now may success updates escape.
        world.players.send_chunk_updates(&updates)?;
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
