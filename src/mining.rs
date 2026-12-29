use crate::Result;
use serde::Deserialize;
use std::{collections::BTreeMap, sync::OnceLock};
use zerqon_inventory::{ItemCatalog, ItemStack, Slot, ValidatedPatch};

#[derive(Deserialize)]
struct Definition {
    hardness: f32,
    requires_tool: bool,
    tool: Option<String>,
    #[serde(default)]
    incorrect: u8,
}
static BLOCKS: OnceLock<BTreeMap<String, Definition>> = OnceLock::new();

pub struct Profile {
    pub ticks: u32,
    pub drop: Slot,
    pub wear: bool,
}

pub fn profile(block: &str, held: &Slot, catalog: &ItemCatalog) -> Result<Profile> {
    let blocks = BLOCKS.get_or_init(|| {
        serde_json::from_str(include_str!(
            "../crates/zerqon-blocks/assets/mining-26.3.json"
        ))
        .expect("embedded official mining definitions")
    });
    let definition = blocks.get(block).ok_or("Unknown block mining properties")?;
    if definition.hardness < 0.0 {
        return Err("This block cannot be mined in Survival".into());
    }
    let tool = held
        .as_ref()
        .map(|stack| catalog.item(stack.item()))
        .transpose()?;
    let name = tool.map_or("", |tool| {
        tool.key.strip_prefix("minecraft:").unwrap_or(&tool.key)
    });
    let material = [
        "wooden",
        "golden",
        "stone",
        "copper",
        "iron",
        "diamond",
        "netherite",
    ]
    .iter()
    .position(|prefix| name.starts_with(&format!("{prefix}_")));
    let matches = definition
        .tool
        .as_ref()
        .is_some_and(|kind| name.ends_with(&format!("_{kind}")));
    let correct = matches && material.is_some_and(|tier| definition.incorrect & (1 << tier) == 0);
    let harvest = !definition.requires_tool || correct;
    let speed = if matches {
        material.map_or(1.0, |tier| [2.0, 12.0, 4.0, 5.0, 6.0, 8.0, 9.0][tier])
    } else {
        1.0
    };
    let ticks = if definition.hardness == 0.0 {
        0
    } else {
        (definition.hardness * f32::from(if harvest { 30u8 } else { 100u8 }) / speed).ceil() as u32
    };
    let key = block.strip_prefix("minecraft:").unwrap_or(block);
    let drop = if !harvest
        || key.ends_with("_leaves")
        || matches!(
            key,
            "glass"
                | "glass_pane"
                | "ice"
                | "fire"
                | "tall_grass"
                | "short_grass"
                | "powder_snow"
                | "snow"
                | "snow_block"
        ) {
        None
    } else {
        let key = match key {
            "stone" => "cobblestone",
            "deepslate" => "cobbled_deepslate",
            "grass_block" | "podzol" | "mycelium" | "dirt_path" | "farmland" => "dirt",
            "coal_ore" | "deepslate_coal_ore" => "coal",
            "iron_ore" | "deepslate_iron_ore" => "raw_iron",
            "copper_ore" | "deepslate_copper_ore" => "raw_copper",
            "gold_ore" | "deepslate_gold_ore" => "raw_gold",
            "diamond_ore" | "deepslate_diamond_ore" => "diamond",
            "emerald_ore" | "deepslate_emerald_ore" => "emerald",
            "redstone_ore" | "deepslate_redstone_ore" => "redstone",
            "lapis_ore" | "deepslate_lapis_ore" => "lapis_lazuli",
            other => other,
        };
        catalog
            .item_id(&format!("minecraft:{key}"))
            .map(|id| ItemStack::new(id, 1, ValidatedPatch::default()))
            .transpose()?
    };
    Ok(Profile {
        ticks,
        drop,
        wear: definition.hardness > 0.0 && tool.is_some_and(|tool| tool.max_damage.is_some()),
    })
}

pub fn harvest(
    state: zerqon_blocks::State<'_>,
    tool: &Slot,
    catalog: &ItemCatalog,
    mut roll: u64,
) -> Result<Option<Vec<ItemStack>>> {
    let mut next_roll = || {
        roll = roll.wrapping_add(0x9e3779b97f4a7c15);
        let mut x = roll;
        x = (x ^ (x >> 30)).wrapping_mul(0xbf58476d1ce4e5b9);
        x = (x ^ (x >> 27)).wrapping_mul(0x94d049bb133111eb);
        x ^ (x >> 31)
    };
    let mut items = Vec::new();
    if matches!(state.key(), "minecraft:snow" | "minecraft:snow_block") {
        let Some(tool) = tool else {
            return Ok(Some(Vec::new()));
        };
        if !catalog.item(tool.item())?.key.ends_with("_shovel") {
            return Ok(Some(Vec::new()));
        }
        let silk = catalog
            .effective_component(tool, "minecraft:enchantments")?
            .is_some_and(|levels| levels["minecraft:silk_touch"].as_u64().unwrap_or(0) > 0);
        let layers = if state.key() == "minecraft:snow_block" {
            8
        } else {
            state
                .property("layers")
                .and_then(|s| s.parse::<u8>().ok())
                .filter(|n| (1..=8).contains(n))
                .ok_or("Invalid snow layers")?
        };
        items.push(match (silk, layers, state.key()) {
            (true, 8, _) => ("minecraft:snow_block", 1),
            (true, _, _) => ("minecraft:snow", layers),
            (false, _, "minecraft:snow_block") => ("minecraft:snowball", 4),
            _ => ("minecraft:snowball", layers),
        });
    } else if let Some(crop) = zerqon_blocks::Crop::from_block(state.key()) {
        if crop == zerqon_blocks::Crop::Pitcher && state.property("half") == Some("upper") {
            return Ok(Some(Vec::new()));
        }
        let age = state
            .property("age")
            .and_then(|age| age.parse::<u8>().ok())
            .ok_or("Invalid crop age")?;
        if age < crop.mature_age() {
            items.push((crop.seed(), 1));
        } else {
            let bonus = (0..3).filter(|_| next_roll() % 7 < 4).count() as u8;
            match crop {
                zerqon_blocks::Crop::Wheat | zerqon_blocks::Crop::Beetroot => {
                    items.push((
                        if crop == zerqon_blocks::Crop::Wheat {
                            "minecraft:wheat"
                        } else {
                            "minecraft:beetroot"
                        },
                        1,
                    ));
                    items.push((crop.seed(), 1 + bonus));
                }
                zerqon_blocks::Crop::Carrot | zerqon_blocks::Crop::Potato => {
                    items.push((crop.seed(), 2 + bonus));
                    if crop == zerqon_blocks::Crop::Potato && next_roll().is_multiple_of(50) {
                        items.push(("minecraft:poisonous_potato", 1));
                    }
                }
                zerqon_blocks::Crop::Melon | zerqon_blocks::Crop::Pumpkin => {
                    if bonus > 0 { items.push((crop.seed(),bonus)); }
                }
                zerqon_blocks::Crop::Torchflower => items.push(("minecraft:torchflower", 1)),
                zerqon_blocks::Crop::Pitcher => items.push(("minecraft:pitcher_plant",1)),
            }
        }
    } else if matches!(state.key(), "minecraft:attached_melon_stem" | "minecraft:attached_pumpkin_stem") {
        let count = (0..3).filter(|_| next_roll()%15<10).count() as u8;
        if count>0 {
            items.push((if state.key()=="minecraft:attached_melon_stem" {"minecraft:melon_seeds"}else{"minecraft:pumpkin_seeds"},count));
        }
    } else if state.key()=="minecraft:melon" {
        let silk = tool.as_ref().map(|tool|catalog.effective_component(tool,"minecraft:enchantments")).transpose()?.flatten()
            .is_some_and(|levels|levels["minecraft:silk_touch"].as_u64().unwrap_or(0)>0);
        items.push(if silk {("minecraft:melon",1)} else {("minecraft:melon_slice",3+(next_roll()%5) as u8)});
    } else if state.key()=="minecraft:nether_wart" {
        items.push(("minecraft:nether_wart",if state.property("age")==Some("3"){2+(next_roll()%3) as u8}else{1}));
    } else if state.key()=="minecraft:sweet_berry_bush" {
        match state.property("age"){
            Some("2")=>items.push(("minecraft:sweet_berries",1+(next_roll()%2) as u8)),
            Some("3")=>items.push(("minecraft:sweet_berries",2+(next_roll()%2) as u8)),
            _=>{}
        }
    } else if zerqon_blocks::Catalog::growing_plant(state.key()) {
        return Ok(Some(vec![ItemStack::new(catalog.item_id(state.key()).ok_or("Missing plant item")?,1,ValidatedPatch::default())?]));
    } else if state.key() == "minecraft:short_grass" {
        if tool
            .as_ref()
            .is_some_and(|item| Some(item.item()) == catalog.item_id("minecraft:shears"))
        {
            items.push(("minecraft:short_grass", 1));
        } else if next_roll().is_multiple_of(8) {
            items.push(("minecraft:wheat_seeds", 1));
        }
    } else {
        return Ok(None);
    }
    let stacks = items
        .into_iter()
        .map(|(name, n)| {
            ItemStack::new(
                catalog.item_id(name).ok_or("Missing harvest item")?,
                n,
                ValidatedPatch::default(),
            )
            .map_err(Into::into)
        })
        .collect::<Result<Vec<_>>>()?;
    Ok(Some(stacks))
}
