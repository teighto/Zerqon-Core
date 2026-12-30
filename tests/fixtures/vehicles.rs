//! Minecarts and boats on a real server.
use super::commands::{all, answering, until};
use super::*;

pub(super) const SET: &str = "Changed the block at";
pub(super) const FILLED: &str = "Successfully filled";

/// A floor in the air with nothing else around.
pub(super) async fn start(directory: &std::path::Path, mode: &str) -> (Server, Client) {
    let mut server = Server::start_in_mode(directory, mode);
    let client = Client::join(&server.address, "Driver").await;
    all(&mut server, &[("fill -4 99 -4 28 99 28 stone", FILLED)]).await;
    (server, client)
}

pub(super) fn found(kind: &str, more: &str) -> String {
    format!("execute if entity @e[type={kind}{more}]")
}

/// The number of an entity that was just put into the world.
pub(super) async fn appears(client: &mut Client, kind: i32) -> i32 {
    timeout(Duration::from_secs(10), async {
        loop {
            let (id, body) = client.read().await;
            client.inspect(id, &body).await;
            if id == 1 {
                let mut view = body.as_slice();
                let entity = get_varint(&mut view).unwrap();
                take(&mut view, 16).unwrap();
                if get_varint(&mut view).unwrap() == kind {
                    return entity;
                }
            }
        }
    })
    .await
    .unwrap_or_else(|_| panic!("no entity of type {kind}"))
}

/// Reads until the vehicle has exactly these passengers.
async fn carries(client: &mut Client, vehicle: i32, riders: &[i32]) {
    let mut wanted = Vec::new();
    put_varint(vehicle, &mut wanted);
    put_varint(riders.len() as i32, &mut wanted);
    for rider in riders {
        put_varint(*rider, &mut wanted);
    }
    timeout(Duration::from_secs(10), async {
        loop {
            let (id, body) = client.read().await;
            client.inspect(id, &body).await;
            if id == 109 && body == wanted {
                return;
            }
        }
    })
    .await
    .unwrap_or_else(|_| panic!("vehicle {vehicle} never carried {riders:?}"));
}

pub(super) async fn click(client: &mut Client, target: i32, sneaking: bool) {
    let mut body = Vec::new();
    put_varint(target, &mut body);
    body.extend_from_slice(&[0, 0, u8::from(sneaking)]);
    client.send(26, &body).await;
}

pub(super) async fn put_player(server: &mut Server, client: &mut Client, at: [f64; 3]) {
    server.command(&format!("tp Driver {:?} {:?} {:?}", at[0], at[1], at[2]));
    client.position = [f64::NAN; 3];
    timeout(Duration::from_secs(8), async {
        while client.position != at {
            let (id, body) = client.read().await;
            client.inspect(id, &body).await;
        }
    })
    .await
    .expect("teleport");
}

pub(super) fn entity_types() -> impl Fn(&str) -> i32 {
    let path = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
        .join(".cache/vanilla/26.3/generated/reports/registries.json");
    let registries: serde_json::Value =
        serde_json::from_slice(&std::fs::read(path).unwrap()).unwrap();
    move |key| {
        let entry = &registries["minecraft:entity_type"]["entries"][format!("minecraft:{key}")];
        entry["protocol_id"].as_i64().unwrap() as i32
    }
}

#[tokio::test]
#[ignore = "requires prepared official Minecraft 26.3 data"]
async fn powered_rails_drive_carts_over_detectors_and_junctions() {
    let directory = tempfile::tempdir().unwrap();
    let (mut server, mut client) = start(directory.path(), "creative").await;
    answering(&mut client, async {
        all(
            &mut server,
            &[
                ("setblock 1 100 4 stone", SET),
                ("setblock 2 99 4 redstone_block", SET),
                ("fill 2 100 4 14 100 4 rail[shape=east_west]", FILLED),
                ("setblock 2 100 4 powered_rail[shape=east_west]", SET),
                ("setblock 8 100 4 detector_rail[shape=east_west]", SET),
                ("setblock 10 99 4 redstone_block", SET),
                ("setblock 10 100 4 powered_rail[shape=east_west]", SET),
                ("setblock 8 100 5 redstone_lamp", SET),
                ("setblock 15 100 4 stone", SET),
                // Something that remembers a short signal.
                ("setblock 8 100 3 copper_bulb", SET),
            ],
        )
        .await;
        until(
            &mut server,
            "execute if block 2 100 4 powered_rail[powered=true]",
            "Test passed",
        )
        .await;
        // The wall behind the first rail pushes the cart away.
        all(
            &mut server,
            &[("summon minecart 2.5 100.1 4.5", "Summoned new Minecart")],
        )
        .await;
        until(
            &mut server,
            "execute if block 8 100 3 copper_bulb[lit=true]",
            "Test passed",
        )
        .await;
        until(
            &mut server,
            &found("minecart", ",x=12,y=100,z=4,dx=2,dy=1,dz=1"),
            "count: 1",
        )
        .await;
        // The signal ends once the cart is gone.
        until(
            &mut server,
            "execute if block 8 100 4 detector_rail[powered=false]",
            "Test passed",
        )
        .await;
        all(
            &mut server,
            &[("kill @e[type=minecart]", "Killed Minecart")],
        )
        .await;

        // Power runs eight rails far, not nine.
        all(
            &mut server,
            &[
                (
                    "fill 2 100 10 14 100 10 powered_rail[shape=east_west]",
                    FILLED,
                ),
                ("setblock 2 100 11 redstone_block", SET),
            ],
        )
        .await;
        until(
            &mut server,
            "execute if block 10 100 10 powered_rail[powered=true]",
            "Test passed",
        )
        .await;
        all(
            &mut server,
            &[
                (
                    "execute if block 11 100 10 powered_rail[powered=false]",
                    "Test passed",
                ),
                ("setblock 2 100 11 air", SET),
            ],
        )
        .await;
        until(
            &mut server,
            "execute if block 10 100 10 powered_rail[powered=false]",
            "Test passed",
        )
        .await;

        // A junction turns with its signal.
        all(
            &mut server,
            &[
                ("setblock 4 100 16 rail[shape=east_west]", SET),
                ("setblock 6 100 16 rail[shape=east_west]", SET),
                ("setblock 5 100 17 rail[shape=north_south]", SET),
                ("setblock 5 100 16 rail[shape=south_east]", SET),
                ("setblock 5 99 16 redstone_block", SET),
            ],
        )
        .await;
        until(
            &mut server,
            "execute if block 5 100 16 rail[shape=south_west]",
            "Test passed",
        )
        .await;
        all(&mut server, &[("setblock 5 99 16 stone", SET)]).await;
        until(
            &mut server,
            "execute if block 5 100 16 rail[shape=south_east]",
            "Test passed",
        )
        .await;
    })
    .await;
    drop(client);
    server.player_left("Driver").await;
    server.stop().await;
}

#[tokio::test]
#[ignore = "requires prepared official Minecraft 26.3 data"]
async fn hopper_carts_exchange_items_with_blocks_and_the_ground() {
    let directory = tempfile::tempdir().unwrap();
    let (mut server, mut client) = start(directory.path(), "creative").await;
    let cobble = |slot: &str, count: u8| {
        format!("{{Items:[{{Slot:{slot},id:\"minecraft:cobblestone\",count:{count}}}]}}")
    };
    answering(&mut client, async {
        // Out of a chest above, through the cart, into a hopper below.
        let filled = format!("summon chest_minecart 2.5 100.1 12.5 {}", cobble("26b", 40));
        all(
            &mut server,
            &[
                ("setblock 2 99 4 hopper[facing=down]", SET),
                ("setblock 2 98 4 chest", SET),
                ("setblock 2 100 4 rail", SET),
                ("setblock 2 101 4 chest", SET),
                (
                    "item replace block 2 101 4 container.0 with cobblestone 24",
                    "Replaced",
                ),
                ("summon hopper_minecart 2.5 100.1 4.5", "Summoned new"),
            ],
        )
        .await;
        until(&mut server, "data get block 2 98 4 Items", "count: 24").await;
        all(&mut server, &[("kill @e[type=hopper_minecart]", "Killed")]).await;

        // Whole stacks from the ground, but not on a powered activator rail.
        all(
            &mut server,
            &[
                ("setblock 8 100 4 activator_rail", SET),
                ("setblock 8 99 4 redstone_block", SET),
                ("summon hopper_minecart 8.5 100.1 4.5", "Summoned new"),
            ],
        )
        .await;
        until(
            &mut server,
            "data get entity @e[type=hopper_minecart,limit=1] Enabled",
            "0b",
        )
        .await;
        all(
            &mut server,
            &[(
                "summon item 8.5 101 4.5 {Item:{id:\"minecraft:diamond\",count:9}}",
                "Summoned new",
            )],
        )
        .await;
        server.live_through(20).await;
        all(
            &mut server,
            &[
                (&found("item", ""), "count: 1"),
                ("setblock 8 99 4 stone", SET),
            ],
        )
        .await;
        until(
            &mut server,
            "data get entity @e[type=hopper_minecart,limit=1] Items",
            "minecraft:diamond",
        )
        .await;
        until(&mut server, &found("item", ""), "Test failed").await;

        // A comparator sees how full the cart on a detector rail is.
        all(
            &mut server,
            &[
                ("setblock 2 100 12 detector_rail", SET),
                ("setblock 3 100 12 comparator[facing=west]", SET),
                ("setblock 4 100 12 redstone_wire", SET),
                (&filled, "Summoned new"),
            ],
        )
        .await;
        until(
            &mut server,
            "execute if block 4 100 12 redstone_wire[power=1]",
            "Test passed",
        )
        .await;
        // A hopper below empties it, and a dropper fills it again. The signal
        // of a detector rail would stop the hopper.
        all(
            &mut server,
            &[
                ("setblock 2 99 12 hopper[facing=down]", SET),
                ("setblock 2 98 12 chest", SET),
                ("setblock 2 100 12 rail", SET),
            ],
        )
        .await;
        until(&mut server, "data get block 2 98 12 Items", "count: 40").await;
        until(
            &mut server,
            "execute if block 4 100 12 redstone_wire[power=0]",
            "Test passed",
        )
        .await;
        all(
            &mut server,
            &[
                ("setblock 2 99 12 stone", SET),
                ("setblock 1 100 12 dropper[facing=east]", SET),
                (
                    "item replace block 1 100 12 container.0 with emerald 3",
                    "Replaced",
                ),
                ("setblock 0 100 12 redstone_block", SET),
            ],
        )
        .await;
        until(
            &mut server,
            "data get entity @e[type=chest_minecart,limit=1] Items",
            "minecraft:emerald",
        )
        .await;

        // A dispenser puts carts on rails and throws them where there are none.
        all(
            &mut server,
            &[
                ("setblock 20 100 4 rail", SET),
                ("setblock 19 100 4 dispenser[facing=east]", SET),
                (
                    "item replace block 19 100 4 container.0 with minecart",
                    "Replaced",
                ),
                ("setblock 18 100 4 redstone_block", SET),
                ("setblock 19 100 8 dispenser[facing=east]", SET),
                (
                    "item replace block 19 100 8 container.0 with minecart",
                    "Replaced",
                ),
                ("setblock 18 100 8 redstone_block", SET),
            ],
        )
        .await;
        until(
            &mut server,
            &found("minecart", ",x=20,y=100,z=4,dx=1,dy=1,dz=1"),
            "count: 1",
        )
        .await;
        until(&mut server, &found("item", ""), "count: 1").await;
    })
    .await;
    drop(client);
    server.player_left("Driver").await;
    server.stop().await;
}

#[tokio::test]
#[ignore = "requires prepared official Minecraft 26.3 data"]
async fn players_place_ride_open_and_break_carts() {
    let directory = tempfile::tempdir().unwrap();
    let types = entity_types();
    let (mut server, mut client) = start(directory.path(), "survival").await;
    all(
        &mut server,
        &[
            ("setblock 4 100 4 rail", SET),
            ("setblock 8 100 4 rail", SET),
            ("give Driver minecart 1", "Gave 1"),
            ("give Driver chest_minecart 1", "Gave 1"),
            ("give Driver cobblestone 20", "Gave 20"),
        ],
    )
    .await;
    put_player(&mut server, &mut client, [4.5, 100.0, 2.5]).await;
    client.send(66, &place_body([4, 100, 4], 1)).await;
    let cart = appears(&mut client, types("minecart")).await;
    client.ordered_snapshot().await;
    assert_eq!(client.snapshot.slots[36], None);
    // In, along with the cart, and out again.
    click(&mut client, cart, false).await;
    let driver = client.entity;
    carries(&mut client, cart, &[driver]).await;
    answering(
        &mut client,
        until(
            &mut server,
            "data modify entity @e[type=minecart,limit=1] Motion set value [0.0,0.0,0.3]",
            "Modified the data of Minecart",
        ),
    )
    .await;
    answering(
        &mut client,
        until(
            &mut server,
            &found("player", ",x=4,y=100,z=4,dx=1,dy=1,dz=3"),
            "count: 1",
        ),
    )
    .await;
    client.send(43, &[32]).await;
    carries(&mut client, cart, &[]).await;
    client.send(43, &[0]).await;
    // The command does the same.
    answering(&mut client, async {
        all(
            &mut server,
            &[
                (
                    "ride Driver mount @e[type=minecart,limit=1]",
                    "Driver started riding Minecart",
                ),
                (
                    "ride Driver mount @e[type=minecart,limit=1]",
                    "already riding",
                ),
                ("ride Driver dismount", "Driver stopped riding"),
                ("ride Driver dismount", "is not riding"),
                ("summon cow 12.5 100 12.5", "Summoned new Cow"),
                (
                    "ride @e[type=cow,limit=1] mount @e[type=minecart,limit=1]",
                    "Cow started riding Minecart",
                ),
            ],
        )
        .await;
        until(
            &mut server,
            &found("cow", ",x=4,y=100,z=4,dx=1,dy=1,dz=4"),
            "count: 1",
        )
        .await;
        all(&mut server, &[("kill @e[type=cow]", "Killed Cow")]).await;
    })
    .await;

    // Cargo.
    put_player(&mut server, &mut client, [8.5, 100.0, 2.5]).await;
    client.send(54, &1_i16.to_be_bytes()).await;
    client.send(66, &place_body([8, 100, 4], 2)).await;
    let chest = appears(&mut client, types("chest_minecart")).await;
    client.ordered_snapshot().await;
    click(&mut client, chest, false).await;
    client.ordered_snapshot().await;
    assert_eq!(client.menu_type, Some(2), "a window of three rows");
    // The third slot of the hotbar holds the stones.
    client.menu_click(56, 0, 1).await;
    assert_eq!(client.snapshot.slots[0].as_ref().unwrap().count, 20);
    client.close_menu().await;
    answering(
        &mut client,
        until(
            &mut server,
            "data get entity @e[type=chest_minecart,limit=1] Items",
            "count: 20",
        ),
    )
    .await;

    // Everything is there again after a restart.
    drop(client);
    server.player_left("Driver").await;
    server.stop().await;
    let mut server = Server::start_in_mode(directory.path(), "survival");
    let mut client = Client::join(&server.address, "Driver").await;
    // Joining may already have read the packet, so go away and come back.
    put_player(&mut server, &mut client, [300.5, 120.0, 0.5]).await;
    client.ordered_snapshot().await;
    // The server has to notice that the player is far away.
    answering(&mut client, server.live_through(20)).await;
    server.command("tp Driver 8.5 100.0 2.5");
    let chest = appears(&mut client, types("chest_minecart")).await;
    answering(&mut client, async {
        all(
            &mut server,
            &[
                (&found("minecart", ""), "count: 1"),
                (
                    "data get entity @e[type=chest_minecart,limit=1] Items",
                    "count: 20",
                ),
            ],
        )
        .await;
    })
    .await;
    // Blows with the bare hand add up until the cart and its cargo fall out.
    let mut target = Vec::new();
    put_varint(chest, &mut target);
    timeout(Duration::from_secs(20), async {
        loop {
            client.send(1, &target).await;
            let pause = tokio::time::Instant::now() + Duration::from_millis(300);
            while let Ok((id, body)) = tokio::time::timeout_at(pause, client.read()).await {
                client.inspect(id, &body).await;
                if id == 78 && body.ends_with(&target) {
                    return;
                }
            }
        }
    })
    .await
    .expect("the cart never broke");
    answering(&mut client, async {
        all(
            &mut server,
            &[(&found("chest_minecart", ""), "Test failed")],
        )
        .await;
    })
    .await;
    drop(client);
    server.player_left("Driver").await;
    server.stop().await;
}

#[tokio::test]
#[ignore = "requires prepared official Minecraft 26.3 data"]
async fn boats_swim_and_are_steered_and_carts_with_tnt_burst() {
    let directory = tempfile::tempdir().unwrap();
    let types = entity_types();
    let (mut server, mut client) = start(directory.path(), "creative").await;
    all(
        &mut server,
        &[
            ("fill 2 100 2 12 101 12 stone", FILLED),
            ("fill 3 100 3 11 101 11 water", FILLED),
            ("summon oak_boat 7.5 104 7.5", "Summoned new Oak Boat"),
        ],
    )
    .await;
    let boat = appears(&mut client, types("oak_boat")).await;
    answering(&mut client, async {
        server.live_through(60).await;
        // It floats on the water and does not sink.
        until(
            &mut server,
            &found("oak_boat", ",x=7,y=101,z=7,dx=1,dy=1,dz=1"),
            "count: 1",
        )
        .await;
    })
    .await;
    put_player(&mut server, &mut client, [7.5, 102.0, 9.5]).await;
    click(&mut client, boat, false).await;
    let driver = client.entity;
    carries(&mut client, boat, &[driver]).await;
    // The client at the oars says where the boat goes.
    let mut z = 7.5_f64;
    for _ in 0..10 {
        z -= 0.2;
        let mut body = Vec::new();
        for value in [7.5, 101.6, z] {
            body.extend_from_slice(&value.to_be_bytes());
        }
        body.extend_from_slice(&180.0_f32.to_be_bytes());
        body.extend_from_slice(&0.0_f32.to_be_bytes());
        body.push(0);
        client.send(34, &body).await;
        client.send(35, &[1, 1]).await;
        tokio::time::sleep(Duration::from_millis(60)).await;
    }
    answering(&mut client, async {
        until(
            &mut server,
            &found("oak_boat", ",x=7,y=101,z=5,dx=1,dy=1,dz=0.8"),
            "count: 1",
        )
        .await;
        // No boat goes through a wall.
    })
    .await;
    let mut body = Vec::new();
    for value in [7.5_f64, 101.6, -1.5] {
        body.extend_from_slice(&value.to_be_bytes());
    }
    body.extend_from_slice(&[0; 9]);
    client.send(34, &body).await;
    commands::wait_for(&mut client, 58, &[]).await;
    client.send(43, &[32]).await;
    carries(&mut client, boat, &[]).await;
    client.send(43, &[0]).await;

    answering(&mut client, async {
        all(
            &mut server,
            &[
                ("setblock 20 100 20 activator_rail", SET),
                ("setblock 21 100 20 dirt", SET),
                ("summon tnt_minecart 20.5 100.1 20.5", "Summoned new"),
                ("setblock 20 100 21 redstone_block", SET),
            ],
        )
        .await;
        until(&mut server, &found("tnt_minecart", ""), "Test failed").await;
        until(&mut server, "execute if block 21 100 20 air", "Test passed").await;
        // Carts spare the rails under them.
        all(
            &mut server,
            &[("execute if block 20 100 20 activator_rail", "Test passed")],
        )
        .await;
    })
    .await;
    drop(client);
    server.player_left("Driver").await;
    server.stop().await;
}

#[tokio::test]
#[ignore = "requires prepared official Minecraft 26.3 data"]
async fn weighted_plates_count_what_lies_on_them() {
    let directory = tempfile::tempdir().unwrap();
    let (mut server, mut client) = start(directory.path(), "creative").await;
    answering(&mut client, async {
        let drop = |at: [f64; 3], item: &str| {
            format!(
                "summon item {:?} {:?} {:?} {{Item:{{id:\"minecraft:{item}\",count:1}}}}",
                at[0], at[1], at[2]
            )
        };
        all(
            &mut server,
            &[
                ("setblock 4 100 4 light_weighted_pressure_plate", SET),
                ("setblock 8 100 4 heavy_weighted_pressure_plate", SET),
                ("setblock 12 100 4 oak_pressure_plate", SET),
                ("setblock 16 100 4 stone_pressure_plate", SET),
                ("setblock 5 100 4 redstone_wire", SET),
                (&drop([4.5, 100.1, 4.5], "stone"), "Summoned"),
                (&drop([4.5, 100.1, 4.5], "dirt"), "Summoned"),
                (&drop([4.5, 100.1, 4.5], "sand"), "Summoned"),
                (&drop([8.5, 100.1, 4.5], "stone"), "Summoned"),
                (&drop([12.5, 100.1, 4.5], "stone"), "Summoned"),
                (&drop([16.5, 100.1, 4.5], "stone"), "Summoned"),
            ],
        )
        .await;
        for (question, answer) in [
            (
                "4 100 4 light_weighted_pressure_plate[power=3]",
                "Test passed",
            ),
            ("5 100 4 redstone_wire[power=3]", "Test passed"),
            (
                "8 100 4 heavy_weighted_pressure_plate[power=1]",
                "Test passed",
            ),
            ("12 100 4 oak_pressure_plate[powered=true]", "Test passed"),
            (
                "16 100 4 stone_pressure_plate[powered=false]",
                "Test passed",
            ),
        ] {
            until(&mut server, &format!("execute if block {question}"), answer).await;
        }
        all(&mut server, &[("kill @e[type=item]", "Killed 6")]).await;
        until(
            &mut server,
            "execute if block 4 100 4 light_weighted_pressure_plate[power=0]",
            "Test passed",
        )
        .await;
        until(
            &mut server,
            "execute if block 5 100 4 redstone_wire[power=0]",
            "Test passed",
        )
        .await;
    })
    .await;
    drop(client);
    server.player_left("Driver").await;
    server.stop().await;
}
