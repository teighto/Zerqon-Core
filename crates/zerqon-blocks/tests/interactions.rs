use std::collections::BTreeMap;
use zerqon_blocks::{Bounds, Catalog, Direction, Interaction, Placement, Position, StateId};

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
        bounds: Bounds::default(),
        blockers: &[],
    };
    let properties = BTreeMap::new();
    let mut request = Placement {
        clicked: Position::new(0, 63, 0),
        face: Direction::Up,
        local_hit: [0.5, 1.0, 0.5],
        facing: Direction::North,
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
