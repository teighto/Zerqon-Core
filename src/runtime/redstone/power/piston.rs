use super::*;
use zerqon_blocks::BlockKind;

const LIMIT: usize = 12;

fn adhesive(block: Block<'_>) -> bool {
    matches!(
        block.key(),
        "minecraft:slime_block" | "minecraft:honey_block"
    )
}

fn movable(block: Block<'_>) -> bool {
    if block.has_block_entity()
        || block.game_master()
        || block.has_fluid()
        || block.dynamic_collision()
        || matches!(
            block.key(),
            "minecraft:bedrock"
                | "minecraft:obsidian"
                | "minecraft:crying_obsidian"
                | "minecraft:reinforced_deepslate"
                | "minecraft:respawn_anchor"
                | "minecraft:barrier"
                | "minecraft:end_portal_frame"
                | "minecraft:spawner"
                | "minecraft:budding_amethyst"
                | "minecraft:heavy_core"
        )
    {
        return false;
    }
    if block.redstone_part() == Some(Part::Piston) {
        return block.property("extended") == Some("false");
    }
    if matches!(
        block.redstone_part(),
        Some(Part::Head | Part::Door | Part::Gate)
    ) {
        return false;
    }
    adhesive(block)
        || block.kind() != BlockKind::Unsupported
        || block.collision().is_ok_and(|boxes| {
            boxes.len() == 1 && boxes[0].min == [0.; 3] && boxes[0].max == [1.; 3]
        })
}

#[derive(Default)]
struct Movement {
    moving: BTreeMap<Pos, StateId>,
    broken: BTreeMap<Pos, u32>,
}

impl<'a> Circuit<'a> {
    fn push_cell(&mut self, p: Pos) -> Option<Block<'a>> {
        let chunk = self.chunks.get(&column(p))?;
        if chunk
            .block_entity(p[0].rem_euclid(16) as u8, p[1], p[2].rem_euclid(16) as u8)
            .is_some()
        {
            return None;
        }
        self.get(p)
    }

    // Collect the entire line and any attached slime/honey branches before
    // editing the overlay. A blocked branch cancels the whole extension.
    fn movement(
        &mut self,
        base: Pos,
        start: Pos,
        travel: Direction,
        free_head: Option<Pos>,
    ) -> Option<Movement> {
        let mut plan = Movement::default();
        let mut frontier = VecDeque::from([start]);
        while let Some(p) = frontier.pop_front() {
            if p == base {
                return None;
            }
            if Some(p) == free_head || plan.moving.contains_key(&p) || plan.broken.contains_key(&p)
            {
                continue;
            }
            let state = self.push_cell(p)?;
            if state.is_air() || matches!(state.key(), "minecraft:water" | "minecraft:lava") {
                continue;
            }
            if free_head.is_none() && state.redstone_support().is_some() {
                plan.broken.insert(p, state.item());
                continue;
            }
            if plan.moving.len() == LIMIT || !movable(state) {
                return None;
            }
            let sticky = adhesive(state);
            let name = state.key();
            plan.moving.insert(p, state.id());
            frontier.push_back(step(p, travel));
            if sticky {
                for d in Direction::ALL {
                    if d == travel {
                        continue;
                    }
                    let other = step(p, d);
                    if other == base || Some(other) == free_head {
                        continue;
                    }
                    let Some(adjacent) = self.push_cell(other) else {
                        continue;
                    };
                    if !adjacent.is_air()
                        && movable(adjacent)
                        && (!adhesive(adjacent) || adjacent.key() == name)
                    {
                        frontier.push_back(other);
                    }
                }
            }
        }
        Some(plan)
    }

    fn shift(&mut self, movement: Movement, travel: Direction) {
        // Sources overlap destinations. Copy from the captured states, not
        // from the partially shifted line.
        self.plan.detached.extend(movement.broken);
        for &origin in movement.moving.keys() {
            self.set(origin, self.catalog.air());
        }
        for (origin, id) in movement.moving {
            self.set(step(origin, travel), id);
        }
    }

    pub(super) fn check_head(&mut self, pos: Pos, head: Block<'_>) -> Result<()> {
        let face = head.redstone_facing().ok_or("piston head without facing")?;
        if let Some(base) = self.get(step(pos, face.opposite()))
            && !base.matches_piston_head(head)
        {
            self.set(pos, self.catalog.air());
        }
        Ok(())
    }

    pub(super) fn piston(&mut self, base: Pos, state: Block<'_>) -> Result<()> {
        let face = state.redstone_facing().ok_or("piston without facing")?;
        let front = step(base, face);
        let Some(head) = self.get(front) else {
            return Ok(());
        };
        let extended = state.property("extended") == Some("true");
        if extended && !state.matches_piston_head(head) {
            self.set(
                base,
                self.catalog
                    .with_properties(state.id(), [("extended", "false")])?,
            );
            return Ok(());
        }
        let powered = Direction::ALL
            .into_iter()
            .any(|d| d != face && self.signal_from(base, d, true) > 0);
        if powered == extended {
            self.plan.transitions.insert(base, None);
            return Ok(());
        }
        // At most one mechanical stroke in this bounded neighborhood. The
        // next stroke must observe the committed destination of this one.
        if self.moved || self.due.remove(&base) != Some(state.id().0) {
            self.plan.transitions.insert(base, Some((state.id().0, 1)));
            return Ok(());
        }
        self.plan.transitions.insert(base, None);
        let sticky = state.key() == "minecraft:sticky_piston";
        if powered {
            let Some(movement) = self.movement(base, front, face, None) else {
                return Ok(());
            };
            let head = self
                .catalog
                .resolve("minecraft:piston_head", &BTreeMap::new())?;
            let head = self.catalog.with_properties(
                head,
                [
                    ("facing", face.name()),
                    ("type", if sticky { "sticky" } else { "normal" }),
                    ("short", "false"),
                ],
            )?;
            self.shift(movement, face);
            self.set(front, head);
        } else {
            let source = step(front, face);
            let pull = if sticky && self.get(source).is_some_and(movable) {
                self.movement(base, source, face.opposite(), Some(front))
            } else {
                None
            };
            self.set(front, self.catalog.air());
            if let Some(movement) = pull {
                self.shift(movement, face.opposite());
            }
        }
        self.moved = true;
        self.set(
            base,
            self.catalog
                .with_properties(state.id(), [("extended", flag(powered))])?,
        );
        Ok(())
    }
}
