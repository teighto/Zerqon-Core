use crate::game_mode::GameMode;
use uuid::Uuid;
use zerqon_inventory::{ItemCatalog, ItemError, Slot, encode_server_stack};
use zerqon_protocol::{
    codec::{put_string, put_varint},
    put_lp_vec3,
};

#[derive(Debug, thiserror::Error)]
pub enum EntityPacketError {
    #[error("invalid entity packet state: {0}")]
    Invalid(&'static str),
    #[error(transparent)]
    Item(#[from] ItemError),
}

pub fn player_info_add_properties(
    uuid: Uuid,
    name: &str,
    listed: bool,
    properties: &[(&str, &str, Option<&str>)],
    game_mode: GameMode,
) -> Vec<u8> {
    let mut packet = vec![71, 0x9d, 1];
    packet.extend_from_slice(uuid.as_bytes());
    put_string(name, &mut packet);
    put_varint(properties.len() as i32, &mut packet);
    for &(name, value, signature) in properties {
        put_string(name, &mut packet);
        put_string(value, &mut packet);
        packet.push(u8::from(signature.is_some()));
        if let Some(signature) = signature {
            put_string(signature, &mut packet);
        }
    }
    put_varint(i32::from(game_mode), &mut packet);
    packet.extend_from_slice(&[u8::from(listed), 0, 1]);
    packet
}

pub fn player_info_remove(players: &[Uuid]) -> Vec<u8> {
    let mut packet = vec![70];
    put_varint(players.len() as i32, &mut packet);
    for player in players {
        packet.extend_from_slice(player.as_bytes());
    }
    packet
}

pub fn add_entity(
    id: i32,
    uuid: Uuid,
    type_id: i32,
    position: [f64; 3],
    yaw: f32,
    pitch: f32,
) -> Vec<u8> {
    let mut packet = entity_header(id, uuid, type_id, position);
    packet.extend_from_slice(&[0, angle(pitch), angle(yaw), angle(yaw), 0]);
    packet
}

pub fn add_entity_with_motion(
    id: i32,
    uuid: Uuid,
    type_id: i32,
    position: [f64; 3],
    velocity: [f64; 3],
    yaw: f32,
    pitch: f32,
) -> Result<Vec<u8>, EntityPacketError> {
    validate_transform(id, position, yaw, pitch)?;
    if type_id < 0 {
        return Err(EntityPacketError::Invalid("negative entity type"));
    }
    validate_velocity(velocity)?;
    let mut packet = entity_header(id, uuid, type_id, position);
    put_lp_vec3(velocity, &mut packet);
    packet.extend_from_slice(&[angle(pitch), angle(yaw), angle(yaw), 0]);
    Ok(packet)
}

fn entity_header(id: i32, uuid: Uuid, type_id: i32, position: [f64; 3]) -> Vec<u8> {
    let mut packet = vec![1];
    put_varint(id, &mut packet);
    packet.extend_from_slice(uuid.as_bytes());
    put_varint(type_id, &mut packet);
    for value in position {
        packet.extend_from_slice(&value.to_be_bytes());
    }
    packet
}

pub fn position_sync(
    id: i32,
    position: [f64; 3],
    yaw: f32,
    pitch: f32,
    on_ground: bool,
) -> Vec<u8> {
    let mut packet = vec![35];
    put_varint(id, &mut packet);
    packet.push(0);
    for value in position {
        packet.extend_from_slice(&value.to_be_bytes());
    }
    packet.extend_from_slice(&yaw.to_be_bytes());
    packet.extend_from_slice(&pitch.to_be_bytes());
    packet.push(u8::from(on_ground));
    packet
}

pub fn try_position_sync(
    id: i32,
    position: [f64; 3],
    yaw: f32,
    pitch: f32,
    on_ground: bool,
) -> Result<Vec<u8>, EntityPacketError> {
    validate_transform(id, position, yaw, pitch)?;
    Ok(position_sync(id, position, yaw, pitch, on_ground))
}

pub fn entity_motion(id: i32, velocity: [f64; 3]) -> Result<Vec<u8>, EntityPacketError> {
    validate_entity_id(id)?;
    validate_velocity(velocity)?;
    let mut packet = vec![103];
    put_varint(id, &mut packet);
    put_lp_vec3(velocity, &mut packet);
    Ok(packet)
}

pub fn hurt_animation(id: i32, yaw: f32) -> Result<Vec<u8>, EntityPacketError> {
    validate_entity_id(id)?;
    if !yaw.is_finite() {
        return Err(EntityPacketError::Invalid("nonfinite hurt direction"));
    }
    let mut packet = vec![43];
    put_varint(id, &mut packet);
    packet.extend_from_slice(&yaw.to_be_bytes());
    Ok(packet)
}

pub fn item_metadata(
    id: i32,
    stack: &Slot,
    catalog: &ItemCatalog,
) -> Result<Vec<u8>, EntityPacketError> {
    validate_entity_id(id)?;
    let mut packet = vec![101];
    put_varint(id, &mut packet);
    packet.extend_from_slice(&[8, 7]);
    encode_server_stack(stack, catalog, &mut packet)?;
    packet.push(255);
    Ok(packet)
}

pub fn take_item_entity(
    item_id: i32,
    collector_id: i32,
    amount: i32,
) -> Result<Vec<u8>, EntityPacketError> {
    validate_entity_id(item_id)?;
    validate_entity_id(collector_id)?;
    if amount <= 0 {
        return Err(EntityPacketError::Invalid("nonpositive collected amount"));
    }
    let mut packet = vec![127];
    for value in [item_id, collector_id, amount] {
        put_varint(value, &mut packet);
    }
    Ok(packet)
}

fn validate_entity_id(id: i32) -> Result<(), EntityPacketError> {
    if id <= 0 {
        Err(EntityPacketError::Invalid("nonpositive entity ID"))
    } else {
        Ok(())
    }
}

fn validate_velocity(velocity: [f64; 3]) -> Result<(), EntityPacketError> {
    if velocity.iter().any(|value| !value.is_finite()) {
        Err(EntityPacketError::Invalid("nonfinite velocity"))
    } else {
        Ok(())
    }
}

fn validate_transform(
    id: i32,
    position: [f64; 3],
    yaw: f32,
    pitch: f32,
) -> Result<(), EntityPacketError> {
    validate_entity_id(id)?;
    if position.iter().any(|value| !value.is_finite()) || !yaw.is_finite() || !pitch.is_finite() {
        Err(EntityPacketError::Invalid("nonfinite position or rotation"))
    } else {
        Ok(())
    }
}

pub fn head_rotation(id: i32, yaw: f32) -> Vec<u8> {
    let mut packet = vec![85];
    put_varint(id, &mut packet);
    packet.push(angle(yaw));
    packet
}

pub(crate) fn angle(degrees: f32) -> u8 {
    (degrees * 256.0 / 360.0).floor() as i32 as u8
}

pub fn remove_entities(ids: &[i32]) -> Vec<u8> {
    let mut packet = vec![78];
    put_varint(ids.len() as i32, &mut packet);
    for &id in ids {
        put_varint(id, &mut packet);
    }
    packet
}

pub fn player_metadata(id: i32, skin_layers: u8) -> Vec<u8> {
    let mut packet = vec![101];
    put_varint(id, &mut packet);
    packet.extend_from_slice(&[16, 0, skin_layers & 0x7f, 255]);
    packet
}
pub fn using_item(id: i32, flags: u8) -> Vec<u8> {
    let mut packet = vec![101];
    put_varint(id, &mut packet);
    packet.extend_from_slice(&[8, 0, flags, 255]);
    packet
}
pub fn on_fire(id: i32, active: bool) -> Vec<u8> {
    let mut packet = vec![101];
    put_varint(id, &mut packet);
    packet.extend_from_slice(&[0, 0, u8::from(active), 255]);
    packet
}
pub fn sleep_pose(id: i32, bed: Option<[i32; 3]>) -> Vec<u8> {
    let mut out = vec![101];
    put_varint(id, &mut out);
    out.extend_from_slice(&[
        6,
        20,
        if bed.is_some() { 2 } else { 0 },
        14,
        11,
        u8::from(bed.is_some()),
    ]);
    if let Some([x, y, z]) = bed {
        let packed = ((i64::from(x) & 0x3ffffff) << 38)
            | ((i64::from(z) & 0x3ffffff) << 12)
            | (i64::from(y) & 0xfff);
        out.extend_from_slice(&packed.to_be_bytes());
    }
    out.push(255);
    out
}

pub fn health(health: f32, food: i32, saturation: f32) -> Vec<u8> {
    let mut packet = vec![106];
    packet.extend_from_slice(&health.to_be_bytes());
    put_varint(food, &mut packet);
    packet.extend_from_slice(&saturation.to_be_bytes());
    packet
}

pub fn mob_health(id: i32, health: f32) -> Vec<u8> {
    let mut packet = vec![101];
    put_varint(id, &mut packet);
    packet.extend_from_slice(&[9, 3]);
    packet.extend_from_slice(&health.to_be_bytes());
    packet.push(255);
    packet
}

pub fn entity_event(id: i32, event: u8) -> Vec<u8> {
    let mut packet = vec![34];
    packet.extend_from_slice(&id.to_be_bytes());
    packet.push(event);
    packet
}

pub fn no_gravity(id: i32, value: bool) -> Vec<u8> {
    let mut packet = vec![101];
    put_varint(id, &mut packet);
    packet.extend_from_slice(&[5, 8, u8::from(value), 255]);
    packet
}

#[derive(Default)]
pub struct Registries {
    pub damage_types: std::collections::BTreeMap<String, i32>,
    pub sounds: std::collections::BTreeMap<String, i32>,
    pub items: std::collections::BTreeMap<String, i32>,
    pub entity_types: std::collections::BTreeMap<String, i32>,
}

static REGISTRIES: std::sync::OnceLock<Registries> = std::sync::OnceLock::new();

pub fn install(registries: Registries) {
    let _ = REGISTRIES.set(registries);
}

pub(crate) fn registries() -> Option<&'static Registries> {
    REGISTRIES.get()
}

pub fn hurt(id: i32, damage_type: &str, cause: Option<i32>) -> Vec<u8> {
    let Some(kind) = registries().and_then(|r| r.damage_types.get(damage_type).copied()) else {
        return hurt_animation(id, 0.0).unwrap_or_default();
    };
    let mut packet = vec![25];
    put_varint(id, &mut packet);
    put_varint(kind, &mut packet);
    put_varint(cause.map_or(0, |cause| cause + 1), &mut packet);
    put_varint(cause.map_or(0, |cause| cause + 1), &mut packet);
    packet.push(0);
    packet
}

pub fn sound_entity(
    sound: &str,
    source: i32,
    id: i32,
    volume: f32,
    pitch: f32,
    seed: i64,
) -> Option<Vec<u8>> {
    let sound = registries()?.sounds.get(sound).copied()?;
    let mut packet = vec![118];
    put_varint(sound + 1, &mut packet);
    put_varint(source, &mut packet);
    put_varint(id, &mut packet);
    packet.extend_from_slice(&volume.to_be_bytes());
    packet.extend_from_slice(&pitch.to_be_bytes());
    packet.extend_from_slice(&seed.to_be_bytes());
    Some(packet)
}

pub fn main_hand(id: i32, item: &str) -> Option<Vec<u8>> {
    let item = registries()?.items.get(item).copied()?;
    let mut packet = vec![104];
    put_varint(id, &mut packet);
    packet.push(0);
    put_varint(1, &mut packet);
    put_varint(item, &mut packet);
    put_varint(0, &mut packet);
    put_varint(0, &mut packet);
    Some(packet)
}

pub fn creeper_swell(id: i32, active: bool) -> Vec<u8> {
    let mut packet = vec![101];
    put_varint(id, &mut packet);
    packet.extend_from_slice(&[16, 1]);
    put_varint(if active { 1 } else { -1 }, &mut packet);
    packet.push(255);
    packet
}

pub fn creeper_ignited(id: i32, active: bool) -> Vec<u8> {
    let mut packet = vec![101];
    put_varint(id, &mut packet);
    packet.extend_from_slice(&[18, 8, u8::from(active), 255]);
    packet
}

pub fn sulfur_cube(id: i32, baby: bool, from_bucket: bool) -> Vec<u8> {
    let mut packet = vec![101];
    put_varint(id, &mut packet);
    packet.extend_from_slice(&[
        18,
        1,
        if baby { 1 } else { 2 },
        20,
        8,
        u8::from(from_bucket),
        255,
    ]);
    packet
}

pub fn mob_flags(id: i32, aggressive: bool) -> Vec<u8> {
    let mut packet = vec![101];
    put_varint(id, &mut packet);
    packet.extend_from_slice(&[15, 0, if aggressive { 4 } else { 0 }, 255]);
    packet
}

pub fn enderman_creepy(id: i32, active: bool) -> Vec<u8> {
    let mut packet = vec![101];
    put_varint(id, &mut packet);
    packet.extend_from_slice(&[17, 8, u8::from(active), 255]);
    packet
}

pub fn swing(id: i32) -> Vec<u8> {
    swing_hand(id, zerqon_inventory::Hand::Main)
}

pub fn swing_hand(id: i32, hand: zerqon_inventory::Hand) -> Vec<u8> {
    // SwingAnimation.DEFAULT in Java 26.3 is WHACK for six ticks.
    let mut packet = vec![123];
    put_varint(id, &mut packet);
    packet.extend_from_slice(&[u8::from(hand == zerqon_inventory::Hand::Off), 1, 6]);
    packet
}

pub fn arrow_in_ground(id: i32) -> Vec<u8> {
    let mut packet = vec![101];
    put_varint(id, &mut packet);
    packet.extend_from_slice(&[10, 8, 1, 255]);
    packet
}

/// An entity that stands or hangs still. `data` is the side that it faces.
pub fn add_still(
    id: i32,
    uuid: Uuid,
    type_id: i32,
    position: [f64; 3],
    [yaw, pitch]: [f32; 2],
    data: i32,
) -> Result<Vec<u8>, EntityPacketError> {
    validate_transform(id, position, yaw, pitch)?;
    let mut packet = entity_header(id, uuid, type_id, position);
    packet.extend_from_slice(&[0, angle(pitch), angle(yaw), angle(yaw)]);
    put_varint(data, &mut packet);
    Ok(packet)
}

pub fn add_projectile(
    id: i32,
    uuid: Uuid,
    type_id: i32,
    position: [f64; 3],
    velocity: [f64; 3],
    owner: i32,
) -> Result<Vec<u8>, EntityPacketError> {
    validate_entity_id(id)?;
    validate_velocity(velocity)?;
    if position.iter().any(|value| !value.is_finite()) {
        return Err(EntityPacketError::Invalid("nonfinite projectile position"));
    }
    let horizontal = velocity[0].hypot(velocity[2]);
    let yaw = (velocity[0].atan2(velocity[2])).to_degrees() as f32;
    let pitch = (velocity[1].atan2(horizontal)).to_degrees() as f32;
    let mut packet = entity_header(id, uuid, type_id, position);
    put_lp_vec3(velocity, &mut packet);
    packet.extend_from_slice(&[angle(pitch), angle(yaw), angle(yaw)]);
    put_varint(owner, &mut packet);
    Ok(packet)
}
