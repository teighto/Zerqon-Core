use std::{
    io::{BufRead, BufReader, Write},
    path::Path,
    process::{Child, Command, Stdio},
    time::Duration,
};
use tokio::net::TcpStream;
use zerqon_protocol::codec::{
    get_string, get_varint, put_string, put_varint, read_frame, write_frame,
};

#[allow(dead_code)]
#[path = "../src/entity_packets.rs"]
mod entity_packets;
#[allow(dead_code)]
#[path = "../src/game_data.rs"]
mod game_data;
#[allow(dead_code)]
#[path = "../src/game_mode.rs"]
mod game_mode;

struct Process(Child);
impl Drop for Process {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

#[tokio::test]
#[ignore = "requires official 26.3 reports: python scripts/prepare-data.py"]
async fn offline_login_configuration_chunks_commands_and_shutdown() {
    play_session(None, "zerqon", false, None).await;
}

#[tokio::test]
#[ignore = "requires official 26.3 reports: python scripts/prepare-data.py"]
async fn configured_server_brand_is_sent_during_login() {
    play_session(Some("teighto • тест 🚀"), "teighto • тест 🚀", false, None).await;
}

#[tokio::test]
#[ignore = "requires official 26.3 reports: python scripts/prepare-data.py"]
async fn normal_world_chunks_survive_server_restart() {
    let directory = tempfile::tempdir().unwrap();
    play_session(None, "zerqon", true, Some(directory.path())).await;
    let world = directory.path().join("worlds/world");
    let marker = world.join("normal-generator.json");
    let binding = std::fs::read(&marker).unwrap();
    let metadata: serde_json::Value = serde_json::from_slice(&binding).unwrap();
    assert_eq!(metadata["version"], 3);
    assert_eq!(metadata["seed"], 42);
    assert_eq!(
        std::fs::read(world.join("IMPORT_INCOMPLETE")).unwrap(),
        zerqon_world::NORMAL_GENERATION_GUARD_V3
    );
    play_session(None, "zerqon", true, Some(directory.path())).await;
    assert_eq!(std::fs::read(&marker).unwrap(), binding);
}

#[tokio::test]
#[ignore = "requires prepared official Minecraft 26.3 data"]
async fn normal_v1_upgrade_keeps_builds_and_extends_the_original_seed_after_restart() {
    use zerqon_world::{NORMAL_GENERATION_GUARD, NormalGenerator, NormalVersion, WorldStore};
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().join("worlds/world");
    let data = game_data::GameData::load(
        &Path::new(env!("CARGO_MANIFEST_DIR")).join(".cache/vanilla/26.3"),
    )
    .unwrap();
    let palette = data.normal.unwrap();
    // Both versions have dry spawn terrain here, but their generated blocks
    // differ. The properties below intentionally specify a different seed, 42.
    let original = NormalGenerator::with_version(31, palette, NormalVersion::V1);
    let expected = original.generate(0, 0).to_bytes();
    assert_ne!(
        expected,
        NormalGenerator::new(31, palette).generate(0, 0).to_bytes()
    );
    let mut existing = original.generate(-1, 0);
    existing.set_block(15, 235, 8, palette.sandstone).unwrap();
    let id = {
        let store = WorldStore::open(&root).unwrap();
        store.save(&existing).unwrap();
        assert!(store.load(0, 0).unwrap().is_none());
        store.uuid().unwrap()
    };
    let binding = br#"{"version":1,"minecraft":"26.3","protocol":777,"seed":31}"#;
    std::fs::write(root.join("normal-generator.json"), binding).unwrap();
    std::fs::write(root.join("IMPORT_INCOMPLETE"), NORMAL_GENERATION_GUARD).unwrap();
    for _ in 0..2 {
        play_session(None, "zerqon", true, Some(dir.path())).await;
        assert_eq!(
            std::fs::read(root.join("normal-generator.json")).unwrap(),
            binding
        );
        assert_eq!(
            std::fs::read(root.join("IMPORT_INCOMPLETE")).unwrap(),
            NORMAL_GENERATION_GUARD
        );
        let store = WorldStore::open(&root).unwrap();
        assert_eq!(store.uuid().unwrap(), id);
        assert_eq!(
            store.load(-1, 0).unwrap().unwrap().to_bytes(),
            existing.to_bytes()
        );
        assert_eq!(store.load(0, 0).unwrap().unwrap().to_bytes(), expected);
    }
}

async fn play_session(
    server_brand: Option<&str>,
    expected_brand: &str,
    normal: bool,
    existing: Option<&Path>,
) {
    let data = Path::new(env!("CARGO_MANIFEST_DIR")).join(".cache/vanilla/26.3");
    assert!(data.join("prepared.json").exists(), "run prepare-data.py");
    let temporary = tempfile::tempdir().unwrap();
    let directory = existing.unwrap_or(temporary.path());
    let exe = env!("CARGO_BIN_EXE_zerqon");
    assert!(
        Command::new(exe)
            .args(["--init", "--directory", directory.to_str().unwrap()])
            .status()
            .unwrap()
            .success()
    );
    std::fs::write(directory.join("eula.txt"), "eula=true\n").unwrap();
    let mut settings =
        toml::Table::from_iter([("update_check".into(), toml::Value::Boolean(false))]);
    if let Some(brand) = server_brand {
        settings.insert("server_brand".into(), toml::Value::String(brand.into()));
    }
    std::fs::write(
        directory.join("server.settings"),
        toml::to_string(&settings).unwrap(),
    )
    .unwrap();
    let generation = if normal {
        "level-type=normal\nlevel-seed=42\n"
    } else {
        ""
    };
    std::fs::write(directory.join("server.properties"),format!("server-ip=127.0.0.1\nserver-port=0\nonline-mode=false\nview-distance=1\nnetwork-compression-threshold=256\n{generation}")).unwrap();
    let mut child = Process(
        Command::new(exe)
            .env("RUST_LOG", "info")
            .args([
                "--directory",
                directory.to_str().unwrap(),
                "--data",
                data.to_str().unwrap(),
                "--no-color",
            ])
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::inherit())
            .spawn()
            .unwrap(),
    );
    let out = child.0.stdout.take().unwrap();
    let (tx, rx) = std::sync::mpsc::channel();
    std::thread::spawn(move || {
        for line in BufReader::new(out).lines().map_while(Result::ok) {
            if let Some((_, address)) = line.split_once("Listening on ") {
                let _ = tx.send(address.trim().to_owned());
            }
        }
    });
    let address = rx
        .recv_timeout(Duration::from_secs(15))
        .expect("play server listening");
    let mut socket = TcpStream::connect(address).await.unwrap();
    let mut packet = vec![0];
    put_varint(777, &mut packet);
    put_string("localhost", &mut packet);
    packet.extend_from_slice(&25565u16.to_be_bytes());
    packet.push(2);
    write_frame(&mut socket, &packet, None).await.unwrap();
    let mut hello = vec![0];
    put_string("TestPlayer", &mut hello);
    hello.extend_from_slice(&[0; 16]);
    write_frame(&mut socket, &hello, None).await.unwrap();
    let compression = read_frame(&mut socket, 65536, None).await.unwrap();
    let mut view = compression.as_slice();
    assert_eq!(get_varint(&mut view).unwrap(), 3);
    let threshold = get_varint(&mut view).unwrap() as usize;
    let success = read_frame(&mut socket, 65536, Some(threshold))
        .await
        .unwrap();
    assert_eq!(success[0], 2);
    write_frame(&mut socket, &[3], Some(threshold))
        .await
        .unwrap();
    assert_eq!(
        read_frame(&mut socket, 65536, Some(threshold))
            .await
            .unwrap(),
        b"\x01\x10horizon:mod_list\x00"
    );
    let known = read_frame(&mut socket, 65536, Some(threshold))
        .await
        .unwrap();
    assert_eq!(known[0], 15);
    let mut answer = known;
    answer[0] = 7;
    write_frame(&mut socket, &answer, Some(threshold))
        .await
        .unwrap();
    let mut registries = 0;
    let mut server_brand = None;
    loop {
        let packet = read_frame(&mut socket, 2_097_151, Some(threshold))
            .await
            .unwrap();
        if packet[0] == 7 {
            registries += 1;
        }
        if packet[0] == 1 {
            let mut body = &packet[1..];
            if get_string(&mut body, 32767).unwrap() == "minecraft:brand" {
                assert!(server_brand.is_none(), "server sent its brand twice");
                server_brand = Some(get_string(&mut body, 128).unwrap().to_owned());
                assert!(body.is_empty());
            }
        }
        if packet[0] == 3 {
            break;
        }
    }
    assert!(registries >= 20);
    assert_eq!(server_brand.as_deref(), Some(expected_brand));
    write_frame(&mut socket, &[3], Some(threshold))
        .await
        .unwrap();
    let mut chunks = 0;
    let mut chunk_positions = Vec::new();
    let mut first_chunk = None;
    let mut joined = false;
    let mut positioned = false;
    let mut spawn_position = [0.0f64; 3];
    loop {
        let packet = read_frame(&mut socket, 2_097_151, Some(threshold))
            .await
            .unwrap();
        match packet[0] {
            50 => joined = true,
            73 => {
                positioned = true;
                let mut data = &packet[1..];
                let teleport = get_varint(&mut data).unwrap();
                for (axis, value) in spawn_position.iter_mut().enumerate() {
                    *value = f64::from_be_bytes(data[axis * 8..axis * 8 + 8].try_into().unwrap());
                }
                let mut ack = vec![0];
                put_varint(teleport, &mut ack);
                ack.extend_from_slice(&data[..24]);
                ack.extend_from_slice(&data[48..56]);
                write_frame(&mut socket, &ack, Some(threshold))
                    .await
                    .unwrap();
            }
            46 => {
                first_chunk.get_or_insert_with(std::time::Instant::now);
                chunks += 1;
                chunk_positions.push((
                    i32::from_be_bytes(packet[1..5].try_into().unwrap()),
                    i32::from_be_bytes(packet[5..9].try_into().unwrap()),
                ));
            }
            11 => break,
            _ => {}
        }
    }
    assert!(joined && positioned);
    assert_eq!(chunks, 9);
    if normal {
        eprintln!(
            "Normal world: received {chunks} chunks in {:?} after the first packet",
            first_chunk.unwrap().elapsed()
        );
    }
    let mut command = vec![7];
    put_string("tps", &mut command);
    write_frame(&mut socket, &command, Some(threshold))
        .await
        .unwrap();
    let reply = tokio::time::timeout(Duration::from_secs(5), async {
        loop {
            let packet = read_frame(&mut socket, 65536, Some(threshold))
                .await
                .unwrap();
            if packet[0] == 124 && packet.windows(3).any(|w| w == b"TPS") {
                break packet;
            }
        }
    })
    .await
    .unwrap();
    assert!(reply.len() > 8);
    writeln!(child.0.stdin.as_mut().unwrap(), "stop").unwrap();
    let status = tokio::time::timeout(Duration::from_secs(10), async {
        loop {
            if let Some(status) = child.0.try_wait().unwrap() {
                break status;
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    })
    .await
    .unwrap();
    assert!(status.success());
    if normal {
        assert!(
            directory
                .join("worlds/world/normal-generator.json")
                .is_file()
        );
        let store = zerqon_world::WorldStore::open(directory.join("worlds/world")).unwrap();
        let [x, y, z] = spawn_position.map(|value| value.floor() as i32);
        let spawn_chunk = store
            .load(x.div_euclid(16), z.div_euclid(16))
            .unwrap()
            .unwrap();
        let rules = zerqon_blocks::Catalog::embedded().unwrap();
        let block = |y| {
            spawn_chunk
                .get_block(x.rem_euclid(16) as u8, y, z.rem_euclid(16) as u8)
                .unwrap()
        };
        assert!(
            !rules
                .state(zerqon_blocks::StateId(block(y - 1)))
                .unwrap()
                .is_air()
                && !rules
                    .state(zerqon_blocks::StateId(block(y - 1)))
                    .unwrap()
                    .has_fluid(),
            "spawn has no dry ground"
        );
        assert!(
            rules
                .state(zerqon_blocks::StateId(block(y)))
                .unwrap()
                .is_air()
                && rules
                    .state(zerqon_blocks::StateId(block(y + 1)))
                    .unwrap()
                    .is_air(),
            "spawn is inside terrain"
        );
        for (x, z) in chunk_positions {
            assert!(
                store.load(x, z).unwrap().is_some(),
                "generated chunk was not saved"
            );
        }
    }
}
