use super::*;
use zerqon_blocks::State as Block;

mod comparator;
mod piston;
mod shelf;
mod track;
pub(super) use comparator::{Frames, Signals, reads_container, sensed};

/// How long a pressed button or plate stays down.
pub(super) fn release_delay(block: Block<'_>) -> u64 {
    match block.key() {
        key if key.ends_with("_weighted_pressure_plate") => 10,
        key if key.ends_with("_pressure_plate") => 20,
        "minecraft:detector_rail" => 20,
        "minecraft:stone_button" | "minecraft:polished_blackstone_button" => 20,
        "minecraft:observer" | "minecraft:lectern" => 2,
        _ => 30,
    }
}

/// Ticks from the last layer of a composter to its bone meal.
const COMPOST_DELAY: u64 = 20;

fn flag(value: bool) -> &'static str {
    if value { "true" } else { "false" }
}

fn powered(state: Block<'_>) -> bool {
    state.property("powered") == Some("true")
}

fn level(state: Block<'_>) -> u8 {
    state
        .property("power")
        .and_then(|v| v.parse().ok())
        .unwrap_or(0)
}

/// Signal leaving `state` towards a receiver. Only strong signals are
/// relayed through a solid neighbor. Dust never receives its own relayed power.
fn output(state: Block<'_>, towards: Direction, strong: bool, dust: bool) -> u8 {
    match state.redstone_part() {
        Some(Part::Block) if !strong => 15,
        Some(Part::Daylight) if !strong => level(state),
        Some(Part::Lectern | Part::Detector)
            if powered(state) && (!strong || towards == Direction::Down) =>
        {
            15
        }
        Some(Part::Weighted) if !strong || towards == Direction::Down => level(state),
        Some(Part::Lever | Part::Button | Part::Plate)
            if powered(state) && (!strong || state.redstone_support() == Some(towards)) =>
        {
            15
        }
        Some(Part::Torch)
            if state.property("lit") == Some("true")
                && state.redstone_support() != Some(towards)
                && (!strong || towards == Direction::Up) =>
        {
            15
        }
        Some(Part::Repeater | Part::Observer)
            if powered(state) && state.redstone_facing() == Some(towards.opposite()) =>
        {
            15
        }
        Some(Part::Wire)
            if dust
                && (towards == Direction::Down
                    || towards.horizontal() && state.property(towards.name()) != Some("none")) =>
        {
            level(state)
        }
        _ => 0,
    }
}

#[derive(Default)]
pub(super) struct Plan {
    pub edits: Vec<Edit>,
    pub detached: Vec<(Pos, u32)>,
    /// Cells that a piston changed; what stands beside them reacts.
    pub settled: Vec<Pos>,
    pub primed: Vec<Pos>,
    /// Note blocks and bells that sound, with the parameters of their event.
    pub sounded: Vec<(Pos, [u8; 2])>,
    pub dispensed: Vec<Pos>,
    pub levels: HashMap<Pos, u8>,
    pub transitions: BTreeMap<Pos, Option<(u32, u64)>>,
    pub deferred: Vec<Pos>,
}

struct Circuit<'a> {
    catalog: &'a Catalog,
    chunks: &'a BTreeMap<Key, Arc<Chunk>>,
    center: Key,
    dimension: Dimension,
    moved: bool,
    signals: Signals<'a>,
    seen: BTreeMap<Pos, (u32, u32)>,
    work: VecDeque<Pos>,
    queued: HashSet<Pos>,
    due: HashMap<Pos, u32>,
    plan: Plan,
}

fn view<'a>(
    catalog: &'a Catalog,
    chunks: &'a BTreeMap<Key, Arc<Chunk>>,
    center: Key,
    dimension: Dimension,
    signals: Signals<'a>,
) -> Circuit<'a> {
    Circuit {
        catalog,
        chunks,
        center,
        dimension,
        moved: false,
        signals,
        seen: BTreeMap::new(),
        work: VecDeque::new(),
        queued: HashSet::new(),
        due: HashMap::new(),
        plan: Plan::default(),
    }
}

/// Recheck current inputs under the hopper transaction's chunk guards.
/// A pending neighbor notification may not yet have updated the enabled bit.
pub(super) fn inhibited(
    catalog: &Catalog,
    chunks: &BTreeMap<Key, Arc<Chunk>>,
    dimension: Dimension,
    positions: &[Pos],
    signals: Signals<'_>,
) -> BTreeSet<Pos> {
    let mut circuit = view(catalog, chunks, (0, 0), dimension, signals);
    positions
        .iter()
        .copied()
        .filter(|&p| circuit.input(p, true) > 0)
        .collect()
}

pub(super) fn solve(
    catalog: &Catalog,
    chunks: &BTreeMap<Key, Arc<Chunk>>,
    center: Key,
    dimension: Dimension,
    seeds: &[(Pos, Option<u32>)],
    signals: Signals<'_>,
) -> Result<Plan> {
    let mut circuit = view(catalog, chunks, center, dimension, signals);
    circuit
        .due
        .extend(seeds.iter().filter_map(|(p, id)| id.map(|id| (*p, id))));
    for &(p, _) in seeds {
        circuit.wake(p);
    }
    for _ in 0..MAX_VISITS {
        let Some(p) = circuit.work.pop_front() else {
            break;
        };
        circuit.queued.remove(&p);
        circuit.evaluate(p)?;
    }
    circuit.plan.deferred.extend(circuit.work);
    if circuit.seen.values().any(|(old, new)| old != new) {
        circuit.plan.edits = circuit
            .seen
            .into_iter()
            .map(|(p, (old, new))| (p, old, new))
            .collect();
    }
    Ok(circuit.plan)
}

impl<'a> Circuit<'a> {
    fn get(&mut self, pos: Pos) -> Option<Block<'a>> {
        if !self.dimension.contains_y(pos[1])
            || pos[0].unsigned_abs() > 30_000_000
            || pos[2].unsigned_abs() > 30_000_000
        {
            return None;
        }
        let id = if let Some((_, new)) = self.seen.get(&pos) {
            *new
        } else {
            let id = block(self.chunks.get(&column(pos))?, pos)?;
            self.seen.insert(pos, (id, id));
            id
        };
        self.catalog.state(StateId(id)).ok()
    }

    fn enqueue(&mut self, pos: Pos) {
        if self.queued.contains(&pos) || self.get(pos).and_then(|s| s.redstone_part()).is_none() {
            return;
        }
        // Keep a two-cell halo around every evaluation so conductors and
        // stepped wires never read outside this transaction's neighborhood.
        let dx = pos[0] - self.center.0 * 16;
        let dz = pos[2] - self.center.1 * 16;
        self.queued.insert(pos);
        if (-14..=29).contains(&dx) && (-14..=29).contains(&dz) {
            self.work.push_back(pos);
        } else {
            self.plan.deferred.push(pos);
        }
    }

    fn wake(&mut self, pos: Pos) {
        self.enqueue(pos);
        for dir in Direction::ALL {
            let next = step(pos, dir);
            self.enqueue(next);
            // A switch can power a second neighbor through its support.
            for other in Direction::ALL {
                if other != dir.opposite() {
                    self.enqueue(step(next, other));
                }
            }
        }
    }

    fn set(&mut self, pos: Pos, id: StateId) {
        let current = &mut self.seen.get_mut(&pos).expect("circuit write was read").1;
        if *current != id.0 {
            *current = id.0;
            self.wake(pos);
        }
    }

    fn signal_from(&mut self, pos: Pos, direction: Direction, dust: bool) -> u8 {
        let source = step(pos, direction);
        let Some(state) = self.get(source) else {
            return 0;
        };
        let power = self.emitted(source, state, direction.opposite(), false, dust);
        if power == 15 || !state.conducts_redstone() {
            return power;
        }
        let mut strongest = power;
        for side in Direction::ALL {
            if side != direction.opposite()
                && let Some(input) = self.get(step(source, side))
            {
                let power = self.emitted(step(source, side), input, side.opposite(), true, dust);
                strongest = strongest.max(power);
            }
        }
        strongest
    }

    fn input(&mut self, pos: Pos, dust: bool) -> u8 {
        let mut strongest = 0;
        for d in Direction::ALL {
            strongest = strongest.max(self.signal_from(pos, d, dust));
            if strongest == 15 {
                break;
            }
        }
        strongest
    }

    fn wire(&mut self, pos: Pos, state: Block<'a>) -> Result<()> {
        let mut strength = self.input(pos, false);
        let mut arms = ["none"; 4];
        let clear_above = self
            .get(step(pos, Direction::Up))
            .is_some_and(|s| !s.conducts_redstone());
        for (i, d) in Direction::HORIZONTAL.into_iter().enumerate() {
            let offset = step(pos, d);
            let Some(neighbor) = self.get(offset) else {
                continue;
            };
            match neighbor.redstone_part() {
                Some(Part::Wire) => {
                    arms[i] = "side";
                    strength = strength.max(level(neighbor).saturating_sub(1));
                    continue;
                }
                Some(
                    Part::Block
                    | Part::Lever
                    | Part::Button
                    | Part::Plate
                    | Part::Weighted
                    | Part::Detector
                    | Part::Torch
                    | Part::Lectern
                    | Part::Jukebox
                    | Part::Trap
                    | Part::Daylight
                    | Part::Comparator,
                ) => arms[i] = "side",
                Some(Part::Observer) if neighbor.redstone_facing() == Some(d) => arms[i] = "side",
                Some(Part::Repeater)
                    if neighbor
                        .redstone_facing()
                        .is_some_and(|f| f.axis() == d.axis()) =>
                {
                    arms[i] = "side"
                }
                _ => {}
            }
            if clear_above
                && neighbor.supports_circuit(Direction::Up, state)
                && let Some(high) = self.get(step(offset, Direction::Up))
                && high.redstone_part() == Some(Part::Wire)
            {
                arms[i] = "up";
                strength = strength.max(level(high).saturating_sub(1));
            } else if !neighbor.conducts_redstone()
                && let Some(low) = self.get(step(offset, Direction::Down))
                && low.redstone_part() == Some(Part::Wire)
            {
                arms[i] = "side";
                strength = strength.max(level(low).saturating_sub(1));
            }
        }
        // Preserve an isolated dot, otherwise extend a single connected arm
        // straight across the wire, or form a cross for an isolated wire.
        let dot = Direction::HORIZONTAL
            .iter()
            .all(|d| state.property(d.name()) == Some("none"));
        let ns = arms[0] != "none" || arms[1] != "none";
        let ew = arms[2] != "none" || arms[3] != "none";
        if ns || ew || !dot {
            for (i, arm) in arms.iter_mut().enumerate() {
                if *arm == "none" && (if i < 2 { !ew } else { !ns }) {
                    *arm = "side";
                }
            }
        }
        let power = strength.to_string();
        let properties = Direction::HORIZONTAL
            .into_iter()
            .zip(arms)
            .map(|(d, arm)| (d.name(), arm))
            .chain([("power", power.as_str())]);
        let new = self.catalog.with_properties(state.id(), properties)?;
        self.set(pos, new);
        Ok(())
    }

    fn delayed(
        &mut self,
        pos: Pos,
        state: Block<'a>,
        property: &str,
        wanted: bool,
        delay: u64,
    ) -> Result<()> {
        if state.property(property) == Some(flag(wanted)) {
            self.plan.transitions.insert(pos, None);
        } else if delay == 0 || self.due.remove(&pos) == Some(state.id().0) {
            self.plan.transitions.insert(pos, None);
            let new = self
                .catalog
                .with_properties(state.id(), [(property, flag(wanted))])?;
            self.set(pos, new);
        } else {
            self.plan
                .transitions
                .insert(pos, Some((state.id().0, delay)));
        }
        Ok(())
    }

    fn repeater(&mut self, pos: Pos, state: Block<'a>) -> Result<()> {
        // The block's facing property points to its input, away from output.
        let input = state.redstone_facing().ok_or("repeater missing facing")?;
        let side = input.counter_clockwise().ok_or("nonhorizontal repeater")?;
        let locked = [side, side.opposite()].into_iter().any(|d| {
            let beside = step(pos, d);
            self.get(beside).is_some_and(|s| {
                matches!(s.redstone_part(), Some(Part::Repeater | Part::Comparator))
                    && self.emitted(beside, s, d.opposite(), true, false) > 0
            })
        });
        if state.property("locked") != Some(flag(locked)) {
            self.set(
                pos,
                self.catalog
                    .with_properties(state.id(), [("locked", flag(locked))])?,
            );
            return Ok(());
        }
        if locked {
            self.plan.transitions.insert(pos, None);
            return Ok(());
        }
        let wanted = self.signal_from(pos, input, true) > 0
            || self
                .get(step(pos, input))
                .is_some_and(|s| s.redstone_part() == Some(Part::Wire) && level(s) > 0);
        let delay = state
            .property("delay")
            .ok_or("repeater missing delay")?
            .parse::<u64>()?;
        self.delayed(pos, state, "powered", wanted, delay * 2)
    }

    fn receiver(&mut self, pos: Pos, state: Block<'a>) -> Result<()> {
        let mut on = self.input(pos, true) > 0;
        let mut halves = vec![(pos, state)];
        if state.redstone_part() == Some(Part::Door) {
            let upper = state.property("half") == Some("upper");
            let other_pos = step(
                pos,
                if upper {
                    Direction::Down
                } else {
                    Direction::Up
                },
            );
            let Some(other) = self.get(other_pos) else {
                return Ok(());
            };
            if other.key() != state.key() || other.property("half") == state.property("half") {
                return Ok(());
            }
            halves.push((other_pos, other));
            on |= self.input(other_pos, true) > 0;
        }
        for (p, s) in halves {
            // A manual open/close survives unrelated neighbor notifications.
            if powered(s) != on {
                let new = self
                    .catalog
                    .with_properties(s.id(), [("open", flag(on)), ("powered", flag(on))])?;
                self.set(p, new);
            }
        }
        Ok(())
    }

    /// Whether the container at `pos` has a record of its items.
    fn recorded(&self, pos: Pos) -> bool {
        let [x, y, z] = pos;
        self.chunks.get(&column(pos)).is_some_and(|chunk| {
            chunk
                .block_entity(x.rem_euclid(16) as u8, y, z.rem_euclid(16) as u8)
                .is_some()
        })
    }

    fn evaluate(&mut self, pos: Pos) -> Result<()> {
        let Some(state) = self.get(pos) else {
            return Ok(());
        };
        if let Some(side) = state.redstone_support() {
            let Some(support) = self.get(step(pos, side)) else {
                return Ok(());
            };
            if !support.supports_circuit(side.opposite(), state) {
                self.plan.detached.push((pos, state.id().0));
                self.plan.transitions.insert(pos, None);
                self.set(pos, self.catalog.air());
                return Ok(());
            }
        }
        match state.redstone_part() {
            Some(Part::Wire) => self.wire(pos, state),
            Some(Part::Repeater) => self.repeater(pos, state),
            Some(Part::Comparator) => self.comparator(pos, state),
            Some(Part::Observer) => {
                if powered(state) {
                    return self.delayed(pos, state, "powered", false, 2);
                }
                // Only the timer started by a change in front turns it on.
                if self.due.remove(&pos) == Some(state.id().0) {
                    let on = self
                        .catalog
                        .with_properties(state.id(), [("powered", "true")])?;
                    self.set(pos, on);
                }
                Ok(())
            }
            Some(Part::Dispenser) => {
                if !self.recorded(pos) {
                    return Ok(()); // imported block without an owned record
                }
                // Like pistons, these also react to power above them.
                let on =
                    self.input(pos, true) > 0 || self.input(step(pos, Direction::Up), true) > 0;
                if state.property("triggered") != Some(flag(on)) {
                    if on {
                        self.plan.dispensed.push(pos);
                    }
                    let new = self
                        .catalog
                        .with_properties(state.id(), [("triggered", flag(on))])?;
                    self.set(pos, new);
                }
                Ok(())
            }
            Some(Part::Crafter) => {
                let on = self.input(pos, true) > 0;
                if state.property("triggered") == Some(flag(on)) {
                    // The front stays open for a moment after each craft.
                    return self.delayed(pos, state, "crafting", false, 6);
                }
                let mut next = vec![("triggered", flag(on))];
                if on {
                    self.plan.dispensed.push(pos);
                } else {
                    next.push(("crafting", "false"));
                    self.plan.transitions.insert(pos, None);
                }
                let new = self.catalog.with_properties(state.id(), next)?;
                self.set(pos, new);
                Ok(())
            }
            Some(Part::Door | Part::Gate) => self.receiver(pos, state),
            Some(part @ (Part::Note | Part::Bell | Part::Bulb)) => {
                let on = self.input(pos, true) > 0;
                if powered(state) == on {
                    return Ok(());
                }
                let mut next = vec![("powered", flag(on))];
                if on {
                    match part {
                        Part::Bulb => {
                            let lit = state.property("lit") == Some("true");
                            next.push(("lit", flag(!lit)));
                        }
                        Part::Bell => {
                            let side = state.redstone_facing().map_or(0, Direction::id);
                            self.plan.sounded.push((pos, [1, side]));
                        }
                        _ => {
                            let above = self.get(step(pos, Direction::Up));
                            if crate::runtime::mixed::note_sounds(state, above) {
                                self.plan.sounded.push((pos, [0, 0]));
                            }
                        }
                    }
                }
                let new = self.catalog.with_properties(state.id(), next)?;
                self.set(pos, new);
                Ok(())
            }
            Some(Part::Composter) => {
                if state.property("level") != Some("7") {
                    self.plan.transitions.insert(pos, None);
                } else if self.due.remove(&pos) == Some(state.id().0) {
                    self.plan.transitions.insert(pos, None);
                    let ripe = self.catalog.with_properties(state.id(), [("level", "8")])?;
                    self.set(pos, ripe);
                } else {
                    self.plan
                        .transitions
                        .insert(pos, Some((state.id().0, COMPOST_DELAY)));
                }
                Ok(())
            }
            Some(Part::Piston) => self.piston(pos, state),
            Some(Part::Hopper) => {
                if self.recorded(pos) {
                    let enabled = self.input(pos, true) == 0;
                    self.set(
                        pos,
                        self.catalog
                            .with_properties(state.id(), [("enabled", flag(enabled))])?,
                    );
                }
                Ok(())
            }
            Some(Part::Head) => self.check_head(pos, state),
            Some(Part::Torch) => {
                let support = state.redstone_support().ok_or("torch without support")?;
                let on = self.signal_from(pos, support, true) == 0;
                self.delayed(pos, state, "lit", on, 2)
            }
            Some(Part::Lamp) => {
                let on = self.input(pos, true) > 0;
                self.delayed(pos, state, "lit", on, if on { 0 } else { 4 })
            }
            Some(Part::Shelf) => self.shelf(pos, state),
            Some(Part::Track) => self.track(pos, state),
            Some(Part::Weighted) if level(state) > 0 => {
                if self.due.remove(&pos) == Some(state.id().0) {
                    self.plan.transitions.insert(pos, None);
                    let up = self.catalog.with_properties(state.id(), [("power", "0")])?;
                    self.set(pos, up);
                } else {
                    let wait = (state.id().0, release_delay(state));
                    self.plan.transitions.insert(pos, Some(wait));
                }
                Ok(())
            }
            Some(Part::Button | Part::Plate | Part::Lectern | Part::Detector) if powered(state) => {
                self.delayed(pos, state, "powered", false, release_delay(state))
            }
            Some(Part::Tnt) => {
                if self.signals.explosive && self.input(pos, true) > 0 {
                    self.plan.primed.push(pos);
                    self.set(pos, self.catalog.air());
                }
                Ok(())
            }
            _ => Ok(()),
        }
    }
}
