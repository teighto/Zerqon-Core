//! Shulker boxes and copper chests on a real server.
use super::commands::{all, until, until_within, wait_for};
use super::*;

const SOUND: i32 = 119;

async fn heard(client: &mut Client, name: &str) {
    wait_for(client, SOUND, name.as_bytes()).await;
}

async fn right_click(client: &mut Client, block: [i32; 3], sequence: i32) {
    client.send(66, &place_body(block, sequence)).await;
}

#[tokio::test]
#[ignore = "requires prepared official Minecraft 26.3 data"]
async fn shulker_boxes_carry_their_items_and_copper_chests_keep_them() {
    let directory = tempfile::tempdir().unwrap();
    let data = Path::new(env!("CARGO_MANIFEST_DIR")).join(".cache/vanilla/26.3");
    let catalog = zerqon_inventory::ItemCatalog::load(&data).unwrap();
    let id = |key: &str| catalog.item_id(&format!("minecraft:{key}")).unwrap().0 as i32;
    let stack = |key: &str, count| item_stack(id(key), count);
    let mut server = Server::start_in_mode(directory.path(), "creative");
    let mut one = Client::join(&server.address, "One").await;
    all(
        &mut server,
        &[
            ("fill -4 100 -4 12 100 12 stone", "Successfully filled"),
            ("tp One 0.5 101 0.5 0 0", "Teleported One"),
            (
                "give One red_shulker_box[container=[{slot:3,item:{id:diamond,count:5}}],custom_name=Loot]",
                "Gave 1",
            ),
        ],
    )
    .await;
    one.ordered_snapshot().await;
    let given = one.snapshot.slots[36].clone().expect("the box in the hand");
    assert_eq!(given.item, id("red_shulker_box"));
    assert_eq!(given.name.as_deref(), Some("Loot"));
    assert_eq!(given.inside, [None, None, None, stack("diamond", 5)]);

    // The box puts its items into the block and shows them.
    let place = [2, 101, 2];
    one.use_block([2, 100, 2], 1).await;
    let inside = "execute if items block 2 101 2 container.3 diamond";
    all(&mut server, &[(inside, "Test passed")]).await;
    one.creative_stack(37, stack("shulker_box", 1)).await;
    one.creative_stack(38, stack("apple", 9)).await;
    right_click(&mut one, place, 2).await;
    heard(&mut one, "block.shulker_box.open").await;
    one.ordered_snapshot().await;
    assert_eq!(one.menu_type, Some(20));
    assert_eq!(one.snapshot.slots[3], stack("diamond", 5));
    // A box does not fit into a box, neither by shift nor by hand or key.
    one.menu_click(55, 0, 1).await;
    assert_eq!(one.snapshot.slots[55], stack("shulker_box", 1));
    one.menu_click(0, 1, 2).await;
    assert_eq!(one.snapshot.slots[0], None);
    one.menu_click(55, 0, 0).await;
    one.menu_click(0, 0, 0).await;
    assert_eq!(one.snapshot.slots[0], None);
    assert_eq!(one.snapshot.cursor, stack("shulker_box", 1));
    one.menu_click(55, 0, 0).await;
    one.menu_click(56, 0, 1).await;
    assert_eq!(one.snapshot.slots[0], stack("apple", 9));
    one.send(19, &[one.container as u8]).await;
    heard(&mut one, "block.shulker_box.close").await;

    // A full block on top keeps it shut.
    all(
        &mut server,
        &[("setblock 2 102 2 stone", "Changed the block at")],
    )
    .await;
    one.menu_type = None;
    one.use_block(place, 3).await;
    assert_eq!(one.menu_type, None);

    // Creative players get a box that holds something, survivors any box.
    let fallen = "data get entity @e[type=item,limit=1,sort=nearest] Item";
    all(
        &mut server,
        &[
            ("setblock 2 102 2 air", "Changed the block at"),
            ("gamerule random_tick_speed 0", "is now set to"),
        ],
    )
    .await;
    one.creative_stack(36, None).await;
    one.send(41, &destroy_body(0, place, 4)).await;
    until(&mut server, "execute if block 2 101 2 air", "Test passed").await;
    until(&mut server, fallen, "minecraft:diamond").await;
    all(
        &mut server,
        &[(fallen, "minecraft:apple"), ("kill @e[type=item]", "illed")],
    )
    .await;

    // Destroyed, pushed and blown up, a box stays one item.
    let fill = "item replace block 6 101 2 container.4 with emerald 3";
    for destroy in [
        "setblock 6 101 2 air destroy",
        "setblock 5 101 1 redstone_block",
        "summon tnt 6.5 101 3.5",
    ] {
        // A client that reads nothing for long is thrown out.
        one.ordered_snapshot().await;
        all(
            &mut server,
            &[
                ("setblock 5 101 1 air", "hanged|Could not set"),
                (
                    "setblock 5 101 2 piston[facing=east]",
                    "Changed the block at|Could not set",
                ),
                ("setblock 6 101 2 blue_shulker_box", "Changed the block at"),
                (fill, "Replaced a slot"),
                (destroy, "Changed the block at|Summoned"),
            ],
        )
        .await;
        let blue = "data get entity \
            @e[type=item,limit=1,nbt={Item:{id:\"minecraft:blue_shulker_box\"}}] Item";
        until(&mut server, blue, "minecraft:emerald").await;
        let boxes =
            "execute if entity @e[type=item,nbt={Item:{id:\"minecraft:blue_shulker_box\"}}]";
        let loose = "execute if entity @e[type=item,nbt={Item:{id:\"minecraft:emerald\"}}]";
        all(
            &mut server,
            &[
                (boxes, "count: 1"),
                (loose, "Test failed"),
                ("kill @e[type=item]", "illed"),
            ],
        )
        .await;
    }

    // Copper chests: a pair of them, waxed while it holds something.
    all(
        &mut server,
        &[
            (
                "fill -4 101 1 12 101 12 air",
                "Successfully filled|No blocks",
            ),
            (
                "setblock 1 101 3 copper_chest[type=left,facing=north]",
                "Changed",
            ),
            (
                "setblock 2 101 3 copper_chest[type=right,facing=north]",
                "Changed",
            ),
            (
                "item replace block 1 101 3 container.0 with emerald 3",
                "Replaced a slot",
            ),
            (
                "item replace block 2 101 3 container.0 with diamond 4",
                "Replaced a slot",
            ),
        ],
    )
    .await;
    one.creative_stack(36, None).await;
    one.creative_stack(37, None).await;
    right_click(&mut one, [1, 101, 3], 5).await;
    heard(&mut one, "block.copper_chest.open").await;
    one.ordered_snapshot().await;
    assert_eq!(one.menu_type, Some(5));
    let held: Vec<_> = one.snapshot.slots[..54].iter().flatten().collect();
    assert_eq!(held.len(), 2, "{held:?}");
    one.close_menu().await;
    all(
        &mut server,
        &[
            // A lone pair rusts in some twenty seconds on average.
            ("tick rate 100", "tick rate"),
            ("gamerule random_tick_speed 1000", "is now set to"),
            (
                "gamerule fire_spread_radius_around_player 0",
                "is now set to",
            ),
        ],
    )
    .await;
    until_within(
        &mut server,
        240,
        "execute if block 1 101 3 exposed_copper_chest",
        "Test passed",
    )
    .await;
    all(
        &mut server,
        &[
            ("gamerule random_tick_speed 0", "is now set to"),
            ("tick rate 20", "tick rate"),
            (
                "execute if items block 1 101 3 container.0 emerald",
                "Test passed",
            ),
            (
                "execute if items block 2 101 3 container.0 diamond",
                "Test passed",
            ),
            // Barrels open their lid for as long as somebody looks inside.
            ("setblock 0 101 3 barrel[facing=up]", "Changed"),
        ],
    )
    .await;

    // A chest full of full boxes is far more text than one record may hold.
    let items: Vec<_> = (0..27)
        .map(|slot| {
            format!("{{slot:{slot},item:{{id:polished_blackstone_brick_stairs,count:64}}}}")
        })
        .collect();
    let full = format!("white_shulker_box[container=[{}]]", items.join(","));
    for slot in 0..27 {
        let command = format!("item replace block 0 101 3 container.{slot} with {full}");
        all(&mut server, &[(&command, "Replaced a slot")]).await;
    }
    right_click(&mut one, [0, 101, 3], 6).await;
    heard(&mut one, "block.barrel.open").await;
    until(
        &mut server,
        "execute if block 0 101 3 barrel[open=true]",
        "Test passed",
    )
    .await;
    one.ordered_snapshot().await;
    assert_eq!(one.snapshot.slots[26].as_ref().unwrap().inside.len(), 27);
    drop(one);
    server.player_left("One").await;
    until(
        &mut server,
        "execute if block 0 101 3 barrel[open=false]",
        "Test passed",
    )
    .await;
    server.stop().await;

    let mut server = Server::start(directory.path());
    let mut one = Client::join(&server.address, "One").await;
    one.use_block([0, 101, 3], 1).await;
    let boxes = &one.snapshot.slots[..27];
    let stairs = stack("polished_blackstone_brick_stairs", 64);
    for shown in boxes {
        let shown = shown.as_ref().expect("a full box");
        assert!(shown.inside.len() == 27 && shown.inside.iter().all(|slot| *slot == stairs));
    }
    drop(one);
    server.stop().await;
}

#[tokio::test]
#[ignore = "requires prepared official Minecraft 26.3 data"]
async fn neighbours_react_to_commands_and_pistons() {
    let directory = tempfile::tempdir().unwrap();
    let mut server = Server::start_in_mode(directory.path(), "creative");
    let one = Client::join(&server.address, "One").await;
    let set = "Changed the block at";
    let passed = "Test passed";
    let torches = "execute if entity @e[type=item,nbt={Item:{id:\"minecraft:torch\"}}]";
    all(
        &mut server,
        &[
            (
                "fill -4 101 1 12 104 12 air",
                "Successfully filled|No blocks",
            ),
            // Fences take each other's hands and let go again.
            ("setblock 1 101 8 oak_fence", set),
            ("setblock 2 101 8 oak_fence", set),
            ("execute if block 1 101 8 oak_fence[east=true]", passed),
            ("execute if block 2 101 8 oak_fence[west=true]", passed),
            ("setblock 2 101 8 air", set),
            ("execute if block 1 101 8 oak_fence[east=false]", passed),
            // Without its support a torch falls, but not in the strict mode.
            ("setblock 3 101 3 stone", set),
            ("setblock 3 102 3 torch", set),
            ("setblock 3 101 3 air strict", set),
            ("execute if block 3 102 3 torch", passed),
            ("setblock 3 101 3 stone", set),
            ("setblock 3 101 3 air", set),
            ("execute if block 3 102 3 air", passed),
            (torches, "count: 1"),
            // Half a door takes the other half with it.
            ("setblock 5 101 3 oak_door[half=lower] strict", set),
            ("setblock 5 102 3 oak_door[half=upper] strict", set),
            ("setblock 5 102 3 air", set),
            ("execute if block 5 101 3 air", passed),
            ("fill 1 101 5 3 101 5 stone", "Successfully filled"),
            ("fill 1 102 5 3 102 5 torch", "Successfully filled"),
            ("fill 1 101 5 3 101 5 air", "Successfully filled"),
            ("execute if block 2 102 5 air", passed),
            ("kill @e[type=item]", "illed"),
            // A piston takes the ground away.
            ("setblock 5 101 6 piston[facing=east]", set),
            ("setblock 6 101 6 stone", set),
            ("setblock 6 102 6 torch", set),
            ("setblock 5 101 7 redstone_block", set),
        ],
    )
    .await;
    until(&mut server, "execute if block 7 101 6 stone", passed).await;
    until(&mut server, "execute if block 6 102 6 air", passed).await;
    until(&mut server, torches, "count: 1").await;
    drop(one);
    server.stop().await;
}

/// Puts items into the crafting grid and shift-clicks the result.
async fn craft(server: &mut Server, client: &mut Client, items: &[&str], result: &str) {
    for (slot, item) in items.iter().enumerate() {
        let give = format!("item replace entity One hotbar.{slot} with {item}");
        all(server, &[(&give, "Replaced a slot")]).await;
    }
    client.ordered_snapshot().await;
    for slot in 0..items.len() as i16 {
        client.menu_click(36 + slot, 0, 0).await;
        client.menu_click(1 + slot, 0, 0).await;
        client.menu_click(36 + slot, 0, 0).await;
    }
    client.menu_click(0, 0, 1).await;
    let test = format!("execute if items entity One container.* {result}");
    all(server, &[(&test, "Test passed")]).await;
}

#[tokio::test]
#[ignore = "requires prepared official Minecraft 26.3 data"]
async fn special_recipes_and_bundles_work_as_in_the_original() {
    let directory = tempfile::tempdir().unwrap();
    let data = Path::new(env!("CARGO_MANIFEST_DIR")).join(".cache/vanilla/26.3");
    let catalog = zerqon_inventory::ItemCatalog::load(&data).unwrap();
    let id = |key: &str| catalog.item_id(&format!("minecraft:{key}")).unwrap().0 as i32;
    let mut server = Server::start_in_mode(directory.path(), "survival");
    let mut one = Client::join(&server.address, "One").await;
    all(
        &mut server,
        &[
            ("fill -4 100 -4 12 100 12 stone", "Successfully filled"),
            ("tp One 0.5 101 0.5 0 0", "Teleported One"),
        ],
    )
    .await;

    // A box changes its color and keeps the items in it.
    craft(
        &mut server,
        &mut one,
        &[
            "shulker_box[container=[{slot:3,item:{id:diamond,count:5}}]]",
            "red_dye",
        ],
        "red_shulker_box[container=[{slot:3,item:{id:diamond,count:5}}]]",
    )
    .await;
    // Leather takes the color, and two worn tools become a better one.
    craft(
        &mut server,
        &mut one,
        &["leather_boots", "red_dye"],
        "leather_boots[dyed_color=11546150]",
    )
    .await;
    craft(
        &mut server,
        &mut one,
        &["iron_pickaxe[damage=200]", "iron_pickaxe[damage=200]"],
        "iron_pickaxe[damage=138]",
    )
    .await;
    // The painted banner stays in the grid, the plain one becomes its copy.
    let painted = "white_banner[banner_patterns=[{pattern:creeper,color:red}]]";
    craft(&mut server, &mut one, &[painted, "white_banner"], painted).await;
    assert_eq!(
        one.snapshot.slots[1].as_ref().map(|stack| stack.item),
        Some(id("white_banner"))
    );
    one.menu_click(1, 0, 1).await;
    craft(
        &mut server,
        &mut one,
        &["shield", painted],
        "shield[base_color=white,banner_patterns=[{pattern:creeper,color:red}]]",
    )
    .await;
    craft(
        &mut server,
        &mut one,
        &["paper", "gunpowder", "gunpowder"],
        "firework_rocket",
    )
    .await;

    // Items go into a bundle and come out of it again.
    all(
        &mut server,
        &[
            ("clear One", "Removed"),
            (
                "item replace entity One hotbar.0 with bundle",
                "Replaced a slot",
            ),
            (
                "item replace entity One hotbar.1 with stone 40",
                "Replaced a slot",
            ),
            (
                "item replace entity One hotbar.2 with ender_pearl 10",
                "Replaced a slot",
            ),
        ],
    )
    .await;
    one.ordered_snapshot().await;
    for slot in [37, 38] {
        one.menu_click(slot, 0, 0).await;
        one.menu_click(36, 0, 0).await;
        one.menu_click(slot, 0, 0).await;
    }
    assert_eq!(one.snapshot.slots[37], None);
    assert_eq!(one.snapshot.slots[38], item_stack(id("ender_pearl"), 4));
    let bundle = one.snapshot.slots[36].clone().unwrap();
    assert_eq!(
        bundle.inside,
        [
            item_stack(id("ender_pearl"), 6),
            item_stack(id("stone"), 40)
        ]
    );
    // The wheel chooses the second stack, the right button takes it.
    one.send(3, &[36, 1]).await;
    one.menu_click(36, 1, 0).await;
    assert_eq!(one.snapshot.cursor, item_stack(id("stone"), 40));
    one.menu_click(36, 0, 0).await;
    assert_eq!(one.snapshot.cursor, None);

    // Held in use, the bundle drops one stack at once and the next later.
    let fallen = |item: &str| {
        format!("execute if entity @e[type=item,nbt={{Item:{{id:\"minecraft:{item}\"}}}}]")
    };
    all(&mut server, &[("tick rate 5", "5")]).await;
    let mut body = vec![0, 1];
    body.extend_from_slice(&[0; 8]);
    one.send(67, &body).await;
    until(&mut server, &fallen("stone"), "count: 1").await;
    all(&mut server, &[(&fallen("ender_pearl"), "Test failed")]).await;
    until(&mut server, &fallen("ender_pearl"), "count: 1").await;
    all(
        &mut server,
        &[
            ("tick rate 20", "20"),
            ("kill @e[type=item]", "illed"),
            ("clear One", "Removed"),
        ],
    )
    .await;

    // A pot shows its sherds and gives them back, whole or in pieces.
    let made = "decorated_pot[pot_decorations={back:{id:brick},left:{id:angler_pottery_sherd},\
        right:{id:brick},front:{id:heart_pottery_sherd}}]";
    let give = format!("item replace entity One hotbar.0 with {made}");
    for (sequence, tool) in [(20, "air"), (30, "iron_pickaxe")] {
        all(&mut server, &[(&give, "Replaced a slot")]).await;
        one.ordered_snapshot().await;
        one.use_block([2, 100, 2], sequence).await;
        all(
            &mut server,
            &[
                ("execute if block 2 101 2 decorated_pot", "Test passed"),
                (
                    &format!("item replace entity One hotbar.0 with {tool}"),
                    "Replaced a slot",
                ),
            ],
        )
        .await;
        one.ordered_snapshot().await;
        one.send(41, &destroy_body(0, [2, 101, 2], sequence + 1))
            .await;
        until(&mut server, "execute if block 2 101 2 air", "Test passed").await;
        if tool == "air" {
            let whole = "data get entity @e[type=item,limit=1] Item";
            until(&mut server, whole, "minecraft:heart_pottery_sherd").await;
            all(&mut server, &[(&fallen("decorated_pot"), "count: 1")]).await;
        } else {
            until(&mut server, &fallen("heart_pottery_sherd"), "count: 1").await;
            all(&mut server, &[(&fallen("decorated_pot"), "Test failed")]).await;
        }
        all(&mut server, &[("kill @e[type=item]", "illed")]).await;
    }
    drop(one);
    server.stop().await;
}

async fn opened(client: &mut Client, block: [i32; 3], sequence: i32, menu: i32) {
    client.ordered_snapshot().await;
    client.menu_type = None;
    client.use_block(block, sequence).await;
    client.ordered_snapshot().await;
    assert_eq!(client.menu_type, Some(menu));
}

#[tokio::test]
#[ignore = "requires prepared official Minecraft 26.3 data"]
async fn crafters_work_by_signal_and_dispensers_place_boxes() {
    let directory = tempfile::tempdir().unwrap();
    let data = Path::new(env!("CARGO_MANIFEST_DIR")).join(".cache/vanilla/26.3");
    let catalog = zerqon_inventory::ItemCatalog::load(&data).unwrap();
    let id = |key: &str| catalog.item_id(&format!("minecraft:{key}")).unwrap().0 as i32;
    let mut server = Server::start_in_mode(directory.path(), "creative");
    let mut one = Client::join(&server.address, "One").await;
    let (set, passed) = ("Changed the block at", "Test passed");
    let crafter = [2, 101, 3];
    all(
        &mut server,
        &[
            ("fill -4 100 -4 12 100 12 stone", "Successfully filled"),
            ("tp One 0.5 101 0.5 0 0", "Teleported One"),
            ("setblock 2 101 3 crafter[orientation=south_up]", set),
            ("setblock 2 101 4 chest", set),
            ("setblock 3 101 3 comparator[facing=west]", set),
            ("setblock 4 101 3 redstone_wire", set),
        ],
    )
    .await;

    // A trapped chest tells how many look inside, also through the block
    // below it.
    all(
        &mut server,
        &[
            ("setblock 0 101 4 trapped_chest", set),
            ("setblock -1 101 4 redstone_wire", set),
            ("setblock -1 100 4 redstone_lamp", set),
            ("setblock 0 99 4 redstone_lamp", set),
        ],
    )
    .await;
    let trap = |power| format!("execute if block -1 101 4 redstone_wire[power={power}]");
    let below = |lit| format!("execute if block 0 99 4 redstone_lamp[lit={lit}]");
    opened(&mut one, [0, 101, 4], 9, 2).await;
    until(&mut server, &trap(1), passed).await;
    until(&mut server, &below(true), passed).await;
    one.close_menu().await;
    until(&mut server, &trap(0), passed).await;
    until(&mut server, &below(false), passed).await;

    // The middle stays empty, so the planks around it make a chest.
    opened(&mut one, crafter, 1, 7).await;
    let mut close = vec![4];
    zerqon_protocol::codec::put_varint(one.container, &mut close);
    close.push(0);
    one.send(20, &close).await;
    one.ordered_snapshot().await;
    assert_eq!(one.menu_data.get(&4), Some(&1));
    let wire = |power| format!("execute if block 4 101 3 redstone_wire[power={power}]");
    until(&mut server, &wire(1), passed).await;
    all(
        &mut server,
        &[
            ("setblock 2 102 3 hopper", set),
            (
                "item replace block 2 102 3 container.0 with oak_planks 16",
                "Replaced a slot",
            ),
        ],
    )
    .await;
    // Hoppers spread the items evenly and skip the closed slot.
    let spread = "execute if items block 2 101 3 container.8 oak_planks[count=2]";
    until(&mut server, spread, passed).await;
    until(&mut server, &wire(9), passed).await;
    let middle = "execute if items block 2 101 3 container.4 *";
    all(&mut server, &[(middle, "Test failed")]).await;
    one.ordered_snapshot().await;
    let result = one.snapshot.slots[45].as_ref().expect("the result");
    assert_eq!((result.item, result.count), (id("chest"), 1));
    one.close_menu().await;

    // Every new signal makes one, and a lasting signal no more than that.
    for count in 1..=2 {
        let made = format!("execute if items block 2 101 4 container.0 chest[count={count}]");
        all(&mut server, &[("setblock 1 101 3 redstone_block", set)]).await;
        until(&mut server, &made, passed).await;
        all(
            &mut server,
            &[
                ("execute if block 2 101 3 crafter[triggered=true]", passed),
                ("setblock 1 101 3 air", set),
            ],
        )
        .await;
        until(
            &mut server,
            "execute if block 2 101 3 crafter[triggered=false,crafting=false]",
            passed,
        )
        .await;
    }
    // The comparator must see the empty crafter before it is filled again.
    until(&mut server, &wire(1), passed).await;
    all(
        &mut server,
        &[
            ("setblock 2 101 4 air", set),
            (
                "item replace block 2 102 3 container.0 with oak_planks 8",
                "Replaced a slot",
            ),
        ],
    )
    .await;
    until(&mut server, &wire(9), passed).await;
    all(&mut server, &[("setblock 1 101 3 redstone_block", set)]).await;
    let fallen = "execute if entity @e[type=item,nbt={Item:{id:\"minecraft:chest\"}}]";
    until(&mut server, fallen, "count: 1").await;

    // Dispensers place boxes with everything in them.
    let full = "with red_shulker_box[container=[{slot:0,item:{id:diamond,count:5}}]]";
    let fill = |y| format!("item replace block 6 {y} 6 container.0 {full}");
    let (low, high) = (fill(101), fill(103));
    all(
        &mut server,
        &[
            ("setblock 6 101 6 dispenser[facing=east]", set),
            ("setblock 6 103 6 dispenser[facing=east]", set),
            (&low, "Replaced a slot"),
            (&high, "Replaced a slot"),
            ("setblock 6 102 6 redstone_block", set),
        ],
    )
    .await;
    for (y, facing) in [(101, "up"), (103, "east")] {
        let placed = format!("execute if block 7 {y} 6 red_shulker_box[facing={facing}]");
        until(&mut server, &placed, passed).await;
        let inside = format!("execute if items block 7 {y} 6 container.0 diamond[count=5]");
        until(&mut server, &inside, passed).await;
        let spent = format!("execute if items block 6 {y} 6 container.0 *");
        all(&mut server, &[(&spent, "Test failed")]).await;
    }
    drop(one);
    server.stop().await;

    let mut server = Server::start(directory.path());
    let mut one = Client::join(&server.address, "One").await;
    opened(&mut one, crafter, 1, 7).await;
    assert_eq!(one.menu_data.get(&4), Some(&1));
    assert_eq!(one.menu_data.get(&9), Some(&1));
    drop(one);
    server.stop().await;
}

#[tokio::test]
#[ignore = "requires prepared official Minecraft 26.3 data"]
async fn beacons_give_their_effects_for_a_payment() {
    const EFFECT: i32 = 135;
    let directory = tempfile::tempdir().unwrap();
    let data = Path::new(env!("CARGO_MANIFEST_DIR")).join(".cache/vanilla/26.3");
    let catalog = zerqon_inventory::ItemCatalog::load(&data).unwrap();
    let id = |key: &str| catalog.item_id(&format!("minecraft:{key}")).unwrap().0 as i32;
    let mut server = Server::start_in_mode(directory.path(), "creative");
    let mut one = Client::join(&server.address, "One").await;
    let (set, filled) = ("Changed the block at", "Successfully filled");
    let beacon = [8, 105, 8];
    all(
        &mut server,
        &[
            ("fill 4 101 4 12 101 12 iron_block", filled),
            ("fill 5 102 5 11 102 11 gold_block", filled),
            ("fill 6 103 6 10 103 10 diamond_block", filled),
            ("fill 7 104 7 9 104 9 emerald_block", filled),
            ("tp One 6.5 104 6.5 0 0", "Teleported One"),
            ("setblock 8 105 8 beacon", set),
        ],
    )
    .await;
    heard(&mut one, "block.beacon.activate").await;
    one.creative_stack(36, item_stack(id("diamond"), 1)).await;
    opened(&mut one, beacon, 1, 9).await;
    assert_eq!(one.menu_data.get(&0), Some(&4));
    assert_eq!(one.menu_data.get(&1), Some(&0));

    // Nothing without a payment, and only pairs that the original offers.
    let (speed, haste, regeneration) = (0, 2, 9);
    one.send(53, &[1, speed, 1, regeneration]).await;
    one.ordered_snapshot().await;
    assert_eq!(one.menu_data.get(&1), Some(&0));
    one.menu_click(28, 0, 1).await;
    assert_eq!(one.snapshot.slots[0], item_stack(id("diamond"), 1));
    one.send(53, &[1, speed, 1, haste]).await;
    one.ordered_snapshot().await;
    assert_eq!(one.snapshot.slots[0], item_stack(id("diamond"), 1));
    one.send(53, &[1, speed, 1, regeneration]).await;
    one.ordered_snapshot().await;
    assert_eq!(one.snapshot.slots[0], None);
    assert_eq!(one.menu_data.get(&1), Some(&1));
    assert_eq!(one.menu_data.get(&2), Some(&10));
    one.close_menu().await;
    // The entity, the effect and its level.
    let gift = |effect| [one.entity as u8, effect, 0];
    let (first, second) = (gift(speed), gift(regeneration));
    wait_for(&mut one, EFFECT, &first).await;
    wait_for(&mut one, EFFECT, &second).await;
    drop(one);
    server.stop().await;

    // The choice outlives a restart, but not a hole in the pyramid.
    let mut server = Server::start(directory.path());
    let mut one = Client::join(&server.address, "One").await;
    let gift = [one.entity as u8, speed, 0];
    wait_for(&mut one, EFFECT, &gift).await;
    heard(&mut one, "block.beacon.ambient").await;
    all(&mut server, &[("setblock 8 104 8 stone", set)]).await;
    heard(&mut one, "block.beacon.deactivate").await;
    drop(one);
    server.stop().await;
}
