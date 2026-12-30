use super::*;
use crate::{
    runtime::rules::{Edit, Rule},
    tnt::Blast,
};
use serde_json::Value;
use std::collections::BTreeMap;

type At = [i32; 3];

/// A block of stone with things on and in it, far from generated terrain.
pub(super) async fn scene(state: &Arc<State>) -> (Arc<World>, impl Fn(&str) -> u32 + use<>) {
    let world = Arc::clone(state.world.as_ref().unwrap());
    let blocks = Arc::clone(state.blocks.as_ref().unwrap());
    let block = move |text: &str| {
        let (name, properties) = text.split_once('[').unwrap_or((text, ""));
        let properties = properties
            .trim_end_matches(']')
            .split(',')
            .filter_map(|pair| pair.split_once('='))
            .map(|(name, value)| (name.to_owned(), value.to_owned()))
            .collect();
        blocks
            .resolve(&format!("minecraft:{name}"), &properties)
            .unwrap()
            .0
    };
    let mut edits = Vec::new();
    for x in 4..12 {
        for z in 4..12 {
            for y in 100..104 {
                edits.push(([x, y, z], block("stone")));
            }
        }
    }
    world.edit_blocks(edits).await.unwrap();
    (world, block)
}

pub(super) async fn at(world: &World, position: At) -> u32 {
    world.read_blocks(vec![position]).await.unwrap()[0]
}

pub(super) async fn fallen(state: &State) -> BTreeMap<String, u64> {
    let mut items = BTreeMap::new();
    for entity in state.drops.as_ref().unwrap().plugin_view().await.unwrap() {
        let item = &entity["item"];
        let name = item["item"].as_str().unwrap().to_owned();
        *items.entry(name).or_default() += item["count"].as_u64().unwrap();
    }
    items
}

#[tokio::test]
#[ignore = "requires prepared official Minecraft 26.3 data"]
async fn an_explosion_empties_chests_lights_tnt_and_drops_what_hung_on_broken_blocks() {
    let (_directory, state) = super::review_tests::state().await;
    let (world, block) = scene(&state).await;
    let items = state.items.as_ref().unwrap();
    let diamonds = zerqon_inventory::ItemStack::new(
        items.item_id("minecraft:diamond").unwrap(),
        5,
        Default::default(),
    )
    .unwrap();
    world
        .edit_blocks(vec![
            ([8, 103, 8], block("chest")),
            ([6, 103, 8], block("tnt")),
            ([9, 103, 9], block("obsidian")),
            ([7, 104, 7], block("oak_door[half=lower]")),
            ([7, 105, 7], block("oak_door[half=upper]")),
        ])
        .await
        .unwrap();
    world.redstone.bind(state.blocks.as_ref().unwrap());
    let slots = BTreeMap::from([(3, Some(diamonds))]);
    let filled = world.set_container_slots(&state, [8, 103, 8], slots).await;
    assert!(filled.unwrap());
    let tnt = state.tnt.as_ref().unwrap();
    let blast = Blast {
        power: 4.0,
        breaks: true,
        fire: false,
        source: crate::tnt::Source::Plugin,
    };
    tnt.explode([8.5, 104.5, 8.5], blast, &Value::Null)
        .await
        .unwrap();
    for gone in [[8, 103, 8], [6, 103, 8], [7, 104, 7], [7, 105, 7]] {
        assert_eq!(at(&world, gone).await, block("air"), "{gone:?}");
    }
    assert_eq!(at(&world, [9, 103, 9]).await, block("obsidian"));
    let items = fallen(&state).await;
    assert_eq!(items["minecraft:diamond"], 5, "{items:?}");
    assert_eq!(items["minecraft:chest"], 1, "{items:?}");
    assert_eq!(items["minecraft:oak_door"], 1, "{items:?}");
    assert!(items["minecraft:cobblestone"] > 5, "{items:?}");
    assert!(!items.contains_key("minecraft:tnt"), "{items:?}");
    assert_eq!(tnt.plugin_view().await.unwrap().len(), 1);
}

#[tokio::test]
#[ignore = "requires prepared official Minecraft 26.3 data"]
async fn game_rules_decide_what_explosions_do() {
    let (_directory, state) = super::review_tests::state().await;
    let (world, block) = scene(&state).await;
    let tnt = state.tnt.as_ref().unwrap();
    let center = [8.5, 104.5, 8.5];
    let below = [8, 103, 8];
    world
        .save_rule(Edit::Value(Rule::MobGriefing, 0))
        .await
        .unwrap();
    tnt.explode(center, Blast::CREEPER, &Value::Null)
        .await
        .unwrap();
    assert_eq!(at(&world, below).await, block("stone"));
    world
        .save_rule(Edit::Value(Rule::MobGriefing, 1))
        .await
        .unwrap();
    world
        .save_rule(Edit::Value(Rule::BlockDrops, 0))
        .await
        .unwrap();
    world
        .save_rule(Edit::Value(Rule::TntExplodes, 0))
        .await
        .unwrap();
    world
        .edit_blocks(vec![([7, 103, 8], block("tnt"))])
        .await
        .unwrap();
    tnt.explode(center, Blast::CREEPER, &Value::Null)
        .await
        .unwrap();
    assert_eq!(at(&world, below).await, block("air"));
    assert_eq!(at(&world, [7, 103, 8]).await, block("air"));
    assert!(fallen(&state).await.is_empty());
    assert!(tnt.plugin_view().await.unwrap().is_empty());
}

#[tokio::test]
#[ignore = "requires prepared official Minecraft 26.3 data"]
async fn water_protects_blocks_and_fire_stays_on_full_blocks() {
    let (_directory, state) = super::review_tests::state().await;
    let (world, block) = scene(&state).await;
    let tnt = state.tnt.as_ref().unwrap();
    let blast = Blast {
        power: 3.0,
        breaks: true,
        fire: true,
        source: crate::tnt::Source::Plugin,
    };
    world
        .edit_blocks(vec![([8, 104, 8], block("water"))])
        .await
        .unwrap();
    tnt.explode([8.5, 104.5, 8.5], blast, &Value::Null)
        .await
        .unwrap();
    assert_eq!(at(&world, [8, 103, 8]).await, block("stone"));
    world
        .edit_blocks(vec![([8, 104, 8], block("air"))])
        .await
        .unwrap();
    let mut burning = 0;
    for _ in 0..3 {
        tnt.explode([8.5, 104.5, 8.5], blast, &Value::Null)
            .await
            .unwrap();
        let mut cells = Vec::new();
        for x in 4..12 {
            for z in 4..12 {
                cells.extend((100..106).map(|y| [x, y, z]));
            }
        }
        let states = world.read_blocks(cells.clone()).await.unwrap();
        let states: BTreeMap<At, u32> = cells.into_iter().zip(states).collect();
        for ([x, y, z], _) in states.iter().filter(|(_, state)| **state == block("fire")) {
            burning += 1;
            assert_eq!(states[&[*x, y - 1, *z]], block("stone"));
        }
    }
    assert!(burning > 0);
}
