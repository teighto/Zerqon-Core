use super::*;
use crate::runtime::Generator;
use std::collections::BTreeMap;
use zerqon_blocks::StateId;
use zerqon_world::{NetherGenerator, NormalGenerator, NormalVersion};

const SEED: u64 = 12345;

fn shelf() -> Arc<Shelf> {
    let directory = crate::test_support::data();
    let data = Arc::new(GameData::load(&directory).unwrap());
    let blocks = Arc::new(zerqon_blocks::Catalog::embedded().unwrap());
    let items = Arc::new(crate::test_support::items());
    Arc::new(Shelf::new(directory, blocks, data, items))
}

fn builder(shelf: &Arc<Shelf>) -> Option<Arc<Builder>> {
    Builder::on(Some(Arc::clone(shelf)), Uuid::from_u128(7), SEED, None)
}

fn overworld(shelf: &Arc<Shelf>) -> Generator {
    let palette = shelf.data.normal.unwrap();
    let land = NormalGenerator::with_version(SEED, palette, NormalVersion::V2);
    Generator::Normal(land, builder(shelf))
}

fn nether(shelf: &Arc<Shelf>) -> Generator {
    let palette = shelf.data.nether.unwrap();
    Generator::Nether(NetherGenerator::new(SEED, palette), builder(shelf))
}

/// Where the nearest one of a kind stands.
fn nearest(land: &Generator, shelf: &Shelf, name: &str) -> Option<Arc<Site>> {
    let builder = land.builder().unwrap();
    builder.locate(&[name], [0, 0], &land.land(&shelf.data))
}

/// Everything of a structure, chunk by chunk.
fn built(land: &Generator, shelf: &Shelf, site: &Site) -> (BTreeMap<(i32, i32), Chunk>, usize) {
    let mut born = 0;
    let chunks = site.chunks().map(|(x, z)| {
        let (chunk, mobs) = land.generate(x, z, &shelf.data);
        born += mobs.len();
        ((x, z), chunk)
    });
    (chunks.collect(), born)
}

fn block(chunks: &BTreeMap<(i32, i32), Chunk>, [x, y, z]: Point) -> Option<StateId> {
    let chunk = chunks.get(&(x.div_euclid(16), z.div_euclid(16)))?;
    let [x, z] = [x, z].map(|axis| axis.rem_euclid(16) as u8);
    chunk.get_block(x, y, z).map(StateId)
}

fn cells(bounds: &Bounds) -> impl Iterator<Item = Point> + use<> {
    let ([x0, y0, z0], [x1, y1, z1]) = (bounds.min, bounds.max);
    (x0..=x1).flat_map(move |x| (z0..=z1).flat_map(move |z| (y0..=y1).map(move |y| [x, y, z])))
}

#[test]
#[ignore = "requires prepared official Minecraft 26.3 data"]
fn every_kind_is_built_where_the_search_finds_it() {
    let shelf = shelf();
    let library = shelf.library().unwrap();
    // The kinds, whether they have containers and whether somebody lives there.
    let kinds = [
        ("abandoned_camp_forest", true, false),
        ("igloo", true, true),
        ("ocean_ruin_cold", true, false),
        ("pillager_outpost", true, true),
        ("ruined_portal", true, false),
        ("ruined_portal_desert", true, false),
        ("ruined_portal_mountain", true, false),
        ("ruined_portal_ocean", true, false),
        ("shipwreck", true, false),
        ("trial_chambers", true, false),
        ("village_desert", true, true),
        ("village_plains", false, true),
        ("village_snowy", true, true),
        ("nether_fossil", false, false),
        ("ruined_portal_nether", true, false),
    ];
    let (upper, lower) = (overworld(&shelf), nether(&shelf));
    for (name, stores, lived_in) in kinds {
        let land = if name.starts_with("nether") || name.ends_with("nether") {
            &lower
        } else {
            &upper
        };
        let site = nearest(land, &shelf, name).unwrap_or_else(|| panic!("no {name}"));
        let (chunks, born) = built(land, &shelf, &site);
        // Errors would only be reported while a real world grows.
        let copies = chunks.values().cloned();
        let mut canvas = land.builder().unwrap().canvas(copies).unwrap();
        canvas
            .raise(&site)
            .unwrap_or_else(|error| panic!("{name}: {error}"));
        assert!(!canvas.touched.is_empty(), "{name}");
        assert_eq!(born > 0, lived_in, "{name}: {born}");
        let mut records = 0;
        for at in site.pieces.iter().flat_map(|piece| cells(&piece.bounds)) {
            let Some(state) = block(&chunks, at) else {
                continue;
            };
            let key = library.blocks.state(state).unwrap().key();
            assert!(
                !key.starts_with("minecraft:structure_"),
                "{name}: {key} at {at:?}"
            );
            assert_ne!(key, "minecraft:jigsaw", "{name} at {at:?}");
            let chunk = &chunks[&(at[0].div_euclid(16), at[2].div_euclid(16))];
            let [x, z] = [at[0], at[2]].map(|axis| axis.rem_euclid(16) as u8);
            records += usize::from(chunk.block_entity(x, at[1], z).is_some());
        }
        assert!(records > 0 || !stores, "{name} has no container");
    }
}

#[test]
#[ignore = "requires prepared official Minecraft 26.3 data"]
fn a_command_builds_every_known_kind_in_any_land() {
    let shelf = shelf();
    let library = shelf.library().unwrap();
    let (upper, lower) = (overworld(&shelf), nether(&shelf));
    let mut kinds = 0;
    for name in library.names().filter(|name| library.known(name)) {
        // Only the Nether has the open floor that its fossils need.
        let land = if name == "nether_fossil" {
            &lower
        } else {
            &upper
        };
        let builder = land.builder().unwrap();
        let view = land.land(&shelf.data);
        let site = (0..20).find_map(|seed| {
            let site = builder.plan(name, [200, 64, 200], seed, &view);
            site.unwrap_or_else(|error| panic!("{name}: {error}"))
        });
        let site = site.unwrap_or_else(|| panic!("{name} has no pieces"));
        let bare = site
            .chunks()
            .map(|(x, z)| Chunk::flat(x, z, shelf.data.flat));
        let mut canvas = builder.canvas(bare).unwrap();
        canvas
            .raise(&site)
            .unwrap_or_else(|error| panic!("{name}: {error}"));
        assert!(canvas.touched.len() > 5, "{name}");
        kinds += 1;
    }
    assert!(kinds > 30, "{kinds}");
}

#[test]
#[ignore = "requires prepared official Minecraft 26.3 data"]
fn chunks_do_not_depend_on_the_order_in_which_they_come() {
    let shelf = shelf();
    let (one, two) = (overworld(&shelf), overworld(&shelf));
    for name in ["village_desert", "trial_chambers"] {
        let site = nearest(&one, &shelf, name).unwrap();
        let mut keys: Vec<_> = site.chunks().collect();
        let first: Vec<_> = keys
            .iter()
            .map(|(x, z)| one.generate(*x, *z, &shelf.data))
            .collect();
        keys.reverse();
        let last = keys.iter().map(|(x, z)| two.generate(*x, *z, &shelf.data));
        for ((a, mobs), (b, others)) in first.iter().rev().zip(last) {
            assert_eq!(mobs, &others, "{name}");
            assert_eq!(a.to_bytes(), b.to_bytes(), "{name}: {} {}", a.x, a.z);
        }
    }
}

#[test]
#[ignore = "requires prepared official Minecraft 26.3 data"]
fn houses_stand_on_the_ground() {
    let shelf = shelf();
    let land = overworld(&shelf);
    let blocks = &shelf.blocks;
    for name in ["village_plains", "village_desert", "village_snowy"] {
        let site = nearest(&land, &shelf, name).unwrap();
        let (chunks, _) = built(&land, &shelf, &site);
        let (mut firm, mut all) = (0, 0);
        for piece in site.pieces.iter().filter(|piece| piece.element.rigid()) {
            let ([x0, y, z0], [x1, _, z1]) = (piece.bounds.min, piece.bounds.max);
            for x in x0..=x1 {
                for z in z0..=z1 {
                    let below = block(&chunks, [x, y - 1, z]);
                    let below = below.and_then(|id| blocks.state(id).ok());
                    all += 1;
                    firm += i32::from(below.is_some_and(|block| !block.is_air()));
                }
            }
        }
        assert!(
            all > 200 && firm * 100 >= all * 95,
            "{name}: {firm} of {all}"
        );
    }
}

#[test]
#[ignore = "requires prepared official Minecraft 26.3 data"]
fn chests_hold_the_loot_of_their_table() {
    let shelf = shelf();
    let land = overworld(&shelf);
    let site = nearest(&land, &shelf, "shipwreck").unwrap();
    let (chunks, _) = built(&land, &shelf, &site);
    let mut full = 0;
    for at in cells(&site.bounds) {
        let chunk = &chunks[&(at[0].div_euclid(16), at[2].div_euclid(16))];
        let [x, z] = [at[0], at[2]].map(|axis| axis.rem_euclid(16) as u8);
        if let Some(record) = chunk.block_entity(x, at[1], z) {
            let state = chunk.get_block(x, at[1], z).unwrap();
            let kind = shelf.data.container_key(state).unwrap();
            let world = Uuid::from_u128(7);
            let (slots, _) =
                crate::menus::decode_container_state(record, world, at, kind, &shelf.items)
                    .unwrap();
            full += usize::from(slots.iter().flatten().count() > 0);
        }
    }
    assert!(full > 0);
}

#[test]
#[ignore = "requires prepared official Minecraft 26.3 data"]
fn nothing_is_built_upon_the_spawn() {
    let shelf = shelf();
    let land = overworld(&shelf);
    let site = nearest(&land, &shelf, "village_plains").unwrap();
    let house = site
        .pieces
        .iter()
        .find(|piece| piece.element.rigid())
        .unwrap();
    let ([x0, y, z0], [x1, _, z1]) = (house.bounds.min, house.bounds.max);
    let spawn = [(x0 + x1) / 2, y + 1, (z0 + z1) / 2];
    let less = Site::clone(&site).beside(spawn).unwrap();
    assert!(less.pieces.len() < site.pieces.len());
    let over = |piece: &jigsaw::Piece| {
        let [x, z] = [0, 2]
            .map(|axis| (piece.bounds.min[axis]..=piece.bounds.max[axis]).contains(&spawn[axis]));
        x && z && piece.bounds.max[1] >= y
    };
    assert!(site.pieces.iter().any(over) && !less.pieces.iter().any(over));
}

#[test]
fn a_world_without_the_files_has_no_structures() {
    assert!(Builder::on(None, Uuid::nil(), SEED, None).is_none());
}
