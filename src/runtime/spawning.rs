//! Where players without a bed appear: a random place around the world spawn.
use super::{rules::Rule, *};
use crate::{game_mode::GameMode, players::Position};
use zerqon_blocks::{Catalog, State as Block, StateId};

/// The original tries as many columns; each costs a chunk at most.
const ATTEMPTS: u64 = 1024;
/// Chunks that are not there yet have to be generated for the search.
const MAX_CHUNKS: usize = 64;

fn blocked(block: Block<'_>) -> bool {
    block.has_fluid() || block.collision().is_ok_and(|shapes| !shapes.is_empty())
}

/// The top face carries a player on its whole area.
fn full_top(block: Block<'_>) -> bool {
    block.collision().is_ok_and(|shapes| {
        shapes.iter().any(|shape| {
            shape.max[1] == 1.0
                && [0, 2]
                    .into_iter()
                    .all(|axis| shape.min[axis] == 0.0 && shape.max[axis] == 1.0)
        })
    })
}

/// The height of a free place on dry ground, seen from above.
fn dry_ground<'a>(bottom: i32, top: i32, block: &impl Fn(i32) -> Option<Block<'a>>) -> Option<i32> {
    for y in (bottom..top).rev() {
        let found = block(y)?;
        if found.is_air() {
            continue;
        }
        if found.has_fluid() {
            return None;
        }
        if full_top(found) {
            let free = |y| block(y).is_none_or(|block| !blocked(block));
            return (free(y + 1) && free(y + 2)).then_some(y + 1);
        }
    }
    None
}

/// Moves a place out of the ground, or down to it.
fn fix_height<'a>(
    start: i32,
    bottom: i32,
    top: i32,
    block: &impl Fn(i32) -> Option<Block<'a>>,
) -> i32 {
    let free = |y: i32| {
        [y, y + 1]
            .iter()
            .all(|y| block(*y).is_none_or(|b| !blocked(b)))
    };
    let mut y = start.clamp(bottom, top);
    while !free(y) && y < top {
        y += 1;
    }
    while free(y) && y > bottom {
        y -= 1;
    }
    y + 1
}

impl State {
    /// The place for a player who has never been here or has lost the bed.
    pub(crate) async fn world_spawn(&self) -> Result<Position> {
        let world = self.world.as_ref().ok_or("world unavailable")?;
        let spawn = world.spawn();
        let [x, y, z] = spawn.position;
        let place = |[x, y, z]: [i32; 3]| Position {
            xyz: [f64::from(x) + 0.5, f64::from(y), f64::from(z) + 0.5],
            yaw: spawn.yaw,
            pitch: spawn.pitch,
            on_ground: true,
        };
        let Some(blocks) = &self.blocks else {
            return Ok(place(spawn.position));
        };
        let bottom = world.dimension.min_y();
        let top = bottom + world.dimension.height() as i32;
        let radius = self.spawn_radius(world, [x, z]);
        if radius > 0 {
            let side = 2 * radius as u64 + 1;
            let count = (side * side).min(ATTEMPTS);
            // A step without a common divisor visits every column once.
            let step = if count <= 16 { count - 1 } else { 17 };
            let offset = Uuid::new_v4().as_u128() as u64 % count;
            let mut seen = std::collections::HashSet::new();
            for index in 0..count {
                let at = (offset + step.max(1) * index) % count;
                let x = x + (at % side) as i32 - radius;
                let z = z + (at / side) as i32 - radius;
                let (cx, cz) = (x.div_euclid(16), z.div_euclid(16));
                seen.insert((cx, cz));
                if seen.len() > MAX_CHUNKS {
                    break;
                }
                let chunk = match world.chunk(cx, cz).await {
                    Ok(chunk) => chunk,
                    // Imported worlds end somewhere.
                    Err(error) if World::missing_imported_chunk(error.as_ref()) => continue,
                    Err(error) => return Err(error),
                };
                let block = column(&chunk, blocks, x, z);
                if let Some(y) = dry_ground(bottom, top, &block) {
                    return Ok(place([x, y, z]));
                }
            }
        }
        let chunk = world.chunk(x.div_euclid(16), z.div_euclid(16)).await?;
        let y = fix_height(y, bottom, top, &column(&chunk, blocks, x, z));
        Ok(place([x, y, z]))
    }

    fn spawn_radius(&self, world: &World, at: [i32; 2]) -> i32 {
        let adventure = self
            .inventories
            .as_ref()
            .is_some_and(|all| all.default_mode() == GameMode::Adventure);
        if adventure {
            return 0;
        }
        let wanted = self.players.rules.get(Rule::SpawnRadius).max(0);
        let edge = world.border().distance(at[0].into(), at[1].into()).floor() as i32;
        let wanted = wanted.min(edge);
        if edge <= 1 { 1 } else { wanted }
    }
}

fn column<'a>(
    chunk: &'a zerqon_world::Chunk,
    blocks: &'a Catalog,
    x: i32,
    z: i32,
) -> impl Fn(i32) -> Option<Block<'a>> {
    move |y| {
        let id = chunk.get_block(x.rem_euclid(16) as u8, y, z.rem_euclid(16) as u8)?;
        blocks.state(StateId(id)).ok()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn players_appear_on_dry_ground_with_room_above() {
        let blocks = Catalog::embedded().unwrap();
        let id = |name: &str| blocks.resolve(name, &Default::default()).unwrap();
        let find = |layers: &[&str]| {
            let ids: Vec<_> = layers.iter().map(|name| id(name)).collect();
            let block = |y: i32| {
                let id = ids.get(y as usize).copied().unwrap_or(id("minecraft:air"));
                blocks.state(id).ok()
            };
            (dry_ground(0, 16, &block), fix_height(1, 0, 16, &block))
        };
        assert_eq!(
            find(&["minecraft:stone", "minecraft:grass_block"]).0,
            Some(2)
        );
        assert_eq!(
            find(&["minecraft:stone", "minecraft:short_grass"]).0,
            Some(1)
        );
        // Water, lava and fences leave no place.
        for wet in ["minecraft:water", "minecraft:lava", "minecraft:oak_fence"] {
            assert_eq!(find(&["minecraft:stone", wet]).0, None, "{wet}");
        }
        assert_eq!(find(&[]).0, None);
        let buried = ["minecraft:stone"; 5];
        assert_eq!(find(&buried), (Some(5), 5));
        assert_eq!(find(&["minecraft:stone"]).1, 1);
    }
}
