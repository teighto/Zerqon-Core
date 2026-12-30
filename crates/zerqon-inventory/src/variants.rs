//! Additional structured 26.3 item components. Registry-backed decorations
//! keep their resource names across saves, even if a registry changes order.
use crate::{
    ItemError,
    catalog::{read_bounded, valid_identifier},
};
use serde::{Deserialize, Serialize};
use std::{collections::HashSet, path::Path};

/// Dyes in the order of their ids.
pub const DYE_NAMES: [&str; 16] = [
    "white",
    "orange",
    "magenta",
    "light_blue",
    "yellow",
    "lime",
    "pink",
    "gray",
    "light_gray",
    "cyan",
    "purple",
    "blue",
    "brown",
    "green",
    "red",
    "black",
];

pub(crate) const MAX_EFFECTS: usize = 64;
pub(crate) const MAX_LAYERS: usize = 16;
pub(crate) const MAX_EXPLOSIONS: usize = 256;
pub(crate) const MAX_COLORS: usize = 256;
pub(crate) const MAX_HIDDEN: usize = 256;

#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct StewEffect {
    pub id: u8,
    pub duration: i32,
}

#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct BannerLayer {
    pub pattern: String,
    pub color: u8,
}

#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ArmorTrim {
    pub material: String,
    pub pattern: String,
}

#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct TooltipDisplay {
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub hide_tooltip: bool,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub hidden_components: Vec<String>,
}

#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct FireworkExplosion {
    pub shape: u8,
    pub colors: Vec<i32>,
    pub fade_colors: Vec<i32>,
    pub has_trail: bool,
    pub has_twinkle: bool,
}

impl FireworkExplosion {
    pub(crate) fn valid(&self) -> bool {
        self.shape <= 4 && self.colors.len() <= MAX_COLORS && self.fade_colors.len() <= MAX_COLORS
    }
}

#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Fireworks {
    pub flight_duration: u8,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub explosions: Vec<FireworkExplosion>,
}

impl Fireworks {
    pub(crate) fn valid(&self) -> bool {
        // Keep the entire rocket below the 16 KiB component budget, even
        // when a plugin constructs its patch without going through the wire.
        self.explosions.len() <= MAX_EXPLOSIONS
            && self.explosions.iter().all(FireworkExplosion::valid)
            && self
                .explosions
                .iter()
                .map(|e| e.colors.len() + e.fade_colors.len())
                .sum::<usize>()
                <= 2048
    }
}

#[derive(Clone, Debug, Default)]
pub(crate) struct Decorations {
    pub paintings: Vec<String>,
    pub banners: Vec<String>,
    pub trim_materials: Vec<String>,
    pub trim_patterns: Vec<String>,
}

impl Decorations {
    pub fn load(directory: &Path) -> Result<Self, ItemError> {
        #[derive(Deserialize)]
        struct Sync {
            registries: Vec<Registry>,
        }
        #[derive(Deserialize)]
        struct Registry {
            name: String,
            entries: Vec<Entry>,
        }
        #[derive(Deserialize)]
        struct Entry {
            id: String,
        }
        let bytes = read_bounded(&directory.join("registries-sync.json"), 8 * 1024 * 1024)?;
        let sync = serde_json::from_slice::<Sync>(&bytes)?;
        let mut result = Self::default();
        for registry in sync.registries {
            let names = match registry.name.as_str() {
                "minecraft:painting_variant" => &mut result.paintings,
                "minecraft:banner_pattern" => &mut result.banners,
                "minecraft:trim_material" => &mut result.trim_materials,
                "minecraft:trim_pattern" => &mut result.trim_patterns,
                _ => continue,
            };
            if !names.is_empty() || registry.entries.is_empty() || registry.entries.len() > 1024 {
                return Err(ItemError::Invalid("invalid decoration registry"));
            }
            let mut seen = HashSet::new();
            for entry in &registry.entries {
                if !valid_identifier(&entry.id) || !seen.insert(&entry.id) {
                    return Err(ItemError::Invalid("invalid decoration registry name"));
                }
                names.push(entry.id.clone());
            }
        }
        Ok(result)
    }
}
