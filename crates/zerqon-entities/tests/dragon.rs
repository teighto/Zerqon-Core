//! Flights of the ender dragon over a flat island.
use uuid::Uuid;
use zerqon_entities::dragon::{Den, Phase};
use zerqon_entities::{
    DamageCause, EntityChange, EntityWorld, MobKind, PlayerTarget, RemovalReason, Shot, Weapon,
    WorldQuery,
};

struct Island;
impl WorldQuery for Island {
    fn block_solid(&self, _: i32, y: i32, _: i32) -> bool {
        y < 64
    }
    fn surface_y(&self, _: i32, _: i32) -> Option<i32> {
        Some(64)
    }
}

const ID: i32 = 100;

fn arena(guards: u32) -> EntityWorld {
    let mut world = EntityWorld::new(7, 50).unwrap();
    let uuid = Uuid::from_u128(5);
    world
        .spawn(ID, uuid, MobKind::EnderDragon, [0.0, 128.0, 0.0], &Island)
        .unwrap();
    world.set_den(Den {
        master: Some(uuid),
        guards,
        crystals: Vec::new(),
        first: true,
        breaks: true,
        drops: true,
    });
    world.set_dragon_phase(ID, Phase::Holding).unwrap();
    world
}

fn player(position: [f64; 3]) -> PlayerTarget {
    PlayerTarget {
        id: 1,
        position,
        attackable: true,
    }
}

fn phase(world: &EntityWorld) -> u8 {
    world.get(ID).unwrap().extra.phase
}

#[test]
fn it_circles_around_the_towers() {
    let mut world = arena(10);
    let mut far = 0.0_f64;
    let mut quarters = std::collections::BTreeSet::new();
    for _ in 0..4000 {
        world.tick(&Island, &[]);
        let [x, y, z] = world.get(ID).unwrap().position;
        assert!((40.0..160.0).contains(&y), "height {y}");
        assert!(x.hypot(z) < 160.0, "it flew away to {x} {z}");
        far = far.max(x.hypot(z));
        quarters.insert((x > 0.0, z > 0.0));
    }
    assert!(far > 35.0, "it only came {far} blocks far");
    assert_eq!(quarters.len(), 4);
}

#[test]
fn it_spits_fire_lands_and_breathes() {
    let mut world = arena(0);
    let players = [player([8.0, 64.0, 3.0])];
    let mut seen = std::collections::BTreeSet::new();
    let (mut shots, mut clouds) = (0, 0);
    for _ in 0..12_000 {
        for change in world.tick(&Island, &players) {
            match change {
                EntityChange::Shoot { shot, .. } => {
                    assert_eq!(shot, Shot::DragonFireball);
                    shots += 1;
                }
                EntityChange::Breath { at, .. } => {
                    assert_eq!(at[1], 64.0);
                    clouds += 1;
                }
                _ => {}
            }
        }
        seen.insert(phase(&world));
    }
    assert!(shots > 0, "{seen:?}");
    assert!(clouds > 0, "{seen:?}");
    for wanted in 0..=7 {
        assert!(seen.contains(&wanted), "never in phase {wanted}: {seen:?}");
    }
}

#[test]
fn only_players_and_explosions_hurt_it_and_the_head_most() {
    let mut world = arena(0);
    world.tick(&Island, &[]);
    let health = |world: &EntityWorld| world.get(ID).unwrap().health;
    world.hurt(ID, 50.0, DamageCause::Fall).unwrap();
    assert_eq!(health(&world), 200.0);
    let head = world.parts(ID).unwrap()[0].0;
    assert_eq!(head, ID + 1);
    assert_eq!(world.dragon_of(head), Some(ID));
    assert_eq!(world.dragon_of(ID + 8), Some(ID));
    assert_eq!(world.dragon_of(ID + 9), None);
    world.aim_at(ID, ID + 3);
    world.hurt(ID, 8.0, DamageCause::Player(1)).unwrap();
    assert_eq!(health(&world), 197.0);
    for _ in 0..20 {
        world.tick(&Island, &[]);
    }
    world.aim_at(ID, head);
    world.hurt(ID, 8.0, DamageCause::Player(1)).unwrap();
    assert_eq!(health(&world), 189.0);
    // Arrows bounce off while it sits.
    world.set_dragon_phase(ID, Phase::Scanning);
    for _ in 0..20 {
        world.tick(&Island, &[]);
    }
    let bow = Weapon {
        by_player: true,
        ..Weapon::default()
    };
    world.set_weapon(bow);
    world.hurt(ID, 8.0, DamageCause::Arrow).unwrap();
    assert_eq!(health(&world), 189.0);
    // A quarter of its life drives it away.
    world.aim_at(ID, head);
    world.hurt(ID, 51.0, DamageCause::Player(1)).unwrap();
    assert_eq!(phase(&world), Phase::Takeoff as u8);
}

#[test]
fn crystals_heal_it_and_their_end_hurts() {
    let mut world = arena(1);
    let uuid = world.get(ID).unwrap().uuid;
    world.hurt(ID, 100.0, DamageCause::Player(1)).unwrap();
    let before = world.get(ID).unwrap().health;
    let at = world.get(ID).unwrap().position;
    world.set_den(Den {
        master: Some(uuid),
        guards: 1,
        crystals: vec![(500, at)],
        ..Den::default()
    });
    for _ in 0..60 {
        world.tick(&Island, &[]);
    }
    let healed = world.get(ID).unwrap().health;
    assert!(healed > before + 2.0, "{before} -> {healed}");
    let by = Some(player([3.0, 64.0, 3.0]));
    world.crystal_lost(500, by, &Island).unwrap();
    assert_eq!(world.get(ID).unwrap().health, healed - 10.0);
    assert_eq!(phase(&world), Phase::Strafing as u8);
}

#[test]
fn it_dies_over_the_fountain_and_leaves_much_experience() {
    let mut world = arena(0);
    world.tick(&Island, &[]);
    world.aim_at(ID, ID + 1);
    world.hurt(ID, 500.0, DamageCause::Player(1)).unwrap();
    let mob = world.get(ID).unwrap();
    assert_eq!((mob.health, mob.extra.phase), (1.0, Phase::Dying as u8));
    let mut points = 0;
    let mut ticks = 0;
    let mut gone = false;
    while !gone {
        ticks += 1;
        assert!(ticks < 1200, "it never died: {:?}", world.get(ID));
        for change in world.tick(&Island, &[]) {
            if let EntityChange::Removed { id, reason, .. } = change {
                assert_eq!((id, reason), (ID, RemovalReason::Killed));
                gone = true;
            }
        }
        for (at, amount) in world.take_rewards() {
            assert!(at[0].hypot(at[2]) < 12.0);
            points += amount;
        }
        // It survives a restart at any time.
        let snapshot = world.snapshot();
        EntityWorld::restore(snapshot, 50).unwrap();
    }
    assert!(ticks >= 199);
    assert_eq!(points, 12_000);
}
