use crate::{
    Result,
    game_data::GameData,
    player_store::{StoredStack, decode_stack, encode_stack, serialize_payload},
};
use serde::{Deserialize, Serialize};
use uuid::Uuid;
use zerqon_inventory::{ItemCatalog, MenuLayout, MenuViewState, Slot};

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
    // Transient only. The first two persisted player-owned table slots hold
    // the inputs. A preview is never part of a save or a block entity.
    pub rename: Option<String>,
    pub offer: Option<zerqon_inventory::AnvilOffer>,
    pub offer_host: Option<u64>,
}
impl OpenMenu {
    pub fn positions(&self) -> Vec<[i32; 3]> {
        match &self.kind {
            MenuKind::Crafting { position }
            | MenuKind::Workstation { position, .. }
            | MenuKind::Anvil { position, .. }
            | MenuKind::Stonecutter { position, .. } => vec![*position],
            MenuKind::Storage { positions, .. } => positions.clone(),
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
                zerqon_inventory::Workstation::Enchanting => ("minecraft:enchantment", "Enchant"),
                zerqon_inventory::Workstation::Smithing => ("minecraft:smithing", "Upgrade Gear"),
                zerqon_inventory::Workstation::Grindstone => {
                    ("minecraft:grindstone", "Repair & Disenchant")
                }
                zerqon_inventory::Workstation::Loom => ("minecraft:loom", "Loom"),
            },
            MenuKind::Stonecutter { .. } => ("minecraft:stonecutter", "Stonecutter"),
            MenuKind::Anvil { .. } => ("minecraft:anvil", "Repair & Name"),
            MenuKind::Crafting { .. } => ("minecraft:crafting", "Crafting"),
            MenuKind::Storage { positions, block } => {
                if block == "minecraft:brewing_stand" {
                    ("minecraft:brewing_stand", "Brewing Stand")
                } else if block == "minecraft:hopper" {
                    ("minecraft:hopper", "Item Hopper")
                } else if let Some(kind) = zerqon_inventory::CookingKind::from_block(block) {
                    match kind {
                        zerqon_inventory::CookingKind::Furnace => ("minecraft:furnace", "Furnace"),
                        zerqon_inventory::CookingKind::BlastFurnace => {
                            ("minecraft:blast_furnace", "Blast Furnace")
                        }
                        zerqon_inventory::CookingKind::Smoker => ("minecraft:smoker", "Smoker"),
                    }
                } else if positions.len() == 2 {
                    ("minecraft:generic_9x6", "Large Chest")
                } else {
                    (
                        "minecraft:generic_9x3",
                        if block == "minecraft:barrel" {
                            "Barrel"
                        } else {
                            "Chest"
                        },
                    )
                }
            }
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
            title: title.into(),
            rename: None,
            offer: None,
            offer_host: None,
        })
    }
}

pub fn anvil_block(key: &str) -> bool {
    matches!(
        key,
        "minecraft:anvil" | "minecraft:chipped_anvil" | "minecraft:damaged_anvil"
    )
}

pub fn container_block(key: &str) -> bool {
    matches!(
        key,
        "minecraft:chest"
            | "minecraft:trapped_chest"
            | "minecraft:barrel"
            | "minecraft:furnace"
            | "minecraft:blast_furnace"
            | "minecraft:smoker"
            | "minecraft:brewing_stand"
            | "minecraft:hopper"
    )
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
}

pub fn empty_container(world: Uuid, position: [i32; 3], kind: &str) -> Result<Vec<u8>> {
    if world.is_nil() || !container_block(kind) {
        return Err("Invalid container identity".into());
    }
    Ok(serialize_payload(
        &StoredContainer {
            schema: 1,
            world,
            position,
            kind: kind.into(),
            slots: std::iter::repeat_with(|| None)
                .take(container_slots(kind))
                .collect(),
            cooking: if kind == "minecraft:brewing_stand" {
                Some(zerqon_inventory::BrewingBook::initial())
            } else {
                zerqon_inventory::CookingKind::from_block(kind).map(|_| Default::default())
            },
        },
        65536,
    )?)
}

pub fn container_slots(kind: &str) -> usize {
    if matches!(kind, "minecraft:brewing_stand" | "minecraft:hopper") {
        5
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
    catalog: &ItemCatalog,
) -> Result<Vec<u8>> {
    if world.is_nil()
        || !container_block(kind)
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
    Ok(serialize_payload(
        &StoredContainer {
            schema: 1,
            world,
            position,
            kind: kind.into(),
            slots,
            cooking: cooking.cloned(),
        },
        65536,
    )?)
}
pub fn decode_container_state(
    bytes: &[u8],
    world: Uuid,
    position: [i32; 3],
    kind: &str,
    catalog: &ItemCatalog,
) -> Result<(Vec<Slot>, Option<zerqon_inventory::CookingProgress>)> {
    if bytes.len() > 65536 {
        return Err("Container record exceeds limit".into());
    }
    let stored: StoredContainer = serde_json::from_slice(bytes)?;
    if stored.schema != 1
        || stored.world != world
        || stored.position != position
        || stored.kind != kind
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
    crate::packets::text_component(&menu.title, &mut out);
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
    catalog: &ItemCatalog,
) -> Result<Vec<Slot>> {
    let MenuKind::Storage { positions, block } = &menu.kind else {
        return Ok(Vec::new());
    };
    let mut slots = Vec::with_capacity(positions.len() * 27);
    for position in positions {
        let chunk = chunks
            .get(&chunk_key(*position))
            .ok_or("Container chunk is not loaded")?;
        let payload = chunk
            .block_entity(
                position[0].rem_euclid(16) as u8,
                position[1],
                position[2].rem_euclid(16) as u8,
            )
            .ok_or(
                "This container has no item record; imported container contents are not available",
            )?;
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
            .is_some_and(|state| state.key() == expected)
    })
}
