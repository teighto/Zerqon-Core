use super::*;
use crate::variants::{MAX_COLORS, MAX_EFFECTS, MAX_EXPLOSIONS, MAX_HIDDEN, MAX_LAYERS};

fn byte(data: &mut &[u8]) -> Result<u8, ItemError> {
    u8::try_from(unsigned(data)?).map_err(|_| ItemError::Invalid("expected unsigned byte value"))
}

fn read_colors(data: &mut &[u8]) -> Result<Vec<i32>, ItemError> {
    let count = length(data, MAX_COLORS, "firework colors")?;
    (0..count)
        .map(|_| Ok(i32::from_be_bytes(array(data)?)))
        .collect()
}

pub(super) fn explosion(data: &mut &[u8]) -> Result<FireworkExplosion, ItemError> {
    Ok(FireworkExplosion {
        shape: byte(data)?,
        colors: read_colors(data)?,
        fade_colors: read_colors(data)?,
        has_trail: boolean(data)?,
        has_twinkle: boolean(data)?,
    })
}

pub(super) fn write_explosion(value: &FireworkExplosion, out: &mut Vec<u8>) {
    put_varint(i32::from(value.shape), out);
    for colors in [&value.colors, &value.fade_colors] {
        put_varint(colors.len() as i32, out);
        for color in colors {
            out.extend_from_slice(&color.to_be_bytes());
        }
    }
    out.extend_from_slice(&[u8::from(value.has_trail), u8::from(value.has_twinkle)]);
}

pub(super) fn fireworks(data: &mut &[u8]) -> Result<Fireworks, ItemError> {
    let flight_duration = byte(data)?;
    let count = length(data, MAX_EXPLOSIONS, "firework explosions")?;
    let explosions = (0..count)
        .map(|_| explosion(data))
        .collect::<Result<_, _>>()?;
    Ok(Fireworks {
        flight_duration,
        explosions,
    })
}

pub(super) fn stew(data: &mut &[u8]) -> Result<Vec<StewEffect>, ItemError> {
    let count = length(data, MAX_EFFECTS, "stew effect count")?;
    (0..count)
        .map(|_| {
            Ok(StewEffect {
                id: byte(data)?,
                duration: get_varint(data)?,
            })
        })
        .collect()
}

// Holder codecs use zero for an inline definition. Only references to the
// registries supplied by this server are allowed in creative packets.
pub(super) fn decoration(data: &mut &[u8], names: &[String]) -> Result<String, ItemError> {
    unsigned(data)?
        .checked_sub(1)
        .and_then(|id| names.get(id as usize))
        .cloned()
        .ok_or(ItemError::Invalid("unknown or inline decoration"))
}

pub(super) fn write_decoration(
    key: &str,
    names: &[String],
    out: &mut Vec<u8>,
) -> Result<(), ItemError> {
    let id = names
        .iter()
        .position(|name| name == key)
        .ok_or(ItemError::Invalid("unknown decoration"))?;
    put_varint(1 + id as i32, out);
    Ok(())
}

pub(super) fn banner(
    data: &mut &[u8],
    catalog: &ItemCatalog,
) -> Result<Vec<BannerLayer>, ItemError> {
    let count = length(data, MAX_LAYERS, "banner layers")?;
    (0..count)
        .map(|_| {
            Ok(BannerLayer {
                pattern: decoration(data, &catalog.decorations.banners)?,
                color: byte(data)?,
            })
        })
        .collect()
}

pub(super) fn tooltip(
    data: &mut &[u8],
    catalog: &ItemCatalog,
) -> Result<TooltipDisplay, ItemError> {
    let hide_tooltip = boolean(data)?;
    let count = length(
        data,
        MAX_HIDDEN.min(catalog.component_count()),
        "hidden components",
    )?;
    let hidden_components = (0..count)
        .map(|_| Ok(catalog.component(ComponentId(unsigned(data)?))?.key.clone()))
        .collect::<Result<_, ItemError>>()?;
    Ok(TooltipDisplay {
        hide_tooltip,
        hidden_components,
    })
}

pub(super) fn translated_name(data: &mut &[u8], limit: usize) -> Result<String, ItemError> {
    // Exactly one named NBT string. No extra styles, events or nested text.
    let header = b"\x0a\x08\x00\x09translate";
    if take(data, header.len())? != header {
        return Err(ItemError::UnsupportedComponent("rich item name".into()));
    }
    let value = read_utf(data, limit.min(256))?;
    if take(data, 1)? != [0] {
        return Err(ItemError::Invalid("unexpected translated name field"));
    }
    Ok(value)
}
