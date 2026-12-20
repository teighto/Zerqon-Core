use super::*;
use crate::edit_packets::block_change;

#[test]
fn bed_pose_stays_in_the_sleepers_dimension() {
    let players = Players::new(2, 16.0, 159, Arc::new(EntityIds::default()));
    let (one, mut local, _) = connect(&players, 1, "Local");
    let (two, mut other_world, _) = connect(&players, 2, "Nether");
    one.activate().unwrap();
    two.set_dimension(Dimension::Nether).unwrap();
    two.activate().unwrap();
    players
        .sleep_pose(Uuid::from_u128(1), one.id(), Some([0, 64, 0]))
        .unwrap();
    assert_eq!(drain(&mut local).len(), 1);
    assert!(other_world.try_recv().is_err());
    let world = WorldPlayers::new(players, Dimension::Overworld);
    assert_eq!(world.living_count().unwrap(), 1);
    assert_eq!(world.simulation_centers().unwrap(), [(0, 0)]);
}

#[test]
fn movement_keeps_old_chunk_view_until_the_next_batch_begins() {
    let players = Players::new(1, 16.0, 159, Arc::new(EntityIds::default()));
    let (viewer, mut rx, _) = connect(&players, 1, "Traveller");
    viewer.activate().unwrap();
    let world = WorldPlayers::new(players, Dimension::Overworld);
    viewer
        .move_to(Position {
            xyz: [-160.5, 65.0, 0.5],
            ..Position::default()
        })
        .unwrap();
    let old = block_change([31, 65, 16], 1);
    let new = block_change([-192, 65, 0], 1);
    let changes = [old.clone(), new.clone()];
    assert_eq!(world.chunk_centers().unwrap(), [(0, 0)]);
    assert_eq!(world.simulation_centers().unwrap(), [(-11, 0)]);
    world.send_chunk_updates(&changes).unwrap();
    assert_eq!(drain(&mut rx), [old.1]);
    viewer.begin_chunk_view((-11, 0)).unwrap();
    assert_eq!(world.chunk_centers().unwrap(), [(-11, 0)]);
    world.send_chunk_updates(&changes).unwrap();
    assert_eq!(drain(&mut rx), [new.1]);
}

#[test]
#[ignore = "run in release mode with --ignored --nocapture"]
fn benchmark_chunk_update_fanout() {
    const COUNT: usize = 1000;
    const ROUNDS: usize = 100;
    let players = Players::new(COUNT, 64.0, 159, Arc::new(EntityIds::default()));
    let mut peers: Vec<_> = (0..COUNT)
        .map(|id| {
            let peer = connect(&players, id as u128 + 1, &format!("Observer{id}"));
            peer.0.activate().unwrap();
            peer
        })
        .collect();
    let world = WorldPlayers::new(players, Dimension::Overworld);
    let updates = [block_change([1, 64, 1], 1)];
    for spread in [false, true] {
        for (i, (player, _, _)) in peers.iter().enumerate() {
            player
                .begin_chunk_view((if spread { i as i32 * 16 } else { 0 }, 0))
                .unwrap();
        }
        for filtered in [false, true] {
            let mut elapsed = std::time::Duration::ZERO;
            let mut deliveries = 0;
            for _ in 0..ROUNDS {
                let start = std::time::Instant::now();
                if filtered {
                    world.send_chunk_updates(&updates).unwrap();
                } else {
                    world.broadcast(updates[0].1.clone()).unwrap();
                }
                elapsed += start.elapsed();
                for (_, receiver, disconnected) in &mut peers {
                    assert!(!*disconnected.borrow());
                    if let Ok(batch) = receiver.try_recv() {
                        assert_eq!(&batch[..], std::slice::from_ref(&updates[0].1));
                        deliveries += 1;
                    }
                }
            }
            assert_eq!(
                deliveries,
                ROUNDS * if filtered && spread { 1 } else { COUNT }
            );
            println!(
                "spread={spread} filtered={filtered} rounds={ROUNDS} deliveries={deliveries} send_us={}",
                elapsed.as_micros()
            );
        }
    }
}
