use super::*;

struct TestWorld {
    blocks: Catalog,
    chunks: BTreeMap<Column, Arc<Chunk>>,
    work: Schedule,
    renews: [bool; 2],
}

impl TestWorld {
    fn new() -> Self {
        let blocks = Catalog::embedded().unwrap();
        let rock = blocks
            .resolve("minecraft:stone", &BTreeMap::new())
            .unwrap()
            .0;
        let palette = zerqon_world::FlatPalette {
            air: blocks.air().0,
            bedrock: rock,
            grass: rock,
            stone: rock,
            dirt: rock,
        };
        Self {
            blocks,
            chunks: BTreeMap::from([((0, 0), Arc::new(Chunk::flat(0, 0, palette)))]),
            work: Schedule::default(),
            renews: [true, false],
        }
    }

    fn set(&mut self, pos: Pos, name: &str, level: Option<u8>) {
        let properties = level.map_or_else(BTreeMap::new, |l| {
            BTreeMap::from([("level".into(), l.to_string())])
        });
        let id = self.blocks.resolve(name, &properties).unwrap().0;
        self.write(pos, id);
    }

    fn write(&mut self, pos @ [x, y, z]: Pos, id: u32) {
        let chunk = Arc::make_mut(
            self.chunks
                .get_mut(&column(pos))
                .expect("must not write across a missing seam"),
        );
        chunk
            .set_block(x.rem_euclid(16) as u8, y, z.rem_euclid(16) as u8, id)
            .unwrap();
        self.work.wake(pos);
    }

    fn cell(&self, pos @ [x, y, z]: Pos) -> zerqon_blocks::State<'_> {
        let id = self.chunks[&column(pos)]
            .get_block(x.rem_euclid(16) as u8, y, z.rem_euclid(16) as u8)
            .unwrap();
        self.blocks.state(StateId(id)).unwrap()
    }

    fn step(&mut self, kind: Kind, dimension: Dimension) {
        let updates = Wave {
            blocks: &self.blocks,
            chunks: &self.chunks,
            dimension,
            renews: self.renews,
            edits: Edits::new(),
        }
        .plan(&self.work.take(), kind)
        .unwrap();
        for (pos, old, new) in updates {
            if old != new {
                self.write(pos, new);
            }
        }
    }

    fn settle(&mut self, kind: Kind, dimension: Dimension) {
        for _ in 0..100 {
            if self.work.order.is_empty() {
                return;
            }
            self.step(kind, dimension);
        }
        panic!("fluid update failed to settle");
    }
}

#[test]
fn repeated_events_coalesce_and_each_batch_respects_its_budget() {
    let mut schedule = Schedule::default();
    for y in 64..80 {
        for x in -16..0 {
            for z in -16..0 {
                for _ in 0..3 {
                    schedule.push([x, y, z]);
                }
            }
        }
    }
    let mut restored = Schedule::restore(schedule.snapshot()).unwrap();
    let mut seen = BTreeSet::new();
    while !restored.order.is_empty() {
        let batch = restored.take();
        assert!((1..=BUDGET).contains(&batch.len()));
        for p in batch {
            assert!(seen.insert(p));
        }
    }
    assert_eq!(seen.len(), 4096);
    assert!(seen.contains(&[-16, 64, -16]));
    assert!(seen.contains(&[-1, 79, -1]));
}

#[test]
fn water_falls_then_flows_seven_blocks_and_drains_without_its_source() {
    let mut scene = TestWorld::new();
    scene.set([7, 67, 7], "minecraft:water", None);
    scene.step(Kind::Water, Dimension::Overworld);
    assert_eq!(scene.cell([7, 66, 7]).property("level"), Some("8"));
    assert!(scene.cell([7, 65, 7]).is_air());
    scene.settle(Kind::Water, Dimension::Overworld);
    for y in 64..=66 {
        assert_eq!(scene.cell([7, y, 7]).property("level"), Some("8"));
        if y != 64 {
            assert!(scene.cell([8, y, 7]).is_air());
        }
    }
    for x in 1..=7 {
        assert_eq!(
            scene
                .cell([7 + x, 64, 7])
                .property("level")
                .unwrap()
                .parse::<i32>()
                .unwrap(),
            x
        );
    }
    assert!(scene.cell([15, 64, 7]).is_air());
    scene.set([7, 67, 7], "minecraft:air", None);
    scene.settle(Kind::Water, Dimension::Overworld);
    for x in 0..16 {
        for z in 0..16 {
            assert!(scene.cell([x, 64, z]).is_air());
        }
    }
    for y in 65..=67 {
        assert!(scene.cell([7, y, 7]).is_air());
    }
}

#[test]
fn lava_uses_dimension_speed_and_dropoff_and_respects_missing_terrain() {
    for (dimension, steps, loss, delay) in [
        (Dimension::Overworld, 3, 2, 30),
        (Dimension::Nether, 7, 1, 10),
    ] {
        assert_eq!(Kind::Lava.delay(dimension), delay);
        let mut scene = TestWorld::new();
        scene.set([0, 64, 0], "minecraft:lava", None);
        scene.settle(Kind::Lava, dimension);
        for x in 1..=steps {
            assert_eq!(
                scene
                    .cell([x, 64, 0])
                    .property("level")
                    .unwrap()
                    .parse::<i32>()
                    .unwrap(),
                x * loss
            );
        }
        assert!(scene.cell([steps + 1, 64, 0]).is_air());
        assert_eq!(scene.chunks.len(), 1);
        scene.set([0, 64, 0], "minecraft:air", None);
        scene.settle(Kind::Lava, dimension);
        assert!(scene.cell([1, 64, 0]).is_air());
    }
}

#[test]
fn water_hardens_sources_streams_and_lava_falling_into_a_pool() {
    let mut scene = TestWorld::new();
    for (level, product) in [(0, "minecraft:obsidian"), (2, "minecraft:cobblestone")] {
        scene.set([7, 64, 7], "minecraft:lava", Some(level));
        scene.set([7, 64, 8], "minecraft:water", None);
        scene.step(Kind::Water, Dimension::Overworld);
        assert_eq!(scene.cell([7, 64, 7]).key(), product);
    }
    scene.set([2, 65, 2], "minecraft:lava", None);
    scene.set([2, 64, 2], "minecraft:water", None);
    scene.step(Kind::Lava, Dimension::Overworld);
    assert_eq!(scene.cell([2, 64, 2]).key(), "minecraft:stone");
}

#[test]
fn water_replenishes_between_sources_and_reacts_when_a_wall_opens() {
    let mut scene = TestWorld::new();
    scene.set([7, 64, 7], "minecraft:water", None);
    scene.set([9, 64, 7], "minecraft:water", None);
    scene.set([7, 64, 8], "minecraft:stone", None);
    scene.set([6, 64, 7], "minecraft:fire", None);
    scene.set([7, 64, 6], "minecraft:soul_fire", None);
    scene.step(Kind::Water, Dimension::Overworld);
    assert_eq!(scene.cell([8, 64, 7]).property("level"), Some("0"));
    assert_eq!(scene.cell([7, 64, 8]).key(), "minecraft:stone");
    assert_eq!(scene.cell([6, 64, 7]).key(), "minecraft:water");
    assert_eq!(scene.cell([7, 64, 6]).key(), "minecraft:water");
    scene.set([7, 64, 8], "minecraft:air", None);
    scene.step(Kind::Water, Dimension::Overworld);
    assert_eq!(scene.cell([7, 64, 8]).property("level"), Some("1"));
}

#[test]
fn game_rules_decide_which_sources_renew() {
    for (name, kind) in [
        ("minecraft:water", Kind::Water),
        ("minecraft:lava", Kind::Lava),
    ] {
        for renews in [true, false] {
            let mut scene = TestWorld::new();
            scene.renews = [renews; 2];
            scene.set([7, 64, 7], name, None);
            scene.set([9, 64, 7], name, None);
            scene.step(kind, Dimension::Overworld);
            let level = scene.cell([8, 64, 7]).property("level").map(str::to_owned);
            assert_eq!(level.as_deref() == Some("0"), renews, "{name} {level:?}");
        }
    }
}

#[test]
fn pending_waves_survive_restart_and_refuse_foreign_world_ids() {
    let directory = tempfile::tempdir().unwrap();
    let root = directory.path();
    let id = Uuid::new_v4();
    let queue = Queue::open(root, id, Dimension::Nether).unwrap();
    queue.pending.lock().unwrap().lava.push([-1, 79, -1]);
    queue.pending.lock().unwrap().water.push([3, 66, 4]);
    queue.save(root, id, Dimension::Nether).unwrap();
    assert!(Queue::open(root, id, Dimension::End).is_err());
    assert!(Queue::open(root, Uuid::new_v4(), Dimension::Nether).is_err());
    let queue = Queue::open(root, id, Dimension::Nether).unwrap();
    assert_eq!(queue.pending.lock().unwrap().lava.take(), [[-1, 79, -1]]);
    assert_eq!(queue.pending.lock().unwrap().water.take(), [[3, 66, 4]]);
    queue.save(root, id, Dimension::Nether).unwrap();
    let cleared = Queue::open(root, id, Dimension::Nether).unwrap();
    assert!(cleared.pending.lock().unwrap().lava.order.is_empty());
}

#[tokio::test]
#[ignore = "requires prepared official Minecraft 26.3 data"]
async fn stale_stream_cannot_drop_items_and_live_water_crosses_the_chunk_seam_once() {
    let dir = tempfile::tempdir().unwrap();
    crate::config::initialize(dir.path()).unwrap();
    let (shutdown, _) = tokio::sync::watch::channel(false);
    let state = super::super::State::new(
        dir.path(),
        crate::config::Properties::parse("online-mode=false\nlevel-type=flat\nview-distance=1\n")
            .unwrap(),
        crate::config::Settings {
            data_directory: Path::new(env!("CARGO_MANIFEST_DIR"))
                .join(".cache/vanilla/26.3")
                .to_string_lossy()
                .into_owned(),
            world_threads: 1,
            spawn_mobs: false,
            java_plugins: false,
            update_check: false,
            world_sync_interval_ms: 0,
            ..Default::default()
        },
        false,
        shutdown,
        None,
    )
    .await
    .unwrap();
    let world = state.world.as_ref().unwrap();
    let drops = state.drops.as_ref().unwrap();
    let blocks = state.blocks.as_ref().unwrap();
    let id = |key| blocks.resolve(key, &BTreeMap::new()).unwrap().0;
    let torch = id("minecraft:wall_torch");
    let water = id("minecraft:water");
    let flowing = blocks
        .with_properties(StateId(water), [("level", "1")])
        .unwrap()
        .0;
    let source = [-1, 64, 7];
    let target = [0, 64, 7];
    world
        .edit_blocks(vec![(source, water), (target, torch)])
        .await
        .unwrap();
    let guarded = vec![(source, water, water), (target, torch, flowing)];
    let staged = washed_drops(&state, world.dimension, blocks, &guarded)
        .await
        .unwrap();
    assert!(staged.is_some());
    // A competing edit changes the supplying cell, not the washed block.
    world.set_block(-1, 64, 7, blocks.air().0).await.unwrap();
    let error = world
        .edit_blocks_with_drops_if(guarded, staged)
        .await
        .unwrap_err();
    assert!(error.is::<BulkEditConflict>());
    assert_eq!(drops.count(), 0);
    assert!(world.store.scan_drops(None, 64).unwrap().is_empty());
    assert_eq!(world.read_blocks(vec![target]).await.unwrap(), [torch]);

    world.set_block(-1, 64, 7, water).await.unwrap();
    world.tick_fluids(&state, 5).await.unwrap();
    assert_eq!(world.read_blocks(vec![target]).await.unwrap(), [flowing]);
    assert!(world.light_queue.pending_columns().unwrap() > 0);
    assert_eq!(drops.count(), 1);
    world.tick_fluids(&state, 10).await.unwrap();
    assert_eq!(drops.count(), 1);
    let stored = world.store.scan_drops(None, 64).unwrap();
    assert_eq!(stored.len(), 1);
    let record: serde_json::Value = serde_json::from_slice(stored[0].data().unwrap()).unwrap();
    assert_eq!(record["stack"]["item"], "minecraft:torch");
    world.save_fluid_ticks().await.unwrap();
    let restored = Queue::open(
        world.store.root(),
        world.store.uuid().unwrap(),
        world.dimension,
    )
    .unwrap();
    assert!(!restored.pending.lock().unwrap().water.order.is_empty());

    state.lifecycle.stop();
    state
        .event(zerqon_plugin_api::Event::Disable)
        .await
        .unwrap();
    state.profiler.shutdown().await.unwrap();
    state
        .lifecycle
        .drain(tokio::time::Instant::now() + std::time::Duration::from_secs(5))
        .await
        .unwrap();
}
