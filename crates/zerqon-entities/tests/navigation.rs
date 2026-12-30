use uuid::Uuid;
use zerqon_entities::{DamageCause, EntityChange, EntityWorld, MobKind, PlayerTarget, WorldQuery};
struct Level {
    wall: bool,
}

impl WorldQuery for Level {
    fn block_solid(&self, x: i32, y: i32, _: i32) -> bool {
        y < 64 || (self.wall && x == 2 && y < 70)
    }

    fn surface_y(&self, _: i32, _: i32) -> Option<i32> {
        Some(64)
    }
}

const START: [f64; 3] = [0.5, 64.0, 0.5];
const FLOOR: Level = Level { wall: false };
const WALL: Level = Level { wall: true };

fn single_mob(kind: MobKind) -> EntityWorld {
    let mut world = EntityWorld::new(1, 1).unwrap();
    world
        .spawn(9, Uuid::from_u128(9), kind, START, &FLOOR)
        .unwrap();
    world
}

fn player(id: i32, x: f64, z: f64) -> PlayerTarget {
    PlayerTarget {
        id,
        position: [x, 64.0, z],
        attackable: true,
    }
}

#[test]
fn each_supported_mob_uses_its_own_food_or_combat_behavior() {
    for kind in MobKind::ALL {
        let mut world = single_mob(kind);
        let target = player(10, 7.5, 0.5);
        if kind == MobKind::SulfurCube {
            assert!(kind.eats("minecraft:slime_ball"));
            let mut jumps = 0;
            for _ in 0..80 {
                for event in world.tick(&FLOOR, &[target]) {
                    match event {
                        EntityChange::Sound {
                            sound: zerqon_entities::MobSound::Jump,
                            ..
                        } => jumps += 1,
                        EntityChange::AttackPlayer { .. } => {
                            panic!("a bucket cube targeted a player")
                        }
                        _ => {}
                    }
                }
            }
            assert!(jumps >= 2 && !world.get(9).unwrap().aggressive);
            continue;
        }
        let food = match kind {
            MobKind::Cow | MobKind::Sheep => Some("minecraft:wheat"),
            MobKind::Chicken => Some("minecraft:wheat_seeds"),
            MobKind::Pig | MobKind::Rabbit => Some("minecraft:carrot"),
            _ => None,
        };
        if let Some(item) = food {
            assert!(kind.eats(item));
            for _ in 0..120 {
                let events = world.tick_with_food(&FLOOR, &[target], &[(kind, target)]);
                assert!(
                    !events
                        .iter()
                        .any(|e| matches!(e, EntityChange::AttackPlayer { .. }))
                );
            }
            let mob = world.get(9).unwrap();
            assert!(mob.position[0] > 4.0 && !mob.aggressive, "{kind:?}");
            continue;
        }
        if kind.temper() == zerqon_entities::Temper::Timid {
            for _ in 0..120 {
                let events = world.tick(&FLOOR, &[target]);
                assert!(
                    !events.iter().any(|e| matches!(
                        e,
                        EntityChange::AttackPlayer { .. } | EntityChange::Shoot { .. }
                    )),
                    "{kind:?}"
                );
            }
            continue;
        }
        if kind.motion() == zerqon_entities::Motion::Swim {
            // They only fight in water, tests/wild.rs has some.
            continue;
        }
        if kind.neutral() {
            for _ in 0..15 {
                world.tick(&FLOOR, &[target]);
                assert!(!world.get(9).unwrap().aggressive);
            }
            world
                .attacked(9, 1., target.position, DamageCause::Player(10))
                .unwrap();
        }
        let mut acted = false;
        for _ in 0..180 {
            let changes = world.tick(&FLOOR, &[target]);
            acted = changes.iter().any(|e| match kind {
                MobKind::Skeleton | MobKind::Stray | MobKind::Bogged | MobKind::Parched => matches!(e, EntityChange::ShootArrow { shooter:9, .. }),
                MobKind::Creeper => matches!(e, EntityChange::Exploded { id:9, .. }),
                MobKind::Illusioner => matches!(e, EntityChange::ShootArrow { shooter:9, .. }),
                kind if kind.shot().is_some() && matches!(e, EntityChange::Shoot { shooter:9, target:10, .. }) => true,
                _ => matches!(e, EntityChange::AttackPlayer { attacker:9, player:10, damage } if *damage > 0.),
            });
            if acted {
                break;
            }
        }
        assert!(acted, "{kind:?} did not attack");
    }
}

#[test]
fn occluded_nearby_player_does_not_hide_visible_target() {
    let hidden = player(10, 3.5, 0.5);
    let visible = player(11, 0.5, 6.5);
    for targets in [[hidden, visible], [visible, hidden]] {
        let mut world = single_mob(MobKind::Zombie);
        world.tick(&WALL, &targets);
        assert_eq!(world.snapshot().navigation[&9].target, Some(11));
    }
}

#[test]
fn target_memory_survives_brief_cover_then_allows_retargeting() {
    let mut world = single_mob(MobKind::Zombie);
    let hidden = player(10, 4.5, 0.5);
    let visible = player(11, 0.5, 6.5);
    world.tick(&FLOOR, &[hidden]);
    for _ in 0..20 {
        world.tick(&WALL, &[hidden, visible]);
    }
    assert_eq!(world.snapshot().navigation[&9].target, Some(10));
    for _ in 0..60 {
        world.tick(&WALL, &[hidden, visible]);
    }
    assert_eq!(world.snapshot().navigation[&9].target, Some(11));
}

#[test]
fn skeleton_releases_bow_when_target_disconnects() {
    let mut world = single_mob(MobKind::Skeleton);
    let victim = player(10, 6.5, 0.5);
    for _ in 0..18 {
        world.tick(&FLOOR, &[victim]);
    }
    assert!(world.get(9).unwrap().draw_ticks > 0);
    let changes = world.tick(&FLOOR, &[]);
    assert!(changes.contains(&EntityChange::Drawing {
        id: 9,
        active: false
    }));
    assert_eq!(world.get(9).unwrap().draw_ticks, 0);
    assert_eq!(world.snapshot().navigation[&9].see_time, 0);
}

#[test]
fn enderman_can_see_a_long_diagonal_gaze_without_seeing_through_a_wall() {
    let source = player(10, 40.5, 40.5);
    for level in [FLOOR, WALL] {
        let mut world = single_mob(MobKind::Enderman);
        let direction = [-40., MobKind::Enderman.eye_height() - 1.62, -40.];
        let length = direction.into_iter().map(|d| d * d).sum::<f64>().sqrt();
        world.set_gazes(vec![(
            10,
            [40.5, 65.62, 40.5],
            direction.map(|d| d / length),
        )]);
        world.tick(&level, &[source]);
        assert_eq!(world.get(9).unwrap().aggressive, !level.wall);
    }
}

#[test]
fn target_in_melee_range_does_not_consume_a_route_request() {
    let mut world = single_mob(MobKind::Zombie);
    let changes = world.tick(&FLOOR, &[player(10, 0.6, 0.6)]);
    assert!(
        changes
            .iter()
            .any(|change| matches!(change, EntityChange::AttackPlayer { .. }))
    );
    assert_eq!(world.snapshot().navigation[&9].next_path, 0);
}

#[test]
fn path_budget_serves_late_ids_when_earlier_targets_keep_moving() {
    let mut world = EntityWorld::new(1, 320).unwrap();
    for id in 1..=320 {
        let pos = [0.5 + f64::from(id % 16), 64., 0.5 + f64::from(id / 16)];
        world
            .spawn(
                id,
                Uuid::from_u128(id as u128),
                MobKind::Zombie,
                pos,
                &FLOOR,
            )
            .unwrap();
    }
    let mut snapshot = world.snapshot();
    for mob in &snapshot.entities {
        snapshot.navigation.entry(mob.id).or_default().target = Some(500);
    }
    let mut world = EntityWorld::restore(snapshot, 320).unwrap();
    for tick in 0..25 {
        world.tick(&FLOOR, &[player(500, 25.5 + f64::from(tick % 5), 10.5)]);
    }
    let waiting = world
        .snapshot()
        .navigation
        .into_iter()
        .filter_map(|(id, brain)| brain.goal.is_none().then_some(id))
        .collect::<Vec<_>>();
    assert!(waiting.is_empty(), "mobs without any route {waiting:?}");
}

#[test]
fn unsupported_terrain_cannot_refund_the_search_budget() {
    use std::cell::Cell;
    use zerqon_entities::BlockCollision;

    struct Blocked(Cell<usize>);
    impl WorldQuery for Blocked {
        fn block_solid(&self, _: i32, _: i32, _: i32) -> bool {
            false
        }
        fn block_collision(&self, _: i32, _: i32, _: i32) -> BlockCollision<'_> {
            self.0.set(self.0.get() + 1);
            BlockCollision::Unsupported
        }
        fn surface_y(&self, _: i32, _: i32) -> Option<i32> {
            None
        }
    }
    let mut world = EntityWorld::new(1, 200).unwrap();
    for id in 1..=200 {
        let pos = [0.5 + f64::from(id % 16), 64., 0.5 + f64::from(id / 16)];
        world
            .spawn(
                id,
                Uuid::from_u128(id as u128),
                MobKind::Zombie,
                pos,
                &FLOOR,
            )
            .unwrap();
    }
    let mut snapshot = world.snapshot();
    for mob in &snapshot.entities {
        snapshot.navigation.entry(mob.id).or_default().target = Some(500);
    }
    let mut world = EntityWorld::restore(snapshot, 200).unwrap();
    let blocked = Blocked(Cell::new(0));
    world.tick(&blocked, &[player(500, 25.5, 10.5)]);
    // Sight and movement touch one unsupported cell each. The 16 searches
    // may inspect up to eight neighbors with ten height probes per cell.
    assert!(
        blocked.0.get() <= 2 * world.len() + 16 * 8 * 10,
        "queries {}",
        blocked.0.get()
    );
}

struct Terrain;
impl WorldQuery for Terrain {
    fn block_solid(&self, x: i32, y: i32, z: i32) -> bool {
        y < 64 || (x == 0 && (64..66).contains(&y) && (-2..=2).contains(&z))
    }
    fn surface_y(&self, _: i32, _: i32) -> Option<i32> {
        Some(64)
    }
}
#[test]
fn zombie_routes_around_wall_and_animals_follow_food_without_attacking() {
    let mut world = EntityWorld::new(42, 16).unwrap();
    world
        .spawn(
            1,
            Uuid::from_u128(1),
            MobKind::Zombie,
            [-4.5, 64.0, 0.5],
            &Terrain,
        )
        .unwrap();
    let target = PlayerTarget {
        id: 10,
        position: [4.5, 64.0, 0.5],
        attackable: true,
    };
    let mut attacked = false;
    let mut detoured = false;
    for _ in 0..320 {
        for change in world.tick(&Terrain, &[target]) {
            attacked |= matches!(change, EntityChange::AttackPlayer { player: 10, .. });
        }
        let mob = world.get(1).unwrap();
        detoured |= mob.position[2].abs() > 2.8;
        assert!(
            !(mob.position[0] > -0.3
                && mob.position[0] < 1.3
                && mob.position[2].abs() < 2.7
                && mob.position[1] < 65.9)
        );
    }
    assert!(
        detoured && attacked,
        "zombie failed to navigate and attack: {:?}",
        world.get(1).unwrap().position
    );
    world
        .spawn(
            2,
            Uuid::from_u128(2),
            MobKind::Cow,
            [4.5, 64.0, 5.5],
            &Terrain,
        )
        .unwrap();
    let target = PlayerTarget {
        attackable: false,
        ..target
    };
    let before = world.get(2).unwrap().position[2];
    for _ in 0..100 {
        assert!(
            world
                .tick_with_food(&Terrain, &[target], &[(MobKind::Cow, target)])
                .iter()
                .all(|change| !matches!(change, EntityChange::AttackPlayer { .. }))
        );
    }
    assert!(world.get(2).unwrap().position[2] < before - 2.0);
}
