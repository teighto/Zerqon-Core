//! The data of standing entities as `/data` and `/summon` read and write it.
use super::*;
use crate::{
    item_text,
    snbt::{self, show},
};
use zerqon_blocks::{Catalog, StateId};

/// What a field may hold.
#[derive(Clone, Copy)]
enum Form {
    Flag,
    /// With the smallest and the largest value.
    Byte(i8, i8),
    Int(i32, i32),
    Float(f32, f32),
    Text,
    /// One of these words.
    Word(&'static [&'static str]),
    Any,
    /// Turns of the parts of a stand in degrees.
    Pose,
    Cell,
    Brightness,
    Shape,
    Block,
    Painting,
}

const ALL: [(&str, Form); 7] = [
    ("CustomName", Form::Text),
    ("CustomNameVisible", Form::Flag),
    ("Glowing", Form::Flag),
    ("Silent", Form::Flag),
    ("NoGravity", Form::Flag),
    ("Invulnerable", Form::Flag),
    ("data", Form::Any),
];
const FRAME: [(&str, Form); 3] = [
    ("Fixed", Form::Flag),
    ("Invisible", Form::Flag),
    ("ItemDropChance", Form::Float(0.0, 2.0)),
];
const STAND: [(&str, Form); 7] = [
    ("Invisible", Form::Flag),
    ("Small", Form::Flag),
    ("ShowArms", Form::Flag),
    ("NoBasePlate", Form::Flag),
    ("Marker", Form::Flag),
    ("DisabledSlots", Form::Int(i32::MIN, i32::MAX)),
    ("Pose", Form::Pose),
];
const CRYSTAL: [(&str, Form); 2] = [("beam_target", Form::Cell), ("ShowBottom", Form::Flag)];
const INTERACTION: [(&str, Form); 3] = [
    ("width", Form::Float(0.0, 64.0)),
    ("height", Form::Float(0.0, 64.0)),
    ("response", Form::Flag),
];
const DISPLAY: [(&str, Form); 12] = [
    ("transformation", Form::Shape),
    ("billboard", Form::Word(&BILLBOARDS)),
    ("interpolation_duration", Form::Int(0, 1_000_000)),
    ("start_interpolation", Form::Int(-1, 1_000_000)),
    ("teleport_duration", Form::Int(0, 59)),
    ("view_range", Form::Float(0.0, 1024.0)),
    ("shadow_radius", Form::Float(0.0, 64.0)),
    ("shadow_strength", Form::Float(0.0, 64.0)),
    ("width", Form::Float(0.0, 1024.0)),
    ("height", Form::Float(0.0, 1024.0)),
    ("glow_color_override", Form::Int(i32::MIN, i32::MAX)),
    ("brightness", Form::Brightness),
];
const TEXT: [(&str, Form); 8] = [
    ("text", Form::Text),
    ("line_width", Form::Int(0, 1_000_000)),
    ("background", Form::Int(i32::MIN, i32::MAX)),
    ("text_opacity", Form::Byte(i8::MIN, i8::MAX)),
    ("shadow", Form::Flag),
    ("see_through", Form::Flag),
    ("default_background", Form::Flag),
    ("alignment", Form::Word(&ALIGNMENTS)),
];

pub(super) const BILLBOARDS: [&str; 4] = ["fixed", "vertical", "horizontal", "center"];
pub(super) const ALIGNMENTS: [&str; 3] = ["center", "left", "right"];
/// How a display shows its item.
pub(super) const VIEWS: [&str; 10] = [
    "none",
    "thirdperson_lefthand",
    "thirdperson_righthand",
    "firstperson_lefthand",
    "firstperson_righthand",
    "head",
    "gui",
    "ground",
    "fixed",
    "on_shelf",
];
/// The parts of a stand with the turns that they have without a pose.
pub(super) const PARTS: [(&str, [f32; 3]); 6] = [
    ("Head", [0.0; 3]),
    ("Body", [0.0; 3]),
    ("LeftArm", [-10.0, 0.0, -10.0]),
    ("RightArm", [-15.0, 0.0, 10.0]),
    ("LeftLeg", [-1.0, 0.0, -1.0]),
    ("RightLeg", [1.0, 0.0, 1.0]),
];

/// What data of an entity means outside of itself.
pub(crate) struct Lexicon<'a> {
    pub items: &'a ItemCatalog,
    pub blocks: &'a Catalog,
    pub data: &'a GameData,
}

fn number(value: &Nbt) -> Result<f64> {
    let number = value.number().filter(|number| number.is_finite());
    Ok(number.ok_or_else(|| format!("Expected a number, not {}", show(value)))?)
}

pub(super) fn floats<const N: usize>(value: &Nbt) -> Result<[f32; N]> {
    let list = value.items().iter().map(|value| Ok(number(value)? as f32));
    let list: Vec<f32> = list.collect::<Result<_>>()?;
    Ok(list
        .try_into()
        .map_err(|_| format!("Expected {N} numbers"))?)
}

pub(super) fn cell_of(value: &Nbt) -> Result<[i32; 3]> {
    let list = value.items().iter();
    let list = list.map(|value| Ok(number(value)?.floor() as i32));
    let list: Vec<i32> = list.collect::<Result<_>>()?;
    Ok(list.try_into().map_err(|_| "Expected 3 numbers")?)
}

/// A shape is four parts or a matrix. This is the form that clients take.
pub(super) struct Shape {
    pub shift: [f32; 3],
    pub scale: [f32; 3],
    pub left: [f32; 4],
    pub right: [f32; 4],
}

impl Shape {
    pub(super) fn read(value: Option<&Nbt>) -> Result<Self> {
        let mut shape = Self {
            shift: [0.0; 3],
            scale: [1.0; 3],
            left: [0.0, 0.0, 0.0, 1.0],
            right: [0.0, 0.0, 0.0, 1.0],
        };
        let Some(value) = value else {
            return Ok(shape);
        };
        if value.fields().is_none() {
            return Err("A transformation needs its four parts".into());
        }
        if let Some(shift) = value.get("translation") {
            shape.shift = floats(shift)?;
        }
        if let Some(scale) = value.get("scale") {
            shape.scale = floats(scale)?;
        }
        for (name, turn) in [
            ("left_rotation", &mut shape.left),
            ("right_rotation", &mut shape.right),
        ] {
            let Some(value) = value.get(name) else {
                continue;
            };
            *turn = match (value.get("axis"), value.get("angle")) {
                (Some(axis), Some(angle)) => {
                    let axis: [f32; 3] = floats(axis)?;
                    let half = number(angle)? as f32 / 2.0;
                    let [x, y, z] = axis.map(|part| part * half.sin());
                    [x, y, z, half.cos()]
                }
                _ => floats(value)?,
            };
        }
        Ok(shape)
    }

    fn nbt(&self) -> Nbt {
        let list = |values: &[f32]| Nbt::list(values.iter().copied().map(Nbt::Float));
        Nbt::Compound(Fields::from([
            ("translation".into(), list(&self.shift)),
            ("scale".into(), list(&self.scale)),
            ("left_rotation".into(), list(&self.left)),
            ("right_rotation".into(), list(&self.right)),
        ]))
    }
}

/// The number of a block that is written with its name and properties.
pub(super) fn block(value: &Nbt, blocks: &Catalog) -> Result<StateId> {
    let name = value.get("Name").and_then(Nbt::text);
    let name = name.ok_or("A block needs a Name")?;
    let properties = value.get("Properties").and_then(Nbt::fields);
    let properties = properties.into_iter().flatten().map(|(name, value)| {
        let text = value.text().map_or_else(|| show(value), str::to_owned);
        (name.clone(), text)
    });
    let name = if name.contains(':') {
        name.to_owned()
    } else {
        format!("minecraft:{name}")
    };
    Ok(blocks.resolve(&name, &properties.collect())?)
}

impl Form {
    /// The value in the type that the game stores.
    fn fit(self, value: &Nbt, words: &Lexicon<'_>) -> Result<Nbt> {
        Ok(match self {
            Self::Flag => Nbt::Byte(i8::from(number(value)? != 0.0)),
            Self::Byte(low, high) => Nbt::Byte((number(value)? as i64 as i8).clamp(low, high)),
            Self::Int(low, high) => {
                Nbt::Int((number(value)?.floor() as i64 as i32).clamp(low, high))
            }
            Self::Float(low, high) => Nbt::Float((number(value)? as f32).clamp(low, high)),
            Self::Text => {
                // Old commands write the component as text of its own.
                let text = match value.text() {
                    Some(text) if text.starts_with(['{', '[', '"']) => {
                        snbt::parse(text).unwrap_or_else(|_| value.clone())
                    }
                    _ => value.clone(),
                };
                zerqon_inventory::encode_text(&text.json(), &mut Vec::new())?;
                text
            }
            Self::Word(words) => {
                let word = value.text().filter(|word| words.contains(word));
                word.ok_or_else(|| format!("Expected one of: {}", words.join(", ")))?
                    .into()
            }
            Self::Any => value.clone(),
            Self::Pose => {
                let mut pose = Fields::new();
                for (part, turns) in value.fields().ok_or("Expected a compound")? {
                    if !PARTS.iter().any(|(name, _)| name == part) {
                        return Err(format!("A stand has no {part}").into());
                    }
                    let turns = floats::<3>(turns)?.map(|turn| Nbt::Float(turn % 360.0));
                    pose.insert(part.clone(), Nbt::list(turns));
                }
                Nbt::Compound(pose)
            }
            Self::Cell => Nbt::ints(cell_of(value)?),
            Self::Brightness => {
                let part = |name: &str| -> Result<(String, Nbt)> {
                    let light = value.get(name).ok_or("Brightness needs block and sky")?;
                    let light = number(light)?.clamp(0.0, 15.0) as i32;
                    Ok((name.to_owned(), Nbt::Int(light)))
                };
                Nbt::Compound(Fields::from([part("block")?, part("sky")?]))
            }
            Self::Shape => Shape::read(Some(value))?.nbt(),
            Self::Block => {
                let state = words.blocks.state(block(value, words.blocks)?)?;
                let mut fields = Fields::from([("Name".into(), state.key().into())]);
                let properties: Fields = state
                    .properties()
                    .map(|(name, value)| (name.to_owned(), value.into()))
                    .collect();
                if !properties.is_empty() {
                    fields.insert("Properties".into(), Nbt::Compound(properties));
                }
                Nbt::Compound(fields)
            }
            Self::Painting => {
                let name = value.text().ok_or("Expected the name of a painting")?;
                let name = if name.contains(':') {
                    name.to_owned()
                } else {
                    format!("minecraft:{name}")
                };
                if !words.data.has_painting(&name) {
                    return Err(format!("Unknown painting {name}").into());
                }
                Nbt::Text(name)
            }
        })
    }
}

impl Body {
    fn form(self, field: &str) -> Option<Form> {
        let own: &[(&str, Form)] = match self {
            Self::Frame | Self::GlowFrame => &FRAME,
            Self::Painting => &[("variant", Form::Painting)],
            Self::Stand => &STAND,
            Self::Crystal => &CRYSTAL,
            Self::TextDisplay => &TEXT,
            Self::BlockDisplay => &[("block_state", Form::Block)],
            Self::ItemDisplay => &[("item_display", Form::Word(&VIEWS))],
            Self::Interaction => &INTERACTION,
            Self::Marker => &[],
        };
        let shared: &[(&str, Form)] = if self.display() { &DISPLAY } else { &[] };
        let mut forms = own.iter().chain(shared).chain(&ALL);
        forms
            .find(|(name, _)| *name == field)
            .map(|(_, form)| *form)
    }
}

impl Prop {
    /// Everything but the place, the turn, the identity and the tags.
    pub(crate) fn nbt(&self, items: &ItemCatalog) -> Result<Fields> {
        let mut data = self.usual();
        data.extend(self.extra.clone());
        let text = |stack: &zerqon_inventory::ItemStack| item_text::to_nbt(stack, items);
        match self.body {
            Body::Frame | Body::GlowFrame => {
                if let Some(stack) = &self.slots[0] {
                    data.insert("Item".into(), text(stack)?);
                }
                data.insert("ItemRotation".into(), Nbt::Byte(self.turn as i8));
                data.insert("Facing".into(), Nbt::Byte(self.facing.id() as i8));
            }
            Body::Painting => {
                let side = (self.yaw / 90.0).rem_euclid(4.0) as i8;
                data.insert("facing".into(), Nbt::Byte(side));
            }
            Body::Stand => {
                let mut worn = Fields::new();
                for (name, stack) in EQUIPMENT.iter().zip(&self.slots) {
                    if let Some(stack) = stack {
                        worn.insert((*name).into(), text(stack)?);
                    }
                }
                if !worn.is_empty() {
                    data.insert("equipment".into(), Nbt::Compound(worn));
                }
            }
            Body::ItemDisplay => {
                if let Some(stack) = &self.slots[0] {
                    data.insert("item".into(), text(stack)?);
                }
            }
            _ => {}
        }
        if self.body.hangs() {
            data.insert("block_pos".into(), Nbt::ints(self.cell));
        }
        Ok(data)
    }

    /// The values of fields that nobody has set.
    fn usual(&self) -> Fields {
        let own: &[(&str, Nbt)] = match self.body {
            Body::Frame | Body::GlowFrame => &[
                ("Fixed", Nbt::Byte(0)),
                ("Invisible", Nbt::Byte(0)),
                ("ItemDropChance", Nbt::Float(1.0)),
            ],
            Body::Stand => &[
                ("Invisible", Nbt::Byte(0)),
                ("Small", Nbt::Byte(0)),
                ("ShowArms", Nbt::Byte(0)),
                ("NoBasePlate", Nbt::Byte(0)),
                ("Marker", Nbt::Byte(0)),
                ("DisabledSlots", Nbt::Int(0)),
            ],
            Body::Crystal => &[("ShowBottom", Nbt::Byte(1))],
            Body::Interaction => &[
                ("width", Nbt::Float(1.0)),
                ("height", Nbt::Float(1.0)),
                ("response", Nbt::Byte(0)),
            ],
            _ => &[],
        };
        let own = own.iter().cloned();
        let mut usual: Fields = own.map(|(name, value)| (name.to_owned(), value)).collect();
        usual.insert("Invulnerable".into(), Nbt::Byte(0));
        usual
    }

    /// Changes a field, or with nothing gives it back its default.
    pub(crate) fn set(
        &mut self,
        field: &str,
        value: Option<&Nbt>,
        words: &Lexicon<'_>,
    ) -> Result<()> {
        let stack = |value: &Nbt| -> Result<Slot> {
            if value.fields().is_none_or(Fields::is_empty) {
                return Ok(None);
            }
            Ok(Some(item_text::from_nbt(value, words.items)?))
        };
        match (self.body, field) {
            (Body::Frame | Body::GlowFrame, "Item") | (Body::ItemDisplay, "item") => {
                self.slots[0] = value.map(stack).transpose()?.flatten();
            }
            (Body::Frame | Body::GlowFrame, "ItemRotation") => {
                let turn = value.map_or(Ok(0.0), number)?;
                self.turn = (turn as i64).rem_euclid(8) as u8;
            }
            (Body::Frame | Body::GlowFrame, "Facing") => {
                let side = value.map_or(Ok(3.0), number)?;
                self.facing = Direction::from_id(side as u8).ok_or("Unknown side")?;
            }
            (Body::Painting, "facing") => {
                let side = value.map_or(Ok(0.0), number)? as i64;
                let sides = [
                    Direction::South,
                    Direction::West,
                    Direction::North,
                    Direction::East,
                ];
                self.facing = sides[side.rem_euclid(4) as usize];
            }
            (body, "block_pos") if body.hangs() => {
                self.cell = cell_of(value.ok_or("It has to hang somewhere")?)?;
            }
            (Body::Stand, "equipment") => {
                self.slots.fill(None);
                for (name, value) in value.and_then(Nbt::fields).into_iter().flatten() {
                    let slot = EQUIPMENT.iter().position(|slot| slot == name);
                    self.slots[slot.ok_or("Unknown slot")?] = stack(value)?;
                }
            }
            // The type of a stand without a place in the simulation.
            (Body::Stand, "Health" | "Fire" | "Air" | "HurtTime" | "DeathTime" | "attributes")
            | (_, "Motion" | "OnGround" | "fall_distance" | "PortalCooldown") => {}
            _ => {
                let form = self.body.form(field);
                let form = form.ok_or_else(|| {
                    format!("This server cannot change {field} of {}", self.body.key())
                })?;
                match value {
                    Some(value) => {
                        let value = form.fit(value, words)?;
                        self.extra.insert(field.to_owned(), value);
                    }
                    None => {
                        self.extra.remove(field);
                    }
                }
            }
        }
        self.settle(words.data);
        Ok(())
    }

    /// Moves it. What hangs keeps its side and jumps into the nearest cell.
    pub(crate) fn place(&mut self, at: [f64; 3], [yaw, pitch]: [f32; 2], data: &GameData) {
        self.position = at;
        self.cell = at.map(|axis| axis.floor() as i32);
        (self.yaw, self.pitch) = (yaw, pitch);
        self.settle(data);
    }

    /// Takes the place that belongs to its support and size.
    pub(crate) fn settle(&mut self, data: &GameData) {
        let size = match self.body {
            Body::Painting => data.painting(self.variant()),
            _ => [1, 1],
        };
        self.hang(size);
    }
}
