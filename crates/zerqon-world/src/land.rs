//! The land of new worlds, with every biome of the surface. A seed gives the same
//! land each time, but not the land that the original makes from it.
mod caves;
mod climate;
mod ground;
mod plants;
#[cfg(test)]
mod tests;

pub use caves::Dungeon;
pub use climate::LandBiome;
pub use ground::Material;

use crate::normal::{Wild, value_noise};
use crate::{Chunk, MIN_Y, NormalGenerator, SECTION_VOLUME, Section, Shaping, WORLD_HEIGHT};
use climate::{Column, Strata};
use std::collections::HashMap;
use std::sync::Arc;
use zerqon_blocks::trees::{Part, Tree};

/// The numbers of all blocks and biomes that the land is made of.
#[derive(Debug)]
pub struct LandPalette {
    materials: Vec<u32>,
    /// Every part of every tree.
    trees: Vec<u32>,
    /// All leaves in order.
    leaves: Vec<u32>,
    /// Leaves and wood, to which vines cling.
    crowns: Vec<u32>,
    biomes: Vec<i32>,
}

impl LandPalette {
    /// Looks up everything by name. A property that is not given has its usual value.
    pub fn resolve<E>(
        mut block: impl FnMut(&str, &[(&str, &str)]) -> Result<u32, E>,
        mut biome: impl FnMut(&str) -> Result<i32, E>,
    ) -> Result<Self, E> {
        let materials = Material::ALL.iter().map(|material| {
            let text = material.name();
            let (key, rest) = text.split_once('[').unwrap_or((text, ""));
            let rest = rest.trim_end_matches(']').split(',');
            let properties: Vec<_> = rest.filter_map(|pair| pair.split_once('=')).collect();
            block(&format!("minecraft:{key}"), &properties)
        });
        let materials = materials.collect::<Result<_, _>>()?;
        let parts = Tree::ALL
            .into_iter()
            .flat_map(|tree| Part::all().map(move |part| tree.block(part)));
        let trees = parts.map(|(key, properties)| block(key, &properties));
        let trees: Vec<u32> = trees.collect::<Result<_, _>>()?;
        let kinds: Vec<_> = Part::all().collect();
        let states = |wanted: fn(&Part) -> bool| {
            let all = trees.iter().enumerate();
            let some = all.filter(|(index, _)| wanted(&kinds[index % Part::COUNT]));
            let mut states: Vec<_> = some.map(|(_, &state)| state).collect();
            states.sort_unstable();
            states.dedup();
            states
        };
        let leaves = states(|part| matches!(part, Part::Leaves(_) | Part::Bloom(_)));
        let crowns = states(|part| matches!(part, Part::Leaves(_) | Part::Bloom(_) | Part::Log(_)));
        let biomes = LandBiome::ALL.iter().map(|kind| biome(kind.name()));
        Ok(Self {
            materials,
            trees,
            leaves,
            crowns,
            biomes: biomes.collect::<Result<_, _>>()?,
        })
    }

    pub fn block(&self, material: Material) -> u32 {
        self.materials[material as usize]
    }

    fn part(&self, tree: Tree, part: Part) -> u32 {
        self.trees[tree as usize * Part::COUNT + part.index()]
    }

    fn is_leaf(&self, state: u32) -> bool {
        self.leaves.binary_search(&state).is_ok()
    }

    pub fn biome(&self, biome: LandBiome) -> i32 {
        self.biomes[biome as usize]
    }

    pub fn biomes(&self) -> &[i32] {
        &self.biomes
    }
}

#[derive(Clone, Debug)]
pub struct LandGenerator {
    seed: u64,
    palette: Arc<LandPalette>,
    /// The colours of the badlands, from the bottom up.
    bands: Arc<[Material]>,
}

/// How far from its place a tree or another thing may change blocks.
const REACH: i64 = Tree::REACH as i64 + 1;
const SPAN: usize = 16 + 2 * REACH as usize;

/// A chunk in the making.
struct Canvas<'a> {
    land: &'a LandGenerator,
    shaping: &'a dyn Shaping,
    /// The first block of the chunk.
    origin: [i64; 2],
    /// The land of this chunk and of the blocks around it.
    columns: Vec<Column>,
    blocks: Vec<u32>,
    /// What trees put right beside the chunk.
    edge: HashMap<[i64; 3], u32>,
    /// Lava lakes in the open.
    pools: Vec<[i64; 2]>,
}

impl Canvas<'_> {
    fn column(&self, x: i64, z: i64) -> Option<Column> {
        let dx = usize::try_from(x - self.origin[0] + REACH).ok()?;
        let dz = usize::try_from(z - self.origin[1] + REACH).ok()?;
        (dx < SPAN && dz < SPAN).then(|| self.columns[dz * SPAN + dx])
    }

    fn index(&self, x: i64, y: i32, z: i64) -> Option<usize> {
        let dx = usize::try_from(x - self.origin[0]).ok()?;
        let dz = usize::try_from(z - self.origin[1]).ok()?;
        let dy = usize::try_from(y - MIN_Y).ok()?;
        (dx < 16 && dz < 16 && dy < WORLD_HEIGHT).then_some(dy * 256 + dz * 16 + dx)
    }

    /// Nothing for a block of another chunk.
    fn get(&self, x: i64, y: i32, z: i64) -> Option<u32> {
        self.index(x, y, z).map(|index| self.blocks[index])
    }

    fn is(&self, at: [i64; 3], material: Material) -> bool {
        self.get(at[0], at[1] as i32, at[2]) == Some(self.land.palette.block(material))
    }

    fn put(&mut self, x: i64, y: i32, z: i64, material: Material) {
        self.set(x, y, z, self.land.palette.block(material));
    }

    fn set(&mut self, x: i64, y: i32, z: i64, state: u32) {
        if let Some(index) = self.index(x, y, z) {
            self.blocks[index] = state;
        }
    }

    fn finish(self, chunk_x: i32, chunk_z: i32) -> Chunk {
        let air = self.land.palette.block(Material::Air);
        let blocks = self.blocks;
        let sections = std::array::from_fn(|section| {
            let offset = section * SECTION_VOLUME;
            let states = &blocks[offset..offset + SECTION_VOLUME];
            if states.iter().all(|&state| state == air) {
                Section::uniform(air)
            } else {
                Section::from_fn(|index| states[index])
            }
        });
        Chunk {
            x: chunk_x,
            z: chunk_z,
            sections,
            block_entities: Default::default(),
            painted: None,
        }
    }
}

impl LandGenerator {
    pub fn new(seed: u64, palette: Arc<LandPalette>) -> Self {
        Self {
            seed,
            palette,
            bands: ground::bands(seed).into(),
        }
    }

    pub fn palette(&self) -> &LandPalette {
        &self.palette
    }

    /// The highest solid block of the bare land.
    pub fn surface_height(&self, x: i64, z: i64) -> i32 {
        self.column(x, z).height
    }

    pub fn biome(&self, x: i64, z: i64) -> LandBiome {
        self.climate(x, z).biome()
    }

    pub fn biome_at(&self, x: i64, z: i64) -> i32 {
        self.palette.biome(self.biome(x, z))
    }

    pub fn generate(&self, chunk_x: i32, chunk_z: i32) -> Chunk {
        self.generate_shaped(chunk_x, chunk_z, &Wild)
    }

    pub fn generate_shaped(&self, chunk_x: i32, chunk_z: i32, shaping: &dyn Shaping) -> Chunk {
        let mut canvas = self.canvas(chunk_x, chunk_z, shaping);
        canvas.ground();
        canvas.ores();
        canvas.caves();
        canvas.plants();
        canvas.frost();
        canvas.finish(chunk_x, chunk_z)
    }

    fn canvas<'a>(&'a self, chunk_x: i32, chunk_z: i32, shaping: &'a dyn Shaping) -> Canvas<'a> {
        let origin = [i64::from(chunk_x) * 16, i64::from(chunk_z) * 16];
        let columns = (0..SPAN * SPAN).map(|index| {
            let x = origin[0] - REACH + (index % SPAN) as i64;
            let z = origin[1] - REACH + (index / SPAN) as i64;
            let mut column = self.column(x, z);
            let height = shaping.height(x, z, column.height);
            column.moved = height != column.height;
            column.height = height.clamp(MIN_Y + 8, 300);
            column
        });
        let air = self.palette.block(Material::Air);
        Canvas {
            land: self,
            shaping,
            origin,
            columns: columns.collect(),
            blocks: vec![air; WORLD_HEIGHT * 256],
            edge: HashMap::new(),
            pools: Vec::new(),
        }
    }

    fn noise2(&self, x: i64, z: i64, scale: f64, salt: u64) -> f64 {
        self.noise3(x as f64 / scale, 0.0, z as f64 / scale, salt)
    }

    fn noise3(&self, x: f64, y: f64, z: f64, salt: u64) -> f64 {
        value_noise(self.seed, salt, x, y, z)
    }
}

/// The biomes of a place, from the top of the world to its bottom.
pub struct Layers<'a> {
    top: i32,
    below: Option<(Strata, &'a LandPalette)>,
}

impl Layers<'_> {
    /// The same biome at every height.
    pub fn flat(biome: i32) -> Self {
        Self {
            top: biome,
            below: None,
        }
    }

    pub fn at(&self, y: i32) -> i32 {
        let below = self.below.as_ref();
        let cave = below.and_then(|(strata, palette)| Some(palette.biome(strata.cave(y)?)));
        cave.unwrap_or(self.top)
    }
}

/// The land of the overworld. Worlds keep the generator that they began with.
#[derive(Clone, Debug)]
pub enum Overworld {
    Simple(NormalGenerator),
    Land(LandGenerator),
}

impl Overworld {
    pub fn surface_height(&self, x: i64, z: i64) -> i32 {
        match self {
            Self::Simple(land) => land.surface_height(x, z),
            Self::Land(land) => land.surface_height(x, z),
        }
    }

    pub fn biome_at(&self, x: i64, z: i64) -> i32 {
        match self {
            Self::Simple(land) => land.biome_at(x, z),
            Self::Land(land) => land.biome_at(x, z),
        }
    }

    /// The rooms with spawners that reach into a chunk. Old worlds have none.
    pub fn dungeons(&self, x: i32, z: i32) -> Vec<Dungeon> {
        match self {
            Self::Simple(_) => Vec::new(),
            Self::Land(land) => land.dungeons(x, z),
        }
    }

    /// The biomes of the caves count as well.
    pub fn layers(&self, x: i64, z: i64) -> Layers<'_> {
        match self {
            Self::Simple(land) => Layers::flat(land.biome_at(x, z)),
            Self::Land(land) => Layers {
                top: land.biome_at(x, z),
                below: Some((land.strata(x, z), &land.palette)),
            },
        }
    }

    /// Every biome that this land may have.
    pub fn biomes(&self) -> Vec<i32> {
        match self {
            Self::Simple(land) => land.biomes().to_vec(),
            Self::Land(land) => land.palette.biomes.clone(),
        }
    }

    pub fn generate(&self, x: i32, z: i32) -> Chunk {
        self.generate_shaped(x, z, &Wild)
    }

    pub fn generate_shaped(&self, x: i32, z: i32, shaping: &dyn Shaping) -> Chunk {
        match self {
            Self::Simple(land) => land.generate_shaped(x, z, shaping),
            Self::Land(land) => land.generate_shaped(x, z, shaping),
        }
    }
}
