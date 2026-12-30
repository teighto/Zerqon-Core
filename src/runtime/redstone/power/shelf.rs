//! Powered shelves join up to three in a row, which then swap the whole
//! hotbar at once.
use super::*;
use crate::runtime::mixed::shelf_chain;

const LONGEST: usize = 3;

/// Whether a part of a chain continues to its left and to its right.
fn sides(part: Option<&str>) -> [bool; 2] {
    match part {
        Some("left") => [false, true],
        Some("center") => [true, true],
        Some("right") => [true, false],
        _ => [false; 2],
    }
}

fn part([left, right]: [bool; 2]) -> &'static str {
    match (left, right) {
        (true, true) => "center",
        (true, false) => "right",
        (false, true) => "left",
        (false, false) => "unconnected",
    }
}

impl<'a> Circuit<'a> {
    /// A powered shelf at `pos` that faces like `state`.
    fn partner(&mut self, pos: Pos, state: Block<'_>) -> Option<Block<'a>> {
        self.get(pos).filter(|other| {
            other.redstone_part() == Some(Part::Shelf)
                && powered(*other)
                && other.redstone_facing() == state.redstone_facing()
        })
    }

    fn chain_length(&mut self, pos: Pos) -> usize {
        // Everything it looks at has to be read first.
        for near in -2..=2 {
            for at in [
                [pos[0] + near, pos[1], pos[2]],
                [pos[0], pos[1], pos[2] + near],
            ] {
                self.get(at);
            }
        }
        let at = Position::new(pos[0], pos[1], pos[2]);
        let get = |at: Position| {
            let (_, id) = self.seen.get(&[at.x, at.y, at.z])?;
            self.catalog.state(StateId(*id)).ok()
        };
        shelf_chain(at, get).len()
    }

    /// A shelf only looks for partners when it gets power or is placed.
    pub(super) fn shelf(&mut self, pos: Pos, state: Block<'a>) -> Result<()> {
        let on = self.input(pos, true) > 0;
        let placed = self.due.remove(&pos) == Some(state.id().0);
        if placed {
            self.plan.transitions.insert(pos, None);
        }
        let own = sides(state.property("side_chain"));
        let joined = if !on {
            [false; 2]
        } else if !powered(state) || placed && own == [false; 2] {
            self.join(pos, state)?
        } else {
            // A neighbor that was removed or lost its power lets go.
            let mut joined = own;
            for (side, at) in beside(pos, state)?.into_iter().enumerate() {
                joined[side] &= self
                    .partner(at, state)
                    .is_some_and(|other| sides(other.property("side_chain"))[1 - side]);
            }
            joined
        };
        let new = self.catalog.with_properties(
            state.id(),
            [("powered", flag(on)), ("side_chain", part(joined))],
        )?;
        self.set(pos, new);
        Ok(())
    }

    /// Links the neighbors as long as the row stays short enough.
    fn join(&mut self, pos: Pos, state: Block<'a>) -> Result<[bool; 2]> {
        let mut joined = [false; 2];
        let mut length = 1;
        for (side, at) in beside(pos, state)?.into_iter().enumerate() {
            let Some(other) = self.partner(at, state) else {
                continue;
            };
            let more = self.chain_length(at);
            if length + more > LONGEST {
                continue;
            }
            length += more;
            joined[side] = true;
            let mut links = sides(other.property("side_chain"));
            links[1 - side] = true;
            let new = self
                .catalog
                .with_properties(other.id(), [("side_chain", part(links))])?;
            self.set(at, new);
        }
        Ok(joined)
    }
}

/// The places to the left and to the right, seen from the front.
fn beside(pos: Pos, state: Block<'_>) -> Result<[Pos; 2]> {
    let facing = state.redstone_facing().ok_or("shelf without facing")?;
    let right = facing.counter_clockwise().ok_or("nonhorizontal shelf")?;
    Ok([step(pos, right.opposite()), step(pos, right)])
}
