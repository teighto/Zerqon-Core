use std::time::Instant;
use uuid::Uuid;
use zerqon_entities::{EntityWorld, MobKind, PlayerTarget, WorldQuery};

struct Floor;
impl WorldQuery for Floor {
    fn block_solid(&self, _: i32, y: i32, _: i32) -> bool {
        y < 64
    }

    fn surface_y(&self, _: i32, _: i32) -> Option<i32> {
        Some(64)
    }
}

#[test]
#[ignore = "manual release timing of the entity tick, without world I/O or networking"]
fn measure_entity_navigation() {
    for count in [100, 500, 1000, 5000, 10_000] {
        let mut world = EntityWorld::new(12345, count).unwrap();
        let side = (count as f64).sqrt().ceil() as usize;
        let mut players = Vec::new();
        for index in 0..count {
            let x = index % side;
            let z = index / side;
            let position = [x as f64 * 2.0 + 0.5, 64.0, z as f64 * 2.0 + 0.5];
            if x.is_multiple_of(16) && z.is_multiple_of(16) {
                players.push(PlayerTarget {
                    id: 20_000 + index as i32,
                    position: [position[0] + 16., 64., position[2] + 16.],
                    attackable: true,
                });
            }
            world
                .spawn(
                    index as i32 + 1,
                    Uuid::from_u128(index as u128 + 1),
                    if index % 3 == 0 {
                        MobKind::Zombie
                    } else {
                        MobKind::Pig
                    },
                    position,
                    &Floor,
                )
                .unwrap();
        }
        for _ in 0..20 {
            world.tick(&Floor, &players);
        }
        let mut samples = Vec::new();
        for _ in 0..100 {
            let start = Instant::now();
            std::hint::black_box(world.tick(&Floor, &players));
            samples.push(start.elapsed().as_secs_f64() * 1000.);
        }
        let mean = samples.iter().sum::<f64>() / samples.len() as f64;
        samples.sort_by(f64::total_cmp);
        assert_eq!(world.len(), count);
        let engaged = world.entities().filter(|mob| mob.aggressive).count();
        let moved = world
            .entities()
            .filter(|mob| {
                let index = mob.id as usize - 1;
                let x = (index % side) as f64 * 2.0 + 0.5;
                let z = (index / side) as f64 * 2.0 + 0.5;
                (x - mob.position[0]).hypot(z - mob.position[2]) > 1.0
            })
            .count();
        assert!(engaged > 0 && moved > 0);
        println!(
            "entities={count} players={} mean_ms={mean:.3} p50_ms={:.3} p95_ms={:.3} p99_ms={:.3} engaged={engaged} moved_gt1={moved}",
            players.len(),
            samples[49],
            samples[94],
            samples[98],
        );
    }
}
