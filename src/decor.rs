//! What signs, heads, banners and open shelves remember besides their block
//! state.
use crate::{
    Result,
    player_store::{StoredStack, decode_stack, encode_stack},
};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use zerqon_inventory::{ComponentValue, ItemCatalog, ItemStack, ValidatedPatch};

/// What every record starts with. Containers write other records.
const PREFIX: &[u8] = b"{\"decor\":";
pub(crate) const POT: &str = "minecraft:decorated_pot";
const MAX_RECORD: usize = 65_536;

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct Side {
    pub lines: [Value; 4],
    pub color: String,
    pub glowing: bool,
}

impl Default for Side {
    fn default() -> Self {
        Self {
            lines: std::array::from_fn(|_| Value::from("")),
            color: "black".into(),
            glowing: false,
        }
    }
}

impl Side {
    pub fn written(&self) -> bool {
        self.lines.iter().any(|line| !plain(line).is_empty())
    }

    /// Players may not rewrite lines that are more than literal text.
    pub fn editable(&self) -> bool {
        self.lines.iter().all(|line| match line {
            Value::String(_) => true,
            Value::Object(fields) => !["translate", "keybind", "score", "selector", "nbt"]
                .iter()
                .any(|kind| fields.contains_key(*kind)),
            _ => false,
        })
    }

    /// Commands that a click on this side runs.
    pub fn commands(&self) -> Vec<String> {
        self.lines
            .iter()
            .filter_map(|line| {
                let event = line.get("click_event").or_else(|| line.get("clickEvent"))?;
                (event["action"] == "run_command")
                    .then(|| event["command"].as_str().or(event["value"].as_str()))?
                    .map(|command| command.trim_start_matches('/').to_owned())
            })
            .collect()
    }

    /// Replaces the text and keeps the style of each line.
    pub fn write(&mut self, lines: [String; 4]) {
        for (line, text) in self.lines.iter_mut().zip(lines) {
            *line = match line {
                Value::Object(fields) => {
                    let mut fields = fields.clone();
                    fields.remove("extra");
                    fields.insert("text".into(), text.into());
                    Value::Object(fields)
                }
                _ => text.into(),
            };
        }
    }

    fn nbt(&self, out: &mut Vec<u8>) -> Result<()> {
        // A list of compounds. Its elements carry no tag of their own.
        name(9, "messages", out);
        out.push(10);
        out.extend_from_slice(&4_i32.to_be_bytes());
        for line in &self.lines {
            let mut text = Vec::new();
            let line = Value::Object(zerqon_inventory::as_object(line));
            zerqon_inventory::encode_text(&line, &mut text)?;
            out.extend_from_slice(&text[1..]);
        }
        name(8, "color", out);
        utf(&self.color, out);
        name(1, "has_glowing_text", out);
        out.extend_from_slice(&[u8::from(self.glowing), 0]);
        Ok(())
    }

    fn valid(&self) -> bool {
        crate::mobs::dye_id(&self.color).is_some() && self.nbt(&mut Vec::new()).is_ok()
    }
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct Sign {
    pub front: Side,
    pub back: Side,
    pub waxed: bool,
}

impl Sign {
    pub fn side(&mut self, front: bool) -> &mut Side {
        if front {
            &mut self.front
        } else {
            &mut self.back
        }
    }

    pub fn valid(&self) -> bool {
        self.front.valid() && self.back.valid()
    }
}

#[derive(Serialize, Deserialize)]
#[serde(tag = "decor", rename_all = "snake_case", deny_unknown_fields)]
pub(crate) enum Decor {
    Sign(Sign),
    /// The placed head or banner, with everything it gives back when broken.
    Item {
        item: StoredStack,
    },
    /// The effects that somebody chose at a beacon.
    Beacon {
        primary: Option<String>,
        secondary: Option<String>,
    },
    /// The items of a block that `crate::holder` knows.
    Holder {
        slots: Vec<Option<StoredStack>>,
        numbers: Vec<i32>,
        /// What a pot was made of, kept in its item.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        item: Option<StoredStack>,
    },
    /// The mob that comes out of a spawner.
    Spawner {
        mob: Option<String>,
    },
    /// What a brush finds in sand or gravel, and how far it has come.
    Buried {
        table: String,
        seed: u64,
        #[serde(default)]
        brushed: u8,
    },
}

impl Decor {
    /// Reads a block record; none if it belongs to something else.
    pub fn read(record: &[u8]) -> Option<Self> {
        record
            .starts_with(PREFIX)
            .then(|| serde_json::from_slice(record).ok())?
    }

    pub fn encode(&self) -> Result<Vec<u8>> {
        let record = serde_json::to_vec(self)?;
        if record.len() > MAX_RECORD {
            return Err("This block has too much text".into());
        }
        Ok(record)
    }

    pub fn sign(record: Option<&[u8]>) -> Sign {
        match record.and_then(Self::read) {
            Some(Self::Sign(sign)) => sign,
            _ => Sign::default(),
        }
    }

    /// What a head or banner keeps from the item in the hand.
    pub fn of_item(held: &ItemStack, catalog: &ItemCatalog) -> Result<Option<Self>> {
        let pot = catalog.item(held.item())?.key == POT;
        let kept: std::collections::BTreeMap<_, _> = held
            .patch()
            .added()
            .iter()
            .filter(|(_, value)| {
                if pot {
                    return matches!(value, ComponentValue::PotDecorations(_));
                }
                matches!(
                    value,
                    ComponentValue::Profile(_)
                        | ComponentValue::BannerPatterns(_)
                        | ComponentValue::CustomName(_)
                        | ComponentValue::RichName(_)
                        | ComponentValue::ItemName(_)
                        | ComponentValue::RichItemName(_)
                        | ComponentValue::TranslatedItemName(_)
                        | ComponentValue::Rarity(_)
                        | ComponentValue::TooltipDisplay(_)
                )
            })
            .map(|(id, value)| (*id, value.clone()))
            .collect();
        if kept.is_empty() {
            return Ok(None);
        }
        let patch = ValidatedPatch::new(kept, Default::default(), catalog)?;
        let item = Some(ItemStack::new(held.item(), 1, patch)?);
        let item = encode_stack(&item, catalog)?.ok_or("Missing head or banner")?;
        if pot {
            return Ok(Some(Self::Holder {
                slots: vec![None],
                numbers: Vec::new(),
                item: Some(item),
            }));
        }
        Ok(Some(Self::Item { item }))
    }

    /// The item that a broken head or banner drops.
    pub fn item(record: &[u8], catalog: &ItemCatalog) -> Option<ItemStack> {
        match Self::read(record)? {
            Self::Item { item }
            | Self::Holder {
                item: Some(item), ..
            } => decode_stack(Some(item), catalog).ok()?,
            _ => None,
        }
    }

    /// What a pot falls apart into.
    pub fn sherds(record: Option<&[u8]>, catalog: &ItemCatalog) -> Result<Vec<ItemStack>> {
        let kept = record.and_then(|record| Self::item(record, catalog));
        let sides = kept.as_ref().and_then(|pot| {
            pot.patch().added().values().find_map(|value| match value {
                ComponentValue::PotDecorations(sides) => Some(sides),
                _ => None,
            })
        });
        let Some(sides) = sides else {
            let brick = catalog.item_id("minecraft:brick").ok_or("unknown brick")?;
            let brick = ItemStack::new(brick, 1, Default::default())?;
            return Ok(vec![brick; 4]);
        };
        let [back, left, right, front] = &sides.0;
        [left, back, front, right]
            .into_iter()
            .flatten()
            .map(|side| Ok(side.unpack(catalog)?))
            .collect()
    }

    /// Appends the compound that clients draw the block from.
    pub fn nbt(&self, out: &mut Vec<u8>) -> Result<()> {
        out.push(10);
        match self {
            Self::Sign(sign) => {
                for (key, side) in [("front_text", &sign.front), ("back_text", &sign.back)] {
                    name(10, key, out);
                    side.nbt(out)?;
                }
                name(1, "is_waxed", out);
                out.push(u8::from(sign.waxed));
            }
            Self::Item { item } => {
                for value in item.values() {
                    match &value {
                        ComponentValue::Profile(_) => {
                            crate::player_data::named_component(out, "profile", &value);
                        }
                        ComponentValue::BannerPatterns(_) => {
                            crate::player_data::named_component(out, "patterns", &value);
                        }
                        _ => {}
                    }
                }
            }
            Self::Beacon { primary, secondary } => {
                for (key, effect) in [("primary_effect", primary), ("secondary_effect", secondary)]
                {
                    if let Some(effect) = effect {
                        name(8, key, out);
                        utf(effect, out);
                    }
                }
            }
            // Only the food on a campfire and the items on a shelf are drawn.
            Self::Holder { slots, .. } if matches!(slots.len(), 3 | 4) => {
                let stacks: Vec<_> = (0i8..)
                    .zip(slots)
                    .filter_map(|(index, slot)| Some((index, slot.as_ref()?)))
                    .collect();
                name(9, "Items", out);
                out.push(if stacks.is_empty() { 0 } else { 10 });
                out.extend_from_slice(&(stacks.len() as i32).to_be_bytes());
                for (index, stack) in stacks {
                    crate::player_data::stored_item(stack, index, out);
                }
            }
            Self::Spawner { mob } => {
                if let Some(mob) = mob {
                    name(10, "SpawnData", out);
                    name(10, "entity", out);
                    name(8, "id", out);
                    utf(mob, out);
                    out.extend_from_slice(&[0, 0]);
                }
            }
            Self::Buried { .. } => {}
            Self::Holder { item, .. } => {
                for value in item.iter().flat_map(|item| item.values()) {
                    if matches!(value, ComponentValue::PotDecorations(_)) {
                        crate::player_data::named_component(out, "sherds", &value);
                    }
                }
            }
        }
        out.push(0);
        Ok(())
    }
}

/// The compound of a block in a chunk: empty when it remembers nothing.
pub(crate) fn compound(record: Option<&[u8]>, out: &mut Vec<u8>) {
    let start = out.len();
    if let Some(decor) = record.and_then(Decor::read)
        && decor.nbt(out).is_ok()
    {
        return;
    }
    out.truncate(start);
    out.extend_from_slice(&[10, 0]);
}

pub(crate) fn update_packet(position: [i32; 3], kind: i32, record: Option<&[u8]>) -> Vec<u8> {
    let mut out = vec![6];
    out.extend_from_slice(&crate::runtime::packed_position(position).to_be_bytes());
    zerqon_protocol::codec::put_varint(kind, &mut out);
    compound(record, &mut out);
    out
}

pub(crate) fn is_sign(key: &str) -> bool {
    key.ends_with("_sign")
}

pub(crate) const BEACON: &str = "minecraft:beacon";

/// The record of a beacon that nobody has set.
pub(crate) fn idle_beacon() -> Result<Vec<u8>> {
    Decor::Beacon {
        primary: None,
        secondary: None,
    }
    .encode()
}

/// Heads, banners and pots, which are drawn after the item they were placed
/// from.
pub(crate) fn keeps_item(key: &str) -> bool {
    if key == POT {
        return true;
    }
    key.ends_with("_banner")
        || key.ends_with("_head") && key != "minecraft:piston_head"
        || key.ends_with("_skull")
}

/// The text of a component without its style.
fn plain(text: &Value) -> String {
    match text {
        Value::String(text) => text.clone(),
        Value::Array(parts) => parts.iter().map(plain).collect(),
        Value::Object(fields) => {
            let own = ["text", "translate", "keybind", "selector"]
                .iter()
                .find_map(|key| fields.get(*key)?.as_str())
                .unwrap_or_default();
            own.to_owned() + &fields.get("extra").map(plain).unwrap_or_default()
        }
        _ => String::new(),
    }
}

fn name(tag: u8, key: &str, out: &mut Vec<u8>) {
    out.push(tag);
    utf(key, out);
}

/// Only for names and colors, which are plain ASCII.
fn utf(text: &str, out: &mut Vec<u8>) {
    out.extend_from_slice(&(text.len() as u16).to_be_bytes());
    out.extend_from_slice(text.as_bytes());
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn a_sign_keeps_its_text_and_ignores_other_records() {
        let mut sign = Sign::default();
        sign.side(true)
            .write(["Shop".into(), "".into(), "".into(), "".into()]);
        sign.waxed = true;
        let record = Decor::Sign(sign.clone()).encode().unwrap();
        assert!(record.starts_with(PREFIX));
        assert_eq!(Decor::sign(Some(&record)), sign);
        assert_eq!(Decor::sign(Some(b"{\"schema\":1}")), Sign::default());
        assert!(sign.front.written() && !sign.back.written());

        let mut out = Vec::new();
        compound(Some(&record), &mut out);
        assert_eq!(&out[..13], b"\x0a\x0a\x00\x0afront_tex");
        assert_eq!(out.last(), Some(&0));
        let mut other = Vec::new();
        compound(Some(b"{\"schema\":1}"), &mut other);
        assert_eq!(other, [10, 0]);
    }

    #[test]
    fn rewriting_keeps_the_style_and_finds_commands() {
        let mut side = Side::default();
        side.lines[0] = json!({"text": "Go", "color": "red",
            "click_event": {"action": "run_command", "command": "/spawn"}});
        side.lines[1] = json!({"translate": "gui.ok"});
        assert_eq!(side.commands(), ["spawn"]);
        assert!(!side.editable());
        side.lines[1] = json!("");
        assert!(side.editable());
        side.write(["Stop".into(), "x".into(), "".into(), "".into()]);
        assert_eq!(side.lines[0]["color"], "red");
        assert_eq!(side.lines[0]["text"], "Stop");
        assert_eq!(side.lines[1], "x");
        side.color = "pinkish".into();
        assert!(!side.valid());
    }
}
