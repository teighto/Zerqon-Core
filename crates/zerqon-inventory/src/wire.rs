use crate::*;
use std::collections::{BTreeMap, BTreeSet};
use zerqon_protocol::codec::{get_string, get_varint, put_string, put_varint, take};
mod variants;

pub fn decode_creative_slot(
    mut data: &[u8],
    catalog: &ItemCatalog,
    limits: DecodeLimits,
) -> Result<CreativeSlotRequest, ItemError> {
    validate_limits(data, limits)?;
    let slot = i16::from_be_bytes(array(&mut data)?);
    let stack = read_stack(&mut data, catalog, limits, true)?;
    finished(data)?;
    Ok(CreativeSlotRequest { slot, stack })
}

pub fn decode_client_stack(
    mut data: &[u8],
    catalog: &ItemCatalog,
    limits: DecodeLimits,
) -> Result<Slot, ItemError> {
    validate_limits(data, limits)?;
    let stack = read_stack(&mut data, catalog, limits, true)?;
    finished(data)?;
    Ok(stack)
}

pub fn decode_server_stack(
    mut data: &[u8],
    catalog: &ItemCatalog,
    limits: DecodeLimits,
) -> Result<Slot, ItemError> {
    validate_limits(data, limits)?;
    let stack = read_stack(&mut data, catalog, limits, false)?;
    finished(data)?;
    Ok(stack)
}

pub fn decode_click(
    mut data: &[u8],
    catalog: &ItemCatalog,
    limits: DecodeLimits,
) -> Result<ClickRequest, ItemError> {
    validate_limits(data, limits)?;
    let container_id = get_varint(&mut data)?;
    let state_id = get_varint(&mut data)?;
    let slot = i16::from_be_bytes(array(&mut data)?);
    let button = take(&mut data, 1)?[0] as i8;
    let mode = match get_varint(&mut data)? {
        0 => ClickMode::Pickup,
        1 => ClickMode::QuickMove,
        2 => ClickMode::Swap,
        3 => ClickMode::Clone,
        4 => ClickMode::Throw,
        5 => ClickMode::QuickCraft,
        6 => ClickMode::PickupAll,
        _ => return Err(ItemError::Invalid("unknown click mode")),
    };
    let count = length(&mut data, 128, "changed slot count")?;
    let mut changed_slots = Vec::with_capacity(count);
    let mut seen = BTreeSet::new();
    for _ in 0..count {
        let index = i16::from_be_bytes(array(&mut data)?);
        if !seen.insert(index) {
            return Err(ItemError::Invalid("duplicate changed slot"));
        }
        changed_slots.push((index, read_hashed(&mut data, catalog, limits)?));
    }
    let carried = read_hashed(&mut data, catalog, limits)?;
    finished(data)?;
    Ok(ClickRequest {
        container_id,
        state_id,
        slot,
        button,
        mode,
        changed_slots,
        carried,
    })
}

pub fn decode_carried_slot(mut data: &[u8]) -> Result<u8, ItemError> {
    let slot = i16::from_be_bytes(array(&mut data)?);
    finished(data)?;
    if !(0..=8).contains(&slot) {
        return Err(ItemError::Invalid("hotbar slot must be 0..8"));
    }
    Ok(slot as u8)
}

pub fn decode_player_action(mut data: &[u8]) -> Result<PlayerActionRequest, ItemError> {
    let action = match get_varint(&mut data)? {
        0 => PlayerAction::StartDestroyBlock,
        1 => PlayerAction::ChangeDestroyDirection,
        2 => PlayerAction::AbortDestroyBlock,
        3 => PlayerAction::StopDestroyBlock,
        4 => PlayerAction::DropAllItems,
        5 => PlayerAction::DropItem,
        6 => PlayerAction::ReleaseUseItem,
        7 => PlayerAction::SwapItemWithOffhand,
        8 => PlayerAction::Stab,
        _ => return Err(ItemError::Invalid("unknown player action")),
    };
    let block = block_position(&mut data)?;
    let face = block_face(i32::from(take(&mut data, 1)?[0]))?;
    let sequence = unsigned(&mut data)?;
    finished(data)?;
    Ok(PlayerActionRequest {
        action,
        block,
        face,
        sequence,
    })
}

pub fn decode_use_on(mut data: &[u8]) -> Result<UseOnRequest, ItemError> {
    let hand = match get_varint(&mut data)? {
        0 => Hand::Main,
        1 => Hand::Off,
        _ => return Err(ItemError::Invalid("invalid hand")),
    };
    let block = block_position(&mut data)?;
    let face = block_face(get_varint(&mut data)?)?;
    let mut hit = [0.0; 3];
    for axis in &mut hit {
        *axis = f32::from_be_bytes(array(&mut data)?);
        if !axis.is_finite() || (f64::from(*axis) - 0.5).abs() >= 1.000_000_1 {
            return Err(ItemError::Invalid("invalid block hit coordinate"));
        }
    }
    let inside = boolean(&mut data)?;
    let world_border_hit = boolean(&mut data)?;
    let sequence = unsigned(&mut data)?;
    finished(data)?;
    Ok(UseOnRequest {
        hand,
        block,
        face,
        hit,
        inside,
        world_border_hit,
        sequence,
    })
}

fn block_position(data: &mut &[u8]) -> Result<BlockPosition, ItemError> {
    let packed = i64::from_be_bytes(array(data)?);
    Ok(BlockPosition {
        x: (packed >> 38) as i32,
        y: (packed << 52 >> 52) as i32,
        z: (packed << 26 >> 38) as i32,
    })
}

fn block_face(value: i32) -> Result<Face, ItemError> {
    match value {
        0 => Ok(Face::Down),
        1 => Ok(Face::Up),
        2 => Ok(Face::North),
        3 => Ok(Face::South),
        4 => Ok(Face::West),
        5 => Ok(Face::East),
        _ => Err(ItemError::Invalid("invalid block face")),
    }
}

pub fn encode_server_stack(
    stack: &Slot,
    catalog: &ItemCatalog,
    output: &mut Vec<u8>,
) -> Result<(), ItemError> {
    write_stack(stack, catalog, output, false)
}
/// A stack that only shows something: the item stands before the count.
pub fn encode_template(
    stack: &ItemStack,
    catalog: &ItemCatalog,
    out: &mut Vec<u8>,
) -> Result<(), ItemError> {
    let mut wire = Vec::new();
    encode_server_stack(&Some(stack.clone()), catalog, &mut wire)?;
    // The count is one byte.
    let item = wire[1..].iter().take_while(|byte| **byte >= 0x80).count() + 1;
    out.extend_from_slice(&wire[1..=item]);
    out.push(wire[0]);
    out.extend_from_slice(&wire[item + 1..]);
    Ok(())
}

pub fn encode_client_stack(
    stack: &Slot,
    catalog: &ItemCatalog,
    output: &mut Vec<u8>,
) -> Result<(), ItemError> {
    write_stack(stack, catalog, output, true)
}

pub fn encode_creative_slot_body(
    request: &CreativeSlotRequest,
    catalog: &ItemCatalog,
) -> Result<Vec<u8>, ItemError> {
    let mut out = request.slot.to_be_bytes().to_vec();
    encode_client_stack(&request.stack, catalog, &mut out)?;
    Ok(out)
}

pub fn encode_content_body(
    container: i32,
    state: u16,
    items: &[Slot],
    cursor: &Slot,
    catalog: &ItemCatalog,
) -> Result<Vec<u8>, ItemError> {
    if items.len() > 128 || state > 32767 {
        return Err(ItemError::Limit("container content"));
    }
    let mut out = Vec::new();
    put_varint(container, &mut out);
    put_varint(i32::from(state), &mut out);
    put_varint(items.len() as i32, &mut out);
    for item in items {
        encode_server_stack(item, catalog, &mut out)?;
    }
    encode_server_stack(cursor, catalog, &mut out)?;
    if out.len() > 2_097_151 {
        return Err(ItemError::Limit("container packet bytes"));
    }
    Ok(out)
}

pub fn encode_slot_body(
    container: i32,
    state: u16,
    slot: i16,
    item: &Slot,
    catalog: &ItemCatalog,
) -> Result<Vec<u8>, ItemError> {
    if state > 32767 {
        return Err(ItemError::Invalid("state ID"));
    }
    let mut out = Vec::new();
    put_varint(container, &mut out);
    put_varint(i32::from(state), &mut out);
    out.extend_from_slice(&slot.to_be_bytes());
    encode_server_stack(item, catalog, &mut out)?;
    Ok(out)
}

pub fn encode_cursor_body(item: &Slot, catalog: &ItemCatalog) -> Result<Vec<u8>, ItemError> {
    let mut out = Vec::new();
    encode_server_stack(item, catalog, &mut out)?;
    Ok(out)
}
pub fn encode_held_slot_body(slot: u8) -> Result<Vec<u8>, ItemError> {
    if slot > 8 {
        return Err(ItemError::Invalid("hotbar slot"));
    }
    Ok(vec![slot])
}
pub fn encode_player_inventory_body(
    slot: u8,
    item: &Slot,
    catalog: &ItemCatalog,
) -> Result<Vec<u8>, ItemError> {
    if slot > 42 {
        return Err(ItemError::Invalid("inventory index"));
    }
    let mut out = Vec::new();
    put_varint(i32::from(slot), &mut out);
    encode_server_stack(item, catalog, &mut out)?;
    Ok(out)
}

fn validate_limits(data: &[u8], limits: DecodeLimits) -> Result<(), ItemError> {
    if !(1..=2_097_151).contains(&limits.max_packet_bytes)
        || limits.max_components > 256
        || !(1..=65_536).contains(&limits.max_component_bytes)
        || limits.max_text_bytes > 4096
    {
        return Err(ItemError::Invalid("decoder limits"));
    }
    if data.len() > limits.max_packet_bytes {
        return Err(ItemError::Limit("packet bytes"));
    }
    Ok(())
}
fn finished(data: &[u8]) -> Result<(), ItemError> {
    if data.is_empty() {
        Ok(())
    } else {
        Err(ItemError::Invalid("trailing packet or component bytes"))
    }
}
fn array<const N: usize>(data: &mut &[u8]) -> Result<[u8; N], ItemError> {
    let mut value = [0; N];
    value.copy_from_slice(take(data, N)?);
    Ok(value)
}
fn unsigned(data: &mut &[u8]) -> Result<u32, ItemError> {
    u32::try_from(get_varint(data)?).map_err(|_| ItemError::Invalid("negative VarInt"))
}
fn length(data: &mut &[u8], maximum: usize, name: &'static str) -> Result<usize, ItemError> {
    let length = unsigned(data)? as usize;
    if length > maximum {
        Err(ItemError::Limit(name))
    } else {
        Ok(length)
    }
}
fn boolean(data: &mut &[u8]) -> Result<bool, ItemError> {
    match take(data, 1)?[0] {
        0 => Ok(false),
        1 => Ok(true),
        _ => Err(ItemError::Invalid("noncanonical boolean")),
    }
}

fn read_stack(
    data: &mut &[u8],
    catalog: &ItemCatalog,
    limits: DecodeLimits,
    delimited: bool,
) -> Result<Slot, ItemError> {
    let count = unsigned(data)?;
    if count == 0 {
        return Ok(None);
    }
    if count > 99 {
        return Err(ItemError::Invalid("stack count must be 1..99"));
    }
    let item = ItemId(unsigned(data)?);
    catalog.item(item)?;
    let max_components = catalog.component_count().min(limits.max_components);
    let additions = length(data, max_components, "component count")?;
    let removals = length(
        data,
        max_components.saturating_sub(additions),
        "component count",
    )?;
    let mut added = BTreeMap::new();
    let mut removed = BTreeSet::new();
    for _ in 0..additions {
        let id = ComponentId(unsigned(data)?);
        let definition = catalog.component(id)?;
        if added.contains_key(&id) {
            return Err(ItemError::Invalid("duplicate added component"));
        }
        if !crate::catalog::supported_component(&definition.key) {
            return Err(ItemError::UnsupportedComponent(definition.key.clone()));
        }
        let value = if delimited {
            let size = length(data, limits.max_component_bytes, "component bytes")?;
            let mut payload = take(data, size)?;
            let value = read_component(catalog, &definition.key, &mut payload, limits, 0)?;
            finished(payload)?;
            value
        } else {
            let length = data.len().min(limits.max_component_bytes);
            let limited = length < data.len();
            let mut payload = &data[..length];
            let value = read_component(catalog, &definition.key, &mut payload, limits, 0).map_err(
                |error| {
                    if limited
                        && matches!(
                            &error,
                            ItemError::Wire(zerqon_protocol::codec::Error::Invalid(
                                "truncated packet"
                            ))
                        )
                    {
                        ItemError::Limit("component bytes")
                    } else {
                        error
                    }
                },
            )?;
            *data = &data[length - payload.len()..];
            value
        };
        added.insert(id, value);
    }
    for _ in 0..removals {
        let id = ComponentId(unsigned(data)?);
        catalog.component(id)?;
        if added.contains_key(&id) || !removed.insert(id) {
            return Err(ItemError::Invalid(
                "duplicate or conflicting removed component",
            ));
        }
    }
    let patch = ValidatedPatch::new(added, removed, catalog)?;
    let stack = ItemStack::new(item, count as u8, patch)?;
    catalog.validate_stack(&stack)?;
    Ok(Some(stack))
}

/// An item inside another one: its number, its count and what differs from a
/// plain item of its kind.
fn read_template(
    catalog: &ItemCatalog,
    data: &mut &[u8],
    limits: DecodeLimits,
    depth: usize,
) -> Result<crate::PackedItem, ItemError> {
    if crate::packed::too_deep(depth) {
        return Err(ItemError::Limit("items inside each other"));
    }
    let item = catalog.item(ItemId(unsigned(data)?))?.key.clone();
    let count = u8::try_from(unsigned(data)?).map_err(|_| ItemError::Invalid("packed count"))?;
    let most = catalog.component_count().min(limits.max_components);
    let additions = length(data, most, "component count")?;
    let removals = length(data, most - additions, "component count")?;
    let mut packed = crate::PackedItem {
        item,
        count,
        added: BTreeMap::new(),
        removed: BTreeSet::new(),
    };
    for _ in 0..additions {
        let key = &catalog.component(ComponentId(unsigned(data)?))?.key;
        if !crate::catalog::supported_component(key) {
            return Err(ItemError::UnsupportedComponent(key.clone()));
        }
        let value = read_component(catalog, key, data, limits, depth)?;
        if packed.added.insert(key.clone(), value).is_some() {
            return Err(ItemError::Invalid("duplicate added component"));
        }
    }
    for _ in 0..removals {
        let key = catalog.component(ComponentId(unsigned(data)?))?.key.clone();
        if packed.added.contains_key(&key) || !packed.removed.insert(key) {
            return Err(ItemError::Invalid(
                "duplicate or conflicting removed component",
            ));
        }
    }
    Ok(packed)
}

fn write_template(
    catalog: &ItemCatalog,
    packed: &crate::PackedItem,
    out: &mut Vec<u8>,
) -> Result<(), ItemError> {
    let component = |key: &str| {
        catalog
            .component_id(key)
            .ok_or(ItemError::Invalid("unknown component of a packed item"))
    };
    let item = catalog
        .item_id(&packed.item)
        .ok_or(ItemError::Invalid("unknown packed item"))?;
    put_varint(item.0 as i32, out);
    put_varint(i32::from(packed.count), out);
    put_varint(packed.added.len() as i32, out);
    put_varint(packed.removed.len() as i32, out);
    for (key, value) in &packed.added {
        put_varint(component(key)?.0 as i32, out);
        write_component(catalog, value, out)?;
    }
    for key in &packed.removed {
        put_varint(component(key)?.0 as i32, out);
    }
    Ok(())
}

fn read_component(
    catalog: &ItemCatalog,
    key: &str,
    data: &mut &[u8],
    limits: DecodeLimits,
    depth: usize,
) -> Result<ComponentValue, ItemError> {
    Ok(match key {
        "minecraft:max_stack_size" => ComponentValue::MaxStackSize(
            u8::try_from(unsigned(data)?).map_err(|_| ItemError::Invalid("max stack size"))?,
        ),
        "minecraft:max_damage" => ComponentValue::MaxDamage(unsigned(data)?),
        "minecraft:damage" => ComponentValue::Damage(unsigned(data)?),
        "minecraft:repair_cost" => ComponentValue::RepairCost(unsigned(data)?),
        "minecraft:unbreakable" => ComponentValue::Unbreakable,
        "minecraft:custom_name" if data.first() != Some(&8) => {
            ComponentValue::RichName(crate::rich::decode_text(data)?.to_string())
        }
        "minecraft:custom_name" => {
            ComponentValue::CustomName(read_plain_text(data, limits.max_text_bytes)?)
        }
        "minecraft:item_name" if data.first() != Some(&8) => {
            let text = crate::rich::decode_text(data)?;
            // The game names some of its own items by a bare translation.
            match text.as_object() {
                Some(fields) if fields.len() == 1 && fields.contains_key("translate") => {
                    let key = text["translate"].as_str().unwrap_or_default();
                    ComponentValue::TranslatedItemName(key.to_owned())
                }
                _ => ComponentValue::RichItemName(text.to_string()),
            }
        }
        "minecraft:item_name" => {
            ComponentValue::ItemName(read_plain_text(data, limits.max_text_bytes)?)
        }
        "minecraft:lore" => {
            let count = length(data, MAX_LORE_LINES, "lore line count")?;
            let mut lines = Vec::with_capacity(count);
            for _ in 0..count {
                lines.push(if data.first() == Some(&8) {
                    serde_json::Value::String(read_plain_text(data, limits.max_text_bytes)?)
                } else {
                    crate::rich::decode_text(data)?
                });
            }
            let plain: Option<Vec<_>> = lines
                .iter()
                .map(|line| line.as_str().map(str::to_owned))
                .collect();
            match plain {
                Some(lines) => ComponentValue::Lore(lines),
                None => ComponentValue::RichLore(lines.iter().map(ToString::to_string).collect()),
            }
        }
        "minecraft:item_model" => {
            let value = get_string(data, 256)?;
            let value = if value.contains(':') {
                value.to_owned()
            } else {
                format!("minecraft:{value}")
            };
            ComponentValue::ItemModel(value)
        }
        "minecraft:rarity" => ComponentValue::Rarity(
            u8::try_from(unsigned(data)?).map_err(|_| ItemError::Invalid("rarity"))?,
        ),
        "minecraft:enchantment_glint_override" => ComponentValue::EnchantmentGlint(boolean(data)?),
        "minecraft:potion_contents" => ComponentValue::PotionContents(PotionContents::read(data)?),
        "minecraft:charged_projectiles" => {
            // 26.3 ItemStackTemplate writes the registry entry before the count.
            let count = length(data, 3, "crossbow projectiles")?;
            let mut arrows = Vec::with_capacity(count);
            for _ in 0..count {
                let key = catalog.item(ItemId(unsigned(data)?))?.key.as_str();
                if unsigned(data)? != 1 {
                    return Err(ItemError::Invalid("crossbow arrow count"));
                }
                let added = unsigned(data)?;
                if unsigned(data)? != 0 {
                    return Err(ItemError::Invalid("removed arrow component"));
                }
                arrows.push(match (key, added) {
                    ("minecraft:arrow", 0) => ArrowAmmo::Normal,
                    ("minecraft:spectral_arrow", 0) => ArrowAmmo::Spectral,
                    ("minecraft:firework_rocket", 0) => ArrowAmmo::Rocket(Fireworks {
                        flight_duration: 1,
                        explosions: Vec::new(),
                    }),
                    ("minecraft:firework_rocket", 1)
                        if catalog.component(ComponentId(unsigned(data)?))?.key
                            == "minecraft:fireworks" =>
                    {
                        ArrowAmmo::Rocket(variants::fireworks(data)?)
                    }
                    ("minecraft:tipped_arrow", 1)
                        if catalog.component(ComponentId(unsigned(data)?))?.key
                            == "minecraft:potion_contents" =>
                    {
                        ArrowAmmo::Tipped(PotionContents::read(data)?)
                    }
                    _ => return Err(ItemError::Invalid("unsupported crossbow projectile")),
                });
            }
            ComponentValue::ChargedProjectiles(arrows)
        }
        "minecraft:container" => {
            let count = length(data, crate::MAX_PACKED, "container slots")?;
            let mut slots = Vec::new();
            for _ in 0..count {
                slots.push(if boolean(data)? {
                    Some(read_template(catalog, data, limits, depth + 1)?)
                } else {
                    None
                });
            }
            while slots.last().is_some_and(Option::is_none) {
                slots.pop();
            }
            ComponentValue::Container(slots)
        }
        "minecraft:bundle_contents" => {
            let count = length(data, crate::MAX_PACKED, "bundle items")?;
            ComponentValue::Bundle(
                (0..count)
                    .map(|_| read_template(catalog, data, limits, depth + 1))
                    .collect::<Result<_, _>>()?,
            )
        }
        "minecraft:base_color" => ComponentValue::BaseColor(
            u8::try_from(unsigned(data)?)
                .ok()
                .filter(|color| *color < 16)
                .ok_or(ItemError::Invalid("base color"))?,
        ),
        "minecraft:pot_decorations" => {
            let mut sides = crate::PotDecorations::default();
            for side in &mut sides.0 {
                if boolean(data)? {
                    *side = Some(read_template(catalog, data, limits, depth + 1)?);
                }
            }
            ComponentValue::PotDecorations(Box::new(sides))
        }
        "minecraft:fireworks" => ComponentValue::Fireworks(variants::fireworks(data)?),
        "minecraft:firework_explosion" => {
            ComponentValue::FireworkExplosion(variants::explosion(data)?)
        }
        "minecraft:suspicious_stew_effects" => {
            ComponentValue::SuspiciousStewEffects(variants::stew(data)?)
        }
        "minecraft:ominous_bottle_amplifier" => ComponentValue::OminousBottleAmplifier(
            u8::try_from(unsigned(data)?)
                .map_err(|_| ItemError::Invalid("ominous bottle amplifier"))?,
        ),
        "minecraft:painting/variant" => ComponentValue::PaintingVariant(variants::decoration(
            data,
            &catalog.decorations.paintings,
        )?),
        "minecraft:trim" => ComponentValue::Trim(ArmorTrim {
            material: variants::decoration(data, &catalog.decorations.trim_materials)?,
            pattern: variants::decoration(data, &catalog.decorations.trim_patterns)?,
        }),
        "minecraft:banner_patterns" => {
            ComponentValue::BannerPatterns(variants::banner(data, catalog)?)
        }
        "minecraft:attribute_modifiers" => {
            let count = length(data, crate::MAX_MODIFIERS, "attribute modifiers")?;
            ComponentValue::AttributeModifiers(
                (0..count)
                    .map(|_| crate::ItemModifier::read(data))
                    .collect::<Result<_, _>>()?,
            )
        }
        "minecraft:tooltip_display" => {
            ComponentValue::TooltipDisplay(variants::tooltip(data, catalog)?)
        }
        "minecraft:enchantments" | "minecraft:stored_enchantments" => {
            let count = length(data, MAX_ENCHANTMENTS, "enchantment count")?;
            let mut values = BTreeMap::new();
            for _ in 0..count {
                let key = catalog
                    .enchantment_key(unsigned(data)?)
                    .ok_or(ItemError::Invalid("unknown enchantment ID"))?;
                let level = u8::try_from(unsigned(data)?)
                    .map_err(|_| ItemError::Invalid("enchantment level"))?;
                if level == 0 || values.insert(key.to_owned(), level).is_some() {
                    return Err(ItemError::Invalid("invalid or duplicate enchantment"));
                }
            }
            if key == "minecraft:stored_enchantments" {
                ComponentValue::StoredEnchantments(values)
            } else {
                ComponentValue::Enchantments(values)
            }
        }
        "minecraft:custom_data" | "minecraft:bucket_entity_data" => {
            let original = *data;
            read_custom_data(data)?;
            let bytes = original[..original.len() - data.len()].to_vec();
            if key == "minecraft:bucket_entity_data" {
                ComponentValue::BucketEntityData(bytes)
            } else {
                ComponentValue::CustomData(bytes)
            }
        }
        "minecraft:block_state" => {
            let count = length(data, 32, "block properties")?;
            let mut properties = BTreeMap::new();
            for _ in 0..count {
                let name = get_string(data, 64)?.to_owned();
                let value = get_string(data, 64)?.to_owned();
                if properties.insert(name, value).is_some() {
                    return Err(ItemError::Invalid("duplicate block property"));
                }
            }
            ComponentValue::BlockState(properties)
        }
        "minecraft:dyed_color" => {
            ComponentValue::DyedColor(i32::from_be_bytes(array(data)?) & 0xff_ffff)
        }
        "minecraft:custom_model_data" => {
            ComponentValue::CustomModelData(crate::ModelData::read(data)?)
        }
        "minecraft:profile" => ComponentValue::Profile(crate::HeadProfile::read(data)?),
        "minecraft:written_book_content" => {
            ComponentValue::WrittenBook(crate::WrittenBook::read(data)?)
        }
        "minecraft:writable_book_content" => {
            ComponentValue::WritableBook(crate::WritableBook::read(data)?)
        }
        _ => return Err(ItemError::UnsupportedComponent(key.into())),
    })
}

fn read_hashed(
    data: &mut &[u8],
    catalog: &ItemCatalog,
    limits: DecodeLimits,
) -> Result<HashedStack, ItemError> {
    if !boolean(data)? {
        return Ok(HashedStack::Empty);
    }
    let item = ItemId(unsigned(data)?);
    if catalog.item(item)?.key == "minecraft:air" {
        return Err(ItemError::Invalid("nonempty predicted air"));
    }
    let count = unsigned(data)?;
    if !(1..=99).contains(&count) {
        return Err(ItemError::Invalid("predicted stack count"));
    }
    let maximum = catalog.component_count().min(limits.max_components);
    let count_added = length(data, maximum, "hashed components")?;
    let mut added = BTreeMap::new();
    for _ in 0..count_added {
        let id = ComponentId(unsigned(data)?);
        catalog.component(id)?;
        let hash = i32::from_be_bytes(array(data)?);
        if added.insert(id, hash).is_some() {
            return Err(ItemError::Invalid("duplicate component hash"));
        }
    }
    let count_removed = length(
        data,
        maximum.saturating_sub(count_added),
        "hashed components",
    )?;
    let mut removed = BTreeSet::new();
    for _ in 0..count_removed {
        let id = ComponentId(unsigned(data)?);
        catalog.component(id)?;
        if added.contains_key(&id) || !removed.insert(id) {
            return Err(ItemError::Invalid(
                "duplicate or conflicting component hash",
            ));
        }
    }
    Ok(HashedStack::Item {
        item,
        count: count as u8,
        added,
        removed,
    })
}

fn write_stack(
    stack: &Slot,
    catalog: &ItemCatalog,
    output: &mut Vec<u8>,
    delimited: bool,
) -> Result<(), ItemError> {
    let Some(stack) = stack else {
        output.push(0);
        return Ok(());
    };
    catalog.validate_stack(stack)?;
    let mut out = Vec::new();
    put_varint(i32::from(stack.count()), &mut out);
    put_varint(stack.item().0 as i32, &mut out);
    put_varint(stack.patch().added.len() as i32, &mut out);
    put_varint(stack.patch().removed.len() as i32, &mut out);
    for (id, component) in &stack.patch().added {
        put_varint(id.0 as i32, &mut out);
        let mut payload = Vec::new();
        write_component(catalog, component, &mut payload)?;
        if delimited {
            put_varint(payload.len() as i32, &mut out);
        }
        out.extend_from_slice(&payload);
    }
    for id in &stack.patch().removed {
        put_varint(id.0 as i32, &mut out);
    }
    output.extend_from_slice(&out);
    Ok(())
}

fn write_component(
    catalog: &ItemCatalog,
    value: &ComponentValue,
    out: &mut Vec<u8>,
) -> Result<(), ItemError> {
    match value {
        ComponentValue::MaxStackSize(value) | ComponentValue::Rarity(value) => {
            put_varint(i32::from(*value), out)
        }
        ComponentValue::MaxDamage(value)
        | ComponentValue::Damage(value)
        | ComponentValue::RepairCost(value) => put_varint(*value as i32, out),
        ComponentValue::Unbreakable => {}
        ComponentValue::EnchantmentGlint(value) => out.push(u8::from(*value)),
        ComponentValue::PotionContents(value) => value.write(out)?,
        ComponentValue::Container(slots) => {
            put_varint(slots.len() as i32, out);
            for slot in slots {
                out.push(u8::from(slot.is_some()));
                if let Some(item) = slot {
                    write_template(catalog, item, out)?;
                }
            }
        }
        ComponentValue::Bundle(items) => {
            put_varint(items.len() as i32, out);
            for item in items {
                write_template(catalog, item, out)?;
            }
        }
        ComponentValue::BaseColor(color) => put_varint(i32::from(*color), out),
        ComponentValue::PotDecorations(sides) => {
            for side in &sides.0 {
                out.push(u8::from(side.is_some()));
                if let Some(item) = side {
                    write_template(catalog, item, out)?;
                }
            }
        }
        ComponentValue::ChargedProjectiles(arrows) => {
            put_varint(arrows.len() as i32, out);
            for arrow in arrows {
                let item = catalog
                    .item_id(arrow.key())
                    .ok_or(ItemError::Invalid("missing arrow"))?;
                put_varint(item.0 as i32, out);
                out.push(1);
                if let ArrowAmmo::Tipped(potion) = arrow {
                    out.extend_from_slice(&[1, 0]);
                    let id = catalog
                        .component_id("minecraft:potion_contents")
                        .ok_or(ItemError::Invalid("missing potion component"))?;
                    put_varint(id.0 as i32, out);
                    potion.write(out)?;
                } else if let ArrowAmmo::Rocket(rocket) = arrow {
                    if rocket.flight_duration == 1 && rocket.explosions.is_empty() {
                        out.extend_from_slice(&[0, 0]);
                    } else {
                        out.extend_from_slice(&[1, 0]);
                        let id = catalog
                            .component_id("minecraft:fireworks")
                            .ok_or(ItemError::Invalid("missing fireworks component"))?;
                        put_varint(id.0 as i32, out);
                        put_varint(i32::from(rocket.flight_duration), out);
                        put_varint(rocket.explosions.len() as i32, out);
                        for entry in &rocket.explosions {
                            variants::write_explosion(entry, out);
                        }
                    }
                } else {
                    out.extend_from_slice(&[0, 0]);
                }
            }
        }
        ComponentValue::Fireworks(value) => {
            put_varint(i32::from(value.flight_duration), out);
            put_varint(value.explosions.len() as i32, out);
            for entry in &value.explosions {
                variants::write_explosion(entry, out);
            }
        }
        ComponentValue::FireworkExplosion(value) => variants::write_explosion(value, out),
        ComponentValue::OminousBottleAmplifier(value) => put_varint(i32::from(*value), out),
        ComponentValue::SuspiciousStewEffects(values) => {
            put_varint(values.len() as i32, out);
            for effect in values {
                put_varint(i32::from(effect.id), out);
                put_varint(effect.duration, out);
            }
        }
        ComponentValue::PaintingVariant(value) => {
            variants::write_decoration(value, &catalog.decorations.paintings, out)?;
        }
        ComponentValue::Trim(trim) => {
            variants::write_decoration(&trim.material, &catalog.decorations.trim_materials, out)?;
            variants::write_decoration(&trim.pattern, &catalog.decorations.trim_patterns, out)?;
        }
        ComponentValue::BannerPatterns(values) => {
            put_varint(values.len() as i32, out);
            for entry in values {
                variants::write_decoration(&entry.pattern, &catalog.decorations.banners, out)?;
                put_varint(i32::from(entry.color), out);
            }
        }
        ComponentValue::AttributeModifiers(values) => {
            put_varint(values.len() as i32, out);
            for value in values {
                value.write(out)?;
            }
        }
        ComponentValue::TooltipDisplay(value) => {
            out.push(u8::from(value.hide_tooltip));
            put_varint(value.hidden_components.len() as i32, out);
            for key in &value.hidden_components {
                let id = catalog
                    .component_id(key)
                    .ok_or(ItemError::Invalid("unknown hidden component"))?;
                put_varint(id.0 as i32, out);
            }
        }
        ComponentValue::TranslatedItemName(value) => {
            out.extend_from_slice(b"\x0a\x08\x00\x09translate");
            write_utf(value, out)?;
            out.push(0);
        }
        ComponentValue::Enchantments(values) | ComponentValue::StoredEnchantments(values) => {
            put_varint(values.len() as i32, out);
            for (name, level) in values {
                let id = catalog
                    .enchantment_id(name)
                    .ok_or(ItemError::Invalid("unknown enchantment"))?;
                put_varint(id as i32, out);
                put_varint(i32::from(*level), out);
            }
        }
        ComponentValue::CustomData(bytes) | ComponentValue::BucketEntityData(bytes) => {
            out.extend_from_slice(bytes)
        }
        ComponentValue::Lore(lines) => {
            put_varint(lines.len() as i32, out);
            for line in lines {
                write_plain_text(line, out)?;
            }
        }
        ComponentValue::CustomName(text) | ComponentValue::ItemName(text) => {
            write_plain_text(text, out)?
        }
        ComponentValue::ItemModel(value) => put_string(value, out),
        ComponentValue::RichName(text) | ComponentValue::RichItemName(text) => {
            crate::rich::write_text(text, out)?;
        }
        ComponentValue::RichLore(lines) => {
            put_varint(lines.len() as i32, out);
            for line in lines {
                crate::rich::write_text(line, out)?;
            }
        }
        ComponentValue::DyedColor(color) => out.extend_from_slice(&color.to_be_bytes()),
        ComponentValue::CustomModelData(value) => value.write(out),
        ComponentValue::Profile(value) => value.write(out),
        ComponentValue::WrittenBook(value) => value.write(out)?,
        ComponentValue::WritableBook(value) => value.write(out),
        ComponentValue::BlockState(values) => {
            put_varint(values.len() as i32, out);
            for (name, value) in values {
                put_string(name, out);
                put_string(value, out);
            }
        }
    }
    Ok(())
}

fn read_plain_text(data: &mut &[u8], limit: usize) -> Result<String, ItemError> {
    if take(data, 1)?[0] != 8 {
        return Err(ItemError::UnsupportedComponent(
            "rich text component; only plain NBT strings are implemented".into(),
        ));
    }
    read_utf(data, limit)
}

pub(crate) fn read_utf(data: &mut &[u8], limit: usize) -> Result<String, ItemError> {
    let size = usize::from(u16::from_be_bytes(array(data)?));
    if size > limit.saturating_mul(2) {
        return Err(ItemError::Limit("text component bytes"));
    }
    let mut bytes = take(data, size)?;
    let mut units = Vec::with_capacity(size);
    while !bytes.is_empty() {
        let first = take(&mut bytes, 1)?[0];
        let value = match first {
            1..=0x7f => u16::from(first),
            0xc0..=0xdf => {
                let second = take(&mut bytes, 1)?[0];
                if second & 0xc0 != 0x80 {
                    return Err(ItemError::Invalid("modified UTF-8 continuation"));
                }
                let value = (u16::from(first & 0x1f) << 6) | u16::from(second & 0x3f);
                if value != 0 && value < 0x80 {
                    return Err(ItemError::Invalid("overlong modified UTF-8"));
                }
                value
            }
            0xe0..=0xef => {
                let tail = take(&mut bytes, 2)?;
                if tail[0] & 0xc0 != 0x80 || tail[1] & 0xc0 != 0x80 {
                    return Err(ItemError::Invalid("modified UTF-8 continuation"));
                }
                let value = (u16::from(first & 15) << 12)
                    | (u16::from(tail[0] & 63) << 6)
                    | u16::from(tail[1] & 63);
                if value < 0x800 {
                    return Err(ItemError::Invalid("overlong modified UTF-8"));
                }
                value
            }
            _ => return Err(ItemError::Invalid("invalid modified UTF-8")),
        };
        units.push(value);
    }
    let text =
        String::from_utf16(&units).map_err(|_| ItemError::Invalid("unpaired text surrogate"))?;
    if text.len() > limit {
        return Err(ItemError::Limit("text component bytes"));
    }
    Ok(text)
}

/// Count the exact modified UTF-8 bytes, including NBT string headers and the
/// VarInt line count. Keep the same payload cap on creation as on decode.
pub(crate) fn lore_fits(lines: &[String]) -> bool {
    let limits = DecodeLimits::default();
    if lines.len() > MAX_LORE_LINES {
        return false;
    }
    let mut bytes = if lines.len() < 128 { 1 } else { 2 };
    for line in lines {
        if line.len() > limits.max_text_bytes {
            return false;
        }
        bytes += 3 + line
            .encode_utf16()
            .map(|unit| match unit {
                1..=0x7f => 1,
                0..=0x7ff => 2,
                _ => 3,
            })
            .sum::<usize>();
        if bytes > limits.max_component_bytes {
            return false;
        }
    }
    true
}

fn write_plain_text(text: &str, out: &mut Vec<u8>) -> Result<(), ItemError> {
    out.push(8);
    write_utf(text, out)
}

pub(crate) fn write_utf(text: &str, out: &mut Vec<u8>) -> Result<(), ItemError> {
    let mut encoded = Vec::new();
    for value in text.encode_utf16() {
        if (1..=0x7f).contains(&value) {
            encoded.push(value as u8);
        } else if value <= 0x7ff {
            encoded.extend_from_slice(&[(0xc0 | (value >> 6)) as u8, (0x80 | (value & 63)) as u8]);
        } else {
            encoded.extend_from_slice(&[
                (0xe0 | (value >> 12)) as u8,
                (0x80 | ((value >> 6) & 63)) as u8,
                (0x80 | (value & 63)) as u8,
            ]);
        }
    }
    let length =
        u16::try_from(encoded.len()).map_err(|_| ItemError::Limit("text component bytes"))?;
    out.extend_from_slice(&length.to_be_bytes());
    out.extend_from_slice(&encoded);
    Ok(())
}

const CUSTOM_DATA_BYTES: usize = 16_384;

pub(crate) fn validate_custom_data(mut data: &[u8]) -> Result<(), ItemError> {
    if data.len() > CUSTOM_DATA_BYTES {
        return Err(ItemError::Limit("custom data length"));
    }
    read_custom_data(&mut data)?;
    finished(data)
}

fn read_custom_data(data: &mut &[u8]) -> Result<(), ItemError> {
    if take(data, 1)?[0] != 10 {
        return Err(ItemError::UnsupportedComponent(
            "custom data requires an NBT compound".into(),
        ));
    }
    skip_tag(data, 10, 0, &mut 4096)
}

// Retain exact tag types and byte order while verifying the full tree. Each
// recursive descent consumes a node from a single per-component budget.
fn skip_tag(data: &mut &[u8], tag: u8, depth: u8, nodes: &mut usize) -> Result<(), ItemError> {
    if depth >= 32 || *nodes == 0 {
        return Err(ItemError::Limit("custom data NBT complexity"));
    }
    *nodes -= 1;
    match tag {
        1..=6 => {
            take(data, [0, 1, 2, 4, 8, 4, 8][tag as usize])?;
        }
        7 | 11 | 12 => {
            let count = u32::from_be_bytes(array(data)?) as usize;
            let unit = match tag {
                7 => 1,
                11 => 4,
                _ => 8,
            };
            if count > CUSTOM_DATA_BYTES / unit {
                return Err(ItemError::Limit("custom data array"));
            }
            take(data, count * unit)?;
        }
        8 => {
            read_utf(data, CUSTOM_DATA_BYTES)?;
        }
        9 => {
            let element = take(data, 1)?[0];
            let count = u32::from_be_bytes(array(data)?) as usize;
            if element > 12 || (element == 0 && count > 0) || count > *nodes {
                return Err(ItemError::Invalid("custom data list"));
            }
            for _ in 0..count {
                skip_tag(data, element, depth + 1, nodes)?;
            }
        }
        10 => {
            let mut names = BTreeSet::new();
            loop {
                let child = take(data, 1)?[0];
                if child == 0 {
                    break;
                }
                if !names.insert(read_utf(data, CUSTOM_DATA_BYTES)?) {
                    return Err(ItemError::Invalid("duplicate custom data key"));
                }
                skip_tag(data, child, depth + 1, nodes)?;
            }
        }
        _ => return Err(ItemError::Invalid("unknown custom data tag")),
    }
    Ok(())
}
