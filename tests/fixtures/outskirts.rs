//! The outer End, chorus fruit and what flying things do to blocks.
use super::commands::{all, answering, until};
use super::lair::travel;
use super::vehicles::{FILLED, SET, appears, entity_types, found, put_player, start};
use super::*;

/// The use of the held item, straight ahead.
fn use_held(sequence: i32) -> Vec<u8> {
    let mut body = vec![0];
    put_varint(sequence, &mut body);
    body.extend_from_slice(&[0; 8]);
    body
}

#[tokio::test(flavor = "multi_thread")]
#[ignore = "requires prepared official Minecraft 26.3 data"]
async fn blocks_break_burn_and_blow_up_when_something_hits_them() {
    let directory = tempfile::tempdir().unwrap();
    let (mut server, mut client) = start(directory.path(), "creative").await;
    let flower = "execute if block 7 100 4 chorus_flower";
    answering(&mut client, async {
        all(
            &mut server,
            &[
                ("gamerule random_tick_speed 0", "now set to"),
                ("gamerule projectiles_can_break_blocks false", "now set to"),
                ("setblock 7 99 4 end_stone", SET),
                ("setblock 7 100 4 chorus_flower", SET),
                ("setblock 5 100 4 dispenser[facing=east]", SET),
                (
                    "item replace block 5 100 4 container.0 with snowball 2",
                    "Replaced a slot",
                ),
                ("setblock 5 101 4 redstone_block", SET),
            ],
        )
        .await;
        server.live_through(20).await;
        all(
            &mut server,
            &[
                (flower, "Test passed"),
                (&found("snowball", ""), "Test failed"),
                ("gamerule projectiles_can_break_blocks true", "now set to"),
                ("setblock 5 101 4 air", SET),
            ],
        )
        .await;
        server.live_through(4).await;
        all(&mut server, &[("setblock 5 101 4 redstone_block", SET)]).await;
        until(&mut server, flower, "Test failed").await;
        until(&mut server, &found("item", ""), "Test passed").await;

        // A fire charge lights a campfire and TNT.
        all(
            &mut server,
            &[
                ("setblock 7 100 8 campfire[lit=false]", SET),
                // A campfire is too low for a shot from the side.
                ("setblock 7 103 8 dispenser[facing=down]", SET),
                (
                    "item replace block 7 103 8 container.0 with fire_charge",
                    "Replaced a slot",
                ),
                ("setblock 7 104 8 redstone_block", SET),
            ],
        )
        .await;
        until(
            &mut server,
            "execute if block 7 100 8 campfire[lit=true]",
            "Test passed",
        )
        .await;
        all(
            &mut server,
            &[
                ("setblock 7 100 12 tnt", SET),
                ("setblock 5 100 12 dispenser[facing=east]", SET),
                (
                    "item replace block 5 100 12 container.0 with fire_charge",
                    "Replaced a slot",
                ),
                ("setblock 5 101 12 redstone_block", SET),
            ],
        )
        .await;
        until(&mut server, "execute if block 7 100 12 tnt", "Test failed").await;
        all(&mut server, &[(&found("tnt", ""), "Test passed")]).await;
    })
    .await;

    // Rockets fly out as well.
    all(
        &mut server,
        &[
            ("setblock 5 100 2 dispenser[facing=east]", SET),
            (
                "item replace block 5 100 2 container.0 with firework_rocket",
                "Replaced a slot",
            ),
            ("setblock 5 101 2 redstone_block", SET),
        ],
    )
    .await;
    let rocket = entity_types()("firework_rocket");
    appears(&mut client, rocket).await;
    drop(client);
    server.stop().await;
}

#[tokio::test(flavor = "multi_thread")]
#[ignore = "requires prepared official Minecraft 26.3 data"]
async fn chorus_fruit_takes_the_eater_somewhere_near() {
    let directory = tempfile::tempdir().unwrap();
    let (mut server, mut client) = start(directory.path(), "survival").await;
    all(
        &mut server,
        &[
            ("fill -4 98 -4 28 98 28 stone", FILLED),
            ("give Driver chorus_fruit 3", "Gave 3"),
        ],
    )
    .await;
    let from = [12.5, 100.0, 12.5];
    put_player(&mut server, &mut client, from).await;
    client.send(43, &[65]).await;
    let mut moved = false;
    for sequence in 1..=3 {
        client.send(67, &use_held(sequence)).await;
        let pause = tokio::time::Instant::now() + Duration::from_millis(2600);
        while let Ok((id, body)) = tokio::time::timeout_at(pause, client.read()).await {
            client.inspect(id, &body).await;
        }
        if client.position != from {
            moved = true;
            break;
        }
    }
    let [x, y, z] = client.position;
    assert!(moved, "the fruit did nothing");
    assert!((x - from[0]).abs() <= 8.0 && (z - from[2]).abs() <= 8.0);
    // Either on the floor or, from a place under it, on the ground far below.
    assert!([64.0, 100.0].contains(&y.floor()), "{:?}", client.position);
    drop(client);
    server.stop().await;
}

#[tokio::test(flavor = "multi_thread")]
#[ignore = "requires prepared official Minecraft 26.3 data"]
async fn the_outer_end_has_the_cities_of_the_original() {
    let directory = tempfile::tempdir().unwrap();
    let mut server = Server::start_in_mode(directory.path(), "creative");
    server.stop().await;
    let path = directory.path().join("server.properties");
    let text = std::fs::read_to_string(&path).unwrap();
    let mut lines: Vec<_> = text
        .lines()
        .filter(|line| !line.starts_with("level-"))
        .collect();
    lines.extend(["level-type=normal", "level-seed=12345", "level-name=grown"]);
    std::fs::write(&path, lines.join("\n")).unwrap();
    let mut server = Server::start_in_mode(directory.path(), "creative");
    let mut client = Client::join(&server.address, "Hunter").await;
    all(
        &mut server,
        &[(
            "execute in the_end positioned 0 64 0 run locate structure end_city",
            "The nearest minecraft:end_city is at [992, ~, 384]",
        )],
    )
    .await;
    // A ship with its wings, guarded by shulkers.
    travel(&mut server, &mut client, [2037.5, 150.0, -312.5]).await;
    answering(&mut client, async {
        let end = "execute in the_end if ";
        for (question, near) in [
            (
                "entity @e[type=item_frame,",
                "x=2037,y=138,z=-320,distance=..3]",
            ),
            (
                "entity @e[type=shulker,",
                "x=2037,y=137,z=-319,distance=..4]",
            ),
            ("block 2037 141 -327 ", "dragon_wall_head"),
            ("block 2036 137 -320 ", "chest"),
        ] {
            until(
                &mut server,
                &format!("{end}{question}{near}"),
                "Test passed",
            )
            .await;
        }
        let wings = "execute in the_end run data get entity \
                     @e[type=item_frame,limit=1,x=2037,y=138,z=-320,distance=..3]";
        until(&mut server, wings, "minecraft:elytra").await;
    })
    .await;
    drop(client);
    server.stop().await;

    // The islands stay the same after a restart.
    let binding = directory
        .path()
        .join("worlds/grown_the_end/end-generator.json");
    let binding: serde_json::Value =
        serde_json::from_slice(&std::fs::read(binding).unwrap()).unwrap();
    assert_eq!(
        (&binding["version"], &binding["seed"]),
        (&2.into(), &12345.into())
    );
}
