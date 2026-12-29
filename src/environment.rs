use crate::players::Surroundings;
use std::{collections::HashMap, sync::Arc};
use zerqon_blocks::{Catalog, StateId};
use zerqon_world::Chunk;

const HALF_WIDTH: f64 = 0.3;
const HEIGHT: f64 = 1.8;
const EYE: f64 = 1.62;
const WATER_SURFACE: f64 = 8.0 / 9.0;

pub(crate) type Columns = HashMap<(i32, i32), Arc<Chunk>>;

fn span(center: f64) -> std::ops::RangeInclusive<i32> {
    (center - HALF_WIDTH + 1.0e-3).floor() as i32..=(center + HALF_WIDTH - 1.0e-3).floor() as i32
}

pub(crate) fn columns([x, _, z]: [f64; 3]) -> impl Iterator<Item = (i32, i32)> {
    let axis = |c| {
        let blocks = span(c);
        blocks.start().div_euclid(16)..=blocks.end().div_euclid(16)
    };
    axis(x).flat_map(move |cx| axis(z).map(move |cz| (cx, cz)))
}

#[test]
fn player_footprint_only_touches_adjacent_columns_at_boundaries() {
    assert_eq!(columns([-0.5, 65., 16.5]).collect::<Vec<_>>(), [(-1, 1)]);
    assert_eq!(
        columns([0., 65., -16.]).collect::<Vec<_>>(),
        [(-1, -2), (-1, -1), (0, -2), (0, -1)]
    );
}

pub fn sample(chunks: &Columns, blocks: &Catalog, xyz: [f64; 3], min_y: i32) -> Surroundings {
    let key = |x: i32, y: i32, z: i32| {
        chunks
            .get(&(x.div_euclid(16), z.div_euclid(16)))
            .and_then(|chunk| chunk.get_block(x.rem_euclid(16) as u8, y, z.rem_euclid(16) as u8))
            .and_then(|id| blocks.state(StateId(id)).ok())
    };
    let water = |x: i32, y: i32, z: i32| {
        key(x, y, z).is_some_and(|state| state.has_fluid() && state.key() != "minecraft:lava")
    };
    let mut around = Surroundings {
        below_world: xyz[1] < f64::from(min_y - 64),
        ..Surroundings::default()
    };
    for x in span(xyz[0]) {
        for z in span(xyz[2]) {
            for y in (xyz[1] + 1.0e-3).floor() as i32..=(xyz[1] + HEIGHT - 1.0e-3).floor() as i32 {
                let Some(state) = key(x, y, z) else {
                    continue;
                };
                match state.key() {
                    "minecraft:lava" => around.in_lava = true,
                    "minecraft:powder_snow" => around.in_powder_snow = true,
                    "minecraft:fire" => around.fire = around.fire.max(1),
                    "minecraft:soul_fire" => around.fire = 2,
                    "minecraft:cactus" => around.cactus = true,
                    _ if state.has_fluid() => around.in_water = true,
                    _ => {}
                }
            }
        }
    }
    let (x, z) = (xyz[0].floor() as i32, xyz[2].floor() as i32);
    let eye = xyz[1] + EYE;
    let eye_y = eye.floor() as i32;
    around.eyes_in_water =
        water(x, eye_y, z) && (eye - f64::from(eye_y) < WATER_SURFACE || water(x, eye_y + 1, z));
    around.in_wall = key(x, eye_y, z).is_some_and(|state| {
        let name = state.key();
        !name.contains("glass")
            && !name.contains("leaves")
            && name != "minecraft:barrier"
            && name != "minecraft:powder_snow"
            && state.collision().is_ok_and(|shapes| {
                shapes
                    == [zerqon_blocks::Aabb {
                        min: [0.0; 3],
                        max: [1.0; 3],
                    }]
            })
    });
    if let Some(floor) = key(x, (xyz[1] - 0.2).floor() as i32, z) {
        around.hot_floor = floor.key() == "minecraft:magma_block";
        around.frost_support = !floor.is_air();
    }
    around
}
