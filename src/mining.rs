//! How fast blocks are mined and whether the tool suits them.
use crate::Result;
use serde::Deserialize;
use serde_json::Value;
use std::{collections::BTreeMap, sync::OnceLock};
use zerqon_blocks::State;
use zerqon_inventory::{ItemCatalog, Slot};

#[derive(Deserialize)]
struct Definition {
    hardness: f32,
    requires_tool: bool,
}
static BLOCKS: OnceLock<BTreeMap<String, Definition>> = OnceLock::new();

/// What slows down or speeds up the miner besides the tool.
#[derive(Clone, Copy, Debug)]
pub(crate) struct Digger {
    /// Levels of Haste or Conduit Power, whichever is stronger.
    pub haste: f32,
    /// Levels of Mining Fatigue.
    pub fatigue: f32,
    pub eyes_in_water: bool,
    /// What an efficient tool adds, the speed of the player and the part of it
    /// that is left under water.
    pub efficiency: f32,
    pub speed: f32,
    pub underwater: f32,
    pub on_ground: bool,
}

impl Digger {
    /// Somebody on dry ground without effects.
    pub(crate) const STANDING: Self = Self {
        haste: 0.0,
        fatigue: 0.0,
        eyes_in_water: false,
        efficiency: 0.0,
        speed: 1.0,
        underwater: 0.2,
        on_ground: true,
    };
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct Profile {
    /// The part of the block mined in one tick.
    pub progress: f32,
    /// The block drops its loot and experience.
    pub harvests: bool,
    /// Damage to the tool.
    pub wear: u32,
}

fn definitions() -> &'static BTreeMap<String, Definition> {
    BLOCKS.get_or_init(|| {
        serde_json::from_str(include_str!(
            "../crates/zerqon-blocks/assets/mining-26.3.json"
        ))
        .expect("embedded official mining definitions")
    })
}

/// The hardness of every block, by name.
pub(crate) fn hardness() -> impl Iterator<Item = (&'static str, f32)> {
    definitions()
        .iter()
        .map(|(name, definition)| (name.as_str(), definition.hardness))
}

fn covers(blocks: &Value, block: State<'_>) -> bool {
    match blocks {
        Value::Array(blocks) => blocks.iter().any(|blocks| covers(blocks, block)),
        Value::String(name) => match name.strip_prefix('#') {
            Some(tag) => block.tagged(tag.trim_start_matches("minecraft:")),
            None => name == block.key(),
        },
        _ => false,
    }
}

/// Player.getDestroySpeed and BlockBehaviour.getDestroyProgress.
pub(crate) fn profile(
    block: State<'_>,
    held: &Slot,
    catalog: &ItemCatalog,
    digger: Digger,
) -> Result<Profile> {
    let definition = definitions()
        .get(block.key())
        .ok_or("Unknown block mining properties")?;
    let tool = match held {
        Some(stack) => catalog.effective_component(stack, "minecraft:tool")?,
        None => None,
    };
    let rules = tool.as_ref().and_then(|tool| tool["rules"].as_array());
    let rules = rules.map_or(&[][..], Vec::as_slice);
    let rule = |field: &str| {
        rules
            .iter()
            .filter(|rule| !rule[field].is_null())
            .find(|rule| covers(&rule["blocks"], block))
            .map(|rule| &rule[field])
    };
    let mut speed = rule("speed")
        .or_else(|| tool.as_ref()?.get("default_mining_speed"))
        .and_then(Value::as_f64)
        .unwrap_or(1.0) as f32;
    if speed > 1.0 {
        speed += digger.efficiency;
    }
    speed *= 1.0 + 0.2 * digger.haste;
    speed *= 0.3_f32.powf(digger.fatigue);
    speed *= digger.speed;
    if digger.eyes_in_water {
        speed *= digger.underwater;
    }
    if !digger.on_ground {
        speed /= 5.0;
    }
    let harvests = !definition.requires_tool
        || rule("correct_for_drops").and_then(Value::as_bool) == Some(true);
    let progress = if definition.hardness < 0.0 {
        0.0
    } else {
        speed / definition.hardness / if harvests { 30.0 } else { 100.0 }
    };
    let wear = match &tool {
        Some(tool) if definition.hardness != 0.0 => {
            tool["damage_per_block"].as_u64().unwrap_or(1) as u32
        }
        _ => 0,
    };
    Ok(Profile {
        progress,
        harvests,
        wear,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use zerqon_blocks::Catalog;
    use zerqon_inventory::ItemStack;

    /// Ticks until the block breaks.
    fn ticks(block: &str, tool: Option<&str>, efficiency: u8, digger: Digger) -> (u32, bool) {
        let level = f32::from(efficiency);
        let digger = Digger {
            efficiency: if level > 0.0 {
                level * level + 1.0
            } else {
                0.0
            },
            ..digger
        };
        let blocks = Catalog::embedded().unwrap();
        let items = crate::test_support::items();
        let state = blocks.resolve(block, &BTreeMap::new()).unwrap();
        let held = tool.map(|tool| {
            ItemStack::new(items.item_id(tool).unwrap(), 1, Default::default()).unwrap()
        });
        let profile = profile(blocks.state(state).unwrap(), &held, &items, digger).unwrap();
        ((1.0 / profile.progress).ceil() as u32, profile.harvests)
    }

    #[test]
    #[ignore = "requires official 26.3 data"]
    fn digging_takes_as_long_as_in_the_original_game() {
        let plain = Digger::STANDING;
        for (block, tool, efficiency, expected) in [
            ("minecraft:stone", None, 0, (150, false)),
            (
                "minecraft:stone",
                Some("minecraft:wooden_pickaxe"),
                0,
                (23, true),
            ),
            (
                "minecraft:stone",
                Some("minecraft:diamond_pickaxe"),
                5,
                (2, true),
            ),
            (
                "minecraft:obsidian",
                Some("minecraft:iron_pickaxe"),
                0,
                (834, false),
            ),
            (
                "minecraft:obsidian",
                Some("minecraft:diamond_pickaxe"),
                0,
                (188, true),
            ),
            ("minecraft:cobweb", Some("minecraft:shears"), 0, (8, true)),
            (
                "minecraft:cobweb",
                Some("minecraft:iron_sword"),
                0,
                (8, true),
            ),
            (
                "minecraft:white_wool",
                Some("minecraft:shears"),
                0,
                (5, true),
            ),
            ("minecraft:oak_leaves", None, 0, (6, true)),
            ("minecraft:dirt", None, 0, (15, true)),
        ] {
            assert_eq!(
                ticks(block, tool, efficiency, plain),
                expected,
                "{block} {tool:?}"
            );
        }
        let slow = Digger {
            eyes_in_water: true,
            on_ground: false,
            ..plain
        };
        assert_eq!(ticks("minecraft:dirt", None, 0, slow).0, 375);
        let helmet = Digger {
            eyes_in_water: true,
            underwater: 1.0,
            ..plain
        };
        assert_eq!(ticks("minecraft:dirt", None, 0, helmet).0, 15);
        let hasty = Digger {
            haste: 2.0,
            ..plain
        };
        assert_eq!(ticks("minecraft:dirt", None, 0, hasty).0, 11);
        let tired = Digger {
            fatigue: 1.0,
            ..plain
        };
        assert_eq!(ticks("minecraft:dirt", None, 0, tired).0, 50);
    }

    #[test]
    #[ignore = "requires official 26.3 data"]
    fn unbreakable_blocks_make_no_progress() {
        let blocks = Catalog::embedded().unwrap();
        let items = crate::test_support::items();
        let state = blocks
            .resolve("minecraft:bedrock", &BTreeMap::new())
            .unwrap();
        let profile = profile(
            blocks.state(state).unwrap(),
            &None,
            &items,
            Digger::STANDING,
        )
        .unwrap();
        assert_eq!(profile.progress, 0.0);
    }
}
