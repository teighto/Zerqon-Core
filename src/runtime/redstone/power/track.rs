//! Rails that get power: some push or shake carts, plain ones turn a junction.
use super::*;
use zerqon_blocks::{Bounds, Position};

/// How far power travels along powered rails.
const REACH: usize = 8;

impl<'a> Circuit<'a> {
    pub(super) fn track(&mut self, pos: Pos, state: Block<'a>) -> Result<()> {
        // The way along the track is longer than what other parts look at.
        let far = [0, 2].into_iter().any(|axis| {
            let corner = if axis == 0 {
                self.center.0
            } else {
                self.center.1
            };
            !(-5..=20).contains(&(pos[axis] - corner * 16))
        });
        if far {
            self.plan.deferred.push(pos);
            return Ok(());
        }
        let fed = self.input(pos, true) > 0;
        if state.key() == "minecraft:rail" {
            return self.junction(pos, fed);
        }
        let on = fed || self.fed_along(pos, state, true, 0) || self.fed_along(pos, state, false, 0);
        if powered(state) != on {
            let new = self
                .catalog
                .with_properties(state.id(), [("powered", flag(on))])?;
            self.set(pos, new);
        }
        Ok(())
    }

    /// Whether the track in one direction leads to a rail with a signal.
    fn fed_along(&mut self, pos: Pos, state: Block<'a>, back: bool, passed: usize) -> bool {
        if passed >= REACH {
            return false;
        }
        let Some(shape) = state.property("shape") else {
            return false;
        };
        let [x, y, z] = pos;
        let slope = shape.strip_prefix("ascending_").and_then(Direction::parse);
        let across = matches!(shape, "east_west" | "ascending_east" | "ascending_west");
        let next = match (across, back) {
            (false, true) => [x, y, z + 1],
            (false, false) => [x, y, z - 1],
            (true, true) => [x - 1, y, z],
            (true, false) => [x + 1, y, z],
        };
        let climbs = slope.is_some_and(|side| step(pos, side) == next);
        if climbs {
            let above = step(next, Direction::Up);
            return self.passes(above, state, across, back, passed);
        }
        self.passes(next, state, across, back, passed)
            || self.passes(step(next, Direction::Down), state, across, back, passed)
    }

    fn passes(
        &mut self,
        pos: Pos,
        from: Block<'a>,
        across: bool,
        back: bool,
        passed: usize,
    ) -> bool {
        let Some(state) = self.get(pos).filter(|state| state.key() == from.key()) else {
            return false;
        };
        let same = state.property("shape").is_some_and(|shape| {
            across == matches!(shape, "east_west" | "ascending_east" | "ascending_west")
        });
        same && powered(state)
            && (self.input(pos, true) > 0 || self.fed_along(pos, state, back, passed + 1))
    }

    fn junction(&mut self, pos: Pos, fed: bool) -> Result<()> {
        let bounds = Bounds {
            min: Position::new(-30_000_000, self.dimension.min_y(), -30_000_000),
            max: Position::new(
                30_000_000,
                self.dimension.min_y() + self.dimension.height() as i32 - 1,
                30_000_000,
            ),
        };
        let plan = {
            let (seen, chunks) = (&self.seen, self.chunks);
            let view = |at: Position| {
                let at = [at.x, at.y, at.z];
                let known = seen.get(&at).map(|(_, new)| *new);
                known
                    .or_else(|| block(chunks.get(&column(at))?, at))
                    .map(StateId)
            };
            let at = Position::new(pos[0], pos[1], pos[2]);
            match self.catalog.turn_rail(&view, bounds, at, fed) {
                Ok(plan) => plan,
                // Unknown land beside the junction keeps it as it is.
                Err(error) => {
                    tracing::debug!(%error, "A rail junction cannot turn");
                    return Ok(());
                }
            }
        };
        for change in plan.changes() {
            let at = [change.position.x, change.position.y, change.position.z];
            if self.get(at).is_some() {
                self.set(at, change.replacement);
            }
        }
        Ok(())
    }
}
