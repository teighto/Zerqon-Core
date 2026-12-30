//! /attribute.
use super::{execute::outcome, gameplay::title, select::namespaced, *};
use crate::attributes::{Sheet, player_has};
use zerqon_inventory::{ATTRIBUTES, Modifier, Operation, attribute_id};

/// Some attributes are called differently in the game than their ids say.
fn label(attribute: u8) -> String {
    let id = ATTRIBUTES[usize::from(attribute)].0;
    match id.trim_start_matches("minecraft:") {
        "movement_speed" => "Speed".into(),
        "spawn_reinforcements" => "Zombie Reinforcements".into(),
        "follow_range" => "Mob Follow Range".into(),
        "tempt_range" => "Mob Tempt Range".into(),
        "below_name_distance" => "Name Tag Score Distance".into(),
        _ => title(id),
    }
}

/// Writes a number as Java does.
fn java(value: f64) -> String {
    let size = value.abs();
    if size == 0.0 || (1e-3..1e7).contains(&size) {
        return format!("{value:?}");
    }
    let text = format!("{value:e}");
    match text.split_once('e') {
        Some((digits, power)) if !digits.contains('.') => format!("{digits}.0E{power}"),
        _ => text.replace('e', "E"),
    }
}

fn scaled(value: f64, scale: Option<&String>) -> Result<()> {
    let scale = scale.map_or(Ok(1.0), |scale| number(scale))?;
    outcome((value * scale) as i32);
    Ok(())
}

fn number(text: &str) -> Result<f64> {
    let value: f64 = text
        .parse()
        .map_err(|_| format!("Invalid double '{text}'"))?;
    if !value.is_finite() {
        return Err(format!("Invalid double '{text}'").into());
    }
    Ok(value)
}

impl State {
    pub(super) async fn attribute_command(
        &self,
        source: CommandSource<'_>,
        command: &Builtin,
        args: &[String],
    ) -> Result<Vec<String>> {
        let [target, attribute, action @ ..] = args else {
            return usage(command);
        };
        let attribute = namespaced(attribute);
        let attribute = attribute_id(&attribute)
            .ok_or_else(|| format!("Can't find element '{attribute}' of type 'attribute'"))?;
        let subject = self.select_entity(source, target).await?;
        let (name, title) = (&subject.name, label(attribute));
        if !subject.is_player() {
            return Err("Attributes of mobs can't be read or changed on this server yet".into());
        }
        if !player_has(attribute) {
            return Err(format!("Entity {name} has no attribute {title}").into());
        }
        let key = (subject.uuid, subject.id);
        let sheet = self.players.sheet(subject.uuid)?;
        let own = |id: &str| {
            let found = sheet.modifiers(attribute).iter().find(|own| own.id == id);
            found.cloned()
        };
        let words: Vec<_> = action.iter().map(String::as_str).collect();
        let text = match words[..] {
            ["get"] | ["get", _] => {
                let value = sheet.value(attribute);
                scaled(value, action.get(1))?;
                let value = java(value);
                format!("The value of attribute {title} for entity {name} is {value}")
            }
            ["base", "get"] | ["base", "get", _] => {
                let value = sheet.base(attribute);
                scaled(value, action.get(2))?;
                let value = java(value);
                format!("The base value of attribute {title} for entity {name} is {value}")
            }
            ["base", "set", value] => {
                let value = number(value)?;
                self.edit_attributes(key, move |own| own.set_base(attribute, Some(value)))
                    .await?;
                let value = java(value);
                format!("The base value for attribute {title} for entity {name} set to {value}")
            }
            ["base", "reset"] => {
                self.edit_attributes(key, move |own| own.set_base(attribute, None))
                    .await?;
                let value = java(Sheet::default().base(attribute));
                format!(
                    "The base value for attribute {title} for entity {name} reset to default {value}"
                )
            }
            ["modifier", "add", id, value, operation] => {
                let id = namespaced(id);
                let operation = match operation {
                    "add_value" => Operation::AddValue,
                    "add_multiplied_base" => Operation::AddMultipliedBase,
                    "add_multiplied_total" => Operation::AddMultipliedTotal,
                    _ => return usage(command),
                };
                let modifier = Modifier::new(&id, number(value)?, operation);
                if !modifier.valid() {
                    return Err(format!("Invalid ID '{id}'").into());
                }
                let added = own(&id).is_none()
                    && self
                        .edit_attributes(key, move |own| own.add(attribute, modifier, false))
                        .await?;
                if !added {
                    return Err(format!(
                        "Modifier {id} is already present on attribute {title} for entity {name}"
                    )
                    .into());
                }
                format!("Added modifier {id} to attribute {title} for entity {name}")
            }
            ["modifier", "remove", id] => {
                let id = namespaced(id);
                let wanted = id.clone();
                let removed = self
                    .edit_attributes(key, move |own| own.remove(attribute, &wanted))
                    .await?;
                if !removed {
                    return Err(format!(
                        "Attribute {title} for entity {name} has no modifier {id}"
                    )
                    .into());
                }
                format!("Removed modifier {id} from attribute {title} for entity {name}")
            }
            ["modifier", "value", "get", id] | ["modifier", "value", "get", id, _] => {
                let id = namespaced(id);
                let modifier = own(&id).ok_or_else(|| {
                    format!("Attribute {title} for entity {name} has no modifier {id}")
                })?;
                scaled(modifier.amount, action.get(4))?;
                let value = java(modifier.amount);
                format!(
                    "The value of modifier {id} on attribute {title} for entity {name} is {value}"
                )
            }
            _ => return usage(command),
        };
        Ok(vec![text])
    }

    pub(in crate::runtime) async fn edit_attributes<R: Send + 'static>(
        &self,
        (uuid, id): (uuid::Uuid, i32),
        edit: impl FnOnce(&mut crate::attributes::Changes) -> R + Send + 'static,
    ) -> Result<R> {
        let inventories = self.inventories.as_ref();
        let inventories = inventories.ok_or("Inventory service unavailable")?;
        Ok(inventories.change_attributes(uuid, id, edit).await?)
    }
}

#[cfg(test)]
mod tests {
    use super::java;

    #[test]
    fn numbers_look_as_in_java() {
        for (value, text) in [
            (20.0, "20.0"),
            (f64::from(0.1_f32), "0.10000000149011612"),
            (6e7, "6.0E7"),
            (-1.25e-5, "-1.25E-5"),
            (0.0, "0.0"),
        ] {
            assert_eq!(java(value), text);
        }
    }
}
