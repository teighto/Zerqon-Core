use crate::{
    Result,
    game_data::{GameData, STORAGE_KINDS},
    player_store::{StoredStack, decode_stack, encode_stack, serialize_payload},
};
use serde::{Deserialize, Serialize};
use uuid::Uuid;
use zerqon_inventory::{ItemCatalog, MenuLayout, MenuViewState, Slot};

/// The place of a station that has no block. It lies far below every world.
pub const NOWHERE: [i32; 3] = [0, -1_000_000, 0];

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum MenuKind {
    Workstation {
        position: [i32; 3],
        kind: zerqon_inventory::Workstation,
        selected: Option<usize>,
        power: u8,
    },
    Stonecutter {
        position: [i32; 3],
        selected: Option<usize>,
    },
    Anvil {
        position: [i32; 3],
        block: String,
    },
    Crafting {
        position: [i32; 3],
    },
    Storage {
        positions: Vec<[i32; 3]>,
        block: String,
    },
    /// The hold of a minecart or a boat, which looks like that of a block.
    Cargo {
        vehicle: Uuid,
        kind: String,
        block: String,
    },
    /// Shows the player's own slots, which are the same in every ender chest.
    EnderChest {
        position: [i32; 3],
    },
}

#[derive(Clone, Debug)]
pub struct OpenMenu {
    pub id: i32,
    pub kind: MenuKind,
    pub view: MenuViewState,
    pub contents: Vec<Slot>,
    pub cooking: Option<zerqon_inventory::CookingProgress>,
    pub menu_type: i32,
    pub title: String,
    /// The name of the block, if it has one of its own.
    pub name: Option<serde_json::Value>,
    // Transient only. The first two persisted player-owned table slots hold
    // the inputs. A preview is never part of a save or a block entity.
    pub rename: Option<String>,
    pub offer: Option<zerqon_inventory::AnvilOffer>,
    pub offer_host: Option<u64>,
    /// The bits of closed slots, and whether the block gets a signal. Only
    /// crafters have these.
    pub closed: u16,
    pub powered: bool,
    /// The effects that a beacon gives.
    pub powers: [Option<u8>; 2],
    /// The goods of a trader.
    pub market: Option<Box<zerqon_inventory::Market>>,
}
impl OpenMenu {
    /// The blocks that must stay near the player. A station that a plugin opened
    /// has none.
    pub fn positions(&self) -> Vec<[i32; 3]> {
        match &self.kind {
            MenuKind::Crafting { position }
            | MenuKind::EnderChest { position }
            | MenuKind::Workstation { position, .. }
            | MenuKind::Anvil { position, .. }
            | MenuKind::Stonecutter { position, .. } => (*position != NOWHERE)
                .then_some(*position)
                .into_iter()
                .collect(),
            MenuKind::Storage { positions, .. } => positions.clone(),
            MenuKind::Cargo { .. } => Vec::new(),
        }
    }
    pub fn layout(&self) -> MenuLayout {
        if let MenuKind::Workstation { kind, .. } = self.kind {
            MenuLayout::Workstation(kind)
        } else if matches!(self.kind, MenuKind::Anvil { .. }) {
            MenuLayout::Anvil
        } else if matches!(self.kind, MenuKind::Stonecutter { .. }) {
            MenuLayout::Stonecutter
        } else if matches!(&self.kind,MenuKind::Storage{block,..} if block=="minecraft:brewing_stand")
        {
            MenuLayout::Brewing
        } else if matches!(&self.kind, MenuKind::Storage { block, .. } if block == SHULKER_BOX) {
            MenuLayout::ShulkerBox
        } else if matches!(&self.kind, MenuKind::Storage { block, .. } if block == CRAFTER) {
            MenuLayout::Crafter(self.closed)
        } else if self.cooking_kind().is_some() {
            MenuLayout::Cooking
        } else if matches!(self.kind, MenuKind::Crafting { .. }) {
            MenuLayout::Crafting
        } else {
            MenuLayout::Storage
        }
    }
    pub fn cooking_kind(&self) -> Option<zerqon_inventory::CookingKind> {
        match &self.kind {
            MenuKind::Storage { block, .. } => zerqon_inventory::CookingKind::from_block(block),
            _ => None,
        }
    }
    pub fn new(id: i32, kind: MenuKind, contents: Vec<Slot>, data: &GameData) -> Result<Self> {
        let (key, title) = match &kind {
            MenuKind::Workstation { kind, .. } => match kind {
                zerqon_inventory::Workstation::Enchanting => {
                    ("minecraft:enchantment", "container.enchant")
                }
                zerqon_inventory::Workstation::Smithing => {
                    ("minecraft:smithing", "container.upgrade")
                }
                zerqon_inventory::Workstation::Grindstone => {
                    ("minecraft:grindstone", "container.grindstone_title")
                }
                zerqon_inventory::Workstation::Loom => ("minecraft:loom", "container.loom"),
                zerqon_inventory::Workstation::Beacon => ("minecraft:beacon", "container.beacon"),
                zerqon_inventory::Workstation::Merchant => {
                    ("minecraft:merchant", "merchant.trades")
                }
            },
            MenuKind::Stonecutter { .. } => ("minecraft:stonecutter", "container.stonecutter"),
            MenuKind::Anvil { .. } => ("minecraft:anvil", "container.repair"),
            MenuKind::Crafting { .. } => ("minecraft:crafting", "container.crafting"),
            MenuKind::EnderChest { .. } => ("minecraft:generic_9x3", "container.enderchest"),
            MenuKind::Cargo { block, .. } => {
                if block == "minecraft:hopper" {
                    ("minecraft:hopper", "")
                } else {
                    ("minecraft:generic_9x3", "")
                }
            }
            MenuKind::Storage { positions, block } => {
                if block == "minecraft:brewing_stand" {
                    ("minecraft:brewing_stand", "container.brewing")
                } else if block == "minecraft:hopper" {
                    ("minecraft:hopper", "container.hopper")
                } else if block == "minecraft:dispenser" {
                    ("minecraft:generic_3x3", "container.dispenser")
                } else if block == "minecraft:dropper" {
                    ("minecraft:generic_3x3", "container.dropper")
                } else if let Some(kind) = zerqon_inventory::CookingKind::from_block(block) {
                    match kind {
                        zerqon_inventory::CookingKind::Furnace => {
                            ("minecraft:furnace", "container.furnace")
                        }
                        zerqon_inventory::CookingKind::BlastFurnace => {
                            ("minecraft:blast_furnace", "container.blast_furnace")
                        }
                        zerqon_inventory::CookingKind::Smoker => {
                            ("minecraft:smoker", "container.smoker")
                        }
                    }
                } else if block == CRAFTER {
                    ("minecraft:crafter_3x3", "container.crafter")
                } else if block == SHULKER_BOX {
                    (SHULKER_BOX, "container.shulkerBox")
                } else if positions.len() == 2 {
                    ("minecraft:generic_9x6", "container.chestDouble")
                } else {
                    (
                        "minecraft:generic_9x3",
                        if block == "minecraft:barrel" {
                            "container.barrel"
                        } else {
                            "container.chest"
                        },
                    )
                }
            }
        };
        let title = match &kind {
            MenuKind::Cargo { kind, .. } => format!("entity.{}", kind.replace(':', ".")),
            _ => title.into(),
        };
        Ok(Self {
            id,
            kind,
            view: MenuViewState::default(),
            contents,
            cooking: None,
            menu_type: data
                .menu_type(key)
                .ok_or("Menu registry entry unavailable")?,
            title,
            name: None,
            rename: None,
            offer: None,
            offer_host: None,
            closed: 0,
            powered: false,
            powers: [None; 2],
            market: None,
        })
    }
}

pub fn anvil_block(key: &str) -> bool {
    matches!(
        key,
        "minecraft:anvil" | "minecraft:chipped_anvil" | "minecraft:damaged_anvil"
    )
}

pub const ENDER_CHEST: &str = "minecraft:ender_chest";
pub const ENDER_SLOTS: usize = 27;

pub const SHULKER_BOX: &str = STORAGE_KINDS[10];
pub const CRAFTER: &str = STORAGE_KINDS[11];

/// The kind of a block with slots. Blocks of one kind keep their items when one
/// turns into another, as a chest of copper does with age.
pub fn storage_kind(key: &str) -> Option<&'static str> {
    if key.ends_with("copper_chest") {
        Some("minecraft:chest")
    } else if key.ends_with("shulker_box") {
        Some(SHULKER_BOX)
    } else {
        STORAGE_KINDS.into_iter().find(|kind| *kind == key)
    }
}

pub fn container_block(key: &str) -> bool {
    storage_kind(key).is_some()
}

/// Older versions of the server placed these blocks without a record.
pub fn late_container(key: &str) -> bool {
    key.ends_with("copper_chest") || key.ends_with("shulker_box") || key == CRAFTER
}

const MAX_RECORD: usize = 65_536;
/// Boxes in a chest take much text, which packs well.
const MAX_UNPACKED: usize = 1024 * 1024;
const PACKED: &[u8] = b"ZC1\0";
const PACK_FROM: usize = 4096;

fn pack(record: Vec<u8>) -> Result<Vec<u8>> {
    use std::io::Write;
    if record.len() < PACK_FROM {
        return Ok(record);
    }
    let level = flate2::Compression::fast();
    let mut packer = flate2::write::DeflateEncoder::new(PACKED.to_vec(), level);
    packer.write_all(&record)?;
    let packed = packer.finish()?;
    if packed.len() > MAX_RECORD {
        return Err("The items in this container hold too much data".into());
    }
    Ok(packed)
}

fn unpack(record: &[u8]) -> Result<std::borrow::Cow<'_, [u8]>> {
    use std::io::Read;
    if record.len() > MAX_RECORD {
        return Err("Container record exceeds limit".into());
    }
    let Some(packed) = record.strip_prefix(PACKED) else {
        return Ok(record.into());
    };
    let mut plain = Vec::new();
    flate2::read::DeflateDecoder::new(packed)
        .take(MAX_UNPACKED as u64 + 1)
        .read_to_end(&mut plain)?;
    if plain.len() > MAX_UNPACKED {
        return Err("Container record exceeds limit".into());
    }
    Ok(plain.into())
}

/// What a block with slots remembers besides its items.
#[derive(Clone, Debug, Default, PartialEq, Deserialize)]
pub struct Kept {
    /// The name that it got from its item: text, or a text component.
    #[serde(default)]
    pub name: Option<serde_json::Value>,
    /// The bits of the slots of a crafter that somebody closed.
    #[serde(default)]
    pub closed: u16,
}

impl Kept {
    pub fn of(record: &[u8]) -> Self {
        unpack(record)
            .ok()
            .and_then(|record| serde_json::from_slice(&record).ok())
            .unwrap_or_default()
    }
}

pub fn fresh_progress(kind: &str) -> Option<zerqon_inventory::CookingProgress> {
    if kind == "minecraft:brewing_stand" {
        Some(zerqon_inventory::BrewingBook::initial())
    } else {
        zerqon_inventory::CookingKind::from_block(kind).map(|_| Default::default())
    }
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct StoredContainer {
    schema: u32,
    world: Uuid,
    position: [i32; 3],
    kind: String,
    slots: Vec<Option<StoredStack>>,
    #[serde(default)]
    cooking: Option<zerqon_inventory::CookingProgress>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    name: Option<serde_json::Value>,
    #[serde(default, skip_serializing_if = "is_zero")]
    closed: u16,
}

fn is_zero(bits: &u16) -> bool {
    *bits == 0
}

pub fn empty_container(world: Uuid, position: [i32; 3], kind: &str) -> Result<Vec<u8>> {
    let kind = storage_kind(kind)
        .filter(|_| !world.is_nil())
        .ok_or("Invalid container identity")?;
    Ok(serialize_payload(
        &StoredContainer {
            schema: 1,
            world,
            position,
            kind: kind.into(),
            slots: std::iter::repeat_with(|| None)
                .take(container_slots(kind))
                .collect(),
            cooking: fresh_progress(kind),
            name: None,
            closed: 0,
        },
        MAX_RECORD,
    )?)
}

pub fn container_slots(kind: &str) -> usize {
    if matches!(kind, "minecraft:brewing_stand" | "minecraft:hopper") {
        5
    } else if matches!(kind, "minecraft:dispenser" | "minecraft:dropper" | CRAFTER) {
        9
    } else if zerqon_inventory::CookingKind::from_block(kind).is_some() {
        3
    } else {
        27
    }
}
pub fn timed_container(kind: &str) -> bool {
    kind == "minecraft:brewing_stand" || zerqon_inventory::CookingKind::from_block(kind).is_some()
}
pub fn encode_container_state(
    world: Uuid,
    position: [i32; 3],
    kind: &str,
    slots: &[Slot],
    cooking: Option<&zerqon_inventory::CookingProgress>,
    kept: Kept,
    catalog: &ItemCatalog,
) -> Result<Vec<u8>> {
    let kind = storage_kind(kind).ok_or("Invalid container identity or size")?;
    if world.is_nil()
        || slots.len() != container_slots(kind)
        || (cooking.is_some() != timed_container(kind))
    {
        return Err("Invalid container identity or size".into());
    }
    if let Some(progress) = cooking {
        progress.validate()?;
        if kind == "minecraft:brewing_stand" {
            zerqon_inventory::BrewingBook::validate(progress)?;
        }
    }
    let slots = slots
        .iter()
        .map(|slot| encode_stack(slot, catalog))
        .collect::<std::result::Result<_, _>>()?;
    pack(serialize_payload(
        &StoredContainer {
            schema: 1,
            world,
            position,
            kind: kind.into(),
            slots,
            cooking: cooking.cloned(),
            name: kept.name,
            closed: kept.closed,
        },
        MAX_UNPACKED,
    )?)
}
pub fn decode_container_state(
    bytes: &[u8],
    world: Uuid,
    position: [i32; 3],
    kind: &str,
    catalog: &ItemCatalog,
) -> Result<(Vec<Slot>, Option<zerqon_inventory::CookingProgress>)> {
    let stored: StoredContainer = serde_json::from_slice(&unpack(bytes)?)?;
    if stored.schema != 1
        || stored.world != world
        || stored.position != position
        || storage_kind(kind) != Some(stored.kind.as_str())
        || stored.slots.len() != container_slots(kind)
        || stored.cooking.is_some() != timed_container(kind)
    {
        return Err("Container record identity differs from its block".into());
    }
    if let Some(progress) = &stored.cooking {
        progress.validate()?;
        if kind == "minecraft:brewing_stand" {
            zerqon_inventory::BrewingBook::validate(progress)?;
        }
    }
    Ok((
        stored
            .slots
            .into_iter()
            .map(|slot| decode_stack(slot, catalog))
            .collect::<std::result::Result<_, _>>()?,
        stored.cooking,
    ))
}

pub fn open_packet(menu: &OpenMenu) -> Vec<u8> {
    let mut out = vec![60];
    zerqon_protocol::codec::put_varint(menu.id, &mut out);
    zerqon_protocol::codec::put_varint(menu.menu_type, &mut out);
    if let Some(name) = &menu.name {
        match name.as_str() {
            Some(text) => crate::packets::text_component(text, &mut out),
            None => zerqon_inventory::encode_text(name, &mut out).expect("checked with the item"),
        }
    } else if menu.title.starts_with("container.") || menu.title.starts_with("entity.") {
        // Clients show the name in their own language.
        let title = serde_json::json!({"translate": menu.title});
        zerqon_inventory::encode_text(&title, &mut out).expect("a short key always fits");
    } else {
        crate::packets::text_component(&menu.title, &mut out);
    }
    out
}
pub fn close_packet(id: i32) -> Vec<u8> {
    let mut out = vec![17];
    zerqon_protocol::codec::put_varint(id, &mut out);
    out
}
pub fn property_packet(id: i32, index: i16, value: i16) -> Vec<u8> {
    let mut out = vec![19];
    zerqon_protocol::codec::put_varint(id, &mut out);
    out.extend_from_slice(&index.to_be_bytes());
    out.extend_from_slice(&value.to_be_bytes());
    out
}
fn cost(level: u32) -> u64 {
    let level = i64::from(level);
    (if level <= 16 {
        level * level + 6 * level
    } else if level <= 31 {
        (5 * level * level - 81 * level + 720) / 2
    } else {
        (9 * level * level - 325 * level + 4440) / 2
    }) as u64
}

pub fn experience_level(total: u32) -> u32 {
    let (mut low, mut high) = (0u32, 100_000u32);
    while low + 1 < high {
        let middle = (low + high) / 2;
        if cost(middle) <= u64::from(total) {
            low = middle;
        } else {
            high = middle;
        }
    }
    low
}

/// Persist whole points, keeping the fraction of a level (rounded down).
pub fn spend_levels(total: u32, amount: u32) -> Option<u32> {
    let level = experience_level(total);
    let next = level.checked_sub(amount)?;
    at_level(total, next)
}

pub fn at_level(total: u32, next: u32) -> Option<u32> {
    if next > experience_level(i32::MAX as u32) {
        return None;
    }
    let level = experience_level(total);
    let partial = u64::from(total) - cost(level);
    let scaled = partial * (cost(next + 1) - cost(next)) / (cost(level + 1) - cost(level));
    u32::try_from(cost(next) + scaled)
        .ok()
        .filter(|n| *n <= i32::MAX as u32)
}

pub(crate) fn experience_bar(total: u32) -> (u32, f32) {
    let low = experience_level(total);
    let progress = (u64::from(total) - cost(low)) as f32 / (cost(low + 1) - cost(low)) as f32;
    (low, progress)
}
pub(crate) fn experience_points(total: u32) -> u32 {
    (u64::from(total) - cost(experience_level(total))) as u32
}
pub(crate) fn set_points(total: u32, points: u32) -> Option<u32> {
    let level = experience_level(total);
    let value = cost(level) + u64::from(points);
    if value >= cost(level + 1) {
        return None;
    }
    u32::try_from(value).ok()
}

pub fn experience_packet(total: u32) -> Vec<u8> {
    let (low, progress) = experience_bar(total);
    let mut out = vec![105];
    out.extend_from_slice(&progress.to_be_bytes());
    zerqon_protocol::codec::put_varint(low as i32, &mut out);
    zerqon_protocol::codec::put_varint(total as i32, &mut out);
    out
}

#[test]
fn anvil_level_debit_matches_xp_boundaries_without_rounding_up() {
    for (level, points) in [
        (0, 0),
        (1, 7),
        (16, 352),
        (17, 394),
        (31, 1507),
        (32, 1628),
        (50, 5345),
    ] {
        assert_eq!(experience_level(points), level);
        assert_eq!(spend_levels(points, level), Some(0));
        assert_eq!(spend_levels(points, level + 1), None);
        assert_eq!(at_level(0, level), Some(points));
    }
    for points in (0..100_000).chain([i32::MAX as u32]) {
        let level = experience_level(points);
        assert_eq!(spend_levels(points, 0), Some(points));
        let debit = level / 2;
        let after = spend_levels(points, debit).unwrap();
        assert_eq!(experience_level(after), level - debit);
    }
    assert_eq!(at_level(0, u32::MAX), None);
}

pub fn advance_cooking(
    menu: &mut OpenMenu,
    epoch: u64,
    tick: u64,
    crafting: &crate::crafting_data::CraftingData,
    catalog: &ItemCatalog,
) -> Result<Vec<zerqon_inventory::ItemStack>> {
    let kind = menu.cooking_kind();
    if kind.is_none() && menu.layout() != MenuLayout::Brewing {
        return Ok(Vec::new());
    }
    let progress = menu.cooking.as_mut().ok_or("Furnace progress is missing")?;
    let ticks = if progress.epoch == epoch && tick.saturating_sub(progress.tick) <= 5 {
        tick.saturating_sub(progress.tick) as u32
    } else {
        1
    };
    let drops = if let Some(kind) = kind {
        progress.advance(
            &mut menu.contents,
            &zerqon_inventory::CookingContext {
                kind,
                book: &crafting.cooking,
                catalog,
                remainders: &crafting.remainders,
            },
            ticks,
        )?
    } else {
        crafting.workstations.brewing.advance(
            catalog,
            &mut menu.contents,
            progress,
            &crafting.remainders,
            ticks,
        )?
    };
    progress.tick = if progress.epoch == epoch {
        progress.tick.max(tick)
    } else {
        tick
    };
    progress.epoch = epoch;
    Ok(drops)
}

pub fn timed_block_state(
    menu: &OpenMenu,
    rules: &zerqon_blocks::Catalog,
    old: u32,
) -> Result<zerqon_blocks::StateId> {
    let old = zerqon_blocks::StateId(old);
    if menu.layout() == MenuLayout::Brewing {
        let filled = |i: usize| {
            if menu.contents[i].is_some() {
                "true"
            } else {
                "false"
            }
        };
        Ok(rules.with_properties(
            old,
            [
                ("has_bottle_0", filled(0)),
                ("has_bottle_1", filled(1)),
                ("has_bottle_2", filled(2)),
            ],
        )?)
    } else {
        let progress = menu.cooking.as_ref().ok_or("missing furnace progress")?;
        Ok(rules.with_properties(
            old,
            [(
                "lit",
                if progress.fuel_left > 0 {
                    "true"
                } else {
                    "false"
                },
            )],
        )?)
    }
}

pub fn storage_positions(menu: Option<&OpenMenu>) -> Vec<([i32; 3], &str)> {
    match menu.map(|menu| &menu.kind) {
        Some(MenuKind::Storage { positions, block }) => positions
            .iter()
            .map(|position| (*position, block.as_str()))
            .collect(),
        Some(MenuKind::EnderChest { position }) => vec![(*position, ENDER_CHEST)],
        _ => Vec::new(),
    }
}

pub fn block_event(position: [i32; 3], block: i32, viewers: usize) -> Vec<u8> {
    let [x, y, z] = position;
    let packed = ((i64::from(x) & 0x3ffffff) << 38)
        | ((i64::from(z) & 0x3ffffff) << 12)
        | (i64::from(y) & 0xfff);
    let mut out = vec![7];
    out.extend_from_slice(&packed.to_be_bytes());
    out.extend_from_slice(&[1, viewers.min(255) as u8]);
    zerqon_protocol::codec::put_varint(block, &mut out);
    out
}

pub fn close_owned(
    record: &mut crate::player_record::PlayerRecord,
    catalog: &ItemCatalog,
    allow_drops: bool,
) -> std::result::Result<Vec<zerqon_inventory::ItemStack>, zerqon_inventory::InventoryError> {
    let policy = zerqon_inventory::InventoryPolicy {
        creative: record.game_mode == crate::game_mode::GameMode::Creative,
        can_interact: true,
        allow_drops,
    };
    let mut candidate = record.clone();
    let mut view = MenuViewState::default();
    let effects = candidate.inventory.close_menu(
        &mut candidate.table,
        &mut view,
        MenuLayout::Crafting,
        catalog,
        policy,
    )?;
    candidate.menu = None;
    *record = candidate;
    Ok(effects.drops)
}

pub fn chunk_key(position: [i32; 3]) -> zerqon_world::ChunkKey {
    zerqon_world::ChunkKey::new(position[0].div_euclid(16), position[2].div_euclid(16))
}

pub fn in_range(position: [i32; 3], player: [f64; 3]) -> bool {
    (-64..320).contains(&position[1])
        && (0..3)
            .map(|axis| (f64::from(position[axis]) + 0.5 - player[axis]).powi(2))
            .sum::<f64>()
            <= 64.0
}

pub fn load_storage(
    menu: &mut OpenMenu,
    chunks: &std::collections::BTreeMap<
        zerqon_world::ChunkKey,
        std::sync::Arc<zerqon_world::Chunk>,
    >,
    world: Uuid,
    imported: bool,
    catalog: &ItemCatalog,
) -> Result<Vec<Slot>> {
    let MenuKind::Storage { positions, block } = &menu.kind else {
        return Ok(Vec::new());
    };
    let mut slots = Vec::with_capacity(positions.len() * 27);
    menu.name = None;
    for position in positions {
        let chunk = chunks
            .get(&chunk_key(*position))
            .ok_or("Container chunk is not loaded")?;
        let payload = chunk.block_entity(
            position[0].rem_euclid(16) as u8,
            position[1],
            position[2].rem_euclid(16) as u8,
        );
        // Every other block gets its record together with its place.
        let late = matches!(block.as_str(), "minecraft:chest" | SHULKER_BOX | CRAFTER);
        if payload.is_none() && late && !imported {
            slots.extend(std::iter::repeat_with(|| None).take(container_slots(block)));
            continue;
        }
        let payload = payload.ok_or(
            "This container has no item record; imported container contents are not available",
        )?;
        let kept = Kept::of(payload);
        menu.closed = kept.closed;
        if menu.name.is_none() {
            menu.name = kept.name;
        }
        let (contents, cooking) =
            decode_container_state(payload, world, *position, block, catalog)?;
        slots.extend(contents);
        menu.cooking = cooking;
    }
    Ok(slots)
}

pub fn valid_blocks(
    menu: &OpenMenu,
    chunks: &std::collections::BTreeMap<
        zerqon_world::ChunkKey,
        std::sync::Arc<zerqon_world::Chunk>,
    >,
    rules: &zerqon_blocks::Catalog,
) -> bool {
    let expected = match &menu.kind {
        MenuKind::Workstation { kind, .. } => kind.block(),
        MenuKind::Stonecutter { .. } => "minecraft:stonecutter",
        MenuKind::Crafting { .. } => "minecraft:crafting_table",
        MenuKind::EnderChest { .. } => ENDER_CHEST,
        MenuKind::Cargo { .. } => return true,
        MenuKind::Storage { block, .. } | MenuKind::Anvil { block, .. } => block,
    };
    menu.positions().iter().all(|position| {
        chunks
            .get(&chunk_key(*position))
            .and_then(|chunk| {
                chunk.get_block(
                    position[0].rem_euclid(16) as u8,
                    position[1],
                    position[2].rem_euclid(16) as u8,
                )
            })
            .and_then(|id| rules.state(zerqon_blocks::StateId(id)).ok())
            .is_some_and(|state| storage_kind(state.key()).unwrap_or(state.key()) == expected)
    })
}
