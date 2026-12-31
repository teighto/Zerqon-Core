use super::*;
use zerqon_blocks::Catalog;

fn mask(input: &mut &[u8]) -> u64 {
    let len = usize::try_from(get_varint(input).unwrap()).unwrap();
    let mut bits = [0; 8];
    bits[..len].copy_from_slice(take(input, len).unwrap());
    u64::from_le_bytes(bits)
}

async fn bucket(client: &mut Client, sequence: u8) {
    let mut body = vec![0, sequence];
    body.extend_from_slice(&(-90.0_f32).to_be_bytes());
    body.extend_from_slice(&42.0_f32.to_be_bytes());
    client.send(67, &body).await;
    client.ordered_snapshot().await;
}

#[tokio::test]
#[ignore = "requires prepared official Minecraft 26.3 data"]
async fn survival_bucket_spreads_washes_one_torch_clears_its_light_and_drains() {
    timeout(Duration::from_secs(60), async {
        let directory = tempfile::tempdir().unwrap();
        let blocks = Catalog::embedded().unwrap();
        let water = blocks.resolve("minecraft:water", &BTreeMap::new()).unwrap();
        let level = |n: u8| {
            blocks
                .with_properties(water, [("level", n.to_string().as_str())])
                .unwrap()
                .0 as i32
        };
        let air = blocks.air().0 as i32;
        let held = |key| item_stack(blocks.item_id(key).unwrap() as i32, 1);
        let mut server = Server::start_in_mode(directory.path(), "survival");
        let mut client = Client::join(&server.address, "River").await;
        let source = [2, 64, 0];
        let torch = [7, 64, 0];
        server
            .confirmed("setblock 7 64 0 torch", "Changed the block at")
            .await;
        server.command("give River water_bucket");
        assert_eq!(client.sync().await.hands[0], held("minecraft:water_bucket"));
        bucket(&mut client, 51).await;
        assert_eq!(client.snapshot.hands[0], held("minecraft:bucket"));
        assert_eq!(client.block_updates.get(&source), Some(&level(0)));

        let mut dark = false;
        timeout(Duration::from_secs(15), async {
            while client.block_updates.get(&[9, 64, 0]) != Some(&level(7)) || !dark {
                let (id, body) = client.read().await;
                client.inspect(id, &body).await;
                if id == 49 && client.block_updates.get(&torch) == Some(&level(5)) {
                    let mut view = body.as_slice();
                    let (x, z) = (
                        get_varint(&mut view).unwrap(),
                        get_varint(&mut view).unwrap(),
                    );
                    if (x, z) == (0, 0) {
                        let _sky = mask(&mut view);
                        let _lit = mask(&mut view);
                        let _empty_sky = mask(&mut view);
                        let empty_block = mask(&mut view);
                        dark |= empty_block & (1 << 9) != 0;
                    }
                }
            }
        })
        .await
        .unwrap_or_else(|_| {
            panic!(
                "water or torch light update missing: {:?}, dark={dark}",
                client.block_updates.get(&torch)
            )
        });
        for n in 0..=7 {
            assert_eq!(
                client.block_updates.get(&[2 + i32::from(n), 64, 0]),
                Some(&level(n))
            );
        }
        assert!(!client.block_updates.contains_key(&[10, 64, 0]));
        bucket(&mut client, 52).await;
        assert_eq!(client.snapshot.hands[0], held("minecraft:water_bucket"));
        timeout(Duration::from_secs(15), async {
            while (2..=9).any(|x| client.block_updates.get(&[x, 64, 0]) != Some(&air)) {
                let (id, body) = client.read().await;
                client.inspect(id, &body).await;
            }
        })
        .await
        .expect("the visible stream did not drain after collecting its only source");
        drop(client);
        server.stop().await;
        drop(server);
        let store = WorldStore::open(directory.path().join("worlds/world")).unwrap();
        let chunk = store.load(0, 0).unwrap().unwrap();
        for x in 2..=9 {
            assert_eq!(chunk.get_block(x, 64, 0), Some(air as u32));
        }
        let records = store.scan_drops(None, 64).unwrap();
        let drops: Vec<serde_json::Value> = records
            .iter()
            .filter_map(|row| row.data())
            .map(|data| serde_json::from_slice(data).unwrap())
            .collect();
        assert_eq!(drops.len(), 1, "a washed torch must drop exactly once");
        assert_eq!(drops[0]["stack"]["item"], "minecraft:torch");
        assert_eq!(drops[0]["stack"]["count"], 1);
    })
    .await
    .expect("live fluid scenario timed out");
}

#[tokio::test]
#[ignore = "requires prepared official Minecraft 26.3 data"]
async fn restart_resumes_a_lava_fall_and_water_solidifies_its_source() {
    timeout(Duration::from_secs(60), async {
        let directory = tempfile::tempdir().unwrap();
        let blocks = Catalog::embedded().unwrap();
        let id = |name| blocks.resolve(name, &BTreeMap::new()).unwrap();
        let lava = id("minecraft:lava");
        let level = |n: u8| {
            blocks
                .with_properties(lava, [("level", n.to_string().as_str())])
                .unwrap()
                .0
        };
        let obsidian = id("minecraft:obsidian").0;
        let mut server = Server::start_in_mode(directory.path(), "survival");
        server
            .confirmed("setblock 6 66 0 lava", "Changed the block at")
            .await;
        server.confirmed("save-all", "Saved the game").await;
        assert!(
            directory
                .path()
                .join("worlds/world/fluid-ticks.json")
                .is_file()
        );
        server.stop().await;
        drop(server);
        let root = directory.path().join("worlds/world");
        assert!(root.join("fluid-ticks.json").is_file());
        {
            let store = WorldStore::open(&root).unwrap();
            let chunk = store.load(0, 0).unwrap().unwrap();
            assert_eq!(chunk.get_block(6, 66, 0), Some(lava.0));
            assert_eq!(chunk.get_block(9, 64, 0), Some(blocks.air().0));
        }
        let mut server = Server::start(directory.path());
        let mut client = Client::join(&server.address, "Volcano").await;
        timeout(Duration::from_secs(22), async {
            while client.block_updates.get(&[9, 64, 0]) != Some(&(level(6) as i32)) {
                let (id, body) = client.read().await;
                client.inspect(id, &body).await;
            }
        })
        .await
        .expect("lava failed to reach the ground and spread after a restart");
        assert_eq!(
            client.block_updates.get(&[8, 64, 0]),
            Some(&(level(4) as i32))
        );
        assert!(!client.block_updates.contains_key(&[10, 64, 0]));
        server
            .confirmed("setblock 6 66 1 water", "Changed the block at")
            .await;
        timeout(Duration::from_secs(8), async {
            while client.block_updates.get(&[6, 66, 0]) != Some(&(obsidian as i32)) {
                let (id, body) = client.read().await;
                client.inspect(id, &body).await;
            }
        })
        .await
        .expect("water did not cool a lava source");
        drop(client);
        server.stop().await;
        drop(server);
        let store = WorldStore::open(&root).unwrap();
        let chunk = store.load(0, 0).unwrap().unwrap();
        assert_eq!(chunk.get_block(6, 66, 0), Some(obsidian));
    })
    .await
    .expect("lava restart scenario timed out");
}

/// Every bottle takes water from a source and leaves the source there.
#[tokio::test]
#[ignore = "requires prepared official Minecraft 26.3 data"]
async fn glass_bottles_fill_from_a_source() {
    timeout(Duration::from_secs(60), async {
        let directory = tempfile::tempdir().unwrap();
        let mut server = Server::start_in_mode(directory.path(), "survival");
        let mut client = Client::join(&server.address, "River").await;
        let blocks = Catalog::embedded().unwrap();
        let held = |key, count| item_stack(blocks.item_id(key).unwrap() as i32, count);
        server.command("give River glass_bottle 3");
        client.sync().await;
        bucket(&mut client, 61).await;
        assert_eq!(client.snapshot.hands[0], held("minecraft:glass_bottle", 3));
        server
            .confirmed("setblock 2 64 0 water", "Changed the block at")
            .await;
        client.ordered_snapshot().await;
        bucket(&mut client, 62).await;
        assert_eq!(client.snapshot.hands[0], held("minecraft:glass_bottle", 2));
        for sequence in [63, 64] {
            bucket(&mut client, sequence).await;
        }
        let potion = blocks.item_id("minecraft:potion").unwrap() as i32;
        let slots = client.snapshot.slots.iter().flatten();
        let filled = slots.filter(|stack| stack.item == potion).count();
        assert_eq!(filled, 3, "each bottle of water has its own slot");
        server
            .confirmed("execute if block 2 64 0 water run say it stays", "it stays")
            .await;
        drop(client);
        server.stop().await;
    })
    .await
    .expect("the bottles timed out");
}
