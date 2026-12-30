//! Styled text and the item components that carry it, such as names with
//! colors, books and player heads.
//!
//! Text is kept as compact JSON, the form plugins and data files use. Clients
//! read the same tree as NBT.
use crate::{
    ItemError,
    wire::{read_utf, write_utf},
};
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};
use zerqon_protocol::codec::{get_string, get_varint, put_string, put_varint, take};

const MAX_DEPTH: usize = 64;
const MAX_NODES: usize = 4096;
/// The most NBT one item component may take.
pub const MAX_COMPONENT_BYTES: usize = 65_536;
const MAX_PAGES: usize = 100;

fn invalid<T>(reason: &'static str) -> Result<T, ItemError> {
    Err(ItemError::Invalid(reason))
}

/// Appends a text component without a root name, as packets carry it.
pub fn encode_text(text: &Value, out: &mut Vec<u8>) -> Result<(), ItemError> {
    encode(text, out, 0)
}

fn encode(text: &Value, out: &mut Vec<u8>, depth: usize) -> Result<(), ItemError> {
    match text {
        Value::String(text) => {
            out.push(8);
            write_utf(text, out)
        }
        // The first part is the parent of the others.
        Value::Array(parts) => {
            let (first, rest) = parts
                .split_first()
                .ok_or(ItemError::Invalid("empty text component"))?;
            let mut parent = as_object(first);
            if !rest.is_empty() {
                let mut extra = match parent.remove("extra") {
                    Some(Value::Array(extra)) => extra,
                    _ => Vec::new(),
                };
                extra.extend_from_slice(rest);
                parent.insert("extra".into(), Value::Array(extra));
            }
            out.push(10);
            compound(&parent, out, depth + 1)
        }
        Value::Object(fields) => {
            out.push(10);
            compound(fields, out, depth + 1)
        }
        _ => invalid("invalid text component"),
    }
}

/// A component in its long form: an object, whatever it was written as.
pub fn as_object(text: &Value) -> Map<String, Value> {
    match text {
        Value::Object(fields) => fields.clone(),
        Value::String(text) => Map::from_iter([("text".to_owned(), Value::from(text.as_str()))]),
        Value::Array(parts) => Map::from_iter([
            ("text".to_owned(), Value::from("")),
            ("extra".to_owned(), Value::Array(parts.clone())),
        ]),
        other => Map::from_iter([("text".to_owned(), Value::from(other.to_string()))]),
    }
}

fn compound(fields: &Map<String, Value>, out: &mut Vec<u8>, depth: usize) -> Result<(), ItemError> {
    if depth > MAX_DEPTH {
        return Err(ItemError::Limit("text component depth"));
    }
    for (name, value) in fields {
        if value.is_null() {
            continue;
        }
        let at = out.len();
        out.push(0);
        write_utf(name, out)?;
        // Every part of these lists is a component; a plain string is short for one.
        let tag = match value {
            Value::Array(parts) if matches!(name.as_str(), "extra" | "with") => {
                let parts: Vec<Value> = parts
                    .iter()
                    .map(|part| Value::Object(as_object(part)))
                    .collect();
                list(&parts, out, depth + 1)?;
                9
            }
            _ => payload(value, out, depth + 1)?,
        };
        out[at] = tag;
    }
    out.push(0);
    Ok(())
}

fn tag_of(value: &Value) -> u8 {
    match value {
        Value::Bool(_) => 1,
        Value::Number(number) if number.as_i64().is_some_and(|n| i32::try_from(n).is_ok()) => 3,
        Value::Number(number) if number.is_i64() => 4,
        Value::Number(_) => 6,
        Value::String(_) | Value::Null => 8,
        Value::Array(_) => 9,
        Value::Object(_) => 10,
    }
}

fn list(values: &[Value], out: &mut Vec<u8>, depth: usize) -> Result<(), ItemError> {
    let tag = values.first().map_or(0, tag_of);
    if values.iter().any(|value| tag_of(value) != tag) {
        return invalid("a list in a text component mixes types");
    }
    out.push(tag);
    let count = i32::try_from(values.len()).map_err(|_| ItemError::Limit("text list"))?;
    out.extend_from_slice(&count.to_be_bytes());
    for value in values {
        payload(value, out, depth + 1)?;
    }
    Ok(())
}

fn payload(value: &Value, out: &mut Vec<u8>, depth: usize) -> Result<u8, ItemError> {
    if depth > MAX_DEPTH {
        return Err(ItemError::Limit("text component depth"));
    }
    let tag = tag_of(value);
    match value {
        Value::Bool(value) => out.push(u8::from(*value)),
        Value::Number(number) => match tag {
            3 => out.extend_from_slice(&(number.as_i64().unwrap_or_default() as i32).to_be_bytes()),
            4 => out.extend_from_slice(&number.as_i64().unwrap_or_default().to_be_bytes()),
            _ => out.extend_from_slice(&number.as_f64().unwrap_or_default().to_be_bytes()),
        },
        Value::String(text) => write_utf(text, out)?,
        Value::Null => write_utf("", out)?,
        Value::Array(values) => list(values, out, depth)?,
        Value::Object(fields) => compound(fields, out, depth)?,
    }
    Ok(tag)
}

/// Reads a text component that a client sent.
pub fn decode_text(data: &mut &[u8]) -> Result<Value, ItemError> {
    let tag = take(data, 1)?[0];
    if !matches!(tag, 8..=10) {
        return invalid("text component tag");
    }
    let mut nodes = MAX_NODES;
    let text = value(data, tag, 0, &mut nodes)?;
    if !has_content(&text) {
        return invalid("text component without content");
    }
    Ok(text)
}

/// Clients refuse a component that says nothing about what to show.
fn has_content(text: &Value) -> bool {
    const CONTENTS: [&str; 8] = [
        "text",
        "translate",
        "keybind",
        "score",
        "selector",
        "nbt",
        "sprite",
        "player",
    ];
    match text {
        Value::String(_) => true,
        Value::Array(parts) => !parts.is_empty() && parts.iter().all(has_content),
        Value::Object(fields) => {
            CONTENTS.iter().any(|name| fields.contains_key(*name))
                && match fields.get("extra") {
                    None => true,
                    Some(Value::Array(parts)) => parts.iter().all(has_content),
                    Some(_) => false,
                }
        }
        _ => false,
    }
}

fn bytes<const N: usize>(data: &mut &[u8]) -> Result<[u8; N], ItemError> {
    take(data, N)?
        .try_into()
        .map_err(|_| ItemError::Invalid("truncated text"))
}

fn value(data: &mut &[u8], tag: u8, depth: usize, nodes: &mut usize) -> Result<Value, ItemError> {
    if depth > MAX_DEPTH || *nodes == 0 {
        return Err(ItemError::Limit("text component complexity"));
    }
    *nodes -= 1;
    Ok(match tag {
        1 => match i8::from_be_bytes(bytes(data)?) {
            0 => Value::Bool(false),
            1 => Value::Bool(true),
            other => other.into(),
        },
        2 => i16::from_be_bytes(bytes(data)?).into(),
        3 => i32::from_be_bytes(bytes(data)?).into(),
        4 => i64::from_be_bytes(bytes(data)?).into(),
        5 => f32::from_be_bytes(bytes(data)?).into(),
        6 => f64::from_be_bytes(bytes(data)?).into(),
        8 => read_utf(data, MAX_COMPONENT_BYTES)?.into(),
        9 | 7 | 11 | 12 => {
            let element = match tag {
                9 => take(data, 1)?[0],
                7 => 1,
                11 => 3,
                _ => 4,
            };
            let count = u32::from_be_bytes(bytes(data)?) as usize;
            if count > *nodes || (element == 0 && count > 0) {
                return Err(ItemError::Limit("text component list"));
            }
            let mut values = Vec::with_capacity(count);
            for _ in 0..count {
                let mut item = value(data, element, depth + 1, nodes)?;
                // Lists of several types wrap each odd one in a nameless field.
                if let Value::Object(fields) = &mut item
                    && fields.len() == 1
                    && let Some(inner) = fields.remove("")
                {
                    item = inner;
                }
                values.push(item);
            }
            Value::Array(values)
        }
        10 => {
            let mut fields = Map::new();
            loop {
                let tag = take(data, 1)?[0];
                if tag == 0 {
                    break;
                }
                let name = read_utf(data, 256)?;
                let field = value(data, tag, depth + 1, nodes)?;
                if fields.insert(name, field).is_some() {
                    return invalid("duplicate text field");
                }
            }
            Value::Object(fields)
        }
        _ => return invalid("text component tag"),
    })
}

/// Whether a stored text can be shown to clients.
pub(crate) fn valid_text(json: &str) -> bool {
    let mut out = Vec::new();
    json.len() <= MAX_COMPONENT_BYTES
        && serde_json::from_str(json)
            .is_ok_and(|text| has_content(&text) && encode_text(&text, &mut out).is_ok())
        && out.len() <= MAX_COMPONENT_BYTES
}

pub(crate) fn write_text(json: &str, out: &mut Vec<u8>) -> Result<(), ItemError> {
    encode_text(&serde_json::from_str(json)?, out)
}

/// A number that compares by its bits, so that items can be compared.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Bits(u32);
impl Bits {
    pub fn new(value: f32) -> Self {
        Self(value.to_bits())
    }
    pub fn get(self) -> f32 {
        f32::from_bits(self.0)
    }
}
impl Serialize for Bits {
    fn serialize<S: serde::Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.serialize_f32(self.get())
    }
}
impl<'de> Deserialize<'de> for Bits {
    fn deserialize<D: serde::Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        f32::deserialize(deserializer).map(Self::new)
    }
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct ModelData {
    pub floats: Vec<Bits>,
    pub flags: Vec<bool>,
    pub strings: Vec<String>,
    pub colors: Vec<i32>,
}

impl ModelData {
    pub(crate) fn valid(&self) -> bool {
        const MOST: usize = 256;
        self.floats.len() <= MOST
            && self.flags.len() <= MOST
            && self.strings.len() <= MOST
            && self.colors.len() <= MOST
            && self.floats.iter().all(|value| value.get().is_finite())
            && self.strings.iter().all(|value| value.len() <= 256)
    }
    pub(crate) fn write(&self, out: &mut Vec<u8>) {
        put_varint(self.floats.len() as i32, out);
        for value in &self.floats {
            out.extend_from_slice(&value.get().to_be_bytes());
        }
        put_varint(self.flags.len() as i32, out);
        out.extend(self.flags.iter().map(|flag| u8::from(*flag)));
        put_varint(self.strings.len() as i32, out);
        for value in &self.strings {
            put_string(value, out);
        }
        put_varint(self.colors.len() as i32, out);
        for color in &self.colors {
            out.extend_from_slice(&color.to_be_bytes());
        }
    }
    pub(crate) fn read(data: &mut &[u8]) -> Result<Self, ItemError> {
        let mut result = Self::default();
        for _ in 0..count(data, 256)? {
            result
                .floats
                .push(Bits::new(f32::from_be_bytes(bytes(data)?)));
        }
        for _ in 0..count(data, 256)? {
            result.flags.push(flag(data)?);
        }
        for _ in 0..count(data, 256)? {
            result.strings.push(get_string(data, 256)?.to_owned());
        }
        for _ in 0..count(data, 256)? {
            result.colors.push(i32::from_be_bytes(bytes(data)?));
        }
        Ok(result)
    }
}

fn count(data: &mut &[u8], most: usize) -> Result<usize, ItemError> {
    usize::try_from(get_varint(data)?)
        .ok()
        .filter(|count| *count <= most)
        .ok_or(ItemError::Limit("component list"))
}

fn flag(data: &mut &[u8]) -> Result<bool, ItemError> {
    match take(data, 1)?[0] {
        0 => Ok(false),
        1 => Ok(true),
        _ => invalid("component flag"),
    }
}

/// The owner of a player head, whose skin the head shows.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct HeadProfile {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub id: Option<uuid::Uuid>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub name: Option<String>,
    #[serde(default)]
    pub properties: Vec<HeadProperty>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct HeadProperty {
    pub name: String,
    pub value: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub signature: Option<String>,
}

impl HeadProfile {
    pub(crate) fn valid(&self) -> bool {
        self.name.as_ref().is_none_or(|name| {
            name.chars().count() <= 16 && name.chars().all(|c| c > ' ' && c < '\u{7f}')
        }) && self.properties.len() <= 16
            && self.properties.iter().all(|property| {
                property.name.len() <= 64
                    && property.value.len() <= 32_767
                    && property.signature.as_ref().is_none_or(|s| s.len() <= 1024)
            })
            && self
                .properties
                .iter()
                .map(|property| property.value.len())
                .sum::<usize>()
                <= MAX_COMPONENT_BYTES / 2
    }
    pub(crate) fn write(&self, out: &mut Vec<u8>) {
        // A complete profile, or one that the client completes by itself.
        if let (Some(id), Some(name)) = (self.id, &self.name) {
            out.push(1);
            out.extend_from_slice(id.as_bytes());
            put_string(name, out);
        } else {
            out.push(0);
            out.push(u8::from(self.name.is_some()));
            if let Some(name) = &self.name {
                put_string(name, out);
            }
            out.push(u8::from(self.id.is_some()));
            if let Some(id) = self.id {
                out.extend_from_slice(id.as_bytes());
            }
        }
        put_varint(self.properties.len() as i32, out);
        for property in &self.properties {
            put_string(&property.name, out);
            put_string(&property.value, out);
            out.push(u8::from(property.signature.is_some()));
            if let Some(signature) = &property.signature {
                put_string(signature, out);
            }
        }
        // No textures of a resource pack take the place of the skin.
        out.extend_from_slice(&[0; 4]);
    }
    pub(crate) fn read(data: &mut &[u8]) -> Result<Self, ItemError> {
        let mut result = Self::default();
        if flag(data)? {
            result.id = Some(uuid::Uuid::from_bytes(bytes(data)?));
            result.name = Some(get_string(data, 16)?.to_owned());
        } else {
            if flag(data)? {
                result.name = Some(get_string(data, 16)?.to_owned());
            }
            if flag(data)? {
                result.id = Some(uuid::Uuid::from_bytes(bytes(data)?));
            }
        }
        for _ in 0..count(data, 16)? {
            result.properties.push(HeadProperty {
                name: get_string(data, 64)?.to_owned(),
                value: get_string(data, 32_767)?.to_owned(),
                signature: if flag(data)? {
                    Some(get_string(data, 1024)?.to_owned())
                } else {
                    None
                },
            });
        }
        if bytes(data)? != [0; 4] {
            return Err(ItemError::UnsupportedComponent(
                "player head with textures of a resource pack".into(),
            ));
        }
        Ok(result)
    }
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct WrittenBook {
    #[serde(default)]
    pub title: String,
    #[serde(default)]
    pub author: String,
    /// 0 is the original, 1 a copy, 2 a copy of a copy, 3 is tattered.
    #[serde(default)]
    pub generation: u8,
    /// Text components as JSON.
    #[serde(default)]
    pub pages: Vec<String>,
}

impl WrittenBook {
    pub(crate) fn valid(&self) -> bool {
        self.title.chars().count() <= 32
            && self.author.len() <= 256
            && self.generation <= 3
            && self.pages.len() <= MAX_PAGES
            && self.pages.iter().map(String::len).sum::<usize>() <= MAX_COMPONENT_BYTES
            && self.pages.iter().all(|page| valid_text(page))
    }
    pub(crate) fn write(&self, out: &mut Vec<u8>) -> Result<(), ItemError> {
        put_string(&self.title, out);
        out.push(0);
        put_string(&self.author, out);
        put_varint(i32::from(self.generation), out);
        put_varint(self.pages.len() as i32, out);
        for page in &self.pages {
            write_text(page, out)?;
            out.push(0);
        }
        // Selectors and scores in the text need no more work.
        out.push(1);
        Ok(())
    }
    pub(crate) fn read(data: &mut &[u8]) -> Result<Self, ItemError> {
        let title = get_string(data, 32)?.to_owned();
        if flag(data)? {
            get_string(data, 32)?;
        }
        let author = get_string(data, 256)?.to_owned();
        let generation = count(data, 3)? as u8;
        let mut pages = Vec::new();
        for _ in 0..count(data, MAX_PAGES)? {
            pages.push(decode_text(data)?.to_string());
            if flag(data)? {
                decode_text(data)?;
            }
        }
        flag(data)?;
        Ok(Self {
            title,
            author,
            generation,
            pages,
        })
    }
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct WritableBook {
    #[serde(default)]
    pub pages: Vec<String>,
}

impl WritableBook {
    pub(crate) fn valid(&self) -> bool {
        self.pages.len() <= MAX_PAGES
            && self.pages.iter().all(|page| page.chars().count() <= 1024)
            && self.pages.iter().map(String::len).sum::<usize>() <= MAX_COMPONENT_BYTES
    }
    pub(crate) fn write(&self, out: &mut Vec<u8>) {
        put_varint(self.pages.len() as i32, out);
        for page in &self.pages {
            put_string(page, out);
            out.push(0);
        }
    }
    pub(crate) fn read(data: &mut &[u8]) -> Result<Self, ItemError> {
        let mut pages = Vec::new();
        for _ in 0..count(data, MAX_PAGES)? {
            pages.push(get_string(data, 1024)?.to_owned());
            if flag(data)? {
                get_string(data, 1024)?;
            }
        }
        Ok(Self { pages })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn text_survives_the_way_to_a_client_and_back() {
        for text in [
            json!("plain"),
            json!({"text": "a", "bold": true, "color": "#ff0000", "extra": [{"text": "b"}]}),
            json!({"translate": "key", "with": [{"text": "x"}], "italic": false}),
        ] {
            let mut out = Vec::new();
            encode_text(&text, &mut out).unwrap();
            let mut data = out.as_slice();
            assert_eq!(decode_text(&mut data).unwrap(), text);
            assert!(data.is_empty());
        }
    }

    #[test]
    fn a_mixed_list_from_a_client_is_unwrapped() {
        // {text: "c", extra: [{"": "a"}, {text: "b"}]}
        let mut data: &[u8] =
            b"\x0a\x08\0\x04text\0\x01c\x09\x00\x05extra\x0a\0\0\0\x02\x08\0\0\0\x01a\0\x08\0\x04text\0\x01b\0\0";
        assert_eq!(
            decode_text(&mut data).unwrap(),
            json!({"text": "c", "extra": ["a", {"text": "b"}]})
        );
    }

    #[test]
    fn hostile_text_is_refused() {
        let mut deep = vec![10];
        for _ in 0..200 {
            deep.extend_from_slice(b"\x0a\0\x01a");
        }
        assert!(decode_text(&mut deep.as_slice()).is_err());
        assert!(decode_text(&mut b"\x09\x08\x7f\xff\xff\xff".as_slice()).is_err());
        assert!(decode_text(&mut b"\x0a\x08\0\x04text".as_slice()).is_err());
        assert!(decode_text(&mut b"\x0a\0".as_slice()).is_err());
        assert!(!valid_text("5"));
        assert!(!valid_text("{}"));
        assert!(!valid_text("{"));
    }

    #[test]
    fn heads_books_and_model_data_roundtrip() {
        let property = HeadProperty {
            name: "textures".into(),
            value: "e30=".into(),
            signature: None,
        };
        for head in [
            HeadProfile::default(),
            HeadProfile {
                id: Some(uuid::Uuid::from_u128(7)),
                name: Some("teighto".into()),
                properties: vec![property.clone()],
            },
            HeadProfile {
                id: Some(uuid::Uuid::from_u128(7)),
                name: None,
                properties: vec![HeadProperty {
                    signature: Some("s".into()),
                    ..property
                }],
            },
        ] {
            let mut out = Vec::new();
            head.write(&mut out);
            let mut data = out.as_slice();
            assert!(head.valid());
            assert_eq!(HeadProfile::read(&mut data).unwrap(), head);
            assert!(data.is_empty());
        }
        let book = WrittenBook {
            title: "Правила".into(),
            author: "a".into(),
            generation: 1,
            pages: vec![json!({"text": "x"}).to_string(), json!("y").to_string()],
        };
        let mut out = Vec::new();
        book.write(&mut out).unwrap();
        assert!(book.valid());
        assert_eq!(WrittenBook::read(&mut out.as_slice()).unwrap(), book);
        let draft = WritableBook {
            pages: vec!["один".into(), String::new()],
        };
        out.clear();
        draft.write(&mut out);
        assert_eq!(WritableBook::read(&mut out.as_slice()).unwrap(), draft);
        let model = ModelData {
            floats: vec![Bits::new(12.5)],
            flags: vec![true, false],
            strings: vec!["a".into()],
            colors: vec![-1],
        };
        out.clear();
        model.write(&mut out);
        assert!(model.valid());
        assert_eq!(ModelData::read(&mut out.as_slice()).unwrap(), model);
    }
}
