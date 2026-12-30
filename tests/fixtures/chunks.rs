//! Chunks that live without players, and what /locate finds.
use super::{
    commands::{all, until},
    *,
};

#[tokio::test(flavor = "multi_thread")]
#[ignore = "requires the native data pack"]
async fn forced_chunks_live_without_players_and_after_a_restart() {
    let directory = tempfile::tempdir().unwrap();
    let mut server = Server::start_in_mode(directory.path(), "survival");
    let far = "execute positioned 3208 100 3208";
    all(
        &mut server,
        &[
            ("forceload query", "No force loaded chunks were found in minecraft:overworld"),
            ("forceload add 3200 3200", "Marked chunk [200, 200] in minecraft:overworld to be force loaded"),
            ("forceload add 3200 3200", "No chunks were marked for force loading"),
            ("forceload query 3215 3215", "Chunk at [200, 200] in minecraft:overworld is marked for force loading"),
            ("forceload query 3216 3216", "is not marked for force loading"),
            ("forceload add 0 0 1000 1000", "Too many chunks in the specified area (maximum 256, but specified 3969)"),
            ("forceload add -1 -1 16 16", "Marked 9 chunks in minecraft:overworld from [-1, -1] to [1, 1] to be force loaded"),
            ("forceload remove -1 -1 16 16", "Unmarked 9 chunks in minecraft:overworld from [-1, -1] to [1, 1] for force loading"),
            ("forceload query", "A force loaded chunk was found in minecraft:overworld at: [200, 200]"),
            ("execute in the_nether run forceload query", "No force loaded chunks were found in minecraft:the_nether"),
            ("setblock 3208 99 3208 stone", "Changed the block at"),
            ("summon cow 3208.5 104 3208.5 {Tags:[\"far\"]}", "Summoned"),
        ],
    )
    .await;
    // Nobody has joined, and still the cow falls.
    until(
        &mut server,
        "execute positioned 3208.5 100 3208.5 if entity @e[tag=far,distance=..0.6]",
        "Test passed",
    )
    .await;
    server.stop().await;
    let mut server = Server::start_in_mode(directory.path(), "survival");
    until(
        &mut server,
        "execute if loaded 3208 100 3208",
        "Test passed",
    )
    .await;
    until(
        &mut server,
        &format!("{far} if block ~ 99 ~ stone"),
        "Test passed",
    )
    .await;
    all(
        &mut server,
        &[
            ("setblock 3210 101 3205 bell", "Changed the block at"),
            (
                &format!("{far} run locate poi meeting"),
                "The nearest minecraft:meeting is at [3210, ~, 3205] (3 blocks away)",
            ),
            (
                &format!("{far} run locate poi #minecraft:village"),
                "The nearest #minecraft:village (minecraft:meeting) is at",
            ),
            (
                &format!("{far} run locate poi lodestone"),
                "Could not find a point of interest of type \"minecraft:lodestone\"",
            ),
            (
                "execute in the_nether run locate biome warped_forest",
                "The nearest minecraft:warped_forest is at [",
            ),
            (
                "locate biome the_void",
                "Could not find a biome of type \"minecraft:the_void\" within a reasonable distance",
            ),
            ("locate biome nowhere", "Can't find element 'minecraft:nowhere'"),
            (
                "summon item 3205.5 101 3205.5 {Item:{id:\"minecraft:diamond\",count:3},PickupDelay:32767,Tags:[\"gem\"]}",
                "Summoned new Diamond",
            ),
            ("data get entity @e[tag=gem,limit=1] Item.count", "has the following contents: 3"),
            (
                "summon sheep 3205.5 101 3208.5 {Sheared:1b,Tags:[\"bald\"]}",
                "Summoned new Sheep",
            ),
            ("data get entity @e[tag=bald,limit=1] Sheared", "has the following contents: 1b"),
            ("forceload remove all", "Unmarked all force loaded chunks in minecraft:overworld"),
        ],
    )
    .await;
    server.stop().await;
}
