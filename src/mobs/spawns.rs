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

/// What appears in some buildings, whatever their biome is.
pub(super) fn inside(building: &str, category: Category) -> Option<&'static Spawns> {
    type Tables = BTreeMap<&'static str, BTreeMap<Category, Spawns>>;
    static TABLES: OnceLock<Tables> = OnceLock::new();
    let tables = TABLES.get_or_init(|| {
        let fortress = [
            (MobKind::Blaze, 10, 2, 3),
            (MobKind::ZombifiedPiglin, 5, 4, 4),
            (MobKind::WitherSkeleton, 8, 5, 5),
            (MobKind::Skeleton, 2, 5, 5),
            (MobKind::MagmaCube, 3, 4, 4),
        ];
        let one = |kind| vec![(kind, 1, 1, 1)];
        let mut tables = Tables::new();
        for (building, category, lines) in [
            ("fortress", Category::Monster, fortress.to_vec()),
            ("swamp_hut", Category::Monster, one(MobKind::Witch)),
            ("swamp_hut", Category::Creature, one(MobKind::Cat)),
            (
                "pillager_outpost",
                Category::Monster,
                one(MobKind::Pillager),
            ),
        ] {
            let groups = read([(category.name().to_owned(), lines)].into());
            let own = tables.entry(building).or_default();
            own.insert(category, Spawns { groups });
        }
        tables
    });
    tables.get(building)?.get(&category)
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
        let fortress = inside("fortress", Category::Monster).unwrap();
        assert_eq!(fortress.groups[&Category::Monster].len(), 5);
        assert!(inside("fortress", Category::Creature).is_none());
    }
}
