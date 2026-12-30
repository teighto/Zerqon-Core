use crate::{Section, WorldError};
use std::{collections::BTreeMap, sync::Arc};

pub const MIN_Y: i32 = -64;
pub const SECTION_COUNT: usize = 24;
pub const WORLD_HEIGHT: usize = SECTION_COUNT * 16;

#[derive(Clone, Copy, Debug)]
pub struct FlatPalette {
    pub air: u32,
    pub bedrock: u32,
    pub stone: u32,
    pub dirt: u32,
    pub grass: u32,
}

#[derive(Clone, Debug)]
pub struct Chunk {
    pub x: i32,
    pub z: i32,
    pub(crate) sections: [Section; SECTION_COUNT],
    pub(crate) block_entities: BTreeMap<u32, Arc<[u8]>>,
    pub(crate) painted: Option<Arc<crate::PaintedBiomes>>,
}

impl Chunk {
    pub fn flat(x: i32, z: i32, palette: FlatPalette) -> Self {
        let mut sections = std::array::from_fn(|index| {
            Section::uniform(if index < 8 {
                palette.stone
            } else {
                palette.air
            })
        });
        sections[0] = Section::from_fn(|index| {
            if index < 256 {
                palette.bedrock
            } else {
                palette.stone
            }
        });
        sections[7] = Section::from_fn(|index| match index / 256 {
            0..=11 => palette.stone,
            12..=14 => palette.dirt,
            _ => palette.grass,
        });
        Self {
            x,
            z,
            sections,
            block_entities: BTreeMap::new(),
            painted: None,
        }
    }
    pub fn sections(&self) -> &[Section; SECTION_COUNT] {
        &self.sections
    }
    pub fn get_block(&self, x: u8, y: i32, z: u8) -> Option<u32> {
        let (section, index) = coordinates(x, y, z)?;
        self.sections[section].get(index)
    }
    pub fn set_block(&mut self, x: u8, y: i32, z: u8, state: u32) -> Result<u32, WorldError> {
        let (section, index) = coordinates(x, y, z).ok_or(WorldError::OutOfBounds)?;
        self.sections[section].set(index, state)
    }
    pub fn heap_bytes(&self) -> usize {
        self.sections.iter().map(Section::heap_bytes).sum::<usize>()
            + self
                .block_entities
                .values()
                .map(|data| data.len() + 96)
                .sum::<usize>()
            + self
                .painted
                .as_ref()
                .map_or(0, |biomes| biomes.heap_bytes())
    }
    pub fn block_entity(&self, x: u8, y: i32, z: u8) -> Option<&[u8]> {
        let key = entity_key(x, y, z)?;
        self.block_entities.get(&key).map(AsRef::as_ref)
    }
    /// The stored record itself. Every write replaces it, so a kept copy
    /// tells whether the record has changed.
    pub fn shared_block_entity(&self, x: u8, y: i32, z: u8) -> Option<&Arc<[u8]>> {
        self.block_entities.get(&entity_key(x, y, z)?)
    }
    pub fn set_block_entity(
        &mut self,
        x: u8,
        y: i32,
        z: u8,
        data: Option<Vec<u8>>,
    ) -> Result<(), WorldError> {
        let key = entity_key(x, y, z).ok_or(WorldError::OutOfBounds)?;
        if let Some(data) = data {
            if data.is_empty() || data.len() > 65536 {
                return Err(WorldError::TransactionLimit("block entity record"));
            }
            let current = self
                .block_entities
                .values()
                .map(|data| data.len())
                .sum::<usize>();
            let old = self.block_entities.get(&key).map_or(0, |data| data.len());
            if (!self.block_entities.contains_key(&key) && self.block_entities.len() >= 1024)
                || current - old + data.len() > 384 * 1024
            {
                return Err(WorldError::TransactionLimit("chunk block entities"));
            }
            self.block_entities.insert(key, Arc::from(data));
        } else {
            self.block_entities.remove(&key);
        }
        Ok(())
    }
    pub fn block_entities(&self) -> impl Iterator<Item = (u8, i32, u8, &[u8])> {
        self.block_entities.iter().map(|(&key, data)| {
            (
                (key & 15) as u8,
                (key >> 8) as i32 + MIN_Y,
                ((key >> 4) & 15) as u8,
                data.as_ref(),
            )
        })
    }
}

fn entity_key(x: u8, y: i32, z: u8) -> Option<u32> {
    coordinates(x, y, z)?;
    Some(((y - MIN_Y) as u32) << 8 | u32::from(z) << 4 | u32::from(x))
}

fn coordinates(x: u8, y: i32, z: u8) -> Option<(usize, usize)> {
    if x > 15 || z > 15 || !(MIN_Y..MIN_Y + WORLD_HEIGHT as i32).contains(&y) {
        return None;
    }
    let y = (y - MIN_Y) as usize;
    Some((y / 16, (y % 16) * 256 + z as usize * 16 + x as usize))
}
