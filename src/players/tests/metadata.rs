use super::*;

fn metadata(packets: &[Bytes], id: i32) -> Vec<&[u8]> {
    packets
        .iter()
        .filter_map(|packet| {
            let mut view = packet.as_ref();
            if get_varint(&mut view).unwrap() == 101 && get_varint(&mut view).unwrap() == id {
                Some(view)
            } else {
                None
            }
        })
        .collect()
}

fn position(x: f64) -> Position {
    Position {
        xyz: [x, 64., 0.5],
        ..Position::default()
    }
}

fn assert_hit(packets: &[Bytes], victim: i32, health: f32, knockback: bool) {
    assert_eq!(packets.len(), if knockback { 3 } else { 2 });
    assert_eq!(packets[0], entity_packets::mob_health(victim, health));
    // The test process can run before the optional game registries load.
    // Both the damage event and fallback hurt animation carry the victim ID.
    let mut hurt = packets[1].as_ref();
    assert!(matches!(get_varint(&mut hurt).unwrap(), 25 | 43));
    assert_eq!(get_varint(&mut hurt).unwrap(), victim);
    if knockback {
        let mut motion = packets[2].as_ref();
        assert_eq!(get_varint(&mut motion).unwrap(), 103);
        assert_eq!(get_varint(&mut motion).unwrap(), victim);
    }
}

#[test]
fn mob_attacks_and_direct_damage_stay_in_the_victims_dimension() {
    let players = Players::new(3, 128., 159, Arc::new(EntityIds::default()));
    let (victim, _own, _) = connect(&players, 1, "Victim");
    let (local, mut near, _) = connect(&players, 2, "Near");
    let (other, elsewhere, _) = connect(&players, 3, "Other");
    victim.initialize_game_mode(GameMode::Survival).unwrap();
    other.set_dimension(Dimension::End).unwrap();
    for handle in [&victim, &local, &other] {
        handle.activate().unwrap();
    }
    assert!(
        !players
            .damage(victim.uuid, 1., "Fell", "minecraft:fall", true)
            .unwrap()
    );
    assert_eq!(victim.health().unwrap(), 19.);
    assert_hit(&drain(&mut near), victim.id(), 19., false);
    assert!(elsewhere.is_empty());
    players
        .mob_attack(victim.id(), [1., 64., 0.5], 3., (11, "Zombie", false))
        .unwrap();
    assert!(victim.health().unwrap() < 19.);
    assert_hit(
        &drain(&mut near),
        victim.id(),
        victim.health().unwrap(),
        true,
    );
    assert!(elsewhere.is_empty());
}

#[tokio::test]
#[ignore = "requires prepared official Minecraft 26.3 data"]
async fn blast_damage_and_knockback_only_reach_observers_in_the_same_dimension() {
    let directory = tempfile::tempdir().unwrap();
    crate::config::initialize(directory.path()).unwrap();
    let (shutdown, _) = watch::channel(false);
    let state = crate::runtime::State::new(
        directory.path(),
        crate::config::Properties::parse("online-mode=false\nview-distance=1\nlevel-type=flat\n")
            .unwrap(),
        crate::config::Settings {
            data_directory: std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
                .join(".cache/vanilla/26.3")
                .to_string_lossy()
                .into_owned(),
            spawn_mobs: false,
            java_plugins: false,
            update_check: false,
            world_threads: 1,
            ..Default::default()
        },
        false,
        shutdown,
        None,
    )
    .await
    .unwrap();
    let (victim, _own, _) = connect(&state.players, 1, "Victim");
    let (local, mut near, _) = connect(&state.players, 2, "Near");
    let (other, elsewhere, _) = connect(&state.players, 3, "Other");
    victim.initialize_game_mode(GameMode::Survival).unwrap();
    other.set_dimension(Dimension::Nether).unwrap();
    for handle in [&victim, &local, &other] {
        handle.activate().unwrap();
    }
    let world = state.world.as_ref().unwrap();
    let blast = crate::blast_damage::BlastDamage::new(
        Arc::clone(world),
        world.players.clone(),
        None,
        Arc::clone(state.blocks.as_ref().unwrap()),
        Arc::clone(&state.gameplay),
    );
    let prepared = blast
        .prepare_reaching([7.5, 64., 0.5], 8.0, false)
        .await
        .unwrap();
    blast.apply(prepared).await.unwrap();
    assert!((0.0..20.0).contains(&victim.health().unwrap()));
    assert_hit(
        &drain(&mut near),
        victim.id(),
        victim.health().unwrap(),
        true,
    );
    assert!(elsewhere.is_empty());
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

#[test]
fn movement_and_item_use_only_reach_visible_players_in_the_same_dimension() {
    let players = Players::new(4, 128., 159, Arc::new(EntityIds::default()));
    let (actor, mut own, _) = connect(&players, 1, "Actor");
    let (edge, mut near, _) = connect(&players, 2, "Near");
    let (far, mut distant, _) = connect(&players, 3, "Far");
    let (nether, mut elsewhere, _) = connect(&players, 4, "Nether");
    edge.move_to(position(128.5)).unwrap();
    far.move_to(position(128.501)).unwrap();
    nether.set_dimension(Dimension::Nether).unwrap();
    for handle in [&actor, &edge, &far, &nether] {
        handle.activate().unwrap();
    }
    players.tracking_tick().unwrap();
    for rx in [&mut own, &mut near, &mut distant, &mut elsewhere] {
        drain(rx);
    }
    for (input, shared, pose, hand) in [(32 | 64, 10, 5, 1), (0, 0, 0, 0)] {
        actor.set_movement_input(input).unwrap();
        players.set_use_flags(actor.uuid, actor.id(), hand).unwrap();
        let packets = drain(&mut near);
        assert_eq!(
            metadata(&packets, actor.id()),
            [
                &[0, 0, shared, 255][..],
                &[6, 20, pose, 255],
                &[8, 0, hand, 255]
            ]
        );
        assert_eq!(
            drain(&mut own),
            [entity_packets::using_item(actor.id(), hand)]
        );
        assert!(distant.is_empty());
        assert!(elsewhere.is_empty());
    }
}

#[test]
fn returning_observer_receives_current_fire_sprint_crouch_and_use_flags_on_spawn() {
    let players = Players::new(2, 128., 159, Arc::new(EntityIds::default()));
    let (actor, mut own, _) = connect(&players, 1, "Actor");
    let (viewer, mut rx, _) = connect(&players, 2, "Viewer");
    actor.initialize_game_mode(GameMode::Survival).unwrap();
    actor.activate().unwrap();
    viewer.move_to(position(160.)).unwrap();
    viewer.activate().unwrap();
    players.tracking_tick().unwrap();
    drain(&mut rx);
    drain(&mut own);

    actor.set_movement_input(32 | 64).unwrap();
    players.set_use_flags(actor.uuid, actor.id(), 3).unwrap();
    players
        .environment_tick(&[(
            actor.uuid,
            actor.id(),
            Surroundings {
                fire: 1,
                ..Default::default()
            },
        )])
        .unwrap();
    assert!(rx.is_empty());
    for _ in 0..2 {
        viewer.move_to(position(-127.5)).unwrap();
        players.tracking_tick().unwrap();
        let packets = drain(&mut rx);
        assert_eq!(packets[0][0], 1, "spawn precedes metadata");
        let entries = metadata(&packets, actor.id());
        assert!(entries.contains(&&[0, 0, 11, 255][..]));
        assert!(entries.contains(&&[6, 20, 5, 255][..]));
        assert!(entries.contains(&&[8, 0, 3, 255][..]));
        viewer.move_to(position(160.)).unwrap();
        players.tracking_tick().unwrap();
        assert_eq!(
            drain(&mut rx),
            [entity_packets::remove_entities(&[actor.id()])]
        );
    }
}

#[test]
fn sleep_pose_takes_priority_over_crouch_until_wake_up() {
    let players = Players::new(3, 128., 159, Arc::new(EntityIds::default()));
    let (actor, _own, _) = connect(&players, 1, "Actor");
    let (viewer, mut rx, _) = connect(&players, 2, "Viewer");
    actor.activate().unwrap();
    viewer.activate().unwrap();
    players.tracking_tick().unwrap();
    drain(&mut rx);
    let bed = Some([0, 64, 0]);
    players.sleep_pose(actor.uuid, actor.id(), bed).unwrap();
    assert_eq!(
        drain(&mut rx),
        [entity_packets::sleep_pose(actor.id(), bed)]
    );
    actor.set_movement_input(32).unwrap();
    assert_eq!(metadata(&drain(&mut rx), actor.id()), [&[0, 0, 2, 255][..]]);
    let (late, mut newcomer, _) = connect(&players, 3, "Late");
    late.activate().unwrap();
    players.tracking_tick().unwrap();
    let packets = drain(&mut newcomer);
    let entries = metadata(&packets, actor.id());
    assert!(entries.contains(&&[0, 0, 2, 255][..]));
    let poses: Vec<_> = entries.iter().filter(|entry| entry[0] == 6).collect();
    assert_eq!(poses.len(), 1);
    assert_eq!(poses[0][2], 2);
    drain(&mut rx);
    players.sleep_pose(actor.uuid, actor.id(), None).unwrap();
    let wake = drain(&mut rx);
    assert_eq!(wake[0], entity_packets::sleep_pose(actor.id(), None));
    assert_eq!(
        metadata(&wake, actor.id()).last().copied(),
        Some(&[6, 20, 5, 255][..])
    );
}
