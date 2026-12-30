//! Offline-only spread-load fixture. ZERQON_SPREAD_DIR must name a NEW world
//! directory. Start copies with level-type=flat, level-seed=42 and the same
//! view distance as ZERQON_SPREAD_VIEW (1 by default).
#[path = "../src/mob_store.rs"]
mod mob_store;
#[allow(dead_code)]
#[path = "../src/player_store.rs"]
mod player_store;

use md5::{Digest, Md5};
use player_store::StoredInventory;
use serde::Serialize;
use serde_json::{Value, json};
use std::{
    collections::{BTreeMap, BTreeSet},
    fs,
    io::Write,
    path::{Path, PathBuf},
    sync::Arc,
    time::Instant,
};
use uuid::Uuid;
use zerqon_inventory::{ItemCatalog, PlayerInventory};
use zerqon_world::{Chunk, ChunkKey, ChunkWrite, FlatPalette, PlayerKey, PlayerWrite, WorldStore};

const GROUP: usize = 20;
const WIDTH: usize = 16;
const SEED: u64 = 42;

#[derive(Serialize)]
struct Identity {
    name: String,
    uuid: Uuid,
    xyz: [f64; 3],
}

fn center(group: usize) -> ChunkKey {
    ChunkKey::new(4 * (group % WIDTH) as i32, 4 * (group / WIDTH) as i32)
}

fn player(index: usize) -> Identity {
    let name = format!("ZLoad263_{index:02}");
    // Match Java UUID.nameUUIDFromBytes for offline names.
    let bytes = Md5::digest(format!("OfflinePlayer:{name}").as_bytes());
    let uuid = uuid::Builder::from_md5_bytes(bytes.into()).into_uuid();
    let chunk = center(index / GROUP);
    Identity {
        name,
        uuid,
        xyz: [
            f64::from(chunk.x * 16) + 8.5,
            64.0,
            f64::from(chunk.z * 16) + 8.5,
        ],
    }
}

fn keys(groups: usize, radius: i32) -> BTreeSet<ChunkKey> {
    let mut keys = BTreeSet::new();
    for group in 0..groups {
        let c = center(group);
        for x in c.x - radius..=c.x + radius {
            for z in c.z - radius..=c.z + radius {
                keys.insert(ChunkKey::new(x, z));
            }
        }
    }
    keys
}

#[test]
fn spread_offline_identity_and_columns_match_the_client() {
    let first = player(0);
    assert_eq!(first.name, "ZLoad263_00");
    assert_eq!(
        first.uuid.to_string(),
        "4cfd53c1-6309-36a9-82a6-8bc7b8e050b2"
    );
    assert_eq!(first.xyz, [8.5, 64.0, 8.5]);
    assert_eq!(player(19).xyz, first.xyz);
    assert_eq!(player(20).xyz, [72.5, 64.0, 8.5]);
    assert_eq!(player(320).xyz, [8.5, 64.0, 72.5]);
    let last = player(4999);
    assert_eq!(
        last.uuid.to_string(),
        "fa151904-0722-3276-bde7-4e353f98120e"
    );
    assert_eq!(last.xyz, [584.5, 64., 968.5]);
    assert_eq!(keys(250, 1).len(), 2250);
    assert_eq!(keys(250, 2).len(), 4129);
    assert_eq!(keys(2, 8).len(), 21 * 17);
    assert_eq!(keys(2, 9).len(), 23 * 19);
    // The last row has ten groups, leaving a 24 x 4 notch.
    assert_eq!(keys(250, 8).len(), 77 * 77 - 24 * 4);
    assert_eq!(keys(250, 9).len(), 79 * 79 - 24 * 4);
}

fn requested_view() -> Result<Option<i32>, Box<dyn std::error::Error>> {
    let view = match std::env::var("ZERQON_SPREAD_VIEW") {
        Ok(text) => text.parse()?,
        Err(std::env::VarError::NotPresent) => return Ok(None),
        Err(error) => return Err(error.into()),
    };
    if !(1..=32).contains(&view) {
        return Err("ZERQON_SPREAD_VIEW must be 1..32".into());
    }
    Ok(Some(view))
}

fn flat_template() -> Result<(Chunk, FlatPalette), Box<dyn std::error::Error>> {
    let blocks = zerqon_blocks::Catalog::embedded()?;
    let state = |key| blocks.resolve(key, &BTreeMap::new()).map(|id| id.0);
    let palette = FlatPalette {
        air: blocks.air().0,
        bedrock: state("minecraft:bedrock")?,
        stone: state("minecraft:stone")?,
        dirt: state("minecraft:dirt")?,
        grass: state("minecraft:grass_block")?,
    };
    Ok((Chunk::flat(0, 0, palette), palette))
}

fn generate(path: &Path, count: usize) -> Result<(), Box<dyn std::error::Error>> {
    if !(1..=5000).contains(&count) || path.file_name().is_none() {
        return Err("expected a new world path and 1..5000 players".into());
    }
    match fs::symlink_metadata(path) {
        Ok(_) => return Err("existing fixture path will not be replaced".into()),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
        Err(e) => return Err(e.into()),
    }
    let started = Instant::now();
    let data = Path::new(env!("CARGO_MANIFEST_DIR")).join(".cache/vanilla/26.3");
    let items = ItemCatalog::load(&data)?;
    let (template, palette) = flat_template()?;
    let flat = |key: ChunkKey| {
        let mut chunk = template.clone();
        chunk.x = key.x;
        chunk.z = key.z;
        chunk
    };
    let groups = count.div_ceil(GROUP);
    let view = requested_view()?.unwrap_or(1);
    let visible = keys(groups, view);
    // Each delivered chunk needs a 3x3 neighbourhood for lighting. Include
    // the outer ring too, so no terrain has to be synthesized at the edges.
    let coords: Vec<_> = keys(groups, view + 1).into_iter().collect();
    let players: Vec<_> = (0..count).map(player).collect();
    assert_eq!(
        players
            .iter()
            .map(|p| p.uuid)
            .collect::<BTreeSet<_>>()
            .len(),
        count
    );
    let stage = tempfile::Builder::new()
        .prefix("spread-")
        .tempdir_in(path.parent().ok_or("missing parent")?)?;
    let world = WorldStore::open(stage.path())?;
    let uuid = world.uuid()?;
    let inventory = PlayerInventory::new();
    world.set_deferred_sync(true);
    let mut commits = 0;
    for batch in coords.chunks(16) {
        let snapshot = world.snapshot_domain(batch, &[], &[])?;
        assert!(
            snapshot
                .chunks
                .iter()
                .all(|c| c.revision() == 0 && c.chunk().is_none())
        );
        let writes: Vec<_> = batch
            .iter()
            .map(|&key| ChunkWrite {
                key,
                replacement: Arc::new(flat(key)),
            })
            .collect();
        let receipt = world.commit_domain(Uuid::new_v4(), &snapshot, &writes, &[], &[])?;
        assert_eq!(receipt.chunks.len(), batch.len());
        commits += 1;
    }
    for batch in players.chunks(256) {
        let keys: Vec<_> = batch.iter().map(|p| PlayerKey::new(p.uuid)).collect();
        let snapshot = world.snapshot_domain(&[], &keys, &[])?;
        assert!(
            snapshot
                .players
                .iter()
                .all(|p| p.revision() == 0 && p.data().is_none())
        );
        let mut writes = Vec::with_capacity(batch.len());
        for p in batch {
            let stored = StoredInventory::capture(p.uuid, &inventory, &items)?;
            let record = json!({
                "schema":2, "world":uuid, "game_mode":"creative", "previous_game_mode":null,
                "inventory":stored, "table":vec![Value::Null;9], "experience":0,
                "location":{"xyz":p.xyz,"yaw":0.0,"pitch":0.0,"health":20.0,"dimension":"overworld"}
            });
            writes.push(PlayerWrite {
                key: PlayerKey::new(p.uuid),
                replacement: Arc::from(serde_json::to_vec(&record)?),
            });
        }
        let receipt = world.commit_domain(Uuid::new_v4(), &snapshot, &[], &writes, &[])?;
        assert_eq!(receipt.players.len(), batch.len());
        commits += 1;
    }
    world.sync()?;
    drop(world);
    let written = started.elapsed();
    let world = WorldStore::open(stage.path())?;
    assert_eq!(world.uuid()?, uuid);
    check_chunks(&world, &coords, template, palette)?;
    for batch in players.chunks(256) {
        let keys: Vec<_> = batch.iter().map(|p| PlayerKey::new(p.uuid)).collect();
        let snapshot = world.snapshot_domain(&[], &keys, &[])?;
        assert_eq!(snapshot.players.len(), batch.len());
        for (row, p) in snapshot.players.iter().zip(batch) {
            assert_eq!(row.key().uuid, p.uuid);
            assert!(row.revision() > 0);
            let mut record: Value =
                serde_json::from_slice(row.data().ok_or("missing persisted player")?)?;
            assert_eq!(record["schema"], 2);
            assert_eq!(record["world"], uuid.to_string());
            assert_eq!(record["game_mode"], "creative");
            assert_eq!(record["location"]["xyz"], json!(p.xyz));
            assert_eq!(record["location"]["dimension"], "overworld");
            let stored: StoredInventory = serde_json::from_value(record["inventory"].take())?;
            assert_eq!(stored.schema(), 2);
            assert_eq!(stored.restore(p.uuid, &items)?, inventory);
        }
    }
    drop(world);
    let manifest = json!({
        "verified":true,"seed":SEED,"level_type":"flat","view_distance":view,"world_uuid":uuid,
        "chunks_per_client":(2*view+1).pow(2),
        "players":count,"groups":groups,"group_size":GROUP,"view_chunks":visible.len(),
        "light_only_chunks":coords.len()-visible.len(),"stored_chunks":coords.len(),
        "commits":commits,"identities":players,"chunk_coords":coords,
        "write_ms":written.as_millis(),"verified_ms":started.elapsed().as_millis(),
    });
    let mut file = fs::File::create_new(stage.path().join("spread-manifest.json"))?;
    file.write_all(&serde_json::to_vec(&manifest)?)?;
    file.sync_all()?;
    drop(file);
    tempfile::TempPath::try_from_path(stage.path())?
        .persist_noclobber(path)
        .map_err(|e| e.error)?;
    eprintln!(
        "spread verified: {count} players, {groups} groups, {} visible / {} total chunks, {commits} commits; written {written:?}, verified {:?}",
        visible.len(),
        coords.len(),
        started.elapsed()
    );
    Ok(())
}

#[test]
fn spread_rejects_existing_directory_or_invalid_count() {
    let root = tempfile::tempdir().unwrap();
    let path = root.path().join("new");
    assert!(generate(&path, 0).is_err());
    assert!(generate(&path, 5001).is_err());
    assert!(!path.exists());
    fs::create_dir(&path).unwrap();
    fs::write(path.join("sentinel"), b"preserve").unwrap();
    assert!(generate(&path, 40).is_err());
    assert_eq!(fs::read(path.join("sentinel")).unwrap(), b"preserve");
    assert_eq!(fs::read_dir(path).unwrap().count(), 1);
}

#[test]
#[ignore = "requires prepared 26.3 data, creates a new isolated load-test world"]
fn generate_spread_world() -> Result<(), Box<dyn std::error::Error>> {
    let count = match std::env::var("ZERQON_SPREAD_PLAYERS") {
        Ok(text) => text.parse()?,
        Err(std::env::VarError::NotPresent) => 40,
        Err(e) => return Err(e.into()),
    };
    let temp = tempfile::tempdir()?;
    let destination = std::env::var_os("ZERQON_SPREAD_DIR")
        .map(PathBuf::from)
        .unwrap_or_else(|| temp.path().join("world"));
    generate(&std::path::absolute(destination)?, count)
}

fn check_chunks(
    world: &WorldStore,
    coords: &[ChunkKey],
    mut template: Chunk,
    palette: FlatPalette,
) -> Result<(), Box<dyn std::error::Error>> {
    for batch in coords.chunks(64) {
        let snapshot = world.snapshot_domain(batch, &[], &[])?;
        assert_eq!(snapshot.chunks.len(), batch.len());
        for (row, key) in snapshot.chunks.iter().zip(batch) {
            assert_eq!(row.key(), *key);
            assert!(row.revision() > 0);
            let restored = row.chunk().ok_or("missing persisted chunk")?;
            template.x = key.x;
            template.z = key.z;
            assert_eq!(restored.to_bytes(), template.to_bytes());
            assert_eq!(restored.get_block(8, 63, 8), Some(palette.grass));
            assert_eq!(restored.get_block(8, 64, 8), Some(palette.air));
        }
    }
    Ok(())
}

fn copy_stopped_world(source: &Path, destination: &Path) -> Result<(), Box<dyn std::error::Error>> {
    // Only the disposable copy can be opened by redb. Hold the same lock as
    // WorldStore for the entire snapshot so a concurrent server cannot race it.
    let mut lock = zerqon_world::ExclusiveFileLock::new(fs::File::open(source.join("world.lock"))?);
    lock.try_lock()
        .map_err(|e| format!("Cannot verify an open world: {e}"))?;
    for name in [
        "spread-manifest.json",
        "storage-format.json",
        "IMPORT_INCOMPLETE",
        "chunks.redb",
    ] {
        let file = source.join(name);
        if !fs::symlink_metadata(&file)?.is_file() {
            return Err("Expected regular spread fixture files".into());
        }
        fs::copy(file, destination.join(name))?;
    }
    let entities = source.join("entities.zqe");
    if entities.try_exists()? {
        let metadata = fs::symlink_metadata(&entities)?;
        if !metadata.is_file() || metadata.len() > 16 * 1024 * 1024 {
            return Err("invalid or oversized spread entity snapshot".into());
        }
        fs::copy(entities, destination.join("entities.zqe"))?;
    }
    lock.release()?;
    Ok(())
}

fn mobs_at_shutdown(world: &Path) -> Result<Value, mob_store::StoreError> {
    let Some(restored) = mob_store::load(&world.join("entities.zqe"), 10000)? else {
        return Ok(json!({"present":false}));
    };
    let mut by_kind = BTreeMap::<_, usize>::new();
    let mut alive = 0;
    let mut horizontal_velocity = 0;
    for mob in restored.entities() {
        *by_kind.entry(mob.kind.identifier()).or_default() += 1;
        if mob.alive() {
            alive += 1;
        }
        if mob.velocity[0].hypot(mob.velocity[2]) > EPS {
            horizontal_velocity += 1;
        }
    }
    let snapshot = restored.snapshot();
    Ok(json!({
        "present":true,"checksum_and_restore_verified":true,"tick":snapshot.tick,
        "count":restored.len(),"alive":alive,"by_kind":by_kind,
        "with_horizontal_velocity":horizontal_velocity,
        "navigation_records":snapshot.navigation.len(),"pending_loot":snapshot.pending_loot.len()
    }))
}

#[test]
fn spread_mobs_are_counted_after_restore_and_corruption_is_rejected() {
    use zerqon_entities::{EntityWorld, MobKind, WorldQuery};
    struct Floor;
    impl WorldQuery for Floor {
        fn block_solid(&self, _x: i32, y: i32, _z: i32) -> bool {
            y < 64
        }
        fn surface_y(&self, _x: i32, _z: i32) -> Option<i32> {
            Some(64)
        }
    }
    let dir = tempfile::tempdir().unwrap();
    assert_eq!(mobs_at_shutdown(dir.path()).unwrap()["present"], false);
    let path = dir.path().join("entities.zqe");
    let mut world = EntityWorld::new(SEED, 64).unwrap();
    for (index, kind) in [MobKind::Sheep, MobKind::Pig, MobKind::Sheep]
        .into_iter()
        .enumerate()
    {
        world
            .spawn(
                index as i32 + 1,
                Uuid::new_v4(),
                kind,
                [index as f64 * 3.0, 64., 0.],
                &Floor,
            )
            .unwrap();
    }
    for _ in 0..10 {
        world.tick(&Floor, &[]);
    }
    mob_store::save(&path, &world.snapshot()).unwrap();
    let details = mobs_at_shutdown(dir.path()).unwrap();
    assert_eq!(
        details["by_kind"],
        json!({"minecraft:sheep":2,"minecraft:pig":1})
    );
    assert_eq!(details["alive"], 3);
    assert_eq!(details["tick"], 10);
    let mut bytes = fs::read(&path).unwrap();
    *bytes.last_mut().unwrap() ^= 1;
    fs::write(&path, bytes).unwrap();
    let failure = mobs_at_shutdown(dir.path()).unwrap_err();
    assert!(!failure.was_committed());
    assert!(failure.to_string().contains("checksum"));
}

const EPS: f64 = 1e-6;
fn measure_ray(index: usize, start: [f64; 3], end: [f64; 3]) -> (f64, bool) {
    let x = end[0] - start[0];
    let z = end[2] - start[2];
    let (sin, cos) = (std::f64::consts::TAU * (index % GROUP) as f64 / GROUP as f64).sin_cos();
    let radius = x.hypot(z);
    // Projection must point forward. The cross product detects an adjacent
    // direction even when the final radius happens to be exactly right.
    (
        radius,
        (x * sin - z * cos).abs() <= EPS
            && x * cos + z * sin >= -EPS
            && (end[1] - start[1]).abs() <= EPS,
    )
}

#[test]
fn spread_ray_distinguishes_opposite_adjacent_and_vertical_displacements() {
    let origin = [8.5, 64., 8.5];
    assert_eq!(measure_ray(0, origin, [13.5, 64., 8.5]), (5., true));
    assert_eq!(measure_ray(5, origin, [8.5, 64., 11.]), (2.5, true));
    for index in [1, 10, 19] {
        assert!(!measure_ray(index, origin, [13.5, 64., 8.5]).1);
    }
    assert!(!measure_ray(0, origin, [13.5, 65., 8.5]).1);
}

#[test]
#[ignore = "reads an isolated copy of a stopped spread run, or checks an unplayed fixture in CI"]
fn verify_spread_world() -> Result<(), Box<dyn std::error::Error>> {
    let source = tempfile::tempdir()?;
    let staging = tempfile::tempdir()?;
    let requested = std::env::var_os("ZERQON_SPREAD_VERIFY").map(PathBuf::from);
    let (path, seconds, hz, count, workload) = if let Some(root) = &requested {
        let run: Value = serde_json::from_slice(&fs::read(root.join("load.json"))?)?;
        assert_eq!(run["scenario"], "spread");
        let duration = run["requested_workload_seconds"]
            .as_f64()
            .ok_or("missing duration")?;
        let hz = run["movement_hz"].as_f64().ok_or("missing frequency")?;
        let count = run["requested_clients"]
            .as_u64()
            .ok_or("missing requested players")? as usize;
        assert!(
            (1.0..=600.0).contains(&duration)
                && (1.0..=20.0).contains(&hz)
                && (1..=5000).contains(&count)
        );
        (root.join("worlds/world"), duration, hz, count, Some(run))
    } else {
        let path = source.path().join("unplayed");
        generate(&path, 40)?;
        (path, 0.0, 1.0, 40, None)
    };
    copy_stopped_world(&path, staging.path())?;
    let manifest: Value =
        serde_json::from_slice(&fs::read(staging.path().join("spread-manifest.json"))?)?;
    assert_eq!(manifest["verified"], true);
    assert_eq!(manifest["players"], count);
    assert_eq!(manifest["seed"], SEED);
    assert_eq!(manifest["level_type"], "flat");
    let world = WorldStore::open(staging.path())?;
    let world_id = world.uuid()?.to_string();
    assert_eq!(manifest["world_uuid"], world_id);
    let groups = count.div_ceil(GROUP);
    let view: i32 = serde_json::from_value(manifest["view_distance"].clone())?;
    assert!((1..=32).contains(&view));
    if let Some(expected) = requested_view()? {
        assert_eq!(view, expected);
    }
    let visible = keys(groups, view).len();
    let per_client = (view * 2 + 1).pow(2) as usize;
    let mobs = mobs_at_shutdown(staging.path())?;
    let mut cache = None;
    let mut matching_clients = 0usize;
    let mut terrain_verified = true;
    let mut require_mobs = false;
    if let Some(run) = &workload {
        let measurements = &run["spread"];
        cache = measurements["cache_before_movement"].as_u64();
        let clients = run["clients"].as_array().ok_or("missing client reports")?;
        matching_clients = clients
            .iter()
            .filter(|client| client["terrain_ready"] == true && client["chunks"] == per_client)
            .count();
        terrain_verified = cache.is_some_and(|n| n >= visible as u64)
            && measurements["required_cached_chunks"] == visible
            && measurements["loaded_clients"] == count
            && measurements["unexpected_chunk_packets"] == 0
            && measurements.get("view_distance").is_none_or(|v| v == view)
            && measurements
                .get("chunks_per_client")
                .is_none_or(|v| v == per_client)
            && clients.len() == count
            && matching_clients == count;
        require_mobs = measurements["require_mobs"] == true;
    }
    let coords: Vec<_> = keys(groups, view + 1).into_iter().collect();
    assert_eq!(manifest["view_chunks"], visible);
    assert_eq!(manifest["stored_chunks"], coords.len());
    assert_eq!(manifest["light_only_chunks"], coords.len() - visible);
    assert_eq!(manifest["chunk_coords"], json!(coords));
    let (template, palette) = flat_template()?;
    check_chunks(&world, &coords, template, palette)?;
    let data = Path::new(env!("CARGO_MANIFEST_DIR")).join(".cache/vanilla/26.3");
    let items = ItemCatalog::load(&data)?;
    let players: Vec<_> = (0..count).map(player).collect();
    assert_eq!(manifest["identities"], json!(players));
    let expected = 2.5 * (1.0 - (std::f64::consts::TAU * seconds / 8.0).cos());
    // The last transmission occurs before the requested end. Bound its
    // expected displacement by max speed times one packet period + loop delay.
    let window = 2.5 * std::f64::consts::TAU / 8.0 * (1.0 / hz + 0.02);
    let mut radii = Vec::with_capacity(count);
    let mut directions = [0usize; GROUP];
    let mut moved = 0usize;
    let mut wrong_ray = 0usize;
    let mut outside = 0usize;
    let mut near_end = 0usize;
    let mut remaining = 0usize;
    let mut drops = 0usize;
    let mut after = None;
    loop {
        let page = world.scan_drops(after, 32)?;
        let Some(last) = page.last() else {
            break;
        };
        after = Some(last.key());
        drops += page.iter().filter(|d| d.data().is_some()).count();
    }
    for batch in players.chunks(256) {
        let keys: Vec<_> = batch.iter().map(|p| PlayerKey::new(p.uuid)).collect();
        let snapshot = world.snapshot_domain(&[], &keys, &[])?;
        assert_eq!(snapshot.players.len(), batch.len());
        for (row, p) in snapshot.players.iter().zip(batch) {
            assert_eq!(row.key().uuid, p.uuid);
            assert!(row.revision() > 0);
            let mut record: Value = serde_json::from_slice(row.data().ok_or("missing player")?)?;
            assert_eq!(record["world"], world_id);
            assert_eq!(record["schema"], 2);
            assert_eq!(record["game_mode"], "creative");
            assert!(
                record["location"]
                    .get("dimension")
                    .is_none_or(|d| d == "overworld")
            );
            let end = serde_json::from_value(record["location"]["xyz"].take())?;
            let index = radii.len();
            let (radius, correct) = measure_ray(index, p.xyz, end);
            radii.push(radius);
            if radius > EPS {
                moved += 1;
                if correct {
                    directions[index % GROUP] += 1;
                }
            }
            wrong_ray += usize::from(!correct);
            outside += usize::from(radius > 5.0 + EPS);
            near_end += usize::from((radius - expected).abs() <= window + EPS);
            let table = record["table"].as_array().ok_or("missing table")?;
            assert_eq!(table.len(), 9);
            remaining += table.iter().filter(|s| !s.is_null()).count();
            let stored: StoredInventory = serde_json::from_value(record["inventory"].take())?;
            assert_eq!(stored.schema(), 2);
            let inventory = stored.restore(p.uuid, &items)?;
            remaining += inventory
                .slots()
                .iter()
                .chain([inventory.cursor()])
                .flatten()
                .count();
        }
    }
    radii.sort_by(f64::total_cmp);
    let expected_motion = requested.is_some() && expected > window;
    let valid = radii.len() == count
        && terrain_verified
        && (!require_mobs || mobs["count"].as_u64().is_some_and(|n| n > 0))
        && wrong_ray == 0
        && outside == 0
        && remaining == 0
        && drops == 0
        && (!expected_motion || moved == count)
        && (requested.is_some() || moved == 0);
    let report = json!({
        "verified":valid,"world_uuid":world_id,"players_verified":radii.len(),"moved":moved,
        "moving_on_expected_ray":directions.iter().sum::<usize>(),"per_ray":directions,
        "wrong_ray_or_height":wrong_ray,"radius_above_five":outside,
        "endpoint_radius_blocks":{"ideal":expected,"min":radii[0],"median":radii[count/2],"max":radii[count-1],
            "within_one_interval_plus_20ms":near_end,"window_blocks":window},
        "remaining_inventory_cursor_or_table_stacks":remaining,"live_overworld_drops":drops,
        "chunks_verified":coords.len(),"seconds":seconds,"hz":hz,
        "view_distance":view,"unique_view_chunks":visible,"light_only_chunks":coords.len()-visible,
        "chunks_per_client":per_client,"cache_before_movement":cache,"clients_with_expected_chunks":matching_clients,
        "terrain_measurements_match":workload.as_ref().map(|_|terrain_verified),
        "mobs_required":require_mobs,"overworld_mobs":mobs,
    });
    println!("spread post-run verification: {report}");
    if let Some(output) = std::env::var_os("ZERQON_SPREAD_REPORT")
        && requested.is_some()
    {
        let mut file = fs::File::create_new(output)?;
        serde_json::to_writer_pretty(&mut file, &report)?;
        file.sync_all()?;
    }
    assert!(valid, "post-run verification failed: {report}");
    Ok(())
}
