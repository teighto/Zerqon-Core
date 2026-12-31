//! /execute, selectors, scoreboards and block commands on a real server.
use super::*;

/// Everything is asked from the console, so every answer is one line there.
pub(super) async fn all(server: &mut Server, steps: &[(&str, &str)]) {
    for (command, expected) in steps {
        server.command(command);
        timeout(Duration::from_secs(8), async {
            loop {
                while let Ok(line) = server.lines.try_recv() {
                    if expected.split('|').any(|text| line.contains(text)) {
                        return;
                    }
                    assert!(!line.contains("Command failed"), "{command}: {line}");
                }
                tokio::time::sleep(Duration::from_millis(5)).await;
            }
        })
        .await
        .unwrap_or_else(|_| panic!("no answer '{expected}' to {command}"));
    }
}

/// Repeats a question whose answer comes with one of the next ticks.
pub(super) async fn until(server: &mut Server, command: &str, expected: &str) {
    until_within(server, 60, command, expected).await;
}

/// The same for something that chance may put off for long.
pub(super) async fn until_within(server: &mut Server, seconds: u64, command: &str, expected: &str) {
    let mut last = String::new();
    timeout(Duration::from_secs(seconds), async {
        loop {
            server.command(command);
            // A late answer must not pass for that of the next command.
            for _ in 0..500 {
                tokio::time::sleep(Duration::from_millis(10)).await;
                let mut answered = false;
                while let Ok(line) = server.lines.try_recv() {
                    if line.contains(expected) {
                        return;
                    }
                    last = line;
                    answered = true;
                }
                if answered {
                    break;
                }
            }
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
    })
    .await
    .unwrap_or_else(|_| panic!("never '{expected}' for {command}, but {last}"));
}

pub(super) async fn wait_for(client: &mut Client, wanted: i32, part: &[u8]) {
    timeout(Duration::from_secs(8), async {
        loop {
            let (id, body) = client.read().await;
            client.inspect(id, &body).await;
            if id == wanted
                && (part.is_empty() || body.windows(part.len()).any(|bytes| bytes == part))
            {
                return;
            }
        }
    })
    .await
    .unwrap_or_else(|_| panic!("missing packet {wanted}"));
}

/// The server drops a silent player after half a minute, and nothing changes
/// where nobody is. The player cannot be used after this.
pub(super) async fn answering(client: &mut Client, work: impl Future<Output = ()>) {
    tokio::pin!(work);
    loop {
        tokio::select! {
            () = &mut work => return,
            (id, body) = client.read() => client.inspect(id, &body).await,
        }
    }
}

#[tokio::test]
#[ignore = "requires prepared official Minecraft 26.3 data"]
async fn block_commands_copy_replace_and_test() {
    let directory = tempfile::tempdir().unwrap();
    let mut server = Server::start_in_mode(directory.path(), "creative");
    let _player = Client::join(&server.address, "Builder").await;
    all(
        &mut server,
        &[
            ("setblock 0 90 0 stone", "Changed the block at 0, 90, 0"),
            ("setblock 0 90 0 dirt keep", "Could not set the block"),
            (
                "fill 0 90 0 3 93 3 stone",
                "Successfully filled 63 block(s)",
            ),
            (
                "fill 0 90 0 3 93 3 glass hollow",
                "Successfully filled 64 block(s)",
            ),
            ("execute if block 1 91 1 air", "Test passed"),
            ("execute if block 0 90 0 stone", "Test failed"),
            (
                "execute if block 0 90 0 #minecraft:impermeable",
                "Test passed",
            ),
            (
                "fill 0 90 0 3 93 3 dirt replace glass",
                "Successfully filled 56 block(s)",
            ),
            (
                "setblock 1 91 1 oak_stairs[facing=east]",
                "Changed the block",
            ),
            ("clone 0 90 0 3 93 3 20 90 20", "Successfully cloned"),
            (
                "execute if block 21 91 21 oak_stairs[facing=east,half=bottom]",
                "Test passed",
            ),
            (
                "execute if blocks 0 90 0 3 93 3 20 90 20 all",
                "Test passed, count: 64",
            ),
            ("setblock 22 92 22 gold_block", "Changed the block"),
            (
                "execute if blocks 0 90 0 3 93 3 20 90 20 all",
                "Test failed",
            ),
            // Across two chunks and over itself.
            ("clone 0 90 0 3 93 3 2 90 0 masked", "overlap"),
            (
                "clone 0 90 0 3 93 3 14 90 0 masked move",
                "Successfully cloned 57",
            ),
            ("execute if block 0 90 0 air", "Test passed"),
            (
                "execute if block 15 91 1 oak_stairs[facing=east]",
                "Test passed",
            ),
            ("execute if block 17 93 3 dirt", "Test passed"),
        ],
    )
    .await;
    server.stop().await;
}

#[tokio::test]
#[ignore = "requires prepared official Minecraft 26.3 data"]
async fn selectors_and_execute_reach_players_and_mobs() {
    let directory = tempfile::tempdir().unwrap();
    let mut server = Server::start_in_mode(directory.path(), "creative");
    let mut one = Client::join(&server.address, "One").await;
    let _two = Client::join(&server.address, "Two").await;
    all(
        &mut server,
        &[
            ("fill -4 99 -4 12 99 12 stone", "Successfully filled 289"),
            ("gamerule spawn_mobs false", "spawn_mobs"),
            ("kill @e[type=!player]", "Killed|No entity was found"),
            (
                "tp One 0 100 0",
                "Teleported One to 0.500000, 100.000000, 0.500000",
            ),
            (
                "tp Two 10 100 0 90 0",
                "Teleported Two to 10.500000, 100.000000, 0.500000",
            ),
            ("summon cow 2 100 2", "Summoned"),
            ("summon pig 4 100 4", "Summoned"),
            ("summon pig 8 100 8", "Summoned"),
            ("execute if entity @e[type=pig]", "Test passed, count: 2"),
            ("execute if entity @a", "Test passed, count: 2"),
            (
                "execute positioned 0 100 0 if entity @a[distance=..3]",
                "Test passed, count: 1",
            ),
            (
                "execute positioned 9 100 0 run tag @p add near",
                "Added tag 'near' to Two",
            ),
            ("tag @a[tag=near] list", "Two has 1 tag"),
            ("tag @e[type=cow] add milk", "Added tag 'milk' to Cow"),
            (
                "execute as @a[name=One] at @s run tp @s ~ ~5 ~",
                "Teleported One to 0.500000, 105.000000",
            ),
            ("tp One Two", "Teleported One to Two"),
            ("tp @e[type=cow] 6 100 6", "Teleported Cow to 6.500000"),
            ("kill @e[type=pig]", "Killed 2 entities"),
            ("kill @e[type=cow,tag=milk]", "Killed Cow"),
            (
                "execute if entity @e[type=!player,type=!item]",
                "Test failed",
            ),
            (
                "execute in the_nether if dimension the_nether",
                "Test passed",
            ),
            ("give @a stick 3", "Gave 3 stick to 2 players"),
            (
                "clear One stick 0",
                "Found 3 matching item(s) on player One",
            ),
            (
                "clear One #minecraft:logs",
                "No items were found on player One",
            ),
            ("clear One stick 2", "Removed 2 item(s) from player One"),
            ("clear @a", "Removed 4 item(s) from 2 players"),
        ],
    )
    .await;
    server.command("tellraw @a [{\"selector\":\"@a[name=Two]\"},\" won\"]");
    wait_for(&mut one, 124, b"Two").await;
    server.stop().await;
}

#[tokio::test]
#[ignore = "requires prepared official Minecraft 26.3 data"]
async fn scoreboards_teams_and_bars_survive_a_restart() {
    let directory = tempfile::tempdir().unwrap();
    let mut server = Server::start_in_mode(directory.path(), "survival");
    let mut player = Client::join(&server.address, "Player").await;
    server.command("scoreboard objectives add points dummy \"My points\"");
    server.command("scoreboard objectives setdisplay sidebar points");
    wait_for(&mut player, 100, b"points").await;
    all(
        &mut server,
        &[
            (
                "scoreboard players set Player points 5",
                "Set [points] for Player to 5",
            ),
            ("scoreboard players add * points 2", "(now 7)"),
            (
                "scoreboard players set #two points 2",
                "Set [points] for #two to 2",
            ),
            (
                "scoreboard players operation Player points *= #two points",
                "Set [points] for Player to 14",
            ),
            (
                "execute if score Player points matches 10..20",
                "Test passed",
            ),
            (
                "execute if score Player points < #two points",
                "Test failed",
            ),
            (
                "execute if entity @a[scores={points=14}]",
                "Test passed, count: 1",
            ),
            (
                "execute store result score count points run execute if entity @a",
                "Test passed",
            ),
            (
                "scoreboard players get count points",
                "count has 1 [points]",
            ),
            (
                "scoreboard objectives add deaths deathCount",
                "Created new objective",
            ),
            (
                "scoreboard objectives add hearts health",
                "Created new objective",
            ),
            ("scoreboard players set Player hearts 3", "is read-only"),
            (
                "scoreboard objectives add ask trigger",
                "Created new objective",
            ),
            ("scoreboard players enable Player ask", "nabled"),
            ("team add red \"Red team\"", "Created team [Red team]"),
            ("team modify red color red", "Updated"),
            ("team modify red friendlyFire false", "Updated"),
            ("team join red Player", "Added Player to team [red]"),
            ("execute if entity @a[team=red]", "Test passed"),
            (
                "bossbar add test:bar \"Boss\"",
                "Created custom bossbar [Boss]",
            ),
            ("bossbar set test:bar value 40", "has changed its value"),
            ("tag Player add kept", "Added tag 'kept' to Player"),
        ],
    )
    .await;
    server.command("bossbar set test:bar players @a");
    wait_for(&mut player, 9, b"Boss").await;
    player.command("trigger ask set 7").await;
    player
        .chat_containing("Triggered [ask] (set value to 7)")
        .await;
    player.command("trigger ask set 8").await;
    player
        .chat_containing("You cannot trigger this objective yet")
        .await;
    server.confirmed("kill Player", "Killed Player").await;
    until(
        &mut server,
        "execute if score Player deaths matches 1",
        "Test passed",
    )
    .await;
    drop(player);
    server.player_left("Player").await;
    server.stop().await;
    drop(server);

    let mut server = Server::start_in_mode(directory.path(), "survival");
    let player = Client::join(&server.address, "Player").await;
    // Sent while the player joins.
    for (id, part) in [
        (108, "My points"),
        (100, "points"),
        (112, "#two"),
        (111, "Red team"),
        (9, "Boss"),
    ] {
        let known = |(kind, body): &(i32, Vec<u8>)| {
            *kind == id
                && body
                    .windows(part.len())
                    .any(|bytes| bytes == part.as_bytes())
        };
        assert!(player.board.iter().any(known), "{id} {part}");
    }
    all(
        &mut server,
        &[
            (
                "scoreboard players get Player points",
                "Player has 14 [points]",
            ),
            ("scoreboard players get Player ask", "Player has 7 [ask]"),
            ("team list red", "Player"),
            ("tag Player list", "kept"),
            ("bossbar get test:bar value", "has a value of 40"),
            (
                "scoreboard objectives remove points",
                "Removed objective [points]",
            ),
        ],
    )
    .await;
    server.stop().await;
}

#[tokio::test]
#[ignore = "requires prepared official Minecraft 26.3 data"]
async fn data_items_and_functions_work_and_survive_a_restart() {
    let directory = tempfile::tempdir().unwrap();
    let mut server = Server::start_in_mode(directory.path(), "survival");
    let mut player = Client::join(&server.address, "Player").await;
    all(
        &mut server,
        &[
            // The storage.
            (
                "data merge storage test:a {n: 5, list: [1, 2], who: {name: \"Bob\"}}",
                "Modified the data of storage test:a",
            ),
            (
                "data get storage test:a n",
                "storage test:a has the following contents: 5",
            ),
            (
                "data modify storage test:a list append value 3",
                "Modified the data",
            ),
            ("data get storage test:a list[-1]", "contents: 3"),
            (
                "data modify storage test:a list insert 0 from storage test:a n",
                "Modified the data",
            ),
            ("data get storage test:a list[0]", "contents: 5"),
            (
                "data modify storage test:a cut set string storage test:a who.name 0 2",
                "Modified the data",
            ),
            ("data get storage test:a cut", "contents: \"Bo\""),
            ("data remove storage test:a list[0]", "Modified the data"),
            ("data get storage test:a list", "[1, 2, 3]"),
            ("data get storage test:a n 2.5", "is 12"),
            ("execute if data storage test:a list[]", "count: 3"),
            ("execute unless data storage test:a nothing", "Test passed"),
            (
                "execute store result storage test:a players int 10 run execute if entity @a",
                "Test passed",
            ),
            ("data get storage test:a players", "contents: 10"),
            // Items in blocks and players.
            ("setblock 0 90 0 chest", "Changed the block"),
            (
                "item replace block 0 90 0 container.4 with diamond_sword[damage=7] 1",
                "Replaced a slot",
            ),
            ("data get block 0 90 0 Items[0].Slot", "contents: 4"),
            (
                "execute if items block 0 90 0 container.* diamond_sword[damage=7]",
                "count: 1",
            ),
            (
                "execute if items block 0 90 0 container.* diamond_sword[damage=8]",
                "Test failed",
            ),
            (
                "item replace entity Player hotbar.2 from block 0 90 0 container.4",
                "Replaced a slot",
            ),
            (
                "execute if items entity Player hotbar.2 diamond_sword",
                "count: 1",
            ),
            (
                "give Player stick[custom_data={magic:1b}] 5",
                "Gave 5 stick to Player",
            ),
            (
                "execute if items entity Player container.* *[custom_data~{magic:1b}]",
                "count: 5",
            ),
            (
                "item replace entity Player hotbar.2 with air",
                "Replaced a slot",
            ),
            ("execute if items entity Player hotbar.2 *", "Test failed"),
            // Mobs.
            ("summon sheep 6 70 6", "Summoned"),
            (
                "data modify entity @e[type=sheep,limit=1] Health set value 3.0f",
                "Modified the data",
            ),
            (
                "data get entity @e[type=sheep,limit=1] Health",
                "contents: 3.0f",
            ),
            (
                "data modify entity @e[type=sheep,limit=1] Tags append value \"wool\"",
                "Modified the data",
            ),
            ("execute if entity @e[tag=wool]", "count: 1"),
            (
                "data merge entity Player {Health: 1f}",
                "Unable to modify player data",
            ),
            ("data get entity Player playerGameType", "contents: 0"),
            ("random value 5..5", "The range must hold"),
            ("random value 1..6 test:dice", "Randomized value"),
            ("stopwatch create test:watch", "Created"),
            ("execute if stopwatch test:watch 0..100", "Test passed"),
            ("tick query", "The game is running normally|can't keep up"),
            ("tick step", "must be frozen first"),
            ("tick freeze", "The game is frozen"),
            ("tick step 5", "Stepping 5 tick(s)"),
            ("tick unfreeze", "The game is running normally"),
            ("tick rate 40", "Set the target tick rate to 40.0"),
            ("tick rate 20", "Set the target tick rate to 20.0"),
            ("tick sprint 20", "The game is sprinting"),
        ],
    )
    .await;
    wait_for(&mut player, 130, &20.0_f32.to_be_bytes()).await;
    drop(player);
    server.player_left("Player").await;
    server.stop().await;
    drop(server);

    // A data pack in the folder of the world.
    let world = directory.path().join("worlds/world");
    assert!(world.join("commands.json").is_file());
    assert!(world.join("datapacks").is_dir());
    let pack = world.join("datapacks/game");
    let functions = pack.join("data/game/function");
    let tags = pack.join("data/minecraft/tags/function");
    std::fs::create_dir_all(&functions).unwrap();
    std::fs::create_dir_all(&tags).unwrap();
    std::fs::write(
        pack.join("pack.mcmeta"),
        r#"{"pack":{"description":"Test","min_format":90,"max_format":200}}"#,
    )
    .unwrap();
    for (name, text) in [
        ("begin", "scoreboard objectives add count dummy\n"),
        ("each", "scoreboard players add #ticks count 1\n"),
        (
            "down",
            "scoreboard players remove #n count 1\nexecute if score #n count matches 1.. run function game:down\n",
        ),
        ("seven", "return 7\nscoreboard players set #never count 1\n"),
        ("macro", "$scoreboard players set $(who) count $(value)\n"),
        ("later", "scoreboard players set #later count 1\n"),
    ] {
        std::fs::write(functions.join(format!("{name}.mcfunction")), text).unwrap();
    }
    std::fs::write(tags.join("load.json"), r#"{"values":["game:begin"]}"#).unwrap();
    std::fs::write(tags.join("tick.json"), r#"{"values":["game:each"]}"#).unwrap();

    let mut server = Server::start_in_mode(directory.path(), "survival");
    all(
        &mut server,
        &[
            ("data get storage test:a who.name", "contents: \"Bob\""),
            ("stopwatch query test:watch", "test:watch"),
            ("datapack list", "game"),
            ("scoreboard players set #n count 50", "Set [count]"),
            ("function game:down", "game:down"),
            ("scoreboard players get #n count", "#n has 0 [count]"),
            (
                "execute store result score #seven count run function game:seven",
                "",
            ),
            (
                "scoreboard players get #seven count",
                "#seven has 7 [count]",
            ),
            ("execute if function game:seven", "Test passed"),
            ("function game:macro {who: \"#m\", value: 12}", "game:macro"),
            ("scoreboard players get #m count", "#m has 12 [count]"),
            ("schedule function game:later 5t", "game:later"),
        ],
    )
    .await;
    until(
        &mut server,
        "execute if score #later count matches 1",
        "Test passed",
    )
    .await;
    until(
        &mut server,
        "execute if score #ticks count matches 5..",
        "Test passed",
    )
    .await;
    std::fs::write(functions.join("seven.mcfunction"), "return 8\n").unwrap();
    all(
        &mut server,
        &[
            ("reload", "eload"),
            (
                "execute store result score #seven count run function game:seven",
                "",
            ),
            (
                "scoreboard players get #seven count",
                "#seven has 8 [count]",
            ),
            ("datapack disable \"file/game\"", "isabl"),
            ("function game:seven", "Unknown function|unknown"),
        ],
    )
    .await;
    server.stop().await;
}

#[tokio::test]
#[ignore = "requires prepared official Minecraft 26.3 data"]
async fn adventure_and_spectator_players_leave_the_world_alone() {
    let directory = tempfile::tempdir().unwrap();
    let mut server = Server::start_in_mode(directory.path(), "survival");
    let mut player = Client::join(&server.address, "Player").await;
    let mut other = Client::join(&server.address, "Other").await;
    all(
        &mut server,
        &[
            ("gamemode adventure Player", "Adventure Mode"),
            ("fill 0 99 0 6 99 6 stone", "Successfully filled 49"),
            ("setblock 1 100 1 stone", "Changed the block"),
            ("setblock 0 100 2 lever[face=floor]", "Changed the block"),
            ("give Player dirt 1", "Gave 1"),
            ("tp Player 0 100 0", "Teleported"),
            ("tp Other 3 100 0", "Teleported"),
        ],
    )
    .await;
    player.sync().await;
    player.send(54, &0_i16.to_be_bytes()).await;
    // An adventure player cannot place, but can use a lever.
    player.use_block([1, 100, 1], 1).await;
    player.use_block([0, 100, 2], 2).await;
    all(
        &mut server,
        &[
            ("execute if block 1 101 1 air", "Test passed"),
            (
                "execute if block 0 100 2 lever[powered=true]",
                "Test passed",
            ),
            ("execute if entity @a[gamemode=adventure]", "count: 1"),
            ("spectate Other Player", "is not in spectator mode"),
        ],
    )
    .await;
    server.command("gamemode spectator Player");
    // The other player sees them vanish, the player gets the new abilities.
    wait_for(&mut player, 65, &[7]).await;
    wait_for(&mut other, 78, &[]).await;
    all(
        &mut server,
        &[
            ("setblock 2 100 2 stone_pressure_plate", "Changed the block"),
            ("tp Player 2 100 2", "Teleported"),
            ("damage Player 5", "invulnerable|not|could"),
            ("data get entity Player playerGameType", "contents: 3"),
            ("spectate Other Player", "Now spectating Other"),
        ],
    )
    .await;
    wait_for(&mut player, 95, &[]).await;
    tokio::time::sleep(Duration::from_millis(500)).await;
    all(
        &mut server,
        &[(
            "execute if block 2 100 2 stone_pressure_plate[powered=false]",
            "Test passed",
        )],
    )
    .await;
    // Sneaking gives the own eyes back.
    player.send(43, &[32]).await;
    wait_for(&mut player, 95, &[]).await;
    drop(player);
    server.player_left("Player").await;
    server.stop().await;
    drop(server);
    // The mode is saved.
    let mut server = Server::start_in_mode(directory.path(), "survival");
    let _player = Client::join(&server.address, "Player").await;
    all(
        &mut server,
        &[("execute if entity @a[gamemode=spectator]", "count: 1")],
    )
    .await;
    server.stop().await;
}

#[tokio::test]
#[ignore = "requires prepared official Minecraft 26.3 data"]
async fn game_rules_have_vanilla_names_limits_and_effects() {
    let directory = tempfile::tempdir().unwrap();
    let mut server = Server::start_in_mode(directory.path(), "creative");
    let mut one = Client::join(&server.address, "One").await;
    all(
        &mut server,
        &[
            (
                "gamerule random_tick_speed",
                "Game rule random_tick_speed is currently set to 3",
            ),
            (
                "gamerule randomTickSpeed 0",
                "Game rule random_tick_speed is now set to 0",
            ),
            (
                "gamerule random_tick_speed 0",
                "Game rule random_tick_speed is already set to 0",
            ),
            (
                "gamerule max_snow_accumulation_height 9",
                "Integer must not be more than 8, found 9",
            ),
            (
                "gamerule fire_spread_radius_around_player -1",
                "is now set to -1",
            ),
            ("gamerule raids maybe", "provided string was not"),
            ("gamerule no_such_rule", "Unknown game rule"),
            ("gamerule max_block_modifications 8", "is now set to 8"),
            ("fill 0 100 0 2 102 2 stone", "maximum 8, specified 27"),
            ("fill 0 100 0 1 101 1 stone", "Successfully filled 8"),
            ("gamerule immediate_respawn true", "is now set to true"),
        ],
    )
    .await;
    // Event 11 with 1.0 lets the client skip its death screen.
    wait_for(&mut one, 39, &[11, 0x3f, 0x80, 0, 0]).await;
    all(
        &mut server,
        &[("gamerule reduced_debug_info true", "is now set to true")],
    )
    .await;
    wait_for(&mut one, 34, &[22]).await;
    drop(one);
    server.player_left("One").await;
    server.stop().await;
    let mut server = Server::start_in_mode(directory.path(), "creative");
    all(
        &mut server,
        &[
            ("gamerule random_tick_speed", "currently set to 0"),
            (
                "gamerule fire_spread_radius_around_player",
                "currently set to -1",
            ),
            ("gamerule immediate_respawn", "currently set to true"),
            ("gamerule pvp", "currently set to true"),
        ],
    )
    .await;
    server.stop().await;
}

#[tokio::test(flavor = "multi_thread")]
#[ignore = "requires the native data pack"]
async fn loot_particles_rotation_and_saving_follow_the_original() {
    let directory = tempfile::tempdir().unwrap();
    let mut server = Server::start_in_mode(directory.path(), "survival");
    let mut one = Client::join(&server.address, "One").await;
    all(
        &mut server,
        &[
            ("fill -2 100 -2 6 100 6 stone", "Successfully filled"),
            ("tp One 0.5 101 0.5 0 0", "Teleported One"),
            ("setblock 2 101 2 chest", "Changed the block at"),
            ("setblock 3 101 2 iron_ore", "Changed the block at"),
            (
                "loot insert 2 101 2 loot minecraft:chests/simple_dungeon",
                "from loot table minecraft:chests/simple_dungeon",
            ),
            (
                "execute if items block 2 101 2 container.* *",
                "Test passed",
            ),
            (
                "loot replace block 2 101 2 container.0 mine 3 101 2 iron_pickaxe",
                "Dropped 1 Raw Iron",
            ),
            (
                "execute if items block 2 101 2 container.0 raw_iron",
                "Test passed, count: 1",
            ),
            ("loot give One mine 3 101 2 stick", "Dropped 1 Raw Iron"),
            (
                "loot give One fish minecraft:gameplay/fishing/fish 0 100 0",
                "from loot table minecraft:gameplay/fishing/fish",
            ),
            ("execute if items entity One hotbar.0 *", "Test passed"),
            ("loot give One loot no:such", "Can't find element 'no:such'"),
            ("summon zombie 4 101 4", "Summoned new Zombie"),
            (
                "loot spawn 0 101 3 kill @e[type=zombie,limit=1]",
                "from loot table minecraft:entities/zombie",
            ),
            ("rotate @e[type=zombie,limit=1] 90 10", "Rotated Zombie"),
            ("swing @e[type=zombie]", "Made Zombie swing an arm"),
            ("rotate One facing 0.5 102.62 9", "Rotated One"),
            ("list uuids", "of a max of"),
            ("save-off", "Automatic saving is now disabled"),
            ("save-off", "Saving is already turned off"),
            ("save-all", "Saved the game"),
            ("save-on", "Automatic saving is now enabled"),
            ("save-on", "Saving is already turned on"),
            ("particle flame 0 102 3", "Displaying particle Flame"),
            (
                "particle dust{color:[1.0,0.0,0.0],scale:2.0} 0 102 3 0 0 0 0 5 force One",
                "Displaying particle Dust",
            ),
            ("particle dust 0 102 3", "No key color"),
            ("particle no_such 0 102 3", "Unknown particle"),
            ("particle flame 0 300 3", "not visible for anybody"),
        ],
    )
    .await;
    // The options of dust: packed color, then the size.
    wait_for(&mut one, 48, &[0xff, 0xff, 0, 0, 0x40, 0, 0, 0]).await;
    drop(one);
    server.player_left("One").await;
    server.stop().await;
}

#[tokio::test(flavor = "multi_thread")]
#[ignore = "requires the native data pack"]
async fn blocks_change_by_themselves_as_in_the_original() {
    let directory = tempfile::tempdir().unwrap();
    let mut server = Server::start_in_mode(directory.path(), "creative");
    let mut one = Client::join(&server.address, "One").await;
    all(
        &mut server,
        &[
            ("time set noon", "Set the time"),
            (
                "gamerule fire_spread_radius_around_player 0",
                "is now set to",
            ),
            ("fill -2 100 -2 12 100 12 stone", "Successfully filled"),
            ("tp One 0.5 101 0.5 0 0", "Teleported One"),
            // Leaves without a log, and leaves that a player placed.
            (
                "setblock 2 103 2 oak_leaves[persistent=false,distance=1]",
                "Changed the block at",
            ),
            (
                "setblock 4 103 2 oak_leaves[persistent=true]",
                "Changed the block at",
            ),
            ("setblock 2 100 5 grass_block", "Changed the block at"),
            ("setblock 3 100 5 dirt", "Changed the block at"),
            ("setblock 5 101 5 copper_block", "Changed the block at"),
            ("fill 8 101 1 8 106 1 stone", "Successfully filled"),
            // The vine can grow only down: with enough others around it stops.
            ("fill 7 101 1 7 107 3 stone", "Successfully filled"),
            ("fill 9 101 1 9 107 3 stone", "Successfully filled"),
            ("fill 8 106 3 8 107 3 stone", "Successfully filled"),
            ("setblock 8 107 2 stone", "Changed the block at"),
            ("setblock 8 106 2 vine[north=true]", "Changed the block at"),
            ("setblock 0 101 9 netherrack", "Changed the block at"),
            ("setblock 0 102 9 fire", "Changed the block at"),
            ("setblock 1 102 9 oak_planks", "Changed the block at"),
            ("gamerule spread_vines false", "is now set to"),
            ("gamerule random_tick_speed 1000", "is now set to"),
        ],
    )
    .await;
    answering(&mut one, async {
        until(&mut server, "execute if block 2 103 2 air", "Test passed").await;
        until(
            &mut server,
            "execute if block 3 100 5 grass_block",
            "Test passed",
        )
        .await;
        until(
            &mut server,
            "execute unless block 5 101 5 copper_block",
            "Test passed",
        )
        .await;
        all(
            &mut server,
            &[
                ("execute if block 4 103 2 oak_leaves", "Test passed"),
                // The rules held these back all the time.
                ("execute if block 8 105 2 air", "Test passed"),
                ("execute if block 0 102 9 fire", "Test passed"),
                ("execute if block 1 102 9 oak_planks", "Test passed"),
                ("gamerule spread_vines true", "is now set to"),
                (
                    "gamerule fire_spread_radius_around_player 128",
                    "is now set to",
                ),
            ],
        )
        .await;
        until(&mut server, "execute if block 8 105 2 vine", "Test passed").await;
        // Fire takes its time: half a minute on average.
        // So many random ticks would keep the server from being that fast.
        all(
            &mut server,
            &[
                ("gamerule random_tick_speed 3", "is now set to"),
                ("tick rate 100", "tick rate"),
            ],
        )
        .await;
        let burnt = "execute unless block 1 102 9 oak_planks";
        until(&mut server, burnt, "Test passed").await;
    })
    .await;
    drop(one);
    server.player_left("One").await;
    server.stop().await;
}

#[tokio::test]
#[ignore = "requires prepared official Minecraft 26.3 data"]
async fn biomes_can_be_painted_and_stay() {
    let directory = tempfile::tempdir().unwrap();
    let mut server = Server::start_in_mode(directory.path(), "creative");
    let mut painter = Client::join(&server.address, "Painter").await;
    all(
        &mut server,
        &[
            ("execute if biome 5 64 5 plains", "Test passed"),
            (
                "fillbiome 0 60 0 17 70 9 minecraft:nowhere",
                "Can't find element 'minecraft:nowhere' of type 'minecraft:worldgen/biome'",
            ),
            (
                "fillbiome 0 -64 0 200 200 200 desert",
                "Too many blocks in the specified volume (maximum 32768",
            ),
            // No rule lets one command take the whole world.
            (
                "gamerule max_block_modifications 2147483647",
                "is now set to",
            ),
            (
                "fillbiome -4000 -64 -4000 4000 300 4000 desert",
                "Too many blocks in the specified volume (maximum 1048576",
            ),
            ("gamerule max_block_modifications 32768", "is now set to"),
            // Five by three by three cells, in two chunks.
            (
                "fillbiome 17 70 9 0 60 0 desert",
                "45 biome entry/entries set between 0, 60, 0 and 16, 68, 8",
            ),
        ],
    )
    .await;
    // The client learns only the biomes of the changed chunks.
    wait_for(&mut painter, 13, &[]).await;
    let kept = [
        ("execute if biome 5 64 5 desert", "Test passed"),
        ("execute if biome 19 71 11 desert", "Test passed"),
        ("execute if biome 20 64 5 plains", "Test passed"),
        ("execute if biome 5 72 5 plains", "Test passed"),
        (
            "execute if biome 5 64 5 #minecraft:is_forest",
            "Test failed",
        ),
    ];
    all(&mut server, &kept).await;
    all(
        &mut server,
        &[
            (
                "fillbiome 0 60 0 17 70 9 desert",
                "No biome entries were changed",
            ),
            (
                "fillbiome 0 60 0 3 90 3 jungle replace #minecraft:is_jungle",
                "No biome entries were changed",
            ),
            (
                "fillbiome 0 60 0 3 90 3 jungle replace desert",
                "3 biome entry/entries set",
            ),
            ("execute if biome 1 61 1 jungle", "Test passed"),
            ("execute if biome 1 80 1 plains", "Test passed"),
        ],
    )
    .await;
    drop(painter);
    server.player_left("Painter").await;
    server.stop().await;
    let mut server = Server::start_in_mode(directory.path(), "creative");
    let painter = Client::join(&server.address, "Painter").await;
    all(&mut server, &kept).await;
    all(
        &mut server,
        &[("execute if biome 1 61 1 jungle", "Test passed")],
    )
    .await;
    drop(painter);
    server.stop().await;
}
