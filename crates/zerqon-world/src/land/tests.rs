use super::*;
use crate::NORMAL_SEA_LEVEL;
use std::collections::{BTreeMap, HashMap};
use zerqon_blocks::{Catalog, StateId};

fn palette(catalog: &Catalog) -> Arc<LandPalette> {
    let block = |key: &str, properties: &[(&str, &str)]| {
        let properties = properties
            .iter()
            .map(|(name, value)| ((*name).to_owned(), (*value).to_owned()))
            .collect::<BTreeMap<_, _>>();
        catalog
            .resolve(key, &properties)
            .map(|state| state.0)
            .map_err(|error| format!("{key} {properties:?}: {error}"))
    };
    let mut next = 0;
    let biome = |_: &str| {
        next += 1;
        Ok(next)
    };
    Arc::new(LandPalette::resolve(block, biome).unwrap())
}

fn land(seed: u64) -> (Catalog, LandGenerator) {
    let catalog = Catalog::embedded().unwrap();
    let palette = palette(&catalog);
    (catalog, LandGenerator::new(seed, palette))
}

/// Where each biome lies closest to the middle of the world.
fn places(land: &LandGenerator, step: usize, reach: i64) -> HashMap<LandBiome, ([i64; 2], usize)> {
    let mut found: HashMap<LandBiome, ([i64; 2], usize)> = HashMap::new();
    for x in (-reach..reach).step_by(step) {
        for z in (-reach..reach).step_by(step) {
            let entry = found.entry(land.biome(x, z)).or_insert(([x, z], 0));
            entry.1 += 1;
            if x * x + z * z < entry.0[0].pow(2) + entry.0[1].pow(2) {
                entry.0 = [x, z];
            }
        }
    }
    found
}

#[test]
fn every_biome_of_the_surface_exists() {
    let (_, land) = land(42);
    let found = places(&land, 64, 12_000);
    let all: usize = found.values().map(|(_, count)| count).sum();
    let mut shares: Vec<_> = LandBiome::ALL
        .iter()
        .filter(|biome| !biome.cave())
        .map(|biome| {
            let count = found.get(biome).map_or(0, |(_, count)| *count);
            (count as f64 * 100.0 / all as f64, biome.name())
        })
        .collect();
    shares.sort_by(|a, b| b.0.total_cmp(&a.0));
    for (share, name) in &shares {
        println!("{share:6.2} {name}");
    }
    let seas = LandBiome::ALL.iter().filter(|biome| biome.ocean());
    let seas: usize = seas
        .filter_map(|biome| found.get(biome))
        .map(|(_, count)| count)
        .sum();
    let sea = seas as f64 / all as f64;
    assert!((0.15..0.5).contains(&sea), "{sea} of the world is sea");
    for (share, name) in shares {
        assert!(share > 0.0, "{name} is missing");
        assert!(share < 15.0, "{name} covers {share}%");
    }
}

/// Where each biome of the caves lies closest to the middle of the world.
fn caves(land: &LandGenerator, step: usize, reach: i64) -> HashMap<LandBiome, ([i64; 2], usize)> {
    let mut found: HashMap<LandBiome, ([i64; 2], usize)> = HashMap::new();
    for x in (-reach..reach).step_by(step) {
        for z in (-reach..reach).step_by(step) {
            let strata = land.strata(x, z);
            for y in (-52..60).step_by(16) {
                let Some(biome) = strata.cave(y) else {
                    continue;
                };
                let entry = found.entry(biome).or_insert(([x, z], 0));
                entry.1 += 1;
                if x * x + z * z < entry.0[0].pow(2) + entry.0[1].pow(2) {
                    entry.0 = [x, z];
                }
            }
        }
    }
    found
}

#[test]
fn caves_have_their_own_biomes_below_the_ground() {
    let (_, land) = land(42);
    let found = caves(&land, 64, 8000);
    let all = (8000 * 2 / 64_usize).pow(2) * 7;
    for biome in LandBiome::ALL.iter().filter(|biome| biome.cave()) {
        let (at, count) = found.get(biome).unwrap_or(&([0; 2], 0));
        let share = *count as f64 * 100.0 / all as f64;
        println!("{share:6.2} {} {at:?}", biome.name());
        assert!((0.2..25.0).contains(&share), "{}: {share}%", biome.name());
        // Nobody finds them on the surface.
        let height = land.surface_height(at[0], at[1]);
        assert_eq!(land.strata(at[0], at[1]).cave(height), None);
    }
}

#[test]
fn dungeons_lie_in_the_rock_beside_caves() {
    let (_, land) = land(5);
    let (mut rooms, chunks) = (0, 24 * 24);
    for index in 0..chunks {
        let [x, z] = [index % 24 - 12, index / 24 - 12];
        for room in land.dungeons(x, z) {
            // Every chunk that it reaches into knows it.
            for x in room.min[0].div_euclid(16)..=room.max[0].div_euclid(16) {
                for z in room.min[2].div_euclid(16)..=room.max[2].div_euclid(16) {
                    assert!(land.dungeons(x, z).contains(&room));
                }
            }
            let own = [0, 2].map(|axis| (room.min[axis] + room.max[axis]) / 2);
            rooms += usize::from(own.map(|axis| axis.div_euclid(16)) == [x, z]);
        }
    }
    println!("{rooms} dungeons in {chunks} chunks");
    assert!((10..200).contains(&rooms), "{rooms} dungeons");
}

#[test]
fn chunks_fit_together_and_plants_stand_on_their_ground() {
    let (catalog, land) = land(1337);
    let mut fallen = BTreeMap::new();
    let mut seen = std::collections::BTreeSet::new();
    let mut chosen: Vec<_> = places(&land, 48, 5000).into_iter().collect();
    // Some more of the caves, as not every chunk has one.
    for (biome, (at, _)) in caves(&land, 48, 5000) {
        chosen.extend((0..12).map(|step| (biome, ([at[0], at[1] + step * 16], 0))));
    }
    for (biome, ([x, z], _)) in chosen {
        let [cx, cz] = [x, z].map(|at| at.div_euclid(16) as i32);
        let chunk = land.generate(cx, cz);
        assert_eq!(chunk.to_bytes(), land.generate(cx, cz).to_bytes());
        let chunks: HashMap<_, _> = (-1..=1)
            .flat_map(|dx| (-1..=1).map(move |dz| (dx, dz)))
            .map(|(dx, dz)| ((cx + dx, cz + dz), land.generate(cx + dx, cz + dz)))
            .collect();
        let get = |at: zerqon_blocks::Position| {
            let chunk = chunks.get(&(at.x.div_euclid(16), at.z.div_euclid(16)))?;
            let [x, z] = [at.x, at.z].map(|axis| axis.rem_euclid(16) as u8);
            chunk.get_block(x, at.y, z).map(StateId)
        };
        for index in 0..256 {
            let [x, z] = [cx * 16 + index % 16, cz * 16 + index / 16];
            for y in -63..230 {
                let at = zerqon_blocks::Position::new(x, y, z);
                let state = catalog.state(get(at).unwrap()).unwrap();
                seen.insert(state.key().trim_start_matches("minecraft:").to_owned());
                let stands = state.is_air() || catalog.stands(&get, at).unwrap();
                if !stands {
                    let name = (state.key().to_owned(), biome.name());
                    let entry = fallen.entry(name).or_insert((0, [x, y, z]));
                    entry.0 += 1;
                }
            }
        }
    }
    assert!(fallen.is_empty(), "{fallen:#?}");
    for wanted in [
        "amethyst_cluster",
        "azalea",
        "big_dripleaf",
        "cave_vines",
        "cinnabar",
        "dripstone_block",
        "glow_lichen",
        "moss_block",
        "pointed_dripstone",
        "sculk",
        "sculk_sensor",
        "sculk_vein",
        "small_dripleaf",
        "spore_blossom",
        "sulfur",
        "sulfur_spike",
    ] {
        assert!(seen.contains(wanted), "no {wanted} in {seen:?}");
    }
}

#[test]
fn height_and_surface_agree() {
    let (catalog, land) = land(7);
    let key = |chunk: &Chunk, at: [i64; 2], y: i32| {
        let [x, z] = at.map(|axis| axis.rem_euclid(16) as u8);
        let state = StateId(chunk.get_block(x, y, z).unwrap());
        catalog.state(state).unwrap().key().to_owned()
    };
    for cx in -6..6 {
        for cz in -6..6 {
            let (cx, cz) = (cx * 37, cz * 41);
            let chunk = land.generate(cx, cz);
            assert_eq!(key(&chunk, [0, 0], MIN_Y), "minecraft:bedrock");
            for index in (0..256).step_by(5) {
                let at = [
                    i64::from(cx) * 16 + index % 16,
                    i64::from(cz) * 16 + index / 16,
                ];
                let height = land.surface_height(at[0], at[1]);
                let biome = land.biome(at[0], at[1]);
                if biome.ocean() {
                    assert!(height < NORMAL_SEA_LEVEL);
                }
                if height < NORMAL_SEA_LEVEL - 1 {
                    let above = key(&chunk, at, NORMAL_SEA_LEVEL);
                    let wet = ["water", "ice", "snow_block", "seagrass", "kelp"];
                    let wood = above.contains("mangrove") || above.ends_with("_log");
                    assert!(
                        wood || wet.iter().any(|name| above.ends_with(name)),
                        "{above} on the sea of {}",
                        biome.name()
                    );
                } else if height >= NORMAL_SEA_LEVEL {
                    assert_ne!(key(&chunk, at, height), "minecraft:water");
                }
            }
        }
    }
}

#[test]
#[ignore = "measurement"]
fn speed_of_new_land() {
    use std::time::{Duration, Instant};
    let (_, land) = land(99);
    let mut spent = [Duration::ZERO; 8];
    let chunks = 400;
    for index in 0..chunks {
        let (x, z) = (index % 20 * 9, index / 20 * 11);
        let mut start = Instant::now();
        let mut lap = |part: usize| {
            spent[part] += start.elapsed();
            start = Instant::now();
        };
        let mut canvas = land.canvas(x, z, &Wild);
        lap(0);
        canvas.ground();
        lap(1);
        canvas.ores();
        lap(2);
        canvas.caves();
        lap(3);
        canvas.plants();
        lap(4);
        canvas.frost();
        lap(5);
        std::hint::black_box(canvas.finish(x, z));
        lap(6);
        std::hint::black_box(land.dungeons(x, z));
        lap(7);
    }
    let names = [
        "columns", "ground", "ores", "caves", "plants", "frost", "sections", "dungeons",
    ];
    for (name, spent) in names.iter().zip(spent) {
        println!("{name}: {:?}", spent / chunks as u32);
    }
}
