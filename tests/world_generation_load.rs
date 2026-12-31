//! Native generation/storage probe. Only explicit environment settings select
//! a large area. No existing server folder or installed world is opened.
#[allow(dead_code)]
#[path = "../src/entity_packets.rs"]
mod entity_packets;
#[allow(dead_code)]
#[path = "../src/game_data.rs"]
mod game_data;
#[allow(dead_code)]
#[path = "../src/game_mode.rs"]
mod game_mode;
#[path = "../src/world_generation.rs"]
mod world_generation;

use game_data::GameData;
use serde_json::json;
use std::{
    fs,
    path::Path,
    time::{Duration, Instant},
};
use zerqon_world::{
    Chunk, ChunkKey, ChunkWorkers, Dimension, LandGenerator, NetherGenerator, WorldStore,
};

type Result<T> = std::result::Result<T, Box<dyn std::error::Error + Send + Sync>>;
const SEED: u64 = 42;

fn open(root: &Path, dimension: Dimension) -> Result<WorldStore> {
    let overworld = root.join("world");
    assert_eq!(
        world_generation::prepare(&overworld, true, Some(SEED))?.seed,
        SEED
    );
    let base = WorldStore::open(&overworld)?;
    Ok(if dimension == Dimension::Overworld {
        base
    } else {
        base.open_dimension(
            dimension,
            root.join(format!("world{}", dimension.folder_suffix())),
        )?
    })
}

fn directory_bytes(directory: &Path) -> Result<u64> {
    let mut total = 0;
    for entry in fs::read_dir(directory)? {
        let path = entry?.path();
        let info = fs::symlink_metadata(&path)?;
        if info.is_dir() {
            total += directory_bytes(&path)?
        } else {
            assert!(info.is_file());
            total += info.len();
        }
    }
    Ok(total)
}

fn rate(count: usize, elapsed: Duration) -> f64 {
    count as f64 / elapsed.as_secs_f64()
}

fn run_area(root: &Path, data: &GameData, dimension: Dimension, side: i32) -> Result<()> {
    let land = data.land.clone().ok_or("missing land palette")?;
    let land = LandGenerator::new(SEED, land);
    let nether = NetherGenerator::new(SEED, data.nether.ok_or("missing nether palette")?);
    let store = open(root, dimension)?;
    let end = world_generation::end(&store, SEED, data.end.ok_or("missing end palette")?)?;
    let generate = move |key: ChunkKey| match dimension {
        Dimension::Overworld => land.generate(key.x, key.z),
        Dimension::Nether => nether.generate(key.x, key.z),
        Dimension::End => end.generate_beside(key.x, key.z, &|_, _| false),
    };
    let id = store.uuid()?;
    store.set_deferred_sync(true);
    let empty_bytes = directory_bytes(root)?;
    let workers = ChunkWorkers::new(4, 64)?;
    let mut expected = Vec::new();
    let mut generation = Duration::ZERO;
    let mut saving = Duration::ZERO;
    let mut payload = 0usize;
    let mut heap = 0usize;
    let mut chunks_with_blocks = 0;
    let keys: Vec<_> = (-side / 2..side / 2)
        .flat_map(|x| (-side / 2..side / 2).map(move |z| ChunkKey::new(x, z)))
        .collect();
    for batch in keys.chunks(32) {
        let start = Instant::now();
        let tickets = batch
            .iter()
            .map(|&key| {
                let generate = generate.clone();
                workers.try_submit(move || Ok(generate(key)))
            })
            .collect::<std::result::Result<Vec<_>, _>>()?;
        let chunks = tickets
            .into_iter()
            .map(|t| t.wait_timeout(Duration::from_secs(30)))
            .collect::<std::result::Result<Vec<Chunk>, _>>()?;
        generation += start.elapsed();
        for (c, &key) in chunks.iter().zip(batch) {
            assert_eq!((c.x, c.z), (key.x, key.z));
            let mut occupied = false;
            for section in c.sections() {
                if let Some(state) = section.uniform_state() {
                    assert!(data.is_valid_state(state));
                    occupied |= !data.is_air(state);
                } else {
                    for state in section.iter() {
                        assert!(data.is_valid_state(state));
                        occupied |= !data.is_air(state);
                    }
                }
            }
            chunks_with_blocks += usize::from(occupied);
            let bytes = c.to_bytes();
            payload += bytes.len();
            heap += c.heap_bytes();
            expected.push(bytes);
        }
        let start = Instant::now();
        for c in &chunks {
            store.save(c)?;
        }
        saving += start.elapsed();
        if directory_bytes(root)? > 768 * 1024 * 1024 {
            return Err("generation fixture exceeded disk budget".into());
        }
    }
    assert!(chunks_with_blocks > 0);
    workers.shutdown()?;
    let start = Instant::now();
    store.sync()?;
    drop(store);
    saving += start.elapsed();
    let disk_bytes = directory_bytes(root)?;
    let db_bytes = fs::metadata(root.join("world/chunks.redb"))?.len();
    let start = Instant::now();
    let store = open(root, dimension)?;
    let reopening = start.elapsed();
    assert_eq!(store.uuid()?, id);
    let mut reads = [Duration::ZERO; 2];
    for duration in &mut reads {
        for (key, bytes) in keys.iter().zip(&expected) {
            let start = Instant::now();
            let chunk = store.load(key.x, key.z)?.ok_or("missing persisted chunk")?;
            *duration += start.elapsed();
            if chunk.to_bytes() != *bytes {
                return Err(format!("chunk mismatch at {key:?}").into());
            }
        }
    }
    // Regenerate representative chunks after reopening to verify determinism.
    for index in [0, keys.len() / 2, keys.len() - 1] {
        assert_eq!(generate(keys[index]).to_bytes(), expected[index]);
    }
    assert!(store.load(side + 1, side + 1)?.is_none());
    let count = keys.len();
    println!(
        "generation_result {}",
        json!({
            "dimension":dimension.key(),"seed":SEED,"count":count,"workers":4,
            "generated_seconds":generation.as_secs_f64(),"generated_per_second":rate(count,generation),
            "save_seconds":saving.as_secs_f64(),"saved_per_second":rate(count,saving),
            "open_seconds":reopening.as_secs_f64(),
            "load_seconds":reads[0].as_secs_f64(),"loaded_per_second":rate(count,reads[0]),
            "reread_per_second":rate(count,reads[1]),
            "payload_bytes":payload,"chunk_heap_bytes_total":heap,
            "empty_bytes":empty_bytes,"database_bytes":db_bytes,"disk_bytes":disk_bytes,
            "nonempty":chunks_with_blocks,"verified_after_reopen":count,"verified_second_read":count
        })
    );
    Ok(())
}

#[test]
#[ignore = "prepared data required; defaults to a 2x2 smoke test, set ZERQON_GENERATION_SIDE=16 or 32 to benchmark"]
fn seeded_generation_and_restart() -> Result<()> {
    let side = match std::env::var("ZERQON_GENERATION_SIDE") {
        Ok(value) => value.parse::<i32>()?,
        Err(std::env::VarError::NotPresent) => 2,
        Err(e) => return Err(e.into()),
    };
    if !matches!(side, 2 | 16 | 32) {
        return Err("expected side 2, 16 or 32".into());
    }
    let dimension = match std::env::var("ZERQON_GENERATION_DIMENSION") {
        Ok(value) => Dimension::from_key(&value).ok_or("unknown dimension")?,
        Err(std::env::VarError::NotPresent) => Dimension::Overworld,
        Err(e) => return Err(e.into()),
    };
    let workspace = Path::new(env!("CARGO_MANIFEST_DIR"));
    let data = GameData::load(&workspace.join(".cache/vanilla/26.3"))?;
    let output = workspace.join("target/validation/generation-v8");
    fs::create_dir_all(&output)?;
    let directory = tempfile::Builder::new()
        .prefix("area-")
        .tempdir_in(output)?;
    run_area(directory.path(), &data, dimension, side)?;
    directory.close()?;
    Ok(())
}
