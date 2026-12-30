//! What a vehicle asks of the land around it.
use std::{collections::HashMap, sync::Arc};
use zerqon_blocks::{Aabb, Catalog, Position, State, StateId};
use zerqon_world::{Chunk, Dimension};

pub(crate) struct Ground {
    pub chunks: Arc<HashMap<(i32, i32), Arc<Chunk>>>,
    pub blocks: Arc<Catalog>,
    pub dimension: Dimension,
}

const MAX_SHAPES: usize = 4096;

impl Ground {
    pub(crate) fn floor(&self) -> i32 {
        self.dimension.min_y()
    }

    pub(crate) fn loaded(&self, [x, _, z]: [f64; 3]) -> bool {
        let column = |v: f64| (v.floor() as i32).div_euclid(16);
        self.chunks.contains_key(&(column(x), column(z)))
    }

    pub(crate) fn block(&self, [x, y, z]: [i32; 3]) -> Option<State<'_>> {
        if !self.dimension.contains_y(y) {
            return self.blocks.state(self.blocks.air()).ok();
        }
        let id = self
            .chunks
            .get(&(x.div_euclid(16), z.div_euclid(16)))?
            .get_block(x.rem_euclid(16) as u8, y, z.rem_euclid(16) as u8)?;
        self.blocks.state(StateId(id)).ok()
    }

    pub(crate) fn rail(&self, at: [i32; 3]) -> Option<State<'_>> {
        self.block(at).filter(|state| state.tagged("rails"))
    }

    /// The cell of a cart, or the rail right below it.
    pub(crate) fn rail_cell(&self, position: [f64; 3]) -> [i32; 3] {
        let [x, y, z] = position.map(|v| v.floor() as i32);
        let below = [x, y - 1, z];
        if self.rail(below).is_some() {
            below
        } else {
            [x, y, z]
        }
    }

    /// The height of the water in a cell, with whether it is a source.
    pub(crate) fn water(&self, at @ [x, y, z]: [i32; 3]) -> Option<(f64, bool)> {
        let state = self.block(at)?;
        if !state.has_fluid() || state.key() == "minecraft:lava" {
            return None;
        }
        let level = match state.key() {
            "minecraft:water" => state.property("level")?.parse::<u8>().ok()?,
            _ => 0,
        };
        let above = self
            .block([x, y + 1, z])
            .is_some_and(|above| above.has_fluid() && above.key() != "minecraft:lava");
        let height = if above {
            1.0
        } else {
            f64::from(if level >= 8 { 8 } else { 8 - level }) / 9.0
        };
        Some((height, level == 0))
    }

    pub(crate) fn cells(bounds: Aabb) -> impl Iterator<Item = [i32; 3]> {
        let low = bounds.min.map(|v| v.floor() as i32);
        let high = bounds.max.map(|v| v.ceil() as i32);
        (low[0]..high[0]).flat_map(move |x| {
            (low[1]..high[1]).flat_map(move |y| (low[2]..high[2]).map(move |z| [x, y, z]))
        })
    }

    pub(crate) fn wet(&self, bounds: Aabb) -> bool {
        Self::cells(bounds).any(|at| {
            self.water(at)
                .is_some_and(|(height, _)| f64::from(at[1]) + height > bounds.min[1] + 0.001)
        })
    }

    pub(crate) fn lava(&self, bounds: Aabb) -> bool {
        Self::cells(bounds).any(|at| {
            self.block(at)
                .is_some_and(|state| state.key() == "minecraft:lava")
        })
    }

    /// Every solid part that a body moving like this could touch. Returns false
    /// where the land is not loaded.
    pub(crate) fn collect(&self, bounds: Aabb, by: [f64; 3], shapes: &mut Vec<Aabb>) -> bool {
        shapes.clear();
        let reach = Aabb {
            // Fences and walls stand taller than their cell.
            min: std::array::from_fn(|axis| {
                bounds.min[axis] + by[axis].min(0.0) - if axis == 1 { 1.0 } else { 0.01 }
            }),
            max: std::array::from_fn(|axis| bounds.max[axis] + by[axis].max(0.0) + 0.01),
        };
        for at in Self::cells(reach) {
            let Some(parts) = self.block(at).and_then(|state| state.collision().ok()) else {
                return false;
            };
            if shapes.len() + parts.len() > MAX_SHAPES {
                return false;
            }
            let [x, y, z] = at;
            shapes.extend(
                parts
                    .iter()
                    .map(|part| part.translated(Position::new(x, y, z))),
            );
        }
        true
    }

    /// Whether a body of this size has room.
    pub(crate) fn free(&self, bounds: Aabb, shapes: &mut Vec<Aabb>) -> bool {
        self.collect(bounds, [0.0; 3], shapes)
            && !shapes.iter().any(|shape| {
                (0..3).all(|axis| {
                    bounds.min[axis] < shape.max[axis] - 1e-7
                        && bounds.max[axis] > shape.min[axis] + 1e-7
                })
            })
    }

    /// How much of a body is inside of blocks.
    pub(crate) fn overlap(&self, bounds: Aabb, shapes: &mut Vec<Aabb>) -> Option<f64> {
        self.collect(bounds, [0.0; 3], shapes).then(|| {
            let inside = |shape: &Aabb| {
                (0..3)
                    .map(|axis| {
                        let end = bounds.max[axis].min(shape.max[axis]);
                        (end - bounds.min[axis].max(shape.min[axis])).max(0.0)
                    })
                    .product::<f64>()
            };
            shapes.iter().map(inside).sum()
        })
    }

    /// The first thing that a look meets: a block, or the surface of a liquid.
    pub(crate) fn look(
        &self,
        eye: [f64; 3],
        [yaw, pitch]: [f32; 2],
        reach: f64,
    ) -> Option<[f64; 3]> {
        let [yaw, pitch] = [yaw, pitch].map(|v| f64::from(v).to_radians());
        let way = [
            -yaw.sin() * pitch.cos() * reach,
            -pitch.sin() * reach,
            yaw.cos() * pitch.cos() * reach,
        ];
        let around = Aabb {
            min: std::array::from_fn(|axis| eye[axis] + way[axis].min(0.0)),
            max: std::array::from_fn(|axis| eye[axis] + way[axis].max(0.0)),
        };
        let mut first = f64::INFINITY;
        for at in Self::cells(around) {
            let state = self.block(at)?;
            let [x, y, z] = at;
            let mut parts: Vec<_> = state.collision().ok()?.to_vec();
            if let Some((height, _)) = self.water(at) {
                parts.push(Aabb {
                    min: [0.0; 3],
                    max: [1.0, height, 1.0],
                });
            }
            for part in parts {
                let part = part.translated(Position::new(x, y, z));
                let (mut enter, mut leave) = (0.0_f64, 1.0_f64);
                for axis in 0..3 {
                    if way[axis].abs() < 1e-12 {
                        if eye[axis] < part.min[axis] || eye[axis] > part.max[axis] {
                            leave = -1.0;
                        }
                        continue;
                    }
                    let a = (part.min[axis] - eye[axis]) / way[axis];
                    let b = (part.max[axis] - eye[axis]) / way[axis];
                    enter = enter.max(a.min(b));
                    leave = leave.min(a.max(b));
                }
                if enter <= leave && enter > 0.0 {
                    first = first.min(enter);
                }
            }
        }
        (first <= 1.0).then(|| std::array::from_fn(|axis| eye[axis] + way[axis] * first))
    }

    /// How high somebody stands in a cell, measured from its bottom.
    pub(crate) fn step_height(&self, at @ [x, y, z]: [i32; 3]) -> Option<f64> {
        let top = |at: [i32; 3]| -> Option<Option<f64>> {
            let state = self.block(at)?;
            if crate::landing::climbable(state.key()) {
                return Some(None);
            }
            let parts = state.collision().ok()?;
            Some(parts.iter().map(|part| part.max[1]).reduce(f64::max))
        };
        let height = match top(at)? {
            Some(height) => height,
            None => top([x, y - 1, z])?? - 1.0,
        };
        // Lower than the cell itself is a hole.
        (0.0..1.0).contains(&height).then_some(height)
    }
}
