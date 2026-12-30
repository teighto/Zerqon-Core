//! Effects are part of the persisted player snapshot. Only the strongest
//! remaining layer of each effect is sent to the client or used for gameplay.
use super::*;
use crate::landing::Landing;
use serde::{Deserialize, Serialize};
use zerqon_inventory::{ComponentValue, ItemCatalog, ItemStack};
use zerqon_protocol::codec::put_varint;

#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Effect {
    id: u8,
    amplifier: u8,
    ticks: i32,
    flags: u8,
}

#[derive(Default, Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct Effects {
    layers: Vec<Effect>,
    absorption: f32,
}

impl Effect {
    // -1 sorts after every finite duration.
    fn duration(self) -> u32 {
        self.ticks as u32
    }
    fn packet(self, entity: i32) -> Bytes {
        let mut out = Vec::with_capacity(16);
        for n in [
            135,
            entity,
            i32::from(self.id),
            i32::from(self.amplifier),
            self.ticks,
        ] {
            put_varint(n, &mut out);
        }
        out.push(self.flags);
        out.into()
    }
}

fn remove_packet(entity: i32, id: u8) -> Bytes {
    let mut out = vec![79];
    put_varint(entity, &mut out);
    out.push(id);
    out.into()
}

fn hearts(entity: i32, value: f32) -> Bytes {
    // Player.DATA_PLAYER_ABSORPTION_ID follows the two Avatar fields.
    let mut out = vec![101];
    put_varint(entity, &mut out);
    out.extend_from_slice(&[17, 3]);
    out.extend_from_slice(&value.to_be_bytes());
    out.push(255);
    out.into()
}

impl Effects {
    pub(crate) fn stored_effects(&self) -> impl Iterator<Item = (u8, u8, i32, u8)> + '_ {
        self.active().map(|e| (e.id, e.amplifier, e.ticks, e.flags))
    }

    pub(crate) fn absorbed_hearts(&self) -> f32 {
        self.absorption
    }
    pub(crate) fn empty(&self) -> bool {
        self.layers.is_empty() && self.absorption == 0.0
    }
    pub(crate) fn valid(&self) -> bool {
        self.layers.len() <= 160
            && self.layers.iter().all(|e| {
                e.id < 40
                    && !matches!(e.id, 5 | 6 | 22)
                    && e.flags <= 7
                    && (e.ticks > 0 || e.ticks == -1)
            })
            && self.layers.windows(2).all(|pair| {
                pair[0].id < pair[1].id
                    || (pair[0].id == pair[1].id
                        && pair[0].amplifier > pair[1].amplifier
                        && pair[0].duration() < pair[1].duration())
            })
            && self
                .layers
                .chunk_by(|a, b| a.id == b.id)
                .all(|layer| layer.len() <= 4)
            && (0.0..=4.0 * self.level(21)).contains(&self.absorption)
    }
    fn active(&self) -> impl Iterator<Item = Effect> + '_ {
        self.layers
            .chunk_by(|a, b| a.id == b.id)
            .map(|layers| layers[0])
    }
    fn find(&self, id: u8) -> Option<Effect> {
        self.layers.iter().find(|e| e.id == id).copied()
    }
    pub(super) fn has(&self, id: u8) -> bool {
        self.find(id).is_some()
    }
    pub(super) fn level(&self, id: u8) -> f32 {
        self.find(id).map_or(0.0, |e| 1.0 + f32::from(e.amplifier))
    }
    fn add(&mut self, effect: Effect) {
        if effect.ticks == 0
            || self.layers.iter().any(|e| {
                e.id == effect.id
                    && e.amplifier >= effect.amplifier
                    && e.duration() >= effect.duration()
            })
        {
            return;
        }
        self.layers.retain(|e| {
            e.id != effect.id || e.amplifier > effect.amplifier || e.duration() > effect.duration()
        });
        let index = self.layers.partition_point(|e| {
            e.id < effect.id || (e.id == effect.id && e.amplifier > effect.amplifier)
        });
        self.layers.insert(index, effect);
        let start = self.layers.partition_point(|e| e.id < effect.id);
        if self
            .layers
            .get(start + 4)
            .is_some_and(|e| e.id == effect.id)
        {
            self.layers.remove(start + 4);
        }
        if effect.id == 21 {
            self.absorption = self
                .absorption
                .max(4.0 * (1.0 + f32::from(effect.amplifier)));
        }
    }
    /// Adds what the effects change about the attributes.
    pub(super) fn modify(&self, sheet: &mut Sheet) {
        use Operation::{AddMultipliedTotal, AddValue};
        for (kind, attribute, key, scale, operation) in [
            (0, a::MOVEMENT_SPEED, "speed", 0.2_f32, AddMultipliedTotal),
            (1, a::MOVEMENT_SPEED, "slowness", -0.15, AddMultipliedTotal),
            (2, a::ATTACK_SPEED, "haste", 0.1, AddMultipliedTotal),
            (
                3,
                a::ATTACK_SPEED,
                "mining_fatigue",
                -0.1,
                AddMultipliedTotal,
            ),
            (4, a::ATTACK_DAMAGE, "strength", 3.0, AddValue),
            (7, a::SAFE_FALL, "jump_boost", 1.0, AddValue),
            (17, a::ATTACK_DAMAGE, "weakness", -4.0, AddValue),
            (20, a::MAX_HEALTH, "health_boost", 4.0, AddValue),
            (21, a::MAX_ABSORPTION, "absorption", 4.0, AddValue),
            (25, a::LUCK, "luck", 1.0, AddValue),
            (26, a::LUCK, "unluck", -1.0, AddValue),
        ] {
            if let Some(effect) = self.find(kind) {
                let amount = f64::from(scale) * (1.0 + f64::from(effect.amplifier));
                let id = format!("minecraft:effect.{key}");
                sheet.add(attribute, Modifier::new(id, amount, operation));
            }
        }
    }
    fn changes(&self, before: &Self, id: i32, packets: &mut Vec<Bytes>) {
        for effect in before.active() {
            if !self.has(effect.id) {
                packets.push(remove_packet(id, effect.id));
            }
        }
        for effect in self.active() {
            if before.find(effect.id) != Some(effect) {
                packets.push(effect.packet(id));
            }
        }
        if self.absorption != before.absorption {
            packets.push(hearts(id, self.absorption));
        }
    }
    fn reduce(&mut self, amount: f32) -> f32 {
        let damage = amount * (1.0 - 0.2 * self.level(10)).max(0.0);
        let absorbed = self.absorption.min(damage);
        self.absorption -= absorbed;
        damage - absorbed
    }
}

impl crate::player_record::SavedLocation {
    /// Stage the consumable and its effects in the same commit as the item.
    pub(crate) fn consume(
        &mut self,
        catalog: &ItemCatalog,
        stack: &ItemStack,
        creative: bool,
    ) -> Result<(), zerqon_inventory::ItemError> {
        let key = catalog.item(stack.item())?.key.as_str();
        let mut apply = |id: u8, amplifier: u8, ticks: i32, flags: u8| {
            if self.health <= 0.0 {
                return;
            }
            match id {
                5 => {
                    self.health =
                        (self.health + (4u32 << amplifier.min(10)) as f32).min(self.max_health)
                }
                6 if !creative => {
                    self.health = (self.health
                        - self.effects.reduce((6u32 << amplifier.min(10)) as f32))
                    .max(0.0)
                }
                6 => {}
                22 => {
                    let food = amplifier.saturating_add(1);
                    self.hunger.level = self.hunger.level.saturating_add(food).min(20);
                    self.hunger.saturation = (self.hunger.saturation + 2.0 * f32::from(food))
                        .min(f32::from(self.hunger.level));
                }
                _ => self.effects.add(Effect {
                    id,
                    amplifier,
                    ticks,
                    flags,
                }),
            }
        };
        let chance = |percent: u128| Uuid::new_v4().as_u128() % 100 < percent;
        match key {
            "minecraft:potion" => {
                let Some(ComponentValue::PotionContents(contents)) = catalog
                    .component_id("minecraft:potion_contents")
                    .and_then(|id| stack.patch().added().get(&id))
                else {
                    return Ok(());
                };
                if let Some(base) = contents.potion {
                    for &(id, level, ticks) in crate::potion_data::effects(base) {
                        apply(id, level, ticks, 6);
                    }
                }
                for effect in &contents.effects {
                    let data = &effect.details;
                    apply(
                        effect.id,
                        data.amplifier,
                        data.duration,
                        u8::from(data.ambient)
                            | u8::from(data.particles) << 1
                            | u8::from(data.icon) << 2,
                    );
                }
            }
            "minecraft:suspicious_stew" => {
                if let Some(ComponentValue::SuspiciousStewEffects(effects)) = catalog
                    .component_id("minecraft:suspicious_stew_effects")
                    .and_then(|id| stack.patch().added().get(&id))
                {
                    for effect in effects {
                        apply(effect.id, 0, effect.duration, 6);
                    }
                }
            }
            "minecraft:ominous_bottle" => {
                let amplifier = match catalog
                    .component_id("minecraft:ominous_bottle_amplifier")
                    .and_then(|id| stack.patch().added().get(&id))
                {
                    Some(ComponentValue::OminousBottleAmplifier(level)) => *level,
                    _ => 0,
                };
                apply(30, amplifier, 120000, 6);
            }
            "minecraft:milk_bucket" => self.effects = Effects::default(),
            "minecraft:honey_bottle" => self.effects.layers.retain(|e| e.id != 18),
            "minecraft:golden_apple" => {
                apply(9, 1, 100, 6);
                apply(21, 0, 2400, 6);
            }
            "minecraft:enchanted_golden_apple" => {
                apply(9, 1, 400, 6);
                apply(10, 0, 6000, 6);
                apply(11, 0, 6000, 6);
                apply(21, 3, 2400, 6);
            }
            "minecraft:pufferfish" => {
                apply(18, 1, 1200, 6);
                apply(16, 2, 300, 6);
                apply(8, 0, 300, 6);
            }
            "minecraft:spider_eye" => apply(18, 0, 100, 6),
            "minecraft:poisonous_potato" if chance(60) => apply(18, 0, 100, 6),
            "minecraft:chicken" if chance(30) => apply(16, 0, 600, 6),
            "minecraft:rotten_flesh" if chance(80) => apply(16, 0, 600, 6),
            _ => {}
        }
        Ok(())
    }
}

impl PlayerHandle {
    pub(crate) fn restore_effects(&self, effects: Effects) -> Result<(), PlayerError> {
        if !effects.valid() {
            return Err(PlayerError::Invalid);
        }
        let mut inner = self
            .players
            .inner
            .lock()
            .map_err(|_| PlayerError::Unavailable)?;
        let player = inner
            .get_mut(&self.uuid)
            .filter(|p| p.id == self.id && !p.active)
            .ok_or(PlayerError::Unavailable)?;
        if player.health > 0.0 {
            player.effects = effects;
        }
        Ok(())
    }
}

impl Player {
    pub(super) fn add_combat_effect(
        &mut self,
        id: u8,
        amplifier: u8,
        ticks: i32,
        packets: &mut Vec<Bytes>,
    ) {
        // Instant health, damage and saturation are actions, never timed layers.
        if self.health <= 0.0 || id >= 40 || matches!(id, 5 | 6 | 22) || ticks <= 0 {
            return;
        }
        let before = self.effects.clone();
        self.effects.add(Effect {
            id,
            amplifier,
            ticks,
            flags: 6,
        });
        self.effects.changes(&before, self.id, packets);
        packets.extend(self.settle_attributes());
    }

    pub(super) fn send_initial_effects(&mut self) {
        let mut packets = Vec::new();
        self.effects
            .changes(&Effects::default(), self.id, &mut packets);
        self.told = Sheet::default();
        packets.extend(self.settle_attributes());
        if !packets.is_empty() {
            enqueue(self, packets);
        }
    }
    pub(super) fn reduce_damage(&mut self, amount: f32) -> f32 {
        if self.effects.empty() {
            return amount;
        }
        let old = self.effects.absorption;
        let reduced = self.effects.reduce(amount);
        if old != self.effects.absorption {
            enqueue(self, vec![hearts(self.id, self.effects.absorption)]);
        }
        reduced
    }
    pub(super) fn fall_damage(&self, block: zerqon_blocks::State<'_>, height: f64) -> f32 {
        if self.effects.has(27) {
            return 0.0;
        }
        let safe = self.sheet.value(a::SAFE_FALL);
        let scale = self.sheet.value(a::FALL_DAMAGE);
        Landing::on(block, self.sneaking).damage(height, safe, scale)
    }
    pub(super) fn tick_effects(
        &mut self,
        tick: u64,
        updates: &mut vitals::Updates,
        deaths: &mut Vec<String>,
    ) {
        if self.effects.empty() {
            return;
        }
        let mut own = vec![];
        let mut others = vec![];
        let survival = self.game_mode.mortal();
        let health = self.health;
        let max = self.max_health();
        let mut magic = 0.0_f32;
        let mut expires = false;
        for effect in self.effects.active() {
            let due = |interval: u64| {
                let period = (interval >> effect.amplifier.min(10)).max(1);
                (if effect.ticks < 0 {
                    tick
                } else {
                    effect.ticks as u64
                })
                .is_multiple_of(period)
            };
            match effect.id {
                9 if due(50) => self.health = (self.health + 1.0).min(max),
                16 if survival => self
                    .hunger
                    .exhaust(0.005 * (1.0 + f32::from(effect.amplifier))),
                18 if survival && self.health > 1.0 && due(25) => {
                    magic = 1.0_f32.min(self.health - 1.0)
                }
                19 if survival && due(40) => magic = 1.0,
                _ => {}
            }
            expires |= effect.ticks == 1;
        }
        if magic > 0.0 && std::time::Instant::now() >= self.invulnerable_until {
            self.health = (self.health - self.reduce_damage(magic)).max(0.0);
        }
        if self.health != health {
            own.push(self.health_packet());
            others.push(entity_packets::mob_health(self.id, self.health).into());
            if self.health < health {
                let hurt = Bytes::from(entity_packets::hurt(
                    self.id,
                    if self.effects.has(19) {
                        "minecraft:wither"
                    } else {
                        "minecraft:magic"
                    },
                    None,
                ));
                own.push(hurt.clone());
                others.push(hurt);
            }
            if self.health == 0.0 {
                let msg = format!("{} withered away", self.identity.name);
                own.push(crate::blast_packets::combat_kill(self.id, &msg).into());
                deaths.push(msg);
            }
        }
        // Snapshot only on expiry, including hidden layers expiring together.
        let old = expires.then(|| self.effects.clone());
        for effect in &mut self.effects.layers {
            if effect.ticks > 0 {
                effect.ticks -= 1;
            }
        }
        if let Some(mut old) = old {
            self.effects.layers.retain(|e| e.ticks != 0);
            self.effects.absorption = self.effects.absorption.min(4.0 * self.effects.level(21));
            for e in &mut old.layers {
                if e.ticks > 1 {
                    e.ticks -= 1;
                }
            }
            self.effects.changes(&old, self.id, &mut own);
            own.extend(self.settle_attributes());
        }
        updates.record(self, own, others);
    }
}

#[cfg(test)]
mod tests;

impl Players {
    pub(crate) fn change_effects(
        &self,
        uuid: Uuid,
        id: i32,
        change: EffectChange<'_>,
    ) -> Result<bool, PlayerError> {
        let mut inner = self.inner.lock().map_err(|_| PlayerError::Unavailable)?;
        let Some(p) = inner
            .get_mut(&uuid)
            .filter(|p| p.active && p.id == id && p.health > 0.0)
        else {
            return Ok(false);
        };
        let old = p.effects.clone();
        let before = (p.health, p.hunger, p.fire_ticks);
        match change {
            EffectChange::Clear(None) => p.effects = Effects::default(),
            EffectChange::Clear(Some(kind)) => {
                p.effects.layers.retain(|e| e.id != kind);
                if kind == 21 {
                    p.effects.absorption = 0.0;
                }
            }
            EffectChange::Extinguish => p.fire_ticks = 0,
            EffectChange::Apply {
                effects,
                strength,
                flags,
            } => {
                for &(kind, level, ticks) in effects {
                    if kind >= 40 || ticks < -1 {
                        return Err(PlayerError::Invalid);
                    }
                    match kind {
                        5 => {
                            p.health = (p.health
                                + ((4u32 << level.min(10)) as f32 * strength).round())
                            .min(p.max_health())
                        }
                        6 if p.game_mode == GameMode::Survival => {
                            let damage = p
                                .effects
                                .reduce(((6u32 << level.min(10)) as f32 * strength).round());
                            p.health = (p.health - damage).max(0.0);
                            if p.health == 0.0 {
                                break;
                            }
                        }
                        6 => {}
                        22 => {
                            p.hunger.level = p
                                .hunger
                                .level
                                .saturating_add(level.saturating_add(1))
                                .min(20);
                            p.hunger.saturation = (p.hunger.saturation
                                + 2.0 * (1.0 + f32::from(level)))
                            .min(f32::from(p.hunger.level));
                        }
                        _ => p.effects.add(Effect {
                            id: kind,
                            amplifier: level,
                            ticks,
                            flags,
                        }),
                    }
                }
            }
        }
        if before == (p.health, p.hunger, p.fire_ticks) && old == p.effects {
            return Ok(false);
        }
        let mut own = vec![];
        let mut others = vec![];
        let mut messages = vec![];
        p.effects.changes(&old, id, &mut own);
        own.extend(p.settle_attributes());
        if p.health != before.0 || p.hunger != before.1 {
            own.push(p.health_packet());
        }
        if p.health != before.0 {
            others.push(entity_packets::mob_health(id, p.health).into());
            if p.health < before.0 {
                let hit = Bytes::from(entity_packets::hurt(id, "minecraft:magic", None));
                own.push(hit.clone());
                others.push(hit);
            }
            if p.health <= 0.0 {
                let message = format!("{} was killed by magic", p.identity.name);
                own.push(crate::blast_packets::combat_kill(id, &message).into());
                messages.push(message);
            }
        }
        if others.is_empty() {
            if !own.is_empty() {
                enqueue(p, own);
            }
        } else {
            let mut updates = vitals::Updates::default();
            updates.record(p, own, others);
            updates.publish(self, &inner, &messages);
        }
        Ok(true)
    }

    pub(crate) fn apply_meal(
        &self,
        uuid: Uuid,
        id: i32,
        location: crate::player_record::SavedLocation,
    ) -> Result<(), PlayerError> {
        let mut inner = self.inner.lock().map_err(|_| PlayerError::Unavailable)?;
        let p = inner
            .get_mut(&uuid)
            .filter(|p| p.id == id)
            .ok_or(PlayerError::Unavailable)?;
        if p.health <= 0.0 {
            return Ok(());
        }
        let before = p.health;
        let mut own = vec![entity_packets::entity_event(id, 9).into()];
        let mut others = vec![];
        let mut deaths = vec![];
        location.effects.changes(&p.effects, id, &mut own);
        p.effects = location.effects;
        own.extend(p.settle_attributes());
        p.hunger = location.hunger;
        p.health = location.health;
        own.push(p.health_packet());
        if p.health != before {
            others.push(entity_packets::mob_health(id, p.health).into());
            if p.health < before {
                let hurt = Bytes::from(entity_packets::hurt(id, "minecraft:magic", None));
                own.push(hurt.clone());
                others.push(hurt);
            }
            if p.health == 0.0 {
                let msg = format!("{} was killed by magic", p.identity.name);
                own.push(crate::blast_packets::combat_kill(id, &msg).into());
                deaths.push(msg);
            }
        }
        if others.is_empty() {
            enqueue(p, own);
        } else {
            let mut updates = vitals::Updates::default();
            updates.record(p, own, others);
            let deaths = self.announced(deaths)?;
            updates.publish(self, &inner, &deaths);
        }
        Ok(())
    }
}

#[derive(Clone, Copy)]
pub(crate) enum EffectChange<'a> {
    Apply {
        effects: &'a [(u8, u8, i32)],
        strength: f32,
        /// 1 for beacons, 2 for particles and 4 for the icon.
        flags: u8,
    },
    Clear(Option<u8>),
    Extinguish,
}
