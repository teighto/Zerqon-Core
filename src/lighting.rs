use std::{collections::VecDeque, sync::Arc};
use zerqon_world::{Chunk, Dimension};

const MARGIN: i32 = 15;
const WIDTH: usize = 16 + 2 * MARGIN as usize;
pub const LAYER: usize = 2048;

/// Light of one chunk column: one nibble array per section, including the
/// extra section below and above the dimension's build range.
pub struct ChunkLight {
    pub sky: Option<Vec<[u8; LAYER]>>,
    pub block: Vec<[u8; LAYER]>,
}

impl ChunkLight {
    /// Sky and block light of one block inside the dimension.
    pub(crate) fn at(&self, dimension: Dimension, [x, y, z]: [i32; 3]) -> [u8; 2] {
        let height = y - dimension.min_y();
        // The first layer lies below the world.
        let section = (height >> 4) + 1;
        let index = ((height & 15) << 8 | (z & 15) << 4 | (x & 15)) as usize;
        let nibble = |layers: &[[u8; LAYER]]| {
            usize::try_from(section)
                .ok()
                .and_then(|section| layers.get(section))
                .map_or(0, |layer| layer[index / 2] >> (index % 2 * 4) & 15)
        };
        [self.sky.as_deref().map_or(0, nibble), nibble(&self.block)]
    }
}

#[derive(Clone, Copy, Default, PartialEq, Eq, Debug)]
pub(crate) struct LightMask {
    pub sky: u64,
    pub block: u64,
}

impl LightMask {
    pub(crate) fn full(dimension: Dimension) -> Self {
        let all = (1 << (dimension.section_count() + 2)) - 1;
        Self {
            sky: all,
            block: all,
        }
    }

    pub(crate) fn merge(&mut self, other: Self) {
        self.sky |= other.sky;
        self.block |= other.block;
    }
}

/// A direct sky column can change down to the build floor. All other
/// propagation loses at least one level per step, in any direction.
pub(crate) fn affected(
    dimension: Dimension,
    [x, y, z]: [i32; 3],
    old: u32,
    new: u32,
    mut mark: impl FnMut((i32, i32), LightMask),
) {
    let (emission, opacity) = zerqon_blocks::light(old);
    let (next_emission, next_opacity) = zerqon_blocks::light(new);
    let transmission_changed = opacity != next_opacity
        || zerqon_blocks::light_profile(old) != zerqon_blocks::light_profile(new);
    if !dimension.contains_y(y) || (emission == next_emission && !transmission_changed) {
        return;
    }
    let sky = dimension.has_skylight() && transmission_changed;
    let range = if transmission_changed {
        14
    } else {
        i32::from(emission.max(next_emission)) - 1
    };
    let y = y - dimension.min_y();
    let distance = |pos: i32, offset: i32| {
        let local = pos.rem_euclid(16);
        match offset {
            -1 => local + 1,
            1 => 16 - local,
            _ => 0,
        }
    };
    for dx in [0, -1, 1] {
        for dz in [0, -1, 1] {
            let vertical = range - distance(x, dx) - distance(z, dz);
            if vertical < 0 {
                continue;
            }
            let bottom = 1 + (y - vertical).max(0) / 16;
            let top = 1 + (y + vertical).min(dimension.height() as i32 - 1) / 16;
            let below_top = (1_u64 << (top + 1)) - 1;
            mark(
                (x.div_euclid(16) + dx, z.div_euclid(16) + dz),
                LightMask {
                    sky: if sky { below_top & !1 } else { 0 },
                    block: below_top & (u64::MAX << bottom),
                },
            );
        }
    }
}

struct Region {
    height: usize,
    cells: Vec<u8>,
    profiles: Option<Vec<u8>>,
}

impl Region {
    fn index(&self, x: usize, y: usize, z: usize) -> usize {
        (y * WIDTH + z) * WIDTH + x
    }

    fn profiles(&mut self) -> &mut [u8] {
        self.profiles
            .get_or_insert_with(|| vec![0; self.cells.len()])
    }

    fn blocked(&self, from: usize, to: usize, direction: usize) -> bool {
        if let Some(profiles) = &self.profiles {
            let source = profiles[from];
            let destination = profiles[to];
            return (source | destination) != 0
                && zerqon_blocks::light_barriers(source, destination) & (1 << direction) != 0;
        }
        false
    }
}

/// `neighbors[dz + 1][dx + 1]` holds the chunk at offset (dx, dz) from the centre.
pub fn compute(neighbors: &[[Option<Arc<Chunk>>; 3]; 3], dimension: Dimension) -> ChunkLight {
    compute_masked(neighbors, dimension, LightMask::full(dimension))
}

pub(crate) fn compute_masked(
    neighbors: &[[Option<Arc<Chunk>>; 3]; 3],
    dimension: Dimension,
    mask: LightMask,
) -> ChunkLight {
    let sections = dimension.section_count();
    let include_sky = dimension.has_skylight() && mask.sky != 0;
    // A one-section halo covers the maximum 14-block reach of adjacent sources.
    let (start, end) = if include_sky || mask.block == 0 {
        (0, sections)
    } else {
        (
            (mask.block.trailing_zeros() as usize).saturating_sub(2),
            ((u64::BITS - mask.block.leading_zeros()) as usize).min(sections),
        )
    };
    let first = dimension.first_section() + start;
    let height = (end - start) * 16;
    let mut region = Region {
        height,
        cells: vec![15; WIDTH * WIDTH * height],
        profiles: None,
    };
    for (row, chunks) in neighbors.iter().enumerate() {
        for (column, chunk) in chunks.iter().enumerate() {
            let Some(chunk) = chunk else { continue };
            let origin_x = (column as i32 - 1) * 16 + MARGIN;
            let origin_z = (row as i32 - 1) * 16 + MARGIN;
            let x0 = origin_x.max(0) as usize;
            let x1 = (origin_x + 16).min(WIDTH as i32) as usize;
            let z0 = origin_z.max(0) as usize;
            let z1 = (origin_z + 16).min(WIDTH as i32) as usize;
            for (offset, section) in chunk.sections()[first..first + end - start]
                .iter()
                .enumerate()
            {
                let base = offset * 16;
                if let Some(state) = section.uniform_state() {
                    let value = cell(state);
                    let profile = zerqon_blocks::light_profile(state);
                    for y in 0..16 {
                        for gz in z0..z1 {
                            let i = region.index(x0, base + y, gz);
                            region.cells[i..i + (x1 - x0)].fill(value);
                            if profile != 0 {
                                region.profiles()[i..i + (x1 - x0)].fill(profile);
                            }
                        }
                    }
                    continue;
                }
                for (index, state) in section.iter().enumerate() {
                    let gx = origin_x + (index & 15) as i32;
                    let gz = origin_z + ((index >> 4) & 15) as i32;
                    if (0..WIDTH as i32).contains(&gx) && (0..WIDTH as i32).contains(&gz) {
                        let i = region.index(gx as usize, base + (index >> 8), gz as usize);
                        region.cells[i] = cell(state);
                        let profile = zerqon_blocks::light_profile(state);
                        if profile != 0 {
                            region.profiles()[i] = profile;
                        }
                    }
                }
            }
        }
    }
    let sky = include_sky.then(|| pack(&region, &sky_light(&region), 15, sections, 0, mask.sky));
    ChunkLight {
        sky,
        block: pack(
            &region,
            &block_light(&region),
            0,
            sections,
            start,
            mask.block,
        ),
    }
}

fn cell(state: u32) -> u8 {
    let (emission, opacity) = zerqon_blocks::light(state);
    (emission << 4) | opacity
}

const DOWN: usize = 4;

fn neighbors(region: &Region, i: usize) -> impl Iterator<Item = (usize, usize)> {
    let x = i % WIDTH;
    let z = (i / WIDTH) % WIDTH;
    let y = i / (WIDTH * WIDTH);
    let layer = WIDTH * WIDTH;
    [
        (x > 0).then(|| (i - 1, 0)),
        (x + 1 < WIDTH).then(|| (i + 1, 1)),
        (z > 0).then(|| (i - WIDTH, 2)),
        (z + 1 < WIDTH).then(|| (i + WIDTH, 3)),
        (y > 0).then(|| (i - layer, DOWN)),
        (y + 1 < region.height).then(|| (i + layer, 5)),
    ]
    .into_iter()
    .flatten()
}

fn spread(region: &Region, light: &mut [u8], mut queue: VecDeque<usize>, sky: bool) {
    while let Some(i) = queue.pop_front() {
        let level = light[i];
        if level <= 1 {
            continue;
        }
        for (j, direction) in neighbors(region, i) {
            let opacity = region.cells[j] & 15;
            if opacity >= 15 {
                continue;
            }
            let next = if sky && direction == DOWN && level == 15 && opacity == 0 {
                15
            } else {
                level.saturating_sub(opacity.max(1))
            };
            if next > light[j] && !region.blocked(i, j, direction) {
                light[j] = next;
                queue.push_back(j);
            }
        }
    }
}

fn sky_light(region: &Region) -> Vec<u8> {
    let layer = WIDTH * WIDTH;
    let mut light = vec![0u8; region.cells.len()];
    let mut full = vec![region.height; layer];
    for (column, top) in full.iter_mut().enumerate() {
        let mut level = 15u8;
        let mut above = 0;
        for y in (0..region.height).rev() {
            let i = y * layer + column;
            if let Some(profiles) = &region.profiles {
                let here = profiles[i];
                if (above | here) != 0
                    && zerqon_blocks::light_barriers(above, here) & (1 << DOWN) != 0
                {
                    break;
                }
                above = here;
            }
            let opacity = region.cells[i] & 15;
            if !(level == 15 && opacity == 0) {
                level = level.saturating_sub(opacity.max(1));
            }
            if level == 0 {
                break;
            }
            light[i] = level;
            if level == 15 {
                *top = y;
            }
        }
    }
    let mut queue = VecDeque::new();
    for z in 0..WIDTH {
        for x in 0..WIDTH {
            let column = z * WIDTH + x;
            let mut highest = full[column];
            for (dx, dz) in [(-1i32, 0i32), (1, 0), (0, -1), (0, 1)] {
                let (nx, nz) = (x as i32 + dx, z as i32 + dz);
                if (0..WIDTH as i32).contains(&nx) && (0..WIDTH as i32).contains(&nz) {
                    highest = highest.max(full[nz as usize * WIDTH + nx as usize]);
                }
            }
            let top = highest.min(region.height);
            for y in 0..top {
                let i = y * layer + column;
                if light[i] > 1 {
                    queue.push_back(i);
                }
            }
        }
    }
    spread(region, &mut light, queue, true);
    light
}

fn block_light(region: &Region) -> Vec<u8> {
    let mut light = vec![0u8; region.cells.len()];
    let mut queue = VecDeque::new();
    for (i, value) in region.cells.iter().enumerate() {
        let emission = value >> 4;
        if emission > 0 {
            light[i] = emission;
            queue.push_back(i);
        }
    }
    spread(region, &mut light, queue, false);
    light
}

fn pack(
    region: &Region,
    light: &[u8],
    above: u8,
    sections: usize,
    start: usize,
    mask: u64,
) -> Vec<[u8; LAYER]> {
    let mut out = vec![[0u8; LAYER]; sections + 2];
    out[sections + 1] = [above * 17; LAYER];
    for (section, layer) in out[start + 1..=start + region.height / 16]
        .iter_mut()
        .enumerate()
    {
        if mask & (1 << (start + section + 1)) == 0 {
            continue;
        }
        for (row, bytes) in layer.chunks_exact_mut(8).enumerate() {
            let i = region.index(
                MARGIN as usize,
                section * 16 + row / 16,
                MARGIN as usize + row % 16,
            );
            for (byte, pair) in bytes.iter_mut().zip(light[i..i + 16].chunks_exact(2)) {
                *byte = pair[0] | (pair[1] << 4);
            }
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use zerqon_world::{FlatPalette, MIN_Y, SECTION_COUNT};

    fn level(layers: &[[u8; LAYER]], x: usize, y: i32, z: usize) -> u8 {
        let section = ((y - MIN_Y) / 16) as usize + 1;
        let index = (((y - MIN_Y) % 16) as usize) * 256 + z * 16 + x;
        (layers[section][index / 2] >> ((index % 2) * 4)) & 15
    }

    #[test]
    fn torch_lights_surroundings_and_roof_casts_shadow() {
        let blocks = zerqon_blocks::Catalog::embedded().unwrap();
        let state = |key: &str| blocks.resolve(key, &Default::default()).unwrap().0;
        let palette = FlatPalette {
            air: state("minecraft:air"),
            bedrock: state("minecraft:bedrock"),
            dirt: state("minecraft:dirt"),
            grass: state("minecraft:grass_block"),
            stone: state("minecraft:stone"),
        };
        let mut chunk = Chunk::flat(0, 0, palette);
        let stone = state("minecraft:stone");
        for x in 0..16u8 {
            for z in 0..8u8 {
                chunk.set_block(x, 70, z, stone).unwrap();
            }
        }
        chunk
            .set_block(8, 80, 12, state("minecraft:torch"))
            .unwrap();
        let center = Some(Arc::new(chunk));
        let grid = [[None, None, None], [None, center, None], [None, None, None]];
        let light = compute(&grid, Dimension::Overworld);
        let sky = light.sky.as_ref().unwrap();
        assert_eq!(sky.len(), SECTION_COUNT + 2);
        assert_eq!(level(sky, 8, 100, 12), 15);
        let shaded = level(sky, 8, 65, 2);
        assert!(shaded < 15 && shaded > 0, "roof shadow {shaded}");
        assert_eq!(level(sky, 8, 65, 12), 15);
        assert_eq!(level(&light.block, 8, 80, 12), 14);
        assert_eq!(level(&light.block, 8, 81, 12), 13);
        assert_eq!(level(&light.block, 8, 80, 4), 6);
        assert_eq!(level(&light.block, 8, 62, 12), 0);
        assert_eq!(level(sky, 8, 62, 12), 0);
        assert_eq!(shaded, 9);
    }

    #[test]
    fn slab_faces_block_vertical_shafts_and_complementary_half_blocks() {
        let blocks = zerqon_blocks::Catalog::embedded().unwrap();
        let state = |key| blocks.resolve(key, &Default::default()).unwrap().0;
        let palette = FlatPalette {
            air: state("minecraft:air"),
            bedrock: state("minecraft:bedrock"),
            dirt: state("minecraft:dirt"),
            grass: state("minecraft:grass_block"),
            stone: state("minecraft:stone"),
        };
        let bottom = state("minecraft:stone_slab");
        let top = blocks
            .with_properties(zerqon_blocks::StateId(bottom), [("type", "top")])
            .unwrap()
            .0;
        let torch = state("minecraft:torch");
        let mut center = Chunk::flat(0, 0, palette);
        for y in 64..80 {
            for (x, z) in [(7, 8), (9, 8), (8, 7), (8, 9)] {
                center.set_block(x, y, z, palette.stone).unwrap();
            }
        }
        center.set_block(8, 80, 8, bottom).unwrap();
        center.set_block(8, 81, 8, torch).unwrap();
        for x in 7..=10 {
            for (y, z) in [(99, 3), (101, 3), (100, 2), (100, 4)] {
                center.set_block(x, y, z, palette.stone).unwrap();
            }
        }
        center.set_block(7, 100, 3, torch).unwrap();
        center.set_block(8, 100, 3, bottom).unwrap();
        center.set_block(9, 100, 3, top).unwrap();
        center.set_block(10, 100, 3, palette.stone).unwrap();
        let grid = [
            [None, None, None],
            [None, Some(Arc::new(center)), None],
            [None, None, None],
        ];
        let light = compute(&grid, Dimension::Overworld);
        let sky = light.sky.as_ref().unwrap();
        assert_eq!(level(sky, 8, 80, 8), 15);
        assert_eq!(level(sky, 8, 79, 8), 0);
        assert_eq!(level(&light.block, 8, 79, 8), 0);
        assert_eq!(level(&light.block, 8, 100, 3), 13);
        assert_eq!(level(&light.block, 9, 100, 3), 0);
        let mut local = LightMask::default();
        affected(
            Dimension::Overworld,
            [8, 80, 8],
            bottom,
            top,
            |column, mask| {
                if column == (0, 0) {
                    local = mask;
                }
            },
        );
        assert_ne!(
            local.sky & 2,
            0,
            "flipping a slab can change the entire shaft"
        );
    }

    #[test]
    fn masks_cover_the_sky_column_and_only_reachable_neighbors() {
        let blocks = zerqon_blocks::Catalog::embedded().unwrap();
        let state = |key| blocks.resolve(key, &Default::default()).unwrap().0;
        let air = state("minecraft:air");
        let stone = state("minecraft:stone");
        let glass = state("minecraft:glass");
        let mut columns = std::collections::BTreeMap::new();
        affected(Dimension::Overworld, [-1, 319, -1], glass, air, |_, _| {
            panic!("equal light properties must not trigger propagation")
        });
        affected(
            Dimension::Overworld,
            [-1, 319, -1],
            stone,
            air,
            |key, mask| {
                columns.insert(key, mask);
            },
        );
        assert_eq!(columns.len(), 4);
        assert_eq!(columns[&(0, 0)].sky, (1 << 25) - 2);
        assert_eq!(columns[&(-1, -1)].block, 1 << 24);
        columns.clear();
        affected(Dimension::Nether, [8, 0, 8], air, stone, |key, mask| {
            columns.insert(key, mask);
        });
        assert_eq!(columns.len(), 5);
        assert!(
            columns
                .values()
                .all(|value| value.sky == 0 && value.block == 2)
        );
    }

    #[test]
    fn partial_relight_matches_full_computation_including_halo_sources() {
        let blocks = zerqon_blocks::Catalog::embedded().unwrap();
        let state = |key| blocks.resolve(key, &Default::default()).unwrap().0;
        let air = state("minecraft:air");
        let palette = FlatPalette {
            air,
            bedrock: air,
            dirt: air,
            grass: air,
            stone: air,
        };
        let torch = state("minecraft:torch");
        let mut center = Chunk::flat(0, 0, palette);
        center.set_block(1, 79, 2, torch).unwrap();
        center.set_block(12, 63, 13, torch).unwrap();
        center.set_block(6, 96, 9, torch).unwrap();
        center
            .set_block(3, 83, 4, state("minecraft:glass"))
            .unwrap();
        center
            .set_block(2, 83, 4, state("minecraft:oak_leaves"))
            .unwrap();
        let grid = [
            [None, None, None],
            [None, Some(Arc::new(center)), None],
            [None, None, None],
        ];
        for dimension in Dimension::ALL {
            let full = compute(&grid, dimension);
            assert_eq!(full.block.len(), dimension.section_count() + 2);
            assert_eq!(full.sky.is_some(), dimension != Dimension::Nether);
            if let Some(sky) = &full.sky {
                let offset = dimension.min_y() - MIN_Y;
                assert_eq!(level(sky, 2, 83 - offset, 4), 14);
                assert_eq!(level(sky, 3, 83 - offset, 4), 15);
                assert!(sky.last().unwrap().iter().all(|&b| b == 255));
            }
            let mut mask = LightMask::default();
            affected(dimension, [1, 79, 2], air, torch, |key, update| {
                if key == (0, 0) {
                    mask = update;
                }
            });
            let update = compute_masked(&grid, dimension, mask);
            assert!(update.sky.is_none());
            assert_eq!(mask.block.count_ones(), 2);
            for (section, layer) in update.block.iter().enumerate() {
                if mask.block & (1 << section) != 0 {
                    assert_eq!(*layer, full.block[section]);
                }
            }
        }
    }
}

#[cfg(test)]
mod timing {
    use super::*;

    #[test]
    #[ignore = "timing probe"]
    fn light_cost_for_terrain_with_overhangs() {
        let blocks = zerqon_blocks::Catalog::embedded().unwrap();
        let state = |key: &str| blocks.resolve(key, &Default::default()).unwrap().0;
        let palette = zerqon_world::FlatPalette {
            air: state("minecraft:air"),
            bedrock: state("minecraft:bedrock"),
            dirt: state("minecraft:dirt"),
            grass: state("minecraft:grass_block"),
            stone: state("minecraft:stone"),
        };
        let leaves = state("minecraft:oak_leaves");
        let grid: [[Option<Arc<Chunk>>; 3]; 3] = std::array::from_fn(|row| {
            std::array::from_fn(|column| {
                let mut chunk = Chunk::flat(column as i32, row as i32, palette);
                for x in 0..16u8 {
                    for z in 0..16u8 {
                        let top = 64 + ((x as i32 * 7 + z as i32 * 13 + row as i32 * 5) % 20);
                        for y in 64..top {
                            chunk
                                .set_block(
                                    x,
                                    y,
                                    z,
                                    if (x + z) % 3 == 0 {
                                        leaves
                                    } else {
                                        palette.stone
                                    },
                                )
                                .unwrap();
                        }
                        if (x * z) % 5 == 0 {
                            chunk.set_block(x, 62, z, palette.air).unwrap();
                        }
                    }
                }
                Some(Arc::new(chunk))
            })
        });
        let start = std::time::Instant::now();
        for _ in 0..20 {
            std::hint::black_box(compute(&grid, Dimension::Overworld));
        }
        eprintln!("light per chunk: {:?}", start.elapsed() / 20);
        let mut grid = grid;
        let torch = state("minecraft:torch");
        Arc::make_mut(grid[1][1].as_mut().unwrap())
            .set_block(8, 95, 8, torch)
            .unwrap();
        let mut mask = LightMask::default();
        affected(
            Dimension::Overworld,
            [8, 95, 8],
            palette.air,
            torch,
            |column, update| {
                if column == (0, 0) {
                    mask = update;
                }
            },
        );
        let start = std::time::Instant::now();
        for _ in 0..20 {
            std::hint::black_box(compute_masked(&grid, Dimension::Overworld, mask));
        }
        eprintln!("torch update per chunk: {:?}", start.elapsed() / 20);
    }
}
