//! Registry probes for scripts/audit-gameplay.py. Reads an existing data directory.
use serde_json::{Value, json};
use std::{collections::BTreeMap, fs, path::Path};
use zerqon_blocks::{Bounds, Catalog, Crop, Direction, Interaction, Placement, Position};
use zerqon_entities::MobKind;
use zerqon_inventory::{
    CookingBook, CookingKind, CraftingRecipes, ItemCatalog, ItemId, StonecuttingBook,
    WorkstationBook,
};

type Result<T> = std::result::Result<T, Box<dyn std::error::Error>>;

fn item_tags(sync: &Value, items: &ItemCatalog) -> Result<BTreeMap<String, Value>> {
    let registry = sync["registries"]
        .as_array()
        .ok_or("missing tag registries")?
        .iter()
        .find(|r| r["name"] == "minecraft:item")
        .ok_or("missing item registry")?;
    let mut result = BTreeMap::new();
    for tag in registry["tags"].as_array().ok_or("missing item tags")? {
        let name = tag["name"].as_str().ok_or("invalid item tag")?;
        let mut members = Vec::new();
        for id in tag["ids"].as_array().ok_or("missing item IDs")? {
            let raw = id.as_u64().ok_or("invalid item ID")?;
            members.push(&items.item(ItemId(raw.try_into()?))?.key);
        }
        if result
            .insert(name.to_owned(), json!({"values":members}))
            .is_some()
        {
            return Err("duplicate item tag".into());
        }
    }
    Ok(result)
}

fn books(
    data: &Path,
    items: &ItemCatalog,
    recipes: &Path,
) -> Result<BTreeMap<String, Vec<String>>> {
    let sync: Value = serde_json::from_slice(&fs::read(data.join("tags-sync.json"))?)?;
    let tags = item_tags(&sync, items)?;
    let recipes = serde_json::from_slice(&fs::read(recipes)?)?;
    let mut report = BTreeMap::new();
    let stonecutting = StonecuttingBook::from_json(items, &recipes)?;
    let stations = WorkstationBook::from_json(items, &recipes, &tags, &sync)?;
    report.insert(
        "Smithing".into(),
        stations.smithing_recipe_ids().map(str::to_owned).collect(),
    );
    report.insert(
        "Brewing".into(),
        stations.brewing.recipe_ids().map(str::to_owned).collect(),
    );
    report.insert(
        "Stonecutter".into(),
        stonecutting.recipe_ids().map(str::to_owned).collect(),
    );
    for size in [2, 3] {
        let book = CraftingRecipes::from_json_for_grid(items, &recipes, &tags, size)?;
        report.insert(format!("{size}x{size}"), book.report().supported.clone());
    }
    // Fuel rules affect simulation, not which recipes the three books compile.
    let cooking = CookingBook::from_json(items, &recipes, &tags, BTreeMap::new())?;
    for kind in [
        CookingKind::Furnace,
        CookingKind::BlastFurnace,
        CookingKind::Smoker,
    ] {
        report.insert(
            format!("{kind:?}"),
            cooking.recipes(kind).report().supported.clone(),
        );
    }
    Ok(report)
}

fn placements(blocks: &Catalog) -> Result<BTreeMap<&str, String>> {
    let air = blocks.air();
    let stone = blocks.resolve("minecraft:stone", &BTreeMap::new())?;
    let base = Position::new(0, 63, 0);
    let scene = |p| Some(if p == base { stone } else { air });
    let actor = Interaction {
        eye: [0.5, 65.62, 3.5],
        block_range: 4.5,
        creative: false,
        operator: true,
        bounds: Bounds::default(),
        blockers: &[],
    };
    let mut result = BTreeMap::new();
    for id in 0..blocks.item_count() as u32 {
        if blocks.item_block(id)?.is_none() {
            continue;
        }
        let request = Placement {
            clicked: base,
            face: Direction::Up,
            local_hit: [0.5, 1.0, 0.5],
            look: [Direction::North.yaw(), 0.0],
            item: id,
            secondary_use: false,
            properties: &BTreeMap::new(),
        };
        let outcome = match blocks.plan_placement(&scene, &actor, &request) {
            Ok(p) if !p.changes().is_empty() => "accepted".to_string(),
            Ok(_) => "unchanged".to_string(),
            Err(error) => error.to_string(),
        };
        result.insert(blocks.item(id)?.key.as_str(), outcome);
    }
    Ok(result)
}

fn main() -> Result<()> {
    let args: Vec<_> = std::env::args_os().skip(1).collect();
    let [data, recipes] = args.as_slice() else {
        return Err("expected prepared data directory and recipe map".into());
    };
    let data = Path::new(data);
    let items = ItemCatalog::load(data)?;
    let blocks = Catalog::embedded()?;
    let mut crops = Vec::new();
    for id in 0..blocks.item_count() as u32 {
        if let Some(crop) = Crop::from_seed(&blocks.item(id)?.key) {
            crops.push(crop.block());
        }
    }
    let report = json!({
        "books": books(data,&items,Path::new(recipes))?,
        "mobs": MobKind::ALL.map(MobKind::identifier).to_vec(),
        "placements": placements(&blocks)?,
        "crops":crops,
        "block_states":blocks.state_count(),
        "items":items.item_count()
    });
    println!("{report}");
    Ok(())
}
