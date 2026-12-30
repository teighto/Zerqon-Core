//! Biomes that somebody has set in a chunk, in cells of four blocks. All other
//! places keep the biome of the generator.
use crate::{Chunk, MIN_Y, SECTION_COUNT, WorldError};
use std::sync::Arc;

/// Four by four cells in each of the layers.
const CELLS: usize = SECTION_COUNT * 4 * 16;
/// As many kinds as one byte can tell apart, besides those of the generator.
const KINDS: usize = 255;
const LONGEST: usize = 255;

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PaintedBiomes {
    names: Vec<Arc<str>>,
    /// Zero stands for the biome of the generator, all others for a name.
    cells: Box<[u8]>,
}

/// The cell of a block. `x` and `z` count from the corner of the chunk.
fn cell(x: u8, y: i32, z: u8) -> Option<usize> {
    let layer = usize::try_from(y - MIN_Y).ok()? / 4;
    let index = layer * 16 + usize::from(z / 4) * 4 + usize::from(x / 4);
    (x < 16 && z < 16 && index < CELLS).then_some(index)
}

impl PaintedBiomes {
    fn empty() -> Self {
        Self {
            names: Vec::new(),
            cells: vec![0; CELLS].into_boxed_slice(),
        }
    }

    pub fn get(&self, x: u8, y: i32, z: u8) -> Option<&str> {
        let kind = usize::from(self.cells[cell(x, y, z)?]);
        Some(self.names.get(kind.checked_sub(1)?)?)
    }

    /// The numbers of all cells: first along x, then z, then upwards. Cells of the
    /// generator and unknown names have none.
    pub fn numbers(&self, number: impl Fn(&str) -> Option<i32>) -> Vec<Option<i32>> {
        let known: Vec<_> = self.names.iter().map(|name| number(name)).collect();
        let kind = |kind: &u8| *known.get(usize::from(*kind).checked_sub(1)?)?;
        self.cells.iter().map(kind).collect()
    }

    fn set(&mut self, index: usize, biome: &str) -> Result<(), WorldError> {
        if biome.is_empty() || biome.len() > LONGEST {
            return Err(WorldError::TransactionLimit("biome name"));
        }
        let known = self.names.iter().position(|name| **name == *biome);
        let kind = match known {
            Some(kind) => kind,
            None if self.names.len() < KINDS => {
                self.names.push(biome.into());
                self.names.len() - 1
            }
            None => return Err(WorldError::TransactionLimit("chunk biomes")),
        };
        self.cells[index] = kind as u8 + 1;
        Ok(())
    }

    pub(crate) fn heap_bytes(&self) -> usize {
        CELLS + self.names.iter().map(|name| name.len() + 32).sum::<usize>()
    }

    pub(crate) fn write(&self, out: &mut Vec<u8>) {
        out.push(self.names.len() as u8);
        for name in &self.names {
            out.push(name.len() as u8);
            out.extend_from_slice(name.as_bytes());
        }
        // The same kind often fills many cells one after another.
        for run in self.cells.chunk_by(|a, b| a == b) {
            out.push(run[0]);
            out.extend_from_slice(&(run.len() as u16).to_le_bytes());
        }
    }

    pub(crate) fn read(
        mut take: impl FnMut(usize) -> Result<Vec<u8>, WorldError>,
    ) -> Result<Self, WorldError> {
        let count = usize::from(take(1)?[0]);
        let mut painted = Self::empty();
        for _ in 0..count {
            let long = usize::from(take(1)?[0]);
            let name = String::from_utf8(take(long)?);
            let name = name.map_err(|_| WorldError::Corrupt("invalid biome name"))?;
            if name.is_empty() {
                return Err(WorldError::Corrupt("invalid biome name"));
            }
            painted.names.push(name.into());
        }
        let mut done = 0;
        while done < CELLS {
            let run = take(3)?;
            let long = usize::from(u16::from_le_bytes([run[1], run[2]]));
            let cells = painted.cells.get_mut(done..done + long);
            let cells = cells.filter(|cells| !cells.is_empty() && usize::from(run[0]) <= count);
            cells
                .ok_or(WorldError::Corrupt("invalid biome cells"))?
                .fill(run[0]);
            done += long;
        }
        Ok(painted)
    }
}

impl Chunk {
    /// The biomes that somebody has set here.
    pub fn painted(&self) -> Option<&Arc<PaintedBiomes>> {
        self.painted.as_ref()
    }

    /// Sets the biome of the cell in which a block lies.
    pub fn paint(&mut self, x: u8, y: i32, z: u8, biome: &str) -> Result<(), WorldError> {
        let index = cell(x, y, z).ok_or(WorldError::OutOfBounds)?;
        let painted = self
            .painted
            .get_or_insert_with(|| Arc::new(PaintedBiomes::empty()));
        Arc::make_mut(painted).set(index, biome)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::FlatPalette;

    #[test]
    fn painted_biomes_survive_storage() {
        let palette = FlatPalette {
            air: 0,
            bedrock: 1,
            stone: 2,
            dirt: 3,
            grass: 4,
        };
        let mut chunk = Chunk::flat(3, -7, palette);
        assert_eq!(
            Chunk::from_bytes(&chunk.to_bytes()).unwrap().painted(),
            None
        );
        chunk.paint(5, 70, 9, "minecraft:desert").unwrap();
        chunk.paint(15, 319, 15, "minecraft:lush_caves").unwrap();
        chunk.paint(0, -64, 0, "minecraft:desert").unwrap();
        assert!(chunk.paint(0, 320, 0, "minecraft:desert").is_err());
        assert!(chunk.paint(0, 0, 0, "").is_err());
        chunk
            .set_block_entity(1, 64, 1, Some(vec![1, 2, 3]))
            .unwrap();
        let again = Chunk::from_bytes(&chunk.to_bytes()).unwrap();
        assert_eq!(again.painted(), chunk.painted());
        assert_eq!(again.block_entity(1, 64, 1), Some(&[1, 2, 3][..]));
        let painted = again.painted().unwrap();
        // The whole cell of four blocks has the biome, its neighbours do not.
        assert_eq!(painted.get(4, 68, 8), Some("minecraft:desert"));
        assert_eq!(painted.get(7, 71, 11), Some("minecraft:desert"));
        assert_eq!(painted.get(8, 71, 11), None);
        assert_eq!(painted.get(4, 72, 8), None);
        assert_eq!(painted.get(12, 316, 12), Some("minecraft:lush_caves"));
        // Damaged data is an error, not a crash.
        let bytes = chunk.to_bytes();
        assert!(Chunk::from_bytes(&bytes[..bytes.len() - 3]).is_err());
    }
}
