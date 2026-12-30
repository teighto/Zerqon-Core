//! Potion component layout for Java 26.3. IDs follow the published 777 registries.
use crate::ItemError;
use serde::{Deserialize, Serialize};
use zerqon_protocol::codec::{get_string, get_varint, put_string, put_varint, take};

/// Effects in the order of their ids.
pub const EFFECT_NAMES: [&str; 40] = [
    "minecraft:speed",
    "minecraft:slowness",
    "minecraft:haste",
    "minecraft:mining_fatigue",
    "minecraft:strength",
    "minecraft:instant_health",
    "minecraft:instant_damage",
    "minecraft:jump_boost",
    "minecraft:nausea",
    "minecraft:regeneration",
    "minecraft:resistance",
    "minecraft:fire_resistance",
    "minecraft:water_breathing",
    "minecraft:invisibility",
    "minecraft:blindness",
    "minecraft:night_vision",
    "minecraft:hunger",
    "minecraft:weakness",
    "minecraft:poison",
    "minecraft:wither",
    "minecraft:health_boost",
    "minecraft:absorption",
    "minecraft:saturation",
    "minecraft:glowing",
    "minecraft:levitation",
    "minecraft:luck",
    "minecraft:unluck",
    "minecraft:slow_falling",
    "minecraft:conduit_power",
    "minecraft:dolphins_grace",
    "minecraft:bad_omen",
    "minecraft:hero_of_the_village",
    "minecraft:darkness",
    "minecraft:trial_omen",
    "minecraft:raid_omen",
    "minecraft:wind_charged",
    "minecraft:weaving",
    "minecraft:oozing",
    "minecraft:infested",
    "minecraft:breath_of_the_nautilus",
];

const EFFECTS: usize = 64;
const DEPTH: usize = 8;
const NAME: usize = 256;

#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PotionContents {
    pub potion: Option<u8>,
    pub color: Option<i32>,
    pub effects: Vec<PotionEffect>,
    pub custom_name: Option<String>,
}

#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PotionEffect {
    pub id: u8,
    pub details: EffectDetails,
}

#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct EffectDetails {
    pub amplifier: u8,
    pub duration: i32,
    pub ambient: bool,
    pub particles: bool,
    pub icon: bool,
    pub hidden: Option<Box<EffectDetails>>,
}

fn flag(data: &mut &[u8]) -> Result<bool, ItemError> {
    match take(data, 1)?[0] {
        0 => Ok(false),
        1 => Ok(true),
        _ => Err(ItemError::Invalid("invalid potion flag")),
    }
}
fn byte(data: &mut &[u8]) -> Result<u8, ItemError> {
    get_varint(data)?
        .try_into()
        .map_err(|_| ItemError::Invalid("invalid potion value"))
}

impl EffectDetails {
    fn read(data: &mut &[u8], depth: usize) -> Result<Self, ItemError> {
        if depth >= DEPTH {
            return Err(ItemError::Limit("hidden potion effects"));
        }
        Ok(Self {
            amplifier: byte(data)?,
            duration: get_varint(data)?,
            ambient: flag(data)?,
            particles: flag(data)?,
            icon: flag(data)?,
            hidden: if flag(data)? {
                Some(Box::new(Self::read(data, depth + 1)?))
            } else {
                None
            },
        })
    }

    fn write(&self, out: &mut Vec<u8>) {
        put_varint(i32::from(self.amplifier), out);
        put_varint(self.duration, out);
        out.extend_from_slice(&[
            self.ambient as u8,
            self.particles as u8,
            self.icon as u8,
            self.hidden.is_some() as u8,
        ]);
        if let Some(inner) = &self.hidden {
            inner.write(out)
        }
    }
}

impl PotionContents {
    pub fn valid(&self) -> bool {
        self.potion.is_none_or(|id| id < 46)
            && self
                .custom_name
                .as_ref()
                .is_none_or(|s| s.encode_utf16().count() <= NAME)
            && self.effects.len() <= EFFECTS
            && self.effects.iter().all(|effect| {
                let mut next = Some(&effect.details);
                let mut count = 0;
                while let Some(details) = next {
                    count += 1;
                    if count > DEPTH || details.duration < -1 {
                        return false;
                    }
                    next = details.hidden.as_deref();
                }
                effect.id < 40
            })
    }

    pub(crate) fn read(data: &mut &[u8]) -> Result<Self, ItemError> {
        let potion = if flag(data)? { Some(byte(data)?) } else { None };
        let color = if flag(data)? {
            Some(i32::from_be_bytes(
                take(data, 4)?
                    .try_into()
                    .map_err(|_| ItemError::Invalid("potion color"))?,
            ))
        } else {
            None
        };
        let count = usize::try_from(get_varint(data)?)
            .map_err(|_| ItemError::Invalid("potion effect count"))?;
        if count > EFFECTS {
            return Err(ItemError::Limit("too many potion effects"));
        }
        let mut effects = Vec::with_capacity(count);
        for _ in 0..count {
            effects.push(PotionEffect {
                id: byte(data)?,
                details: EffectDetails::read(data, 0)?,
            });
        }
        let custom_name = if flag(data)? {
            Some(get_string(data, NAME)?.to_owned())
        } else {
            None
        };
        let value = Self {
            potion,
            color,
            effects,
            custom_name,
        };
        if !value.valid() {
            return Err(ItemError::Invalid("invalid potion contents"));
        }
        Ok(value)
    }

    pub(crate) fn write(&self, out: &mut Vec<u8>) -> Result<(), ItemError> {
        if !self.valid() {
            return Err(ItemError::Invalid("invalid potion contents"));
        }
        out.push(self.potion.is_some() as u8);
        if let Some(potion) = self.potion {
            put_varint(i32::from(potion), out)
        }
        out.push(self.color.is_some() as u8);
        if let Some(color) = self.color {
            out.extend_from_slice(&color.to_be_bytes())
        }
        put_varint(self.effects.len() as i32, out);
        for effect in &self.effects {
            put_varint(i32::from(effect.id), out);
            effect.details.write(out);
        }
        out.push(self.custom_name.is_some() as u8);
        if let Some(name) = &self.custom_name {
            put_string(name, out)
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn all_vanilla_potions_round_trip_and_truncated_components_fail() {
        for id in 0..46 {
            let bytes = [1, id, 0, 0, 0];
            let mut data = bytes.as_slice();
            let value = PotionContents::read(&mut data).unwrap();
            assert!(data.is_empty());
            assert_eq!(value.potion, Some(id));
            let mut result = Vec::new();
            value.write(&mut result).unwrap();
            assert_eq!(result, bytes);
            for end in 0..bytes.len() {
                assert!(PotionContents::read(&mut &bytes[..end]).is_err());
            }
        }
        for bad in [
            &[1, 46, 0, 0, 0][..],
            &[0, 2, 0, 0],
            &[0, 0, 65],
            &[0, 0, 1, 40, 0, 1, 0, 1, 1, 0, 0],
        ] {
            assert!(PotionContents::read(&mut &*bad).is_err());
        }
    }

    #[test]
    fn custom_potion_preserves_hidden_effects_color_and_name() {
        let bytes = [
            0, 1, 0, 0, 1, 2, 1, 6, 1, 40, 0, 1, 0, 1, 0, 60, 1, 0, 1, 0, 1, 3, b'a', b'b', b'c',
        ];
        let value = PotionContents::read(&mut bytes.as_slice()).unwrap();
        assert_eq!(
            value.effects[0].details.hidden.as_ref().unwrap().duration,
            60
        );
        let mut result = Vec::new();
        value.write(&mut result).unwrap();
        assert_eq!(result, bytes);
        let mut deep = vec![0, 0, 1, 1];
        for _ in 0..10 {
            deep.extend([0, 5, 0, 1, 1, 1]);
        }
        assert!(matches!(
            PotionContents::read(&mut deep.as_slice()),
            Err(ItemError::Limit(_))
        ));
    }
}
