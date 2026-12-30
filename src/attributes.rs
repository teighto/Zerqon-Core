//! What the equipment, the effects and the commands change about a player.
use bytes::Bytes;
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use zerqon_inventory::{ATTRIBUTES, Modifier, Operation, attribute_id, total};
use zerqon_protocol::codec::put_varint;

pub(crate) const ARMOR: u8 = 1;
pub(crate) const ARMOR_TOUGHNESS: u8 = 2;
pub(crate) const ATTACK_DAMAGE: u8 = 3;
pub(crate) const ATTACK_KNOCKBACK: u8 = 4;
pub(crate) const ATTACK_SPEED: u8 = 5;
pub(crate) const BLOCK_BREAK_SPEED: u8 = 7;
pub(crate) const BLOCK_RANGE: u8 = 8;
pub(crate) const BURNING_TIME: u8 = 10;
pub(crate) const BLAST_RESISTANCE: u8 = 12;
pub(crate) const ENTITY_RANGE: u8 = 13;
pub(crate) const FALL_DAMAGE: u8 = 14;
pub(crate) const KNOCKBACK_RESISTANCE: u8 = 20;
pub(crate) const LUCK: u8 = 21;
pub(crate) const MAX_ABSORPTION: u8 = 22;
pub(crate) const MAX_HEALTH: u8 = 23;
pub(crate) const MINING_EFFICIENCY: u8 = 24;
pub(crate) const MOVEMENT_SPEED: u8 = 26;
pub(crate) const OXYGEN_BONUS: u8 = 28;
pub(crate) const SAFE_FALL: u8 = 29;
pub(crate) const SNEAKING_SPEED: u8 = 31;
pub(crate) const SUBMERGED_MINING: u8 = 34;
pub(crate) const SWEEPING: u8 = 35;
pub(crate) const WATER_MOVEMENT: u8 = 37;

const COUNT: usize = ATTRIBUTES.len();
/// Only the server knows these.
const HIDDEN: [u8; 8] = [3, 4, 16, 20, 32, 36, 38, 39];
/// Only mobs have these.
const MOBS_ONLY: [u8; 4] = [15, 16, 32, 36];
const MAX_MODIFIERS: usize = 128;

/// One attribute as commands and plugins left it.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Change {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub base: Option<f64>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub modifiers: Vec<Modifier>,
    /// Lost when the player leaves.
    #[serde(skip)]
    pub transient: Vec<Modifier>,
}

impl Change {
    fn all(&self) -> impl Iterator<Item = &Modifier> {
        self.modifiers.iter().chain(&self.transient)
    }
}

/// Everything that commands and plugins changed about a player.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(transparent)]
pub struct Changes(BTreeMap<String, Change>);

impl Changes {
    pub fn is_empty(&self) -> bool {
        self.0.is_empty()
    }

    /// What the file of the player keeps.
    pub fn lasting(&self) -> Self {
        let mut kept = self.clone();
        kept.0.retain(|_, change| {
            change.transient.clear();
            *change != Change::default()
        });
        kept
    }

    pub fn valid(&self) -> bool {
        self.0.iter().all(|(name, change)| {
            attribute_id(name).is_some()
                && change.base.is_none_or(f64::is_finite)
                && change.all().count() <= MAX_MODIFIERS
                && change.all().all(Modifier::valid)
        })
    }

    fn edit<R>(&mut self, attribute: u8, edit: impl FnOnce(&mut Change) -> R) -> R {
        let name = ATTRIBUTES[usize::from(attribute)].0;
        let mut change = self.0.remove(name).unwrap_or_default();
        let result = edit(&mut change);
        if change != Change::default() {
            self.0.insert(name.to_owned(), change);
        }
        result
    }

    /// Nothing brings the usual value back.
    pub fn set_base(&mut self, attribute: u8, base: Option<f64>) {
        let usual = PLAYER_BASE[usize::from(attribute)];
        self.edit(attribute, |change| {
            change.base = base.filter(|base| *base != usual);
        });
    }

    /// False if there is one with this name already.
    pub fn add(&mut self, attribute: u8, modifier: Modifier, transient: bool) -> bool {
        self.edit(attribute, |change| {
            let known = change.all().any(|own| own.id == modifier.id);
            if known || change.all().count() >= MAX_MODIFIERS {
                return false;
            }
            if transient {
                change.transient.push(modifier);
            } else {
                change.modifiers.push(modifier);
            }
            true
        })
    }

    pub fn remove(&mut self, attribute: u8, id: &str) -> bool {
        self.edit(attribute, |change| {
            let before = change.all().count();
            change.modifiers.retain(|own| own.id != id);
            change.transient.retain(|own| own.id != id);
            change.all().count() != before
        })
    }
}

const PLAYER_BASE: [f64; COUNT] = {
    let mut bases = [0.0; COUNT];
    let mut index = 0;
    while index < COUNT {
        bases[index] = ATTRIBUTES[index].1;
        index += 1;
    }
    bases[ATTACK_DAMAGE as usize] = 1.0;
    // The original stores this one as a float.
    bases[MOVEMENT_SPEED as usize] = 0.1_f32 as f64;
    bases[38] = 60_000_000.0;
    bases[39] = 60_000_000.0;
    bases
};

pub(crate) fn player_has(attribute: u8) -> bool {
    !MOBS_ONLY.contains(&attribute)
}

/// The bases and modifiers of all attributes of one player.
#[derive(Clone, Debug, PartialEq)]
pub struct Sheet {
    bases: [f64; COUNT],
    modifiers: BTreeMap<u8, Vec<Modifier>>,
}

impl Default for Sheet {
    fn default() -> Self {
        Self {
            bases: PLAYER_BASE,
            modifiers: BTreeMap::new(),
        }
    }
}

impl Sheet {
    pub fn new(changes: &Changes, creative: bool) -> Self {
        let mut sheet = Self::default();
        for (name, change) in &changes.0 {
            let Some(attribute) = attribute_id(name).filter(|id| player_has(*id)) else {
                continue;
            };
            if let Some(base) = change.base {
                sheet.bases[usize::from(attribute)] = base;
            }
            for modifier in change.all() {
                sheet.add(attribute, modifier.clone());
            }
        }
        if creative {
            for (attribute, id, amount) in [
                (BLOCK_RANGE, "minecraft:creative_mode_block_range", 0.5),
                (ENTITY_RANGE, "minecraft:creative_mode_entity_range", 2.0),
            ] {
                sheet.add(attribute, Modifier::new(id, amount, Operation::AddValue));
            }
        }
        sheet
    }

    /// As in the original, a later modifier takes the place of its namesake.
    pub fn add(&mut self, attribute: u8, modifier: Modifier) {
        if !player_has(attribute) {
            return;
        }
        let own = self.modifiers.entry(attribute).or_default();
        own.retain(|known| known.id != modifier.id);
        own.push(modifier);
    }

    pub fn base(&self, attribute: u8) -> f64 {
        self.bases[usize::from(attribute)]
    }

    pub fn modifiers(&self, attribute: u8) -> &[Modifier] {
        self.modifiers.get(&attribute).map_or(&[], Vec::as_slice)
    }

    pub fn value(&self, attribute: u8) -> f64 {
        total(attribute, self.base(attribute), self.modifiers(attribute))
    }

    /// What differs from an ordinary player, for plugins.
    pub fn view(&self) -> serde_json::Value {
        let usual = Self::default();
        (0..COUNT as u8)
            .filter(|id| self.base(*id) != usual.base(*id) || !self.modifiers(*id).is_empty())
            .map(|id| {
                let own = serde_json::json!({
                    "base": self.base(id),
                    "modifiers": self.modifiers(id),
                });
                (ATTRIBUTES[usize::from(id)].0.to_owned(), own)
            })
            .collect::<serde_json::Map<_, _>>()
            .into()
    }

    /// What a client that knows `before` has to learn.
    pub fn changed(&self, before: &Self) -> Vec<u8> {
        (0..COUNT as u8)
            .filter(|id| !HIDDEN.contains(id))
            .filter(|&id| {
                self.base(id) != before.base(id) || self.modifiers(id) != before.modifiers(id)
            })
            .collect()
    }

    /// Java 26.3 ClientboundUpdateAttributesPacket.
    pub fn packet(&self, entity: i32, attributes: &[u8]) -> Bytes {
        let mut packet = Vec::with_capacity(8 + 24 * attributes.len());
        put_varint(134, &mut packet);
        put_varint(entity, &mut packet);
        put_varint(attributes.len() as i32, &mut packet);
        for &attribute in attributes {
            put_varint(i32::from(attribute), &mut packet);
            packet.extend_from_slice(&self.base(attribute).to_be_bytes());
            let modifiers = self.modifiers(attribute);
            put_varint(modifiers.len() as i32, &mut packet);
            for modifier in modifiers {
                modifier.write(&mut packet);
            }
        }
        packet.into()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_sheet_joins_commands_items_and_the_game_mode() {
        let mut changes = Changes::default();
        changes.set_base(MAX_HEALTH, Some(40.0));
        let bonus = Modifier::new("test:bonus", 0.5, Operation::AddMultipliedTotal);
        assert!(changes.add(MAX_HEALTH, bonus.clone(), false));
        assert!(!changes.add(MAX_HEALTH, bonus, true));
        assert!(changes.valid());
        let sheet = Sheet::new(&changes, true);
        assert_eq!(sheet.value(MAX_HEALTH), 60.0);
        assert_eq!(sheet.value(ENTITY_RANGE), 5.0);
        assert_eq!(
            sheet.changed(&Sheet::default()),
            [BLOCK_RANGE, ENTITY_RANGE, MAX_HEALTH]
        );
        let passing = Modifier::new("test:passing", 1.0, Operation::AddValue);
        assert!(changes.add(LUCK, passing, true));
        let saved = serde_json::to_vec(&changes.lasting()).unwrap();
        let read: Changes = serde_json::from_slice(&saved).unwrap();
        assert!(read != changes && read == changes.lasting());
        assert!(changes.remove(LUCK, "test:passing") && read == changes);
        assert!(changes.remove(MAX_HEALTH, "test:bonus"));
        changes.set_base(MAX_HEALTH, None);
        assert!(changes.is_empty());
        assert_eq!(Sheet::new(&changes, false), Sheet::default());
    }
}
