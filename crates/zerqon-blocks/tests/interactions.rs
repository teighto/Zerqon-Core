use std::collections::BTreeMap;
use zerqon_blocks::{
    Bounds, BuildError, Catalog, Direction, Interaction, Placement, Position, StateId,
};

fn actor() -> Interaction<'static> {
    Interaction {
        eye: [0.5, 65.62, 3.5],
        block_range: 5.0,
        creative: false,
        operator: false,
        bounds: Bounds::default(),
        blockers: &[],
    }
}

#[test]
fn ignition_requires_support_and_uses_the_actual_flammable_faces() {
    let data = Catalog::embedded().unwrap();
    let state = |key| data.resolve(key, &BTreeMap::new()).unwrap();
    let at = Position::new(0, 64, 0);
    for (key, kind) in [
        ("minecraft:stone", "minecraft:fire"),
        ("minecraft:dirt", "minecraft:fire"),
        ("minecraft:netherrack", "minecraft:fire"),
        ("minecraft:magma_block", "minecraft:fire"),
        ("minecraft:soul_sand", "minecraft:soul_fire"),
        ("minecraft:soul_soil", "minecraft:soul_fire"),
    ] {
        let view = |p| Some(if p == at { state(key) } else { data.air() });
        let plan = data
            .plan_ignite(&view, &actor(), at, Direction::Up)
            .unwrap();
        assert_eq!(plan.changes().len(), 1);
        assert_eq!(plan.changes()[0].replacement, state(kind));
        assert!(
            data.plan_ignite(&view, &actor(), at, Direction::East)
                .unwrap()
                .changes()
                .is_empty()
        );
    }
    let wood = state("minecraft:oak_planks");
    let wall = |p| Some(if p == at { wood } else { data.air() });
    let plan = data
        .plan_ignite(&wall, &actor(), at, Direction::East)
        .unwrap();
    let fire = plan.changes()[0];
    assert_eq!(
        data.state(fire.replacement).unwrap().property("west"),
        Some("true")
    );
    let lit = |p| {
        if p == fire.position {
            Some(fire.replacement)
        } else {
            wall(p)
        }
    };
    let broken = data.plan_break(&lit, &actor(), at, None).unwrap();
    assert!(
        broken
            .changes()
            .iter()
            .any(|change| change.position == fire.position && change.replacement == data.air())
    );
    assert!(matches!(
        data.plan_ignite(&|_| None, &actor(), at, Direction::Up),
        Err(BuildError::Missing(_))
    ));
}

#[test]
fn igniters_relight_dry_candles_and_campfires_in_place() {
    let data = Catalog::embedded().unwrap();
    let at = Position::new(0, 64, 0);
    for key in [
        "minecraft:campfire",
        "minecraft:soul_campfire",
        "minecraft:candle",
        "minecraft:orange_candle",
        "minecraft:candle_cake",
        "minecraft:lime_candle_cake",
    ] {
        let unlit = data
            .resolve(key, &BTreeMap::from([("lit".into(), "false".into())]))
            .unwrap();
        let plan = data
            .plan_ignite(&|_| Some(unlit), &actor(), at, Direction::Up)
            .unwrap();
        let lit = data.with_properties(unlit, [("lit", "true")]).unwrap();
        assert_eq!(plan.changes()[0].position, at);
        assert_eq!(plan.changes()[0].replacement, lit);
        if let Ok(wet) = data.with_properties(unlit, [("waterlogged", "true")]) {
            assert!(
                data.plan_ignite(&|_| Some(wet), &actor(), at, Direction::Up)
                    .unwrap()
                    .changes()
                    .is_empty()
            );
        }
    }
}

#[test]
fn standing_and_wall_torches_displace_water_as_in_the_original() {
    let data = Catalog::embedded().unwrap();
    let stone = data.resolve("minecraft:stone", &BTreeMap::new()).unwrap();
    let base = Position::new(0, 64, 0);
    for key in [
        "minecraft:torch",
        "minecraft:redstone_torch",
        "minecraft:soul_torch",
        "minecraft:copper_torch",
    ] {
        for face in [Direction::Up, Direction::North] {
            let target = base.relative(face).unwrap();
            let request = Placement {
                clicked: base,
                face,
                local_hit: [0.5, 1.0, 0.5],
                look: [Direction::North.yaw(), 0.0],
                item: data.item_id(key).unwrap(),
                secondary_use: false,
                properties: &BTreeMap::new(),
            };
            for level in ["0", "3", "8", "15"] {
                let water = data
                    .resolve(
                        "minecraft:water",
                        &BTreeMap::from([("level".into(), level.into())]),
                    )
                    .unwrap();
                let view = |p| Some(if p == target { water } else { stone });
                let plan = data.plan_placement(&view, &actor(), &request).unwrap();
                assert_eq!(plan.changes()[0].position, target);
                assert_eq!(plan.changes()[0].expected, water);
            }
            let dry = |p| Some(if p == target { data.air() } else { stone });
            let plan = data.plan_placement(&dry, &actor(), &request).unwrap();
            let placed = data.state(plan.changes()[0].replacement).unwrap();
            assert_eq!(
                placed.key(),
                if face.horizontal() {
                    key.replace("torch", "wall_torch")
                } else {
                    key.to_owned()
                }
            );
        }
    }
}

#[test]
fn mob_bucket_uses_the_last_free_cell_and_rejects_replaceable_plants() {
    let data = Catalog::embedded().unwrap();
    let ground = Position::new(0, 63, 3);
    let target = Position::new(0, 64, 3);
    for key in [
        "minecraft:air",
        "minecraft:water",
        "minecraft:lava",
        "minecraft:short_grass",
    ] {
        let view = |p| {
            Some(if p == ground {
                data.resolve("minecraft:stone", &BTreeMap::new()).unwrap()
            } else if p == target {
                data.resolve(key, &BTreeMap::new()).unwrap()
            } else {
                data.air()
            })
        };
        let hit = data.mob_bucket_target(&view, &actor(), [0., 90.]).unwrap();
        assert_eq!(hit, (key != "minecraft:short_grass").then_some(target));
    }
}

#[test]
fn normal_building_neighbors_doors_torches_and_waterlogged_shapes() {
    let data = Catalog::embedded().unwrap();
    let air = data.air();
    let at = Position::new(0, 64, 0);
    let state = |key: &str| data.resolve(key, &BTreeMap::new()).unwrap();
    let mut world = BTreeMap::from([
        (Position::new(0, 63, 0), state("minecraft:stone")),
        (Position::new(1, 64, 0), state("minecraft:water")),
        (Position::new(-1, 64, 0), state("minecraft:chest")),
    ]);
    let apply = |world: &mut BTreeMap<Position, StateId>, plan: zerqon_blocks::EditPlan| {
        for change in plan.changes() {
            world.insert(change.position, change.replacement);
        }
    };
    let context = Interaction {
        eye: [0.5, 65.62, 3.5],
        block_range: 5.0,
        creative: false,
        operator: false,
        bounds: Bounds::default(),
        blockers: &[],
    };
    let properties = BTreeMap::new();
    let mut request = Placement {
        clicked: Position::new(0, 63, 0),
        face: Direction::Up,
        local_hit: [0.5, 1.0, 0.5],
        look: [Direction::North.yaw(), 0.0],
        item: data.item_id("minecraft:stone").unwrap(),
        secondary_use: false,
        properties: &properties,
    };
    let plan = data
        .plan_placement(
            &|p| Some(*world.get(&p).unwrap_or(&air)),
            &context,
            &request,
        )
        .unwrap();
    assert_eq!(plan.changes().len(), 1);
    apply(&mut world, plan);
    assert_eq!(world[&at], state("minecraft:stone"));
    world.insert(at, air);
    request.item = data.item_id("minecraft:oak_door").unwrap();
    let plan = data
        .plan_placement(
            &|p| Some(*world.get(&p).unwrap_or(&air)),
            &context,
            &request,
        )
        .unwrap();
    assert_eq!(plan.changes().len(), 2);
    apply(&mut world, plan);
    assert_eq!(
        data.state(world[&at]).unwrap().property("half"),
        Some("lower")
    );
    let upper = at.relative(Direction::Up).unwrap();
    assert_eq!(
        data.state(world[&upper]).unwrap().property("half"),
        Some("upper")
    );
    let plan = data
        .plan_use(&|p| Some(*world.get(&p).unwrap_or(&air)), &context, upper)
        .unwrap()
        .unwrap();
    apply(&mut world, plan);
    assert_eq!(
        data.state(world[&at]).unwrap().property("open"),
        Some("true")
    );
    assert_eq!(
        data.state(world[&upper]).unwrap().property("open"),
        Some("true")
    );
    let plan = data
        .plan_break(
            &|p| Some(*world.get(&p).unwrap_or(&air)),
            &context,
            at,
            None,
        )
        .unwrap();
    assert_eq!(plan.changes().len(), 2);
    apply(&mut world, plan);
    request.item = data.item_id("minecraft:torch").unwrap();
    let plan = data
        .plan_placement(
            &|p| Some(*world.get(&p).unwrap_or(&air)),
            &context,
            &request,
        )
        .unwrap();
    apply(&mut world, plan);
    assert_eq!(world[&at], state("minecraft:torch"));
    world.insert(at, state("minecraft:water"));
    request.item = data.item_id("minecraft:oak_slab").unwrap();
    let plan = data
        .plan_placement(
            &|p| Some(*world.get(&p).unwrap_or(&air)),
            &context,
            &request,
        )
        .unwrap();
    apply(&mut world, plan);
    assert_eq!(
        data.state(world[&at]).unwrap().property("waterlogged"),
        Some("true")
    );
    let plan = data
        .plan_break(
            &|p| Some(*world.get(&p).unwrap_or(&air)),
            &context,
            at,
            None,
        )
        .unwrap();
    apply(&mut world, plan);
    assert_eq!(world[&at], state("minecraft:water"));
}

#[test]
fn flint_and_steel_lights_an_obsidian_frame_and_breaking_it_collapses_the_portal() {
    let data = Catalog::embedded().unwrap();
    let air = data.air();
    let obsidian = data
        .resolve("minecraft:obsidian", &BTreeMap::new())
        .unwrap();
    let mut world = BTreeMap::new();
    for x in 0..4 {
        world.insert(Position::new(x, 63, 0), obsidian);
        world.insert(Position::new(x, 67, 0), obsidian);
    }
    for y in 64..67 {
        world.insert(Position::new(0, y, 0), obsidian);
        world.insert(Position::new(3, y, 0), obsidian);
    }
    let context = Interaction {
        eye: [1.5, 64.62, 2.5],
        block_range: 5.0,
        creative: true,
        operator: false,
        bounds: Bounds::default(),
        blockers: &[],
    };
    let plan = data
        .plan_ignite(
            &|p| Some(*world.get(&p).unwrap_or(&air)),
            &context,
            Position::new(1, 63, 0),
            Direction::Up,
        )
        .unwrap();
    assert_eq!(plan.changes().len(), 6);
    for change in plan.changes() {
        let state = data.state(change.replacement).unwrap();
        assert_eq!(state.key(), "minecraft:nether_portal");
        assert_eq!(state.property("axis"), Some("x"));
        world.insert(change.position, change.replacement);
    }
    let open = data
        .plan_ignite(
            &|p| Some(*world.get(&p).unwrap_or(&air)),
            &context,
            Position::new(5, 63, 5),
            Direction::Up,
        )
        .unwrap();
    assert!(open.changes().is_empty());
    let plan = data
        .plan_break(
            &|p| Some(*world.get(&p).unwrap_or(&air)),
            &context,
            Position::new(0, 65, 0),
            None,
        )
        .unwrap();
    let cleared = plan
        .changes()
        .iter()
        .filter(|change| change.replacement == air)
        .count();
    assert_eq!(cleared, 7);
}
