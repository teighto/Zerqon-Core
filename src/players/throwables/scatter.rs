//! A chorus fruit takes whoever eats it to a place nearby.
use super::*;
use crate::runtime::Noise;

const TRIES: usize = 16;
/// Ticks until the next fruit.
const REST: u64 = 20;
/// The fruit reaches half as far to every side.
const WIDTH: f64 = 16.0;

/// The step between two blocks, as effects of teleports tell it.
fn packed(from: [i32; 3], to: [i32; 3]) -> i32 {
    let step = |axis: usize| (to[axis] - from[axis]).clamp(-127, 127) + 127;
    step(0) << 16 | step(1) << 8 | step(2)
}

impl Terrain<'_> {
    /// Where somebody would stand who falls down from here.
    fn floor_below(&self, from: Point) -> Option<Point> {
        let [x, mut y, z] = from;
        let mut cell = from.map(|axis| axis.floor() as i32);
        while cell[1] > self.dimension.min_y() {
            cell[1] -= 1;
            let ground = self.blocks.state(self.state(cell)?).ok()?;
            if ground.tagged("entities_can_teleport_to") {
                let feet = [x, y, z];
                return (!ground.tagged("consumable_does_not_teleport_to") && self.roomy(feet))
                    .then_some(feet);
            }
            y -= 1.0;
        }
        None
    }

    fn roomy(&self, [x, y, z]: Point) -> bool {
        let area = Aabb {
            min: [x - 0.3, y, z - 0.3],
            max: [x + 0.3, y + 1.8, z + 0.3],
        };
        let [low, high] = [area.min, area.max].map(|corner| corner.map(|axis| axis.floor() as i32));
        let dry = (low[0]..=high[0]).all(|x| {
            (low[1]..=high[1]).all(|y| {
                (low[2]..=high[2]).all(|z| {
                    !self.dimension.contains_y(y)
                        || self
                            .state([x, y, z])
                            .and_then(|id| self.blocks.state(id).ok())
                            .is_some_and(|block| {
                                !block.has_fluid()
                                    && !block.tagged("consumable_does_not_teleport_to")
                            })
                })
            })
        });
        dry && self.clear(area)
    }
}

impl State {
    pub(crate) fn scatters(&self, stack: &ItemStack) -> bool {
        let items = self.items.as_deref();
        let item = items.and_then(|items| items.item(stack.item()).ok());
        item.is_some_and(|item| item.key == crate::runtime::SCATTERING)
    }

    /// Shows how long the eater has to wait for the next fruit, and returns
    /// the tick when the wait is over.
    pub(crate) fn rest_after(&self, uuid: Uuid, id: i32, stack: &ItemStack) -> Result<u64> {
        if !self.scatters(stack) {
            return Ok(0);
        }
        let mut cooldown = vec![22];
        put_string(crate::runtime::SCATTERING, &mut cooldown);
        put_varint(REST as i32, &mut cooldown);
        self.players
            .dispatch_batches(vec![(uuid, id, vec![Bytes::from(cooldown)])])?;
        Ok(self.tick.load(Ordering::Acquire) + REST)
    }

    /// Moves a player to a random place nearby, if one is free.
    pub(crate) fn scatter(&self, uuid: Uuid, id: i32) -> Result<bool> {
        let Some(player) = self.players.snapshot_of(uuid)?.filter(|p| p.id == id) else {
            return Ok(false);
        };
        let dimension = player.dimension;
        let world = self.world_in(dimension).ok_or("World unavailable")?;
        let terrain = Terrain {
            columns: world.chunk_index()?,
            blocks: self.blocks.as_deref().ok_or("no blocks")?,
            dimension,
        };
        let border = world.border();
        let from = player.position.xyz;
        let mut dice = crate::loot::Dice::random();
        let bottom = f64::from(dimension.min_y());
        let top = match dimension {
            Dimension::Nether => 127.0,
            _ => bottom + dimension.height() as f64 - 1.0,
        };
        for _ in 0..TRIES {
            let mut near = |axis: usize| from[axis] + (dice.unit() - 0.5) * WIDTH;
            let [x, y, z] = [near(0), near(1).clamp(bottom, top), near(2)];
            let Some(at) = terrain.floor_below([x, y, z]) else {
                continue;
            };
            let [here, there] = [from, at].map(|at| at.map(|axis| axis.floor() as i32));
            if !border.contains(there) {
                continue;
            }
            let position = Position {
                xyz: at,
                ..player.position
            };
            if !self.players.teleport_in(uuid, None, position)? {
                return Ok(false);
            }
            let sound = "item.chorus_fruit.teleport";
            world.make_noise(&[
                Noise::entity(there, id, 46),
                Noise::sound(sound, 7, there, [1.0, 1.0], None),
                Noise::effect(here, 2017, packed(here, there), None),
            ])?;
            return Ok(true);
        }
        Ok(false)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_step_is_packed_into_one_number() {
        assert_eq!(packed([0, 0, 0], [0, 0, 0]), 127 << 16 | 127 << 8 | 127);
        assert_eq!(packed([5, 60, -3], [6, 58, -3]), 128 << 16 | 125 << 8 | 127);
        assert_eq!(packed([0, 0, 0], [500, 0, -500]), 254 << 16 | 127 << 8);
    }
}
