use crate::game_mode::GameMode;
use zerqon_entities::WorldQuery;

pub(crate) struct Strike {
    pub(crate) strength: f32,
    pub(crate) critical: bool,
    pub(crate) amount: f32,
}

/// One recharge clock per player, shared by attacks on players and mobs.
pub(crate) fn attack_strength(last: Option<u64>, now: u64, speed: f32) -> f32 {
    let Some(last) = last else { return 1.0 };
    ((now.saturating_sub(last) as f32 + 0.5) * speed / 20.0).clamp(0.0, 1.0)
}

/// Java 26.3 ClientboundUpdateAttributesPacket. Set the base and the named
/// equipment modifiers separately, so a client equipment refresh cannot
/// apply the same bonus twice.
pub(crate) fn attributes(id: i32, mode: GameMode, held: Option<&str>) -> Vec<u8> {
    use zerqon_protocol::codec::{put_string, put_varint};
    let mut packet = Vec::with_capacity(150);
    put_varint(134, &mut packet);
    put_varint(id, &mut packet);
    put_varint(4, &mut packet);
    let (damage, speed) = crate::mobs::weapon(held);
    for (attribute, base, value, name) in [
        (3, 1.0_f32, damage, "minecraft:base_attack_damage"),
        (5, 4.0_f32, speed, "minecraft:base_attack_speed"),
    ] {
        put_varint(attribute, &mut packet);
        packet.extend_from_slice(&f64::from(base).to_be_bytes());
        packet.push(u8::from(value != base));
        if value != base {
            put_string(name, &mut packet);
            packet.extend_from_slice(&f64::from(value - base).to_be_bytes());
            packet.push(0);
        }
    }
    let creative = mode == GameMode::Creative;
    for (attribute, value) in [
        (8, if creative { 5.0_f64 } else { 4.5 }),
        (13, if creative { 5.0_f64 } else { 3.0 }),
    ] {
        put_varint(attribute, &mut packet);
        packet.extend_from_slice(&value.to_be_bytes());
        packet.push(0);
    }
    packet
}

/// Base client reach in Java 26.3. Measure from the attacker's eyes to
/// the target's nearest surface, including baby and crouching hitboxes.
pub(crate) fn can_reach(
    world: &impl WorldQuery,
    mode: GameMode,
    eye: [f64; 3],
    target: [f64; 3],
    width: f64,
    height: f64,
) -> bool {
    let reach = match mode {
        GameMode::Survival => 3.0,
        GameMode::Creative => 5.0,
    };
    zerqon_entities::can_reach_box(eye, target, width, height, reach, world)
}

#[test]
fn attack_recharges_from_server_ticks_even_when_time_slips() {
    for (speed, ticks) in [(4.0, 5), (1.6, 12), (1.0, 20)] {
        assert_eq!(attack_strength(None, 0, speed), 1.0);
        assert!(attack_strength(Some(123), 123, speed) < 0.11);
        assert!(attack_strength(Some(123), 122 + ticks, speed) < 1.0);
        assert_eq!(attack_strength(Some(123), 123 + ticks, speed), 1.0);
    }
}
