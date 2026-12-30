use super::*;
use zerqon_blocks::Catalog;

async fn block(client: &mut Client, pos: [i32; 3], state: i32) {
    timeout(Duration::from_secs(8), async {
        while client.block_updates.get(&pos) != Some(&state) {
            let (id, body) = client.read().await;
            client.inspect(id, &body).await;
        }
    })
    .await
    .unwrap_or_else(|_| panic!("missing block update {pos:?} -> {state}"));
}

fn state(blocks: &Catalog, key: &str) -> i32 {
    blocks.resolve(key, &BTreeMap::new()).unwrap().0 as i32
}

#[tokio::test]
#[ignore = "requires prepared official Minecraft 26.3 data"]
async fn torches_replace_water_like_the_original_and_slabs_keep_it() {
    let blocks = Catalog::embedded().unwrap();
    let dir = tempfile::tempdir().unwrap();
    let mut server = Server::start_in_mode(dir.path(), "survival");
    let mut client = Client::join(&server.address, "TorchProbe").await;
    let water = state(&blocks, "minecraft:water");
    let target = [2, 64, 0];
    let wall = [3, 64, 0];
    let ground = [2, 63, 0];
    set(
        &mut server,
        &mut client,
        wall,
        state(&blocks, "minecraft:stone"),
    )
    .await;
    // A torch that washes away must not come back into the empty slot.
    server.command("gamerule block_drops false");
    let mut seq = 500;
    for item in [
        "torch",
        "soul_torch",
        "redstone_torch",
        "copper_torch",
        "oak_slab",
    ]
    .iter()
    {
        server.command(&format!("give TorchProbe {item} 2"));
        client.sync().await;
        client.send(54, &0_i16.to_be_bytes()).await;
        client.ordered_snapshot().await;
        if *item == "oak_slab" {
            set(&mut server, &mut client, target, water).await;
            client.use_block(ground, seq + 1).await;
            let slab = blocks
                .state(zerqon_blocks::StateId(client.block_updates[&target] as u32))
                .unwrap();
            assert_eq!(slab.key(), "minecraft:oak_slab");
            assert_eq!(slab.property("waterlogged"), Some("true"));
            break;
        }
        for clicked in [ground, wall] {
            set(&mut server, &mut client, target, water).await;
            seq += 1;
            let mut body = place_body(clicked, seq);
            if clicked == wall {
                body[9] = 4;
                body[10..14].copy_from_slice(&0.0_f32.to_be_bytes());
                body[14..18].copy_from_slice(&0.5_f32.to_be_bytes());
            }
            client.block_updates.remove(&target);
            client.send(66, &body).await;
            client.command("tps").await;
            let mut ack = false;
            loop {
                let (id, body) = client.read().await;
                client.inspect(id, &body).await;
                if id == 4 {
                    assert_eq!(get_varint(&mut body.as_slice()).unwrap(), seq);
                    ack = true;
                }
                if id == 124 {
                    let text = String::from_utf8_lossy(&body);
                    assert!(
                        !text.contains("Block interaction rejected"),
                        "{item}: {text}"
                    );
                    if text.contains("TPS") {
                        break;
                    }
                }
            }
            assert!(ack);
            let placed = blocks
                .state(zerqon_blocks::StateId(client.block_updates[&target] as u32))
                .unwrap();
            let expected = match clicked == wall {
                false => format!("minecraft:{item}"),
                true => format!("minecraft:{}", item.replace("torch", "wall_torch")),
            };
            assert_eq!(placed.key(), expected);
        }
        client.ordered_snapshot().await;
        assert_eq!(client.snapshot.slots[36], None, "{item}");
    }
    drop(client);
    server.stop().await;
}

#[tokio::test]
#[ignore = "requires prepared official Minecraft 26.3 data"]
async fn powder_snow_places_on_block_and_empty_bucket_collects_in_either_hand() {
    let blocks = Catalog::embedded().unwrap();
    let data = Path::new(env!("CARGO_MANIFEST_DIR")).join(".cache/vanilla/26.3");
    let items = zerqon_inventory::ItemCatalog::load(&data).unwrap();
    let snow = item_stack(
        items.item_id("minecraft:powder_snow_bucket").unwrap().0 as i32,
        1,
    );
    let empty = item_stack(items.item_id("minecraft:bucket").unwrap().0 as i32, 1);
    let target = [2, 64, 0];
    let snow_state = state(&blocks, "minecraft:powder_snow");
    for mode in ["survival", "creative"] {
        let dir = tempfile::tempdir().unwrap();
        let mut server = Server::start_in_mode(dir.path(), mode);
        let mut client = Client::join(&server.address, "SnowProbe").await;
        server.command("give SnowProbe powder_snow_bucket");
        client.sync().await;
        for (hand, slot) in [(0u8, 36usize), (1, 45)] {
            if hand == 1 {
                client.action(7).await;
            }
            assert_eq!(client.snapshot.slots[slot], snow);
            let mut place = place_body([2, 63, 0], 41 + i32::from(hand) * 2);
            place[0] = hand;
            client.send(66, &place).await;
            client.ordered_snapshot().await;
            assert_eq!(client.block_updates[&target], snow_state);
            if mode == "creative" {
                assert_eq!(client.snapshot.slots[slot], snow);
                client.creative_stack(slot as i16, empty.clone()).await;
            } else {
                assert_eq!(client.snapshot.slots[slot], empty);
            }
            let mut collect = vec![hand, 42 + hand * 2];
            collect.extend_from_slice(&(-90.0_f32).to_be_bytes());
            collect.extend_from_slice(&42.0_f32.to_be_bytes());
            client.send(67, &collect).await;
            client.ordered_snapshot().await;
            assert_eq!(client.block_updates[&target], blocks.air().0 as i32);
            if mode == "creative" {
                assert_eq!(client.snapshot.slots[slot], empty);
                assert!(client.snapshot.slots[9..].contains(&snow));
                client.creative_stack(slot as i16, snow.clone()).await;
            } else {
                assert_eq!(client.snapshot.slots[slot], snow);
            }
        }
        drop(client);
        server.stop().await;
    }
}

async fn set(server: &mut Server, client: &mut Client, pos: [i32; 3], id: i32) {
    client.block_updates.remove(&pos);
    let [x, y, z] = pos;
    server.command(&format!("setblock {x} {y} {z} {id}"));
    block(client, pos, id).await;
}

// Protocol 777 Update Light, including implicit zero layers (empty mask).
fn light(mut data: &[u8], [x, y, z]: [i32; 3]) -> Option<u8> {
    let cx = get_varint(&mut data).unwrap();
    let cz = get_varint(&mut data).unwrap();
    if (cx, cz) != (x.div_euclid(16), z.div_euclid(16)) {
        return None;
    }
    let masks: [u32; 4] = std::array::from_fn(|_| {
        let count = get_varint(&mut data).unwrap() as usize;
        let mut bytes = [0; 4];
        bytes[..count].copy_from_slice(take(&mut data, count).unwrap());
        u32::from_le_bytes(bytes)
    });
    let layer = ((y + 64) / 16 + 1) as u32;
    let index = ((y & 15) * 256 + (z & 15) * 16 + (x & 15)) as usize;
    let mut result = (masks[3] & (1 << layer) != 0).then_some(0);
    for (kind, mask) in masks[..2].iter().enumerate() {
        assert_eq!(get_varint(&mut data).unwrap(), mask.count_ones() as i32);
        for section in 0..26 {
            if mask & (1 << section) == 0 {
                continue;
            }
            assert_eq!(get_varint(&mut data).unwrap(), 2048);
            let bytes = take(&mut data, 2048).unwrap();
            if kind == 1 && section == layer {
                result = Some((bytes[index / 2] >> ((index & 1) * 4)) & 15);
            }
        }
    }
    assert!(data.is_empty());
    result
}

async fn expect_light(client: &mut Client, pos: [i32; 3], level: u8) {
    timeout(Duration::from_secs(12), async {
        loop {
            let (id, body) = client.read().await;
            client.inspect(id, &body).await;
            if id == 49 && light(&body, pos) == Some(level) {
                return;
            }
        }
    })
    .await
    .unwrap_or_else(|_| panic!("missing block light {pos:?} -> {level}"));
}

#[tokio::test]
#[ignore = "requires prepared official Minecraft 26.3 data"]
async fn survival_fire_uses_one_durability_only_on_success_and_a_charge_in_the_offhand() {
    let blocks = Catalog::embedded().unwrap();
    let data = Path::new(env!("CARGO_MANIFEST_DIR")).join(".cache/vanilla/26.3");
    let items = zerqon_inventory::ItemCatalog::load(&data).unwrap();
    let charge = items.item_id("minecraft:fire_charge").unwrap().0 as i32;
    let dir = tempfile::tempdir().unwrap();
    let mut server = Server::start_in_mode(dir.path(), "survival");
    let mut client = Client::join(&server.address, "FireProbe").await;
    server.command("give FireProbe flint_and_steel");
    client.sync().await;
    let ground = [2, 63, 1];
    let flame = [2, 64, 1];
    let fire = state(&blocks, "minecraft:fire");
    let air = blocks.air().0 as i32;
    client.send(66, &place_body(ground, 301)).await;
    block(&mut client, flame, fire).await;
    expect_light(&mut client, flame, 15).await;
    assert_eq!(client.snapshot.slots[36].as_ref().unwrap().damage, 1);
    client.use_block(ground, 302).await;
    client.use_block([10, 63, 0], 303).await;
    client.use_block([3, 64, 0], 304).await;
    assert_eq!(client.snapshot.slots[36].as_ref().unwrap().damage, 1);
    client.send(41, &destroy_body(0, flame, 305)).await;
    block(&mut client, flame, air).await;
    expect_light(&mut client, flame, 0).await;
    client.action(7).await;
    server.command("give FireProbe fire_charge 2");
    client.sync().await;
    client.action(7).await;
    assert_eq!(client.snapshot.slots[45], item_stack(charge, 2));
    let mut body = place_body(ground, 306);
    body[0] = 1;
    client.send(66, &body).await;
    client.ordered_snapshot().await;
    assert_eq!(client.block_updates[&flame], fire);
    assert_eq!(client.snapshot.slots[45], item_stack(charge, 1));
    assert_eq!(client.snapshot.slots[36].as_ref().unwrap().damage, 1);
    drop(client);
    server.stop().await;
    drop(server);
    let world = WorldStore::open(dir.path().join("worlds/world")).unwrap();
    assert_eq!(
        world.load(0, 0).unwrap().unwrap().get_block(2, 64, 1),
        Some(fire as u32)
    );
}

#[tokio::test]
#[ignore = "requires prepared official Minecraft 26.3 data"]
async fn ore_clicks_steps_and_random_ticks_reach_the_client() {
    let blocks = Catalog::embedded().unwrap();
    let dir = tempfile::tempdir().unwrap();
    let mut server = Server::start_in_mode(dir.path(), "survival");
    let mut client = Client::join(&server.address, "OreProbe").await;
    let mut sequence = 410;
    let pos = [2, 63, 0];
    for key in ["minecraft:redstone_ore", "minecraft:deepslate_redstone_ore"] {
        let dark = state(&blocks, key);
        let lit = blocks
            .resolve(key, &BTreeMap::from([("lit".into(), "true".into())]))
            .unwrap()
            .0 as i32;
        for left in [false, true] {
            set(&mut server, &mut client, pos, dark).await;
            sequence += 1;
            if left {
                client.send(41, &destroy_body(0, pos, sequence)).await;
            } else {
                client.send(66, &place_body(pos, sequence)).await;
            }
            block(&mut client, pos, lit).await;
            expect_light(&mut client, pos, 9).await;
            set(
                &mut server,
                &mut client,
                pos,
                state(&blocks, "minecraft:stone"),
            )
            .await;
            expect_light(&mut client, pos, 0).await;
        }
        set(&mut server, &mut client, pos, dark).await;
        let mut step = Vec::new();
        for value in [2.5_f64, 64., 0.5] {
            step.extend_from_slice(&value.to_be_bytes());
        }
        step.push(1);
        client.send(30, &step).await;
        block(&mut client, pos, lit).await;
        set(
            &mut server,
            &mut client,
            pos,
            state(&blocks, "minecraft:stone"),
        )
        .await;
        step[..8].copy_from_slice(&0.5_f64.to_be_bytes());
        client.send(30, &step).await;
        client.ordered_snapshot().await;
        // Fill a complete section, so the very next random tick must hit a lit ore.
        client.block_updates.clear();
        server.command(&format!("fill 0 96 0 15 111 15 {lit}"));
        block(&mut client, [0, 96, 0], lit).await;
        timeout(Duration::from_secs(8), async {
            while !client
                .block_updates
                .iter()
                .any(|([_, y, _], id)| (96..112).contains(y) && *id == dark)
            {
                let (id, body) = client.read().await;
                client.inspect(id, &body).await;
            }
        })
        .await
        .expect("lit ores stayed lit after a random tick");
    }
    drop(client);
    server.stop().await;
}
