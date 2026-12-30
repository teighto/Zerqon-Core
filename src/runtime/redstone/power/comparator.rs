//! Comparators. The block state only says whether the output is on, so the
//! strength of the signal is kept beside the redstone queue.
use super::*;
use crate::{holder, menus, runtime::mixed};
use zerqon_inventory::ItemCatalog;
use zerqon_world::ChunkKey;

#[derive(Clone, Copy)]
pub(in crate::runtime::redstone) struct Signals<'a> {
    pub levels: &'a HashMap<Pos, u8>,
    /// Jukeboxes that play.
    pub playing: &'a HashMap<Pos, u64>,
    /// How many players look into each trapped chest.
    pub crowds: &'a HashMap<Pos, u8>,
    /// How full the carts on detector rails are.
    pub carts: &'a HashMap<Pos, u8>,
    /// What the item frames say.
    pub frames: &'a Frames,
    pub data: &'a crate::game_data::GameData,
    pub items: Option<&'a ItemCatalog>,
    pub world: Uuid,
    /// Whether power lights TNT.
    pub explosive: bool,
}

/// The signals of item frames by their cell and the side that they face.
pub(in crate::runtime) type Frames = HashMap<(Pos, u8), u8>;

/// The reading of blocks that show their content in the block state.
fn shown(state: Block<'_>) -> Option<u8> {
    let number = |name| {
        state
            .property(name)
            .and_then(|value| value.parse::<u8>().ok())
    };
    match state.key() {
        "minecraft:cake" => Some(14 - 2 * number("bites")?.min(7)),
        "minecraft:composter" | "minecraft:water_cauldron" | "minecraft:powder_snow_cauldron" => {
            number("level")
        }
        "minecraft:lava_cauldron" => Some(3),
        "minecraft:cauldron" => Some(0),
        "minecraft:beehive" | "minecraft:bee_nest" => number("honey_level"),
        "minecraft:respawn_anchor" => Some(number("charges")? * 15 / 4),
        "minecraft:end_portal_frame" => Some(if state.property("eye") == Some("true") {
            15
        } else {
            0
        }),
        // The cart on it says how much.
        "minecraft:detector_rail" => Some(0),
        key if key.ends_with("copper_bulb") => Some(if state.property("lit") == Some("true") {
            15
        } else {
            0
        }),
        key if key.ends_with("candle_cake") => Some(14),
        _ => None,
    }
}

/// Blocks that hold items without a menu and tell comparators about them.
fn open(state: Block<'_>) -> bool {
    holder::capacity(state.key()).is_some() && !state.key().ends_with("campfire")
}

/// Whether a comparator behind or beyond this block may have to look again.
pub(in crate::runtime::redstone) fn sensed(state: Block<'_>) -> bool {
    menus::container_block(state.key()) || shown(state).is_some() || open(state)
}

/// The cells whose stored items a comparator at `pos` depends on.
pub(in crate::runtime::redstone) fn reads_container<'a>(
    pos: Pos,
    comparator: Block<'_>,
    get: impl Fn(Pos) -> Option<Block<'a>>,
) -> Vec<Pos> {
    let Some(rear) = comparator.redstone_facing() else {
        return Vec::new();
    };
    let near = step(pos, rear);
    let mut found = Vec::new();
    for at in [near, step(near, rear)] {
        let Some(state) = get(at) else { break };
        if open(state) {
            found.push(at);
            break;
        }
        if menus::container_block(state.key()) {
            found.push(at);
            if matches!(state.property("type"), Some("left" | "right")) {
                found.extend(Direction::HORIZONTAL.into_iter().map(|d| step(at, d)));
            }
            break;
        }
        if !state.conducts_redstone() {
            break;
        }
    }
    found
}

impl<'a> Circuit<'a> {
    /// `output`, plus the strength that a comparator's state cannot show.
    pub(super) fn emitted(
        &mut self,
        pos: Pos,
        state: Block<'_>,
        towards: Direction,
        strong: bool,
        dust: bool,
    ) -> u8 {
        if state.redstone_part() == Some(Part::Jukebox) {
            let plays = !strong && self.signals.playing.contains_key(&pos);
            return if plays { 15 } else { 0 };
        }
        if state.redstone_part() == Some(Part::Trap) {
            let felt = !strong || towards == Direction::Down;
            let crowd = self.signals.crowds.get(&pos).filter(|_| felt);
            return crowd.copied().unwrap_or(0);
        }
        if state.redstone_part() != Some(Part::Comparator) {
            return output(state, towards, strong, dust);
        }
        if !powered(state) || state.redstone_facing() != Some(towards.opposite()) {
            return 0;
        }
        // Unknown only until the comparator itself is evaluated.
        self.stored(pos).unwrap_or(15)
    }

    fn stored(&self, pos: Pos) -> Option<u8> {
        self.plan
            .levels
            .get(&pos)
            .or_else(|| self.signals.levels.get(&pos))
            .copied()
    }

    /// The reading of a comparator that looks in the direction `rear`.
    fn content(&mut self, pos: Pos, rear: Direction) -> Option<u8> {
        let state = self.get(pos)?;
        if open(state) {
            let shelf = state.redstone_part() == Some(Part::Shelf);
            if shelf && state.redstone_facing() != Some(rear) {
                return Some(0); // only read from its back
            }
            let items = self.signals.items?;
            let [x, y, z] = pos;
            let chunk = self.chunks.get(&column(pos))?;
            let record = chunk.block_entity(x.rem_euclid(16) as u8, y, z.rem_euclid(16) as u8);
            let held = holder::Holder::read(state.key(), record, items)?;
            return Some(held.signal(state.key(), items, self.signals.data));
        }
        if state.redstone_part() == Some(Part::Detector) {
            let load = self.signals.carts.get(&pos).filter(|_| powered(state));
            return Some(load.copied().unwrap_or(0));
        }
        if !menus::container_block(state.key()) {
            return shown(state);
        }
        let items = self.signals.items?;
        if state.key() == menus::CRAFTER {
            let [x, y, z] = pos;
            let chunk = self.chunks.get(&column(pos))?;
            let record = chunk.block_entity(x.rem_euclid(16) as u8, y, z.rem_euclid(16) as u8);
            let Some(record) = record else {
                return Some(0);
            };
            let world = self.signals.world;
            let (slots, _) =
                menus::decode_container_state(record, world, pos, menus::CRAFTER, items).ok()?;
            let closed = menus::Kept::of(record).closed;
            let used = (0..slots.len()).filter(|&at| slots[at].is_some() || closed & 1 << at != 0);
            return Some(used.count() as u8);
        }
        let [cx, cz] = [pos[0].div_euclid(16), pos[2].div_euclid(16)];
        let near: BTreeMap<ChunkKey, Arc<Chunk>> = self
            .chunks
            .iter()
            .filter(|((x, z), _)| (x - cx).abs() <= 1 && (z - cz).abs() <= 1)
            .map(|(&(x, z), chunk)| (ChunkKey { x, z }, Arc::clone(chunk)))
            .collect();
        let parts = mixed::storage_positions(pos, state, &near, self.catalog).ok()?;
        let (mut filled, mut size) = (0.0_f32, 0_usize);
        for p in parts {
            let payload = near.get(&menus::chunk_key(p))?.block_entity(
                p[0].rem_euclid(16) as u8,
                p[1],
                p[2].rem_euclid(16) as u8,
            );
            let Some((slots, _)) = payload.and_then(|bytes| {
                menus::decode_container_state(bytes, self.signals.world, p, state.key(), items).ok()
            }) else {
                return Some(0);
            };
            size += slots.len();
            for stack in slots.into_iter().flatten() {
                let limit = items.effective_max_stack(&stack).ok()?.max(1);
                filled += stack.count() as f32 / limit as f32;
            }
        }
        if filled <= 0.0 {
            return Some(0);
        }
        Some((filled / size.max(1) as f32 * 14.0).floor().min(14.0) as u8 + 1)
    }

    fn reading(&mut self, pos: Pos, state: Block<'a>) -> Result<u8> {
        let rear = state.redstone_facing().ok_or("comparator without facing")?;
        let behind = step(pos, rear);
        let mut input = self.signal_from(pos, rear, true);
        let block = self.get(behind);
        if let Some(wire) = block.filter(|s| s.redstone_part() == Some(Part::Wire)) {
            input = input.max(level(wire));
        }
        if let Some(value) = self.content(behind, rear) {
            input = value;
        } else if input < 15
            && block.is_some_and(|s| s.conducts_redstone())
            && let beyond = step(behind, rear)
            && let Some(value) = self
                .content(beyond, rear)
                .max(self.signals.frames.get(&(beyond, rear.id())).copied())
        {
            input = value;
        }
        let left = rear.counter_clockwise().ok_or("nonhorizontal comparator")?;
        let mut side = 0;
        for d in [left, left.opposite()] {
            let at = step(pos, d);
            let Some(state) = self.get(at) else { continue };
            side = side.max(match state.redstone_part() {
                Some(Part::Block) => 15,
                Some(Part::Wire) => level(state),
                _ => self.emitted(at, state, d.opposite(), true, false),
            });
        }
        Ok(if state.property("mode") == Some("subtract") {
            input.saturating_sub(side)
        } else if input >= side {
            input
        } else {
            0
        })
    }

    pub(super) fn comparator(&mut self, pos: Pos, state: Block<'a>) -> Result<()> {
        let wanted = self.reading(pos, state)?;
        if self.stored(pos) == Some(wanted) && powered(state) == (wanted > 0) {
            self.plan.transitions.insert(pos, None);
        } else if self.due.remove(&pos) == Some(state.id().0) {
            self.plan.transitions.insert(pos, None);
            self.plan.levels.insert(pos, wanted);
            let new = self
                .catalog
                .with_properties(state.id(), [("powered", flag(wanted > 0))])?;
            if new == state.id() {
                // Only the strength changed, which no block state shows.
                self.wake(pos);
            } else {
                self.set(pos, new);
            }
        } else {
            self.plan.transitions.insert(pos, Some((state.id().0, 2)));
        }
        Ok(())
    }
}
