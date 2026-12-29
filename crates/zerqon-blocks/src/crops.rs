#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Crop {
    Wheat,
    Carrot,
    Potato,
    Beetroot,
    Melon,
    Pumpkin,
    Torchflower,
    Pitcher,
}

impl Crop {
    pub fn from_seed(seed: &str) -> Option<Self> {
        match seed {
            "minecraft:wheat_seeds" => Some(Self::Wheat),
            "minecraft:carrot" => Some(Self::Carrot),
            "minecraft:potato" => Some(Self::Potato),
            "minecraft:beetroot_seeds" => Some(Self::Beetroot),
            "minecraft:melon_seeds" => Some(Self::Melon),
            "minecraft:pumpkin_seeds" => Some(Self::Pumpkin),
            "minecraft:torchflower_seeds" => Some(Self::Torchflower),
            "minecraft:pitcher_pod" => Some(Self::Pitcher),
            _ => None,
        }
    }
    pub fn from_block(block: &str) -> Option<Self> {
        match block {
            "minecraft:wheat" => Some(Self::Wheat),
            "minecraft:carrots" => Some(Self::Carrot),
            "minecraft:potatoes" => Some(Self::Potato),
            "minecraft:beetroots" => Some(Self::Beetroot),
            "minecraft:melon_stem" => Some(Self::Melon),
            "minecraft:pumpkin_stem" => Some(Self::Pumpkin),
            "minecraft:torchflower_crop" => Some(Self::Torchflower),
            "minecraft:pitcher_crop" => Some(Self::Pitcher),
            _ => None,
        }
    }
    pub fn block(self) -> &'static str {
        match self {
            Self::Wheat => "minecraft:wheat",
            Self::Carrot => "minecraft:carrots",
            Self::Potato => "minecraft:potatoes",
            Self::Beetroot => "minecraft:beetroots",
            Self::Melon => "minecraft:melon_stem",
            Self::Pumpkin => "minecraft:pumpkin_stem",
            Self::Torchflower => "minecraft:torchflower_crop",
            Self::Pitcher => "minecraft:pitcher_crop",
        }
    }
    pub fn seed(self) -> &'static str {
        match self {
            Self::Wheat => "minecraft:wheat_seeds",
            Self::Carrot => "minecraft:carrot",
            Self::Potato => "minecraft:potato",
            Self::Beetroot => "minecraft:beetroot_seeds",
            Self::Melon => "minecraft:melon_seeds",
            Self::Pumpkin => "minecraft:pumpkin_seeds",
            Self::Torchflower => "minecraft:torchflower_seeds",
            Self::Pitcher => "minecraft:pitcher_pod",
        }
    }
    pub fn mature_age(self) -> u8 {
        match self {
            Self::Beetroot => 3,
            Self::Torchflower => 2,
            Self::Pitcher => 4,
            _ => 7,
        }
    }
}
