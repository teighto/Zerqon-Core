//! The official tables of what appears in which biome.
use std::{collections::BTreeMap, sync::OnceLock};
use zerqon_entities::{Category, MobKind, SpawnEntry, Spawns};

type Line = (MobKind, u32, u8, u8);

/// Written by tools/entity-data/generate.py.
const SOURCE: &str = include_str!("../assets/spawns-26.3.json");

pub(super) fn of(biome: &str) -> Option<&'static Spawns> {
    static TABLES: OnceLock<BTreeMap<String, Spawns>> = OnceLock::new();
    let tables = TABLES.get_or_init(|| {
        let source: BTreeMap<String, BTreeMap<String, Vec<Line>>> =
            serde_json::from_str(SOURCE).expect("the spawn tables are part of the program");
        source
            .into_iter()
            .map(|(biome, groups)| {
                (
                    biome,
                    Spawns {
                        groups: read(groups),
                    },
                )
            })
            .collect()
    });
    tables.get(biome.trim_start_matches("minecraft:"))
}

fn read(groups: BTreeMap<String, Vec<Line>>) -> BTreeMap<Category, Vec<SpawnEntry>> {
    Category::NATURAL
        .into_iter()
        .filter_map(|category| {
            let entries = groups.get(category.name())?.iter();
            let entries = entries.map(|&(kind, weight, low, high)| SpawnEntry {
                kind,
                weight,
                low,
                high,
            });
            Some((category, entries.collect()))
        })
        .collect()
}

/// How likely a new chunk of a biome begins with a herd.
pub(crate) fn herds(biome: &str) -> f64 {
    match biome.trim_start_matches("minecraft:") {
        "badlands" | "eroded_badlands" => 0.03,
        "wooded_badlands" => 0.04,
        "ice_spikes" | "snowy_plains" => 0.07,
        _ => 0.1,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn biomes_have_their_own_mobs() {
        let lives = |biome: &str, category, kind| {
            of(biome).unwrap().groups[&category]
                .iter()
                .any(|entry| entry.kind == kind)
        };
        assert!(lives("minecraft:desert", Category::Monster, MobKind::Husk));
        assert!(lives(
            "minecraft:plains",
            Category::Creature,
            MobKind::Horse
        ));
        assert!(!lives("minecraft:plains", Category::Monster, MobKind::Husk));
        assert!(lives(
            "minecraft:the_end",
            Category::Monster,
            MobKind::Enderman
        ));
        assert!(of("minecraft:nowhere").is_none());
    }
}
