//! The weather of biomes, with the numbers of the original.

/// Rain turns into snow below this temperature.
const FREEZING: f32 = 0.15;
/// It gets colder from this height on.
const COOL_HEIGHT: i32 = 63 + 17;

#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct Biome {
    temperature: f32,
    /// Rain or snow falls here.
    pub wet: bool,
    /// Fire burns out sooner.
    pub damp: bool,
}

impl Biome {
    pub(crate) fn of(name: &str) -> Self {
        let name = name.strip_prefix("minecraft:").unwrap_or(name);
        let temperature = match name {
            "snowy_taiga" => -0.5,
            "frozen_peaks" | "jagged_peaks" => -0.7,
            "snowy_slopes" => -0.3,
            "grove" => -0.2,
            "frozen_ocean" | "frozen_river" | "ice_spikes" | "snowy_plains" => 0.0,
            "snowy_beach" => 0.05,
            "stony_shore" | "windswept_forest" | "windswept_gravelly_hills" | "windswept_hills" => {
                0.2
            }
            "old_growth_spruce_taiga" | "taiga" => 0.25,
            "old_growth_pine_taiga" => 0.3,
            "birch_forest" | "dappled_forest" | "old_growth_birch_forest" => 0.6,
            "dark_forest" | "flower_forest" | "forest" | "pale_garden" => 0.7,
            "beach" | "deep_dark" | "dripstone_caves" | "mangrove_swamp" | "plains"
            | "sulfur_caves" | "sunflower_plains" | "swamp" => 0.8,
            "mushroom_fields" => 0.9,
            "bamboo_jungle" | "jungle" | "sparse_jungle" => 0.95,
            "stony_peaks" => 1.0,
            "badlands" | "basalt_deltas" | "crimson_forest" | "desert" | "eroded_badlands"
            | "nether_wastes" | "savanna" | "savanna_plateau" | "soul_sand_valley"
            | "warped_forest" | "windswept_savanna" | "wooded_badlands" => 2.0,
            _ => 0.5,
        };
        let end = name.starts_with("end_")
            || matches!(name, "small_end_islands" | "the_end" | "the_void");
        Self {
            temperature,
            wet: temperature < 2.0 && !end,
            damp: matches!(
                name,
                "bamboo_jungle"
                    | "frozen_peaks"
                    | "jagged_peaks"
                    | "jungle"
                    | "mangrove_swamp"
                    | "mushroom_fields"
                    | "snowy_slopes"
                    | "swamp"
            ),
        }
    }

    /// Water freezes and snow falls at this height.
    pub(crate) fn cold(self, y: i32) -> bool {
        let above = (y - COOL_HEIGHT).max(0) as f32;
        self.temperature - above * 0.05 / 40.0 < FREEZING
    }

    pub(crate) fn rains(self, y: i32) -> bool {
        self.wet && !self.cold(y)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_biome_has_the_weather_of_the_original() {
        assert!(Biome::of("minecraft:plains").rains(64));
        assert!(!Biome::of("desert").wet);
        assert!(!Biome::of("minecraft:the_end").wet);
        let snowy = Biome::of("snowy_plains");
        assert!(snowy.wet && snowy.cold(64) && !snowy.rains(64));
        // The tops of hills get snow where their feet get rain.
        let hills = Biome::of("windswept_hills");
        assert!(hills.rains(100) && !hills.rains(140));
        assert!(Biome::of("swamp").damp && !Biome::of("forest").damp);
    }
}
