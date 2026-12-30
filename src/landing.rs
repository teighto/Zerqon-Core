//! What a fall ends on, for players and mobs alike.
use uuid::Uuid;
use zerqon_blocks::{Catalog, State, StateId};

/// How a block changes the harm of a fall.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct Landing {
    /// The part of the height that counts, and what the block adds to it.
    pub height: f64,
    pub extra: f64,
    /// Multiplies the harm itself.
    pub harm: f64,
    pub cause: &'static str,
}

impl Landing {
    pub(crate) const HARD: Self = Self {
        height: 1.0,
        extra: 0.0,
        harm: 1.0,
        cause: "minecraft:fall",
    };

    /// `careful` is somebody who sneaks and does not bounce.
    pub(crate) fn on(block: State<'_>, careful: bool) -> Self {
        let key = block.key().trim_start_matches("minecraft:");
        let hard = Self::HARD;
        match key {
            "hay_block" | "honey_block" => Self { harm: 0.2, ..hard },
            "slime_block" if !careful => Self { harm: 0.0, ..hard },
            "shelf_mushroom" => Self {
                height: 0.5,
                ..hard
            },
            _ if key.ends_with("_bed") => Self {
                height: 0.5,
                ..hard
            },
            "pointed_dripstone"
                if block.property("vertical_direction") == Some("up")
                    && block.property("thickness") == Some("tip") =>
            {
                Self {
                    extra: 2.5,
                    harm: 2.0,
                    cause: "minecraft:stalagmite",
                    ..hard
                }
            }
            _ => hard,
        }
    }

    /// The harm of a fall from this height. The first blocks are safe.
    pub(crate) fn damage(self, fallen: f64, safe: f64, scale: f64) -> f32 {
        let height = fallen * self.height + self.extra + 1e-6 - safe;
        (height * self.harm * scale).floor().max(0.0) as f32
    }
}

pub(crate) fn climbable(key: &str) -> bool {
    matches!(
        key,
        "minecraft:ladder"
            | "minecraft:vine"
            | "minecraft:scaffolding"
            | "minecraft:weeping_vines"
            | "minecraft:weeping_vines_plant"
            | "minecraft:twisting_vines"
            | "minecraft:twisting_vines_plant"
            | "minecraft:cave_vines"
            | "minecraft:cave_vines_plant"
    )
}

/// Whoever is inside this block starts to fall anew. An open trapdoor over a
/// ladder is a part of the ladder.
pub(crate) fn catches(block: State<'_>, below: Option<State<'_>>) -> bool {
    let key = block.key();
    climbable(key)
        || block.has_fluid()
        || matches!(
            key,
            "minecraft:cobweb" | "minecraft:sweet_berry_bush" | "minecraft:powder_snow"
        )
        || key.ends_with("_trapdoor")
            && block.property("open") == Some("true")
            && below.is_some_and(|below| {
                below.key() == "minecraft:ladder"
                    && below.property("facing") == block.property("facing")
            })
}

/// What is left of farmland and eggs when somebody comes down on them. The
/// eggs survive two falls of three.
pub(crate) fn broken(blocks: &Catalog, block: State<'_>, height: f64) -> Option<StateId> {
    let share = (Uuid::new_v4().as_u128() as u32) as f64 / 4_294_967_296.0;
    match block.key() {
        "minecraft:farmland" if share < height - 0.5 => {
            blocks.resolve("minecraft:dirt", &Default::default()).ok()
        }
        "minecraft:turtle_egg" if share < 1.0 / 3.0 => {
            let eggs: u8 = block.property("eggs")?.parse().ok()?;
            if eggs < 2 {
                return Some(blocks.air());
            }
            let left = (eggs - 1).to_string();
            blocks
                .with_properties(block.id(), [("eggs", left.as_str())])
                .ok()
        }
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::BTreeMap;
    use zerqon_blocks::Catalog;

    #[test]
    fn soft_blocks_break_a_fall_and_stalagmites_make_it_worse() {
        let blocks = Catalog::embedded().unwrap();
        let damage = |key: &str, values: &[(&str, &str)], careful, fallen| {
            let values: BTreeMap<_, _> = values
                .iter()
                .map(|(name, value)| ((*name).to_owned(), (*value).to_owned()))
                .collect();
            let id = blocks.resolve(key, &values).unwrap();
            Landing::on(blocks.state(id).unwrap(), careful).damage(fallen, 3.0, 1.0)
        };
        assert_eq!(damage("minecraft:stone", &[], false, 3.9), 0.0);
        assert_eq!(damage("minecraft:stone", &[], false, 4.0), 1.0);
        assert_eq!(damage("minecraft:stone", &[], false, 23.5), 20.0);
        assert_eq!(damage("minecraft:hay_block", &[], false, 23.5), 4.0);
        assert_eq!(damage("minecraft:slime_block", &[], false, 200.0), 0.0);
        assert_eq!(damage("minecraft:slime_block", &[], true, 10.0), 7.0);
        assert_eq!(damage("minecraft:red_bed", &[], false, 20.0), 7.0);
        let tip = [("vertical_direction", "up"), ("thickness", "tip")];
        assert_eq!(damage("minecraft:pointed_dripstone", &tip, false, 5.0), 9.0);
    }
}
