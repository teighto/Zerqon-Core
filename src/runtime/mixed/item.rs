use super::*;
use crate::deeds::Deed;
use crate::menus::{self, MenuKind, OpenMenu};
use crate::runtime::rules::Rule;
use crate::{
    decor::Decor,
    runtime::{beacons, noise::Noise},
};
use zerqon_inventory::Rustle;
use zerqon_inventory::{ItemCatalog, ItemStack};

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
        let cargo = match &next.menu {
            Some(OpenMenu {
                kind: MenuKind::Cargo { vehicle, .. },
                ..
            }) => Some(DropKey::new(*vehicle)),
            _ => None,
        };
        let picked = match &self.action {
            ItemAction::Pickup(key) => Some(*key),
            _ => None,
        };
        // Records of items and vehicles that already exist.
        let known_keys: Vec<_> = match &self.action {
            ItemAction::Pickup(key)
            | ItemAction::OpenCargo { vehicle: key }
            | ItemAction::Stoke { vehicle: key, .. }
            | ItemAction::Furnish { prop: key, .. } => Some(*key),
            _ => None,
        }
        .into_iter()
        .chain(cargo)
        .collect::<BTreeSet<_>>()
        .into_iter()
        .collect();
        let mut first_keys = known_keys.clone();
        if matches!(
            self.action,
            ItemAction::Launch { .. } | ItemAction::Exhibit { .. }
        ) {
            first_keys.push(self.new_key);
        }
        let mut reads =
            world
                .store
                .snapshot_domain(&keys, &[PlayerKey::new(self.key.uuid)], &first_keys)?;
        player.check_snapshot(&reads.players[0])?;
        for read in &reads.drops {
            let vehicle = drops.vehicle(read.key()).map(|(_, revision)| revision);
            let prop = drops.prop(read.key()).map(|(_, revision)| revision);
            let live = vehicle.or(prop);
            if live.is_some_and(|revision| revision != read.revision()) {
                return Err(CleanupError("Entity record differs from the live one".into()).into());
            }
        }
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
                    .is_some_and(|rules| menus::valid_blocks(menu, &chunks, rules))
                && cargo.is_none_or(|key| {
                    drops.vehicle(key).is_some_and(|(vehicle, _)| {
                        crate::runtime::garage::within_reach(self.position.xyz, vehicle)
                    })
                });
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
            } else if let MenuKind::Workstation {
                kind: zerqon_inventory::Workstation::Beacon,
                position,
                ..
            } = menu.kind
            {
                let menu = next.menu.as_mut().expect("active menu");
                if let MenuKind::Workstation { power, .. } = &mut menu.kind {
                    *power = world.beacons.levels(position);
                }
                menu.powers = beacon_powers(position, &chunks);
            } else if let Some((vehicle, _)) = cargo.and_then(|key| drops.vehicle(key)) {
                let contents = vehicle.slots.clone();
                next.menu.as_mut().expect("active menu").contents = contents;
            } else if matches!(&menu.kind, MenuKind::Storage { .. }) {
                let menu = next.menu.as_mut().expect("active menu");
                let contents = menus::load_storage(
                    menu,
                    &chunks,
                    world.store.uuid()?,
                    world.existing_only(),
                    inventory.catalog(),
                )?;
                let menu = next.menu.as_mut().expect("active menu");
                menu.contents = contents;
                menu.powered = powered(menu, &chunks, self.rules.as_deref());
            }
        }
        let mut remainder = None;
        let mut amount = 0;
        let mut writes = Vec::new();
        let mut eaten = None;
        let mut used_bed = None;
        let mut chosen = None;
        let mut stoked = None;
        let mut furnished = None;
        let mut deeds = Vec::new();
        let known = world.players.known_recipes(self.key.uuid);
        let limited = world.players.rules.enabled(Rule::LimitedCrafting);
        next.inventory
            .limit_crafting(known.clone().filter(|_| limited));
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
                let set_spawn = bed.sets_spawn()
                    && (next.forced_spawn
                        || next.respawn_dimension != world.dimension
                        || next.respawn_bed != Some(bed.head));
                if set_spawn {
                    next.forced_spawn = false;
                    next.respawn_dimension = world.dimension;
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
                deeds.push(Deed::Consumed(expected.clone()));
                next.location = Some(location);
            }
            ItemAction::Death => {
                let catalog = inventory.catalog();
                new_stacks.extend(menus::close_owned(&mut next, catalog, true)?);
                // Slots 0..5 are the crafting grid, which was just emptied.
                for index in 5..next.inventory.slots().len() {
                    if let Some(stack) = next.inventory.slots()[index].clone() {
                        next.inventory.set_slot(catalog, index as i16, None)?;
                        new_stacks.push(stack);
                    }
                }
                new_stacks.retain(|stack| !catalog.vanishes_on_death(stack));
                next.experience = 0;
            }
            ItemAction::SetGameMode(mode) => {
                new_stacks.extend(menus::close_owned(&mut next, inventory.catalog(), true)?);
                if next.game_mode != *mode {
                    next.previous_game_mode = Some(next.game_mode);
                    next.game_mode = *mode;
                }
            }
            ItemAction::OpenStation { block } => {
                let position = menus::NOWHERE;
                let kind = match block.as_str() {
                    "minecraft:crafting_table" => MenuKind::Crafting { position },
                    "minecraft:stonecutter" => MenuKind::Stonecutter {
                        position,
                        selected: None,
                    },
                    block if menus::anvil_block(block) => MenuKind::Anvil {
                        position,
                        block: block.into(),
                    },
                    block => MenuKind::Workstation {
                        position,
                        kind: zerqon_inventory::Workstation::from_block(block)
                            .ok_or("The server does not have this station yet")?,
                        selected: None,
                        power: 0,
                    },
                };
                if next.enchantment_seed == 0 {
                    next.enchantment_seed = (Uuid::new_v4().as_u128() as u32).max(1) as i32;
                }
                new_stacks.extend(menus::close_owned(&mut next, inventory.catalog(), true)?);
                let id = next.menu_serial % 100 + 1;
                next.menu_serial = id;
                next.menu = Some(OpenMenu::new(i32::from(id), kind, Vec::new(), &world.data)?);
            }
            ItemAction::Trade { market, title } => {
                new_stacks.extend(menus::close_owned(&mut next, inventory.catalog(), true)?);
                let id = next.menu_serial % 100 + 1;
                next.menu_serial = id;
                let kind = MenuKind::Workstation {
                    position: menus::NOWHERE,
                    kind: zerqon_inventory::Workstation::Merchant,
                    selected: None,
                    power: 0,
                };
                let mut menu = OpenMenu::new(i32::from(id), kind, Vec::new(), &world.data)?;
                menu.name = Some(title.clone());
                menu.market = Some(market.clone());
                next.menu = Some(menu);
            }
            ItemAction::Goods(goods) => {
                let open = next.menu.as_mut().and_then(|menu| menu.market.as_mut());
                // After another sale these goods are old, and newer ones follow.
                let same = |open: &&mut Box<zerqon_inventory::Market>| {
                    (open.trader, open.visit, open.trades)
                        == (goods.trader, goods.visit, goods.trades)
                };
                let Some(open) = open.filter(same) else {
                    return Ok(());
                };
                let hint = open.hint;
                *open = goods.clone();
                open.hint = hint;
                next.inventory.advance_state_id();
                let revision = player.current().revision;
                return Ok(player.prepare_after(next)?.publish(revision).enqueue()?);
            }
            ItemAction::OpenCargo { vehicle: key } => {
                let Some((vehicle, _)) = drops.vehicle(*key) else {
                    return Ok(());
                };
                let (block, _) = vehicle.kind.hold().ok_or("Nothing to open")?;
                let kind = MenuKind::Cargo {
                    vehicle: key.uuid,
                    kind: vehicle.kind.key().into(),
                    block: block.into(),
                };
                let id = next.menu_serial % 100 + 1;
                let slots = vehicle.slots.clone();
                let mut menu = OpenMenu::new(i32::from(id), kind, slots, &world.data)?;
                menu.name = vehicle.name.clone();
                new_stacks.extend(menus::close_owned(&mut next, inventory.catalog(), true)?);
                next.menu_serial = id;
                next.menu = Some(menu);
            }
            ItemAction::Launch {
                vehicle,
                hand,
                expected,
            } => {
                let index = hand_slot(&next, *hand);
                if next.inventory.slots()[index].as_ref() != Some(expected) {
                    return Err("The item in this hand has changed".into());
                }
                if !policy.creative {
                    use_up(&mut next, index, expected, inventory.catalog())?;
                }
                writes.push(drops.stage_vehicle(self.new_key, (**vehicle).clone())?);
                let name = inventory.catalog().item(expected.item())?.key.clone();
                deeds.push(Deed::Count("minecraft:used", name, 1));
            }
            ItemAction::Exhibit {
                prop,
                hand,
                expected,
            } => {
                let index = hand_slot(&next, *hand);
                if next.inventory.slots()[index].as_ref() != Some(expected) {
                    return Err("The item in this hand has changed".into());
                }
                if !policy.creative {
                    use_up(&mut next, index, expected, inventory.catalog())?;
                }
                writes.push(drops.stage_prop(self.new_key, (**prop).clone())?);
                let name = inventory.catalog().item(expected.item())?.key.clone();
                deeds.push(Deed::Count("minecraft:used", name, 1));
            }
            ItemAction::Bottle {
                hand,
                expected,
                result,
            } => {
                let index = hand_slot(&next, *hand);
                if next.inventory.slots()[index].as_ref() != Some(expected) {
                    return Err("The item in this hand has changed".into());
                }
                let catalog = inventory.catalog();
                let mut gift = Some(result.clone());
                if policy.creative {
                    let mut owned = next.inventory.slots()[5..].iter().flatten();
                    gift = gift.filter(|_| !owned.any(|stack| stack.same_kind(result)));
                } else {
                    use_up(&mut next, index, expected, catalog)?;
                    if expected.count() == 1 {
                        next.inventory
                            .set_slot(catalog, index as i16, gift.take())?;
                    }
                }
                if let Some(gift) = gift {
                    let inserted = next.inventory.insert_pickup(catalog, &gift, policy)?;
                    new_stacks.extend(inserted.remainder);
                }
                let name = catalog.item(expected.item())?.key.clone();
                deeds.push(Deed::Count("minecraft:used", name, 1));
            }
            ItemAction::Furnish {
                prop: key,
                hand,
                height,
            } => {
                let index = hand_slot(&next, *hand);
                let held = next.inventory.slots()[index].clone();
                let catalog = inventory.catalog();
                let Some((prop, _)) = drops.prop(*key) else {
                    return Ok(());
                };
                let mut prop = prop.clone();
                if prop.body.frame() {
                    match (prop.present(&held)?, &held) {
                        (Some(true), Some(stack)) if !policy.creative => {
                            use_up(&mut next, index, stack, catalog)?;
                        }
                        (Some(_), _) => {}
                        (None, _) => return Ok(()),
                    }
                } else {
                    let left = prop.dress(*height, &held, policy.creative, catalog)?;
                    let Some(left) = left else {
                        return Ok(());
                    };
                    next.inventory.set_slot(catalog, index as i16, left)?;
                }
                writes.push(drops.furnish_prop(*key, &prop)?);
                furnished = Some((*key, prop));
            }
            ItemAction::Stoke { vehicle: key, hand } => {
                let index = hand_slot(&next, *hand);
                let held = next.inventory.slots()[index].clone();
                let catalog = inventory.catalog();
                let coal = match &held {
                    Some(stack) => matches!(
                        catalog.item(stack.item())?.key.as_str(),
                        "minecraft:coal" | "minecraft:charcoal"
                    ),
                    None => false,
                };
                let Some((vehicle, burns)) = drops.stoked(*key, self.position.xyz, coal) else {
                    return Ok(());
                };
                if let Some(stack) = held.filter(|_| burns && !policy.creative) {
                    use_up(&mut next, index, &stack, catalog)?;
                }
                writes.push(drops.write_vehicle(*key, &vehicle)?);
                stoked = Some((*key, vehicle));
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
                    } else if kind == zerqon_inventory::Workstation::Beacon {
                        world.beacons.levels(*position)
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
                } else if block.key() == menus::ENDER_CHEST {
                    if lid_blocked(*position, &chunks, rules) {
                        return Ok(());
                    }
                    MenuKind::EnderChest {
                        position: *position,
                    }
                } else if menus::container_block(block.key()) {
                    let positions = storage_positions(*position, block, &chunks, rules)?;
                    if block.key().ends_with("chest")
                        && positions
                            .iter()
                            .any(|part| lid_blocked(*part, &chunks, rules))
                    {
                        return Ok(());
                    }
                    let kind = menus::storage_kind(block.key()).ok_or("Not a container")?;
                    if kind == menus::SHULKER_BOX
                        && inventory.storage_viewers(*position)? == 0
                        && box_blocked(*position, block, &chunks, rules)
                    {
                        return Ok(());
                    }
                    MenuKind::Storage {
                        positions,
                        block: kind.into(),
                    }
                } else {
                    return Err("This block no longer opens a menu".into());
                };
                if let Some(name) = opening(block.key()) {
                    let name = format!("minecraft:{name}");
                    deeds.push(Deed::Count("minecraft:custom", name, 1));
                }
                let id = next.menu_serial % 100 + 1;
                let mut menu = OpenMenu::new(i32::from(id), kind, Vec::new(), &world.data)?;
                menu.contents = if matches!(menu.kind, MenuKind::EnderChest { .. }) {
                    next.ender.clone()
                } else {
                    menus::load_storage(
                        &mut menu,
                        &chunks,
                        world.store.uuid()?,
                        world.existing_only(),
                        inventory.catalog(),
                    )?
                };
                menu.powered = powered(&menu, &chunks, Some(rules));
                if block.key() == crate::decor::BEACON {
                    menu.powers = beacon_powers(*position, &chunks);
                }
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
                        && next.menu.as_ref().map(marks) == original_menu.as_ref().map(marks)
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
            ItemAction::EmptyBundle { hand } => {
                let Some(effects) =
                    next.inventory
                        .empty_bundle(inventory.catalog(), *hand, policy)?
                else {
                    return Ok(());
                };
                new_stacks.extend(effects.drops);
            }
            ItemAction::Packet { id: 53, body, .. } => {
                let powers = decode_powers(body)?;
                let Some(MenuKind::Workstation {
                    kind: zerqon_inventory::Workstation::Beacon,
                    position,
                    power,
                    ..
                }) = next.menu.as_ref().map(|menu| &menu.kind)
                else {
                    return Ok(());
                };
                if !beacons::allowed(powers, *power) {
                    return Err("This beacon cannot give these effects".into());
                }
                let Some(payment) = next.table[0].take() else {
                    return Ok(());
                };
                if payment.count() > 1 {
                    next.table[0] = Some(payment.with_count(payment.count() - 1)?);
                }
                chosen = Some((*position, powers));
                if let Some(menu) = &mut next.menu {
                    menu.powers = powers;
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
                    let potions: Vec<_> = match &next.menu {
                        Some(menu) if menu.layout() == zerqon_inventory::MenuLayout::Brewing => {
                            menu.contents[..3].to_vec()
                        }
                        _ => Vec::new(),
                    };
                    let before = if matches!(*id, 18 | 39)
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
                        Some((menu.contents[0].clone(), menu.contents[2].clone()))
                    } else {
                        None
                    };
                    let thrown = if *id == 39 {
                        inventory.place_recipe(&mut next, body, *can_interact, known.as_deref())?
                    } else {
                        inventory.apply_packet(&mut next, *id, body, *can_interact)?
                    };
                    if matches!(*id, 18 | 57) {
                        for stack in &thrown {
                            deeds.extend(dropped(inventory.catalog(), stack)?);
                        }
                    }
                    new_stacks.extend(thrown);
                    if let Some(menu) = &next.menu {
                        let left = potions.iter().zip(&menu.contents);
                        for potion in left.filter_map(|(before, after)| {
                            before.as_ref().filter(|_| after.is_none())
                        }) {
                            let parts = potion.patch().added().values();
                            if parts.into_iter().any(|part| {
                                matches!(part, zerqon_inventory::ComponentValue::PotionContents(_))
                            }) {
                                deeds.push(Deed::Brewed(potion.clone()));
                            }
                        }
                        if *id == 17
                            && matches!(
                                menu.kind,
                                MenuKind::Workstation {
                                    kind: zerqon_inventory::Workstation::Enchanting,
                                    ..
                                }
                            )
                            && let Some(item) = &next.table[0]
                        {
                            let levels = body.last().map_or(1, |index| u32::from(*index) + 1);
                            let item = item.clone();
                            deeds.push(Deed::Enchanted { item, levels });
                        }
                    }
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
                        let left = menu.contents[2]
                            .as_ref()
                            .map_or(0, zerqon_inventory::ItemStack::count);
                        if let Some(output) = output.filter(|output| left < output.count()) {
                            deeds.push(Deed::Smelted {
                                recipes: progress.unclaimed().cloned().collect(),
                                count: u32::from(output.count() - left),
                                output,
                            });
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
                if !reads
                    .drops
                    .iter()
                    .any(|read| read.key() == *key && read.revision() == revision)
                {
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
                let name = inventory.catalog().item(record.stack.item())?.key.clone();
                deeds.push(Deed::Count("minecraft:picked_up", name, amount));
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
        next.keep_ender_chest();
        let rustle = next.inventory.take_rustle();
        deeds.extend(next.inventory.take_made().into_iter().map(Deed::Made));
        if matches!(self.action, ItemAction::Throw { .. }) {
            for stack in &new_stacks {
                deeds.extend(dropped(inventory.catalog(), stack)?);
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
                let source = chunks.get(&key).ok_or("Container chunk disappeared")?;
                let x = position[0].rem_euclid(16) as u8;
                let z = position[2].rem_euclid(16) as u8;
                let mut kept = source
                    .block_entity(x, position[1], z)
                    .map(menus::Kept::of)
                    .unwrap_or_default();
                kept.closed = menu.closed;
                let payload = menus::encode_container_state(
                    world.store.uuid()?,
                    *position,
                    block,
                    &menu.contents[part * width..part * width + width],
                    menu.cooking.as_ref(),
                    kept,
                    inventory.catalog(),
                )?;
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
        if let Some((position @ [x, y, z], powers)) = chosen {
            let key = menus::chunk_key(position);
            let source = chunks.get(&key).ok_or("Beacon chunk disappeared")?;
            let [primary, secondary] = powers.map(|power| {
                power.map(|id| zerqon_inventory::EFFECT_NAMES[usize::from(id)].to_owned())
            });
            let record = Decor::Beacon { primary, secondary }.encode()?;
            let chunk = changed.entry(key).or_insert_with(|| (**source).clone());
            let (x, z) = (x.rem_euclid(16) as u8, z.rem_euclid(16) as u8);
            chunk.set_block_entity(x, y, z, Some(record))?;
        }
        let mut loaded = None;
        if let Some(menu) = &next.menu
            && let MenuKind::Cargo { vehicle, .. } = &menu.kind
        {
            let key = DropKey::new(*vehicle);
            let (vehicle, _) = drops.vehicle(key).ok_or("This vehicle is gone")?;
            if vehicle.slots != menu.contents {
                writes.push(drops.load_hold(key, &menu.contents)?);
                loaded = Some((key, menu.contents.clone()));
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
            drop_keys.extend(&known_keys);
            reads =
                world
                    .store
                    .snapshot_domain(&keys, &[PlayerKey::new(self.key.uuid)], &drop_keys)?;
            player.check_snapshot(&reads.players[0])?;
            if reads
                .drops
                .iter()
                .any(|read| !known_keys.contains(&read.key()) && read.revision() != 0)
            {
                return Err("New item identity already exists".into());
            }
            for (key, stack) in drop_keys.into_iter().zip(new_stacks) {
                let record = if matches!(self.action, ItemAction::Death) {
                    crate::item_drops::death_record(key, stack, self.position)
                } else {
                    crate::item_drops::thrown_record(key, stack, self.position, self.key.uuid)
                };
                writes.push(drops.stage(key, record)?);
            }
        }
        let market = next.menu.as_mut().and_then(|menu| menu.market.as_mut());
        let sold = market.map(|market| {
            let lines = std::mem::take(&mut market.sold);
            (market.trader, market.visit, lines)
        });
        let menu = next.menu.clone();
        let prepared = player.prepare_after(next)?;
        let chunk_writes: Vec<_> = changed
            .into_iter()
            .map(|(key, chunk)| ChunkWrite {
                key,
                replacement: Arc::new(chunk),
            })
            .collect();
        let stalls = &world.players;
        let sale = sold.as_ref().filter(|(_, _, lines)| !lines.is_empty());
        if let Some((trader, visit, _)) = sale
            && !stalls.stalls().pay(*trader, *visit)
        {
            return Err("This trader serves somebody else now".into());
        }
        *phase = Phase::Committing;
        let committed = world.store.commit_domain(
            Uuid::new_v4(),
            &reads,
            &chunk_writes,
            std::slice::from_ref(prepared.write()),
            &writes,
        );
        if let Some((trader, visit, lines)) = sale {
            let news = committed.is_ok().then(|| crate::mobs::ShopNews::Sold {
                by: self.key.uuid,
                visit: *visit,
                lines: lines.clone(),
            });
            stalls.stalls().paid(*trader, news);
        }
        let receipt = match committed {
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
        for deed in deeds {
            world.players.deeds.tell(self.key.uuid, deed);
        }
        let left = original_menu
            .as_ref()
            .and_then(|menu| menu.market.as_ref())
            .map(|market| (market.trader, market.visit));
        let stays = sold.map(|(trader, visit, _)| (trader, visit));
        if let Some((trader, visit)) = left.filter(|left| stays != Some(*left)) {
            let news = crate::mobs::ShopNews::Closed { visit };
            world.players.stalls().tell(trader, news);
        }
        let bundle = match (&self.action, rustle) {
            (ItemAction::EmptyBundle { .. }, _) => {
                Some(("minecraft:item.bundle.drop_contents", true))
            }
            (_, Some(Rustle::Insert)) => Some(("minecraft:item.bundle.insert", false)),
            (_, Some(Rustle::InsertFail)) => Some(("minecraft:item.bundle.insert_fail", false)),
            (_, Some(Rustle::RemoveOne)) => Some(("minecraft:item.bundle.remove_one", false)),
            _ => None,
        };
        if let Some((name, everyone)) = bundle {
            let level = if rustle == Some(Rustle::InsertFail) {
                [1.0, 1.0]
            } else {
                let step = Uuid::new_v4().as_u128() as u8;
                [0.8, 0.8 + 0.4 * f32::from(step) / 256.0]
            };
            let owner = (self.key.uuid, self.key.session_id);
            world.players.item_sound(owner, name, level, everyone)?;
        }
        if let Some((position, _)) = chosen {
            let name = "minecraft:block.beacon.power_select";
            world.make_noise(&[Noise::sound(name, 4, position, [1.0, 1.0], None)])?;
        }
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
                    if block == "minecraft:trapped_chest" {
                        world.redstone.crowd(position, count)?;
                    }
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
        if let Some(rules) = &self.rules {
            let menus = [original_menu.as_ref(), menu.as_ref()];
            if let Err(error) = move_lids(world, inventory, rules, menus) {
                // The items are safe, only the look of the block is not.
                tracing::warn!(%error, "A container could not show that it moved");
            }
        }
        if let Some((key, slots)) = loaded {
            drops.publish_hold(key, slots, receipt.revision)?;
        }
        if let Some((key, vehicle)) = stoked {
            drops.publish_vehicle(key, vehicle, receipt.revision);
        }
        if let Some((key, prop)) = furnished {
            drops.publish_prop(key, prop, receipt.revision)?;
        }
        if let Some(key) = picked {
            drops.publish_pickup(
                key,
                remainder,
                receipt.revision,
                self.key.session_id,
                amount,
            )?;
        }
        if writes.iter().any(|write| !known_keys.contains(&write.key)) {
            drops.publish_new(receipt.revision)?;
        }
        Ok(())
    }
}

fn hand_slot(player: &crate::player_record::PlayerRecord, hand: zerqon_inventory::Hand) -> usize {
    match hand {
        zerqon_inventory::Hand::Main => 36 + usize::from(player.inventory.selected()),
        zerqon_inventory::Hand::Off => 45,
    }
}

/// Takes one item out of a slot.
fn use_up(
    player: &mut crate::player_record::PlayerRecord,
    index: usize,
    stack: &ItemStack,
    catalog: &ItemCatalog,
) -> Result<()> {
    let left = match stack.count() {
        1 => None,
        count => Some(stack.with_count(count - 1)?),
    };
    player.inventory.set_slot(catalog, index as i16, left)?;
    Ok(())
}

/// The statistic of a block that opens a menu.
fn opening(block: &str) -> Option<&'static str> {
    let name = block.trim_start_matches("minecraft:");
    Some(match name {
        "chest" => "open_chest",
        "trapped_chest" => "trigger_trapped_chest",
        "ender_chest" => "open_enderchest",
        "barrel" => "open_barrel",
        "furnace" => "interact_with_furnace",
        "blast_furnace" => "interact_with_blast_furnace",
        "smoker" => "interact_with_smoker",
        "brewing_stand" => "interact_with_brewingstand",
        "beacon" => "interact_with_beacon",
        "hopper" => "inspect_hopper",
        "dropper" => "inspect_dropper",
        "dispenser" => "inspect_dispenser",
        "crafting_table" => "interact_with_crafting_table",
        "stonecutter" => "interact_with_stonecutter",
        "loom" => "interact_with_loom",
        "grindstone" => "interact_with_grindstone",
        "smithing_table" => "interact_with_smithing_table",
        "cartography_table" => "interact_with_cartography_table",
        _ if menus::anvil_block(block) => "interact_with_anvil",
        _ if name.ends_with("shulker_box") => "open_shulker_box",
        _ if name.ends_with("copper_chest") => "open_chest",
        _ => return None,
    })
}

/// A stack that a player threw away on purpose.
fn dropped(catalog: &ItemCatalog, stack: &ItemStack) -> Result<[Deed; 2]> {
    let name = catalog.item(stack.item())?.key.clone();
    Ok([
        Deed::Count("minecraft:dropped", name, i32::from(stack.count())),
        Deed::Count("minecraft:custom", "minecraft:drop".into(), 1),
    ])
}

/// What a menu shows besides items and progress.
fn marks(menu: &OpenMenu) -> (u16, bool, [Option<u8>; 2]) {
    (menu.closed, menu.powered, menu.powers)
}

fn beacon_powers(
    [x, y, z]: [i32; 3],
    chunks: &BTreeMap<ChunkKey, Arc<zerqon_world::Chunk>>,
) -> [Option<u8>; 2] {
    let record = chunks
        .get(&menus::chunk_key([x, y, z]))
        .and_then(|chunk| chunk.block_entity(x.rem_euclid(16) as u8, y, z.rem_euclid(16) as u8));
    match record.and_then(Decor::read) {
        Some(Decor::Beacon { primary, secondary }) => {
            [primary, secondary].map(|name| name.and_then(|name| beacons::effect_id(&name)))
        }
        _ => [None; 2],
    }
}

fn decode_powers(mut body: &[u8]) -> Result<[Option<u8>; 2]> {
    let mut powers = [None; 2];
    for power in &mut powers {
        let (&present, rest) = body.split_first().ok_or("invalid beacon packet")?;
        body = rest;
        if present != 0 {
            let id = zerqon_protocol::codec::get_varint(&mut body)?;
            *power = Some(u8::try_from(id)?);
        }
    }
    if !body.is_empty() {
        return Err("invalid beacon packet".into());
    }
    Ok(powers)
}

/// Whether the crafter behind this menu gets a signal.
fn powered(
    menu: &OpenMenu,
    chunks: &BTreeMap<ChunkKey, Arc<zerqon_world::Chunk>>,
    rules: Option<&zerqon_blocks::Catalog>,
) -> bool {
    let (MenuKind::Storage { positions, block }, Some(rules)) = (&menu.kind, rules) else {
        return false;
    };
    if block != menus::CRAFTER {
        return false;
    }
    let [x, y, z] = positions[0];
    chunks
        .get(&menus::chunk_key(positions[0]))
        .and_then(|chunk| chunk.get_block(x.rem_euclid(16) as u8, y, z.rem_euclid(16) as u8))
        .and_then(|id| rules.state(StateId(id)).ok())
        .is_some_and(|state| state.property("triggered") == Some("true"))
}

/// Lets a container that nobody else looks into sound and look open or shut.
fn move_lids(
    world: &World,
    inventory: &MixedInventoryLease,
    rules: &zerqon_blocks::Catalog,
    menus: [Option<&OpenMenu>; 2],
) -> Result<()> {
    let [before, after] = menus.map(|menu| {
        menus::storage_positions(menu)
            .into_iter()
            .map(|(position, _)| position)
            .collect::<Vec<_>>()
    });
    if before == after {
        return Ok(());
    }
    for (places, open) in [(before, false), (after, true)] {
        let Some(&at) = places.first() else {
            continue;
        };
        if inventory.storage_viewers(at)? != 0 {
            continue;
        }
        let key = menus::chunk_key(at);
        let (x, z) = (at[0].rem_euclid(16) as u8, at[2].rem_euclid(16) as u8);
        let reads = world.store.snapshot_domain(&[key], &[], &[])?;
        let Some(chunk) = reads.chunks[0].chunk() else {
            continue;
        };
        let Some(old) = chunk.get_block(x, at[1], z) else {
            continue;
        };
        let block = rules.state(StateId(old))?;
        let Some(voice) = lid_sound(block.key()) else {
            continue;
        };
        if block.key() == "minecraft:barrel" {
            let value = if open { "true" } else { "false" };
            let shown = rules.with_properties(block.id(), [("open", value)])?;
            if shown.0 != old {
                let mut chunk = (**chunk).clone();
                chunk.set_block(x, at[1], z, shown.0)?;
                let replacement = Arc::new(chunk);
                let write = ChunkWrite {
                    key,
                    replacement: Arc::clone(&replacement),
                };
                world
                    .store
                    .commit_domain(Uuid::new_v4(), &reads, &[write], &[], &[])?;
                world
                    .cache
                    .lock()
                    .map_err(|_| "chunk cache poisoned")?
                    .insert(replacement);
                let update = crate::edit_packets::block_change(at, shown.0);
                world.players.send_chunk_updates(&[update])?;
            }
        }
        let pitch = crate::loot::Dice::random().unit() as f32 * 0.1 + 0.9;
        let name = format!("block.{voice}.{}", if open { "open" } else { "close" });
        world.make_noise(&[super::super::noise::Noise::sound(
            &name,
            super::super::noise::BLOCK_SOUNDS,
            at,
            [0.5, pitch],
            None,
        )])?;
    }
    Ok(())
}

fn lid_sound(block: &str) -> Option<&'static str> {
    let name = block.trim_start_matches("minecraft:");
    Some(match name {
        "chest" | "trapped_chest" => "chest",
        "ender_chest" => "ender_chest",
        "barrel" => "barrel",
        _ if name.ends_with("shulker_box") => "shulker_box",
        _ if !name.ends_with("copper_chest") => return None,
        _ if name.contains("weathered") => "copper_chest_weathered",
        _ if name.contains("oxidized") => "copper_chest_oxidized",
        _ => "copper_chest",
    })
}

/// A shulker box needs half a block of room to open.
fn box_blocked(
    position: [i32; 3],
    block: zerqon_blocks::State<'_>,
    chunks: &BTreeMap<ChunkKey, Arc<zerqon_world::Chunk>>,
    rules: &zerqon_blocks::Catalog,
) -> bool {
    let Some(facing) = block.property("facing").and_then(Direction::parse) else {
        return false;
    };
    let offset = facing.offset();
    let [x, y, z]: [i32; 3] = std::array::from_fn(|axis| position[axis] + offset[axis]);
    let Some(front) = chunks
        .get(&menus::chunk_key([x, y, z]))
        .and_then(|chunk| chunk.get_block(x.rem_euclid(16) as u8, y, z.rem_euclid(16) as u8))
        .and_then(|id| rules.state(StateId(id)).ok())
    else {
        return false;
    };
    let axis = offset.iter().position(|step| *step != 0).unwrap_or(1);
    // The half of the next cell that touches the box.
    let (low, high) = if offset[axis] > 0 {
        (0.0, 0.5)
    } else {
        (0.5, 1.0)
    };
    front.collision().is_ok_and(|parts| {
        parts
            .iter()
            .any(|part| part.min[axis] < high - 1e-6 && part.max[axis] > low + 1e-6)
    })
}

/// A chest stays shut under a full block.
fn lid_blocked(
    [x, y, z]: [i32; 3],
    chunks: &BTreeMap<ChunkKey, Arc<zerqon_world::Chunk>>,
    rules: &zerqon_blocks::Catalog,
) -> bool {
    chunks
        .get(&menus::chunk_key([x, y, z]))
        .and_then(|chunk| chunk.get_block(x.rem_euclid(16) as u8, y + 1, z.rem_euclid(16) as u8))
        .and_then(|above| rules.state(StateId(above)).ok())
        .is_some_and(|above| above.conducts_redstone())
}

pub(in crate::runtime) fn storage_positions(
    position: [i32; 3],
    block: zerqon_blocks::State<'_>,
    chunks: &BTreeMap<ChunkKey, Arc<zerqon_world::Chunk>>,
    rules: &zerqon_blocks::Catalog,
) -> Result<Vec<[i32; 3]>> {
    if matches!(
        block.key(),
        "minecraft:barrel"
            | "minecraft:hopper"
            | "minecraft:dispenser"
            | "minecraft:dropper"
            | menus::CRAFTER
    ) || menus::timed_container(block.key())
        || block.key().ends_with("shulker_box")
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
