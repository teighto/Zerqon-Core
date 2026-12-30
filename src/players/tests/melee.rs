use super::*;

struct Terrain {
    wall: bool,
}

impl zerqon_entities::WorldQuery for Terrain {
    fn block_solid(&self, x: i32, _: i32, _: i32) -> bool {
        self.wall && x == 1
    }

    fn surface_y(&self, _: i32, _: i32) -> Option<i32> {
        None
    }
}

const AIR: Terrain = Terrain { wall: false };
const WALL: Terrain = Terrain { wall: true };

#[test]
fn jumping_up_is_not_a_critical_hit_and_only_the_falling_part_counts() {
    for (falling, expected) in [(false, 16.0), (true, 14.0)] {
        let (_players, (attacker, _a, _), (victim, _b, _)) = duel(GameMode::Survival);
        place(&victim, 1.5, 64.);
        for y in [65., if falling { 64.75 } else { 65.25 }] {
            attacker
                .move_to(Position {
                    xyz: [0.5, y, 0.5],
                    on_ground: false,
                    ..Default::default()
                })
                .unwrap();
        }
        assert_eq!(attack(&attacker, &victim), Some(true));
        assert_eq!(victim.health().unwrap(), expected);
    }
}

fn duel(mode: GameMode) -> (Arc<Players>, Peer, Peer) {
    let players = Players::new(2, 128., 159, Arc::new(EntityIds::default()));
    let attacker = connect(&players, 1, "Attacker");
    let victim = connect(&players, 2, "Victim");
    attacker.0.initialize_game_mode(mode).unwrap();
    victim.0.initialize_game_mode(GameMode::Survival).unwrap();
    // A wooden sword.
    let mut sheet = Sheet::new(&Default::default(), mode == GameMode::Creative);
    let sword = Modifier::new("minecraft:base_attack_damage", 3.0, Operation::AddValue);
    sheet.add(a::ATTACK_DAMAGE, sword);
    let source = (attacker.0.uuid, attacker.0.id());
    players
        .set_armor(source.0, source.1, ArmorStats::default(), sheet)
        .unwrap();
    attacker.0.activate().unwrap();
    victim.0.activate().unwrap();
    (players, attacker, victim)
}

fn place(player: &PlayerHandle, x: f64, y: f64) {
    player
        .move_to(Position {
            xyz: [x, y, 0.5],
            ..Position::default()
        })
        .unwrap();
}

fn attack(attacker: &PlayerHandle, victim: &PlayerHandle) -> Option<bool> {
    attacker
        .players
        .attack_player((attacker.uuid, attacker.id()), victim.id(), true, &AIR)
        .unwrap()
}

#[test]
fn combat_pose_tracks_the_live_session_mode_and_eye_height() {
    let players = Players::new(1, 128., 159, Arc::new(EntityIds::default()));
    let (player, _packets, _) = connect(&players, 1, "Attacker");
    let pose = || players.combat_pose(player.uuid, player.id()).unwrap();
    assert_eq!(pose(), None);
    player.activate().unwrap();
    assert_eq!(
        players.combat_pose(player.uuid, player.id() + 1).unwrap(),
        None
    );
    assert_eq!(
        pose(),
        Some((
            GameMode::Creative,
            [0.5, 64.0 + f64::from(1.62_f32), 0.5],
            // The longer reach comes with the equipment.
            3.0
        ))
    );
    players
        .change_game_mode(player.uuid, player.id(), GameMode::Survival)
        .unwrap();
    player.set_movement_input(32).unwrap();
    assert_eq!(
        pose(),
        Some((
            GameMode::Survival,
            [0.5, 64.0 + f64::from(1.27_f32), 0.5],
            3.0
        ))
    );
    players
        .sleep_pose(player.uuid, player.id(), Some([0, 64, 0]))
        .unwrap();
    assert_eq!(pose(), None);
    players.sleep_pose(player.uuid, player.id(), None).unwrap();
    players
        .damage(player.uuid, 20., "Fell", "minecraft:fall", true)
        .unwrap();
    assert_eq!(pose(), None);
}

#[test]
fn reach_ends_at_the_near_face_of_the_victim_in_each_mode() {
    for (mode, reach) in [(GameMode::Survival, 3.0), (GameMode::Creative, 5.0)] {
        let (_, (attacker, _, _), (victim, _, _)) = duel(mode);
        let edge = 0.5 + reach + f64::from(0.3_f32);
        place(&victim, edge + 0.0001, 64.);
        assert_eq!(attack(&attacker, &victim), Some(false));
        assert_eq!(victim.health().unwrap(), 20.0);
        place(&victim, edge, 64.);
        assert_eq!(attack(&attacker, &victim), Some(true));
        assert_eq!(victim.health().unwrap(), 16.0);
    }
}

#[test]
fn crouching_changes_both_the_attackers_eyes_and_the_victims_height() {
    for (attacker_crouches, y) in [(true, 68.5), (false, 61.0)] {
        let (_, (attacker, _, _), (victim, _, _)) = duel(GameMode::Survival);
        place(&victim, 0.5, y);
        let crouching = if attacker_crouches {
            &attacker
        } else {
            &victim
        };
        crouching.set_movement_input(32).unwrap();
        assert_eq!(attack(&attacker, &victim), Some(false));
        crouching.set_movement_input(0).unwrap();
        assert_eq!(attack(&attacker, &victim), Some(true));
    }
}

#[test]
fn sleeping_target_uses_the_bed_pose_even_if_sneaking() {
    let (players, (attacker, _, _), (victim, _, _)) = duel(GameMode::Survival);
    place(&victim, 3.7, 65.5);
    victim.set_movement_input(32).unwrap();
    players
        .sleep_pose(victim.uuid, victim.id(), Some([3, 65, 0]))
        .unwrap();
    assert_eq!(attack(&attacker, &victim), Some(false));
    players.sleep_pose(victim.uuid, victim.id(), None).unwrap();
    assert_eq!(attack(&attacker, &victim), Some(true));
}

#[test]
fn denied_hits_do_not_change_health_armor_packets_or_attack_cooldown() {
    let (players, (attacker, mut own, _), (victim, mut incoming, _)) = duel(GameMode::Survival);
    let source = (attacker.uuid, attacker.id());
    let target = victim.id();
    place(&victim, 2.5, 64.);
    players
        .set_armor(
            victim.uuid,
            target,
            ArmorStats {
                worn: true,
                ..Default::default()
            },
            Sheet::default(),
        )
        .unwrap();
    let hit =
        |target, pvp, world: &Terrain| players.attack_player(source, target, pvp, world).unwrap();
    assert_eq!(hit(target + 1, true, &AIR), None);
    assert_eq!(hit(attacker.id(), true, &AIR), Some(false));
    assert_eq!(hit(target, false, &AIR), Some(false));
    victim.set_dimension(Dimension::End).unwrap();
    assert_eq!(hit(target, true, &AIR), Some(false));
    victim.set_dimension(Dimension::Overworld).unwrap();
    assert_eq!(hit(target, true, &WALL), Some(false));
    assert!(
        players.inner.lock().unwrap()[&attacker.uuid]
            .last_attack
            .is_none()
    );
    assert_eq!(victim.health().unwrap(), 20.);
    assert!(players.take_armor_wear().unwrap().is_empty());
    assert!(drain(&mut incoming).is_empty());
    assert!(drain(&mut own).is_empty());

    assert_eq!(hit(target, true, &AIR), Some(true));
    assert_eq!(victim.health().unwrap(), 16.);
    assert_eq!(
        players.take_armor_wear().unwrap(),
        [(victim.uuid, target, 1)]
    );
    assert!(!drain(&mut incoming).is_empty());
    assert!(!drain(&mut own).is_empty());
    assert!(
        players.inner.lock().unwrap()[&attacker.uuid]
            .last_attack
            .is_some()
    );
}
