use super::*;

fn report(name: &str) -> serde_json::Value {
    let path = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join(".cache/vanilla/26.3/generated/reports")
        .join(format!("{name}.json"));
    serde_json::from_slice(&std::fs::read(path).unwrap()).unwrap()
}

fn read_double(data: &mut &[u8]) -> f64 {
    f64::from_be_bytes(take(data, 8).unwrap().try_into().unwrap())
}

/// The base and the modifiers of each attribute that the server told about.
type Known = BTreeMap<i32, (f64, BTreeMap<String, f64>)>;

/// Reads until the client knows exactly what this weapon and mode give.
async fn attributes(player: &mut Client, known: &mut Known, weapon: Option<&str>, creative: bool) {
    let registry = report("registries");
    let id = |name: &str| {
        let entry = &registry["minecraft:attribute"]["entries"][name];
        entry["protocol_id"].as_i64().unwrap() as i32
    };
    let speed = id("minecraft:attack_speed");
    let block = id("minecraft:block_interaction_range");
    let entity = id("minecraft:entity_interaction_range");
    let mut wanted = BTreeMap::from([
        (speed, (4.0, BTreeMap::new())),
        (block, (4.5, BTreeMap::new())),
        (entity, (3.0, BTreeMap::new())),
    ]);
    let mut add = |attribute, name: &str, amount| {
        let (_, modifiers) = wanted.get_mut(&attribute).unwrap();
        modifiers.insert(name.to_owned(), amount);
    };
    if creative {
        add(block, "minecraft:creative_mode_block_range", 0.5);
        add(entity, "minecraft:creative_mode_entity_range", 2.0);
    }
    if let Some(item) = weapon {
        let data = report(&format!("minecraft/components/item/{item}"));
        let modifiers = data["components"]["minecraft:attribute_modifiers"]
            .as_array()
            .unwrap();
        assert_eq!(modifiers.len(), 2);
        for modifier in modifiers {
            assert_eq!(modifier["slot"], "mainhand");
            assert_eq!(modifier["operation"], "add_value");
            // Only the server knows the damage.
            if modifier["type"] == "minecraft:attack_speed" {
                let amount = modifier["amount"].as_f64().unwrap();
                add(speed, modifier["id"].as_str().unwrap(), amount);
            }
        }
    }
    let same = |known: &Known| {
        wanted.iter().all(|(id, (base, modifiers))| {
            let usual = (*base, BTreeMap::new());
            let (own, given) = known.get(id).unwrap_or(&usual);
            own == base
                && given.len() == modifiers.len()
                && modifiers.iter().all(|(name, amount)| {
                    let own = given.get(name);
                    own.is_some_and(|own| (own - amount).abs() < 1e-6)
                })
        })
    };
    while !same(known) {
        let (packet, body) = player.read().await;
        player.inspect(packet, &body).await;
        if packet != 134 {
            continue;
        }
        let mut data = body.as_slice();
        assert_eq!(get_varint(&mut data).unwrap(), player.entity);
        for _ in 0..get_varint(&mut data).unwrap() {
            let attribute = get_varint(&mut data).unwrap();
            assert_ne!(attribute, id("minecraft:attack_damage"));
            let base = read_double(&mut data);
            let mut modifiers = BTreeMap::new();
            for _ in 0..get_varint(&mut data).unwrap() {
                let name = get_string(&mut data, 128).unwrap().to_owned();
                modifiers.insert(name, read_double(&mut data));
                assert_eq!(take(&mut data, 1).unwrap(), [0], "expected add_value");
            }
            known.insert(attribute, (base, modifiers));
        }
        assert!(data.is_empty());
    }
}

#[tokio::test]
#[ignore = "requires prepared official Minecraft 26.3 data"]
async fn equipped_attack_attributes_match_item_reports_and_game_mode_reach() {
    timeout(Duration::from_secs(40), async {
        let dir = tempfile::tempdir().unwrap();
        let mut server = Server::start_in_mode(dir.path(), "survival");
        let mut player = Client::join(&server.address, "Equipped").await;
        let mut known = Known::new();
        player.ordered_snapshot().await;
        server.command("give Equipped diamond_sword");
        attributes(&mut player, &mut known, Some("diamond_sword"), false).await;
        server.command("give Equipped diamond_axe");
        player.sync().await;
        for (slot, held) in [
            (1_i16, Some("diamond_axe")),
            (2, None),
            (0, Some("diamond_sword")),
        ] {
            player.send(54, &slot.to_be_bytes()).await;
            attributes(&mut player, &mut known, held, false).await;
        }
        server.command("gamemode creative Equipped");
        attributes(&mut player, &mut known, Some("diamond_sword"), true).await;
        player.send(54, &2_i16.to_be_bytes()).await;
        attributes(&mut player, &mut known, None, true).await;
        server.command("gamemode survival Equipped");
        attributes(&mut player, &mut known, None, false).await;
        drop(player);
        server.stop().await;
    })
    .await
    .expect("attack attributes timed out");
}

async fn move_to(player: &mut Client, x: f64, z: f64) {
    let mut body = Vec::new();
    for value in [x, 64., z] {
        body.extend_from_slice(&value.to_be_bytes());
    }
    body.push(1);
    player.send(30, &body).await;
    player.ordered_snapshot().await;
}

async fn set(server: &mut Server, player: &mut Client, at: [i32; 3], material: &str) {
    player.block_updates.remove(&at);
    let [x, y, z] = at;
    server.command(&format!("setblock {x} {y} {z} {material}"));
    while !player.block_updates.contains_key(&at) {
        let (id, body) = player.read().await;
        player.inspect(id, &body).await;
    }
    assert_eq!(player.block_updates[&at] == 0, material == "air");
}

async fn penned_cow(server: &mut Server, player: &mut Client, z: i32) -> i32 {
    // Keep a moving cow within one block without blocking the ray from eye
    // height to the top of its hitbox. The separate wall below covers that ray.
    for pos in [
        [1, 64, z],
        [-1, 64, z],
        [0, 64, z - 1],
        [0, 64, z + 1],
        [0, 66, z],
    ] {
        set(server, player, pos, "stone").await;
    }
    let kind =
        report("registries")["minecraft:entity_type"]["entries"]["minecraft:cow"]["protocol_id"]
            .as_i64()
            .unwrap() as i32;
    server.command(&format!("summon cow 0.5 64 {z}.5"));
    loop {
        let (id, body) = player.read().await;
        player.inspect(id, &body).await;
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

async fn attack(player: &mut Client, targets: &[i32]) -> BTreeMap<i32, f32> {
    for &target in targets {
        let mut body = Vec::new();
        put_varint(target, &mut body);
        player.send(1, &body).await;
    }
    player.command("tps").await;
    let mut result = BTreeMap::new();
    loop {
        let (id, body) = player.read().await;
        player.inspect(id, &body).await;
        if id == 101 {
            let mut data = body.as_slice();
            let entity = get_varint(&mut data).unwrap();
            if targets.contains(&entity) && data.starts_with(&[9, 3]) {
                let health = f32::from_be_bytes(data[2..6].try_into().unwrap());
                result.insert(entity, health);
            }
        }
        if id == 124 && body.windows(3).any(|s| s == b"TPS") {
            return result;
        }
    }
}

#[tokio::test]
#[ignore = "requires prepared official Minecraft 26.3 data"]
async fn pvp_and_mob_hits_use_box_reach_visibility_and_one_recharge_clock() {
    timeout(Duration::from_secs(65), async {
        for (mode, reach) in [("survival", 3_i32), ("creative", 5)] {
            let dir = tempfile::tempdir().unwrap();
            let mut server = Server::start_in_mode(dir.path(), mode);
            let mut attacker = Client::join(&server.address, "Blade").await;
            let mut victim = Client::join(&server.address, "Shield").await;
            if mode == "creative" {
                server
                    .confirmed(
                        "gamemode survival Shield",
                        "Set Shield's game mode to Survival Mode",
                    )
                    .await;
            }
            move_to(&mut victim, f64::from(reach) + 0.54, 0.25).await;
            move_to(&mut attacker, -0.5, -0.5).await;
            server.command("give Blade diamond_axe");
            attacker.sync().await;
            let cow = penned_cow(&mut server, &mut attacker, reach).await;
            attacker.ordered_snapshot().await;
            let targets = if mode == "survival" {
                [victim.entity, cow]
            } else {
                [cow, victim.entity]
            };
            assert!(
                attack(&mut attacker, &targets).await.is_empty(),
                "{mode} exceeded reach"
            );
            for at in [[1, 65, 0], [0, 65, 1]] {
                set(&mut server, &mut attacker, at, "stone").await;
            }
            move_to(&mut attacker, 0.25, 0.25).await;
            assert!(
                attack(&mut attacker, &targets).await.is_empty(),
                "{mode} hit through a wall"
            );
            assert_eq!(attacker.snapshot.slots[36].as_ref().unwrap().damage, 0);
            for at in [[1, 65, 0], [0, 65, 1]] {
                set(&mut server, &mut attacker, at, "air").await;
            }
            // Both centers are outside reach. The nearest surfaces are inside.
            let hp = attack(&mut attacker, &targets).await;
            let loss = |id| {
                if id == cow {
                    10.0 - hp[&id]
                } else {
                    20.0 - hp[&id]
                }
            };
            assert_eq!(loss(targets[0]), 9., "{mode} first hit");
            assert!(
                (1.79..4.5).contains(&loss(targets[1])),
                "{mode} recharge was not shared: {hp:?}"
            );
            victim.ordered_snapshot().await;
            assert_eq!(victim.health, Some(hp[&victim.entity]));
            if mode == "creative" {
                assert_eq!(attacker.snapshot.slots[36].as_ref().unwrap().damage, 0);
            } else {
                assert!(attacker.snapshot.slots[36].as_ref().unwrap().damage > 0);
            }
            drop((attacker, victim));
            server.stop().await;
        }
    })
    .await
    .expect("box reach and shared recharge timed out");
}

#[tokio::test]
#[ignore = "requires prepared official Minecraft 26.3 data"]
async fn punch_miss_resets_an_otherwise_charged_weapon() {
    timeout(Duration::from_secs(30), async {
        let dir = tempfile::tempdir().unwrap();
        let mut server = Server::start_in_mode(dir.path(), "survival");
        let mut attacker = Client::join(&server.address, "MissProbe").await;
        let mut victim = Client::join(&server.address, "Nearby").await;
        move_to(&mut victim, 2.5, 0.5).await;
        server.command("give MissProbe diamond_axe");
        attacker.sync().await;
        tokio::time::sleep(Duration::from_millis(1150)).await;
        attacker.send(46, &[]).await;
        let hp = attack(&mut attacker, &[victim.entity]).await;
        assert!(
            (1.79..4.5).contains(&(20. - hp[&victim.entity])),
            "miss did not reset attack: {hp:?}"
        );
        drop((attacker, victim));
        server.stop().await;
    })
    .await
    .expect("punch miss timed out");
}
