mod catalog;
mod crops;
pub use crops::Crop;
mod geometry;
mod placement;
mod redstone;
pub mod trees;
pub use redstone::RedstonePart;

pub use catalog::{BlockKind, Catalog, Item, State, StateId};
pub use geometry::{Aabb, Direction, Position};
pub use placement::{
    BlockChange, BlockView, Bounds, BuildError, Climate, EditPlan, Interaction, Outcome,
    PistonReaction, Placement, Surroundings, Weather,
};

/// Per block state: light emission in the high nibble, light dampening in the low nibble.
pub static LIGHT: &[u8] = include_bytes!("../assets/light-26.3.bin");

pub fn light(state: u32) -> (u8, u8) {
    LIGHT
        .get(state as usize)
        .map_or((0, 15), |value| (value >> 4, value & 15))
}

// Header, one profile index per state, then a square table of six direction bits per pair.
const FACES: &[u8] = include_bytes!("../assets/light-faces-26.3.bin");
const PROFILE_COUNT: usize = FACES[0] as usize;
const PAIR_START: usize = 1 + LIGHT.len();
const _: () = {
    assert!(FACES.len() == PAIR_START + PROFILE_COUNT * PROFILE_COUNT);
    let mut i = 1;
    while i < PAIR_START {
        assert!((FACES[i] as usize) < PROFILE_COUNT);
        i += 1;
    }
};

/// Zero for blocks whose shape has no effect on light propagation.
#[inline]
pub fn light_profile(state: u32) -> u8 {
    FACES[1..PAIR_START]
        .get(state as usize)
        .copied()
        .unwrap_or(0)
}

/// A set bit means the two touching faces together seal the light path.
/// Bit order is west, east, north, south, down, up from the source.
#[inline]
pub fn light_barriers(source: u8, destination: u8) -> u8 {
    let (rows, _) = FACES[PAIR_START..].as_chunks::<PROFILE_COUNT>();
    rows.get(source as usize)
        .and_then(|row| row.get(destination as usize))
        .copied()
        .unwrap_or(0)
}

#[derive(Debug, thiserror::Error)]
pub enum Error {
    #[error("invalid block metadata: {0}")]
    Data(&'static str),
    #[error("unknown block state: {0}")]
    UnknownState(u32),
    #[error("unknown item: {0}")]
    UnknownItem(u32),
    #[error("unknown block or invalid block properties")]
    Properties,
    #[error("dynamic block collision is unsupported")]
    DynamicCollision,
    #[error(transparent)]
    Io(#[from] std::io::Error),
    #[error(transparent)]
    Json(#[from] serde_json::Error),
}

#[cfg(test)]
mod tests {
    #[test]
    fn light_barriers_are_symmetric_and_do_not_wrap_invalid_profile_ids() {
        let count = super::PROFILE_COUNT as u8;
        for from in 0..count {
            for to in 0..count {
                let forward = super::light_barriers(from, to);
                let reverse = super::light_barriers(to, from);
                assert_eq!(forward & !63, 0);
                assert_eq!(
                    forward,
                    ((reverse & 0b010101) << 1) | ((reverse & 0b101010) >> 1)
                );
            }
            assert_eq!(super::light_barriers(from, count), 0);
            assert_eq!(super::light_barriers(count, from), 0);
        }
    }

    #[test]
    fn embedded_official_catalog_loads_without_external_runtime() {
        assert!(super::Catalog::embedded().is_ok());
    }
}
