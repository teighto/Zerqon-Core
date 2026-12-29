//! Server tick based, directional blocking for the selected hand or the off hand.
use super::*;
use zerqon_inventory::Hand;
use zerqon_protocol::codec::{put_string, put_varint};

#[derive(Default)]
pub(super) struct Guard {
    pub(super) raised: Option<(Hand, u8)>,
    windup: u8,
    disabled: u8,
    pub(super) sync_release: bool,
    blocked: bool,
    pub(super) wear: Option<(u8, u32)>,
}

fn index(hand: Hand) -> usize {
    usize::from(hand == Hand::Off)
}
impl Guard {
    pub(super) fn equipment_changed(&mut self, armor: &ArmorStats) {
        if let Some((hand, slot)) = self.raised
            && armor.shield_slots[index(hand)] != Some(slot)
        {
            self.clear();
        }
    }
    pub(super) fn clear(&mut self) {
        if self.raised.take().is_some() {
            self.sync_release = true;
        }
        self.windup = 0;
    }
}

impl Player {
    pub(super) fn block_with_shield(&mut self, origin: [f64; 3], amount: f32, axe: bool) -> bool {
        let Some((_, slot)) = self.guard.raised else {
            return false;
        };
        if self.guard.windup != 0
            || self.guard.disabled != 0
            || self.sleep.is_some()
            || amount <= 0.0
        {
            return false;
        }
        let yaw = f64::from(self.position.yaw).to_radians();
        let dx = origin[0] - self.position.xyz[0];
        let dz = origin[2] - self.position.xyz[2];
        if dz * yaw.cos() - dx * yaw.sin() <= 0.000001 {
            return false;
        }
        if amount >= 3.0 && self.game_mode == GameMode::Survival {
            let wear = 1 + (amount.floor() as u32).min(4096);
            let pending = self.guard.wear.get_or_insert((slot, 0));
            if pending.0 == slot {
                pending.1 = (pending.1 + wear).min(4096);
            }
        }
        self.guard.blocked = true;
        if axe {
            self.guard.disabled = 100;
            self.guard.clear();
            let mut packet = vec![22];
            put_string("minecraft:shield", &mut packet);
            put_varint(100, &mut packet);
            enqueue(self, vec![Bytes::from(packet)]);
        }
        true
    }

    pub(super) fn tick_guard(&mut self, updates: &mut vitals::Updates) {
        self.guard.disabled = self.guard.disabled.saturating_sub(1);
        self.guard.windup = self.guard.windup.saturating_sub(1);
        if !self.guard.sync_release && !self.guard.blocked {
            return;
        }
        let mut packets = Vec::new();
        if self.guard.sync_release {
            self.guard.sync_release = false;
            if self.use_flags != 0 {
                self.use_flags = 0;
                packets.push(Bytes::from(entity_packets::using_item(self.id, 0)));
            }
        }
        if std::mem::take(&mut self.guard.blocked) {
            let sound = if self.guard.disabled > 0 {
                "minecraft:item.shield.break"
            } else {
                "minecraft:item.shield.block"
            };
            if let Some(data) = entity_packets::sound_entity(
                sound,
                7,
                self.id,
                1.,
                1.,
                Uuid::new_v4().as_u128() as i64,
            ) {
                packets.push(Bytes::from(data));
            }
        }
        updates.record(self, packets.clone(), packets);
    }
}

impl Players {
    pub(crate) fn shield_raised(&self, uuid: Uuid, id: i32) -> Result<bool, PlayerError> {
        let inner = self.inner.lock().map_err(|_| PlayerError::Unavailable)?;
        Ok(inner
            .get(&uuid)
            .is_some_and(|p| p.id == id && p.guard.raised.is_some()))
    }

    pub(crate) fn raise_shield(
        &self,
        uuid: Uuid,
        id: i32,
        hand: Hand,
    ) -> Result<bool, PlayerError> {
        let mut inner = self.inner.lock().map_err(|_| PlayerError::Unavailable)?;
        let Some(p) = inner.get_mut(&uuid).filter(|p| p.combat_pose(id).is_some()) else {
            return Ok(false);
        };
        let Some(slot) = p.armor.shield_slots[index(hand)] else {
            return Ok(false);
        };
        let flags = if hand == Hand::Main { 1 } else { 3 };
        if p.guard.raised.is_some() {
            return Ok(true);
        }
        if p.guard.disabled != 0 || p.use_flags != 0 {
            enqueue(
                p,
                vec![Bytes::from(entity_packets::using_item(id, p.use_flags))],
            );
            return Ok(true);
        }
        p.guard.raised = Some((hand, slot));
        p.guard.sync_release = false;
        p.guard.windup = 5;
        p.use_flags = flags;
        let (position, dimension) = (p.position, p.dimension);
        let packet = Bytes::from(entity_packets::using_item(id, flags));
        for viewer in inner
            .values()
            .filter(|v| v.active && v.dimension == dimension && self.visible(v.position, position))
        {
            enqueue(viewer, vec![packet.clone()]);
        }
        Ok(true)
    }

    pub(crate) fn release_shield(&self, uuid: Uuid, id: i32) -> Result<bool, PlayerError> {
        {
            let mut inner = self.inner.lock().map_err(|_| PlayerError::Unavailable)?;
            let Some(p) = inner.get_mut(&uuid).filter(|p| p.id == id) else {
                return Ok(false);
            };
            if p.guard.raised.take().is_none() {
                return Ok(false);
            }
        }
        self.set_use_flags(uuid, id, 0)?;
        Ok(true)
    }
}

impl ArmorStats {
    pub(super) fn enchanted(self, amount: f32, special: u8) -> f32 {
        amount * (1.0 - f32::from(self.protection.saturating_add(special).min(20)) * 0.04)
    }
}
