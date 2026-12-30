//! Beacons: the pyramid below them, the free sky above and what they give.
use super::cooking::SimulationArea;
use super::noise::Noise;
use super::*;
use crate::decor::Decor;
use crate::players::EffectChange;
use std::collections::BTreeMap;
use zerqon_blocks::StateId;
use zerqon_inventory::EFFECT_NAMES;
use zerqon_world::ChunkKey;

/// Beacons look at the world and give their effects every four seconds.
const PERIOD: u64 = 80;
const MOST_LEVELS: u8 = 4;
/// Speed, haste, resistance, jump boost, strength and regeneration, each with
/// the levels that it needs.
const POWERS: [(u8, u8); 6] = [(0, 1), (2, 1), (10, 2), (7, 2), (4, 3), (9, 4)];
/// Ambient, visible and with an icon.
const FLAGS: u8 = 7;

/// The levels of every beacon that was seen in this run.
#[derive(Default)]
pub(super) struct Beacons(Mutex<BTreeMap<[i32; 3], u8>>);

impl Beacons {
    pub(super) fn levels(&self, at: [i32; 3]) -> u8 {
        self.0
            .lock()
            .unwrap_or_else(|error| error.into_inner())
            .get(&at)
            .copied()
            .unwrap_or(0)
    }
}

pub(crate) fn effect_id(name: &str) -> Option<u8> {
    EFFECT_NAMES
        .iter()
        .position(|known| *known == name)
        .map(|id| id as u8)
}

fn needed(effect: Option<u8>) -> Option<u8> {
    let Some(effect) = effect else {
        return Some(0);
    };
    POWERS
        .iter()
        .find(|(power, _)| *power == effect)
        .map(|(_, levels)| *levels)
}

/// Whether a beacon of so many levels may get these effects.
pub(super) fn allowed([first, second]: [Option<u8>; 2], levels: u8) -> bool {
    if second.is_some() && levels < MOST_LEVELS {
        return false;
    }
    let (Some(one), Some(two)) = (needed(first), needed(second)) else {
        return false;
    };
    one <= levels && two <= levels && one < MOST_LEVELS && (two == 0 || two == 4 || first == second)
}

/// The full layers of precious blocks below a beacon.
fn pyramid([x, y, z]: [i32; 3], precious: impl Fn([i32; 3]) -> bool) -> u8 {
    (1..=i32::from(MOST_LEVELS))
        .take_while(|&layer| {
            (x - layer..=x + layer)
                .all(|x| (z - layer..=z + layer).all(|z| precious([x, y - layer, z])))
        })
        .count() as u8
}

impl State {
    pub(super) async fn tick_beacons(&self, tick: u64) -> Result<()> {
        if !tick.is_multiple_of(PERIOD) {
            return Ok(());
        }
        for dimension in Dimension::ALL {
            let (Some(world), Some(rules)) = (self.world_in(dimension), &self.blocks) else {
                continue;
            };
            let Some(area) = SimulationArea::for_world(world)? else {
                continue;
            };
            let chunks: BTreeMap<_, _> = world
                .cached_chunks()?
                .into_iter()
                .map(|chunk| (ChunkKey::new(chunk.x, chunk.z), chunk))
                .collect();
            let mut found = Vec::new();
            for chunk in chunks.values() {
                if !area.contains(chunk.x, chunk.z) {
                    continue;
                }
                for (x, y, z, record) in chunk.block_entities() {
                    if let Some(Decor::Beacon { primary, secondary }) = Decor::read(record) {
                        let at = [chunk.x * 16 + i32::from(x), y, chunk.z * 16 + i32::from(z)];
                        let powers =
                            [primary, secondary].map(|name| name.and_then(|name| effect_id(&name)));
                        found.push((at, powers));
                    }
                }
            }
            let block = |[x, y, z]: [i32; 3]| {
                let chunk = chunks.get(&crate::menus::chunk_key([x, y, z]))?;
                chunk.get_block(x.rem_euclid(16) as u8, y, z.rem_euclid(16) as u8)
            };
            let precious = |at| {
                block(at)
                    .and_then(|id| rules.state(StateId(id)).ok())
                    .is_some_and(|state| {
                        let tag = world.data.block_tag("minecraft:beacon_base_blocks");
                        tag.is_some_and(|names| names.contains(state.key()))
                    })
            };
            let top = dimension.min_y() + dimension.height() as i32;
            let clear = |[x, y, z]: [i32; 3]| {
                (y + 1..top).filter_map(|y| block([x, y, z])).all(|id| {
                    zerqon_blocks::light(id).1 < 15
                        || rules
                            .state(StateId(id))
                            .is_ok_and(|state| state.key() == "minecraft:bedrock")
                })
            };
            let mut noises = Vec::new();
            let mut say = |at, name: &str| {
                let name = format!("minecraft:block.beacon.{name}");
                noises.push(Noise::sound(&name, 4, at, [1.0, 1.0], None));
            };
            let mut active = Vec::new();
            let mut built = Vec::new();
            {
                let mut known = world.beacons.0.lock().map_err(|_| "beacons poisoned")?;
                let mut now = BTreeMap::new();
                for (at, powers) in found {
                    let before = known.remove(&at).unwrap_or(0);
                    let beam = clear(at);
                    let levels = if beam { pyramid(at, precious) } else { before };
                    now.insert(at, levels);
                    match (before, levels) {
                        (0, 1..) => {
                            say(at, "activate");
                            built.push((at, levels));
                        }
                        (1.., 0) => say(at, "deactivate"),
                        _ => {}
                    }
                    if beam && levels > 0 {
                        say(at, "ambient");
                        active.push((at, levels, powers));
                    }
                }
                // The rest is gone, or nobody is near it any more.
                for (at, levels) in std::mem::replace(&mut *known, now) {
                    if levels > 0 && block(at).is_some() {
                        say(at, "deactivate");
                    }
                }
            }
            world.make_noise(&noises)?;
            for (at, levels) in built {
                let deed = crate::deeds::Deed::Beacon(i32::from(levels));
                let reach = [10.5, 7.5, 10.5];
                self.players.tell_near(dimension, at, reach, &deed)?;
            }
            if active.is_empty() {
                continue;
            }
            let _gameplay = self.gameplay.read().await;
            for player in self.players.snapshots()? {
                if player.dimension != dimension {
                    continue;
                }
                for &(at, levels, powers) in &active {
                    if in_reach(at, levels, player.position.xyz) {
                        self.players.change_effects(
                            player.uuid,
                            player.id,
                            EffectChange::Apply {
                                effects: &gifts(levels, powers),
                                strength: 1.0,
                                flags: FLAGS,
                            },
                        )?;
                    }
                }
            }
        }
        Ok(())
    }
}

/// Up to 50 blocks to every side, and everything above.
fn in_reach(at: [i32; 3], levels: u8, player: [f64; 3]) -> bool {
    const HALF_WIDTH: f64 = 0.3;
    const HEIGHT: f64 = 1.8;
    let range = f64::from(levels) * 10.0 + 10.0;
    let side = |axis: usize| {
        let low = f64::from(at[axis]) - range - HALF_WIDTH;
        (low..f64::from(at[axis]) + 1.0 + range + HALF_WIDTH).contains(&player[axis])
    };
    side(0) && side(2) && player[1] + HEIGHT > f64::from(at[1]) - range
}

fn gifts(levels: u8, [first, second]: [Option<u8>; 2]) -> Vec<(u8, u8, i32)> {
    let Some(primary) = first else {
        return Vec::new();
    };
    let ticks = (9 + i32::from(levels) * 2) * 20;
    let strong = levels >= MOST_LEVELS && second == first;
    let mut effects = vec![(primary, u8::from(strong), ticks)];
    if levels >= MOST_LEVELS
        && !strong
        && let Some(second) = second
    {
        effects.push((second, 0, ticks));
    }
    effects
}

#[cfg(test)]
mod tests {
    use super::*;

    const SPEED: Option<u8> = Some(0);
    const REGENERATION: Option<u8> = Some(9);

    #[test]
    fn powers_need_their_levels() {
        assert!(allowed([SPEED, None], 1));
        assert!(!allowed([Some(10), None], 1));
        assert!(!allowed([REGENERATION, None], 4));
        assert!(allowed([SPEED, REGENERATION], 4));
        assert!(allowed([SPEED, SPEED], 4));
        assert!(!allowed([SPEED, Some(2)], 4));
        assert!(!allowed([SPEED, REGENERATION], 3));
        assert!(!allowed([Some(19), None], 4));
        assert_eq!(gifts(1, [SPEED, None]), [(0, 0, 220)]);
        assert_eq!(gifts(4, [SPEED, SPEED]), [(0, 1, 340)]);
        assert_eq!(gifts(4, [SPEED, REGENERATION]), [(0, 0, 340), (9, 0, 340)]);
    }

    #[test]
    fn a_pyramid_counts_only_full_layers() {
        let full = |height: i32| {
            move |[x, y, z]: [i32; 3]| {
                let layer = -y;
                (1..=height).contains(&layer) && x.abs() <= layer && z.abs() <= layer
            }
        };
        assert_eq!(pyramid([0; 3], full(3)), 3);
        assert_eq!(pyramid([0; 3], full(9)), 4);
        let holed = |at: [i32; 3]| full(4)(at) && at != [2, -2, 2];
        assert_eq!(pyramid([0; 3], holed), 1);
    }
}
