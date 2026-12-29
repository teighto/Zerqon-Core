use super::*;
use zerqon_entities::MobEffect;
use zerqon_protocol::codec::put_varint;

pub(super) fn flags(mob: &Mob) -> Vec<u8> {
    let mut packet = entity_packets::on_fire(mob.id, mob.fire_ticks > 0);
    let flags = packet.len() - 2;
    packet[flags] |= u8::from(mob.effect_level(13) > 0.0) << 5;
    packet[flags] |= u8::from(mob.effect_level(23) > 0.0) << 6;
    packet
}

pub(super) fn update(id: i32, effect: MobEffect) -> Vec<u8> {
    let mut packet = Vec::with_capacity(16);
    for value in [
        135,
        id,
        i32::from(effect.id),
        i32::from(effect.amplifier),
        effect.ticks,
    ] {
        put_varint(value, &mut packet);
    }
    packet.push(6);
    packet
}

pub(super) fn remove(id: i32, effect: u8) -> Vec<u8> {
    let mut packet = vec![79];
    put_varint(id, &mut packet);
    put_varint(i32::from(effect), &mut packet);
    packet
}

impl Mobs {
    pub(crate) async fn splash(
        &self,
        point: [f64; 3],
        effects: &[(u8, u8, i32)],
        lingering: bool,
    ) -> Result<()> {
        if effects.is_empty() {
            return Ok(());
        }
        let _serial = self.serial.lock().await;
        let effects = effects.to_vec();
        let result = self
            .persist_interaction(move |engine| {
                let targets = engine
                    .nearby(point, 4.0)?
                    .into_iter()
                    .filter(|mob| mob.alive())
                    .map(|mob| {
                        let distance = mob
                            .position
                            .into_iter()
                            .zip(point)
                            .map(|(x, y)| (x - y).powi(2))
                            .sum::<f64>()
                            .sqrt();
                        (mob.id, 1.0 - distance / 4.0)
                    })
                    .collect::<Vec<_>>();
                let mut changes = Vec::new();
                for (id, fraction) in targets {
                    if fraction <= 0.0 {
                        continue;
                    }
                    let strength = fraction * if lingering { 0.5 } else { 1.0 };
                    for &(effect, amplifier, duration) in &effects {
                        let ticks =
                            (f64::from(duration) * fraction * if lingering { 0.25 } else { 1.0 })
                                .round() as i32;
                        if ticks <= 20 && !matches!(effect, 5 | 6) {
                            continue;
                        }
                        changes.extend(
                            engine.apply_scaled_effect(id, effect, amplifier, ticks, strength)?,
                        );
                    }
                }
                Ok(changes)
            })
            .await??;
        self.players.dispatch_batches(result)?;
        Ok(())
    }
}
