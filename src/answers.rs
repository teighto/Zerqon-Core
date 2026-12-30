//! Parts of command answers that can be clicked in the chat.
use crate::{Result, packets, rich_text};
use serde_json::{Value, json};

/// Splits off the part in brackets that follows the words.
fn bracketed<'a>(line: &'a str, before: &str) -> Option<(&'a str, &'a str, &'a str)> {
    let start = line.find(before)? + before.len();
    let inside = line[start..].strip_prefix('[')?;
    let end = inside.find(']')?;
    Some((&line[..start], &inside[..end], &inside[end + 1..]))
}

fn clickable(line: &str) -> Option<Value> {
    let (head, inside, tail, click, hint) = if line.starts_with("Seed: ") {
        let (head, seed, tail) = bracketed(line, "Seed: ")?;
        let click = json!({"action": "copy_to_clipboard", "value": seed});
        (head, seed, tail, click, "chat.copy.click")
    } else if line.starts_with("The nearest ") {
        let (head, place, tail) = bracketed(line, " is at ")?;
        let command = format!("/tp @s {}", place.replace(',', ""));
        let click = json!({"action": "suggest_command", "command": command});
        (head, place, tail, click, "chat.coordinates.tooltip")
    } else {
        return None;
    };
    Some(json!([
        head,
        {
            "text": format!("[{inside}]"),
            "color": "green",
            "click_event": click,
            "hover_event": {"action": "show_text", "value": {"translate": hint}},
        },
        tail,
    ]))
}

pub(crate) fn answer(line: &str) -> Result<Vec<u8>> {
    match clickable(line) {
        Some(text) => rich_text::system_chat(&text, false),
        None => Ok(packets::system_chat(line)),
    }
}

/// Why a command did not work.
pub(crate) fn refusal(reason: &str) -> Vec<u8> {
    packets::system_chat(&format!("§c{reason}"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn places_and_seeds_can_be_clicked() {
        let place = "The nearest minecraft:desert is at [10, ~, -5] (12 blocks away)";
        let text = clickable(place).unwrap();
        assert_eq!(rich_text::plain(&text), place);
        assert_eq!(text[1]["click_event"]["command"], "/tp @s 10 ~ -5");
        let seed = clickable("Seed: [-7]").unwrap();
        assert_eq!(seed[1]["click_event"]["value"], "-7");
        assert!(clickable("Seedy: [1]").is_none());
        answer(place).unwrap();
    }
}
