//! Frames, paintings, armor stands, crystals and displays on a real server.
use super::commands::{all, answering, until, wait_for};
use super::vehicles::{FILLED, SET, appears, click, entity_types, found, put_player, start};
use super::*;

/// A click on one side of a block.
fn place_on(block: [i32; 3], side: u8, sequence: i32) -> Vec<u8> {
    let mut body = place_body(block, sequence);
    body[9] = side;
    body
}

/// Clicks until something appears. Right after a teleport the land around is
/// still on its way, and the server takes no clicks on it.
pub(super) async fn places(client: &mut Client, block: [i32; 3], kind: i32) -> i32 {
    for sequence in 10..30 {
        client.send(66, &place_on(block, 1, sequence)).await;
        let pause = tokio::time::Instant::now() + Duration::from_millis(500);
        while let Ok((id, body)) = tokio::time::timeout_at(pause, client.read()).await {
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
    }
    panic!("nothing of type {kind} could be placed");
}

pub(super) async fn hit(client: &mut Client, target: i32) {
    let mut body = Vec::new();
    put_varint(target, &mut body);
    client.send(1, &body).await;
}

/// Reads until the entity has disappeared.
pub(super) async fn vanishes(client: &mut Client, target: i32) {
    let mut ending = Vec::new();
    put_varint(target, &mut ending);
    timeout(Duration::from_secs(10), async {
        loop {
            let (id, body) = client.read().await;
            client.inspect(id, &body).await;
            if id == 78 && body.ends_with(&ending) {
                return;
            }
        }
    })
    .await
    .unwrap_or_else(|_| panic!("entity {target} never vanished"));
}

pub(super) async fn select(client: &mut Client, slot: i16) {
    client.send(54, &slot.to_be_bytes()).await;
}

pub(super) async fn finish(server: Server, client: Client) {
    let mut server = server;
    drop(client);
    server.player_left("Driver").await;
    server.stop().await;
}

#[tokio::test]
#[ignore = "requires prepared official Minecraft 26.3 data"]
async fn frames_hold_turn_and_lose_items_and_speak_to_comparators() {
    let directory = tempfile::tempdir().unwrap();
    let types = entity_types();
    let (mut server, mut client) = start(directory.path(), "survival").await;
    all(
        &mut server,
        &[
            // The frame hangs on the side of the stone that looks at the player.
            ("fill 2 100 6 6 103 6 stone", FILLED),
            ("setblock 4 100 7 stone", SET),
            ("setblock 4 100 8 stone", SET),
            ("setblock 4 101 7 comparator[facing=north]", SET),
            ("setblock 4 101 8 redstone_wire", SET),
            ("give Driver item_frame 2", "Gave 2"),
            ("give Driver compass 3", "Gave 3"),
            ("give Driver painting 1", "Gave 1"),
        ],
    )
    .await;
    put_player(&mut server, &mut client, [4.5, 100.0, 3.5]).await;
    client.send(66, &place_on([4, 101, 6], 2, 1)).await;
    let frame = appears(&mut client, types("item_frame")).await;
    client.ordered_snapshot().await;
    assert_eq!(client.snapshot.slots[36].as_ref().unwrap().count, 1);
    // There is no room for a second one.
    client.send(66, &place_on([4, 101, 6], 2, 2)).await;
    client.ordered_snapshot().await;
    assert_eq!(client.snapshot.slots[36].as_ref().unwrap().count, 1);
    // One compass goes in, two more clicks turn it.
    select(&mut client, 1).await;
    for _ in 0..3 {
        click(&mut client, frame, false).await;
        client.ordered_snapshot().await;
        assert_eq!(client.snapshot.slots[37].as_ref().unwrap().count, 2);
    }
    answering(&mut client, async {
        until(
            &mut server,
            "data get entity @e[type=item_frame,limit=1]",
            "ItemRotation: 2b",
        )
        .await;
        until(
            &mut server,
            "execute if block 4 101 8 redstone_wire[power=3]",
            "Test passed",
        )
        .await;
    })
    .await;
    // The first blow takes the item out, the second one the frame.
    hit(&mut client, frame).await;
    answering(&mut client, async {
        until(
            &mut server,
            "execute if block 4 101 8 redstone_wire[power=0]",
            "Test passed",
        )
        .await;
        all(&mut server, &[(&found("item_frame", ""), "count: 1")]).await;
    })
    .await;
    hit(&mut client, frame).await;
    vanishes(&mut client, frame).await;

    // The largest painting that fits on five by four blocks.
    select(&mut client, 2).await;
    client.send(66, &place_on([4, 101, 6], 2, 3)).await;
    let painting = appears(&mut client, types("painting")).await;
    answering(&mut client, async {
        until(&mut server, &found("painting", ""), "count: 1").await;
        all(
            &mut server,
            &[
                (
                    "data modify entity @e[type=painting,limit=1] variant set value \"nothing\"",
                    "Unknown painting minecraft:nothing",
                ),
                (
                    "data modify entity @e[type=painting,limit=1] variant set value \"kebab\"",
                    "Modified the data of Painting",
                ),
                (
                    "data modify entity @e[type=painting,limit=1] block_pos set value [I;4,101,5]",
                    "Modified the data of Painting|Nothing changed",
                ),
            ],
        )
        .await;
    })
    .await;
    // Without its wall it falls off.
    all(&mut server, &[("fill 2 100 6 6 103 6 air", FILLED)]).await;
    vanishes(&mut client, painting).await;
    answering(&mut client, async {
        all(&mut server, &[(&found("painting", ""), "Test failed")]).await;
    })
    .await;
    finish(server, client).await;
}

#[tokio::test]
#[ignore = "requires prepared official Minecraft 26.3 data"]
async fn stands_are_dressed_shot_and_kept_and_crystals_burst() {
    let directory = tempfile::tempdir().unwrap();
    let types = entity_types();
    let (mut server, mut client) = start(directory.path(), "survival").await;
    all(
        &mut server,
        &[
            ("give Driver armor_stand 1", "Gave 1"),
            ("give Driver iron_helmet 1", "Gave 1"),
            ("give Driver end_crystal 1", "Gave 1"),
        ],
    )
    .await;
    put_player(&mut server, &mut client, [4.5, 100.0, 2.5]).await;
    client.send(66, &place_on([4, 99, 4], 1, 1)).await;
    let stand = appears(&mut client, types("armor_stand")).await;
    client.ordered_snapshot().await;
    assert_eq!(client.snapshot.slots[36], None);
    select(&mut client, 1).await;
    click(&mut client, stand, false).await;
    client.ordered_snapshot().await;
    assert_eq!(client.snapshot.slots[37], None);
    answering(&mut client, async {
        all(
            &mut server,
            &[
                (
                    "data get entity @e[type=armor_stand,limit=1] equipment.head.id",
                    "minecraft:iron_helmet",
                ),
                (
                    "data merge entity @e[type=armor_stand,limit=1] {Small:1b,Pose:{Head:[10f,0f,0f]},CustomName:\"Bob\"}",
                    "Modified the data of Armor Stand",
                ),
                (
                    "data merge entity @e[type=armor_stand,limit=1] {Pose:{Tail:[0f,0f,0f]}}",
                    "A stand has no Tail",
                ),
                ("tp @e[type=armor_stand] 20.5 104 4.5", "Teleported Bob"),
            ],
        )
        .await;
        // It falls down to the floor.
        until(
            &mut server,
            &found("armor_stand", ",x=20,y=100,z=4,dx=1,dy=0,dz=1"),
            "count: 1",
        )
        .await;
        all(
            &mut server,
            &[
                (
                    "summon text_display 1 102 1 {text:{text:\"Hello\",color:\"red\"},billboard:\"center\",background:0,transformation:{translation:[0f,1f,0f],scale:[2f,2f,2f],left_rotation:[0f,0f,0f,1f],right_rotation:[0f,0f,0f,1f]}}",
                    "Summoned new Text Display",
                ),
                (
                    "summon block_display 2 102 1 {block_state:{Name:\"furnace\",Properties:{lit:\"true\"}}}",
                    "Summoned new Block Display",
                ),
                (
                    "summon block_display 2 102 1 {block_state:{Name:\"nothing\"}}",
                    "Command failed|unknown|Unknown",
                ),
                (
                    "summon item_display 3 102 1 {item:{id:\"diamond\",count:1},item_display:\"gui\"}",
                    "Summoned new Item Display",
                ),
                (
                    "summon interaction 6 102 1 {width:2f,height:3f,response:1b}",
                    "Summoned new Interaction",
                ),
                ("summon marker 7 102 1 {data:{a:1}}", "Summoned new Marker"),
                (&found("block_display", ""), "count: 1"),
                (
                    "data get entity @e[type=marker,limit=1] data.a",
                    "has the following contents: 1",
                ),
            ],
        )
        .await;
    })
    .await;

    // Everything is there again after a restart.
    finish(server, client).await;
    let mut server = Server::start_in_mode(directory.path(), "survival");
    let mut client = Client::join(&server.address, "Driver").await;
    put_player(&mut server, &mut client, [300.5, 120.0, 0.5]).await;
    client.ordered_snapshot().await;
    // The server has to notice that the player is far away.
    answering(&mut client, server.live_through(20)).await;
    server.command("tp Driver 22.5 100.0 2.5");
    let stand = appears(&mut client, types("armor_stand")).await;
    answering(&mut client, async {
        all(
            &mut server,
            &[
                (
                    "data get entity @e[type=armor_stand,limit=1] Pose.Head",
                    "10.0f",
                ),
                (
                    "data get entity @e[type=text_display,limit=1] text",
                    "Hello",
                ),
                (&found("item_display", ""), "count: 1"),
                // An arrow breaks a stand at once.
                ("setblock 14 100 4 dispenser[facing=east]", SET),
                (
                    "item replace block 14 100 4 container.0 with arrow",
                    "Replaced",
                ),
                ("setblock 13 100 4 redstone_block", SET),
            ],
        )
        .await;
    })
    .await;
    vanishes(&mut client, stand).await;
    answering(&mut client, async {
        until(
            &mut server,
            &found("item", ",nbt={Item:{id:\"minecraft:iron_helmet\"}}"),
            "count: 1",
        )
        .await;
        all(&mut server, &[("setblock 10 99 20 obsidian", SET)]).await;
    })
    .await;
    // Two arrows at once are enough for a cart.
    answering(&mut client, async {
        all(
            &mut server,
            &[
                ("setblock 20 100 10 rail", SET),
                ("summon minecart 20.5 100.1 10.5", "Summoned new Minecart"),
                (&found("minecart", ""), "count: 1"),
                ("setblock 17 100 10 dispenser[facing=east]", SET),
                ("setblock 23 100 10 dispenser[facing=west]", SET),
                (
                    "item replace block 17 100 10 container.0 with arrow",
                    "Replaced",
                ),
                (
                    "item replace block 23 100 10 container.0 with arrow",
                    "Replaced",
                ),
                ("setblock 16 100 10 redstone_block", SET),
                ("setblock 24 100 10 redstone_block", SET),
            ],
        )
        .await;
        until(&mut server, &found("minecart", ""), "Test failed").await;
    })
    .await;
    // A crystal stands only on obsidian and bedrock.
    put_player(&mut server, &mut client, [10.5, 100.0, 16.5]).await;
    all(
        &mut server,
        &[
            ("gamemode creative Driver", "Set Driver"),
            ("fill 9 100 19 11 100 19 stone", FILLED),
        ],
    )
    .await;
    select(&mut client, 2).await;
    client.send(66, &place_on([12, 99, 20], 1, 2)).await;
    let crystal = types("end_crystal");
    let crystal = places(&mut client, [10, 99, 20], crystal).await;
    answering(&mut client, async {
        all(
            &mut server,
            &[(
                "data get entity @e[type=end_crystal,limit=1] ShowBottom",
                "0b",
            )],
        )
        .await;
    })
    .await;
    hit(&mut client, crystal).await;
    // The explosion takes the wall between them.
    wait_for(&mut client, 36, &[]).await;
    answering(&mut client, async {
        until(&mut server, "execute if block 10 100 19 air", "Test passed").await;
        all(&mut server, &[(&found("end_crystal", ""), "Test failed")]).await;
    })
    .await;
    finish(server, client).await;
}
