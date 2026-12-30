//! Villages and other buildings: /locate finds them and /place builds them.
use super::{
    commands::{all, until},
    *,
};

/// The number of an eye of ender among the entity types.
const EYE: i32 = 51;

#[tokio::test(flavor = "multi_thread")]
#[ignore = "requires the native data pack"]
async fn structures_are_found_and_placed_by_commands() {
    let directory = tempfile::tempdir().unwrap();
    let mut server = Server::start_in_mode(directory.path(), "survival");
    all(
        &mut server,
        &[
            // A flat world grows none by itself.
            (
                "locate structure village_plains",
                "Could not find a structure of type \"minecraft:village_plains\" nearby",
            ),
            (
                "locate structure nowhere",
                "There is no structure with type \"minecraft:nowhere\"",
            ),
            (
                "place structure nowhere",
                "There is no structure with type \"minecraft:nowhere\"",
            ),
            (
                "place template nowhere",
                "There is no template with ID \"minecraft:nowhere\"",
            ),
            (
                "place jigsaw nowhere bottom 1",
                "There is no template pool with type \"minecraft:nowhere\"",
            ),
            (
                "place feature nowhere",
                "There is no feature with type \"minecraft:nowhere\"",
            ),
            ("forceload add 0 0 47 47", "Marked 9 chunks"),
            (
                "place template igloo/top 8 100 8",
                "Loaded template \"minecraft:igloo/top\" at 8, 100, 8",
            ),
            (
                "place template igloo/top 28 100 8 180 left_right 1.0 5 strict",
                "Loaded template \"minecraft:igloo/top\" at 28, 100, 8",
            ),
            (
                "place feature oak 8 64 28",
                "Placed \"minecraft:oak\" at 8, 64, 28",
            ),
            // The village below may cover it.
            ("execute if block 8 64 28 oak_log", "Test passed"),
            (
                "place jigsaw village/plains/town_centers bottom 1 24 80 24",
                "Generated jigsaw at 24, 80, 24|Failed to generate jigsaw",
            ),
            (
                "place structure village_plains 24 64 24",
                "Generated structure \"minecraft:village_plains\" at 24, 64, 24",
            ),
        ],
    )
    .await;
    // The buildings of the official program itself.
    let mut placed = Vec::new();
    for (name, at) in [
        ("desert_pyramid", "1600 64 0"),
        ("jungle_pyramid", "1600 64 160"),
        ("swamp_hut", "1600 64 320"),
        ("buried_treasure", "1600 64 480"),
        ("mineshaft", "3200 64 0"),
        ("mineshaft_mesa", "3200 64 800"),
        ("stronghold", "4800 64 0"),
        ("fortress", "4800 64 1600"),
    ] {
        placed.push((
            format!("place structure {name} {at}"),
            format!("Generated structure \"minecraft:{name}\" at "),
        ));
    }
    let placed: Vec<_> = placed
        .iter()
        .map(|(a, b)| (a.as_str(), b.as_str()))
        .collect();
    all(&mut server, &placed).await;
    all(
        &mut server,
        &[("forceload add 1600 320 1615 335", "Marked")],
    )
    .await;
    until(
        &mut server,
        "execute if entity @e[type=witch]",
        "Test passed",
    )
    .await;
    // Somebody lives in a village.
    until(
        &mut server,
        "execute if entity @e[type=villager]",
        "Test passed",
    )
    .await;
    server.stop().await;
}

#[tokio::test(flavor = "multi_thread")]
#[ignore = "requires the native data pack"]
async fn a_normal_world_has_villages_where_the_search_says() {
    let directory = tempfile::tempdir().unwrap();
    let mut server = Server::start_in_mode(directory.path(), "survival");
    server.stop().await;
    let path = directory.path().join("server.properties");
    let text = std::fs::read_to_string(&path).unwrap();
    let mut lines: Vec<_> = text
        .lines()
        .filter(|line| !line.starts_with("level-"))
        .collect();
    lines.extend(["level-type=normal", "level-seed=12345", "level-name=grown"]);
    std::fs::write(&path, lines.join("\n")).unwrap();
    let mut server = Server::start_in_mode(directory.path(), "survival");
    all(
        &mut server,
        &[
            (
                "locate structure village_snowy",
                "The nearest minecraft:village_snowy is at [-944, ~, 272]",
            ),
            (
                "locate structure #village",
                "The nearest #minecraft:village (minecraft:village_",
            ),
            (
                "execute in the_nether run locate structure nether_fossil",
                "The nearest minecraft:nether_fossil is at [",
            ),
            (
                "execute in the_nether run locate structure fortress",
                "The nearest minecraft:fortress is at [",
            ),
            (
                "locate structure mineshaft",
                "The nearest minecraft:mineshaft is at [",
            ),
            (
                "locate structure desert_pyramid",
                "The nearest minecraft:desert_pyramid is at [",
            ),
            (
                "locate structure #eye_of_ender_located",
                "The nearest #minecraft:eye_of_ender_located (minecraft:stronghold) is at [",
            ),
            (
                "locate structure end_city",
                "Could not find a structure of type \"minecraft:end_city\" nearby",
            ),
            (
                "forceload add -992 224 -897 303",
                "chunks in minecraft:overworld",
            ),
        ],
    )
    .await;
    until(
        &mut server,
        "execute positioned -944 100 272 if entity @e[type=villager,distance=..120]",
        "Test passed",
    )
    .await;
    // An eye of ender knows the way to the stronghold.
    let mut seeker = Client::join(&server.address, "Seeker").await;
    all(&mut server, &[("give Seeker ender_eye 2", "Gave 2")]).await;
    seeker.ordered_snapshot().await;
    let mut body = vec![0, 1];
    body.extend_from_slice(&[0; 8]);
    seeker.send(67, &body).await;
    let kind_of = |mut body: &[u8]| {
        let id = get_varint(&mut body).unwrap();
        take(&mut body, 16).unwrap();
        (id, get_varint(&mut body).unwrap())
    };
    let (mut eye, mut steps) = (None, 0);
    timeout(Duration::from_secs(30), async {
        // It flies for four seconds.
        while steps < 40 {
            let (id, body) = seeker.read().await;
            seeker.inspect(id, &body).await;
            if id == 1 && kind_of(&body).1 == EYE {
                eye = Some(kind_of(&body).0);
            }
            if id == 103 && get_varint(&mut body.as_slice()).ok() == eye {
                steps += 1;
            }
        }
    })
    .await
    .expect("the eye flies");
    seeker.ordered_snapshot().await;
    assert_eq!(seeker.snapshot.slots[36].as_ref().unwrap().count, 1);
    drop(seeker);
    server.stop().await;
}

#[tokio::test(flavor = "multi_thread")]
#[ignore = "requires the native data pack"]
async fn an_egg_tells_a_spawner_what_to_hatch() {
    let directory = tempfile::tempdir().unwrap();
    let mut server = Server::start_in_mode(directory.path(), "creative");
    let mut keeper = Client::join(&server.address, "Keeper").await;
    let near = "execute if entity @e[type=blaze]";
    all(
        &mut server,
        &[
            ("fill -8 100 -8 8 100 8 stone", "Successfully filled"),
            ("tp Keeper 0.5 101 0.5 0 0", "Teleported Keeper"),
            ("setblock 2 101 2 spawner", "Changed the block at"),
            ("give Keeper blaze_spawn_egg 1", "Gave 1"),
            (near, "Test failed"),
        ],
    )
    .await;
    keeper.ordered_snapshot().await;
    keeper.use_block([2, 101, 2], 1).await;
    until(&mut server, near, "Test passed").await;
    all(
        &mut server,
        &[("execute if block 2 101 2 spawner", "Test passed")],
    )
    .await;
    drop(keeper);
    server.stop().await;
}
