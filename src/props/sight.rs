//! What clients are told about standing entities.
use super::{
    data::{ALIGNMENTS, BILLBOARDS, PARTS, Shape, VIEWS, block, cell_of, floats},
    *,
};
use crate::{
    entity_fields::{self as fields, Field},
    entity_packets,
};
use bytes::Bytes;
use zerqon_blocks::Catalog;
use zerqon_protocol::codec::put_varint;

/// The fields of one entity that differ from what a new one has.
struct Sheet(Vec<u8>);

impl Sheet {
    fn put(&mut self, (index, kind): Field) -> &mut Vec<u8> {
        self.0.push(index);
        put_varint(i32::from(kind), &mut self.0);
        &mut self.0
    }

    fn bits(&mut self, field: Field, bits: u8) {
        self.put(field).push(bits);
    }

    fn number(&mut self, field: Field, value: i32) {
        put_varint(value, self.put(field));
    }

    fn floats(&mut self, field: Field, values: &[f32]) {
        let out = self.put(field);
        for value in values {
            out.extend_from_slice(&value.to_be_bytes());
        }
    }
}

fn pack([x, y, z]: [i32; 3]) -> [u8; 8] {
    let (x, y, z) = (i64::from(x), i64::from(y), i64::from(z));
    ((x & 0x3ff_ffff) << 38 | (z & 0x3ff_ffff) << 12 | y & 0xfff).to_be_bytes()
}

/// What a sheet needs to know besides the entity.
pub(crate) struct Guide<'a> {
    pub items: &'a ItemCatalog,
    pub blocks: &'a Catalog,
    pub data: &'a GameData,
}

impl Prop {
    /// Everything that a client must know about it.
    pub(crate) fn metadata(&self, id: i32, guide: &Guide<'_>) -> Result<Bytes> {
        let mut packet = vec![101];
        put_varint(id, &mut packet);
        let mut sheet = Sheet(packet);
        self.common(&mut sheet)?;
        match self.body {
            Body::Frame | Body::GlowFrame => {
                let item = sheet.put(fields::ITEM_FRAME_ITEM);
                zerqon_inventory::encode_server_stack(&self.slots[0], guide.items, item)?;
                sheet.number(fields::ITEM_FRAME_ROTATION, i32::from(self.turn));
            }
            Body::Painting => {
                let number = guide
                    .data
                    .look(
                        "minecraft:painting_variant",
                        self.variant().trim_start_matches("minecraft:"),
                    )
                    .ok_or("Unknown painting")?;
                // Zero would mean a painting that is described here.
                sheet.number(fields::PAINTING_PAINTING_VARIANT, number + 1);
            }
            Body::Stand => self.stand(&mut sheet)?,
            Body::Crystal => {
                let target = self.extra.get("beam_target").map(cell_of).transpose()?;
                let out = sheet.put(fields::END_CRYSTAL_BEAM_TARGET);
                out.push(u8::from(target.is_some()));
                if let Some(target) = target {
                    out.extend_from_slice(&pack(target));
                }
                let bottom = self.number("ShowBottom", 1.0) != 0.0;
                sheet.bits(fields::END_CRYSTAL_SHOW_BOTTOM, u8::from(bottom));
            }
            Body::Interaction => {
                let [width, height] = self.size();
                sheet.floats(fields::INTERACTION_WIDTH, &[width as f32]);
                sheet.floats(fields::INTERACTION_HEIGHT, &[height as f32]);
                let answers = u8::from(self.flag("response"));
                sheet.bits(fields::INTERACTION_RESPONSE, answers);
            }
            Body::TextDisplay => {
                self.display(&mut sheet)?;
                self.lines(&mut sheet)?;
            }
            Body::BlockDisplay => {
                self.display(&mut sheet)?;
                let state = match self.extra.get("block_state") {
                    Some(state) => block(state, guide.blocks)?,
                    None => guide.blocks.air(),
                };
                sheet.number(fields::BLOCK_DISPLAY_BLOCK_STATE, state.0 as i32);
            }
            Body::ItemDisplay => {
                self.display(&mut sheet)?;
                let item = sheet.put(fields::ITEM_DISPLAY_ITEM_STACK);
                zerqon_inventory::encode_server_stack(&self.slots[0], guide.items, item)?;
                let view = self.word("item_display", &VIEWS);
                sheet.bits(fields::ITEM_DISPLAY_ITEM_DISPLAY, view);
            }
            Body::Marker => {}
        }
        sheet.0.push(255);
        Ok(sheet.0.into())
    }

    fn common(&self, sheet: &mut Sheet) -> Result<()> {
        let mut flags = 0;
        flags |= if self.flag("Invisible") { 0x20 } else { 0 };
        flags |= if self.flag("Glowing") { 0x40 } else { 0 };
        sheet.bits(fields::ENTITY_SHARED_FLAGS, flags);
        let mut text = Vec::new();
        if let Some(name) = self.extra.get("CustomName") {
            zerqon_inventory::encode_text(&name.json(), &mut text)?;
        }
        let out = sheet.put(fields::ENTITY_CUSTOM_NAME);
        out.push(u8::from(!text.is_empty()));
        out.append(&mut text);
        for (field, name) in [
            (fields::ENTITY_CUSTOM_NAME_VISIBLE, "CustomNameVisible"),
            (fields::ENTITY_SILENT, "Silent"),
            (fields::ENTITY_NO_GRAVITY, "NoGravity"),
        ] {
            sheet.bits(field, u8::from(self.flag(name)));
        }
        Ok(())
    }

    fn word(&self, name: &str, words: &[&str]) -> u8 {
        let word = self.extra.get(name).and_then(Nbt::text);
        let index = word.and_then(|word| words.iter().position(|known| *known == word));
        index.unwrap_or(0) as u8
    }

    fn stand(&self, sheet: &mut Sheet) -> Result<()> {
        let flags = [
            ("Small", 1),
            ("ShowArms", 4),
            ("NoBasePlate", 8),
            ("Marker", 16),
        ];
        let flags = flags.iter().filter(|(name, _)| self.flag(name));
        let flags = flags.map(|(_, bit)| bit).sum();
        sheet.bits(fields::ARMOR_STAND_CLIENT_FLAGS, flags);
        let pose = self.extra.get("Pose");
        let parts = [
            fields::ARMOR_STAND_HEAD_POSE,
            fields::ARMOR_STAND_BODY_POSE,
            fields::ARMOR_STAND_LEFT_ARM_POSE,
            fields::ARMOR_STAND_RIGHT_ARM_POSE,
            fields::ARMOR_STAND_LEFT_LEG_POSE,
            fields::ARMOR_STAND_RIGHT_LEG_POSE,
        ];
        for (field, (name, usual)) in parts.into_iter().zip(PARTS) {
            let turns = pose.and_then(|pose| pose.get(name));
            let turns = turns.map_or(Ok(usual), floats)?;
            sheet.floats(field, &turns);
        }
        Ok(())
    }

    fn display(&self, sheet: &mut Sheet) -> Result<()> {
        for (field, name) in [
            (
                fields::DISPLAY_TRANSFORMATION_INTERPOLATION_START_DELTA_TICKS,
                "start_interpolation",
            ),
            (
                fields::DISPLAY_TRANSFORMATION_INTERPOLATION_DURATION,
                "interpolation_duration",
            ),
            (
                fields::DISPLAY_POS_ROT_INTERPOLATION_DURATION,
                "teleport_duration",
            ),
        ] {
            sheet.number(field, self.number(name, 0.0) as i32);
        }
        let shape = Shape::read(self.extra.get("transformation"))?;
        sheet.floats(fields::DISPLAY_TRANSLATION, &shape.shift);
        sheet.floats(fields::DISPLAY_SCALE, &shape.scale);
        sheet.floats(fields::DISPLAY_LEFT_ROTATION, &shape.left);
        sheet.floats(fields::DISPLAY_RIGHT_ROTATION, &shape.right);
        let billboard = self.word("billboard", &BILLBOARDS);
        sheet.bits(fields::DISPLAY_BILLBOARD_RENDER_CONSTRAINTS, billboard);
        let light = self.extra.get("brightness").map_or(-1, |light| {
            let part = |name| light.get(name).and_then(Nbt::number).unwrap_or(0.0) as i32;
            part("block") << 4 | part("sky") << 20
        });
        sheet.number(fields::DISPLAY_BRIGHTNESS_OVERRIDE, light);
        for (field, name, usual) in [
            (fields::DISPLAY_VIEW_RANGE, "view_range", 1.0),
            (fields::DISPLAY_SHADOW_RADIUS, "shadow_radius", 0.0),
            (fields::DISPLAY_SHADOW_STRENGTH, "shadow_strength", 1.0),
            (fields::DISPLAY_WIDTH, "width", 0.0),
            (fields::DISPLAY_HEIGHT, "height", 0.0),
        ] {
            sheet.floats(field, &[self.number(name, usual) as f32]);
        }
        let glow = self.number("glow_color_override", -1.0) as i32;
        sheet.number(fields::DISPLAY_GLOW_COLOR_OVERRIDE, glow);
        Ok(())
    }

    fn lines(&self, sheet: &mut Sheet) -> Result<()> {
        let text = self.extra.get("text").map_or("".into(), Nbt::json);
        let out = sheet.put(fields::TEXT_DISPLAY_TEXT);
        zerqon_inventory::encode_text(&text, out)?;
        let width = self.number("line_width", 200.0) as i32;
        sheet.number(fields::TEXT_DISPLAY_LINE_WIDTH, width);
        let back = self.number("background", f64::from(0x4000_0000)) as i32;
        sheet.number(fields::TEXT_DISPLAY_BACKGROUND_COLOR, back);
        let opacity = self.number("text_opacity", -1.0) as i8 as u8;
        sheet.bits(fields::TEXT_DISPLAY_TEXT_OPACITY, opacity);
        let mut style = 0;
        for (name, bit) in [("shadow", 1), ("see_through", 2), ("default_background", 4)] {
            style |= if self.flag(name) { bit } else { 0 };
        }
        style |= [0, 8, 16][usize::from(self.word("alignment", &ALIGNMENTS))];
        sheet.bits(fields::TEXT_DISPLAY_STYLE_FLAGS, style);
        Ok(())
    }

    /// What a stand wears. Nothing for everything else.
    pub(crate) fn equipment(&self, id: i32, items: &ItemCatalog) -> Result<Option<Bytes>> {
        if self.body != Body::Stand {
            return Ok(None);
        }
        let mut packet = vec![104];
        put_varint(id, &mut packet);
        for (index, stack) in self.slots.iter().enumerate() {
            let more = index + 1 < self.slots.len();
            packet.push(index as u8 | if more { 0x80 } else { 0 });
            zerqon_inventory::encode_server_stack(stack, items, &mut packet)?;
        }
        Ok(Some(packet.into()))
    }

    /// The packets with which it appears.
    pub(crate) fn appear(&self, id: i32, uuid: Uuid, guide: &Guide<'_>) -> Result<Vec<Bytes>> {
        let kind = guide.data.entity_type(self.body.key());
        let kind = kind.ok_or("missing entity type in prepared data")?;
        let (at, side) = if self.body.hangs() {
            (self.cell.map(f64::from), i32::from(self.facing.id()))
        } else {
            (self.position, 0)
        };
        let added = entity_packets::add_still(id, uuid, kind, at, [self.yaw, self.pitch], side)?;
        let mut packets = vec![added.into(), self.metadata(id, guide)?];
        if self.slots.iter().any(Option::is_some) {
            packets.extend(self.equipment(id, guide.items)?);
        }
        Ok(packets)
    }
}
