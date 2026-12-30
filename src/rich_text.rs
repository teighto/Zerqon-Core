//! Text components as JSON, which plugins use, turned into the NBT that clients read.
use crate::Result;
use serde_json::Value;

const MAX_DEPTH: usize = 64;
const MAX_BYTES: usize = 1024 * 1024;

/// Appends a text component without a root name, as packets carry it.
pub(crate) fn encode(text: &Value, out: &mut Vec<u8>) -> Result<()> {
    let start = out.len();
    let written = zerqon_inventory::encode_text(text, out);
    if written.is_err() || out.len() - start > MAX_BYTES {
        out.truncate(start);
        written?;
        return Err("Text component is too large".into());
    }
    Ok(())
}

/// A packet that is an identifier followed by one text component.
pub(crate) fn packet(id: u8, text: &Value) -> Result<Vec<u8>> {
    let mut out = vec![id];
    encode(text, &mut out)?;
    Ok(out)
}

pub(crate) fn system_chat(text: &Value, overlay: bool) -> Result<Vec<u8>> {
    let mut out = packet(124, text)?;
    out.push(u8::from(overlay));
    Ok(out)
}

/// The words of a component without colors, for the console.
pub(crate) fn plain(text: &Value) -> String {
    let mut out = String::new();
    collect(text, &mut out, 0);
    out
}

fn collect(text: &Value, out: &mut String, depth: usize) {
    if depth > MAX_DEPTH {
        return;
    }
    match text {
        Value::String(text) => out.push_str(text),
        Value::Array(parts) => parts.iter().for_each(|part| collect(part, out, depth + 1)),
        Value::Object(fields) => {
            if let Some(text) = fields.get("text") {
                collect(text, out, depth + 1);
            } else if let Some(key) = fields.get("fallback").or_else(|| fields.get("translate")) {
                collect(key, out, depth + 1);
            }
            if let Some(extra) = fields.get("extra") {
                collect(extra, out, depth + 1);
            }
        }
        Value::Number(number) => out.push_str(&number.to_string()),
        Value::Bool(_) | Value::Null => {}
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn styles_and_children_become_nbt() {
        let mut out = Vec::new();
        encode(&json!({"text": "a", "bold": true}), &mut out).unwrap();
        // serde_json keeps object keys sorted.
        let mut expected = vec![10, 1, 0, 4];
        expected.extend_from_slice(b"bold\x01\x08\x00\x04text\x00\x01a\x00");
        assert_eq!(out, expected);

        out.clear();
        encode(
            &json!({"text": "", "extra": ["b", {"text": "c"}]}),
            &mut out,
        )
        .unwrap();
        let mut expected = vec![10, 9, 0, 5];
        expected.extend_from_slice(b"extra\x0a\x00\x00\x00\x02");
        expected.extend_from_slice(b"\x08\x00\x04text\x00\x01b\x00");
        expected.extend_from_slice(b"\x08\x00\x04text\x00\x01c\x00");
        expected.extend_from_slice(b"\x08\x00\x04text\x00\x00\x00");
        assert_eq!(out, expected);
    }

    #[test]
    fn a_refused_component_leaves_the_packet_as_it_was() {
        let mut deep = json!("x");
        for _ in 0..100 {
            deep = json!({"text": "", "extra": [deep]});
        }
        let mut out = vec![1, 2];
        assert!(encode(&deep, &mut out).is_err());
        assert!(encode(&json!({"text": "", "a": [1, "b"]}), &mut out).is_err());
        assert!(encode(&json!(5), &mut out).is_err());
        assert_eq!(out, [1, 2]);
    }

    #[test]
    fn plain_text_joins_all_parts() {
        let text = json!([{"text": "a", "extra": ["b"]}, {"translate": "key"}, "c"]);
        assert_eq!(plain(&text), "abkeyc");
    }
}
