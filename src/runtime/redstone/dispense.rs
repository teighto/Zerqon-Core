//! Dispensers and droppers. One shot chooses a random filled slot, does its
//! block edits, takes the item in one commit, and then releases the entity.
use super::{
    hopper::{Transfer, minus_one},
    *,
};
use crate::{
    holder, ignition_item,
    item_drops::mined_record,
    menus,
    player_inventory::ranged::Recovery,
    players::throwables::{Kind as Thrown, level_event},
    runtime::stripe,
    vehicles::{Kind as Craft, Vehicle},
};
use zerqon_blocks::{Bounds, State as Block};
use zerqon_entities::MobKind;
use zerqon_inventory::{ArrowAmmo, ComponentValue, ItemCatalog, ItemStack, Slot};
use zerqon_world::ChunkKey;

/// Ticks between the signal and the shot.
pub(super) const DELAY: u64 = 4;
const BUDGET: Duration = Duration::from_millis(15);
const DISPENSER: &str = "minecraft:dispenser";
const SOUND_DISPENSE: i32 = 1000;
pub(super) const SOUND_FAIL: i32 = 1001;
const SOUND_LAUNCH: i32 = 1002;
const SMOKE: i32 = 2000;

enum Effect {
    None,
    Arrow(ArrowAmmo),
    Throw(Thrown),
    Fireball,
    Rocket,
    Tnt,
    Mob(MobKind),
    Vehicle(Box<Vehicle>),
    /// A placed shulker box, which still needs the items of its item.
    Box(u32),
}

enum Take {
    /// The item flies out, or into the container in front of a dropper.
    Eject,
    /// One item is used up and leaves this behind.
    Use(Slot),
}

struct Shot {
    pos: Pos,
    face: Direction,
    slot: usize,
    stack: ItemStack,
    take: Take,
    effect: Effect,
    edits: Vec<Edit>,
}

enum Outcome {
    Fired(Box<Shot>),
    Empty(Pos),
    Craft(Pos),
}

fn random() -> f64 {
    (Uuid::new_v4().as_u128() as u64 >> 11) as f64 / (1_u64 << 53) as f64
}

fn triangle(mode: f64, deviation: f64) -> f64 {
    mode + deviation * (random() - random())
}

fn vector(face: Direction) -> [f64; 3] {
    step([0; 3], face).map(f64::from)
}

fn muzzle(pos: Pos, face: Direction, distance: f64) -> [f64; 3] {
    let direction = vector(face);
    std::array::from_fn(|i| f64::from(pos[i]) + 0.5 + direction[i] * distance)
}

fn ammo(items: &ItemCatalog, stack: &ItemStack, key: &str) -> Option<ArrowAmmo> {
    Some(match key {
        "minecraft:arrow" => ArrowAmmo::Normal,
        "minecraft:spectral_arrow" => ArrowAmmo::Spectral,
        "minecraft:tipped_arrow" => {
            let id = items.component_id("minecraft:potion_contents")?;
            let Some(ComponentValue::PotionContents(potion)) = stack.patch().added().get(&id)
            else {
                return None;
            };
            ArrowAmmo::Tipped(potion.clone())
        }
        _ => return None,
    })
}

struct Planner<'a> {
    blocks: &'a Catalog,
    items: &'a ItemCatalog,
    chunks: &'a BTreeMap<ChunkKey, Arc<Chunk>>,
    dimension: Dimension,
}

impl<'a> Planner<'a> {
    fn block(&self, pos: Pos) -> Option<Block<'a>> {
        let id = block(self.chunks.get(&menus::chunk_key(pos))?, pos)?;
        self.blocks.state(StateId(id)).ok()
    }

    fn item(&self, key: &str) -> Result<Slot> {
        let id = self.items.item_id(key).ok_or("unknown item")?;
        Ok(Some(ItemStack::new(id, 1, Default::default())?))
    }

    /// What a dispenser does with an item apart from throwing it out.
    /// `Ok(None)` means that nothing happens and the item stays.
    fn special(
        &self,
        key: &str,
        stack: &ItemStack,
        front: Pos,
        face: Direction,
    ) -> Result<Option<(Take, Effect, Vec<Edit>)>> {
        let used = |effect| Ok(Some((Take::Use(None), effect, Vec::new())));
        let eject = Ok(Some((Take::Eject, Effect::None, Vec::new())));
        if let Some(ammo) = ammo(self.items, stack, key) {
            return used(Effect::Arrow(ammo));
        }
        if let Some(kind) =
            Thrown::from_key(key).filter(|kind| !matches!(kind, Thrown::Pearl | Thrown::Eye))
        {
            return used(Effect::Throw(kind));
        }
        match key {
            "minecraft:fire_charge" => return used(Effect::Fireball),
            "minecraft:firework_rocket" => return used(Effect::Rocket),
            _ => {}
        }
        if let Some(kind) = MobKind::from_spawn_egg(key) {
            return used(Effect::Mob(kind));
        }
        let Some(target) = self.block(front) else {
            return eject;
        };
        if let Some(kind) = Craft::named(key) {
            let Some(mut vehicle) = self.launch(kind, front, face) else {
                return eject;
            };
            vehicle.name = crate::carried::title(stack);
            return used(Effect::Vehicle(Box::new(vehicle)));
        }
        let change = |id: StateId| vec![(front, target.id().0, id.0)];
        match key {
            "minecraft:tnt" => used(Effect::Tnt),
            "minecraft:water_bucket" | "minecraft:lava_bucket" => {
                let empty = Take::Use(self.item("minecraft:bucket")?);
                let water = key == "minecraft:water_bucket";
                if water && self.dimension == Dimension::Nether {
                    return Ok(Some((empty, Effect::None, Vec::new())));
                }
                if water && target.property("waterlogged") == Some("false") {
                    let wet = self
                        .blocks
                        .with_properties(target.id(), [("waterlogged", "true")])?;
                    return Ok(Some((empty, Effect::None, change(wet))));
                }
                if !target.replaceable() || target.has_block_entity() || target.game_master() {
                    return eject;
                }
                let fluid = if water {
                    "minecraft:water"
                } else {
                    "minecraft:lava"
                };
                let fluid = self.blocks.resolve(fluid, &BTreeMap::new())?;
                Ok(Some((empty, Effect::None, change(fluid))))
            }
            "minecraft:bucket" => {
                let source = target.property("level") == Some("0");
                let (filled, left) = match target.key() {
                    "minecraft:water" if source => ("minecraft:water_bucket", self.blocks.air()),
                    "minecraft:lava" if source => ("minecraft:lava_bucket", self.blocks.air()),
                    "minecraft:powder_snow" => ("minecraft:powder_snow_bucket", self.blocks.air()),
                    _ if target.property("waterlogged") == Some("true") => (
                        "minecraft:water_bucket",
                        self.blocks
                            .with_properties(target.id(), [("waterlogged", "false")])?,
                    ),
                    _ => return eject,
                };
                Ok(Some((
                    Take::Use(self.item(filled)?),
                    Effect::None,
                    change(left),
                )))
            }
            key if key.ends_with("shulker_box") => {
                if !target.replaceable() {
                    return Ok(None);
                }
                let below = self.block(step(front, Direction::Down));
                let up = if below.is_some_and(|below| below.is_air()) {
                    face
                } else {
                    Direction::Up
                };
                let placed = self.blocks.resolve(
                    key,
                    &BTreeMap::from([("facing".to_owned(), up.name().to_owned())]),
                )?;
                Ok(Some((
                    Take::Use(None),
                    Effect::Box(placed.0),
                    change(placed),
                )))
            }
            "minecraft:flint_and_steel" => {
                let worn = Take::Use(ignition_item::wear_tool(self.items, stack)?);
                if target.key() == "minecraft:tnt" {
                    return Ok(Some((worn, Effect::Tnt, change(self.blocks.air()))));
                }
                if target.property("lit") == Some("false")
                    && target.property("waterlogged") != Some("true")
                    && (target.key().ends_with("campfire")
                        || target.key().ends_with("candle")
                        || target.key().ends_with("candle_cake"))
                {
                    let lit = self
                        .blocks
                        .with_properties(target.id(), [("lit", "true")])?;
                    return Ok(Some((worn, Effect::None, change(lit))));
                }
                let below = self.block(step(front, Direction::Down));
                let soul = below.is_some_and(|b| {
                    matches!(b.key(), "minecraft:soul_sand" | "minecraft:soul_soil")
                });
                let fire = self.blocks.resolve(
                    if soul {
                        "minecraft:soul_fire"
                    } else {
                        "minecraft:fire"
                    },
                    &BTreeMap::new(),
                )?;
                let fire_state = self.blocks.state(fire)?;
                if !target.is_air()
                    || !below.is_some_and(|b| b.supports_circuit(Direction::Up, fire_state))
                {
                    return Ok(None);
                }
                Ok(Some((worn, Effect::None, change(fire))))
            }
            "minecraft:bone_meal" => {
                let view = |p: Position| self.block([p.x, p.y, p.z]).map(|state| state.id());
                let low = self.dimension.min_y();
                let bounds = Bounds {
                    min: Position::new(-30_000_000, low, -30_000_000),
                    max: Position::new(
                        30_000_000,
                        low + self.dimension.height() as i32 - 1,
                        30_000_000,
                    ),
                };
                let at = Position::new(front[0], front[1], front[2]);
                let roll = Uuid::new_v4().as_u128() as u32;
                let Ok(plan) = self.blocks.plan_bone_meal(&view, bounds, at, roll) else {
                    return Ok(None);
                };
                let edits: Vec<_> = plan
                    .changes()
                    .iter()
                    .map(|c| {
                        let p = c.position;
                        ([p.x, p.y, p.z], c.expected.0, c.replacement.0)
                    })
                    .collect();
                Ok((!edits.is_empty()).then_some((Take::Use(None), Effect::None, edits)))
            }
            _ => eject,
        }
    }

    /// Where a cart or boat appears. Without a rail or water it is just an item.
    fn launch(&self, kind: Craft, front: Pos, face: Direction) -> Option<Vehicle> {
        let direction = vector(face);
        let from = step(front, face.opposite());
        let center = from.map(|v| f64::from(v) + 0.5);
        let target = self.block(front)?;
        let below = self.block(step(front, Direction::Down));
        if kind.boat() {
            let wet = |state: Block<'_>| state.water() == Some(true);
            let up = if wet(target) {
                1.0
            } else if target.is_air() && below.is_some_and(wet) {
                0.0
            } else {
                return None;
            };
            let far = 0.5625 + kind.size()[0] / 2.0;
            let at = [
                center[0] + direction[0] * far,
                center[1] + direction[1] * 1.125 + up,
                center[2] + direction[2] * far,
            ];
            let yaw = match face {
                Direction::West => 90.0,
                Direction::North => 180.0,
                Direction::East => 270.0,
                _ => 0.0,
            };
            return Some(Vehicle::new(kind, at, yaw));
        }
        let slope = |rail: Block<'_>| {
            let shape = rail.property("shape");
            shape.is_some_and(|shape| shape.starts_with("ascending"))
        };
        let up = if target.tagged("rails") {
            if slope(target) { 0.6 } else { 0.1 }
        } else if target.is_air()
            && let Some(rail) = below.filter(|below| below.tagged("rails"))
        {
            if face != Direction::Down && slope(rail) {
                -0.4
            } else {
                -0.9
            }
        } else {
            return None;
        };
        let at = [
            center[0] + direction[0] * 1.125,
            center[1].floor() + direction[1] + up,
            center[2] + direction[2] * 1.125,
        ];
        Some(Vehicle::new(kind, at, 0.0))
    }

    fn shot(&self, transfer: &mut Transfer<'_>, pos: Pos) -> Result<Option<Outcome>> {
        let Some(state) = self.block(pos) else {
            return Ok(None);
        };
        match state.redstone_part() {
            Some(Part::Dispenser) => {}
            Some(Part::Crafter) => return Ok(Some(Outcome::Craft(pos))),
            _ => return Ok(None),
        }
        let face = state.redstone_facing().ok_or("dispenser without facing")?;
        if transfer.open(pos)?.is_empty() {
            return Ok(None);
        }
        let filled: Vec<_> = transfer.containers[&pos]
            .slots
            .iter()
            .enumerate()
            .filter_map(|(slot, stack)| Some((slot, stack.clone()?)))
            .collect();
        if filled.is_empty() {
            return Ok(Some(Outcome::Empty(pos)));
        }
        let (slot, stack) = filled[(random() * filled.len() as f64) as usize].clone();
        let key = self.items.item(stack.item())?.key.clone();
        let plan = if state.key() == DISPENSER {
            self.special(&key, &stack, step(pos, face), face)?
        } else {
            Some((Take::Eject, Effect::None, Vec::new()))
        };
        Ok(Some(match plan {
            Some((take, effect, edits)) => Outcome::Fired(Box::new(Shot {
                pos,
                face,
                slot,
                stack,
                take,
                effect,
                edits,
            })),
            None => Outcome::Empty(pos),
        }))
    }
}

pub(super) fn ejected(
    key: DropKey,
    stack: ItemStack,
    pos: Pos,
    face: Direction,
) -> crate::drop_record::DropRecord {
    let direction = vector(face);
    let mut record = mined_record(key, stack, pos);
    record.position = muzzle(pos, face, 0.7);
    record.position[1] -= if face.horizontal() { 0.15625 } else { 0.125 };
    let speed = random() * 0.1 + 0.2;
    let spread = 0.0172275 * 6.0;
    record.velocity = [
        triangle(direction[0] * speed, spread),
        triangle(0.2, spread),
        triangle(direction[2] * speed, spread),
    ];
    record
}

impl World {
    pub(super) async fn tick_dispensers(self: &Arc<Self>, state: &State, tick: u64) -> Result<()> {
        let started = Instant::now();
        while started.elapsed() < BUDGET && !*state.shutdown.borrow() {
            // One chunk at a time, like the redstone batches.
            let batch: Vec<_> = {
                let mut queue = self
                    .redstone
                    .pending
                    .lock()
                    .map_err(|_| "redstone queue poisoned")?;
                let first = queue.dispenses.first().filter(|(at, _)| *at <= tick);
                let Some(key) = first.map(|&(_, p)| column(p)) else {
                    break;
                };
                let due: Vec<_> = queue
                    .dispenses
                    .iter()
                    .take_while(|(at, _)| *at <= tick)
                    .filter(|(_, p)| column(*p) == key)
                    .take(MAX_SEEDS)
                    .copied()
                    .collect();
                for shot in &due {
                    queue.dispenses.remove(shot);
                }
                due.into_iter().map(|(_, p)| p).collect()
            };
            self.dispense(state, batch).await?;
        }
        Ok(())
    }

    async fn dispense(self: &Arc<Self>, state: &State, positions: Vec<Pos>) -> Result<()> {
        let (Some(items), Some(inventories), Some(drops), Some(blocks)) = (
            state.items.clone(),
            state.inventories.as_ref(),
            state.drops_in(self.dimension),
            self.redstone.rules.get().cloned(),
        ) else {
            return Ok(());
        };
        let data = inventories.crafting();
        let outcomes = {
            let world = Arc::clone(self);
            let (items, blocks, data) = (items.clone(), Arc::clone(&blocks), Arc::clone(&data));
            self.execute(move || -> Result<Vec<Outcome>> {
                world.check_available()?;
                let chunks = world
                    .circuit_columns(column(positions[0]))?
                    .into_iter()
                    .map(|((x, z), chunk)| (ChunkKey { x, z }, chunk))
                    .collect();
                let mut transfer =
                    Transfer::new(world.store.uuid()?, &blocks, &items, &data.cooking, &chunks);
                let planner = Planner {
                    blocks: &blocks,
                    items: &items,
                    chunks: &chunks,
                    dimension: world.dimension,
                };
                let mut outcomes = Vec::new();
                for pos in positions {
                    outcomes.extend(planner.shot(&mut transfer, pos)?);
                }
                Ok(outcomes)
            })
            .await?
        };
        let mut shots = Vec::new();
        for outcome in outcomes {
            match outcome {
                Outcome::Empty(pos) => self.show(pos, &[(SOUND_FAIL, 0)])?,
                Outcome::Craft(pos) => self.craft(state, pos).await?,
                Outcome::Fired(mut shot) => {
                    let edits = std::mem::take(&mut shot.edits);
                    if !edits.is_empty() {
                        match self.edit_blocks_if(edits).await {
                            // Something else changed the block first.
                            Err(error) if error.is::<BulkEditConflict>() => {
                                self.show(shot.pos, &[(SOUND_FAIL, 0)])?;
                                continue;
                            }
                            result => result?,
                        };
                    }
                    shots.push(*shot);
                }
            }
        }
        if shots.is_empty() {
            return Ok(());
        }
        // The same lock order as hoppers: drops before gameplay.
        let lease = drops.reserve().await?;
        let gameplay = Arc::clone(&self.gameplay).write_owned().await;
        let world = Arc::clone(self);
        let fired = self
            .execute(move || {
                let _gameplay = gameplay;
                world.take_dispensed(shots, &blocks, &items, &data.cooking, lease)
            })
            .await?;
        for shot in fired {
            let sound = match shot.effect {
                Effect::Arrow(_) => SOUND_LAUNCH,
                Effect::Throw(Thrown::Wind) => 1051,
                Effect::Throw(_) => SOUND_LAUNCH,
                Effect::Fireball => 1018,
                Effect::Rocket => 1004,
                _ => SOUND_DISPENSE,
            };
            let (pos, face) = (shot.pos, shot.face);
            // The item is already spent, so a full world only loses the entity.
            if let Err(error) = self.release(state, shot).await {
                tracing::debug!(%error, "Dispensed entity could not appear");
            }
            let direction = Direction::ALL
                .iter()
                .position(|d| *d == face)
                .unwrap_or_default();
            self.show(pos, &[(sound, 0), (SMOKE, direction as i32)])?;
        }
        Ok(())
    }

    /// Takes the items out. Shots whose slot has changed meanwhile are dropped.
    fn take_dispensed(
        &self,
        shots: Vec<Shot>,
        blocks: &Catalog,
        items: &ItemCatalog,
        book: &zerqon_inventory::CookingBook,
        mut lease: crate::item_drops::DropLease,
    ) -> Result<Vec<Shot>> {
        self.check_available()?;
        let loaded = self.chunk_index()?;
        let mut keys = BTreeSet::new();
        for shot in &shots {
            let [x, y, z] = shot.pos;
            for (dx, dz) in [(-2, -2), (-2, 2), (2, -2), (2, 2)] {
                let p = [x + dx, y, z + dz];
                if loaded.contains_key(&column(p)) {
                    keys.insert(menus::chunk_key(p));
                }
            }
        }
        drop(loaded);
        let keys: Vec<_> = keys.into_iter().collect();
        let stripes: BTreeSet<_> = keys.iter().map(|k| stripe(k.x, k.z)).collect();
        let _locks = stripes
            .iter()
            .map(|&i| self.stripes[i].lock().map_err(|_| "chunk lock poisoned"))
            .collect::<std::result::Result<Vec<_>, _>>()?;
        let drop_keys: Vec<_> = shots.iter().map(|_| DropKey::new(Uuid::new_v4())).collect();
        let fronts = shots.iter().map(|shot| step(shot.pos, shot.face)).collect();
        let holds = lease.holds_at(&fronts);
        let known: Vec<_> = drop_keys
            .iter()
            .copied()
            .chain(holds.iter().map(|(key, _)| *key))
            .collect();
        let reads = self.store.snapshot_domain(&keys, &[], &known)?;
        let chunks: BTreeMap<_, _> = reads
            .chunks
            .iter()
            .filter_map(|s| Some((s.key(), s.chunk()?.clone())))
            .collect();
        let mut transfer = Transfer::new(self.store.uuid()?, blocks, items, book, &chunks);
        transfer.admit(&lease, holds);
        let mut writes = Vec::new();
        let mut fired = Vec::new();
        for (shot, key) in shots.into_iter().zip(drop_keys) {
            let Some(state) = transfer
                .state(shot.pos)
                .filter(|s| s.redstone_part() == Some(Part::Dispenser))
            else {
                continue;
            };
            let dropper = state.key() != DISPENSER;
            if transfer.open(shot.pos)?.is_empty()
                || transfer.containers[&shot.pos].slots[shot.slot].as_ref() != Some(&shot.stack)
            {
                continue;
            }
            let one = shot.stack.with_count(1)?;
            let mut left = minus_one(&shot.stack)?;
            let mut out = None;
            match &shot.take {
                Take::Eject => {
                    let front = step(shot.pos, shot.face);
                    let facing_container = dropper
                        && transfer.state(front).is_some_and(|s| {
                            menus::container_block(s.key()) || holder::piped(s.key())
                        });
                    let hold = if dropper && !facing_container {
                        transfer.hold(front)
                    } else {
                        Vec::new()
                    };
                    let cart = hold.first().copied();
                    let before = cart.map(|name| transfer.containers[&name].slots.clone());
                    if facing_container || !hold.is_empty() {
                        let targets = if facing_container {
                            transfer.open(front)?
                        } else {
                            hold
                        };
                        if !transfer.insert(&targets, shot.face, &one)? {
                            continue; // full: the item stays
                        }
                        if let Some((name, before)) = cart.zip(before) {
                            let key = transfer.vehicle(name).ok_or("unknown vehicle")?;
                            let hold = transfer.containers.get_mut(&name).expect("open hold");
                            match lease.load_hold(key, &hold.slots) {
                                Ok(_) => {}
                                // No memory for more items: this one stays too.
                                Err(error) if error.is::<crate::item_drops::ItemsFull>() => {
                                    hold.slots = before;
                                    continue;
                                }
                                Err(error) => return Err(error),
                            }
                        }
                    } else {
                        out = Some(one);
                    }
                }
                Take::Use(None) => {}
                Take::Use(Some(rest)) if left.is_none() => left = Some(rest.clone()),
                Take::Use(Some(rest)) => {
                    if !transfer.insert(&[shot.pos], shot.face, rest)? {
                        out = Some(rest.clone());
                    }
                }
            }
            if let Some(stack) = out {
                match lease.stage(key, ejected(key, stack, shot.pos, shot.face)) {
                    Ok(write) => writes.push(write),
                    // The world has already changed, so the item is spent.
                    Err(error) if matches!(shot.take, Take::Use(_)) => {
                        tracing::debug!(%error, "No room for what a dispenser gives back");
                    }
                    Err(error) => {
                        tracing::debug!(%error, "Dispenser waits for room for its item");
                        continue;
                    }
                }
            }
            let own = transfer
                .containers
                .get_mut(&shot.pos)
                .expect("opened dispenser");
            own.slots[shot.slot] = left;
            own.dirty = true;
            fired.push(shot);
        }
        let loaded = transfer.loaded();
        for (key, slots) in &loaded {
            // Checked above, item by item.
            writes.push(lease.load_hold(*key, slots)?);
        }
        self.store_containers(transfer, &reads, &writes, |revision| {
            for (key, slots) in loaded {
                lease.publish_hold(key, slots, revision)?;
            }
            lease.publish_new(revision)
        })?;
        Ok(fired)
    }

    async fn release(self: &Arc<Self>, state: &State, shot: Shot) -> Result<()> {
        let mut position = muzzle(shot.pos, shot.face, 0.7);
        position[1] += 0.1;
        let aim = |power: f64, uncertainty: f64| {
            vector(shot.face).map(|v| triangle(v, 0.0172275 * uncertainty) * power)
        };
        let front = step(shot.pos, shot.face);
        let floor = [
            f64::from(front[0]) + 0.5,
            f64::from(front[1]),
            f64::from(front[2]) + 0.5,
        ];
        match shot.effect {
            Effect::None => Ok(()),
            Effect::Arrow(ammo) => {
                let mobs = state.mobs_in(self.dimension).ok_or("missing mobs")?;
                let service = state.inventories.as_ref().ok_or("missing inventories")?;
                let recovery = Recovery::unowned(service, shot.stack.with_count(1)?);
                mobs.dispense_arrow(ammo, recovery, position, aim(1.1, 6.0))
                    .await
            }
            Effect::Throw(kind) => {
                let velocity = match kind {
                    Thrown::Splash | Thrown::Lingering | Thrown::Experience => aim(1.375, 3.0),
                    Thrown::Wind => aim(1.0, 6.666_666_5),
                    _ => aim(1.1, 6.0),
                };
                if kind == Thrown::Wind {
                    position = muzzle(shot.pos, shot.face, 1.0);
                }
                let item = shot.stack.with_count(1)?;
                state.throwables.dispense(
                    state,
                    kind,
                    item,
                    self.dimension,
                    [position, velocity],
                    false,
                )
            }
            Effect::Fireball => {
                let mobs = state.mobs_in(self.dimension).ok_or("missing mobs")?;
                let from = muzzle(shot.pos, shot.face, 1.0);
                mobs.dispense_fireball(from, aim(1.0, 6.666_666_5)).await
            }
            Effect::Rocket => {
                let mobs = state.mobs_in(self.dimension).ok_or("missing mobs")?;
                let items = state.items.as_ref().ok_or("missing items")?;
                let from = muzzle(shot.pos, shot.face, 0.500_01);
                mobs.dispense_rocket(items, &shot.stack, from, aim(0.5, 1.0))
                    .await
            }
            Effect::Tnt => {
                let tnt = state.tnt_in(self.dimension).ok_or("missing TNT service")?;
                tnt.summon(floor, 80).await.map(|_| ())
            }
            Effect::Box(placed) => {
                let items = state.items.as_ref().ok_or("missing items")?;
                let rules = self.redstone.rules.get().ok_or("missing blocks")?;
                let key = rules.state(StateId(placed))?.key();
                let place = (self.store.uuid()?, front);
                let record = crate::carried::placed(&shot.stack, key, place, items)?;
                self.change_record(front, placed, move |_| Ok(record))
                    .await?;
                Ok(())
            }
            Effect::Vehicle(vehicle) => {
                let drops = state.drops_in(self.dimension).ok_or("missing drops")?;
                drops.launch(*vehicle).await.map(|_| ())
            }
            Effect::Mob(kind) => {
                let mobs = state.mobs_in(self.dimension).ok_or("missing mobs")?;
                mobs.summon(kind, floor).await.map(|_| ())
            }
        }
    }

    pub(super) fn show(&self, pos: Pos, events: &[(i32, i32)]) -> Result<()> {
        let at = pos.map(f64::from);
        let packets: Vec<_> = events
            .iter()
            .map(|&(id, data)| level_event(at, id, data))
            .collect();
        let near = self
            .players
            .snapshots()?
            .into_iter()
            .filter(|p| (0..3).all(|i| (p.position.xyz[i] - at[i]).abs() <= 64.0))
            .map(|p| (p.uuid, p.id, packets.clone()))
            .collect();
        self.players.dispatch_batches(near)?;
        Ok(())
    }
}
