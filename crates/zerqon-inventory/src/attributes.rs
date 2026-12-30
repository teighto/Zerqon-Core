//! Attributes of players and mobs, and the modifiers that items carry.
use crate::{ItemError, catalog::valid_identifier};
use serde::{Deserialize, Serialize};
use zerqon_protocol::codec::{get_string, get_varint, put_string, put_varint};

pub const MAX_MODIFIERS: usize = 256;
/// The order of `minecraft:attribute` in Java 26.3, with the usual value and
/// the smallest and the largest one.
pub const ATTRIBUTES: [(&str, f64, f64, f64); 40] = [
    ("minecraft:air_drag_modifier", 1.0, 0.0, 2048.0),
    ("minecraft:armor", 0.0, 0.0, 30.0),
    ("minecraft:armor_toughness", 0.0, 0.0, 20.0),
    ("minecraft:attack_damage", 2.0, 0.0, 2048.0),
    ("minecraft:attack_knockback", 0.0, 0.0, 5.0),
    ("minecraft:attack_speed", 4.0, 0.0, 1024.0),
    ("minecraft:below_name_distance", 10.0, 0.0, 512.0),
    ("minecraft:block_break_speed", 1.0, 0.0, 1024.0),
    ("minecraft:block_interaction_range", 4.5, 0.0, 64.0),
    ("minecraft:bounciness", 0.0, 0.0, 1.0),
    ("minecraft:burning_time", 1.0, 0.0, 1024.0),
    ("minecraft:camera_distance", 4.0, 0.0, 32.0),
    ("minecraft:explosion_knockback_resistance", 0.0, 0.0, 1.0),
    ("minecraft:entity_interaction_range", 3.0, 0.0, 64.0),
    ("minecraft:fall_damage_multiplier", 1.0, 0.0, 100.0),
    ("minecraft:flying_speed", 0.4, 0.0, 1024.0),
    ("minecraft:follow_range", 32.0, 0.0, 2048.0),
    ("minecraft:friction_modifier", 1.0, 0.0, 2048.0),
    ("minecraft:gravity", 0.08, -1.0, 1.0),
    (
        "minecraft:jump_strength",
        0.419_999_986_886_978_15,
        0.0,
        32.0,
    ),
    ("minecraft:knockback_resistance", 0.0, -2.0, 1.0),
    ("minecraft:luck", 0.0, -1024.0, 1024.0),
    ("minecraft:max_absorption", 0.0, 0.0, 2048.0),
    ("minecraft:max_health", 20.0, 1.0, 1024.0),
    ("minecraft:mining_efficiency", 0.0, 0.0, 1024.0),
    ("minecraft:movement_efficiency", 0.0, 0.0, 1.0),
    ("minecraft:movement_speed", 0.7, 0.0, 1024.0),
    ("minecraft:name_tag_distance", 64.0, 0.0, 512.0),
    ("minecraft:oxygen_bonus", 0.0, 0.0, 1024.0),
    ("minecraft:safe_fall_distance", 3.0, -1024.0, 1024.0),
    ("minecraft:scale", 1.0, 0.0625, 16.0),
    ("minecraft:sneaking_speed", 0.3, 0.0, 1.0),
    ("minecraft:spawn_reinforcements", 0.0, 0.0, 1.0),
    ("minecraft:step_height", 0.6, 0.0, 10.0),
    ("minecraft:submerged_mining_speed", 0.2, 0.0, 20.0),
    ("minecraft:sweeping_damage_ratio", 0.0, 0.0, 1.0),
    ("minecraft:tempt_range", 10.0, 0.0, 2048.0),
    ("minecraft:water_movement_efficiency", 0.0, 0.0, 1.0),
    ("minecraft:waypoint_transmit_range", 0.0, 0.0, 60_000_000.0),
    ("minecraft:waypoint_receive_range", 0.0, 0.0, 60_000_000.0),
];

pub const SLOT_GROUPS: [&str; 11] = [
    "any", "mainhand", "offhand", "hand", "feet", "legs", "chest", "head", "armor", "body",
    "saddle",
];

pub fn attribute_id(name: &str) -> Option<u8> {
    let position = ATTRIBUTES.iter().position(|(known, ..)| *known == name)?;
    Some(position as u8)
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Operation {
    AddValue,
    AddMultipliedBase,
    AddMultipliedTotal,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Modifier {
    pub id: String,
    pub amount: f64,
    pub operation: Operation,
}

impl Modifier {
    pub fn new(id: impl Into<String>, amount: f64, operation: Operation) -> Self {
        Self {
            id: id.into(),
            amount,
            operation,
        }
    }

    pub fn valid(&self) -> bool {
        valid_identifier(&self.id) && self.amount.is_finite()
    }

    pub fn write(&self, out: &mut Vec<u8>) {
        put_string(&self.id, out);
        out.extend_from_slice(&self.amount.to_be_bytes());
        put_varint(self.operation as i32, out);
    }
}

/// What the modifiers make of a base value, within the bounds of the attribute.
pub fn total(attribute: u8, base: f64, modifiers: &[Modifier]) -> f64 {
    let with = |wanted| {
        modifiers
            .iter()
            .filter(move |modifier| modifier.operation == wanted)
            .map(|modifier| modifier.amount)
    };
    let base = base + with(Operation::AddValue).sum::<f64>();
    let more: f64 = with(Operation::AddMultipliedBase).sum();
    let value = with(Operation::AddMultipliedTotal)
        .fold(base * (1.0 + more), |value, amount| value * (1.0 + amount));
    let (_, _, least, most) = ATTRIBUTES[usize::from(attribute)];
    if value.is_nan() {
        least
    } else {
        value.clamp(least, most)
    }
}

/// How the line of a modifier looks in the tooltip of its item.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case", deny_unknown_fields)]
pub enum ModifierDisplay {
    #[default]
    Default,
    Hidden,
    Override {
        value: serde_json::Value,
    },
}

fn usual(display: &ModifierDisplay) -> bool {
    *display == ModifierDisplay::Default
}

fn any_slot() -> String {
    SLOT_GROUPS[0].into()
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ItemModifier {
    /// The name of the attribute.
    #[serde(rename = "type")]
    pub attribute: String,
    pub id: String,
    pub amount: f64,
    pub operation: Operation,
    #[serde(default = "any_slot")]
    pub slot: String,
    #[serde(default, skip_serializing_if = "usual")]
    pub display: ModifierDisplay,
}

fn index(data: &mut &[u8], most: usize) -> Result<usize, ItemError> {
    usize::try_from(get_varint(data)?)
        .ok()
        .filter(|index| *index < most)
        .ok_or(ItemError::Invalid("unknown value in an attribute modifier"))
}

// Amounts are always finite.
impl Eq for ItemModifier {}

impl ItemModifier {
    pub fn modifier(&self) -> Modifier {
        Modifier::new(self.id.clone(), self.amount, self.operation)
    }

    /// Whether it counts in one of the slots of a player, named as in
    /// `SLOT_GROUPS`.
    pub fn applies(&self, slot: &str) -> bool {
        match self.slot.as_str() {
            "any" => true,
            "hand" => matches!(slot, "mainhand" | "offhand"),
            "armor" => matches!(slot, "feet" | "legs" | "chest" | "head"),
            own => own == slot,
        }
    }

    pub(crate) fn valid(&self) -> bool {
        attribute_id(&self.attribute).is_some()
            && valid_identifier(&self.id)
            && self.amount.is_finite()
            && SLOT_GROUPS.contains(&self.slot.as_str())
            && match &self.display {
                ModifierDisplay::Override { value } => crate::rich::valid_text(&value.to_string()),
                _ => true,
            }
    }

    pub(crate) fn write(&self, out: &mut Vec<u8>) -> Result<(), ItemError> {
        let attribute =
            attribute_id(&self.attribute).ok_or(ItemError::Invalid("unknown attribute"))?;
        put_varint(i32::from(attribute), out);
        self.modifier().write(out);
        let slot = SLOT_GROUPS.iter().position(|slot| *slot == self.slot);
        put_varint(slot.unwrap_or_default() as i32, out);
        match &self.display {
            ModifierDisplay::Default => out.push(0),
            ModifierDisplay::Hidden => out.push(1),
            ModifierDisplay::Override { value } => {
                out.push(2);
                crate::rich::write_text(&value.to_string(), out)?;
            }
        }
        Ok(())
    }

    pub(crate) fn read(data: &mut &[u8]) -> Result<Self, ItemError> {
        let attribute = ATTRIBUTES[index(data, ATTRIBUTES.len())?].0.to_owned();
        let id = get_string(data, 256)?.to_owned();
        let (amount, rest) = data
            .split_first_chunk::<8>()
            .ok_or(ItemError::Invalid("short attribute modifier"))?;
        *data = rest;
        let amount = f64::from_be_bytes(*amount);
        let operation = [
            Operation::AddValue,
            Operation::AddMultipliedBase,
            Operation::AddMultipliedTotal,
        ][index(data, 3)?];
        let slot = SLOT_GROUPS[index(data, SLOT_GROUPS.len())?].to_owned();
        let display = match index(data, 3)? {
            0 => ModifierDisplay::Default,
            1 => ModifierDisplay::Hidden,
            _ => ModifierDisplay::Override {
                value: crate::rich::decode_text(data)?,
            },
        };
        Ok(Self {
            attribute,
            id,
            amount,
            operation,
            slot,
            display,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn modifiers_add_up_as_in_the_original() {
        let health = attribute_id("minecraft:max_health").unwrap();
        let modifier = |amount, operation| Modifier::new("test:one", amount, operation);
        let modifiers = [
            modifier(1.0, Operation::AddMultipliedTotal),
            modifier(4.0, Operation::AddValue),
            modifier(0.5, Operation::AddMultipliedBase),
            modifier(0.25, Operation::AddMultipliedBase),
        ];
        assert_eq!(total(health, 20.0, &modifiers), 24.0 * 1.75 * 2.0);
        assert_eq!(total(health, -5.0, &[]), 1.0);
        assert_eq!(total(health, 5000.0, &[]), 1024.0);
    }

    #[test]
    fn item_modifiers_survive_the_wire() {
        let one = ItemModifier {
            attribute: "minecraft:attack_speed".into(),
            id: "test:quick".into(),
            amount: 0.5,
            operation: Operation::AddMultipliedTotal,
            slot: "hand".into(),
            display: ModifierDisplay::Override {
                value: serde_json::json!({"text": "Quick", "color": "red"}),
            },
        };
        let mut bytes = Vec::new();
        one.write(&mut bytes).unwrap();
        let mut rest = bytes.as_slice();
        assert_eq!(ItemModifier::read(&mut rest).unwrap(), one);
        assert!(rest.is_empty() && one.valid());
        assert!(one.applies("offhand") && !one.applies("head"));
    }
}
