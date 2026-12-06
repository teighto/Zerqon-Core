#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Crop {
    Wheat,
    Carrot,
    Potato,
    Beetroot,
}

impl Crop {
    pub fn from_seed(seed: &str) -> Option<Self> {
        match seed {
            "minecraft:wheat_seeds" => Some(Self::Wheat),
            "minecraft:carrot" => Some(Self::Carrot),
            "minecraft:potato" => Some(Self::Potato),
            "minecraft:beetroot_seeds" => Some(Self::Beetroot),
            _ => None,
        }
    }
    pub fn from_block(block: &str) -> Option<Self> {
        match block {
            "minecraft:wheat" => Some(Self::Wheat),
            "minecraft:carrots" => Some(Self::Carrot),
            "minecraft:potatoes" => Some(Self::Potato),
            "minecraft:beetroots" => Some(Self::Beetroot),
            _ => None,
        }
    }
    pub fn block(self) -> &'static str {
        match self {
            Self::Wheat => "minecraft:wheat",
            Self::Carrot => "minecraft:carrots",
            Self::Potato => "minecraft:potatoes",
            Self::Beetroot => "minecraft:beetroots",
        }
    }
    pub fn seed(self) -> &'static str {
        match self {
            Self::Wheat => "minecraft:wheat_seeds",
            Self::Carrot => "minecraft:carrot",
            Self::Potato => "minecraft:potato",
            Self::Beetroot => "minecraft:beetroot_seeds",
        }
    }
    pub fn mature_age(self) -> u8 {
        if self == Self::Beetroot { 3 } else { 7 }
    }
}
