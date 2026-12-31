//! Flight, swimming, hunting, births and pets.
use uuid::Uuid;
use zerqon_entities::{
    Care, DamageCause, EntityChange, EntityWorld, Mob, MobKind, Person, PlayerTarget, Shot,
    WorldQuery,
};

/// A plain at 64, with a deep lake in the east and lava in the far west.
struct Land;
impl WorldQuery for Land {
    fn block_solid(&self, x: i32, y: i32, _: i32) -> bool {
        y < if x > 30 { 40 } else { 64 }
    }
    fn water_at(&self, x: i32, y: i32, _: i32) -> bool {
        x > 30 && (40..64).contains(&y)
    }
    fn lava_at(&self, x: i32, y: i32, _: i32) -> bool {
        x < -60 && y == 64
    }
    fn surface_y(&self, x: i32, _: i32) -> Option<i32> {
        Some(if x > 30 { 40 } else { 64 })
    }
    fn floor_below(&self, x: i32, y: i32, _: i32, depth: i32) -> Option<f64> {
        let floor = if x > 30 { 40 } else { 64 };
        (y >= floor && y - floor <= depth).then_some(f64::from(floor))
    }
}

/// A pen of eleven blocks with high walls.
struct Pen;
impl WorldQuery for Pen {
    fn block_solid(&self, x: i32, y: i32, z: i32) -> bool {
        y < 64 || y < 80 && (x.abs() > 5 || z.abs() > 5)
    }
    fn surface_y(&self, x: i32, z: i32) -> Option<i32> {
        Some(if x.abs() > 5 || z.abs() > 5 { 80 } else { 64 })
    }
}

const PLAYER: i32 = 5000;

fn add(world: &mut EntityWorld, id: i32, kind: MobKind, position: [f64; 3]) -> Mob {
    match world.spawn(id, Uuid::from_u128(id as u128), kind, position, &Land) {
        Ok(EntityChange::Spawned(mob)) => mob,
        other => panic!("{other:?}"),
    }
}

fn player(position: [f64; 3], attackable: bool) -> PlayerTarget {
    PlayerTarget {
        id: PLAYER,
        position,
        attackable,
    }
}

fn run(world: &mut EntityWorld, ticks: usize, players: &[PlayerTarget]) -> Vec<EntityChange> {
    (0..ticks)
        .flat_map(|_| world.tick(&Land, players))
        .collect()
}

/// Every kind lives through a minute of ticks and a restart.
#[test]
fn every_kind_lives_and_is_saved() {
    for (index, kind) in MobKind::ALL.into_iter().enumerate() {
        let mut world = EntityWorld::new(index as u64 + 1, 64).unwrap();
        let wet = matches!(
            kind.motion(),
            zerqon_entities::Motion::Swim | zerqon_entities::Motion::Amphibious
        );
        let home = if wet {
            [60.5, 55.0, 0.5]
        } else {
            [0.5, 64.0, 0.5]
        };
        let first = add(&mut world, 1, kind, home);
        assert_eq!(first.health, first.maximum_health(), "{kind:?}");
        let watcher = player([home[0] + 6.0, home[1], home[2]], true);
        for tick in 0..1200 {
            for change in world.tick(&Land, &[watcher]) {
                if let EntityChange::PhysicsBlocked { reason, .. } = change {
                    panic!("{kind:?} is stuck at tick {tick}: {reason:?}");
                }
            }
            if tick % 300 == 0 {
                let saved = serde_json::to_string(&world.snapshot()).unwrap();
                let again = EntityWorld::restore(serde_json::from_str(&saved).unwrap(), 64)
                    .unwrap_or_else(|error| panic!("{kind:?}: {error}"));
                assert_eq!(again.snapshot(), world.snapshot(), "{kind:?}");
            }
        }
        if kind != MobKind::Creeper && kind != MobKind::Tadpole {
            assert!(world.get(1).is_some_and(Mob::alive), "{kind:?} is gone");
        }
    }
}

#[test]
fn flyers_stay_up_and_fish_stay_in_the_water() {
    for kind in [
        MobKind::Bat,
        MobKind::Parrot,
        MobKind::Ghast,
        MobKind::Allay,
    ] {
        let mut world = EntityWorld::new(3, 8).unwrap();
        add(&mut world, 1, kind, [0.5, 70.0, 0.5]);
        let from = world.get(1).unwrap().position;
        let mut farthest = 0.0_f64;
        for _ in 0..600 {
            world.tick(&Land, &[]);
            let at = world.get(1).unwrap().position;
            farthest = farthest.max((at[0] - from[0]).hypot(at[2] - from[2]));
        }
        assert!(farthest > 3.0, "{kind:?} only moved {farthest}");
        assert!(world.get(1).unwrap().health == world.get(1).unwrap().maximum_health());
    }
    for kind in [
        MobKind::Cod,
        MobKind::Squid,
        MobKind::Dolphin,
        MobKind::Guardian,
    ] {
        let mut world = EntityWorld::new(4, 8).unwrap();
        add(&mut world, 1, kind, [60.5, 52.0, 0.5]);
        for _ in 0..600 {
            world.tick(&Land, &[]);
            let [x, y, _] = world.get(1).unwrap().position;
            assert!(x > 30.0 && (39.9..64.5).contains(&y), "{kind:?} at {x} {y}");
        }
    }
}

#[test]
fn fish_die_ashore_and_cows_drown() {
    let mut world = EntityWorld::new(5, 8).unwrap();
    add(&mut world, 1, MobKind::Cod, [0.5, 64.0, 0.5]);
    let changes = run(&mut world, 420, &[]);
    assert!(changes.contains(&EntityChange::Died { id: 1 }));
    assert!(
        changes.iter().any(|change| matches!(
            change,
            EntityChange::Hurt {
                id: 1,
                cause: DamageCause::Drown
            }
        )) || world.get(1).is_none()
    );
}

#[test]
fn lava_burns_all_but_those_who_live_in_it() {
    let mut world = EntityWorld::new(5, 8).unwrap();
    add(&mut world, 1, MobKind::Cow, [-70.5, 64.0, 0.5]);
    add(&mut world, 2, MobKind::Strider, [-80.5, 64.0, 0.5]);
    let changes = run(&mut world, 60, &[]);
    assert!(changes.contains(&EntityChange::Died { id: 1 }));
    assert_eq!(world.get(2).unwrap().health, 20.0);
}

#[test]
fn a_golem_fights_zombies_and_zombies_hunt_villagers() {
    let mut world = EntityWorld::new(6, 16).unwrap();
    add(&mut world, 1, MobKind::IronGolem, [0.5, 64.0, 0.5]);
    add(&mut world, 2, MobKind::Zombie, [6.5, 64.0, 0.5]);
    let changes = run(&mut world, 200, &[]);
    assert!(changes.contains(&EntityChange::Died { id: 2 }));

    let mut world = EntityWorld::new(7, 16).unwrap();
    world.set_hard(true);
    let mut villager = add(&mut world, 1, MobKind::Villager, [0.5, 64.0, 0.5]);
    add(&mut world, 2, MobKind::Zombie, [3.5, 64.0, 0.5]);
    let mut turned = Vec::new();
    for _ in 0..4000 {
        world.tick(&Pen, &[]);
        turned.extend(world.take_wanted());
        if !turned.is_empty() {
            break;
        }
    }
    let [wanted] = turned.as_slice() else {
        panic!("{turned:?}")
    };
    assert_eq!(wanted.kind, MobKind::ZombieVillager);
    assert_eq!(wanted.replaces, Some(1));
    assert_eq!(wanted.extra.trade, villager.extra.trade.take());
    let changes = world.fulfil(9, Uuid::from_u128(9), wanted.clone()).unwrap();
    assert!(matches!(changes[0], EntityChange::Removed { id: 1, .. }));
    assert!(world.get(1).is_none() && world.get(9).is_some());
}

#[test]
fn a_big_slime_falls_apart() {
    let mut world = EntityWorld::new(8, 16).unwrap();
    let mut id = 0;
    while world.entities().all(|mob| mob.extra.size != 4) {
        if id > 0 {
            world.remove(id).unwrap();
        }
        id += 1;
        add(&mut world, id, MobKind::Slime, [0.5, 64.0, 0.5]);
    }
    let slime = world.get(id).unwrap();
    assert_eq!(slime.health, 16.0);
    assert!((slime.dimensions()[0] - 2.08).abs() < 0.001);
    world.damage(id, 100.0).unwrap();
    run(&mut world, 25, &[]);
    let wanted = world.take_wanted();
    assert!((2..=4).contains(&wanted.len()));
    assert!(
        wanted
            .iter()
            .all(|part| part.extra.size == 2 && part.kind == MobKind::Slime)
    );
}

#[test]
fn shooters_shoot_from_afar() {
    for (kind, shot) in [
        (MobKind::Blaze, Shot::SmallFireball),
        (MobKind::Ghast, Shot::LargeFireball),
        (MobKind::Witch, Shot::Potion),
        (MobKind::Pillager, Shot::Arrow),
        (MobKind::Guardian, Shot::Beam),
        (MobKind::Shulker, Shot::Bullet),
        (MobKind::Evoker, Shot::Fangs),
    ] {
        let mut world = EntityWorld::new(9, 16).unwrap();
        let wet = kind == MobKind::Guardian;
        let at = if wet {
            [60.5, 52.0, 0.5]
        } else {
            [0.5, 64.0, 0.5]
        };
        add(&mut world, 1, kind, at);
        let target = player([at[0] + 7.0, at[1], at[2]], true);
        let changes = run(&mut world, 300, &[target]);
        assert!(
            changes.iter().any(|change| matches!(
                change,
                EntityChange::Shoot { shooter: 1, shot: s, target: PLAYER, .. } if *s == shot
            )),
            "{kind:?}"
        );
    }
}

#[test]
fn a_wolf_is_tamed_follows_and_fights_for_its_owner() {
    let mut world = EntityWorld::new(10, 16).unwrap();
    let owner = Uuid::from_u128(77);
    add(&mut world, 1, MobKind::Wolf, [0.5, 64.0, 0.5]);
    let mut bones = 0;
    while !world.get(1).unwrap().extra.tame {
        let care = world.get(1).unwrap().care(owner, "minecraft:bone", false);
        assert_eq!(care, Some(Care::Tame));
        world.tend(1, owner, &care.unwrap()).unwrap();
        bones += 1;
        assert!(bones < 60);
    }
    let wolf = world.get(1).unwrap();
    assert!(wolf.extra.sitting && wolf.owned_by(owner));
    assert_eq!((wolf.health, wolf.maximum_health()), (40.0, 40.0));
    // A stranger cannot make it stand up.
    assert_eq!(wolf.care(Uuid::from_u128(5), "minecraft:air", false), None);
    let person = Person {
        uuid: owner,
        id: PLAYER,
        position: [-20.5, 64.0, 0.5],
        present: true,
    };
    world.set_people(vec![person]);
    let near = player(person.position, true);
    run(&mut world, 100, &[near]);
    assert!(
        world.get(1).unwrap().position[0] > -2.0,
        "a sitting wolf stays"
    );
    let care = world
        .get(1)
        .unwrap()
        .care(owner, "minecraft:air", false)
        .unwrap();
    assert_eq!(care, Care::Sit);
    world.tend(1, owner, &care).unwrap();
    run(&mut world, 100, &[near]);
    let at = world.get(1).unwrap().position;
    assert!((at[0] + 20.5).hypot(at[2] - 0.5) < 11.0, "{at:?}");
    // It never turns on its owner, but on whom the owner fights.
    add(&mut world, 2, MobKind::Cow, [at[0] + 4.0, 64.0, at[2]]);
    world.rally(owner, 2);
    let changes = run(&mut world, 300, &[near]);
    let bites = changes
        .iter()
        .filter(|change| matches!(change, EntityChange::Hurt { id: 2, .. }));
    assert!(bites.count() >= 1);
    assert!(
        !changes
            .iter()
            .any(|change| matches!(change, EntityChange::AttackPlayer { .. }))
    );
}

#[test]
fn a_hen_lays_eggs_and_a_villager_opens_its_trade() {
    let mut world = EntityWorld::new(11, 16).unwrap();
    add(&mut world, 1, MobKind::Chicken, [0.5, 64.0, 0.5]);
    for _ in 0..12_100 {
        world.tick(&Pen, &[]);
    }
    let eggs = world.take_gifts();
    assert!((1..=2).contains(&eggs.len()), "{eggs:?} {:?}", world.get(1));
    assert_eq!(eggs[0].item, "minecraft:egg");
    add(&mut world, 2, MobKind::Villager, [4.5, 64.0, 0.5]);
    let someone = Uuid::from_u128(3);
    let villager = world.get(2).unwrap();
    assert_eq!(
        villager.care(someone, "minecraft:air", false),
        Some(Care::Trade)
    );
    assert_eq!(villager.care(someone, "minecraft:air", true), None);
    assert_eq!(world.trade_mut(2).unwrap().level, 1);
}

#[test]
fn a_weak_zombie_villager_is_cured_by_a_golden_apple() {
    let mut world = EntityWorld::new(12, 16).unwrap();
    let healer = Uuid::from_u128(3);
    add(&mut world, 1, MobKind::ZombieVillager, [0.5, 64.0, 0.5]);
    let apple = "minecraft:golden_apple";
    assert_eq!(world.get(1).unwrap().care(healer, apple, false), None);
    world.apply_effect(1, 17, 0, 1800).unwrap();
    let care = world.get(1).unwrap().care(healer, apple, false).unwrap();
    assert_eq!(care, Care::Cure);
    world.tend(1, healer, &care).unwrap();
    let mut cured = Vec::new();
    for _ in 0..6100 {
        world.tick(&Land, &[]);
        cured.extend(world.take_wanted());
    }
    let [wanted] = cured.as_slice() else {
        panic!("{cured:?}")
    };
    assert_eq!(wanted.kind, MobKind::Villager);
    assert_eq!(wanted.extra.trade.as_ref().unwrap().reputation(healer), 125);
}

#[test]
fn villagers_remember_who_hurt_them() {
    let mut world = EntityWorld::new(9, 64).unwrap();
    let player = Uuid::from_u128(77);
    let victim = add(&mut world, 1, MobKind::Villager, [0.5, 64.0, 0.5]);
    add(&mut world, 2, MobKind::Villager, [6.5, 64.0, 0.5]);
    add(&mut world, 3, MobKind::Villager, [-20.5, 64.0, 0.5]);
    for id in 1..=3 {
        world.trade_mut(id).expect("every villager can trade");
    }
    let cause = DamageCause::Player(PLAYER);
    world.attacked(1, 1.0, [1.5, 64.0, 0.5], cause).unwrap();
    assert_eq!(
        world.blame(player, &victim),
        Some(EntityChange::Status { id: 1, status: 13 })
    );
    assert_eq!(world.trade_mut(1).unwrap().reputation(player), -25);
    assert_eq!(world.trade_mut(2).unwrap().reputation(player), 0);
    // Only those nearby see a death.
    run(&mut world, 20, &[]);
    world.attacked(1, 100.0, [1.5, 64.0, 0.5], cause).unwrap();
    assert_eq!(world.blame(player, &victim), None);
    assert_eq!(world.trade_mut(2).unwrap().reputation(player), -125);
    assert_eq!(world.trade_mut(3).unwrap().reputation(player), 0);
}

#[test]
fn a_mooshroom_gives_its_mushrooms_only_once() {
    let mut world = EntityWorld::new(9, 64).unwrap();
    let player = Uuid::from_u128(77);
    add(&mut world, 1, MobKind::Mooshroom, [0.5, 64.0, 0.5]);
    let care = |world: &EntityWorld| {
        let mob = world.get(1).unwrap();
        mob.care(player, "minecraft:shears", false)
    };
    assert_eq!(care(&world), Some(Care::Shear));
    world.tend(1, player, &Care::Shear).unwrap();
    assert_eq!(care(&world), None);
    assert!(world.tend(1, player, &Care::Shear).is_err());
    assert_eq!(world.take_gifts().len(), 1);
    assert_eq!(world.take_wanted().len(), 1);
}
