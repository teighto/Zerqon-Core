//! Items as commands write and show them: `stick[custom_name="Wand"]`.
use crate::{
    Result,
    nbt::{Fields, Nbt},
    player_data::{EFFECTS, POTION_NAMES, item_compound},
    player_store::decode_stack,
    snbt,
};
use serde_json::{Map, Value, json};
use zerqon_inventory::{DYE_NAMES as COLORS, ItemCatalog, ItemStack};

const SHAPES: [&str; 5] = ["small_ball", "large_ball", "star", "creeper", "burst"];
const RARITIES: [&str; 4] = ["common", "uncommon", "rare", "epic"];

fn namespaced(name: &str) -> String {
    if name.contains(':') {
        name.to_ascii_lowercase()
    } else {
        format!("minecraft:{}", name.to_ascii_lowercase())
    }
}

/// A name and what stands in the brackets after it, split at the commas.
pub(crate) fn split(text: &str) -> Result<(&str, Vec<&str>)> {
    let Some(start) = text.find('[') else {
        return Ok((text, Vec::new()));
    };
    let inner = text[start + 1..]
        .strip_suffix(']')
        .ok_or("Expected ']' at the end of the item")?;
    let (mut depth, mut quote, mut escaped, mut from) = (0_i32, None, false, 0);
    let mut parts = Vec::new();
    for (at, next) in inner.char_indices() {
        match (quote, next) {
            _ if escaped => escaped = false,
            (Some(_), '\\') => escaped = true,
            (Some(open), _) if next == open => quote = None,
            (Some(_), _) => {}
            (None, '"' | '\'') => quote = Some(next),
            (None, '[' | '{') => depth += 1,
            (None, ']' | '}') => depth -= 1,
            (None, ',') if depth == 0 => {
                parts.push(inner[from..at].trim());
                from = at + 1;
            }
            _ => {}
        }
    }
    if depth != 0 || quote.is_some() {
        return Err("The components of the item are not closed".into());
    }
    let last = inner[from..].trim();
    if !last.is_empty() {
        parts.push(last);
    }
    Ok((&text[..start], parts))
}

/// Reads an item without its count.
pub(crate) fn parse(text: &str, catalog: &ItemCatalog) -> Result<ItemStack> {
    let (name, parts) = split(text)?;
    let mut components = Fields::new();
    for part in parts {
        if let Some(key) = part.strip_prefix('!') {
            components.insert(format!("!{}", namespaced(key.trim())), Nbt::End);
            continue;
        }
        let (key, value) = part
            .split_once('=')
            .ok_or_else(|| format!("Expected a value for component '{part}'"))?;
        let key = namespaced(key.trim());
        if components
            .insert(key.clone(), snbt::parse(value)?)
            .is_some()
        {
            return Err(format!("Component '{key}' is repeated").into());
        }
    }
    build(name, 1, &components, catalog)
}

/// Reads `{id: ..., count: ..., components: {...}}`.
pub(crate) fn from_nbt(item: &Nbt, catalog: &ItemCatalog) -> Result<ItemStack> {
    let name = item.get("id").and_then(Nbt::text);
    let count = match item.get("count") {
        None => 1,
        Some(count) => whole(&count.json())?,
    };
    let empty = Fields::new();
    let components = item.get("components").and_then(Nbt::fields);
    build(
        name.ok_or("An item needs an id")?,
        count,
        components.unwrap_or(&empty),
        catalog,
    )
}

fn build(name: &str, count: i64, components: &Fields, catalog: &ItemCatalog) -> Result<ItemStack> {
    let name = namespaced(name);
    if catalog.item_id(&name).is_none() {
        return Err(format!("Unknown item '{name}'").into());
    }
    let stack = serde_json::from_value(record(&name, count, components, 0)?)
        .map_err(|error| format!("Malformed item: {error}"))?;
    Ok(decode_stack(Some(stack), catalog)?.ok_or("An item needs a count")?)
}

/// An item as it lies inside of another one.
fn inner(item: &Nbt, depth: usize) -> Result<Value> {
    let name = item.get("id").and_then(Nbt::text);
    let count = item.get("count").map_or(Ok(1), |n| whole(&n.json()))?;
    let empty = Fields::new();
    let components = item.get("components").and_then(Nbt::fields);
    record(
        &namespaced(name.ok_or("An item needs an id")?),
        count,
        components.unwrap_or(&empty),
        depth + 1,
    )
}

/// The slots of a box: `[{slot: 0, item: {id: ...}}, ...]`.
fn container(value: &Nbt, depth: usize) -> Result<Value> {
    let mut slots = Vec::new();
    for entry in value.items() {
        let slot = entry.get("slot").ok_or("Every item needs a slot")?;
        let slot = usize::try_from(whole(&slot.json())?)
            .ok()
            .filter(|slot| *slot < zerqon_inventory::MAX_PACKED)
            .ok_or("Slot out of range")?;
        if slots.len() <= slot {
            slots.resize(slot + 1, Value::Null);
        }
        slots[slot] = inner(entry.get("item").ok_or("Every slot needs an item")?, depth)?;
    }
    Ok(slots.into())
}

/// How the server stores an item with these components.
fn record(name: &str, count: i64, components: &Fields, depth: usize) -> Result<Value> {
    if depth > 8 {
        return Err("Too many items inside of each other".into());
    }
    let (mut added, mut removed) = (Vec::new(), Vec::new());
    for (key, value) in components {
        if let Some(key) = key.strip_prefix('!') {
            removed.push(namespaced(key));
            continue;
        }
        let key = namespaced(key);
        let value = if key == "minecraft:custom_data" {
            custom_data(value).map(|bytes| ("custom_data", Some(bytes.into())))
        } else if key == "minecraft:container" {
            container(value, depth).map(|slots| ("container", Some(slots)))
        } else if key == "minecraft:bundle_contents" {
            let items = value.items().iter().map(|item| inner(item, depth));
            let items: Result<Vec<_>> = items.collect();
            items.map(|items| ("bundle", Some(items.into())))
        } else if key == "minecraft:pot_decorations" {
            let sides = zerqon_inventory::PotDecorations::SIDES.map(|side| match value.get(side) {
                None => Ok(Value::Null),
                Some(item) => inner(item, depth),
            });
            let sides: Result<Vec<_>> = sides.into_iter().collect();
            sides.map(|sides| ("pot_decorations", Some(sides.into())))
        } else {
            stored(&key, &value.json())
        };
        let (kind, value) =
            value.map_err(|error| format!("Malformed '{key}' component: {error}"))?;
        added.push(json!({"component": key, "value": match value {
            None => json!({"type": kind}),
            Some(value) => json!({"type": kind, "value": value}),
        }}));
    }
    Ok(json!({"item": name, "count": count, "added": added, "removed": removed}))
}

/// The item as `/data` shows it.
pub(crate) fn to_nbt(stack: &ItemStack, catalog: &ItemCatalog) -> Result<Nbt> {
    let bytes = item_compound(stack, catalog)?;
    Nbt::decode_fields(&mut bytes.as_slice())
}

/// Custom data keeps the type of each number. It may also stand in a string.
fn custom_data(value: &Nbt) -> Result<Vec<u8>> {
    let parsed;
    let value = match value.text() {
        Some(text) => {
            parsed = snbt::parse(text)?;
            &parsed
        }
        None => value,
    };
    if value.fields().is_none() {
        return Err("Expected a compound".into());
    }
    let mut bytes = Vec::new();
    value.encode(&mut bytes)?;
    Ok(bytes)
}

fn whole(value: &Value) -> Result<i64> {
    let number = match value {
        Value::Bool(on) => i64::from(*on),
        Value::Number(number) => number
            .as_i64()
            .or_else(|| number.as_f64().map(|number| number as i64))
            .ok_or("Expected a whole number")?,
        _ => return Err(format!("Expected a number, not {value}").into()),
    };
    Ok(number)
}

fn flag(value: &Value, usual: bool) -> bool {
    match value {
        Value::Bool(on) => *on,
        Value::Number(number) => number.as_f64() != Some(0.0),
        _ => usual,
    }
}

fn string(value: &Value) -> Result<&str> {
    Ok(value
        .as_str()
        .ok_or_else(|| format!("Expected a string, not {value}"))?)
}

fn index(names: &[&str], value: &Value) -> Result<usize> {
    let name = string(value)?;
    let name = name.strip_prefix("minecraft:").unwrap_or(name);
    Ok(names
        .iter()
        .position(|known| known.strip_prefix("minecraft:").unwrap_or(known) == name)
        .ok_or_else(|| format!("Unknown value '{name}'"))?)
}

/// `0xRRGGBB` as a number or as three parts from 0 to 1.
fn color(value: &Value) -> Result<i64> {
    match value {
        Value::Array(parts) if parts.len() == 3 => {
            let mut color = 0;
            for part in parts {
                let part = part.as_f64().ok_or("Expected a number")?;
                color = color << 8 | (part.clamp(0.0, 1.0) * 255.0) as i64;
            }
            Ok(color)
        }
        Value::Object(fields) if fields.contains_key("rgb") => color(&fields["rgb"]),
        _ => whole(value),
    }
}

fn numbers(value: &Value, read: impl Fn(&Value) -> Result<i64>) -> Result<Vec<i64>> {
    value.as_array().into_iter().flatten().map(read).collect()
}

fn effects(value: &Value) -> Result<Vec<Value>> {
    let mut effects = Vec::new();
    for effect in value.as_array().into_iter().flatten() {
        let particles = flag(&effect["show_particles"], true);
        effects.push(json!({"id": index(&EFFECTS, &effect["id"])?, "details": {
            "amplifier": match &effect["amplifier"] { Value::Null => 0, value => whole(value)? },
            "duration": match &effect["duration"] { Value::Null => 0, value => whole(value)? },
            "ambient": flag(&effect["ambient"], false),
            "particles": particles,
            "icon": flag(&effect["show_icon"], particles),
            "hidden": null,
        }}));
    }
    Ok(effects)
}

fn explosion(value: &Value) -> Result<Value> {
    Ok(json!({
        "shape": index(&SHAPES, &value["shape"])?,
        "colors": numbers(&value["colors"], color)?,
        "fade_colors": numbers(&value["fade_colors"], color)?,
        "has_trail": flag(&value["has_trail"], false),
        "has_twinkle": flag(&value["has_twinkle"], false),
    }))
}

/// Text is short when it is only words, and JSON when it has a style.
fn text(value: &Value) -> Option<&str> {
    match value {
        Value::String(text) => Some(text),
        Value::Object(fields) if fields.len() == 1 => fields.get("text")?.as_str(),
        _ => None,
    }
}

fn levels(value: &Value) -> Result<Value> {
    let fields = value.as_object().ok_or("Expected enchantments")?;
    let mut levels = Map::new();
    for (name, level) in fields {
        levels.insert(namespaced(name), whole(level)?.into());
    }
    Ok(levels.into())
}

/// How the server stores a component that a command names.
fn stored(key: &str, value: &Value) -> Result<(&'static str, Option<Value>)> {
    let number = |kind| Ok((kind, Some(whole(value)?.into())));
    let name = |kind| Ok((kind, Some(string(value)?.into())));
    match key.strip_prefix("minecraft:").unwrap_or(key) {
        "max_stack_size" => number("max_stack_size"),
        "max_damage" => number("max_damage"),
        "damage" => number("damage"),
        "repair_cost" => number("repair_cost"),
        "ominous_bottle_amplifier" => number("ominous_bottle_amplifier"),
        "unbreakable" => Ok(("unbreakable", None)),
        "item_model" => Ok(("item_model", Some(namespaced(string(value)?).into()))),
        "painting/variant" => name("painting_variant"),
        "rarity" => Ok(("rarity", Some(index(&RARITIES, value)?.into()))),
        "enchantment_glint_override" => Ok(("enchantment_glint", Some(flag(value, false).into()))),
        "custom_name" => Ok(match text(value) {
            Some(text) => ("custom_name", Some(text.into())),
            None => ("rich_name", Some(value.to_string().into())),
        }),
        "item_name" => Ok(match text(value) {
            Some(text) => ("item_name", Some(text.into())),
            None => ("rich_item_name", Some(value.to_string().into())),
        }),
        "lore" => {
            let lines = value.as_array().ok_or("Expected a list")?;
            let plain: Option<Vec<_>> = lines.iter().map(text).collect();
            Ok(match plain {
                Some(lines) => ("lore", Some(lines.into())),
                None => {
                    let lines: Vec<_> = lines.iter().map(Value::to_string).collect();
                    ("rich_lore", Some(lines.into()))
                }
            })
        }
        "enchantments" => Ok(("enchantments", Some(levels(value)?))),
        "stored_enchantments" => Ok(("stored_enchantments", Some(levels(value)?))),
        "dyed_color" => Ok(("dyed_color", Some(color(value)?.into()))),
        "base_color" => Ok(("base_color", Some(index(&COLORS, value)?.into()))),
        "potion_contents" => {
            let empty = json!({});
            let (potion, rest) = match value {
                Value::String(_) => (value, &empty),
                rest => (&rest["potion"], rest),
            };
            let potion = match potion {
                Value::Null => None,
                potion => Some(index(&POTION_NAMES, potion)?),
            };
            let tint = match &rest["custom_color"] {
                Value::Null => None,
                value => Some(color(value)?),
            };
            Ok((
                "potion_contents",
                Some(json!({
                    "potion": potion,
                    "color": tint,
                    "effects": effects(&rest["custom_effects"])?,
                    "custom_name": rest["custom_name"].as_str(),
                })),
            ))
        }
        "firework_explosion" => Ok(("firework_explosion", Some(explosion(value)?))),
        "fireworks" => {
            let explosions = value["explosions"].as_array();
            let explosions: Vec<_> = explosions
                .into_iter()
                .flatten()
                .map(explosion)
                .collect::<Result<_>>()?;
            let flight = match &value["flight_duration"] {
                Value::Null => 1,
                flight => whole(flight)?,
            };
            let fireworks = json!({"flight_duration": flight, "explosions": explosions});
            Ok(("fireworks", Some(fireworks)))
        }
        "trim" => {
            let part = |field: &str| -> Result<String> { Ok(namespaced(string(&value[field])?)) };
            let trim = json!({"material": part("material")?, "pattern": part("pattern")?});
            Ok(("trim", Some(trim)))
        }
        "banner_patterns" => {
            let mut layers = Vec::new();
            for layer in value.as_array().ok_or("Expected a list")? {
                layers.push(json!({
                    "pattern": namespaced(string(&layer["pattern"])?),
                    "color": index(&COLORS, &layer["color"])?,
                }));
            }
            Ok(("banner_patterns", Some(layers.into())))
        }
        "attribute_modifiers" => {
            let mut modifiers = Vec::new();
            for modifier in value.as_array().ok_or("Expected a list")? {
                let mut modifier = modifier.clone();
                for field in ["type", "id"] {
                    modifier[field] = namespaced(string(&modifier[field])?).into();
                }
                modifiers.push(modifier);
            }
            Ok(("attribute_modifiers", Some(modifiers.into())))
        }
        "tooltip_display" => {
            let hidden = value["hidden_components"].as_array();
            let hidden: Vec<_> = hidden
                .into_iter()
                .flatten()
                .map(|name| Ok(namespaced(string(name)?)))
                .collect::<Result<_>>()?;
            let display = json!({
                "hide_tooltip": flag(&value["hide_tooltip"], false),
                "hidden_components": hidden,
            });
            Ok(("tooltip_display", Some(display)))
        }
        "suspicious_stew_effects" => {
            let mut effects = Vec::new();
            for effect in value.as_array().ok_or("Expected a list")? {
                let duration = match &effect["duration"] {
                    Value::Null => 160,
                    duration => whole(duration)?,
                };
                effects.push(json!({"id": index(&EFFECTS, &effect["id"])?, "duration": duration}));
            }
            Ok(("suspicious_stew_effects", Some(effects.into())))
        }
        "block_state" => {
            let mut fields = Map::new();
            for (name, value) in value.as_object().ok_or("Expected a compound")? {
                let value = value
                    .as_str()
                    .map_or_else(|| value.to_string(), str::to_owned);
                fields.insert(name.clone(), value.into());
            }
            Ok(("block_state", Some(fields.into())))
        }
        "custom_model_data" => {
            let list = |field: &str| value[field].as_array().cloned().unwrap_or_default();
            // Numbers are stored by their bits, so that equal items stay equal.
            let mut floats = Vec::new();
            for number in list("floats") {
                let number = number.as_f64().ok_or("Expected a number")? as f32;
                floats.push(serde_json::to_value(zerqon_inventory::Bits::new(number))?);
            }
            let flags: Vec<_> = list("flags").iter().map(|on| flag(on, false)).collect();
            let data = json!({
                "floats": floats,
                "flags": flags,
                "strings": list("strings"),
                "colors": numbers(&value["colors"], color)?,
            });
            Ok(("custom_model_data", Some(data)))
        }
        "profile" => Ok(("profile", Some(profile(value)?))),
        "written_book_content" => {
            let raw = |value: &Value| match value {
                Value::Object(fields) if fields.contains_key("raw") => fields["raw"].clone(),
                value => value.clone(),
            };
            let title = raw(&value["title"]);
            let pages = value["pages"].as_array();
            let pages: Vec<_> = pages
                .into_iter()
                .flatten()
                .map(|page| raw(page).to_string())
                .collect();
            let generation = match &value["generation"] {
                Value::Null => 0,
                generation => whole(generation)?,
            };
            let book = json!({
                "title": string(&title)?,
                "author": string(&value["author"])?,
                "generation": generation,
                "pages": pages,
            });
            Ok(("written_book", Some(book)))
        }
        "writable_book_content" => {
            let pages = value["pages"].as_array();
            let pages: Vec<_> = pages
                .into_iter()
                .flatten()
                .map(|page| match page {
                    Value::Object(fields) if fields.contains_key("raw") => string(&fields["raw"]),
                    page => string(page),
                })
                .collect::<Result<_>>()?;
            Ok(("writable_book", Some(json!({"pages": pages}))))
        }
        _ => Err("this server does not support it on items yet".into()),
    }
}

fn profile(value: &Value) -> Result<Value> {
    if let Value::String(name) = value {
        return Ok(json!({"name": name}));
    }
    let mut out = Map::new();
    if let Some(name) = value["name"].as_str() {
        out.insert("name".into(), name.into());
    }
    match &value["id"] {
        Value::Null => {}
        Value::String(id) => {
            out.insert("id".into(), id.as_str().into());
        }
        // Four whole numbers, from the highest to the lowest part.
        id => {
            let parts = numbers(id, whole)?;
            if parts.len() != 4 {
                return Err("Expected 4 numbers for an identifier".into());
            }
            let id = parts
                .iter()
                .fold(0_u128, |id, part| id << 32 | u128::from(*part as u32));
            out.insert("id".into(), uuid::Uuid::from_u128(id).to_string().into());
        }
    }
    let mut properties = Vec::new();
    for property in value["properties"].as_array().into_iter().flatten() {
        let mut one = Map::new();
        for field in ["name", "value", "signature"] {
            if let Some(text) = property[field].as_str() {
                one.insert(field.into(), text.into());
            }
        }
        properties.push(Value::Object(one));
    }
    out.insert("properties".into(), properties.into());
    Ok(out.into())
}
