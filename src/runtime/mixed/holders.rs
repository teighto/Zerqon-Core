//! Clicks on blocks that hold items openly.
use super::uses::{Click, Hold, Spill, Use};
use crate::{
    Result,
    holder::{self, Holder},
    loot::Dice,
    runtime::noise::Noise,
};
use zerqon_blocks::{Direction, Position, State};

/// What happens to the music of a jukebox.
#[derive(Clone, Copy)]
pub(in crate::runtime) enum Tune {
    Start { ticks: u64 },
    Stop,
}

/// Blocks in a row that swap the hotbar together.
const LONGEST_CHAIN: i32 = 3;

fn along(from: Position, direction: Direction, steps: i32) -> Position {
    let [x, y, z] = direction.offset();
    Position::new(from.x + x * steps, from.y + y * steps, from.z + z * steps)
}

/// Whether this is a powered shelf that faces the same way.
fn links(state: State<'_>, facing: Option<&str>) -> bool {
    state.key().ends_with("_shelf")
        && state.property("powered") == Some("true")
        && state.property("facing") == facing
}

/// The connected shelves from left to right, as seen from the front.
pub(in crate::runtime) fn chain<'a>(
    at: Position,
    get: impl Fn(Position) -> Option<State<'a>>,
) -> Vec<Position> {
    let Some(state) = get(at) else {
        return Vec::new();
    };
    let facing = state.property("facing");
    let Some(right) = facing
        .and_then(Direction::parse)
        .and_then(Direction::counter_clockwise)
    else {
        return Vec::new();
    };
    if !links(state, facing) {
        return Vec::new();
    }
    let mut found = vec![at];
    for (direction, end) in [(right.opposite(), "left"), (right, "right")] {
        for steps in 1..LONGEST_CHAIN {
            let next = along(at, direction, steps);
            let part = get(next)
                .filter(|state| links(*state, facing))
                .and_then(|state| state.property("side_chain"));
            if part == Some("center") || part == Some(end) {
                if end == "left" {
                    found.insert(0, next);
                } else {
                    found.push(next);
                }
            }
            if part != Some("center") {
                break;
            }
        }
    }
    found
}

impl Click<'_> {
    /// The slot under the cursor on the front of a shelf.
    fn hit_slot(&self, state: State<'_>, rows: u8, columns: u8) -> Option<usize> {
        let front = state.property("facing").and_then(Direction::parse)?;
        if front != self.face {
            return None;
        }
        let across = match front {
            Direction::North => 1.0 - self.hit[0],
            Direction::South => self.hit[0],
            Direction::West => self.hit[2],
            Direction::East => 1.0 - self.hit[2],
            _ => return None,
        };
        let section = |value: f32, count: u8| {
            ((value * f32::from(count)).floor() as i32).clamp(0, i32::from(count) - 1) as usize
        };
        Some(section(1.0 - self.hit[1], rows) * usize::from(columns) + section(across, columns))
    }

    fn one(&self) -> Result<zerqon_inventory::Slot> {
        Ok(match self.held {
            Some(stack) => Some(stack.with_count(1)?),
            None => None,
        })
    }

    /// Changes the items of the clicked block and whatever shows them.
    fn stored(&self, state: State<'_>, holder: Holder, name: &str) -> Result<Use> {
        let shown = holder.shown(self.rules, state)?;
        Ok(Use {
            changes: vec![(self.target, shown)],
            records: vec![(self.target, holder)],
            noises: vec![self.sound(name, 1.0)],
            ..Use::default()
        })
    }

    pub(super) fn on_holder(&self, state: State<'_>, dice: &mut Dice) -> Result<Option<Use>> {
        let Some(holder) = (self.kept)(self.target) else {
            return Ok(None);
        };
        match state.key() {
            "minecraft:campfire" | "minecraft:soul_campfire" => self.cook(holder),
            "minecraft:jukebox" => self.play(state, holder, dice),
            "minecraft:lectern" => self.lay_down(state, holder),
            "minecraft:chiseled_bookshelf" => self.shelve(state, holder),
            "minecraft:decorated_pot" => self.fill(state, holder),
            _ if !self.main_hand => Ok(None),
            _ if state.property("powered") == Some("true") => self.swap_hotbar(state),
            _ => self.swap(state, holder),
        }
    }

    fn cook(&self, mut holder: Holder) -> Result<Option<Use>> {
        let Some(ticks) = self
            .held
            .as_ref()
            .and_then(|food| Some(self.book.campfire(food)?.1))
        else {
            return Ok(None);
        };
        let Some(free) = holder.slots.iter().position(Option::is_none) else {
            return Ok(Some(Use::default()));
        };
        holder.slots[free] = self.one()?;
        holder.numbers[free] = 0;
        holder.numbers[4 + free] = ticks as i32;
        Ok(Some(Use {
            records: vec![(self.target, holder)],
            hold: Hold::Spend,
            ..Use::default()
        }))
    }

    fn play(&self, state: State<'_>, mut holder: Holder, dice: &mut Dice) -> Result<Option<Use>> {
        let at = self.at();
        if let Some(disc) = holder.slots[0].take() {
            if !self.main_hand {
                return Ok(None);
            }
            return Ok(Some(Use {
                changes: vec![(self.target, holder.shown(self.rules, state)?)],
                records: vec![(self.target, holder)],
                spill: vec![Spill::above(disc, at, dice)],
                noises: vec![Noise::effect(at, 1011, 0, None)],
                tune: Some(Tune::Stop),
                ..Use::default()
            }));
        }
        let Some(song) = self
            .held
            .as_ref()
            .and_then(|disc| holder::song(disc, self.items))
            .and_then(|name| self.data.song(&name))
        else {
            return Ok(None);
        };
        holder.slots[0] = self.one()?;
        Ok(Some(Use {
            changes: vec![(self.target, holder.shown(self.rules, state)?)],
            records: vec![(self.target, holder)],
            hold: Hold::Spend,
            noises: vec![Noise::effect(at, 1010, song.id, None)],
            tune: Some(Tune::Start { ticks: song.ticks }),
            ..Use::default()
        }))
    }

    /// An open book is a menu, which the runtime shows before it comes here.
    fn lay_down(&self, state: State<'_>, mut holder: Holder) -> Result<Option<Use>> {
        if holder.slots[0].is_some()
            || !matches!(self.held_name(), "written_book" | "writable_book")
        {
            let answers = self.main_hand && self.held.is_some();
            return Ok(answers.then(Use::default));
        }
        holder.slots[0] = self.one()?;
        holder.numbers[0] = 0;
        Ok(Some(Use {
            hold: Hold::Spend,
            ..self.stored(state, holder, "item.book.put")?
        }))
    }

    /// Takes the book from a lectern, as its menu asks for.
    pub fn take_book(&self) -> Result<Option<Use>> {
        let Some(state) = self.state(self.target) else {
            return Ok(None);
        };
        if state.key() != "minecraft:lectern" {
            return Ok(None);
        }
        let Some(mut holder) = (self.kept)(self.target) else {
            return Ok(None);
        };
        let Some(book) = holder.slots[0].take() else {
            return Ok(None);
        };
        holder.numbers[0] = 0;
        let shown = holder.shown(self.rules, state)?;
        let shown = self.rules.with_properties(shown, [("powered", "false")])?;
        Ok(Some(Use {
            changes: vec![(self.target, shown)],
            records: vec![(self.target, holder)],
            gift: Some(book),
            ..Use::default()
        }))
    }

    fn shelve(&self, state: State<'_>, mut holder: Holder) -> Result<Option<Use>> {
        let Some(slot) = self.hit_slot(state, 2, 3) else {
            return Ok(None);
        };
        let sound = |end: &str, name: &str| {
            let special = if name.trim_start_matches("minecraft:") == "enchanted_book" {
                ".enchanted"
            } else {
                ""
            };
            format!("block.chiseled_bookshelf.{end}{special}")
        };
        if holder.slots[slot].is_none() {
            if !holder::shelved(self.held_name()) {
                return Ok(self.main_hand.then(Use::default));
            }
            holder.slots[slot] = self.one()?;
            holder.numbers[0] = slot as i32;
            return Ok(Some(Use {
                hold: Hold::Spend,
                ..self.stored(state, holder, &sound("insert", self.held_name()))?
            }));
        }
        if !self.main_hand {
            return Ok(None);
        }
        let book = holder.slots[slot].take();
        holder.numbers[0] = slot as i32;
        let name = super::uses::name_of(self.items, &book);
        Ok(Some(Use {
            gift: book,
            ..self.stored(state, holder, &sound("pickup", name))?
        }))
    }

    fn fill(&self, state: State<'_>, mut holder: Holder) -> Result<Option<Use>> {
        let kind = (self.kind)(state.key()).ok_or("missing pot")?;
        let wobble = |refused| Noise::acted(self.at(), kind, [1, refused]);
        let count = match (&holder.slots[0], self.held) {
            (_, None) => None,
            (None, Some(_)) => Some(1),
            (Some(kept), Some(held)) => (kept.same_kind(held)
                && kept.count() < self.items.effective_max_stack(kept)?)
            .then_some(kept.count() + 1),
        };
        let (Some(count), Some(held)) = (count, self.held) else {
            return Ok(self.main_hand.then(|| Use {
                noises: vec![
                    self.sound("block.decorated_pot.insert_fail", 1.0),
                    wobble(1),
                ],
                ..Use::default()
            }));
        };
        let most = self.items.effective_max_stack(held)?;
        let pitch = 0.7 + 0.5 * (count as f32 / most as f32);
        holder.slots[0] = Some(held.with_count(count)?);
        Ok(Some(Use {
            records: vec![(self.target, holder)],
            hold: Hold::Spend,
            noises: vec![self.sound("block.decorated_pot.insert", pitch), wobble(0)],
            ..Use::default()
        }))
    }

    /// Shelves take and give whole stacks.
    fn swap(&self, state: State<'_>, mut holder: Holder) -> Result<Option<Use>> {
        let Some(slot) = self.hit_slot(state, 1, 3) else {
            return Ok(None);
        };
        let before = std::mem::replace(&mut holder.slots[slot], self.held.clone());
        let name = match (&before, self.held) {
            (None, None) => return Ok(None),
            (None, Some(_)) => "place_item",
            (Some(_), None) => "take_item",
            (Some(_), Some(_)) => "single_swap",
        };
        // Creative players keep what they lay down.
        let hold = if self.creative && before.is_none() {
            Hold::Keep
        } else {
            Hold::Hotbar(vec![(self.selected, before)])
        };
        Ok(Some(Use {
            hold,
            ..self.stored(state, holder, &format!("block.shelf.{name}"))?
        }))
    }

    fn swap_hotbar(&self, state: State<'_>) -> Result<Option<Use>> {
        if self.hit_slot(state, 1, 3).is_none() {
            return Ok(None);
        }
        let shelves = chain(self.target, |at| self.state(at));
        let mut used = Use::default();
        let mut moved = Vec::new();
        let first = 9 - 3 * shelves.len();
        for (index, at) in shelves.into_iter().enumerate() {
            let Some(mut holder) = (self.kept)(at) else {
                continue;
            };
            let mut touched = false;
            for (offset, slot) in holder.slots.iter_mut().enumerate() {
                let place = first + 3 * index + offset;
                let mine = &self.hotbar[place];
                if mine.is_none() && slot.is_none() {
                    continue;
                }
                moved.push((place, std::mem::replace(slot, mine.clone())));
                touched = true;
            }
            if touched {
                used.records.push((at, holder));
            }
        }
        if !moved.is_empty() {
            used.noises.push(self.sound("block.shelf.multi_swap", 1.0));
            used.hold = Hold::Hotbar(moved);
        }
        Ok(Some(used))
    }
}
