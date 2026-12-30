//! Small rooms below the ground with a spawner in the middle and chests around it.
use super::{
    raise::{Canvas, at_place},
    template::Point,
};
use crate::{Result, loot::Dice};
use zerqon_blocks::StateId;
use zerqon_entities::MobKind;
use zerqon_world::Dungeon;

const LOOT: &str = "chests/simple_dungeon";

impl Canvas<'_> {
    /// Draws the part of a room that lies in these chunks.
    pub(crate) fn dungeon(&mut self, room: &Dungeon) -> Result<()> {
        let (min, max) = (room.min, room.max);
        // From the top down, as walls without a floor fall away.
        for y in (min[1]..max[1]).rev() {
            for x in min[0]..=max[0] {
                for z in min[2]..=max[2] {
                    self.brick([x, y, z], room)?;
                }
            }
        }
        let mut dice = Dice::new(room.seed);
        let [wide, deep] = [0, 2].map(|axis| (max[axis] - min[axis] - 1) as u32);
        for _ in 0..2 {
            // Beside a wall, but not in a corner.
            let side = dice.below(4);
            let along = 1 + dice.below(if side < 2 { wide } else { deep } - 2) as i32;
            let floor = min[1] + 1;
            let at = match side {
                0 => [min[0] + 1 + along, floor, min[2] + 1],
                1 => [min[0] + 1 + along, floor, max[2] - 1],
                2 => [min[0] + 1, floor, min[2] + 1 + along],
                _ => [max[0] - 1, floor, min[2] + 1 + along],
            };
            let seed = dice.next();
            if self.has(at) {
                self.chest(at, LOOT, seed)?;
            }
        }
        let mob = match dice.below(4) {
            0 => MobKind::Skeleton,
            1 => MobKind::Spider,
            _ => MobKind::Zombie,
        };
        let middle = std::array::from_fn(|axis| match axis {
            1 => min[1] + 1,
            _ => (min[axis] + max[axis]) / 2,
        });
        if self.has(middle) {
            self.nest(middle, mob)?;
        }
        Ok(())
    }

    fn brick(&mut self, at: Point, room: &Dungeon) -> Result<()> {
        if !self.has(at) {
            return Ok(());
        }
        let floor = at[1] == room.min[1];
        let edge = [0, 2]
            .iter()
            .any(|&axis| at[axis] == room.min[axis] || at[axis] == room.max[axis]);
        if !edge && !floor {
            return self.put(at, "air");
        }
        let solid = |canvas: &Self, at: Point| {
            let state: Option<StateId> = canvas.block(at);
            let state = state.and_then(|id| canvas.blocks().state(id).ok());
            state.is_some_and(|block| block.solid_render())
        };
        if !floor && !solid(self, [at[0], at[1] - 1, at[2]]) {
            return self.put(at, "air");
        }
        if !solid(self, at) {
            // An entrance.
            return Ok(());
        }
        let mossy = floor && at_place(at, room.seed).below(4) != 0;
        self.put(
            at,
            if mossy {
                "mossy_cobblestone"
            } else {
                "cobblestone"
            },
        )
    }
}
