//! NBT values that keep their types, for commands and custom data of items.
use crate::Result;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::collections::BTreeMap;

const MAX_DEPTH: usize = 512;

/// A list may hold anything; the arrays hold only their kind of number.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) enum Kind {
    List,
    Bytes,
    Ints,
    Longs,
}

#[derive(Clone, Debug, Default, Deserialize, PartialEq, Serialize)]
#[serde(try_from = "String", into = "String")]
pub(crate) enum Nbt {
    /// No value at all.
    #[default]
    End,
    Byte(i8),
    Short(i16),
    Int(i32),
    Long(i64),
    Float(f32),
    Double(f64),
    Text(String),
    List(Kind, Vec<Nbt>),
    Compound(Fields),
}

pub(crate) type Fields = BTreeMap<String, Nbt>;

impl From<Nbt> for String {
    fn from(value: Nbt) -> Self {
        crate::snbt::show(&value)
    }
}

impl TryFrom<String> for Nbt {
    type Error = String;

    fn try_from(text: String) -> std::result::Result<Self, String> {
        crate::snbt::parse(&text).map_err(|error| error.to_string())
    }
}

/// Whole numbers become integers where they fit, as in the text form.
impl From<&Value> for Nbt {
    fn from(value: &Value) -> Self {
        match value {
            Value::Null => Self::End,
            Value::Bool(on) => Self::Byte(i8::from(*on)),
            Value::Number(number) => match number.as_i64() {
                Some(whole) => i32::try_from(whole).map_or(Self::Long(whole), Self::Int),
                None => Self::Double(number.as_f64().unwrap_or_default()),
            },
            Value::String(text) => Self::Text(text.clone()),
            Value::Array(list) => Self::list(list.iter().map(Self::from)),
            Value::Object(fields) => Self::Compound(
                fields
                    .iter()
                    .map(|(key, value)| (key.clone(), Self::from(value)))
                    .collect(),
            ),
        }
    }
}

impl From<&str> for Nbt {
    fn from(text: &str) -> Self {
        Self::Text(text.to_owned())
    }
}

impl Nbt {
    pub(crate) fn list(values: impl IntoIterator<Item = Self>) -> Self {
        Self::List(Kind::List, values.into_iter().collect())
    }

    pub(crate) fn ints(values: impl IntoIterator<Item = i32>) -> Self {
        Self::List(Kind::Ints, values.into_iter().map(Self::Int).collect())
    }

    pub(crate) fn fields(&self) -> Option<&Fields> {
        match self {
            Self::Compound(fields) => Some(fields),
            _ => None,
        }
    }

    pub(crate) fn fields_mut(&mut self) -> Option<&mut Fields> {
        match self {
            Self::Compound(fields) => Some(fields),
            _ => None,
        }
    }

    pub(crate) fn get(&self, key: &str) -> Option<&Self> {
        self.fields()?.get(key)
    }

    pub(crate) fn items(&self) -> &[Self] {
        match self {
            Self::List(_, items) => items,
            _ => &[],
        }
    }

    pub(crate) fn items_mut(&mut self) -> Option<&mut Vec<Self>> {
        match self {
            Self::List(_, items) => Some(items),
            _ => None,
        }
    }

    pub(crate) fn text(&self) -> Option<&str> {
        match self {
            Self::Text(text) => Some(text),
            _ => None,
        }
    }

    pub(crate) fn number(&self) -> Option<f64> {
        Some(match self {
            Self::Byte(value) => f64::from(*value),
            Self::Short(value) => f64::from(*value),
            Self::Int(value) => f64::from(*value),
            Self::Long(value) => *value as f64,
            Self::Float(value) => f64::from(*value),
            Self::Double(value) => *value,
            _ => return None,
        })
    }

    fn whole(&self) -> Option<i64> {
        match self {
            Self::Long(value) => Some(*value),
            value => value.number().map(|value| value.floor() as i64),
        }
    }

    /// Makes a value fit into an array; a list takes everything.
    pub(crate) fn fitted(&self, kind: Kind) -> Option<Self> {
        Some(match kind {
            Kind::List => self.clone(),
            Kind::Bytes => Self::Byte(self.whole()? as i8),
            Kind::Ints => Self::Int(self.whole()? as i32),
            Kind::Longs => Self::Long(self.whole()?),
        })
    }

    /// The same data without the types. The bytes 0 and 1 are switches.
    pub(crate) fn json(&self) -> Value {
        match self {
            Self::End => Value::Null,
            Self::Byte(value @ (0 | 1)) => (*value == 1).into(),
            Self::Byte(value) => (*value).into(),
            Self::Short(value) => (*value).into(),
            Self::Int(value) => (*value).into(),
            Self::Long(value) => (*value).into(),
            // The shortest text of the number, so that 0.1 stays 0.1.
            Self::Float(value) => value
                .to_string()
                .parse::<f64>()
                .map_or(Value::Null, Value::from),
            Self::Double(value) => (*value).into(),
            Self::Text(text) => text.as_str().into(),
            Self::List(_, items) => items.iter().map(Self::json).collect(),
            Self::Compound(fields) => Value::Object(
                fields
                    .iter()
                    .map(|(key, value)| (key.clone(), value.json()))
                    .collect(),
            ),
        }
    }

    fn id(&self) -> u8 {
        match self {
            Self::End => 0,
            Self::Byte(_) => 1,
            Self::Short(_) => 2,
            Self::Int(_) => 3,
            Self::Long(_) => 4,
            Self::Float(_) => 5,
            Self::Double(_) => 6,
            Self::List(Kind::Bytes, _) => 7,
            Self::Text(_) => 8,
            Self::List(Kind::List, _) => 9,
            Self::Compound(_) => 10,
            Self::List(Kind::Ints, _) => 11,
            Self::List(Kind::Longs, _) => 12,
        }
    }

    /// Writes a nameless value with its type before it.
    pub(crate) fn encode(&self, out: &mut Vec<u8>) -> Result<()> {
        out.push(self.id());
        self.payload(out)
    }

    fn payload(&self, out: &mut Vec<u8>) -> Result<()> {
        match self {
            Self::End => {}
            Self::Byte(value) => out.push(*value as u8),
            Self::Short(value) => out.extend(value.to_be_bytes()),
            Self::Int(value) => out.extend(value.to_be_bytes()),
            Self::Long(value) => out.extend(value.to_be_bytes()),
            Self::Float(value) => out.extend(value.to_be_bytes()),
            Self::Double(value) => out.extend(value.to_be_bytes()),
            Self::Text(text) => put_text(text, out)?,
            Self::List(Kind::List, items) => {
                let first = items.first().map_or(0, Self::id);
                // A list of different types travels as a list of compounds.
                let mixed = items.iter().any(|item| item.id() != first);
                out.push(if mixed { 10 } else { first });
                out.extend(i32::try_from(items.len())?.to_be_bytes());
                for item in items {
                    if (mixed && item.id() != 10) || item.wrapped().is_some() {
                        out.push(item.id());
                        put_text("", out)?;
                        item.payload(out)?;
                        out.push(0);
                    } else {
                        item.payload(out)?;
                    }
                }
            }
            Self::List(kind, items) => {
                out.extend(i32::try_from(items.len())?.to_be_bytes());
                for item in items {
                    let item = item.fitted(*kind).ok_or("Expected a number")?;
                    item.payload(out)?;
                }
            }
            Self::Compound(fields) => {
                for (key, value) in fields {
                    out.push(value.id());
                    put_text(key, out)?;
                    value.payload(out)?;
                }
                out.push(0);
            }
        }
        Ok(())
    }

    fn wrapped(&self) -> Option<&Self> {
        self.fields()
            .filter(|fields| fields.len() == 1)
            .and_then(|fields| fields.get(""))
    }

    /// Reads a nameless value with its type before it.
    pub(crate) fn decode(data: &mut &[u8]) -> Result<Self> {
        let [id] = take(data)?;
        Self::read(id, data, 0)
    }

    /// Reads the fields of a compound that has no type before it.
    pub(crate) fn decode_fields(data: &mut &[u8]) -> Result<Self> {
        Self::read(10, data, 0)
    }

    fn read(id: u8, data: &mut &[u8], depth: usize) -> Result<Self> {
        if depth > MAX_DEPTH {
            return Err("The data is nested too deeply".into());
        }
        Ok(match id {
            0 => Self::End,
            1 => Self::Byte(i8::from_be_bytes(take(data)?)),
            2 => Self::Short(i16::from_be_bytes(take(data)?)),
            3 => Self::Int(i32::from_be_bytes(take(data)?)),
            4 => Self::Long(i64::from_be_bytes(take(data)?)),
            5 => Self::Float(f32::from_be_bytes(take(data)?)),
            6 => Self::Double(f64::from_be_bytes(take(data)?)),
            8 => Self::Text(take_text(data)?),
            7 | 9 | 11 | 12 => {
                let (kind, inner) = match id {
                    7 => (Kind::Bytes, 1),
                    11 => (Kind::Ints, 3),
                    12 => (Kind::Longs, 4),
                    _ => (Kind::List, take::<1>(data)?[0]),
                };
                let count = usize::try_from(i32::from_be_bytes(take(data)?)).unwrap_or(0);
                // Every element except an empty one takes at least a byte.
                if count > data.len() {
                    return Err("The list is longer than the data".into());
                }
                let mut items = Vec::new();
                for _ in 0..count {
                    let item = Self::read(inner, data, depth + 1)?;
                    items.push(match item.wrapped() {
                        Some(inner) => inner.clone(),
                        None => item,
                    });
                }
                Self::List(kind, items)
            }
            10 => {
                let mut fields = Fields::new();
                loop {
                    let [id] = take(data)?;
                    if id == 0 {
                        break;
                    }
                    let key = take_text(data)?;
                    fields.insert(key, Self::read(id, data, depth + 1)?);
                }
                Self::Compound(fields)
            }
            _ => return Err(format!("Unknown NBT type {id}").into()),
        })
    }
}

fn take<const N: usize>(data: &mut &[u8]) -> Result<[u8; N]> {
    let (head, rest) = data.split_first_chunk().ok_or("The data ends too early")?;
    *data = rest;
    Ok(*head)
}

/// Java writes zero as two bytes and characters outside the basic plane as two halves.
fn put_text(text: &str, out: &mut Vec<u8>) -> Result<()> {
    let mut bytes = Vec::with_capacity(text.len());
    for unit in text.encode_utf16() {
        match unit {
            1..=0x7f => bytes.push(unit as u8),
            0 | 0x80..=0x7ff => {
                bytes.extend([0xc0 | (unit >> 6) as u8, 0x80 | (unit & 0x3f) as u8]);
            }
            _ => bytes.extend([
                0xe0 | (unit >> 12) as u8,
                0x80 | (unit >> 6 & 0x3f) as u8,
                0x80 | (unit & 0x3f) as u8,
            ]),
        }
    }
    let length = u16::try_from(bytes.len()).map_err(|_| "The string is too long")?;
    out.extend(length.to_be_bytes());
    out.extend(bytes);
    Ok(())
}

fn take_text(data: &mut &[u8]) -> Result<String> {
    let length = usize::from(u16::from_be_bytes(take(data)?));
    let (text, rest) = data
        .split_at_checked(length)
        .ok_or("The data ends too early")?;
    *data = rest;
    let mut units = Vec::with_capacity(length);
    let mut bytes = text.iter().map(|byte| u16::from(*byte));
    let broken = "The string is not valid";
    while let Some(first) = bytes.next() {
        let mut more = || {
            bytes
                .next()
                .filter(|next| next & 0xc0 == 0x80)
                .map(|next| next & 0x3f)
                .ok_or(broken)
        };
        units.push(match first {
            0..=0x7f => first,
            0xc0..=0xdf => (first & 0x1f) << 6 | more()?,
            0xe0..=0xef => (first & 0x0f) << 12 | more()? << 6 | more()?,
            _ => return Err(broken.into()),
        });
    }
    Ok(String::from_utf16(&units).map_err(|_| broken)?)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_type_survives_the_binary_form() {
        let text = "{a: 1b, b: 2s, c: 3, d: 4L, e: 1.5f, f: 2.5d, g: \"\u{0}é😀\", \
                    h: [B; 1B, -1B], i: [I; 1, 2], j: [L; 5L], k: [1, \"x\", {y: 1b}], \
                    l: [], m: [{\"\": 1}], n: {}}";
        let value = crate::snbt::parse(text).unwrap();
        let mut bytes = Vec::new();
        value.encode(&mut bytes).unwrap();
        let mut rest = bytes.as_slice();
        assert_eq!(Nbt::decode(&mut rest).unwrap(), value);
        assert!(rest.is_empty());
        assert_eq!(
            crate::snbt::parse(&crate::snbt::show(&value)).unwrap(),
            value
        );
        for end in 0..bytes.len() {
            assert!(Nbt::decode(&mut &bytes[..end]).is_err(), "{end}");
        }
        let stored = serde_json::to_string(&value).unwrap();
        assert_eq!(serde_json::from_str::<Nbt>(&stored).unwrap(), value);
    }

    #[test]
    fn hostile_binary_data_is_refused() {
        // Nested lists without an end, and a list that promises too much.
        let deep = [9, 0, 0, 0, 1].repeat(100_000);
        assert!(Nbt::decode(&mut &[&[9][..], &deep].concat()[..]).is_err());
        assert!(Nbt::decode(&mut &[9, 1, 0x7f, 0xff, 0xff, 0xff][..]).is_err());
        assert!(Nbt::decode(&mut &[99][..]).is_err());
    }
}
