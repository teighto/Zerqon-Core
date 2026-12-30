//! The rooms whose shape is a part of the official program, as steps to draw.
use super::template::{Point, parse_state};
use crate::Result;
use std::{collections::HashMap, sync::Arc};
use zerqon_blocks::{Catalog, StateId};
use zerqon_entities::MobKind;

const SOURCE: &str = include_str!("rooms.txt");

#[derive(Clone, Copy, Debug)]
pub(super) enum Fill {
    /// The stone of the building, which looks different from block to block.
    Masonry,
    Block(StateId),
}

#[derive(Clone, Debug)]
pub(super) enum Work {
    Cuboid {
        min: Point,
        max: Point,
        shell: Fill,
        core: Fill,
        /// What is open stays open.
        solid_only: bool,
        luck: f64,
    },
    /// Fills the columns below the building down to the ground.
    Down([i32; 4], StateId),
    Chest(Point, String),
    Dispenser(Point, StateId, String),
    Spawner(Point, MobKind),
    /// The door that the room got, or one with bars.
    Door(Point, bool),
}

#[derive(Clone, Debug)]
pub(super) struct Step {
    /// Only for rooms with this property.
    pub only: Option<String>,
    pub work: Work,
}

pub(super) type Rooms = HashMap<String, Arc<[Step]>>;

fn fill(blocks: &Catalog, word: &str) -> Result<Fill> {
    if word == "*" {
        return Ok(Fill::Masonry);
    }
    Ok(Fill::Block(parse_state(blocks, word)?))
}

fn step(blocks: &Catalog, line: &str) -> Result<Step> {
    let (only, line) = match line.split_once(": ") {
        Some((name, rest)) => (Some(name.to_owned()), rest),
        None => (None, line),
    };
    let words: Vec<_> = line.split_whitespace().collect();
    let start =
        usize::from(!words[0].starts_with(|first: char| first.is_ascii_digit() || first == '-'));
    let named = (start == 1).then(|| words[0]);
    let mut rest = &words[start..];
    let mut luck = 1.0;
    if rest[0].contains('.') {
        luck = rest[0].parse()?;
        rest = &rest[1..];
    }
    let count = rest
        .iter()
        .take_while(|word| word.parse::<i32>().is_ok())
        .count();
    let numbers: Vec<i32> = rest[..count]
        .iter()
        .filter_map(|word| word.parse().ok())
        .collect();
    let rest = &rest[count..];
    let word = |index: usize| -> Result<&str> {
        Ok(*rest.get(index).ok_or("a step of a room is not complete")?)
    };
    let point = |from: usize| -> Result<Point> {
        let numbers = numbers
            .get(from..from + 3)
            .ok_or("a step of a room has no place")?;
        Ok(std::array::from_fn(|axis| numbers[axis]))
    };
    let work = match named {
        Some("door") => Work::Door(point(0)?, false),
        Some("grates") => Work::Door(point(0)?, true),
        Some("chest") => Work::Chest(point(0)?, word(0)?.to_owned()),
        Some("dispenser") => {
            let state = parse_state(blocks, &format!("dispenser[facing={}]", word(0)?))?;
            Work::Dispenser(point(0)?, state, word(1)?.to_owned())
        }
        Some("spawner") => {
            let kind = MobKind::from_name(&format!("minecraft:{}", word(0)?));
            Work::Spawner(point(0)?, kind.ok_or("a spawner of nobody")?)
        }
        Some("down") => {
            let area = numbers.try_into().map_err(|_| "columns without a place")?;
            Work::Down(area, parse_state(blocks, word(0)?)?)
        }
        Some(other) => return Err(format!("unknown step of a room: {other}").into()),
        None => {
            let shell = word(0)?;
            let (solid_only, shell) = match shell.strip_prefix('+') {
                Some(rest) => (true, rest),
                None => (false, shell),
            };
            let shell = fill(blocks, shell)?;
            Work::Cuboid {
                min: point(0)?,
                max: if count == 6 { point(3)? } else { point(0)? },
                shell,
                core: rest.get(1).map_or(Ok(shell), |word| fill(blocks, word))?,
                solid_only,
                luck,
            }
        }
    };
    Ok(Step { only, work })
}

/// Reads every room, which happens once.
pub(super) fn read(blocks: &Catalog) -> Result<Rooms> {
    let mut rooms = HashMap::new();
    let mut open: Option<(&str, Vec<Step>)> = None;
    let lines = SOURCE
        .lines()
        .filter(|line| !line.starts_with('#') && !line.is_empty());
    for line in lines {
        if line.starts_with(' ') {
            let (name, steps) = open.as_mut().ok_or("a step without a room")?;
            let step = step(blocks, line.trim());
            steps.push(step.map_err(|error| format!("{name}: {line}: {error}"))?);
        } else if let Some((name, steps)) = open.replace((line.trim(), Vec::new())) {
            rooms.insert(name.to_owned(), steps.into());
        }
    }
    if let Some((name, steps)) = open {
        rooms.insert(name.to_owned(), steps.into());
    }
    Ok(rooms)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_step_of_every_room_is_understood() {
        let blocks = Catalog::embedded().unwrap();
        let rooms = read(&blocks).unwrap();
        for name in [
            "temple/jungle",
            "temple/desert",
            "temple/swamp_hut",
            "stronghold/portal",
            "stronghold/door",
            "fortress/throne",
        ] {
            assert!(rooms[name].len() > 5, "{name}");
        }
        let spawns = |name: &str| {
            rooms[name].iter().find_map(|step| match step.work {
                Work::Spawner(_, kind) => Some(kind),
                _ => None,
            })
        };
        assert_eq!(spawns("fortress/throne"), Some(MobKind::Blaze));
        assert_eq!(spawns("stronghold/portal"), Some(MobKind::Silverfish));
    }
}
