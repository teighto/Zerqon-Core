use std::{
    collections::BTreeMap,
    fmt::Write,
    path::{Path, PathBuf},
    process::Command,
};
use zerqon_inventory::*;

fn catalog() -> ItemCatalog {
    let names = [
        "fireworks",
        "firework_explosion",
        "suspicious_stew_effects",
        "ominous_bottle_amplifier",
        "painting/variant",
        "banner_patterns",
        "tooltip_display",
        "item_name",
    ];
    ItemCatalog::from_definitions(
        vec![ItemDef {
            id: ItemId(1),
            key: "minecraft:firework_rocket".into(),
            max_stack: 64,
            max_damage: None,
        }],
        names
            .iter()
            .enumerate()
            .map(|(index, name)| ComponentDef {
                id: ComponentId(index as u32),
                key: format!("minecraft:{name}"),
            })
            .collect(),
    )
    .unwrap()
}

fn packet(component: u8, payload: &[u8]) -> Vec<u8> {
    let mut bytes = vec![0, 36, 1, 1, 1, 0, component];
    zerqon_protocol::codec::put_varint(payload.len() as i32, &mut bytes);
    bytes.extend_from_slice(payload);
    bytes
}

#[test]
fn variant_components_validate_lengths_ranges_and_translation_shape() {
    let catalog = catalog();
    let decode = |wire: &[u8]| decode_creative_slot(wire, &catalog, DecodeLimits::default());
    for (component, payload) in [
        (0, &[3, 1, 2, 1, 0, 0x12, 0x34, 0x56, 0, 1, 0][..]),
        (1, &[1, 0, 0, 0, 1]),
        (2, &[1, 14, 220, 1]),
        (3, &[4]),
        (6, &[0, 2, 0, 1]),
        (7, b"\x0a\x08\x00\x09translate\x00\x03key\x00"),
    ] {
        let wire = packet(component, payload);
        let parsed = decode(&wire).unwrap();
        assert_eq!(encode_creative_slot_body(&parsed, &catalog).unwrap(), wire);
        for end in 0..payload.len() {
            assert!(decode(&packet(component, &payload[..end])).is_err());
        }
        let mut trailing = payload.to_vec();
        trailing.push(0);
        assert!(decode(&packet(component, &trailing)).is_err());
    }
    for (component, payload) in [
        (0, &[128, 2, 0][..]),                // flight 256
        (0, &[1, 129, 2]),                    // 257 explosions
        (1, &[5, 0, 0, 0, 0]),                // unknown shape
        (1, &[4, 129, 2]),                    // 257 colors
        (1, &[4, 0, 0, 0, 2]),                // non-canonical boolean
        (2, &[1, 40, 1]),                     // unregistered effect
        (2, &[1, 2, 255, 255, 255, 255, 15]), // negative duration
        (2, &[65]),
        (3, &[5]),
        (4, &[0]), // inline painting definition
        (4, &[1]), // no registry in this test
        (5, &[17]),
        (6, &[0, 2, 1, 1]), // duplicate hidden component
        (6, &[0, 1, 9]),
        (
            7,
            b"\x0a\x08\x00\x09translate\x00\x03key\x08\x00\x01x\x00\x00\x00",
        ),
        (7, b"\x0a\x08\x00\x09translate\x00\x03a b\x00"),
    ] {
        assert!(
            decode(&packet(component, payload)).is_err(),
            "{component} {payload:?}"
        );
    }
}

#[test]
fn rockets_cannot_bypass_color_budget_in_persisted_patches() {
    let explosion = FireworkExplosion {
        shape: 3,
        colors: vec![0xffffff; 256],
        fade_colors: vec![0; 256],
        has_trail: true,
        has_twinkle: false,
    };
    let patch = |n| {
        ValidatedPatch::new(
            [(
                ComponentId(0),
                ComponentValue::Fireworks(Fireworks {
                    flight_duration: 1,
                    explosions: vec![explosion.clone(); n],
                }),
            )]
            .into(),
            Default::default(),
            &catalog(),
        )
    };
    assert!(patch(4).is_ok());
    assert!(patch(5).is_err());
}

fn unhex(value: &str) -> Vec<u8> {
    assert!(value.len().is_multiple_of(2));
    value
        .as_bytes()
        .chunks_exact(2)
        .map(|pair| u8::from_str_radix(std::str::from_utf8(pair).unwrap(), 16).unwrap())
        .collect()
}

fn hex(bytes: &[u8]) -> String {
    let mut output = String::new();
    for byte in bytes {
        write!(&mut output, "{byte:02x}").unwrap();
    }
    output
}

fn jars(directory: &Path, cp: &mut Vec<PathBuf>) {
    for entry in std::fs::read_dir(directory).unwrap() {
        let entry = entry.unwrap();
        let kind = entry.file_type().unwrap();
        if kind.is_dir() {
            jars(&entry.path(), cp);
        } else if kind.is_file() && entry.path().extension().is_some_and(|ext| ext == "jar") {
            cp.push(entry.path());
        }
    }
}

#[test]
#[ignore = "requires prepared Java 26.3 game data and Java 25"]
fn original_creative_tabs_decode_and_return_to_the_java_client() {
    let root = Path::new(env!("CARGO_MANIFEST_DIR"))
        .parent()
        .unwrap()
        .parent()
        .unwrap();
    let data = root.join(".cache/vanilla/26.3");
    let catalog = ItemCatalog::load(&data).unwrap();
    let tmp = tempfile::tempdir().unwrap();
    let input = tmp.path().join("input.tsv");
    let output = tmp.path().join("output.tsv");
    let mut cp = vec![
        tmp.path().to_owned(),
        data.join("versions/26.3/server-26.3.jar"),
    ];
    jars(&data.join("libraries"), &mut cp);
    let cp = std::env::join_paths(cp).unwrap();
    assert!(
        Command::new("javac")
            .current_dir(tmp.path())
            .args(["-encoding", "UTF-8", "--release", "25", "-classpath"])
            .arg(&cp)
            .arg("-d")
            .arg(tmp.path())
            .arg(root.join("tests/vanilla/PacketDecoder.java"))
            .arg(root.join("crates/zerqon-inventory/tests/CreativeTabsOracle.java"))
            .status()
            .unwrap()
            .success()
    );
    let oracle = || {
        let mut java = Command::new("java");
        java.current_dir(tmp.path())
            .arg("-classpath")
            .arg(&cp)
            .arg("CreativeTabsOracle")
            .arg(&data);
        java
    };
    assert!(oracle().arg(&input).status().unwrap().success());
    let mut result = String::new();
    let mut errors = BTreeMap::<String, usize>::new();
    let mut tested = 0;
    let mut inventory = PlayerInventory::new();
    let policy = InventoryPolicy {
        creative: true,
        can_interact: true,
        allow_drops: false,
    };
    for row in std::fs::read_to_string(input).unwrap().lines() {
        let (name, raw) = row.split_once('\t').unwrap();
        let bytes = unhex(raw);
        let packet = match decode_creative_slot(&bytes, &catalog, DecodeLimits::default()) {
            Ok(packet) => packet,
            Err(error) => {
                *errors.entry(format!("{name}: {error}")).or_default() += 1;
                continue;
            }
        };
        assert_eq!(packet.slot, 36);
        let item = packet.stack.as_ref().unwrap();
        assert_eq!(catalog.item(item.item()).unwrap().key, name);
        inventory.creative_set(&catalog, &packet, policy).unwrap();
        assert_eq!(inventory.slots()[36], packet.stack);
        let mut server = Vec::new();
        encode_server_stack(&inventory.slots()[36], &catalog, &mut server).unwrap();
        assert_eq!(
            decode_server_stack(&server, &catalog, DecodeLimits::default()).unwrap(),
            packet.stack
        );
        let creative = encode_creative_slot_body(&packet, &catalog).unwrap();
        assert_eq!(
            decode_creative_slot(&creative, &catalog, DecodeLimits::default()).unwrap(),
            packet
        );
        writeln!(&mut result, "{raw}\t{}\t{}", hex(&creative), hex(&server)).unwrap();
        tested += 1;
    }
    assert!(errors.is_empty(), "{tested} decoded. Missing {errors:#?}");
    assert_eq!(tested, 2028);
    std::fs::write(&output, result).unwrap();
    assert!(
        oracle()
            .arg(&output)
            .arg("verify")
            .status()
            .unwrap()
            .success()
    );
}
