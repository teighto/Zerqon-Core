use super::*;
use crate::{config, players::Identity};
use zerqon_protocol::codec::{get_varint, take};

fn mask(input: &mut &[u8]) -> u64 {
    let length = usize::try_from(get_varint(input).unwrap()).unwrap();
    let mut bytes = [0; 8];
    bytes[..length].copy_from_slice(take(input, length).unwrap());
    u64::from_le_bytes(bytes)
}

fn assert_border_light(mut packet: &[u8], lit: bool) {
    // At y=79 the light reaches both sections 9 and 10 (including the lower padding).
    assert_eq!(mask(&mut packet), 0, "torch must not touch skylight");
    let block = mask(&mut packet);
    assert_eq!(mask(&mut packet), 0);
    let empty = mask(&mut packet);
    assert_eq!(block | empty, (1 << 9) | (1 << 10));
    assert_eq!(block & empty, 0);
    assert_eq!(get_varint(&mut packet).unwrap(), 0);
    if lit {
        assert_eq!(block, (1 << 9) | (1 << 10));
        assert_eq!(get_varint(&mut packet).unwrap(), 2);
        for (dy, value) in [(15, 13), (0, 12)] {
            assert_eq!(get_varint(&mut packet).unwrap(), 2048);
            let bytes = take(&mut packet, 2048).unwrap();
            assert_eq!(bytes[(dy * 256 + 8 * 16) / 2] & 15, value);
        }
    } else {
        assert_eq!(block, 0, "removed source must clear both sections");
        assert_eq!(get_varint(&mut packet).unwrap(), 0);
    }
    assert!(packet.is_empty());
}

#[tokio::test]
#[ignore = "requires prepared official Minecraft 26.3 data"]
async fn tick_updates_and_clears_light_across_chunk_and_section_edges() {
    let directory = tempfile::tempdir().unwrap();
    config::initialize(directory.path()).unwrap();
    let settings = Settings {
        data_directory: std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
            .join(".cache/vanilla/26.3")
            .to_string_lossy()
            .into_owned(),
        java_plugins: false,
        update_check: false,
        spawn_mobs: false,
        ..Settings::default()
    };
    let (shutdown, _) = watch::channel(false);
    let state = State::new(
        directory.path(),
        Properties::parse("online-mode=false\nlevel-type=flat\nview-distance=1\n").unwrap(),
        settings,
        false,
        shutdown,
        None,
    )
    .await
    .unwrap();
    let (outbound, mut receiver) = mpsc::channel(32);
    let (disconnect, _closed) = watch::channel(false);
    let player = state
        .players
        .reserve(
            Identity {
                uuid: uuid::Uuid::from_u128(42),
                name: "LightTester".into(),
                properties: vec![],
            },
            outbound,
            disconnect,
        )
        .unwrap();
    player.activate().unwrap();
    let world = state.world.as_ref().unwrap();
    let torch = state
        .blocks
        .as_ref()
        .unwrap()
        .resolve("minecraft:torch", &Default::default())
        .unwrap()
        .0;
    let air = state.data.as_ref().unwrap().flat.air;
    let before = world.packet(0, 0).await.unwrap();
    for (tick, lit) in [(1, true), (2, false)] {
        if lit {
            world.set_block(-1, 79, 8, torch).await.unwrap();
        } else {
            world
                .edit_blocks_if(vec![([-1, 79, 8], torch, air)])
                .await
                .unwrap();
        }
        run_tick(Arc::clone(&state), tick).await.unwrap();
        tokio::time::timeout(Duration::from_secs(8), async {
            loop {
                let batch = receiver.recv().await.unwrap();
                for bytes in batch.iter() {
                    let mut packet = bytes.as_ref();
                    if get_varint(&mut packet).unwrap() == 49
                        && get_varint(&mut packet).unwrap() == 0
                        && get_varint(&mut packet).unwrap() == 0
                    {
                        assert_border_light(packet, lit);
                        return;
                    }
                }
            }
        })
        .await
        .expect("no light update sent for chunk (0,0)");
        assert_eq!(before != world.packet(0, 0).await.unwrap(), lit);
    }
    shutdown_components(&state).await.unwrap();
}
