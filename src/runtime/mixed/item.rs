use super::*;
use crate::menus::{self, MenuKind, OpenMenu};

impl ItemEdit {
    pub(super) fn run(
        self,
        world: &World,
        inventory: &MixedInventoryLease,
        phase: &mut Phase,
        drops: &mut crate::item_drops::DropLease,
    ) -> Result<()> {
        if matches!(
            &self.action,
            ItemAction::Packet { id: 19, .. } | ItemAction::CloseCurrent
        ) {
            world.check_health()?;
        } else {
            world.check_available()?;
        }
        let io = inventory.lock_io()?;
        let mut next = io.lock_player()?.current().record.clone();
        let mut keys = BTreeSet::new();
        if let Some(menu) = &next.menu {
            keys.extend(menu.positions().into_iter().map(menus::chunk_key));
            if let MenuKind::Workstation {
                kind: zerqon_inventory::Workstation::Enchanting,
                position,
                ..
            } = menu.kind
            {
                for x in [-2, 2] {
                    for z in [-2, 2] {
                        keys.insert(menus::chunk_key([
                            position[0] + x,
                            position[1],
                            position[2] + z,
                        ]));
                    }
                }
            }
        }
        if let ItemAction::OpenMenu { position } | ItemAction::Bed { position } = &self.action {
            let center = menus::chunk_key(*position);
            for x in -1..=1 {
                for z in -1..=1 {
                    keys.insert(ChunkKey::new(center.x + x, center.z + z));
                }
            }
        }
        let keys: Vec<_> = keys.into_iter().collect();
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
        let existing_key = if let ItemAction::Pickup(key) = &self.action {
            Some(*key)
        } else {
            None
        };
        let mut reads = world.store.snapshot_domain(
            &keys,
            &[PlayerKey::new(self.key.uuid)],
            existing_key.as_slice(),
        )?;
        player.check_snapshot(&reads.players[0])?;
        let chunks: BTreeMap<_, _> = reads
            .chunks
            .iter()
            .filter_map(|snapshot| {
                snapshot
                    .chunk()
                    .cloned()
                    .map(|chunk| (snapshot.key(), chunk))
            })
            .collect();
        let policy = zerqon_inventory::InventoryPolicy {
            creative: next.game_mode == crate::game_mode::GameMode::Creative,
            can_interact: true,
            allow_drops: true,
        };
        let mut closed = false;
        let mut new_stacks = Vec::new();
        let original_menu = next.menu.clone();
        let shelves = |[x, y, z]: [i32; 3]| {
            let block = |pos: [i32; 3]| {
                let id = chunks.get(&menus::chunk_key(pos))?.get_block(
                    pos[0].rem_euclid(16) as u8,
                    pos[1],
                    pos[2].rem_euclid(16) as u8,
                )?;
                let state = self.rules.as_ref()?.state(StateId(id)).ok()?;
                world.data.block_type(state.key())
            };
            let stations = &inventory.crafting().workstations;
            let mut power = 0u8;
            for dx in -2_i32..=2 {
                for dz in -2_i32..=2 {
                    if dx.abs() != 2 && dz.abs() != 2 {
                        continue;
                    }
                    for dy in 0..=1 {
                        if block([x + dx, y + dy, z + dz])
                            .is_some_and(|id| stations.provides_power(id))
                            && block([x + dx / 2, y + dy, z + dz / 2])
                                .is_some_and(|id| stations.transmits_power(id))
                        {
                            power += 1;
                        }
                    }
                }
            }
            power.min(15)
        };
        if let Some(menu) = &next.menu {
            let valid = self.alive
                && menu
                    .positions()
                    .iter()
                    .all(|p| menus::in_range(*p, self.position.xyz))
                && self
                    .rules
                    .as_ref()
                    .is_some_and(|rules| menus::valid_blocks(menu, &chunks, rules));
            if !valid || matches!(&self.action, ItemAction::CloseCurrent) {
                new_stacks.extend(menus::close_owned(&mut next, inventory.catalog(), true)?);
                closed = true;
            } else if let MenuKind::Workstation {
                kind: zerqon_inventory::Workstation::Enchanting,
                position,
                power,
                ..
            } = menu.kind
            {
                let actual = shelves(position);
                if power != actual {
                    if let Some(OpenMenu {
                        kind: MenuKind::Workstation { power, .. },
                        ..
                    }) = &mut next.menu
                    {
                        *power = actual;
                    }
                    // A shelf moved after the offer was sent. Refresh the
                    // preview and require a new click before charging levels.
                    if matches!(self.action, ItemAction::Packet { id: 17, .. }) {
                        next.inventory.advance_state_id();
                        let revision = player.current().revision;
                        return Ok(player.prepare_after(next)?.publish(revision).enqueue()?);
                    }
                }
            } else if matches!(&menu.kind, MenuKind::Storage { .. }) {
                let menu = next.menu.as_mut().expect("active menu");
                let contents =
                    menus::load_storage(menu, &chunks, world.store.uuid()?, inventory.catalog())?;
                next.menu.as_mut().expect("active menu").contents = contents;
            }
        }
        let mut remainder = None;
        let mut amount = 0;
        let mut writes = Vec::new();
        let mut eaten = None;
        let mut used_bed = None;
        match &self.action {
            ItemAction::Bed { position } => {
                let rules = self.rules.as_ref().ok_or("Block rules unavailable")?;
                let bed = super::super::daylight::Bed::resolve(*position, rules, |p| {
                    chunks.get(&menus::chunk_key(p))?.get_block(
                        p[0].rem_euclid(16) as u8,
                        p[1],
                        p[2].rem_euclid(16) as u8,
                    )
                })
                .ok_or("This bed is incomplete")?;
                if (0..3).any(|axis| {
                    (self.position.xyz[axis] - (f64::from(position[axis]) + 0.5)).abs()
                        > if axis == 1 { 2.0 } else { 3.0 }
                }) {
                    return Err("The bed is too far away".into());
                }
                if world.day()?.occupied(bed) {
                    return Err("This bed is occupied".into());
                }
                let set_spawn = bed.sets_spawn() && (next.forced_spawn || next.respawn_bed != Some(bed.head));
                if set_spawn {
                    next.forced_spawn=false;
                    next.respawn_bed = Some(bed.head);
                }
                used_bed = Some((bed, set_spawn, policy.creative));
            }
            ItemAction::Eat {
                hand,
                expected,
                slot,
            } => {
                let index = match hand {
                    zerqon_inventory::Hand::Main => 36 + usize::from(next.inventory.selected()),
                    zerqon_inventory::Hand::Off => 45,
                };
                if next.menu.is_some()
                    || index != *slot
                    || next.inventory.slots()[index].as_ref() != Some(expected)
                {
                    return Ok(());
                }
                let catalog = inventory.catalog();
                let food = catalog
                    .food(expected.item())
                    .ok_or("This item cannot be eaten")?;
                let mut location = world
                    .players
                    .saved_location(self.key.uuid, self.key.session_id)?;
                if location.health <= 0.0
                    || (location.hunger.level == 20 && !food.always_edible && !policy.creative)
                {
                    return Ok(());
                }
                location.hunger.eat(food);
                location.consume(catalog, expected, policy.creative)?;
                if !policy.creative {
                    let remainder = food
                        .remainder
                        .map(|id| zerqon_inventory::ItemStack::new(id, 1, Default::default()))
                        .transpose()?;
                    let replacement = if expected.count() == 1 {
                        remainder.clone()
                    } else {
                        Some(expected.with_count(expected.count() - 1)?)
                    };
                    next.inventory
                        .set_slot(catalog, index as i16, replacement)?;
                    if expected.count() > 1
                        && let Some(stack) = remainder
                    {
                        let inserted = next.inventory.insert_pickup(catalog, &stack, policy)?;
                        new_stacks.extend(inserted.remainder);
                    }
                }
                eaten = Some(location.clone());
                next.location = Some(location);
            }
            ItemAction::SetGameMode(mode) => {
                new_stacks.extend(menus::close_owned(&mut next, inventory.catalog(), true)?);
                if next.game_mode != *mode {
                    next.previous_game_mode = Some(next.game_mode);
                    next.game_mode = *mode;
                }
            }
            ItemAction::OpenMenu { position } => {
                if !menus::in_range(*position, self.position.xyz) {
                    return Err("Block is outside interaction range".into());
                }
                let rules = self.rules.as_ref().ok_or("Block rules unavailable")?;
                let chunk = chunks
                    .get(&menus::chunk_key(*position))
                    .ok_or("Container chunk is not loaded")?;
                let block = rules.state(StateId(
                    chunk
                        .get_block(
                            position[0].rem_euclid(16) as u8,
                            position[1],
                            position[2].rem_euclid(16) as u8,
                        )
                        .ok_or("Invalid container position")?,
                ))?;
                let kind = if block.key() == "minecraft:crafting_table" {
                    MenuKind::Crafting {
                        position: *position,
                    }
                } else if let Some(kind) = zerqon_inventory::Workstation::from_block(block.key()) {
                    let power = if kind == zerqon_inventory::Workstation::Enchanting {
                        if next.enchantment_seed == 0 {
                            next.enchantment_seed = (Uuid::new_v4().as_u128() as u32).max(1) as i32;
                        }
                        shelves(*position)
                    } else {
                        0
                    };
                    MenuKind::Workstation {
                        position: *position,
                        kind,
                        selected: None,
                        power,
                    }
                } else if block.key() == "minecraft:stonecutter" {
                    MenuKind::Stonecutter {
                        position: *position,
                        selected: None,
                    }
                } else if menus::anvil_block(block.key()) {
                    MenuKind::Anvil {
                        position: *position,
                        block: block.key().into(),
                    }
                } else if menus::container_block(block.key()) {
                    let positions = storage_positions(*position, block, &chunks, rules)?;
                    MenuKind::Storage {
                        positions,
                        block: block.key().into(),
                    }
                } else {
                    return Err("This block no longer opens a menu".into());
                };
                let id = next.menu_serial % 100 + 1;
                let mut menu = OpenMenu::new(i32::from(id), kind, Vec::new(), &world.data)?;
                menu.contents = menus::load_storage(
                    &mut menu,
                    &chunks,
                    world.store.uuid()?,
                    inventory.catalog(),
                )?;
                new_stacks.extend(menus::close_owned(&mut next, inventory.catalog(), true)?);
                next.menu_serial = id;
                next.menu = Some(menu);
            }
            ItemAction::CloseCurrent => {
                if !closed {
                    new_stacks.extend(menus::close_owned(&mut next, inventory.catalog(), true)?);
                }
            }
            ItemAction::RefreshMenu => {
                if !closed {
                    if next.menu.as_ref().map(|menu| &menu.contents)
                        == original_menu.as_ref().map(|menu| &menu.contents)
                        && next.menu.as_ref().map(|menu| &menu.kind)
                            == original_menu.as_ref().map(|menu| &menu.kind)
                        && next.menu.as_ref().and_then(|menu| menu.cooking.as_ref())
                            == original_menu
                                .as_ref()
                                .and_then(|menu| menu.cooking.as_ref())
                    {
                        return Ok(());
                    }
                    let revision = player.current().revision;
                    return Ok(player.prepare_after(next)?.publish(revision).enqueue()?);
                }
            }
            ItemAction::Throw { all } => {
                if let Some(effects) =
                    next.inventory
                        .drop_selected(inventory.catalog(), *all, policy)?
                {
                    new_stacks.extend(effects.drops);
                }
            }
            ItemAction::Packet {
                id,
                body,
                can_interact,
                anvil,
            } => {
                if let Some(change) = anvil
                    && !closed
                {
                    new_stacks.extend(inventory.apply_anvil_change(&mut next, change)?);
                    // A preview or rename changes only the transient menu. Do
                    // not flush a player record on every keystroke.
                    if *id == 49 {
                        let revision = player.current().revision;
                        return Ok(player.prepare_after(next)?.publish(revision).enqueue()?);
                    }
                } else if !closed {
                    if *id == 18
                        && let Some(menu) = &mut next.menu
                        && menu.layout() == zerqon_inventory::MenuLayout::Brewing
                    {
                        new_stacks.extend(menus::advance_cooking(
                            menu,
                            world.cooking_epoch,
                            self.tick,
                            inventory.crafting(),
                            inventory.catalog(),
                        )?);
                    }
                    let before = if *id == 18
                        && let Some(menu) = &mut next.menu
                        && menu.cooking_kind().is_some()
                    {
                        new_stacks.extend(menus::advance_cooking(
                            menu,
                            world.cooking_epoch,
                            self.tick,
                            inventory.crafting(),
                            inventory.catalog(),
                        )?);
                        Some((
                            menu.contents[0].clone(),
                            menu.contents[2]
                                .as_ref()
                                .map_or(0, zerqon_inventory::ItemStack::count),
                        ))
                    } else {
                        None
                    };
                    new_stacks.extend(inventory.apply_packet(
                        &mut next,
                        *id,
                        body,
                        *can_interact,
                    )?);
                    if *id == 17
                        && !matches!(
                            next.menu.as_ref().map(|menu| &menu.kind),
                            Some(MenuKind::Workstation {
                                kind: zerqon_inventory::Workstation::Enchanting,
                                ..
                            })
                        )
                    {
                        // Selection buttons are transient. Enchanting also
                        // changes real input stacks, experience and seed.
                        let revision = player.current().revision;
                        return Ok(player.prepare_after(next)?.publish(revision).enqueue()?);
                    }
                    if let Some((input, output)) = before
                        && let Some(menu) = &mut next.menu
                        && let Some(progress) = &mut menu.cooking
                    {
                        let same = match (&input, &menu.contents[0]) {
                            (Some(before), Some(after)) => {
                                inventory.catalog().same_kind(before, after)?
                            }
                            (None, None) => true,
                            _ => false,
                        };
                        if !same {
                            progress.reset_input();
                        }
                        if menu.contents[2]
                            .as_ref()
                            .map_or(0, zerqon_inventory::ItemStack::count)
                            < output
                        {
                            let xp = progress.claim_experience(
                                &inventory.crafting().cooking,
                                self.new_key.uuid.as_u128() as u64,
                            )?;
                            next.experience = next
                                .experience
                                .checked_add(xp)
                                .filter(|value| *value <= i32::MAX as u32)
                                .ok_or("Player experience limit exceeded")?;
                        }
                    }
                }
            }
            ItemAction::Pickup(key) => {
                let Some((_, mut record, revision)) = drops.item(*key) else {
                    return Ok(());
                };
                if revision != reads.drops[0].revision() {
                    return Err(CleanupError(
                        "Item pickup revision differs from live simulation".into(),
                    )
                    .into());
                }
                if !crate::item_drops::pickup_allowed(&record, self.key.uuid, self.position.xyz) {
                    return Ok(());
                }
                let result =
                    next.inventory
                        .insert_pickup(inventory.catalog(), &record.stack, policy)?;
                if result.inserted == 0 && result.discarded == 0 {
                    return Ok(());
                }
                amount = i32::from(result.inserted) + i32::from(result.discarded);
                remainder = result.remainder.map(|stack| {
                    record.stack = stack;
                    record
                });
                writes.push(DropWrite {
                    key: *key,
                    replacement: remainder
                        .as_ref()
                        .map(|record| drops.encode(*key, record))
                        .transpose()?,
                });
            }
        }
        let mut changed = BTreeMap::new();
        let mut block_updates = Vec::new();
        let mut lighting = crate::runtime::relight::Changes::default();
        if let Some(menu) = &next.menu
            && let MenuKind::Storage { positions, block } = &menu.kind
        {
            for (part, position) in positions.iter().enumerate() {
                let key = menus::chunk_key(*position);
                let width = menus::container_slots(block);
                let payload = menus::encode_container_state(
                    world.store.uuid()?,
                    *position,
                    block,
                    &menu.contents[part * width..part * width + width],
                    menu.cooking.as_ref(),
                    inventory.catalog(),
                )?;
                let source = chunks.get(&key).ok_or("Container chunk disappeared")?;
                let x = position[0].rem_euclid(16) as u8;
                let z = position[2].rem_euclid(16) as u8;
                if source.block_entity(x, position[1], z) != Some(payload.as_slice()) {
                    let chunk = changed.entry(key).or_insert_with(|| (**source).clone());
                    chunk.set_block_entity(x, position[1], z, Some(payload))?;
                    if menu.cooking.is_some() {
                        let rules = self.rules.as_ref().ok_or("Block rules unavailable")?;
                        let old = chunk
                            .get_block(x, position[1], z)
                            .ok_or("Furnace position unavailable")?;
                        let replacement = menus::timed_block_state(menu, rules, old)?;
                        chunk.set_block(x, position[1], z, replacement.0)?;
                        if old != replacement.0 {
                            lighting.record(world.dimension, *position, old, replacement.0);
                            block_updates
                                .push(crate::edit_packets::block_change(*position, replacement.0));
                        }
                    }
                }
            }
        }
        if new_stacks.len() + writes.len() + changed.len() + 1 > zerqon_world::MAX_DOMAIN_WRITES {
            return Err("Too many dropped stacks in one action".into());
        }
        if !new_stacks.is_empty() {
            let mut drop_keys: Vec<_> = (0..new_stacks.len())
                .map(|i| {
                    if i == 0 {
                        self.new_key
                    } else {
                        DropKey::new(Uuid::new_v4())
                    }
                })
                .collect();
            drop_keys.extend(existing_key);
            reads =
                world
                    .store
                    .snapshot_domain(&keys, &[PlayerKey::new(self.key.uuid)], &drop_keys)?;
            player.check_snapshot(&reads.players[0])?;
            if reads
                .drops
                .iter()
                .any(|read| Some(read.key()) != existing_key && read.revision() != 0)
            {
                return Err("New item identity already exists".into());
            }
            for (key, stack) in drop_keys.into_iter().zip(new_stacks) {
                writes.push(drops.stage(
                    key,
                    crate::item_drops::thrown_record(key, stack, self.position, self.key.uuid),
                )?);
            }
        }
        let menu = next.menu.clone();
        let prepared = player.prepare_after(next)?;
        let chunk_writes: Vec<_> = changed
            .into_iter()
            .map(|(key, chunk)| ChunkWrite {
                key,
                replacement: Arc::new(chunk),
            })
            .collect();
        *phase = Phase::Committing;
        let receipt = match world.store.commit_domain(
            Uuid::new_v4(),
            &reads,
            &chunk_writes,
            std::slice::from_ref(prepared.write()),
            &writes,
        ) {
            Ok(receipt) => {
                *phase = Phase::Committed;
                receipt
            }
            Err(error @ (CommitError::Conflict | CommitError::Indeterminate { .. })) => {
                return Err(CleanupError(format!("Item transaction failed: {error}")).into());
            }
            Err(error) => {
                *phase = Phase::Preparing;
                return Err(error.into());
            }
        };
        let publication = prepared.publish(receipt.revision);
        for write in chunk_writes {
            world
                .cache
                .lock()
                .map_err(|_| "Container committed but cache publication failed")?
                .insert(write.replacement);
        }
        if let Some(meal) = eaten {
            world
                .players
                .apply_meal(self.key.uuid, self.key.session_id, meal)?;
        }
        publication.enqueue()?;
        if let Some((bed, set_spawn, creative)) = used_bed {
            if set_spawn {
                world.players.dispatch_batches(vec![(
                    self.key.uuid,
                    self.key.session_id,
                    vec![crate::packets::system_chat("Respawn point set").into()],
                )])?;
            }
            let health = world
                .players
                .saved_location(self.key.uuid, self.key.session_id)?
                .health;
            world.day()?.use_bed(
                world,
                self.key.uuid,
                self.key.session_id,
                bed,
                health,
                self.bed_danger && !creative,
            )?;
        }
        world.players.send_chunk_updates(&block_updates)?;
        world.light_queue.submit(lighting, &world.players)?;
        if let ItemAction::SetGameMode(mode) = self.action {
            world
                .players
                .change_game_mode(self.key.uuid, self.key.session_id, mode)?;
        }
        let before = menus::storage_positions(original_menu.as_ref());
        let after = menus::storage_positions(menu.as_ref());
        if before != after {
            let positions: BTreeMap<_, _> =
                before.into_iter().chain(after.iter().copied()).collect();
            for (position, block) in positions {
                if let Some(block_type) = world.data.block_type(block) {
                    let count = inventory.storage_viewers(position)?
                        + usize::from(after.iter().any(|(p, _)| *p == position));
                    let column = (position[0].div_euclid(16), position[2].div_euclid(16));
                    world.players.send_chunk_updates(&[(
                        column,
                        menus::block_event(position, block_type, count).into(),
                    )])?;
                }
            }
        }
        if let Some(menu) = &menu {
            inventory.refresh_storage(menu)?;
        }
        if let Some(key) = existing_key {
            drops.publish_pickup(
                key,
                remainder,
                receipt.revision,
                self.key.session_id,
                amount,
            )?;
        }
        if writes.iter().any(|write| Some(write.key) != existing_key) {
            drops.publish_new(receipt.revision)?;
        }
        Ok(())
    }
}

pub(in crate::runtime) fn storage_positions(
    position: [i32; 3],
    block: zerqon_blocks::State<'_>,
    chunks: &BTreeMap<ChunkKey, Arc<zerqon_world::Chunk>>,
    rules: &zerqon_blocks::Catalog,
) -> Result<Vec<[i32; 3]>> {
    if matches!(block.key(), "minecraft:barrel" | "minecraft:hopper")
        || menus::timed_container(block.key())
        || block.property("type") == Some("single")
    {
        return Ok(vec![position]);
    }
    let facing = match block.property("facing") {
        Some("north") => Direction::North,
        Some("south") => Direction::South,
        Some("east") => Direction::East,
        Some("west") => Direction::West,
        _ => return Err("Invalid chest facing".into()),
    };
    let left = block.property("type") == Some("left");
    let side = if left {
        facing
            .counter_clockwise()
            .ok_or("Invalid chest facing")?
            .opposite()
    } else {
        facing.counter_clockwise().ok_or("Invalid chest facing")?
    };
    let neighbor = Position::new(position[0], position[1], position[2])
        .relative(side)
        .ok_or("Invalid chest neighbor")?;
    let neighbor = [neighbor.x, neighbor.y, neighbor.z];
    let state = chunks
        .get(&menus::chunk_key(neighbor))
        .and_then(|chunk| {
            chunk.get_block(
                neighbor[0].rem_euclid(16) as u8,
                neighbor[1],
                neighbor[2].rem_euclid(16) as u8,
            )
        })
        .ok_or("Chest neighbor is not loaded")?;
    let other = rules.state(StateId(state))?;
    if other.key() != block.key()
        || other.property("facing") != block.property("facing")
        || other.property("type") != Some(if left { "right" } else { "left" })
    {
        return Err("Chest halves do not match".into());
    }
    Ok(if left {
        vec![neighbor, position]
    } else {
        vec![position, neighbor]
    })
}
