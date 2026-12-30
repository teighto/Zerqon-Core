//! Gzip-compressed Java player files. The world transaction remains the
//! authoritative record, including cursor and crafting transactions.
mod items;
use crate::{
    Result, game_mode::GameMode, player_storage::PersistedPlayer,
    player_store::reject_inventory_links,
};
use flate2::{Compression, read::GzDecoder, write::GzEncoder};
pub(crate) use items::{EFFECTS, POTION_NAMES, item_compound, named_component, stored_item};
use std::{
    fs,
    io::{Read, Write},
    path::Path,
};
use tempfile::NamedTempFile;
use uuid::Uuid;
use zerqon_inventory::ItemCatalog;

fn utf(out: &mut Vec<u8>, text: &str) {
    // Java DataOutput.writeUTF uses modified UTF-8, including for NUL
    // and surrogate pairs. Never split a character at the NBT size limit.
    let at = out.len();
    out.extend_from_slice(&[0, 0]);
    for c in text.chars() {
        let start = out.len();
        for n in c.encode_utf16(&mut [0; 2]).iter().copied() {
            match n {
                1..=127 => out.push(n as u8),
                0..=2047 => out.extend_from_slice(&[0xc0 | (n >> 6) as u8, 0x80 | (n & 63) as u8]),
                _ => out.extend_from_slice(&[
                    0xe0 | (n >> 12) as u8,
                    0x80 | ((n >> 6) & 63) as u8,
                    0x80 | (n & 63) as u8,
                ]),
            }
        }
        if out.len() - at - 2 > u16::MAX as usize {
            out.truncate(start);
            break;
        }
    }
    let size = (out.len() - at - 2) as u16;
    out[at..at + 2].copy_from_slice(&size.to_be_bytes());
}
fn tag(out: &mut Vec<u8>, kind: u8, name: &str) {
    out.push(kind);
    utf(out, name);
}
fn string(out: &mut Vec<u8>, name: &str, s: &str) {
    tag(out, 8, name);
    utf(out, s);
}
fn byte(out: &mut Vec<u8>, name: &str, value: i8) {
    tag(out, 1, name);
    out.push(value as u8);
}
fn int(out: &mut Vec<u8>, name: &str, value: i32) {
    tag(out, 3, name);
    out.extend_from_slice(&value.to_be_bytes());
}
fn float(out: &mut Vec<u8>, name: &str, value: f32) {
    tag(out, 5, name);
    out.extend_from_slice(&value.to_be_bytes());
}
fn list(out: &mut Vec<u8>, name: &str, kind: u8, len: usize) {
    tag(out, 9, name);
    out.push(kind);
    out.extend_from_slice(&(len as i32).to_be_bytes());
}
fn identifier(out: &mut Vec<u8>, name: &str, id: Uuid) {
    tag(out, 11, name);
    out.extend_from_slice(&4i32.to_be_bytes());
    out.extend_from_slice(id.as_bytes());
}

fn header(world: Uuid, uuid: Uuid) -> Vec<u8> {
    let mut out = vec![10, 0, 0];
    identifier(&mut out, "ZerqonWorld", world);
    identifier(&mut out, "UUID", uuid);
    tag(&mut out, 4, "ZerqonRevision");
    out
}
fn owned_revision(path: &Path, prefix: &[u8]) -> Result<Option<u64>> {
    reject_inventory_links(path)?;
    let file = match fs::File::open(path) {
        Ok(file) => file,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Err(e) => return Err(e.into()),
    };
    if !file.metadata()?.is_file() {
        return Err("playerdata entry is not a regular file".into());
    }
    let mut input = GzDecoder::new(file.take(8 * 1024 * 1024));
    let mut saved = vec![0; prefix.len()];
    input.read_exact(&mut saved)?;
    if saved != prefix {
        return Err("existing playerdata belongs to another world or server; preserved".into());
    }
    let mut revision = [0; 8];
    input.read_exact(&mut revision)?;
    Ok(Some(u64::from_be_bytes(revision)))
}

pub(crate) fn write(
    root: &Path,
    world: Uuid,
    uuid: Uuid,
    player: &PersistedPlayer,
    catalog: &ItemCatalog,
) -> Result<()> {
    let record = &player.record;
    let Some(loc) = &record.location else {
        return Ok(());
    };
    let dir = root.join("playerdata");
    reject_inventory_links(&dir)?;
    fs::create_dir_all(&dir)?;
    reject_inventory_links(&dir)?;
    let path = dir.join(format!("{uuid}.dat"));
    let old = dir.join(format!("{uuid}.dat_old"));
    let mut data = header(world, uuid);
    let current = owned_revision(&path, &data)?;
    if current.is_some_and(|v| v >= player.revision) {
        return Ok(());
    }
    if current.is_some() {
        owned_revision(&old, &data)?;
    }
    data.extend_from_slice(&player.revision.to_be_bytes());
    int(&mut data, "DataVersion", 5023);
    int(&mut data, "playerGameType", i32::from(record.game_mode));
    if let Some(previous) = record.previous_game_mode {
        int(&mut data, "previousPlayerGameType", previous.into());
    }
    string(&mut data, "Dimension", loc.dimension.key());
    list(&mut data, "Pos", 6, 3);
    for value in loc.xyz {
        data.extend_from_slice(&value.to_be_bytes());
    }
    list(&mut data, "Motion", 6, 3);
    data.extend_from_slice(&[0; 24]);
    list(&mut data, "Rotation", 5, 2);
    for value in [loc.yaw, loc.pitch] {
        data.extend_from_slice(&value.to_be_bytes());
    }
    float(&mut data, "Health", loc.health);
    float(&mut data, "AbsorptionAmount", loc.effects.absorbed_hearts());
    int(&mut data, "foodLevel", i32::from(loc.hunger.level));
    float(&mut data, "foodSaturationLevel", loc.hunger.saturation);
    let (level, progress) = crate::menus::experience_bar(record.experience);
    int(&mut data, "XpLevel", level as i32);
    int(&mut data, "XpTotal", record.experience as i32);
    int(&mut data, "XpSeed", record.enchantment_seed);
    float(&mut data, "XpP", progress);
    let creative = record.game_mode == GameMode::Creative;
    tag(&mut data, 10, "abilities");
    let flies = record.game_mode.flies();
    for (key, on) in [
        ("invulnerable", flies),
        ("mayfly", flies),
        ("instabuild", creative),
        ("mayBuild", record.game_mode.builds()),
        ("flying", record.game_mode == GameMode::Spectator),
    ] {
        byte(&mut data, key, i8::from(on));
    }
    float(&mut data, "walkSpeed", 0.1);
    float(&mut data, "flySpeed", 0.05);
    data.push(0);
    let inv = &record.inventory;
    int(&mut data, "SelectedItemSlot", i32::from(inv.selected()));
    let slots = inv.slots();
    list(
        &mut data,
        "Inventory",
        10,
        slots[9..45].iter().flatten().count(),
    );
    for slot in 0..36 {
        let index = if slot < 9 { 36 + slot } else { slot };
        if let Some(stack) = &slots[index] {
            data.extend(items::item(stack, catalog, slot as i8)?);
        }
    }
    list(
        &mut data,
        "EnderItems",
        10,
        record.ender.iter().flatten().count(),
    );
    for (slot, stack) in record.ender.iter().enumerate() {
        if let Some(stack) = stack {
            data.extend(items::item(stack, catalog, slot as i8)?);
        }
    }
    tag(&mut data, 10, "equipment");
    for (index, key) in [
        (5, "head"),
        (6, "chest"),
        (7, "legs"),
        (8, "feet"),
        (45, "offhand"),
    ] {
        if let Some(stack) = &slots[index] {
            tag(&mut data, 10, key);
            data.extend(items::body(stack, catalog, None)?);
        }
    }
    data.push(0);
    list(
        &mut data,
        "active_effects",
        10,
        loc.effects.stored_effects().count(),
    );
    for (id, amp, duration, flags) in loc.effects.stored_effects() {
        string(&mut data, "id", items::EFFECTS[id as usize]);
        byte(&mut data, "amplifier", amp as i8);
        int(&mut data, "duration", duration);
        for (key, bit) in [("ambient", 1), ("show_particles", 2), ("show_icon", 4)] {
            byte(&mut data, key, i8::from(flags & bit != 0));
        }
        data.push(0);
    }
    if let Some([x, y, z]) = record.respawn_bed {
        tag(&mut data, 10, "respawn");
        byte(&mut data, "forced", i8::from(record.forced_spawn));
        string(&mut data, "dimension", record.respawn_dimension.key());
        tag(&mut data, 11, "pos");
        for value in [3, x, y, z] {
            data.extend_from_slice(&value.to_be_bytes());
        }
        data.push(0);
    }
    data.push(0);
    let mut file = NamedTempFile::new_in(&dir)?;
    let mut gzip = GzEncoder::new(file.as_file_mut(), Compression::fast());
    gzip.write_all(&data)?;
    gzip.finish()?.sync_all()?;
    if current.is_some() {
        let mut backup = NamedTempFile::new_in(&dir)?;
        std::io::copy(&mut fs::File::open(&path)?, backup.as_file_mut())?;
        backup.as_file().sync_all()?;
        backup.persist(&old)?;
        file.persist(path)?;
    } else {
        file.persist_noclobber(path)?;
    }
    Ok(())
}
