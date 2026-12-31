use super::*;
use crate::runtime::Generator;
use std::collections::BTreeMap;
use zerqon_blocks::StateId;
use zerqon_world::{
    EndLand, EndWorld, LandGenerator, NetherGenerator, NormalGenerator, NormalVersion, Overworld,
};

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
    Generator::Normal(Overworld::Simple(land), builder(shelf))
}

/// The land of new worlds.
fn wide(shelf: &Arc<Shelf>) -> Generator {
    let palette = shelf.data.land.clone().unwrap();
    let land = LandGenerator::new(SEED, palette);
    Generator::Normal(Overworld::Land(land), builder(shelf))
}

fn nether(shelf: &Arc<Shelf>) -> Generator {
    let palette = shelf.data.nether.unwrap();
    Generator::Nether(NetherGenerator::new(SEED, palette), builder(shelf))
}

fn end(shelf: &Arc<Shelf>) -> Generator {
    let land = EndLand::new(SEED, shelf.data.end.unwrap());
    Generator::End(EndWorld::Land(Arc::new(land)), builder(shelf))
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
        let (chunk, arrivals) = land.generate(x, z, &shelf.data);
        born += arrivals.mobs.len();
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
    // The kinds, whether they have containers and whether somebody lives there.
    let kinds = [
        ("abandoned_camp_forest", true, false),
        ("desert_pyramid", true, false),
        ("igloo", true, true),
        ("mineshaft", false, false),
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
        ("stronghold", true, false),
        ("fortress", true, false),
        ("nether_fossil", false, false),
        ("ruined_portal_nether", true, false),
    ];
    let (upper, lower) = (overworld(&shelf), nether(&shelf));
    for kind in kinds {
        let land = if kind.0.contains("nether") || kind.0 == "fortress" {
            &lower
        } else {
            &upper
        };
        inspect(land, &shelf, (kind.0, kind.1, Some(kind.2)));
    }
}

#[test]
#[ignore = "requires prepared official Minecraft 26.3 data"]
fn new_worlds_have_villages_and_camps() {
    let camps = |name: &str| name.starts_with("village") || name.starts_with("abandoned");
    assert!(inspect_new_land(camps) > 20);
}

#[test]
#[ignore = "requires prepared official Minecraft 26.3 data"]
fn new_worlds_have_ruins() {
    let ruins = |name: &str| name.contains("ruin") || name.starts_with("shipwreck");
    assert!(inspect_new_land(ruins) > 8);
}

#[test]
#[ignore = "requires prepared official Minecraft 26.3 data"]
fn new_worlds_have_all_other_buildings() {
    let others = |name: &str| {
        let seen = ["village", "abandoned", "shipwreck"];
        !name.contains("ruin") && !seen.iter().any(|start| name.starts_with(start))
    };
    assert!(inspect_new_land(others) > 7);
}

/// Every chosen kind that the land of new worlds has a biome for.
fn inspect_new_land(chosen: impl Fn(&str) -> bool) -> usize {
    let shelf = shelf();
    let land = wide(&shelf);
    let library = shelf.library().unwrap();
    let elsewhere = ["bastion_remnant", "fortress", "nether_fossil", "end_city"];
    let mut kinds = 0;
    for name in library.names().filter(|name| library.known(name)) {
        if !chosen(name) || name.contains("nether") || elsewhere.contains(&name) {
            continue;
        }
        kinds += 1;
        if name == "buried_treasure" {
            // It lies below its box, see `treasures_lie_below_the_ground`.
            assert!(nearest(&land, &shelf, name).is_some());
            continue;
        }
        let village = name.starts_with("village");
        let lived_in = village || ["pillager_outpost", "swamp_hut"].contains(&name);
        // Not every igloo has a cellar, nor every ruin drowned ones.
        let maybe = name == "igloo" || name.starts_with("ocean_ruin");
        let stores = !village && !name.starts_with("mineshaft") && name != "swamp_hut";
        inspect(&land, &shelf, (name, stores, (!maybe).then_some(lived_in)));
    }
    kinds
}

/// Builds the nearest one of a kind and looks at everything in it.
fn inspect(
    land: &Generator,
    shelf: &Arc<Shelf>,
    (name, stores, lived_in): (&str, bool, Option<bool>),
) {
    let library = shelf.library().unwrap();
    let site = nearest(land, shelf, name).unwrap_or_else(|| panic!("no {name}"));
    let (chunks, born) = built(land, shelf, &site);
    // Errors would only be reported while a real world grows.
    let copies = chunks.values().cloned();
    let mut canvas = land.builder().unwrap().canvas(copies).unwrap();
    canvas
        .raise(&site)
        .unwrap_or_else(|error| panic!("{name}: {error}"));
    let changes = canvas.touched.len();
    assert!(
        lived_in.is_none_or(|lived_in| lived_in == (born > 0)),
        "{name}: {born}"
    );
    let mut records = 0;
    let boxes = site.pieces.iter().map(|piece| {
        // The cellars of temples lie below their boxes.
        let mut bounds = piece.bounds;
        bounds.min[1] -= if stores { 4 } else { 0 };
        bounds
    });
    for at in boxes.flat_map(|bounds| cells(&bounds)) {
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
    assert!(changes > 0, "{name}");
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
        // There is no stone below a flat world, on which a treasure lies.
        assert!(
            canvas.touched.len() > 5 || name == "buried_treasure",
            "{name}"
        );
        kinds += 1;
    }
    assert!(kinds > 30, "{kinds}");
}

#[test]
#[ignore = "requires prepared official Minecraft 26.3 data"]
fn chunks_do_not_depend_on_the_order_in_which_they_come() {
    let shelf = shelf();
    let (one, two) = (overworld(&shelf), overworld(&shelf));
    for name in [
        "village_desert",
        "trial_chambers",
        "stronghold",
        "mineshaft",
    ] {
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
fn dungeons_have_a_spawner_and_chests() {
    let shelf = shelf();
    let land = wide(&shelf);
    let Generator::Normal(generator, _) = &land else {
        unreachable!()
    };
    let taken = |chunks: &[[i32; 2]], room: &Dungeon| {
        let sites = land.builder().unwrap();
        let near = |at: &[i32; 2]| sites.near(at[0], at[1], &land.land(&shelf.data));
        let mut sites = chunks.iter().flat_map(near);
        sites.any(|site| site.takes(room.min, room.max))
    };
    let mut seen = std::collections::HashSet::new();
    let (mut rooms, mut chests) = (0, 0);
    for index in 0..900 {
        let at = [index % 30 - 15, index / 30 - 15];
        for room in generator.dungeons(at[0], at[1]) {
            let bounds = Bounds {
                min: room.min,
                max: room.max,
            };
            let [x, z] =
                [0, 2].map(|axis| room.min[axis].div_euclid(16)..=room.max[axis].div_euclid(16));
            let touched: Vec<_> = x.flat_map(|x| z.clone().map(move |z| [x, z])).collect();
            // Other buildings come first.
            if !seen.insert(room.min) || taken(&touched, &room) {
                continue;
            }
            let chunks: BTreeMap<_, _> = touched
                .into_iter()
                .map(|[x, z]| ((x, z), land.generate(x, z, &shelf.data).0))
                .collect();
            let mut spawners = 0;
            for at in cells(&bounds) {
                let state = shelf.blocks.state(block(&chunks, at).unwrap()).unwrap();
                let chunk = &chunks[&(at[0].div_euclid(16), at[2].div_euclid(16))];
                let [x, z] = [at[0], at[2]].map(|axis| axis.rem_euclid(16) as u8);
                match state.key() {
                    "minecraft:spawner" => {
                        assert!(chunk.block_entity(x, at[1], z).is_some());
                        spawners += 1;
                    }
                    "minecraft:chest" => {
                        assert!(chunk.block_entity(x, at[1], z).is_some());
                        chests += 1;
                    }
                    _ => {}
                }
            }
            assert_eq!(spawners, 1, "{room:?}");
            rooms += 1;
        }
    }
    assert!(rooms > 5, "{rooms} rooms");
    assert!(chests > rooms, "{chests} chests in {rooms} rooms");
}

/// Every block of a structure with its name and what it remembers.
fn blocks_of(shelf: &Shelf, land: &Generator, site: &Site) -> BTreeMap<Point, (String, bool)> {
    let (chunks, _) = built(land, shelf, site);
    let mut found = BTreeMap::new();
    for at in site.pieces.iter().flat_map(|piece| cells(&piece.bounds)) {
        let state = block(&chunks, at).unwrap();
        let state = shelf.blocks.state(state).unwrap();
        let chunk = &chunks[&(at[0].div_euclid(16), at[2].div_euclid(16))];
        let [x, z] = [at[0], at[2]].map(|axis| axis.rem_euclid(16) as u8);
        let record = chunk.block_entity(x, at[1], z).is_some();
        let mut name = state.key().trim_start_matches("minecraft:").to_owned();
        for (key, value) in state.properties() {
            name.push_str(&format!(" {key}={value}"));
        }
        found.insert(at, (name, record));
    }
    found
}

#[test]
#[ignore = "requires prepared official Minecraft 26.3 data"]
fn a_stronghold_has_a_portal_that_eyes_can_open() {
    let shelf = shelf();
    let land = overworld(&shelf);
    let site = nearest(&land, &shelf, "stronghold").unwrap();
    let blocks = blocks_of(&shelf, &land, &site);
    let frames: Vec<_> = blocks
        .iter()
        .filter(|(_, (name, _))| name.starts_with("end_portal_frame"))
        .collect();
    assert_eq!(frames.len(), 12);
    let middle: Point =
        std::array::from_fn(|axis| frames.iter().map(|(at, _)| at[axis]).sum::<i32>() / 12);
    for (at, (name, _)) in frames {
        // Every frame looks into the ring.
        let look = if at[0] < middle[0] - 1 {
            "east"
        } else if at[0] > middle[0] + 1 {
            "west"
        } else if at[2] < middle[2] {
            "south"
        } else {
            "north"
        };
        assert!(
            name.contains(&format!("facing={look}")),
            "{name} at {at:?}, {middle:?}"
        );
    }
    let nests = blocks.values().filter(|(name, _)| name == "spawner");
    assert!(nests.clone().count() == 1 && nests.clone().all(|(_, record)| *record));
    // Rock closes around it, and the rooms are not full of it.
    let air = blocks
        .values()
        .filter(|(name, _)| name == "cave_air")
        .count();
    let mut counts = BTreeMap::new();
    for (name, _) in blocks.values() {
        *counts.entry(name.split(' ').next().unwrap()).or_insert(0) += 1;
    }
    assert!(
        air * 3 > blocks.len(),
        "{air} of {}: {counts:?}",
        blocks.len()
    );
}

/// Walks through all rooms and names those that it cannot reach.
fn unreached(shelf: &Shelf, land: &Generator, name: &str, seed: u64) -> Vec<String> {
    let builder = land.builder().unwrap();
    let view = land.land(&shelf.data);
    let site = builder.plan(name, [200, 64, 200], seed, &view);
    let site = site.unwrap().unwrap();
    let bare = site
        .chunks()
        .map(|(x, z)| land.generate(x, z, &shelf.data).0);
    let mut canvas = builder.canvas(bare).unwrap();
    canvas.raise(&site).unwrap();
    let ways = [
        "air", "_door", "torch", "ladder", "button", "_slab", "_stairs", "cobweb",
    ];
    let open = |at: Point| {
        let key = canvas.key(at).unwrap_or("minecraft:stone");
        ways.iter().any(|end| key.ends_with(end))
            && site.pieces.iter().any(|piece| piece.bounds.contains(at))
    };
    let named = |piece: &jigsaw::Piece| format!("{:?}", piece.element);
    // As in the official game, a crossing may open another door than the one
    // behind which its corridor begins.
    let crossings = site.pieces.iter();
    let crossings = crossings.filter(|piece| named(piece).contains("stronghold/crossing"));
    let crossings: Vec<_> = crossings
        .map(|piece| Bounds {
            min: piece.bounds.min.map(|axis| axis - 1),
            max: piece.bounds.max.map(|axis| axis + 1),
        })
        .collect();
    let entrances = site.pieces.iter().enumerate().filter(|(index, piece)| {
        let mut crossings = crossings.iter();
        *index == 0 || crossings.any(|crossing| crossing.touches(&piece.bounds))
    });
    let mut next: Vec<_> = entrances
        .flat_map(|(_, piece)| cells(&piece.bounds))
        .filter(|at| open(*at))
        .collect();
    let mut seen: std::collections::BTreeSet<_> = next.iter().copied().collect();
    while let Some(at) = next.pop() {
        for side in zerqon_blocks::Direction::ALL {
            let beside = shafts::beside(at, side);
            if open(beside) && seen.insert(beside) {
                next.push(beside);
            }
        }
    }
    let left = site.pieces.iter().filter(|piece| {
        let mut inside = cells(&piece.bounds);
        !inside.any(|at| seen.contains(&at))
    });
    left.map(named).collect()
}

#[test]
#[ignore = "requires prepared official Minecraft 26.3 data"]
fn all_rooms_of_a_stronghold_are_joined() {
    let shelf = shelf();
    let land = overworld(&shelf);
    for seed in 0..3 {
        let left = unreached(&shelf, &land, "stronghold", seed);
        assert!(left.is_empty(), "{seed}: {left:?}");
    }
}

#[test]
#[ignore = "requires prepared official Minecraft 26.3 data"]
fn all_rooms_of_a_fortress_are_joined() {
    let shelf = shelf();
    let land = nether(&shelf);
    for seed in 0..3 {
        // A broken bridge may begin behind a wall.
        let mut left = unreached(&shelf, &land, "fortress", seed);
        left.retain(|name| !name.contains(halls::BROKEN_END));
        assert!(left.is_empty(), "{seed}: {left:?}");
    }
}

#[test]
#[ignore = "requires prepared official Minecraft 26.3 data"]
fn rails_follow_their_corridor() {
    let shelf = shelf();
    let land = overworld(&shelf);
    let builder = land.builder().unwrap();
    let (mut rails, mut planks, mut carts) = (0, 0, 0);
    for seed in 0..4 {
        let view = land.land(&shelf.data);
        let site = builder
            .plan("mineshaft", [0, 40, 0], seed, &view)
            .unwrap()
            .unwrap();
        let bare = site
            .chunks()
            .map(|(x, z)| land.generate(x, z, &shelf.data).0);
        let mut canvas = builder.canvas(bare).unwrap();
        canvas.raise(&site).unwrap();
        for wagon in &canvas.born.carts {
            let cart = wagon.build(&shelf.items).unwrap();
            assert!(cart.slots.iter().flatten().count() > 1);
            assert_eq!(canvas.key(wagon.at), Some("minecraft:rail"));
            carts += 1;
        }
        let stands = |at| canvas.born.carts.iter().any(|wagon| wagon.at == at);
        for piece in &site.pieces {
            let [x, _, z] = [0, 1, 2].map(|axis| piece.bounds.max[axis] - piece.bounds.min[axis]);
            for at in cells(&piece.bounds) {
                let state = canvas
                    .block(at)
                    .and_then(|id| shelf.blocks.state(id).ok())
                    .unwrap();
                if state.key() == "minecraft:rail" && !stands(at) {
                    let shape = if x > z { "east_west" } else { "north_south" };
                    assert_eq!(state.property("shape"), Some(shape));
                    rails += 1;
                }
                planks += usize::from(state.key() == "minecraft:oak_planks");
            }
        }
    }
    assert!(rails > 20 && planks > 50, "{rails} {planks}");
    assert!(carts > 0);
}

#[test]
#[ignore = "requires prepared official Minecraft 26.3 data"]
fn treasures_lie_below_the_ground() {
    let shelf = shelf();
    let land = overworld(&shelf);
    let builder = land.builder().unwrap();
    let view = land.land(&shelf.data);
    for chunk in [[0, 0], [5, -3], [-8, 12], [30, 7]] {
        let at = [chunk[0] * 16, 64, chunk[1] * 16];
        let site = builder
            .plan("buried_treasure", at, 1, &view)
            .unwrap()
            .unwrap();
        let bare = land.generate(chunk[0], chunk[1], &shelf.data).0;
        let mut canvas = builder.canvas([bare]).unwrap();
        canvas.raise(&site).unwrap();
        let is_chest = |at: &&Point| canvas.key(**at) == Some("minecraft:chest");
        let chests: Vec<_> = canvas.touched.iter().filter(is_chest).collect();
        assert_eq!(chests.len(), 1, "{chunk:?}");
        let [x, y, z] = *chests[0];
        assert_eq!([x, z], [at[0] + 9, at[2] + 9]);
        // Nobody sees it from any side.
        for side in zerqon_blocks::Direction::ALL {
            let key = canvas.key(shafts::beside([x, y, z], side)).unwrap();
            assert!(!key.ends_with("air") && key != "minecraft:water", "{key}");
        }
    }
}

#[test]
#[ignore = "requires prepared official Minecraft 26.3 data"]
fn strongholds_stand_in_rings() {
    let shelf = shelf();
    let library = shelf.library().unwrap();
    let set = library
        .sets
        .iter()
        .find(|set| set.name == "strongholds")
        .unwrap();
    let spots = set.placement.rings.as_ref().unwrap().spots(SEED);
    assert_eq!(spots.len(), 128);
    for spot in &spots[..3] {
        let far = f64::from(spot.chunk[0]).hypot(f64::from(spot.chunk[1]));
        assert!((87.0..=169.0).contains(&far), "{far}");
    }
    // java.util.Random with this seed gives the same first three places.
    let angles: Vec<_> = spots[..3]
        .iter()
        .map(|spot| f64::from(spot.chunk[1]).atan2(f64::from(spot.chunk[0])))
        .collect();
    let apart = (angles[1] - angles[0]).rem_euclid(std::f64::consts::TAU);
    assert!(
        (apart - std::f64::consts::TAU / 3.0).abs() < 0.05,
        "{apart}"
    );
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

/// The nearest city with a ship behind some rings of cells.
fn ship(land: &Generator, shelf: &Shelf) -> Arc<Site> {
    let builder = land.builder().unwrap();
    let mut sets = shelf.library().unwrap().sets.iter();
    let set = sets.position(|set| set.name.contains("end_cities"));
    let set = set.unwrap();
    let terrain = land.land(&shelf.data);
    let cells = (3..9).flat_map(|ring| (-ring..=ring).map(move |z| [ring, z]));
    cells
        .filter_map(|cell| builder.site(set, cell, &terrain))
        .find(|site| {
            let mut pieces = site.pieces.iter();
            pieces.any(|piece| format!("{:?}", piece.element).contains("end_city/ship"))
        })
        .expect("no city has a ship")
}

#[test]
#[ignore = "requires prepared official Minecraft 26.3 data"]
fn a_city_of_the_end_matches_the_official_one() {
    // Everything expected here comes from an official world with this seed.
    let shelf = shelf();
    let land = end(&shelf);
    let small = land
        .builder()
        .unwrap()
        .near(62, 24, &land.land(&shelf.data));
    assert_eq!(small.first().map(|site| site.pieces.len()), Some(11));

    let site = ship(&land, &shelf);
    assert_eq!((site.chunk, site.pieces.len()), ([127, -17], 99));
    let (mut chunks, mut guards, mut frames) = (BTreeMap::new(), Vec::new(), Vec::new());
    for (x, z) in site.chunks() {
        let (chunk, born) = land.generate(x, z, &shelf.data);
        chunks.insert((x, z), chunk);
        guards.extend(born.mobs);
        frames.extend(born.frames);
    }
    assert_eq!(guards.len(), 35);
    assert_eq!(frames.len(), 1);
    assert_eq!(frames[0].item, "minecraft:elytra");
    assert_eq!(frames[0].at, [2037, 138, -320]);

    let key = |at| shelf.blocks.state(block(&chunks, at).unwrap()).unwrap();
    for (at, expected) in [
        ([2037, 141, -327], "minecraft:dragon_wall_head"),
        ([2037, 140, -302], "minecraft:brewing_stand"),
        ([2035, 103, -216], "minecraft:ender_chest"),
        ([2033, 90, -266], "minecraft:magenta_wall_banner"),
        ([2007, 111, -261], "minecraft:purpur_pillar"),
    ] {
        assert_eq!(key(at).key(), expected, "{at:?}");
    }
    for [x, y, z] in [
        [2010_i32, 127, -259],
        [2008, 127, -257],
        [2036, 137, -320],
        [2038, 137, -320],
        [2036, 103, -216],
        [2075, 127, -220],
    ] {
        let chunk = &chunks[&(x.div_euclid(16), z.div_euclid(16))];
        let [dx, dz] = [x, z].map(|axis| axis.rem_euclid(16) as u8);
        assert_eq!(key([x, y, z]).key(), "minecraft:chest");
        assert!(chunk.block_entity(dx, y, dz).is_some(), "{x} {y} {z}");
    }
}

#[test]
#[ignore = "requires prepared official Minecraft 26.3 data"]
fn an_old_end_keeps_its_islands_and_a_new_one_its_seed() {
    use crate::world_generation::end;
    let palette = shelf().data.end.unwrap();
    let root = tempfile::tempdir().unwrap();
    let store = zerqon_world::WorldStore::open(root.path().join("new")).unwrap();
    let shown = |end: EndWorld| match end {
        EndWorld::Simple(_) => String::from("simple"),
        EndWorld::Land(land) => format!("{land:?}"),
    };
    assert_eq!(shown(end(&store, 7, palette).unwrap()), "EndLand(7)");
    assert_eq!(shown(end(&store, 8, palette).unwrap()), "EndLand(7)");
    let path = store.root().join("end-generator.json");
    let binding = std::fs::read_to_string(&path).unwrap();
    let newer = binding.replace("\"version\":2", "\"version\":3");
    assert_ne!(newer, binding);
    std::fs::write(&path, newer).unwrap();
    assert!(end(&store, 7, palette).is_err());

    let store = zerqon_world::WorldStore::open(root.path().join("old")).unwrap();
    store
        .save(&EndLand::new(7, palette).generate(0, 0))
        .unwrap();
    assert_eq!(shown(end(&store, 7, palette).unwrap()), "simple");
    assert!(!store.root().join("end-generator.json").exists());
}
