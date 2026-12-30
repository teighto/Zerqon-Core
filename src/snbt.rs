//! The text form of NBT that commands use.
use crate::{
    Result,
    nbt::{Fields, Kind, Nbt},
};
use serde_json::Value;

const MAX_DEPTH: usize = 64;

/// Reads a whole text as one value.
pub(crate) fn parse(text: &str) -> Result<Nbt> {
    let (value, used) = parse_prefix(text)?;
    if text[used..].trim().is_empty() {
        Ok(value)
    } else {
        Err(format!("Unexpected data after the value: {}", text[used..].trim()).into())
    }
}

/// Reads a text component, which needs no types.
pub(crate) fn parse_json(text: &str) -> Result<Value> {
    Ok(parse(text)?.json())
}

/// Reads the value at the start and tells how many bytes it took.
pub(crate) fn parse_prefix(text: &str) -> Result<(Nbt, usize)> {
    let mut reader = Reader { text, at: 0 };
    let value = reader.value(0)?;
    Ok((value, reader.at))
}

/// Writes a value the way `/data get` shows it.
pub(crate) fn show(value: &Nbt) -> String {
    match value {
        Nbt::End => "END".into(),
        Nbt::Byte(value) => format!("{value}b"),
        Nbt::Short(value) => format!("{value}s"),
        Nbt::Int(value) => value.to_string(),
        Nbt::Long(value) => format!("{value}L"),
        Nbt::Float(value) => format!("{value:?}f"),
        Nbt::Double(value) => format!("{value:?}d"),
        Nbt::Text(text) => quote(text),
        Nbt::List(kind, items) => {
            let items: Vec<_> = items.iter().map(show).collect();
            let start = match kind {
                Kind::List => "",
                Kind::Bytes => "B; ",
                Kind::Ints => "I; ",
                Kind::Longs => "L; ",
            };
            format!("[{start}{}]", items.join(", "))
        }
        Nbt::Compound(fields) => {
            let simple = |key: &str| {
                !key.is_empty()
                    && key
                        .chars()
                        .all(|c| c.is_ascii_alphanumeric() || matches!(c, '_' | '-' | '.' | '+'))
            };
            let fields: Vec<_> = fields
                .iter()
                .map(|(key, value)| {
                    let key = if simple(key) { key.clone() } else { quote(key) };
                    format!("{key}: {}", show(value))
                })
                .collect();
            format!("{{{}}}", fields.join(", "))
        }
    }
}

fn quote(text: &str) -> String {
    format!("\"{}\"", text.replace('\\', "\\\\").replace('"', "\\\""))
}

struct Reader<'a> {
    text: &'a str,
    at: usize,
}

impl Reader<'_> {
    fn peek(&self) -> Option<char> {
        self.text[self.at..].chars().next()
    }

    fn space(&mut self) {
        while let Some(next) = self.peek().filter(|next| next.is_whitespace()) {
            self.at += next.len_utf8();
        }
    }

    fn take(&mut self, wanted: char) -> bool {
        self.space();
        let found = self.peek() == Some(wanted);
        if found {
            self.at += wanted.len_utf8();
        }
        found
    }

    fn need(&mut self, wanted: char) -> Result<()> {
        if self.take(wanted) {
            Ok(())
        } else {
            Err(format!("Expected '{wanted}' at position {}", self.at).into())
        }
    }

    fn value(&mut self, depth: usize) -> Result<Nbt> {
        if depth > MAX_DEPTH {
            return Err("The data is nested too deeply".into());
        }
        self.space();
        match self.peek() {
            Some('{') => self.compound(depth),
            Some('[') => self.list(depth),
            Some('"' | '\'') => Ok(Nbt::Text(self.quoted()?)),
            _ => {
                let word = self.word();
                if word.is_empty() {
                    return Err(format!("Expected a value at position {}", self.at).into());
                }
                Ok(scalar(&word))
            }
        }
    }

    fn compound(&mut self, depth: usize) -> Result<Nbt> {
        self.need('{')?;
        let mut fields = Fields::new();
        while !self.take('}') {
            self.space();
            let quoted = matches!(self.peek(), Some('"' | '\''));
            let key = if quoted { self.quoted()? } else { self.word() };
            if key.is_empty() && !quoted {
                return Err(format!("Expected a key at position {}", self.at).into());
            }
            self.need(':')?;
            fields.insert(key, self.value(depth + 1)?);
            if !self.take(',') {
                self.need('}')?;
                break;
            }
        }
        Ok(Nbt::Compound(fields))
    }

    fn list(&mut self, depth: usize) -> Result<Nbt> {
        self.need('[')?;
        // `[I; 1, 2]` is an array of integers; B and L work the same way.
        self.space();
        let kind = match self.text.as_bytes().get(self.at..self.at + 2) {
            Some(b"B;") => Kind::Bytes,
            Some(b"I;") => Kind::Ints,
            Some(b"L;") => Kind::Longs,
            _ => Kind::List,
        };
        if kind != Kind::List {
            self.at += 2;
        }
        let mut items = Vec::new();
        while !self.take(']') {
            let item = self.value(depth + 1)?;
            items.push(item.fitted(kind).ok_or("An array holds only numbers")?);
            if !self.take(',') {
                self.need(']')?;
                break;
            }
        }
        Ok(Nbt::List(kind, items))
    }

    fn quoted(&mut self) -> Result<String> {
        let quote = self.peek().ok_or("Expected a string")?;
        self.at += quote.len_utf8();
        let mut out = String::new();
        loop {
            let next = self.peek().ok_or("The string is not closed")?;
            self.at += next.len_utf8();
            if next == quote {
                return Ok(out);
            }
            if next != '\\' {
                out.push(next);
                continue;
            }
            let escaped = self.peek().ok_or("The string is not closed")?;
            self.at += escaped.len_utf8();
            out.push(match escaped {
                'n' => '\n',
                't' => '\t',
                'r' => '\r',
                's' => ' ',
                'b' => '\u{8}',
                'f' => '\u{c}',
                'x' => self.code(2)?,
                'u' => self.code(4)?,
                'U' => self.code(8)?,
                '\\' | '"' | '\'' | '/' => escaped,
                other => return Err(format!("Unknown escape \\{other}").into()),
            });
        }
    }

    fn code(&mut self, digits: usize) -> Result<char> {
        let digits = self
            .text
            .get(self.at..self.at + digits)
            .ok_or("Unfinished character code")?;
        self.at += digits.len();
        let mut code = u32::from_str_radix(digits, 16)?;
        // JSON writes characters outside the basic plane as two halves.
        if (0xD800..0xDC00).contains(&code)
            && let Some(low) = self.text[self.at..]
                .strip_prefix("\\u")
                .and_then(|rest| rest.get(..4))
                .and_then(|low| u32::from_str_radix(low, 16).ok())
                .filter(|low| (0xDC00..0xE000).contains(low))
        {
            self.at += 6;
            code = 0x10000 + ((code - 0xD800) << 10) + (low - 0xDC00);
        }
        Ok(char::from_u32(code).ok_or("Unknown character code")?)
    }

    fn word(&mut self) -> String {
        let rest = &self.text[self.at..];
        let end = rest
            .find(|next: char| {
                !next.is_ascii_alphanumeric() && !matches!(next, '_' | '-' | '.' | '+')
            })
            .unwrap_or(rest.len());
        self.at += end;
        rest[..end].to_owned()
    }
}

fn scalar(word: &str) -> Nbt {
    match word {
        "true" => return Nbt::Byte(1),
        "false" => return Nbt::Byte(0),
        _ => {}
    }
    number(word).unwrap_or_else(|| Nbt::Text(word.to_owned()))
}

fn number(word: &str) -> Option<Nbt> {
    if !word.ends_with(|last: char| last.is_ascii_alphanumeric() || last == '.')
        || !word
            .starts_with(|first: char| first.is_ascii_digit() || matches!(first, '-' | '+' | '.'))
    {
        return None;
    }
    let broken = |text: &str| text.parse::<f64>().ok().filter(|value| value.is_finite());
    let (short, last) = word.split_at(word.len() - 1);
    match last {
        "b" | "B" => return short.parse().ok().map(Nbt::Byte),
        "s" | "S" => return short.parse().ok().map(Nbt::Short),
        "i" | "I" => return short.parse().ok().map(Nbt::Int),
        "l" | "L" => return short.parse().ok().map(Nbt::Long),
        "f" | "F" => {
            let value = short.parse::<f32>().ok()?;
            return value.is_finite().then_some(Nbt::Float(value));
        }
        "d" | "D" => return broken(short).map(Nbt::Double),
        _ => {}
    }
    if let Ok(whole) = word.parse::<i64>() {
        return Some(i32::try_from(whole).map_or(Nbt::Long(whole), Nbt::Int));
    }
    broken(word).map(Nbt::Double)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn values_of_every_kind_are_read() {
        for (text, wanted) in [
            (
                "{a:1b, 'b c': [I; 1, -2], d: {}}",
                json!({"a": true, "b c": [1, -2], "d": {}}),
            ),
            (
                r#"{"text":"\u0041\uD83D\uDE00","bold":true}"#,
                json!({"text": "A😀", "bold": true}),
            ),
            (
                "[1.5d, .5f, 2L, word, 'it\\'s',]",
                json!([1.5, 0.5, 2, "word", "it's"]),
            ),
            ("minecraft", json!("minecraft")),
            ("1.2.3", json!("1.2.3")),
            ("-", json!("-")),
        ] {
            assert_eq!(parse_json(text).unwrap(), wanted, "{text}");
        }
        let (value, used) = parse_prefix("{a:1} rest").unwrap();
        assert_eq!((value.json(), used), (json!({"a": 1}), 5));
    }

    #[test]
    fn broken_and_endless_input_is_refused() {
        let deep = "[".repeat(100_000);
        for text in [
            "",
            "{",
            "{a}",
            "{a:1",
            "[1 2]",
            "'open",
            "{a:1} b",
            "\"\\q\"",
            "\"\\uD800\"",
            &deep,
        ] {
            assert!(parse(text).is_err(), "{}", &text[..text.len().min(20)]);
        }
    }

    #[test]
    fn shown_values_keep_their_types() {
        let text =
            r#"{"a b": [1, 2.5d, "x\"\\y"], b: 1b, f: 3.0f, l: 7L, "minecraft:c": {d: -3s}}"#;
        assert_eq!(show(&parse(text).unwrap()), text);
        assert_eq!(parse("true").unwrap(), Nbt::Byte(1));
        assert_eq!(parse("200b").unwrap(), Nbt::Text("200b".into()));
        assert_eq!(
            parse("[B; 1, true]").unwrap(),
            parse("[B; 1b, 1b]").unwrap()
        );
        assert!(parse("[I; word]").is_err());
    }
}
