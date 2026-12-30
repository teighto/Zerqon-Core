fn sound(packet: &[u8]) -> Option<(i32, i32, i32)> {
    if packet.first() != Some(&118) {
        return None;
    }
    let mut body = &packet[1..];
    let sound = get_varint(&mut body).unwrap() - 1;
    let category = get_varint(&mut body).unwrap();
    let entity = get_varint(&mut body).unwrap();
    assert_eq!(body.len(), 16, "volume, pitch and seed");
    Some((sound, category, entity))
}

fn verify_sound_codec(data: &Path, samples: &[(&str, &str, i32, Vec<u8>)]) {
    let work = tempfile::tempdir().unwrap();
    let mut command = vanilla_java::oracle(data, work.path(), "SoundEntityOracle.java");
    for (name, category, entity, bytes) in samples {
        let hex: String = bytes.iter().map(|b| format!("{b:02x}")).collect();
        command.args([*name, *category, &entity.to_string(), &hex]);
    }
    assert!(command.status().unwrap().success());
}

#[tokio::test]
#[ignore = "requires prepared official 26.3 data and Java 25"]
async fn mob_sounds_on_the_wire_reach_invoker_and_witness() {
    let data = Path::new(env!("CARGO_MANIFEST_DIR")).join(".cache/vanilla/26.3");
    let registry: serde_json::Value =
        serde_json::from_slice(&fs::read(data.join("generated/reports/registries.json")).unwrap())
            .unwrap();
    let sound_id = |name: &str| {
        registry["minecraft:sound_event"]["entries"][name]["protocol_id"]
            .as_i64()
            .unwrap() as i32
    };
    let directory = tempfile::tempdir().unwrap();
    let root = directory.path();
    fs::write(root.join("eula.txt"), "eula=true\n").unwrap();
    fs::write(
        root.join("server.settings"),
        "java_plugins=false\nupdate_check=false\nspawn_mobs=false\n",
    )
    .unwrap();
    fs::write(root.join("server.properties"),"server-ip=127.0.0.1\nserver-port=0\nonline-mode=false\nlevel-type=flat\nview-distance=1\nnetwork-compression-threshold=256\n").unwrap();
    let (mut server, address) = Server::start(root, &data);
    let (mut attacker, _) = Client::join(&address, "Attacker").await;
    let (mut witness, _) = Client::join(&address, "Witness").await;
    let actor = attacker.entity_id;
    let mut samples = Vec::new();
    for (species, voice) in [
        ("pig", "minecraft:entity.pig.hurt"),
        ("chicken", "minecraft:entity.chicken.death"),
    ] {
        if species == "chicken" {
            writeln!(
                server.0.stdin.as_mut().unwrap(),
                "give Attacker diamond_sword"
            )
            .unwrap();
            witness
                .until(|p| p[0] == 104 && packet_entity(p, 104) == Some(actor))
                .await;
            attacker.wait_for_damage_window().await;
        }
        writeln!(
            server.0.stdin.as_mut().unwrap(),
            "summon {species} 2.5 64 0.5"
        )
        .unwrap();
        let kind=registry["minecraft:entity_type"]["entries"][format!("minecraft:{species}")]["protocol_id"]
            .as_i64().unwrap() as i32;
        let mob = attacker.mob(kind).await;
        assert_eq!(witness.mob(kind).await.id, mob.id);
        attacker.observed.clear();
        witness.observed.clear();
        attacker.attack(mob.id).await;
        attacker.attack(mob.id).await;
        // A full swing of a sword on the ground sweeps.
        let hit = if species == "chicken" {
            "minecraft:entity.player.attack.sweep"
        } else {
            "minecraft:entity.player.attack.strong"
        };
        for client in [&mut attacker, &mut witness] {
            client
                .until(|p| sound(p) == Some((sound_id(hit), 7, actor)))
                .await;
            if species == "chicken" {
                client.until(|p| removes_entity(p, mob.id)).await;
            }
            client.reply("version", "Zerqon").await;
            for (name, category, id, source) in
                [(voice, 6, mob.id, "NEUTRAL"), (hit, 7, actor, "PLAYERS")]
            {
                let matches: Vec<_> = client
                    .observed
                    .iter()
                    .filter(|p| sound(p) == Some((sound_id(name), category, id)))
                    .collect();
                assert_eq!(matches.len(), 1, "{name} for viewer {}", client.entity_id);
                if client.entity_id == actor {
                    samples.push((name, source, id, matches[0].clone()));
                }
            }
            let other = if species == "chicken" {
                "minecraft:entity.chicken.hurt"
            } else {
                "minecraft:entity.pig.death"
            };
            assert!(
                !client
                    .observed
                    .iter()
                    .any(|p| sound(p) == Some((sound_id(other), 6, mob.id)))
            );
        }
    }
    drop((attacker, witness));
    server.stop().await;
    verify_sound_codec(&data, &samples);
}

fn interact(id: i32) -> Vec<u8> {
    let mut packet = vec![26];
    put_varint(id, &mut packet);
    packet.push(0);
    zerqon_protocol::put_lp_vec3([0., 0.3, 0.], &mut packet);
    packet.push(0);
    packet
}

fn main_hand(packet: &[u8], actor: i32) -> Option<i32> {
    if packet.first() != Some(&104) {
        return None;
    }
    let mut body = &packet[1..];
    if get_varint(&mut body).ok()? != actor
        || take(&mut body, 1).ok()?[0] & 127 != 0
        || get_varint(&mut body).ok()? == 0
    {
        return None;
    }
    get_varint(&mut body).ok()
}

#[tokio::test]
#[ignore = "requires prepared official 26.3 data and Java 25"]
async fn sulfur_cube_bucket_and_creeper_ignition_on_the_wire() {
    let data = Path::new(env!("CARGO_MANIFEST_DIR")).join(".cache/vanilla/26.3");
    let registry: serde_json::Value =
        serde_json::from_slice(&fs::read(data.join("generated/reports/registries.json")).unwrap())
            .unwrap();
    let id = |registry_key: &str, name: &str| {
        registry[registry_key]["entries"][name]["protocol_id"]
            .as_i64()
            .unwrap() as i32
    };
    let directory = tempfile::tempdir().unwrap();
    let root = directory.path();
    fs::write(root.join("eula.txt"), "eula=true\n").unwrap();
    fs::write(
        root.join("server.settings"),
        "java_plugins=false\nupdate_check=false\nspawn_mobs=false\n",
    )
    .unwrap();
    fs::write(root.join("server.properties"),"server-ip=127.0.0.1\nserver-port=0\nonline-mode=false\ngamemode=survival\nlevel-type=flat\nview-distance=1\nnetwork-compression-threshold=256\n").unwrap();
    let (mut server, address) = Server::start(root, &data);
    let (mut player, _) = Client::join(&address, "Collector").await;
    let (mut witness, _) = Client::join(&address, "Witness").await;
    let actor = player.entity_id;
    let bucket_id = id("minecraft:item", "minecraft:sulfur_cube_bucket");
    let cube_id = id("minecraft:entity_type", "minecraft:sulfur_cube");
    writeln!(
        server.0.stdin.as_mut().unwrap(),
        "give Collector sulfur_cube_bucket"
    )
    .unwrap();
    witness
        .until(|p| main_hand(p, actor) == Some(bucket_id))
        .await;
    witness.observed.clear();
    let mut use_item = vec![67, 0, 1];
    use_item.extend_from_slice(&0f32.to_be_bytes());
    use_item.extend_from_slice(&40f32.to_be_bytes());
    player.send(&use_item).await;
    player.until(|p| p == [4, 1]).await;
    let cube = player.mob(cube_id).await;
    assert_eq!(cube.position, [0.5, 64., 2.5]);
    assert_eq!(witness.mob(cube_id).await.id, cube.id);
    let swing = witness
        .until(|p| packet_entity(p, 123) == Some(actor))
        .await;
    // Equipment snapshots are coalesced on the tracker tick. Require the
    // empty hand bucket update before performing the inverse operation.
    let empty_id = id("minecraft:item", "minecraft:bucket");
    if !witness
        .observed
        .iter()
        .any(|p| main_hand(p, actor) == Some(empty_id))
    {
        witness
            .until(|p| main_hand(p, actor) == Some(empty_id))
            .await;
    }
    let mut samples = vec![("swing", "MAIN_HAND", actor, swing)];
    let empty_sound = "minecraft:item.bucket.empty_sulfur_cube";
    for client in [&player, &witness] {
        assert!(
            client
                .observed
                .iter()
                .any(|p| packet_entity(p, 101) == Some(cube.id)
                    && p.ends_with(&[18, 1, 2, 20, 8, 1, 255]))
        );
        assert!(
            client
                .observed
                .iter()
                .any(|p| sound(p) == Some((id("minecraft:sound_event", empty_sound), 6, cube.id)))
        );
    }
    player.send(&interact(cube.id)).await;
    let fill_sound = "minecraft:item.bucket.fill_sulfur_cube";
    for client in [&mut player, &mut witness] {
        client.until(|p| removes_entity(p, cube.id)).await;
        for name in [empty_sound, fill_sound] {
            let packets: Vec<_> = client
                .observed
                .iter()
                .filter(|p| sound(p) == Some((id("minecraft:sound_event", name), 6, cube.id)))
                .collect();
            assert_eq!(packets.len(), 1, "{name}");
            if client.entity_id == actor {
                samples.push((name, "NEUTRAL", cube.id, packets[0].clone()));
            }
        }
    }
    let equipment = match witness
        .observed
        .iter()
        .find(|p| main_hand(p, actor) == Some(bucket_id))
    {
        Some(packet) => packet.clone(),
        None => {
            witness
                .until(|p| main_hand(p, actor) == Some(bucket_id))
                .await
        }
    };
    samples.push(("bucket", "MAINHAND", actor, equipment));
    // Let the second client ignite a creeper outside its initial proximity
    // trigger. It must keep swelling after both players move away.
    writeln!(
        server.0.stdin.as_mut().unwrap(),
        "give Witness flint_and_steel"
    )
    .unwrap();
    let tool_id = id("minecraft:item", "minecraft:flint_and_steel");
    player
        .until(|p| main_hand(p, witness.entity_id) == Some(tool_id))
        .await;
    writeln!(
        server.0.stdin.as_mut().unwrap(),
        "summon creeper 3.6 64 0.5"
    )
    .unwrap();
    let creeper_id = id("minecraft:entity_type", "minecraft:creeper");
    let creeper = witness.mob(creeper_id).await;
    assert_eq!(player.mob(creeper_id).await.id, creeper.id);
    witness.send(&interact(creeper.id)).await;
    witness.send(&interact(creeper.id)).await;
    for client in [&mut witness, &mut player] {
        client.move_to([-5., 64., 0.5], 0., 0.).await;
    }
    for client in [&mut witness, &mut player] {
        client.until(|p| removes_entity(p, creeper.id)).await;
        for name in [
            "minecraft:item.flintandsteel.use",
            "minecraft:entity.creeper.primed",
        ] {
            let packets: Vec<_> = client
                .observed
                .iter()
                .filter(|p| sound(p) == Some((id("minecraft:sound_event", name), 5, creeper.id)))
                .collect();
            assert_eq!(packets.len(), 1, "{name}");
            if client.entity_id == actor {
                samples.push((name, "HOSTILE", creeper.id, packets[0].clone()));
            }
        }
        assert_eq!(
            client
                .observed
                .iter()
                .filter(
                    |p| packet_entity(p, 101) == Some(creeper.id) && p.ends_with(&[18, 8, 1, 255])
                )
                .count(),
            1
        );
    }
    drop((witness, player));
    server.stop().await;
    verify_sound_codec(&data, &samples);
}
