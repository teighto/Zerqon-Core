//! Entities that only stand or hang where somebody put them: item frames,
//! paintings, armor stands, end crystals, displays and markers. This module
//! knows what they are, what is saved of them and what clients see. The item
//! service owns them, as it owns vehicles.
use crate::{
    Result,
    drop_record::position_chunk,
    game_data::GameData,
    nbt::{Fields, Nbt},
    player_store::{StoredStack, decode_stack, encode_stack, serialize_payload},
};
use serde::{Deserialize, Serialize};
use std::sync::Arc;
use uuid::Uuid;
use zerqon_blocks::{Aabb, Direction};
use zerqon_inventory::{EquipSlot, ItemCatalog, Slot};
use zerqon_world::{DropData, DropKey};

mod data;
mod sight;
pub(crate) use data::Lexicon;
pub(crate) use sight::Guide;
#[cfg(test)]
mod tests;

const MAX_BYTES: usize = 2 * 1024 * 1024;
/// Every record of a prop starts like this, no other record does.
const MARK: &[u8] = b"{\"prop\":";
/// How far the back of a hanging entity is from the middle of its cell.
const DEPTH: f64 = 0.46875;
const THICK: f64 = 0.0625;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Body {
    Frame,
    GlowFrame,
    Painting,
    Stand,
    Crystal,
    TextDisplay,
    BlockDisplay,
    ItemDisplay,
    Interaction,
    Marker,
}

const BODIES: [(Body, &str); 10] = [
    (Body::Frame, "minecraft:item_frame"),
    (Body::GlowFrame, "minecraft:glow_item_frame"),
    (Body::Painting, "minecraft:painting"),
    (Body::Stand, "minecraft:armor_stand"),
    (Body::Crystal, "minecraft:end_crystal"),
    (Body::TextDisplay, "minecraft:text_display"),
    (Body::BlockDisplay, "minecraft:block_display"),
    (Body::ItemDisplay, "minecraft:item_display"),
    (Body::Interaction, "minecraft:interaction"),
    (Body::Marker, "minecraft:marker"),
];

impl Body {
    pub(crate) fn named(key: &str) -> Option<Self> {
        let found = BODIES.iter().find(|(_, name)| *name == key);
        found.map(|(body, _)| *body)
    }

    pub(crate) fn key(self) -> &'static str {
        BODIES[self as usize].1
    }

    /// What players put into the world with the item of the same name.
    pub(crate) fn placeable(self) -> bool {
        self.hangs() || matches!(self, Self::Stand | Self::Crystal)
    }

    pub(crate) fn frame(self) -> bool {
        matches!(self, Self::Frame | Self::GlowFrame)
    }

    pub(crate) fn hangs(self) -> bool {
        self.frame() || self == Self::Painting
    }

    fn display(self) -> bool {
        matches!(
            self,
            Self::TextDisplay | Self::BlockDisplay | Self::ItemDisplay
        )
    }

    fn slots(self) -> usize {
        match self {
            Self::Frame | Self::GlowFrame | Self::ItemDisplay => 1,
            Self::Stand => EQUIPMENT.len(),
            _ => 0,
        }
    }
}

/// The slots of an armor stand in the order of the equipment packet.
pub(crate) const EQUIPMENT: [&str; 6] = ["mainhand", "offhand", "feet", "legs", "chest", "head"];
const MAIN_HAND: usize = 0;

/// The bit of a slot in `DisabledSlots`.
fn filter(slot: usize) -> u32 {
    [0, 5, 1, 2, 3, 4][slot]
}

#[derive(Clone, Debug, PartialEq)]
pub(crate) struct Prop {
    pub body: Body,
    /// The middle of something that hangs, the feet of everything else.
    pub position: [f64; 3],
    pub yaw: f32,
    pub pitch: f32,
    /// The way that a frame or a painting faces.
    pub facing: Direction,
    /// The free cell in which it hangs.
    pub cell: [i32; 3],
    pub slots: Vec<Slot>,
    /// How often the item in a frame was turned.
    pub turn: u8,
    /// Everything else, under the names that the game gives it. Defaults are
    /// left out.
    pub extra: Fields,
    // Only while the server runs.
    pub falling: f64,
    pub burning: u8,
    pub struck: u64,
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Stored {
    // Must stay the first field, see MARK.
    prop: String,
    schema: u32,
    minecraft_version: String,
    world: Uuid,
    id: Uuid,
    position_bits: [u64; 3],
    rotation_bits: [u32; 2],
    #[serde(default, skip_serializing_if = "Option::is_none")]
    hung: Option<([i32; 3], u8)>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    slots: Vec<Option<StoredStack>>,
    #[serde(default)]
    turn: u8,
    extra: Nbt,
}

pub(crate) fn is_prop(data: &[u8]) -> bool {
    data.starts_with(MARK)
}

/// The turn of the head that belongs to a side, and the way it looks up.
fn turned(facing: Direction) -> [f32; 2] {
    match facing {
        Direction::Up => [0.0, -90.0],
        Direction::Down => [0.0, 90.0],
        side => [side.yaw(), 0.0],
    }
}

pub(crate) fn way(side: Direction) -> [i32; 3] {
    match side {
        Direction::Down => [0, -1, 0],
        Direction::Up => [0, 1, 0],
        Direction::North => [0, 0, -1],
        Direction::South => [0, 0, 1],
        Direction::West => [-1, 0, 0],
        Direction::East => [1, 0, 0],
    }
}

impl Prop {
    pub(crate) fn new(body: Body, position: [f64; 3], yaw: f32) -> Self {
        let mut prop = Self {
            body,
            position,
            yaw,
            pitch: 0.0,
            facing: Direction::South,
            cell: position.map(|v| v.floor() as i32),
            slots: vec![None; body.slots()],
            turn: 0,
            extra: Fields::new(),
            falling: 0.0,
            burning: 0,
            struck: 0,
        };
        if body == Body::Painting {
            prop.extra
                .insert("variant".into(), "minecraft:kebab".into());
        }
        if body.hangs() {
            prop.hang([1, 1]);
        }
        prop
    }

    /// Something that hangs in a free cell and faces away from its support.
    pub(crate) fn hung(body: Body, cell: [i32; 3], facing: Direction) -> Self {
        let mut prop = Self::new(body, cell.map(f64::from), 0.0);
        prop.facing = facing;
        prop.hang([1, 1]);
        prop
    }

    /// Puts it against its support. `size` is that of a painting in blocks.
    pub(crate) fn hang(&mut self, size: [i32; 2]) {
        if !self.body.hangs() {
            return;
        }
        let ahead = way(self.facing).map(f64::from);
        let mut middle: [f64; 3] =
            std::array::from_fn(|axis| f64::from(self.cell[axis]) + 0.5 - DEPTH * ahead[axis]);
        if self.body == Body::Painting {
            let [aside, up] = size.map(|size| if size % 2 == 0 { 0.5 } else { 0.0 });
            let left = self.facing.counter_clockwise().unwrap_or(Direction::East);
            let left = way(left).map(f64::from);
            middle[0] += left[0] * aside;
            middle[1] += up;
            middle[2] += left[2] * aside;
        }
        self.position = middle;
        [self.yaw, self.pitch] = turned(self.facing);
    }

    pub(crate) fn encode(
        &self,
        world: Uuid,
        key: DropKey,
        catalog: &ItemCatalog,
    ) -> Result<DropData> {
        let stored = Stored {
            prop: self.body.key().into(),
            schema: 1,
            minecraft_version: "26.3".into(),
            world,
            id: key.uuid,
            position_bits: self.position.map(f64::to_bits),
            rotation_bits: [self.yaw, self.pitch].map(f32::to_bits),
            hung: self.body.hangs().then(|| (self.cell, self.facing.id())),
            slots: self
                .slots
                .iter()
                .map(|slot| encode_stack(slot, catalog))
                .collect::<std::result::Result<_, _>>()?,
            turn: self.turn,
            extra: Nbt::Compound(self.extra.clone()),
        };
        Ok(DropData {
            chunk: position_chunk(self.position)?,
            data: Arc::from(serialize_payload(&stored, MAX_BYTES)?),
        })
    }

    pub(crate) fn decode(
        data: &DropData,
        world: Uuid,
        key: DropKey,
        catalog: &ItemCatalog,
    ) -> Result<Self> {
        if data.data.len() > MAX_BYTES {
            return Err("Record of a standing entity exceeds its limit".into());
        }
        let stored: Stored = serde_json::from_slice(&data.data)?;
        if stored.schema != 1
            || stored.minecraft_version != "26.3"
            || stored.world != world
            || stored.id != key.uuid
        {
            return Err("Identity, schema or Minecraft version of an entity differs".into());
        }
        let body = Body::named(&stored.prop).ok_or("Unknown kind of standing entity")?;
        let position = stored.position_bits.map(f64::from_bits);
        if position_chunk(position)? != data.chunk || stored.slots.len() != body.slots() {
            return Err("Record of a standing entity is broken".into());
        }
        let mut prop = Self::new(body, position, 0.0);
        prop.position = position;
        [prop.yaw, prop.pitch] = stored.rotation_bits.map(f32::from_bits);
        if let Some((cell, facing)) = stored.hung {
            prop.cell = cell;
            prop.facing = Direction::from_id(facing).ok_or("Unknown side")?;
        }
        prop.slots = stored
            .slots
            .into_iter()
            .map(|slot| decode_stack(slot, catalog))
            .collect::<std::result::Result<_, _>>()?;
        prop.turn = stored.turn % 8;
        if let Nbt::Compound(extra) = stored.extra {
            prop.extra = extra;
        }
        Ok(prop)
    }

    pub(crate) fn flag(&self, name: &str) -> bool {
        self.number(name, 0.0) != 0.0
    }

    fn number(&self, name: &str, default: f64) -> f64 {
        let value = self.extra.get(name).and_then(Nbt::number);
        value.filter(|value| value.is_finite()).unwrap_or(default)
    }

    /// Nobody can touch, push or hit it.
    pub(crate) fn untouchable(&self) -> bool {
        self.body.display()
            || self.body == Body::Marker
            || self.body == Body::Stand && self.flag("Marker")
    }

    /// The painting that it shows.
    pub(crate) fn variant(&self) -> &str {
        let variant = self.extra.get("variant").and_then(Nbt::text);
        variant.unwrap_or("minecraft:kebab")
    }

    /// Width and height without a turn.
    pub(crate) fn size(&self) -> [f64; 2] {
        match self.body {
            Body::Stand if self.flag("Marker") => [0.0; 2],
            Body::Stand if self.flag("Small") => [0.25, 0.9875],
            Body::Stand => [0.5, 1.975],
            Body::Crystal => [2.0; 2],
            Body::Frame | Body::GlowFrame | Body::Painting => [0.5; 2],
            Body::Interaction => {
                ["width", "height"].map(|name| self.number(name, 1.0).clamp(0.0, 64.0))
            }
            _ => [0.0; 2],
        }
    }

    pub(crate) fn bounds(&self, data: &GameData) -> Aabb {
        if self.body.hangs() {
            let [wide, high] = match self.body {
                Body::Painting => data.painting(self.variant()).map(f64::from),
                _ => [0.75; 2],
            };
            let deep = way(self.facing).map(|step| step != 0);
            let size = [
                if deep[0] { THICK } else { wide },
                if deep[1] { THICK } else { high },
                if deep[2] { THICK } else { wide },
            ];
            return Aabb {
                min: std::array::from_fn(|axis| self.position[axis] - size[axis] / 2.0),
                max: std::array::from_fn(|axis| self.position[axis] + size[axis] / 2.0),
            };
        }
        let ([x, y, z], [width, height]) = (self.position, self.size());
        let half = width / 2.0;
        Aabb {
            min: [x - half, y, z - half],
            max: [x + half, y + height, z + half],
        }
    }

    /// What a comparator behind its support reads from a frame.
    pub(crate) fn signal(&self) -> Option<u8> {
        self.body.frame().then(|| match self.slots[0] {
            Some(_) => self.turn % 8 + 1,
            None => 0,
        })
    }

    /// Whether a slot of a stand is closed. `how` is 0 for everything, 8 for
    /// taking and 16 for giving.
    fn closed(&self, slot: usize, how: u32) -> bool {
        let closed = self.number("DisabledSlots", 0.0) as i64 as u32;
        let hand = how == 0 && slot < 2 && !self.flag("ShowArms");
        hand || closed & 1 << (filter(slot) + how) != 0
    }

    /// The slot that a click with an empty hand means, by its height.
    fn touched(&self, height: f64) -> usize {
        let small = self.flag("Small");
        let height = if small { height * 2.0 } else { height };
        let pick = |normal: f64, tiny: f64| if small { tiny } else { normal };
        let has = |slot: usize| self.slots[slot].is_some();
        if (0.1..0.1 + pick(0.45, 0.8)).contains(&height) && has(2) {
            2
        } else if (0.9 + pick(0.0, 0.3)..0.9 + pick(0.7, 1.0)).contains(&height) && has(4) {
            4
        } else if (0.4..0.4 + pick(0.8, 1.0)).contains(&height) && has(3) {
            3
        } else if height >= 1.6 && has(5) {
            5
        } else if !has(MAIN_HAND) && has(1) {
            1
        } else {
            MAIN_HAND
        }
    }

    /// Swaps something between a stand and a hand, which it returns as it is
    /// afterwards. Nothing comes back if the click does nothing.
    pub(crate) fn dress(
        &mut self,
        height: f64,
        held: &Slot,
        creative: bool,
        catalog: &ItemCatalog,
    ) -> Result<Option<Slot>> {
        if self.body != Body::Stand || self.flag("Marker") {
            return Ok(None);
        }
        let slot = match held {
            Some(stack) => match catalog.armor(stack.item()).map(|armor| armor.slot) {
                Some(EquipSlot::Head) => 5,
                Some(EquipSlot::Chest) => 4,
                Some(EquipSlot::Legs) => 3,
                Some(EquipSlot::Feet) => 2,
                None if catalog.item(stack.item())?.key == "minecraft:shield" => 1,
                None => MAIN_HAND,
            },
            None => {
                let slot = self.touched(height);
                if self.closed(slot, 0) || self.slots[slot].is_none() {
                    return Ok(None);
                }
                slot
            }
        };
        let old = self.slots[slot].clone();
        let how = if old.is_some() { 8 } else { 16 };
        if self.closed(slot, 0) || self.closed(slot, how) {
            return Ok(None);
        }
        let Some(stack) = held else {
            self.slots[slot] = None;
            return Ok(Some(old));
        };
        let single = stack.with_count(1)?;
        if creative && old.is_none() {
            self.slots[slot] = Some(single);
            return Ok(Some(held.clone()));
        }
        if stack.count() > 1 {
            if old.is_some() {
                return Ok(None);
            }
            self.slots[slot] = Some(single);
            return Ok(Some(Some(stack.with_count(stack.count() - 1)?)));
        }
        self.slots[slot] = Some(single);
        Ok(Some(old))
    }

    /// Puts an item into a frame or turns the one in it. Returns whether the
    /// hand gives an item away, or nothing if the click does nothing.
    pub(crate) fn present(&mut self, held: &Slot) -> Result<Option<bool>> {
        if !self.body.frame() || self.flag("Fixed") {
            return Ok(None);
        }
        if self.slots[0].is_some() {
            self.turn = (self.turn + 1) % 8;
            return Ok(Some(false));
        }
        let Some(stack) = held else {
            return Ok(None);
        };
        self.slots[0] = Some(stack.with_count(1)?);
        Ok(Some(true))
    }
}
