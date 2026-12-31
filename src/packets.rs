use crate::{game_data::GameData, game_mode::GameMode};
use std::collections::HashMap;
use uuid::Uuid;
use zerqon_protocol::codec::{put_string, put_varint};
use zerqon_world::{Chunk, Dimension, Layers, SECTION_VOLUME, Section};

#[derive(Debug, thiserror::Error)]
pub enum PacketError {
    #[error("unknown block state")]
    UnknownState,
}

pub fn known_packs() -> Vec<u8> {
    let mut out = vec![15, 1];
    for value in ["minecraft", "core", "26.3"] {
        put_string(value, &mut out);
    }
    out
}

pub fn configuration_brand(brand: &str) -> Vec<u8> {
    let mut out = vec![1];
    put_string("minecraft:brand", &mut out);
    put_string(brand, &mut out);
    out
}

#[allow(clippy::too_many_arguments)]
pub fn login(
    entity_id: i32,
    max_players: i32,
    view_distance: i32,
    dimension_type: i32,
    dimension: &str,
    game_mode: GameMode,
    previous: Option<GameMode>,
    online_mode: bool,
    [reduced_debug, respawn_screen, limited_crafting]: [bool; 3],
) -> Vec<u8> {
    let mut out = vec![50];
    out.extend_from_slice(&entity_id.to_be_bytes());
    out.extend_from_slice(&[0, 3]);
    for name in [
        "minecraft:overworld",
        "minecraft:the_nether",
        "minecraft:the_end",
    ] {
        put_string(name, &mut out);
    }
    for value in [max_players, view_distance, view_distance] {
        put_varint(value, &mut out);
    }
    out.extend([reduced_debug, respawn_screen, limited_crafting].map(u8::from));
    put_varint(dimension_type, &mut out);
    put_string(dimension, &mut out);
    out.extend_from_slice(&0_i64.to_be_bytes());
    put_varint(i32::from(game_mode), &mut out);
    put_varint(previous.map_or(0, |mode| i32::from(mode) + 1), &mut out);
    out.extend_from_slice(&[0, 1, 0, 0, 63, u8::from(online_mode), 0]);
    out
}

pub fn position(teleport: i32, x: f64, y: f64, z: f64) -> Vec<u8> {
    position_rotated(teleport, [x, y, z], [0.0, 0.0])
}

pub fn position_rotated(teleport: i32, xyz: [f64; 3], rotation: [f32; 2]) -> Vec<u8> {
    let mut out = vec![73];
    put_varint(teleport, &mut out);
    for value in [xyz[0], xyz[1], xyz[2], 0.0, 0.0, 0.0] {
        out.extend_from_slice(&value.to_be_bytes());
    }
    for value in rotation {
        out.extend_from_slice(&value.to_be_bytes());
    }
    out.extend_from_slice(&[0; 4]);
    out
}

pub fn abilities(game_mode: GameMode, flying: bool) -> Vec<u8> {
    let flags = match game_mode {
        GameMode::Creative => 0x0d | (u8::from(flying) << 1),
        // Never lands, cannot be hurt, but has no endless items.
        GameMode::Spectator => 0x07,
        GameMode::Survival | GameMode::Adventure => 0,
    };
    let mut out = vec![65, flags];
    out.extend_from_slice(&0.05_f32.to_be_bytes());
    out.extend_from_slice(&0.1_f32.to_be_bytes());
    out
}

pub(crate) fn text_component(text: &str, out: &mut Vec<u8>) {
    let mut encoded = Vec::with_capacity(text.len().min(65535));
    for character in text.chars() {
        let mut utf16 = [0_u16; 2];
        let mut bytes = [0_u8; 6];
        let mut count = 0;
        for &unit in character.encode_utf16(&mut utf16).iter() {
            if unit > 0 && unit <= 0x7f {
                bytes[count] = unit as u8;
                count += 1;
            } else if unit <= 0x7ff {
                bytes[count] = 0xc0 | (unit >> 6) as u8;
                bytes[count + 1] = 0x80 | (unit & 0x3f) as u8;
                count += 2;
            } else {
                bytes[count] = 0xe0 | (unit >> 12) as u8;
                bytes[count + 1] = 0x80 | ((unit >> 6) & 0x3f) as u8;
                bytes[count + 2] = 0x80 | (unit & 0x3f) as u8;
                count += 3;
            }
        }
        if encoded.len() + count > u16::MAX as usize {
            break;
        }
        encoded.extend_from_slice(&bytes[..count]);
    }
    out.push(8);
    out.extend_from_slice(&(encoded.len() as u16).to_be_bytes());
    out.extend_from_slice(&encoded);
}

pub fn play_disconnect(text: &str) -> Vec<u8> {
    let mut out = vec![32];
    text_component(text, &mut out);
    out
}

pub fn system_chat(text: &str) -> Vec<u8> {
    let mut out = vec![124];
    text_component(text, &mut out);
    out.push(0);
    out
}

/// The number of `minecraft:end_gateway` among the block entities.
const GATEWAY: i32 = 22;

fn boss_packet(id: Uuid, operation: u8) -> Vec<u8> {
    let mut out = vec![9];
    out.extend_from_slice(id.as_bytes());
    out.push(operation);
    out
}

fn progress(value: f32) -> f32 {
    if value.is_finite() {
        value.clamp(0.0, 1.0)
    } else {
        0.0
    }
}

pub fn bossbar_add(id: Uuid, text: &str, value: f32) -> Vec<u8> {
    let mut out = boss_packet(id, 0);
    text_component(text, &mut out);
    out.extend_from_slice(&progress(value).to_be_bytes());
    out.extend_from_slice(&[3, 0, 0]);
    out
}

pub fn bossbar_update(id: Uuid, text: &str, value: f32) -> Vec<Vec<u8>> {
    let mut title = boss_packet(id, 3);
    text_component(text, &mut title);
    vec![title, bossbar_progress(id, value)]
}

pub fn bossbar_progress(id: Uuid, value: f32) -> Vec<u8> {
    let mut health = boss_packet(id, 2);
    health.extend_from_slice(&progress(value).to_be_bytes());
    health
}

pub fn bossbar_remove(id: Uuid) -> Vec<u8> {
    boss_packet(id, 1)
}

pub struct LightLayers<'a> {
    pub sky: Option<&'a [[u8; 2048]]>,
    pub block: &'a [[u8; 2048]],
}

pub fn chunk_in<'a>(
    chunk: &Chunk,
    data: &GameData,
    dimension: Dimension,
    biomes: Option<&dyn Fn(i64, i64) -> Layers<'a>>,
    light: Option<LightLayers<'_>>,
) -> Result<Vec<u8>, PacketError> {
    let biomes = Biomes::of(chunk, data, biomes);
    let mut section_data = Vec::with_capacity(8192);
    let mut heights = [0_u32; 256];
    let first = dimension.first_section();
    let count = dimension.section_count();
    let mut entities = Vec::new();
    for (section_index, section) in chunk.sections()[first..first + count].iter().enumerate() {
        let mut non_air = 0_u16;
        let mut fluids = 0_u16;
        if let Some(state) = section.uniform_state() {
            if !data.is_valid_state(state) {
                return Err(PacketError::UnknownState);
            }
            if !data.is_air(state) {
                non_air = SECTION_VOLUME as u16;
                heights.fill(((section_index + 1) * 16) as u32);
            }
            if data.has_fluid(state) {
                fluids = SECTION_VOLUME as u16;
            }
            if data.has_block_entity(state) {
                entities.extend((0..SECTION_VOLUME).map(|index| (section_index, index, state)));
            }
        } else {
            for (index, state) in section.iter().enumerate() {
                if !data.is_valid_state(state) {
                    return Err(PacketError::UnknownState);
                }
                if !data.is_air(state) {
                    non_air += 1;
                    heights[index % 256] = (section_index * 16 + index / 256 + 1) as u32;
                }
                fluids += u16::from(data.has_fluid(state));
                if data.has_block_entity(state) {
                    entities.push((section_index, index, state));
                }
            }
        }
        section_data.extend_from_slice(&non_air.to_be_bytes());
        section_data.extend_from_slice(&fluids.to_be_bytes());
        encode_section(section, data.block_bits, &mut section_data);
        biomes.encode(first + section_index, data, &mut section_data);
    }
    let mut out = vec![46];
    out.extend_from_slice(&chunk.x.to_be_bytes());
    out.extend_from_slice(&chunk.z.to_be_bytes());
    out.push(2);
    for kind in [1, 4] {
        out.push(kind);
        put_varint(37, &mut out);
        pack_values(heights.iter().copied(), 9, &mut out);
    }
    put_varint(section_data.len() as i32, &mut out);
    out.extend_from_slice(&section_data);
    // Without an entry a client leaves out signs, banners, heads and chests.
    put_varint(entities.len() as i32, &mut out);
    for (section, index, state) in entities {
        let (x, z) = ((index & 15) as u8, (index >> 4 & 15) as u8);
        let y = dimension.min_y() + (section * 16 + index / 256) as i32;
        let kind = data
            .block_entity_type(state)
            .ok_or(PacketError::UnknownState)?;
        out.push((x << 4) | z);
        out.extend_from_slice(&(y as i16).to_be_bytes());
        put_varint(kind, &mut out);
        if kind == GATEWAY {
            // An old gateway does not light up as if it were new.
            out.extend_from_slice(&[10, 4, 0, 3]);
            out.extend_from_slice(b"Age");
            out.extend_from_slice(&1000_i64.to_be_bytes());
            out.push(0);
            continue;
        }
        crate::decor::compound(chunk.block_entity(x, y, z), &mut out);
    }
    match light {
        Some(light) => encode_light(&light, count, &mut out),
        None if dimension.has_skylight() => encode_skylight(&heights, count, &mut out),
        None => encode_unlit(count, &mut out),
    }
    Ok(out)
}

/// The biomes of a chunk that the client already has.
pub fn chunk_biomes<'a>(
    chunk: &Chunk,
    data: &GameData,
    dimension: Dimension,
    biomes: Option<&dyn Fn(i64, i64) -> Layers<'a>>,
) -> Vec<u8> {
    let biomes = Biomes::of(chunk, data, biomes);
    let first = dimension.first_section();
    let mut sections = Vec::new();
    for section in first..first + dimension.section_count() {
        biomes.encode(section, data, &mut sections);
    }
    let mut out = vec![13, 1];
    // The place is one number here, with z in its upper half.
    out.extend_from_slice(&chunk.z.to_be_bytes());
    out.extend_from_slice(&chunk.x.to_be_bytes());
    put_varint(sections.len() as i32, &mut out);
    out.extend_from_slice(&sections);
    out
}

/// The biomes of a chunk in cells of four blocks.
struct Biomes<'a> {
    columns: Option<Vec<Layers<'a>>>,
    /// Those that somebody has set.
    painted: Option<Vec<Option<i32>>>,
}

impl<'a> Biomes<'a> {
    fn of(chunk: &Chunk, data: &GameData, layers: Option<&dyn Fn(i64, i64) -> Layers<'a>>) -> Self {
        let columns = layers.map(|layers| {
            let column = |index: i64| {
                layers(
                    i64::from(chunk.x) * 16 + index % 4 * 4,
                    i64::from(chunk.z) * 16 + index / 4 * 4,
                )
            };
            (0..16).map(column).collect()
        });
        let painted = chunk.painted();
        Self {
            columns,
            painted: painted.map(|cells| cells.numbers(|name| data.biome_number(name))),
        }
    }

    /// Writes one section: x, then z, then y. Sections count from the lowest one of
    /// the overworld.
    fn encode(&self, section: usize, data: &GameData, out: &mut Vec<u8>) {
        let bottom = zerqon_world::MIN_Y + section as i32 * 16;
        let mut palette = Vec::new();
        let mut indices = [0_u32; 64];
        let natural = |index: usize| match &self.columns {
            Some(columns) => columns[index % 16].at(bottom + (index / 16) as i32 * 4 + 2),
            None => data.plains_biome,
        };
        for (index, own) in indices.iter_mut().enumerate() {
            let painted = self.painted.as_ref();
            let painted = painted.and_then(|cells| cells[section * 64 + index]);
            let biome = painted.unwrap_or_else(|| natural(index));
            let known = palette.iter().position(|id| *id == biome);
            *own = known.unwrap_or(palette.len()) as u32;
            if known.is_none() {
                palette.push(biome);
            }
        }
        encode_palette(&palette, indices, data, out);
    }
}

fn encode_palette(palette: &[i32], indices: [u32; 64], data: &GameData, out: &mut Vec<u8>) {
    if let [only] = *palette {
        out.push(0);
        put_varint(only, out);
        return;
    }
    let bits = (usize::BITS - (palette.len() - 1).leading_zeros()) as u8;
    // Longer lists than those of three bits are not sent. The numbers of the
    // registry stand in the cells instead.
    let direct = bits > 3;
    let bits = if direct { data.biome_bits() } else { bits };
    out.push(bits);
    if !direct {
        put_varint(palette.len() as i32, out);
        for &biome in palette {
            put_varint(biome, out);
        }
    }
    let cell = |entry: u32| {
        if direct {
            palette[entry as usize] as u32
        } else {
            entry
        }
    };
    pack_values(indices.into_iter().map(cell), bits, out);
}

fn split_light(
    layers: Option<&[[u8; 2048]]>,
    sections: usize,
    requested: u64,
) -> (u64, u64, Vec<&[u8; 2048]>) {
    let mut mask = 0_u64;
    let mut empty = 0_u64;
    let mut arrays = Vec::new();
    for section in 0..sections + 2 {
        if requested & (1 << section) == 0 {
            continue;
        }
        match layers.and_then(|layers| layers.get(section)) {
            Some(layer) if layer.iter().any(|byte| *byte != 0) => {
                mask |= 1 << section;
                arrays.push(layer);
            }
            _ => empty |= 1 << section,
        }
    }
    (mask, empty, arrays)
}

pub fn encode_light(light: &LightLayers<'_>, sections: usize, out: &mut Vec<u8>) {
    let all = (1_u64 << (sections + 2)) - 1;
    encode_light_sections(light, sections, all, all, out);
}

pub fn light_update(
    x: i32,
    z: i32,
    sections: usize,
    sky: u64,
    block: u64,
    light: LightLayers<'_>,
) -> Vec<u8> {
    let mut out = vec![49];
    put_varint(x, &mut out);
    put_varint(z, &mut out);
    encode_light_sections(&light, sections, sky, block, &mut out);
    out
}

fn encode_light_sections(
    light: &LightLayers<'_>,
    sections: usize,
    sky: u64,
    block: u64,
    out: &mut Vec<u8>,
) {
    let (sky_mask, sky_empty, sky) = split_light(light.sky, sections, sky);
    let (block_mask, block_empty, block) = split_light(Some(light.block), sections, block);
    bitset(sky_mask, out);
    bitset(block_mask, out);
    bitset(sky_empty, out);
    bitset(block_empty, out);
    for arrays in [sky, block] {
        put_varint(arrays.len() as i32, out);
        for layer in arrays {
            put_varint(layer.len() as i32, out);
            out.extend_from_slice(layer);
        }
    }
}

fn encode_unlit(sections: usize, out: &mut Vec<u8>) {
    let all = (1_u64 << (sections + 2)) - 1;
    bitset(0, out);
    bitset(0, out);
    bitset(all, out);
    bitset(all, out);
    put_varint(0, out);
    put_varint(0, out);
}

fn encode_section(section: &Section, global_bits: u8, out: &mut Vec<u8>) {
    if let Some(state) = section.uniform_state() {
        out.push(0);
        put_varint(state as i32, out);
        return;
    }
    let mut palette = Vec::new();
    let mut lookup = HashMap::new();
    let indices: Vec<u32> = section
        .iter()
        .map(|state| {
            *lookup.entry(state).or_insert_with(|| {
                let index = palette.len() as u32;
                palette.push(state);
                index
            })
        })
        .collect();
    if palette.len() == 1 {
        out.push(0);
        put_varint(palette[0] as i32, out);
        return;
    }
    if palette.len() <= 256 {
        let bits = ((usize::BITS - (palette.len() - 1).leading_zeros()) as u8).max(4);
        out.push(bits);
        put_varint(palette.len() as i32, out);
        for state in palette {
            put_varint(state as i32, out);
        }
        pack_values(indices.into_iter(), bits, out);
    } else {
        out.push(global_bits);
        pack_values(section.iter(), global_bits, out);
    }
}

fn pack_values(values: impl Iterator<Item = u32>, bits: u8, out: &mut Vec<u8>) {
    let per_word = 64 / usize::from(bits);
    let mut word = 0_u64;
    let mut used = 0;
    for value in values {
        word |= u64::from(value) << (used * usize::from(bits));
        used += 1;
        if used == per_word {
            out.extend_from_slice(&word.to_be_bytes());
            word = 0;
            used = 0;
        }
    }
    if used != 0 {
        out.extend_from_slice(&word.to_be_bytes());
    }
}

fn bitset(value: u64, out: &mut Vec<u8>) {
    let length = (u64::BITS - value.leading_zeros()).div_ceil(8) as usize;
    put_varint(length as i32, out);
    out.extend_from_slice(&value.to_le_bytes()[..length]);
}

fn encode_skylight(heights: &[u32; 256], sections: usize, out: &mut Vec<u8>) {
    let lowest = heights.iter().copied().min().unwrap_or(0) as i32;
    let highest = heights.iter().copied().max().unwrap_or(0) as i32;
    let mut sky_mask = 0_u64;
    let mut empty_sky = 0_u64;
    let mut count = 0;
    let mut layers = Vec::new();
    let mut layer = [0_u8; SECTION_VOLUME / 2];
    for section in 0..sections + 2 {
        let base = (section as i32 - 1) * 16;
        if base + 15 < lowest {
            empty_sky |= 1 << section;
            continue;
        }
        put_varint(layer.len() as i32, &mut layers);
        if base >= highest {
            layers.resize(layers.len() + layer.len(), 0xff);
        } else {
            layer.fill(0);
            for (index, height) in (0..SECTION_VOLUME).zip(heights.iter().cycle()) {
                if base + (index / 256) as i32 >= *height as i32 {
                    layer[index / 2] |= 15 << ((index % 2) * 4);
                }
            }
            if layer.iter().all(|byte| *byte == 0) {
                layers.truncate(layers.len() - varint_len(layer.len()));
                empty_sky |= 1 << section;
                continue;
            }
            layers.extend_from_slice(&layer);
        }
        sky_mask |= 1 << section;
        count += 1;
    }
    bitset(sky_mask, out);
    bitset(0, out);
    bitset(empty_sky, out);
    bitset((1 << (sections + 2)) - 1, out);
    put_varint(count, out);
    out.extend_from_slice(&layers);
    out.push(0);
}

fn varint_len(value: usize) -> usize {
    let mut encoded = Vec::with_capacity(5);
    put_varint(value as i32, &mut encoded);
    encoded.len()
}

pub fn chunk_center(x: i32, z: i32) -> Vec<u8> {
    let mut out = vec![96];
    put_varint(x, &mut out);
    put_varint(z, &mut out);
    out
}

pub fn chunk_batch_start() -> Vec<u8> {
    vec![12]
}
pub fn chunk_batch_finished(count: i32) -> Vec<u8> {
    let mut out = vec![11];
    put_varint(count, &mut out);
    out
}

pub fn default_spawn(x: i32, y: i32, z: i32) -> Vec<u8> {
    world_spawn("minecraft:overworld", [x, y, z], [0.0, 0.0])
}

pub fn world_spawn(dimension: &str, [x, y, z]: [i32; 3], rotation: [f32; 2]) -> Vec<u8> {
    let mut out = vec![99];
    put_string(dimension, &mut out);
    let packed =
        ((x as u64 & 0x3ffffff) << 38) | ((z as u64 & 0x3ffffff) << 12) | (y as u64 & 0xfff);
    out.extend_from_slice(&packed.to_be_bytes());
    for value in rotation {
        out.extend_from_slice(&value.to_be_bytes());
    }
    out
}
pub fn world_time(game: i64, solar: i64, clock: Option<i32>) -> Vec<u8> {
    let mut out = vec![115];
    out.extend_from_slice(&game.to_be_bytes());
    out.push(u8::from(clock.is_some()));
    if let Some(id) = clock {
        put_varint(id, &mut out);
        let mut ticks = solar as u64;
        while ticks >= 128 {
            out.push((ticks as u8 & 127) | 128);
            ticks >>= 7;
        }
        out.push(ticks as u8);
        out.extend_from_slice(&0f32.to_be_bytes());
        out.extend_from_slice(&1f32.to_be_bytes());
    }
    out
}

pub fn change_difficulty(difficulty: u8) -> Vec<u8> {
    vec![10, difficulty, 0]
}

pub fn game_event(event: u8, param: f32) -> Vec<u8> {
    let mut out = vec![39, event];
    out.extend_from_slice(&param.to_be_bytes());
    out
}

#[path = "packets/commands.rs"]
pub(crate) mod commands;

pub fn command_tree(commands: &[&str], level: u8) -> Vec<u8> {
    commands::tree(commands, level)
}

#[cfg(test)]
mod tests {
    use super::*;
    use zerqon_world::SECTION_COUNT;

    fn reference_skylight(heights: &[u32; 256], out: &mut Vec<u8>) {
        let mut sky_mask = 0_u64;
        let mut empty_sky = 0_u64;
        let mut layers = Vec::new();
        for section in 0..SECTION_COUNT + 2 {
            let mut layer = [0_u8; SECTION_VOLUME / 2];
            for index in 0..SECTION_VOLUME {
                let y = (section as i32 - 1) * 16 + (index / 256) as i32;
                if y >= heights[index % 256] as i32 {
                    layer[index / 2] |= 15 << ((index % 2) * 4);
                }
            }
            if layer.iter().all(|byte| *byte == 0) {
                empty_sky |= 1 << section;
            } else {
                sky_mask |= 1 << section;
                layers.push(layer);
            }
        }
        bitset(sky_mask, out);
        bitset(0, out);
        bitset(empty_sky, out);
        bitset((1 << (SECTION_COUNT + 2)) - 1, out);
        put_varint(layers.len() as i32, out);
        for layer in layers {
            put_varint(layer.len() as i32, out);
            out.extend_from_slice(&layer);
        }
        out.push(0);
    }

    #[test]
    fn skylight_matches_the_per_block_reference() {
        let mut seed = 0x9e37_79b9_u32;
        let mut cases = vec![[0; 256], [64; 256], [400; 256], [17; 256]];
        for spread in [1, 8, 40, 300] {
            let mut heights = [0; 256];
            for height in &mut heights {
                seed ^= seed << 13;
                seed ^= seed >> 17;
                seed ^= seed << 5;
                *height = 60 + seed % spread;
            }
            cases.push(heights);
        }
        for heights in cases {
            let mut fast = Vec::new();
            let mut reference = Vec::new();
            encode_skylight(&heights, SECTION_COUNT, &mut fast);
            reference_skylight(&heights, &mut reference);
            assert_eq!(fast, reference);
        }
    }
}
