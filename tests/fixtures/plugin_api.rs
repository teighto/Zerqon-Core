//! Drives examples/guard-plugin through a real server and real packets.
use super::*;

fn install(directory: &Path) {
    let plugin =
        Path::new(env!("CARGO_MANIFEST_DIR")).join(".cache/rust-plugin-fixtures/guard.wasm");
    let plugins = directory.join("plugins/rust-plugins");
    std::fs::create_dir_all(&plugins).unwrap();
    std::fs::copy(plugin, plugins.join("guard.wasm")).expect("build examples/guard-plugin first");
}

fn chat_body(message: &str) -> Vec<u8> {
    let mut body = Vec::new();
    put_string(message, &mut body);
    body.extend_from_slice(&[0; 17]);
    // No acknowledged messages: offset, 20 bits and their checksum.
    body.extend_from_slice(&[0; 5]);
    body
}

/// Reads until a chat line contains `wanted`; fails if `refused` comes first.
async fn chat(client: &mut Client, wanted: &str, refused: &str) {
    timeout(Duration::from_secs(8), async {
        loop {
            let (id, body) = client.read().await;
            client.inspect(id, &body).await;
            if id == 124 {
                let text = String::from_utf8_lossy(&body);
                assert!(refused.is_empty() || !text.contains(refused), "{text}");
                if text.contains(wanted) {
                    return;
                }
            }
        }
    })
    .await
    .unwrap_or_else(|_| panic!("no chat line with {wanted}"));
}

async fn until(client: &mut Client, label: &str, ready: impl Fn(&Client) -> bool) {
    timeout(Duration::from_secs(8), async {
        while !ready(client) {
            let (id, body) = client.read().await;
            client.inspect(id, &body).await;
        }
    })
    .await
    .unwrap_or_else(|_| panic!("timed out: {label}"));
}

fn count(client: &Client, item: i32) -> i32 {
    let slots = &client.snapshot.slots;
    slots
        .iter()
        .flatten()
        .filter(|stack| stack.item == item)
        .map(|stack| stack.count)
        .sum()
}

#[tokio::test]
#[ignore = "requires prepared official Minecraft 26.3 data and the guard plugin fixture"]
async fn plugin_guards_chat_and_blocks_moves_players_and_keeps_homes_after_restart() {
    timeout(Duration::from_secs(90), async {
        let blocks = zerqon_blocks::Catalog::embedded().unwrap();
        let bread = blocks.item_id("minecraft:bread").unwrap() as i32;
        let directory = tempfile::tempdir().unwrap();
        install(directory.path());
        let mut server = Server::start_in_mode(directory.path(), "creative");
        let mut alex = Client::join(&server.address, "Alex").await;
        let mut boss = Client::join(&server.address, "Boss").await;
        server
            .confirmed("op Boss", "Made Boss a server operator")
            .await;

        // A cancelled line reaches nobody; the next one still does.
        alex.send(9, &chat_body("a badword here")).await;
        chat(&mut alex, "Please be polite", "").await;
        alex.send(9, &chat_body("good morning")).await;
        chat(&mut boss, "good morning", "badword").await;

        // Alex cannot build at spawn, and gets the predicted item back.
        let ground = [2, 63, 2];
        let above = [2, 64, 2];
        alex.creative_stack(36, stone(5)).await;
        alex.block_updates.clear();
        alex.send(66, &place_body(ground, 11)).await;
        chat(&mut alex, "The spawn is protected", "").await;
        alex.ordered_snapshot().await;
        assert_eq!(count(&alex, 1), 5);
        assert!(
            alex.block_updates
                .get(&above)
                .is_none_or(|state| *state == 0)
        );
        // An operator can.
        boss.creative_stack(36, stone(5)).await;
        boss.send(66, &place_body(ground, 12)).await;
        until(&mut boss, "operator placement", |c| {
            c.block_updates.get(&above) == Some(&1)
        })
        .await;
        until(&mut alex, "shared placement", |c| {
            c.block_updates.get(&above) == Some(&1)
        })
        .await;
        // Neither can Alex break it.
        let mut dig = vec![0];
        dig.extend_from_slice(&block_position_bytes(above));
        dig.push(1);
        put_varint(13, &mut dig);
        alex.send(41, &dig).await;
        chat(&mut alex, "The spawn is protected", "").await;
        alex.ordered_snapshot().await;
        assert_eq!(alex.block_updates.get(&above), Some(&1));

        // World reads, items, blocks, server commands and timers.
        server.command("tp Alex 20.5 64 20.5");
        until(&mut alex, "teleport", |c| c.position == [20.5, 64.0, 20.5]).await;
        alex.command("guard floor").await;
        chat(&mut alex, "Floor placed", "Failed").await;
        alex.command("guard below").await;
        chat(&mut alex, "Below you: minecraft:oak_log[axis=x]", "Failed").await;
        alex.command("guard kit").await;
        chat(&mut alex, "Enjoy", "Failed").await;
        until(&mut alex, "bread", |c| count(c, bread) == 3).await;
        alex.command("guard day").await;
        server.confirmed("time", "1").await;
        alex.command("guard countdown").await;
        chat(&mut boss, "Ready...", "").await;
        chat(&mut boss, "Go!", "").await;

        // The home keeps its dimension and survives a restart.
        alex.command("home").await;
        chat(&mut alex, "Use /sethome first", "Failed").await;
        alex.command("sethome").await;
        chat(&mut alex, "Home saved", "Failed").await;
        drop(alex);
        server.player_left("Alex").await;
        drop(boss);
        server.player_left("Boss").await;
        server.stop().await;
        assert!(
            directory
                .path()
                .join("plugins/rust-data/guard.json")
                .is_file()
        );

        let mut server = Server::start(directory.path());
        let mut alex = Client::join(&server.address, "Alex").await;
        server.command("tp Alex 40.5 64 0.5");
        until(&mut alex, "away", |c| c.position == [40.5, 64.0, 0.5]).await;
        alex.command("home").await;
        until(&mut alex, "home", |c| c.position == [20.5, 64.0, 20.5]).await;
        server.command("kill Alex");
        chat(&mut alex, "You died at 2", "").await;
        drop(alex);
        server.player_left("Alex").await;
        server.stop().await;
    })
    .await
    .expect("plugin scenario timed out");
}

#[tokio::test]
#[ignore = "requires prepared official Minecraft 26.3 data"]
async fn death_drops_the_inventory_where_the_player_died_unless_the_rule_keeps_it() {
    timeout(Duration::from_secs(60), async {
        let directory = tempfile::tempdir().unwrap();
        let mut server = Server::start_in_mode(directory.path(), "survival");
        let mut alex = Client::join(&server.address, "Alex").await;
        for (item, amount) in [("stone", 70), ("iron_helmet", 1)] {
            server
                .confirmed(
                    &format!("give Alex {item} {amount}"),
                    &format!("Gave {amount}"),
                )
                .await;
        }
        server.confirmed("xp set Alex 10 levels", "").await;
        server.command("tp Alex 20.5 64 0.5");
        until(&mut alex, "teleport", |c| c.position == [20.5, 64.0, 0.5]).await;
        until(&mut alex, "given items", |c| count(c, 1) == 70).await;

        server.command("kill Alex");
        until(&mut alex, "death", |c| c.health == Some(0.0)).await;
        // Respawn at once: the drop must not follow the player to the spawn.
        alex.send(12, &[0]).await;
        until(&mut alex, "respawn", |c| {
            c.health == Some(20.0) && c.position[0] < 10.0
        })
        .await;
        let after = alex.ordered_snapshot().await;
        assert!(after.slots.iter().all(Option::is_none), "{:?}", after.slots);
        assert_eq!(alex.experience, 0);

        // The stacks land up to seven blocks away. Walk over the whole area.
        tokio::time::sleep(Duration::from_millis(2200)).await;
        'search: for dx in (-7..=7).step_by(2) {
            for dz in (-7..=7).step_by(2) {
                let to = [20.5 + f64::from(dx), 64.0, 0.5 + f64::from(dz)];
                server.command(&format!("tp Alex {} {} {}", to[0], to[1], to[2]));
                until(&mut alex, "search", |c| c.position == to).await;
                let _ = timeout(Duration::from_millis(150), async {
                    loop {
                        let (id, body) = alex.read().await;
                        alex.inspect(id, &body).await;
                    }
                })
                .await;
                // Ten levels leave seven points each, in several orbs.
                if count(&alex, 1) == 70 && alex.experience == 70 {
                    break 'search;
                }
            }
        }
        alex.ordered_snapshot().await;
        assert_eq!((count(&alex, 1), alex.experience), (70, 70));

        server
            .confirmed(
                "gamerule keepInventory true",
                "keep_inventory is now set to true",
            )
            .await;
        let experience = alex.experience;
        server.command("kill Alex");
        until(&mut alex, "second death", |c| c.health == Some(0.0)).await;
        alex.send(12, &[0]).await;
        until(&mut alex, "second respawn", |c| c.health == Some(20.0)).await;
        alex.ordered_snapshot().await;
        assert_eq!(count(&alex, 1), 70);
        assert_eq!(alex.experience, experience);
        drop(alex);
        server.player_left("Alex").await;
        server.stop().await;
    })
    .await
    .expect("death scenario timed out");
}

#[tokio::test]
#[ignore = "requires prepared official Minecraft 26.3 data and built Java fixtures"]
async fn java_plugin_cancels_events_reads_blocks_and_runs_tasks() {
    timeout(Duration::from_secs(60), async {
        let directory = tempfile::tempdir().unwrap();
        let path = directory.path();
        let root = Path::new(env!("CARGO_MANIFEST_DIR"));
        std::fs::create_dir_all(path.join("plugins/java-plugins")).unwrap();
        std::fs::create_dir_all(path.join("libraries")).unwrap();
        for name in ["zerqon-java-host-0.0.1.jar", "gson-2.13.2.jar"] {
            let library = Path::new("libraries").join(name);
            std::fs::copy(root.join(&library), path.join(&library)).unwrap();
        }
        std::fs::copy(
            root.join("target/java-plugins/action-plugin.jar"),
            path.join("plugins/java-plugins/action.jar"),
        )
        .expect("build Java fixtures first");
        std::fs::write(path.join("eula.txt"), "eula=true\n").unwrap();
        std::fs::write(path.join("server.properties"), "server-ip=127.0.0.1\nserver-port=0\nmax-players=4\nonline-mode=false\nlevel-type=flat\nview-distance=1\nnetwork-compression-threshold=-1\n").unwrap();
        std::fs::write(path.join("server.settings"), "java_plugins=true\nspawn_mobs=false\nupdate_check=false\nworld_sync_interval_ms=0\n").unwrap();
        let mut server = Server::start_in_mode(path, "creative");
        server.confirmed("tps", "timer start").await;
        let mut alex = Client::join(&server.address, "Alex").await;
        let mut boss = Client::join(&server.address, "Boss").await;

        // The plugin replaces the public line with a private message.
        alex.send(9, &chat_body("secret")).await;
        chat(&mut alex, "Alex: secret", "").await;
        boss.command("block").await;
        chat(&mut boss, "minecraft:air", "secret").await;
        server
            .confirmed("setblock 1 64 2 oak_log[axis=x]", "Changed the block at")
            .await;
        boss.command("block").await;
        chat(&mut boss, "minecraft:oak_log[axis=x]", "secret").await;

        let mut dig = vec![0];
        dig.extend_from_slice(&block_position_bytes([1, 64, 2]));
        dig.push(1);
        put_varint(21, &mut dig);
        alex.send(41, &dig).await;
        chat(&mut boss, "minecraft:overworld 1 64 2", "").await;
        boss.command("block").await;
        chat(&mut boss, "minecraft:oak_log[axis=x]", "").await;

        server.command("kill Alex");
        chat(&mut boss, "Alex died", "").await;
        drop(alex);
        drop(boss);
        server.player_left("Boss").await;
        server.stop().await;
    })
    .await
    .expect("Java plugin scenario timed out");
}
