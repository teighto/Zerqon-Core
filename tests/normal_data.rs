#![allow(dead_code)]

#[path = "../src/entity_packets.rs"]
mod entity_packets;
#[path = "../src/game_data.rs"]
mod game_data;
#[path = "../src/game_mode.rs"]
mod game_mode;
#[path = "../src/packets.rs"]
mod packets;
/// Block entities have their own tests next to their code.
mod decor {
    pub fn compound(_: Option<&[u8]>, out: &mut Vec<u8>) {
        out.extend_from_slice(&[10, 0]);
    }
}

use std::path::Path;
use zerqon_protocol::codec::{get_varint, take};

#[test]
#[ignore = "requires prepared official Minecraft 26.3 data"]
fn every_block_with_a_block_entity_has_its_type() {
    let data = game_data::GameData::load(
        &Path::new(env!("CARGO_MANIFEST_DIR")).join(".cache/vanilla/26.3"),
    )
    .unwrap();
    let blocks = zerqon_blocks::Catalog::embedded().unwrap();
    for id in 0..blocks.state_count() as u32 {
        let block = blocks.state(zerqon_blocks::StateId(id)).unwrap();
        let expected = block.has_block_entity() || block.key() == "minecraft:comparator";
        assert_eq!(
            data.block_entity_type(id).is_some(),
            expected,
            "{}",
            block.key()
        );
    }
}

#[test]
#[ignore = "requires prepared official Minecraft 26.3 data"]
fn normal_palette_and_chunk_biomes_use_prepared_registry_ids() {
    let data = game_data::GameData::load(
        &Path::new(env!("CARGO_MANIFEST_DIR")).join(".cache/vanilla/26.3"),
    )
    .unwrap();
    let palette = data
        .normal
        .expect("official registry contains the normal palette");
    for version in [
        zerqon_world::NormalVersion::V1,
        zerqon_world::NormalVersion::V2,
    ] {
        let generator = zerqon_world::NormalGenerator::with_version(0, palette, version);
        check_chunk_biomes(&data, zerqon_world::Overworld::Simple(generator));
    }
    let palette = data
        .land
        .clone()
        .expect("official data has every block and biome of the land");
    let land = zerqon_world::LandGenerator::new(0, palette);
    check_chunk_biomes(&data, zerqon_world::Overworld::Land(land));
}

fn check_chunk_biomes(data: &game_data::GameData, generator: zerqon_world::Overworld) {
    let (x, z) = (-32..=32)
        .flat_map(|x| (-32..=32).map(move |z| (x, z)))
        .find(|&(x, z)| {
            let first = generator.biome_at(i64::from(x) * 16, i64::from(z) * 16);
            (0..16).any(|index| {
                generator.biome_at(
                    i64::from(x) * 16 + index % 4 * 4,
                    i64::from(z) * 16 + index / 4 * 4,
                ) != first
            })
        })
        .expect("bounded terrain region crosses a biome boundary");
    let chunk = generator.generate(x, z);
    let encoded = packets::chunk_in(
        &chunk,
        data,
        zerqon_world::Dimension::Overworld,
        Some(&|x, z| generator.layers(x, z)),
        None,
    )
    .unwrap();
    let mut body = encoded.as_slice();
    assert_eq!(get_varint(&mut body).unwrap(), 46);
    assert_eq!(take(&mut body, 4).unwrap(), x.to_be_bytes());
    assert_eq!(take(&mut body, 4).unwrap(), z.to_be_bytes());
    for _ in 0..get_varint(&mut body).unwrap() {
        get_varint(&mut body).unwrap();
        let words = get_varint(&mut body).unwrap() as usize;
        take(&mut body, words * 8).unwrap();
    }
    let length = get_varint(&mut body).unwrap() as usize;
    let mut sections = take(&mut body, length).unwrap();
    for section in 0..24 {
        take(&mut sections, 4).unwrap();
        let block_bits = take(&mut sections, 1).unwrap()[0] as usize;
        if block_bits == 0 {
            get_varint(&mut sections).unwrap();
        } else {
            if block_bits <= 8 {
                for _ in 0..get_varint(&mut sections).unwrap() {
                    get_varint(&mut sections).unwrap();
                }
            }
            take(&mut sections, 4096_usize.div_ceil(64 / block_bits) * 8).unwrap();
        }
        let bits = take(&mut sections, 1).unwrap()[0] as usize;
        // Above three bits there is no list, the cells hold the numbers themselves.
        let direct = bits > 3;
        assert!(!direct || bits == usize::from(data.biome_bits()));
        let size = match bits {
            0 => 1,
            _ if direct => 0,
            _ => get_varint(&mut sections).unwrap(),
        };
        let biomes: Vec<_> = (0..size)
            .map(|_| get_varint(&mut sections).unwrap())
            .collect();
        let words = match bits {
            0 => &[][..],
            _ => take(&mut sections, 64_usize.div_ceil(64 / bits) * 8).unwrap(),
        };
        for index in 0..64 {
            let entry = 64_usize.checked_div(bits).map_or(0, |per_word| {
                let word = words[index / per_word * 8..][..8].try_into().unwrap();
                (u64::from_be_bytes(word) >> (index % per_word * bits)) & ((1 << bits) - 1)
            });
            let biome = if direct {
                entry as i32
            } else {
                biomes[entry as usize]
            };
            let layers = generator.layers(
                i64::from(x) * 16 + (index % 4) as i64 * 4,
                i64::from(z) * 16 + (index / 4 % 4) as i64 * 4,
            );
            let y = -64 + section * 16 + (index / 16) as i32 * 4;
            assert_eq!(biome, layers.at(y + 2));
        }
    }
    assert!(sections.is_empty());
}
