//! Every block of the game can be placed by hand on something and broken.
use std::collections::{BTreeMap, BTreeSet};
use zerqon_blocks::*;

fn context(creative: bool) -> Interaction<'static> {
    Interaction {
        eye: [0.5, 2.62, 2.5],
        block_range: 5.0,
        creative,
        operator: true,
        bounds: Bounds::default(),
        blockers: &[],
    }
}

#[test]
fn every_block_item_can_be_placed() {
    let catalog = Catalog::embedded().unwrap();
    let plain = BTreeMap::new();
    let supports = [
        "stone",
        "grass_block",
        "farmland",
        "soul_sand",
        "sand",
        "jungle_log",
        "end_stone",
        "mycelium",
        "crimson_nylium",
        "obsidian",
        "soul_soil",
    ]
    .map(|key| {
        catalog
            .resolve(&format!("minecraft:{key}"), &plain)
            .unwrap()
    });
    let clicked = Position::new(0, 1, 0);
    let mut refused = BTreeSet::new();
    for item in 0..catalog.item_count() as u32 {
        if !matches!(catalog.item_block(item), Ok(Some(_))) {
            continue;
        }
        let name = catalog.item(item).unwrap().key.as_str();
        let placed = supports.iter().any(|&support| {
            [Direction::Up, Direction::North, Direction::Down]
                .into_iter()
                .any(|face| {
                    let view = |at| {
                        Some(if at == clicked {
                            support
                        } else {
                            catalog.air()
                        })
                    };
                    let request = Placement {
                        clicked,
                        face,
                        local_hit: [0.5, 0.5, 0.5],
                        look: [180.0, 0.0],
                        item,
                        secondary_use: false,
                        properties: &plain,
                    };
                    catalog
                        .plan_placement(&view, &context(true), &request)
                        .is_ok_and(|plan| !plan.changes().is_empty())
                })
        });
        if !placed {
            refused.insert(name.trim_start_matches("minecraft:").to_owned());
        }
    }
    // These need water, which has tests of its own.
    let expected = [
        "frogspawn",
        "kelp",
        "lily_pad",
        "seagrass",
        "small_dripleaf",
        "sugar_cane",
    ]
    .map(str::to_owned);
    assert_eq!(refused, expected.into());
}

#[test]
fn every_block_can_be_broken() {
    let catalog = Catalog::embedded().unwrap();
    let at = Position::new(0, 1, 0);
    for creative in [true, false] {
        for id in 0..catalog.state_count() as u32 {
            let block = catalog.state(StateId(id)).unwrap();
            let fluid = matches!(
                block.key(),
                "minecraft:water" | "minecraft:lava" | "minecraft:bubble_column"
            );
            let view = |p| Some(if p == at { StateId(id) } else { catalog.air() });
            let plan = catalog.plan_break(&view, &context(creative), at, None);
            assert_eq!(plan.is_err(), fluid, "{} {plan:?}", block.key());
            if let Ok(plan) = plan
                && !block.is_air()
            {
                assert!(!plan.changes().is_empty(), "{} stays", block.key());
            }
        }
    }
}
