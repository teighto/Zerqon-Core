//! Where players come back: respawn anchors, and what happens to them and to
//! beds in a dimension that does not let anybody rest.
use super::{State, World};
use crate::{
    Result,
    player_inventory::InventoryHandle,
    players::Position as Place,
    tnt::{Blast, Source},
};
use uuid::Uuid;
use zerqon_blocks::{Catalog, Position, State as Block, StateId};
use zerqon_inventory::Hand;
use zerqon_world::Dimension;

/// Free cells around an anchor, from the best to the worst.
const AROUND: [[i32; 2]; 8] = [
    [0, -1],
    [-1, 0],
    [0, 1],
    [1, 0],
    [-1, -1],
    [1, -1],
    [-1, 1],
    [1, 1],
];

fn charges(block: Block<'_>) -> u8 {
    block
        .property("charges")
        .and_then(|value| value.parse().ok())
        .unwrap_or(0)
}

/// Whether a player can stand in the cell of `read(0)` and above it.
pub(super) fn standable<'a>(read: impl Fn(i32) -> Option<Block<'a>>) -> bool {
    let clear = |y| read(y).is_some_and(Block::is_air);
    read(-1).is_some_and(|floor| {
        !floor.has_fluid()
            && !matches!(
                floor.key(),
                "minecraft:magma_block"
                    | "minecraft:cactus"
                    | "minecraft:campfire"
                    | "minecraft:soul_campfire"
            )
            && floor.collision().is_ok_and(|shapes| {
                shapes.iter().any(|shape| {
                    shape.max[1] == 1.0
                        && [0, 2]
                            .into_iter()
                            .all(|axis| shape.min[axis] <= 0.2 && shape.max[axis] >= 0.8)
                })
            })
    }) && clear(0)
        && clear(1)
}

impl State {
    /// The click on a charged anchor. False leaves it to the held item.
    pub(super) async fn use_anchor(
        &self,
        uuid: Uuid,
        id: i32,
        inventory: &InventoryHandle,
        hand: Hand,
        position: [i32; 3],
        block: Block<'_>,
    ) -> Result<bool> {
        let charge = charges(block);
        let fuel = |hand| -> Result<bool> {
            let items = self.items.as_ref().ok_or("missing item catalog")?;
            Ok(match inventory.held_stack(hand)? {
                Some(stack) => items.item(stack.item())?.key == "minecraft:glowstone",
                None => false,
            })
        };
        if charge == 0
            || hand != Hand::Main
            || charge < 4 && (fuel(Hand::Main)? || fuel(Hand::Off)?)
        {
            return Ok(false);
        }
        let dimension = self.dimension_of(uuid);
        let world = self.world_in(dimension).ok_or("world unavailable")?;
        if dimension != Dimension::Nether {
            let rules = self.blocks.as_ref().ok_or("block rules unavailable")?;
            let [x, y, z] = position;
            let beside = [[1, 0, 0], [-1, 0, 0], [0, 0, 1], [0, 0, -1], [0, 1, 0]]
                .map(|[dx, dy, dz]| [x + dx, y + dy, z + dz]);
            let wet = match world.read_blocks(beside.to_vec()).await {
                Ok(states) => states
                    .into_iter()
                    .any(|id| rules.state(StateId(id)).is_ok_and(|block| flows(block))),
                Err(_) => false,
            };
            self.explode_in_place(world, position, vec![position], wet)
                .await?;
            return Ok(true);
        }
        let same = inventory.respawn_place()?.is_some_and(|place| {
            place.dimension == dimension && place.position == position && !place.forced
        });
        if !same {
            let inventories = self.inventories.as_ref().ok_or("inventory unavailable")?;
            inventories
                .set_spawnpoint(uuid, id, dimension, position, false)
                .await?;
            self.players.dispatch_batches(vec![(
                uuid,
                id,
                vec![crate::packets::system_chat("Respawn point set").into()],
            )])?;
            world.make_noise(&[super::noise::Noise::sound(
                "block.respawn_anchor.set_spawn",
                super::noise::BLOCK_SOUNDS,
                position,
                [1.0, 1.0],
                None,
            )])?;
        }
        Ok(true)
    }

    pub(super) async fn explode_bed(
        &self,
        world: &World,
        position: [i32; 3],
        block: Block<'_>,
    ) -> Result<()> {
        let mut cells = vec![position];
        let facing = block
            .property("facing")
            .and_then(zerqon_blocks::Direction::parse);
        let toward = match block.property("part") {
            Some("head") => facing.map(zerqon_blocks::Direction::opposite),
            _ => facing,
        };
        let [x, y, z] = position;
        // A command may leave half a bed next to an unrelated block.
        if let Some(rules) = &self.blocks
            && let Some(other) = toward.and_then(|side| Position::new(x, y, z).relative(side))
            && let other = [other.x, other.y, other.z]
            && let Ok(states) = world.read_blocks(vec![other]).await
            && let Ok(half) = rules.state(StateId(states[0]))
            && half.same_body(block)
            && half.property("facing") == block.property("facing")
        {
            cells.push(other);
        }
        self.explode_in_place(world, position, cells, false).await
    }

    /// Replaces blocks by the explosion of a place that cannot be rested at.
    /// Water around it protects the terrain, not the creatures.
    async fn explode_in_place(
        &self,
        world: &World,
        position: [i32; 3],
        cells: Vec<[i32; 3]>,
        wet: bool,
    ) -> Result<()> {
        let air = self.data.as_ref().ok_or("game data unavailable")?.flat.air;
        world
            .edit_blocks(cells.into_iter().map(|cell| (cell, air)).collect())
            .await?;
        let tnt = self
            .tnt_in(world.dimension)
            .ok_or("explosions unavailable")?;
        let blast = Blast {
            power: 5.0,
            breaks: !wet,
            fire: !wet,
            source: Source::Block,
        };
        let center = position.map(|axis| f64::from(axis) + 0.5);
        tnt.explode(center, blast, &serde_json::Value::Null).await
    }
}

/// Water that would run into the hole of the anchor. Its last trickle does not.
fn flows(block: Block<'_>) -> bool {
    block.property("waterlogged") == Some("true")
        || block.key() == "minecraft:water" && block.property("level") != Some("7")
}

impl World {
    /// A place beside a charged anchor. Taking it costs one charge.
    pub(crate) async fn anchor_exit(
        &self,
        anchor: [i32; 3],
        rules: &Catalog,
        spend: bool,
    ) -> Result<Option<Place>> {
        let [x, y, z] = anchor;
        let mut cells = vec![anchor];
        for dx in -1..=1 {
            for dz in -1..=1 {
                for dy in -2..=3 {
                    cells.push([x + dx, y + dy, z + dz]);
                }
            }
        }
        cells.retain(|cell| self.dimension.contains_y(cell[1]));
        let states = self.read_blocks(cells.clone()).await?;
        let block = |cell: [i32; 3]| {
            let index = cells.iter().position(|other| *other == cell)?;
            rules.state(StateId(states[index])).ok()
        };
        let Some(state) = block(anchor).filter(|state| {
            state.key() == "minecraft:respawn_anchor"
                && charges(*state) > 0
                && self.dimension == Dimension::Nether
        }) else {
            return Ok(None);
        };
        let place = [0, -1, 1]
            .into_iter()
            .flat_map(|dy| AROUND.map(|[dx, dz]| [x + dx, y + dy, z + dz]))
            .chain([[x, y + 1, z]])
            .find(|[x, y, z]| standable(|dy| block([*x, y + dy, *z])));
        let Some([sx, sy, sz]) = place else {
            return Ok(None);
        };
        if spend {
            let left = (charges(state) - 1).to_string();
            let next = rules.with_properties(state.id(), [("charges", left.as_str())])?;
            self.edit_blocks_if(vec![(anchor, state.id().0, next.0)])
                .await?;
        }
        Ok(Some(Place {
            xyz: [f64::from(sx) + 0.5, f64::from(sy), f64::from(sz) + 0.5],
            yaw: (f64::from(z - sz).atan2(f64::from(x - sx)).to_degrees() - 90.0) as f32,
            pitch: 0.0,
            on_ground: true,
        }))
    }
}
