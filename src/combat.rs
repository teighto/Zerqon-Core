use zerqon_entities::WorldQuery;

pub(crate) struct Strike {
    pub(crate) strength: f32,
    pub(crate) critical: bool,
    pub(crate) amount: f32,
    pub(crate) weapon: crate::players::ArmorStats,
    /// The push of a sprint and of the knockback enchantment.
    pub(crate) push: f64,
    pub(crate) yaw: f32,
    /// What everybody next to the target gets from a sword.
    pub(crate) sweep: Option<f32>,
}

/// The white arc in front of a player who sweeps.
pub(crate) fn sweep_particle(
    data: &crate::game_data::GameData,
    feet: [f64; 3],
    yaw: f32,
) -> Option<bytes::Bytes> {
    let kind = data.particle_type("minecraft:sweep_attack")?;
    let (sin, cos) = f64::from(yaw).to_radians().sin_cos();
    let mut packet = vec![48, 0, 0];
    for axis in [feet[0] - sin, feet[1] + 0.9, feet[2] + cos] {
        packet.extend_from_slice(&axis.to_be_bytes());
    }
    for offset in [-sin as f32, 0.0, cos as f32, 0.0] {
        packet.extend_from_slice(&offset.to_be_bytes());
    }
    packet.extend_from_slice(&0_i32.to_be_bytes());
    zerqon_protocol::codec::put_varint(kind, &mut packet);
    Some(packet.into())
}

/// One recharge clock per player, shared by attacks on players and mobs.
pub(crate) fn attack_strength(last: Option<u64>, now: u64, speed: f32) -> f32 {
    let Some(last) = last else { return 1.0 };
    ((now.saturating_sub(last) as f32 + 0.5) * speed / 20.0).clamp(0.0, 1.0)
}

/// Measure from the attacker's eyes to
/// the target's nearest surface, including baby and crouching hitboxes.
pub(crate) fn can_reach(
    world: &impl WorldQuery,
    reach: f64,
    eye: [f64; 3],
    target: [f64; 3],
    width: f64,
    height: f64,
) -> bool {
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
