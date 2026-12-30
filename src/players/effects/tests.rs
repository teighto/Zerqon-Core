use super::*;
use zerqon_protocol::codec::get_varint;

fn effect(id: u8, amplifier: u8, ticks: i32) -> Effect {
    Effect {
        id,
        amplifier,
        ticks,
        flags: 6,
    }
}

fn player(
    health: f32,
    initial: &[Effect],
) -> (Arc<Players>, PlayerHandle, mpsc::Receiver<PacketBatch>) {
    let players = Players::new(1, 32.0, 159, Arc::default());
    let (tx, rx) = mpsc::channel(64);
    let handle = players
        .reserve(
            crate::players::Identity {
                uuid: Uuid::from_u128(42),
                name: "PotionTester".into(),
                properties: vec![],
            },
            tx,
            watch::channel(false).0,
        )
        .unwrap();
    handle.initialize_game_mode(GameMode::Survival).unwrap();
    handle.restore_health(health, Default::default()).unwrap();
    let mut effects = Effects::default();
    for &e in initial {
        effects.add(e)
    }
    handle.restore_effects(effects).unwrap();
    handle.activate().unwrap();
    (players, handle, rx)
}

fn ids(rx: &mut mpsc::Receiver<PacketBatch>) -> Vec<i32> {
    let mut out = vec![];
    while let Ok(batch) = rx.try_recv() {
        for packet in batch.wire_packets() {
            out.push(get_varint(&mut packet.as_ref()).unwrap());
        }
    }
    out
}

#[test]
fn creative_skips_clean_samples_but_keeps_void_and_survival_resets() {
    let (players, handle, _) = player(20., &[]);
    let uuid = handle.uuid;
    assert_eq!(players.environment_targets().unwrap().len(), 1);
    {
        let mut inner = players.inner.lock().unwrap();
        let p = inner.get_mut(&uuid).unwrap();
        p.game_mode = GameMode::Creative;
        p.air = 40;
        p.air_shown = 40;
        p.fire_ticks = 150;
        p.flags_shown = 1;
    }
    assert_eq!(players.environment_targets().unwrap().len(), 1);
    players
        .environment_tick(&[(uuid, handle.id(), Surroundings::default())])
        .unwrap();
    assert!(players.environment_targets().unwrap().is_empty());
    handle
        .move_to(Position {
            xyz: [0., -180., 0.],
            ..Default::default()
        })
        .unwrap();
    assert_eq!(players.environment_targets().unwrap().len(), 1);
}

#[test]
fn short_strong_speed_expires_into_the_remaining_weaker_layer() {
    let (players, handle, mut rx) = player(20.0, &[effect(0, 0, 4), effect(0, 1, 1)]);
    assert_eq!(ids(&mut rx), [135, 134]);
    players.hunger_tick().unwrap();
    assert_eq!(ids(&mut rx), [135, 134]);
    let location = players.saved_location(handle.uuid, handle.id()).unwrap();
    assert_eq!(location.effects.layers, [effect(0, 0, 3)]);
    for _ in 0..3 {
        players.hunger_tick().unwrap();
    }
    assert_eq!(ids(&mut rx), [79, 134]);
    assert!(
        players
            .saved_location(handle.uuid, handle.id())
            .unwrap()
            .effects
            .empty()
    );
}

#[test]
fn timed_protection_against_water_lava_and_falls_actually_expires() {
    let (players, handle, _rx) = player(
        20.0,
        &[effect(11, 0, 1), effect(12, 0, 1), effect(27, 0, 1)],
    );
    let sample = [(
        handle.uuid,
        handle.id(),
        Surroundings {
            in_lava: true,
            eyes_in_water: true,
            ..Default::default()
        },
    )];
    players.environment_tick(&sample).unwrap();
    let blocks = zerqon_blocks::Catalog::embedded().unwrap();
    let stone = blocks
        .resolve("minecraft:stone", &Default::default())
        .unwrap();
    let fall = || {
        let stone = blocks.state(stone).unwrap();
        players.fall_damage(handle.uuid, stone, 11.0).unwrap()
    };
    assert_eq!(fall(), 0.0);
    assert_eq!(handle.health().unwrap(), 20.0);
    assert_eq!(players.inner.lock().unwrap()[&handle.uuid].air, 300);
    players.hunger_tick().unwrap();
    players.environment_tick(&sample).unwrap();
    assert_eq!(fall(), 8.0);
    assert_eq!(handle.health().unwrap(), 16.0);
    assert_eq!(players.inner.lock().unwrap()[&handle.uuid].air, 299);
}

#[test]
fn poison_stops_at_one_hp_and_regeneration_heals_on_schedule() {
    let (players, handle, _rx) = player(1.5, &[effect(18, 0, 25), effect(9, 0, 51)]);
    players.hunger_tick().unwrap();
    assert_eq!(handle.health().unwrap(), 1.0);
    players.hunger_tick().unwrap();
    assert_eq!(handle.health().unwrap(), 2.0);
}

#[test]
fn absorbed_damage_is_spent_after_resistance_and_not_refilled_by_relogin() {
    let mut state = Effects::default();
    for e in [
        effect(4, 1, -1),
        effect(10, 0, 30),
        effect(17, 0, 30),
        effect(21, 0, 200),
    ] {
        state.add(e);
    }
    let mut sheet = Sheet::default();
    state.modify(&mut sheet);
    assert_eq!(sheet.value(a::ATTACK_DAMAGE), 1.0 + 6.0 - 4.0);
    assert_eq!(state.reduce(2.5), 0.);
    assert_eq!(state.absorption, 2.);
    let mut restored: Effects =
        serde_json::from_slice(&serde_json::to_vec(&state).unwrap()).unwrap();
    assert!(restored.valid());
    assert_eq!(restored.reduce(5.), 2.);
    assert_eq!(restored.absorption, 0.);
}

#[test]
fn invalid_saved_states_are_rejected_and_old_saves_have_no_effects() {
    let old: crate::player_record::SavedLocation =
        serde_json::from_str(r#"{"xyz":[0,64,0],"yaw":0,"pitch":0,"health":20}"#).unwrap();
    assert!(old.effects.empty());
    assert!(!serde_json::to_string(&old).unwrap().contains("effects"));
    for e in [
        effect(0, 1, 0),
        effect(40, 1, 20),
        effect(7, 2, -2),
        effect(5, 1, 100),
    ] {
        assert!(
            !Effects {
                layers: vec![e],
                absorption: 0.
            }
            .valid()
        );
    }
    let mut state = Effects::default();
    for i in 0..=255 {
        state.add(effect(1, i, 256 - i32::from(i)));
        assert!(state.valid());
    }
    assert_eq!(state.layers.len(), 4);
    assert_eq!(state.find(1).unwrap().amplifier, 255);
}

#[test]
#[ignore = "uses prepared 26.3 item data"]
fn all_regular_potions_apply_and_milk_clears_their_effects() {
    use zerqon_inventory::{PotionContents, ValidatedPatch};
    let catalog = ItemCatalog::load(
        &std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join(".cache/vanilla/26.3"),
    )
    .unwrap();
    let item = catalog.item_id("minecraft:potion").unwrap();
    let milk = ItemStack::new(
        catalog.item_id("minecraft:milk_bucket").unwrap(),
        1,
        Default::default(),
    )
    .unwrap();
    let id = catalog.component_id("minecraft:potion_contents").unwrap();
    assert_eq!(
        catalog.food(item).unwrap().remainder,
        catalog.item_id("minecraft:glass_bottle")
    );
    assert_eq!(
        catalog.food(milk.item()).unwrap().remainder,
        catalog.item_id("minecraft:bucket")
    );
    let (players, handle, _) = player(10., &[]);
    for base in 0..46 {
        let mut current = players.saved_location(handle.uuid, handle.id()).unwrap();
        let data = ComponentValue::PotionContents(PotionContents {
            potion: Some(base),
            color: None,
            effects: vec![],
            custom_name: None,
        });
        let stack = ItemStack::new(
            item,
            1,
            ValidatedPatch::new([(id, data)].into(), Default::default(), &catalog).unwrap(),
        )
        .unwrap();
        current.consume(&catalog, &stack, false).unwrap();
        assert!(current.effects.valid());
        match base {
            0..=3 => assert!(current.effects.empty()),
            24 => assert_eq!(current.health, 14.),
            25 => assert_eq!(current.health, 18.),
            26 => assert_eq!(current.health, 4.),
            27 => assert_eq!(current.health, 0.),
            19..=21 => assert_eq!(current.effects.layers.len(), 2),
            _ => assert_eq!(current.effects.layers.len(), 1),
        }
        current.consume(&catalog, &milk, false).unwrap();
        assert!(current.effects.empty());
    }
}
