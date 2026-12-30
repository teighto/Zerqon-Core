use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum GameMode {
    Survival,
    #[default]
    Creative,
    Adventure,
    Spectator,
}

impl GameMode {
    pub(crate) fn name(self) -> &'static str {
        match self {
            Self::Survival => "survival",
            Self::Creative => "creative",
            Self::Adventure => "adventure",
            Self::Spectator => "spectator",
        }
    }

    /// Reads a name or the number that the client uses.
    pub(crate) fn parse(text: &str) -> Option<Self> {
        Some(match text {
            "survival" | "0" => Self::Survival,
            "creative" | "1" => Self::Creative,
            "adventure" | "2" => Self::Adventure,
            "spectator" | "3" => Self::Spectator,
            _ => return None,
        })
    }

    /// The name in the language of each client.
    pub(crate) fn key(self) -> &'static str {
        match self {
            Self::Survival => "gameMode.survival",
            Self::Creative => "gameMode.creative",
            Self::Adventure => "gameMode.adventure",
            Self::Spectator => "gameMode.spectator",
        }
    }

    pub(crate) fn title(self) -> &'static str {
        match self {
            Self::Survival => "Survival Mode",
            Self::Creative => "Creative Mode",
            Self::Adventure => "Adventure Mode",
            Self::Spectator => "Spectator Mode",
        }
    }

    /// Can be hurt, gets hungry and uses up items.
    pub(crate) fn mortal(self) -> bool {
        matches!(self, Self::Survival | Self::Adventure)
    }

    /// May break and place blocks.
    pub(crate) fn builds(self) -> bool {
        matches!(self, Self::Survival | Self::Creative)
    }

    pub(crate) fn flies(self) -> bool {
        matches!(self, Self::Creative | Self::Spectator)
    }
}

impl From<GameMode> for i32 {
    fn from(mode: GameMode) -> Self {
        match mode {
            GameMode::Survival => 0,
            GameMode::Creative => 1,
            GameMode::Adventure => 2,
            GameMode::Spectator => 3,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn serialized_modes_have_explicit_names_and_protocol_ids() {
        for (mode, name, id) in [
            (GameMode::Survival, "survival", 0),
            (GameMode::Creative, "creative", 1),
            (GameMode::Adventure, "adventure", 2),
            (GameMode::Spectator, "spectator", 3),
        ] {
            assert_eq!(
                [name, &id.to_string()].map(GameMode::parse),
                [Some(mode); 2]
            );
            assert_eq!(mode.name(), name);
            assert_eq!(serde_json::to_value(mode).unwrap(), name);
            assert_eq!(
                serde_json::from_value::<GameMode>(name.into()).unwrap(),
                mode
            );
            assert_eq!(i32::from(mode), id);
        }
        assert_eq!(GameMode::default(), GameMode::Creative);
        for invalid in ["unknown", "CREATIVE", "0"] {
            assert!(serde_json::from_value::<GameMode>(invalid.into()).is_err());
        }
        assert!(serde_json::from_value::<GameMode>(0.into()).is_err());
    }
}
