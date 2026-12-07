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

struct Region {
    height: usize,
    cells: Vec<u8>,
}

impl Region {
    fn index(&self, x: usize, y: usize, z: usize) -> usize {
        (y * WIDTH + z) * WIDTH + x
    }
}

/// `neighbors[dz + 1][dx + 1]` holds the chunk at offset (dx, dz) from the centre.
pub fn compute(neighbors: &[[Option<Arc<Chunk>>; 3]; 3], dimension: Dimension) -> ChunkLight {
    let sections = dimension.section_count();
    let first = dimension.first_section();
    let height = sections * 16;
    let mut region = Region {
        height,
        cells: vec![15; WIDTH * WIDTH * height],
    };
    for (row, chunks) in neighbors.iter().enumerate() {
        for (column, chunk) in chunks.iter().enumerate() {
            let Some(chunk) = chunk else { continue };
            let origin_x = (column as i32 - 1) * 16 + MARGIN;
            let origin_z = (row as i32 - 1) * 16 + MARGIN;
            for (offset, section) in chunk.sections()[first..first + sections].iter().enumerate() {
                let base = offset * 16;
                if let Some(state) = section.uniform_state() {
                    let value = cell(state);
                    for y in 0..16 {
                        for z in 0..16 {
                            let gz = origin_z + z;
                            if !(0..WIDTH as i32).contains(&gz) {
                                continue;
                            }
                            for x in 0..16 {
                                let gx = origin_x + x;
                                if (0..WIDTH as i32).contains(&gx) {
                                    let i = region.index(gx as usize, base + y, gz as usize);
                                    region.cells[i] = value;
                                }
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
                    }
                }
            }
        }
    }
    let sky = dimension.has_skylight().then(|| sky_light(&region));
    let block = block_light(&region);
    ChunkLight {
        sky: sky.map(|sky| pack(&region, &sky, 15)),
        block: pack(&region, &block, 0),
    }
}

fn cell(state: u32) -> u8 {
    let (emission, opacity) = zerqon_blocks::light(state);
    (emission << 4) | opacity
}

fn neighbors(region: &Region, i: usize) -> impl Iterator<Item = (usize, bool)> {
    let x = i % WIDTH;
    let z = (i / WIDTH) % WIDTH;
    let y = i / (WIDTH * WIDTH);
    let layer = WIDTH * WIDTH;
    [
        (x > 0).then(|| (i - 1, false)),
        (x + 1 < WIDTH).then(|| (i + 1, false)),
        (z > 0).then(|| (i - WIDTH, false)),
        (z + 1 < WIDTH).then(|| (i + WIDTH, false)),
        (y > 0).then(|| (i - layer, true)),
        (y + 1 < region.height).then(|| (i + layer, false)),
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
        for (j, down) in neighbors(region, i) {
            let opacity = region.cells[j] & 15;
            if opacity >= 15 {
                continue;
            }
            let next = if sky && down && level == 15 && opacity == 0 {
                15
            } else {
                level.saturating_sub(opacity.max(1))
            };
            if next > light[j] {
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
        for y in (0..region.height).rev() {
            let i = y * layer + column;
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

fn pack(region: &Region, light: &[u8], above: u8) -> Vec<[u8; LAYER]> {
    let sections = region.height / 16;
    let mut out = vec![[0u8; LAYER]; sections + 2];
    out[sections + 1] = [above * 17; LAYER];
    for (section, layer) in out[1..=sections].iter_mut().enumerate() {
        for index in 0..4096 {
            let x = MARGIN as usize + (index & 15);
            let z = MARGIN as usize + ((index >> 4) & 15);
            let y = section * 16 + (index >> 8);
            let value = light[region.index(x, y, z)];
            layer[index / 2] |= value << ((index % 2) * 4);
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
    }
}
