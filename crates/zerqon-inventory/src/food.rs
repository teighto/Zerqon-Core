use crate::{ItemError, ItemId};
use serde::Deserialize;
use serde_json::{Map, Value};

#[derive(Clone, Debug)]
pub struct Food {
    pub nutrition: u8,
    pub saturation: f32,
    pub always_edible: bool,
    pub ticks: u32,
    pub remainder: Option<ItemId>,
}

#[derive(Deserialize)]
struct Nutrients {
    nutrition: u8,
    saturation: f32,
    #[serde(default)]
    can_always_eat: bool,
}

pub(crate) fn from_components(
    components: &Map<String, Value>,
) -> Result<Option<(Food, Option<String>)>, ItemError> {
    let (Some(food), Some(consumable)) = (
        components.get("minecraft:food"),
        components.get("minecraft:consumable"),
    ) else {
        return Ok(None);
    };
    if consumable.get("on_consume_effects").is_some()
        || components.contains_key("minecraft:suspicious_stew_effects")
    {
        return Ok(None);
    }
    let food: Nutrients = serde_json::from_value(food.clone())?;
    let seconds = match consumable.get("consume_seconds") {
        None => 1.6,
        Some(value) => value
            .as_f64()
            .ok_or(ItemError::Invalid("invalid eating duration"))?,
    };
    if !seconds.is_finite()
        || !(0.05..=60.0).contains(&seconds)
        || !food.saturation.is_finite()
        || !(0.0..=100.0).contains(&food.saturation)
    {
        return Err(ItemError::Invalid("invalid food properties"));
    }
    let remainder = components
        .get("minecraft:use_remainder")
        .map(|value| {
            value
                .get("id")
                .and_then(Value::as_str)
                .map(str::to_owned)
                .ok_or(ItemError::Invalid("invalid food remainder"))
        })
        .transpose()?;
    Ok(Some((
        Food {
            nutrition: food.nutrition,
            saturation: food.saturation,
            always_edible: food.can_always_eat,
            ticks: (seconds * 20.0).round() as u32,
            remainder: None,
        },
        remainder,
    )))
}
