//! Villages and other buildings: /locate finds them and /place builds them.
use super::{
    commands::{all, until},
    *,
};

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
    until(
        &mut server,
        "execute if block 8 64 28 oak_log",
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
                "The nearest minecraft:village_snowy is at [336, ~, 80]",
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
                "locate structure end_city",
                "Could not find a structure of type \"minecraft:end_city\" nearby",
            ),
            (
                "forceload add 288 16 383 95",
                "chunks in minecraft:overworld",
            ),
        ],
    )
    .await;
    until(
        &mut server,
        "execute positioned 336 130 80 if entity @e[type=villager,distance=..120]",
        "Test passed",
    )
    .await;
    server.stop().await;
}
