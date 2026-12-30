use crate::{Direction, State};

/// Components with server-side signal behavior. Redstone ore, for example,
/// emits light when disturbed but never supplies a circuit.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum RedstonePart {
    Block,
    Lever,
    Button,
    Torch,
    Wire,
    Repeater,
    Comparator,
    Observer,
    /// Dispensers and droppers.
    Dispenser,
    Crafter,
    Piston,
    Head,
    Hopper,
    Lamp,
    Door,
    Gate,
    Tnt,
    /// Note blocks and bells sound once when power arrives.
    Note,
    Bell,
    /// Copper bulbs switch whenever power arrives.
    Bulb,
    /// No circuit part, but its content ripens on the same timers.
    Composter,
    /// Turning a page gives a short pulse.
    Lectern,
    /// Gives a signal while it plays.
    Jukebox,
    /// Trapped chests, as strong as the number of players that look inside.
    Trap,
    /// Powered shelves join their neighbors.
    Shelf,
    Daylight,
    /// Wooden and stone plates.
    Plate,
    /// Golden and iron plates count what lies on them.
    Weighted,
    /// Rails that carts notice when they get power.
    Track,
    /// Gives a signal under a cart.
    Detector,
}

impl State<'_> {
    pub fn redstone_part(self) -> Option<RedstonePart> {
        use RedstonePart::*;
        Some(match self.key() {
            "minecraft:redstone_block" => Block,
            "minecraft:lever" => Lever,
            "minecraft:redstone_torch" | "minecraft:redstone_wall_torch" => Torch,
            "minecraft:redstone_wire" => Wire,
            "minecraft:repeater" => Repeater,
            "minecraft:comparator" => Comparator,
            "minecraft:observer" => Observer,
            "minecraft:dispenser" | "minecraft:dropper" => Dispenser,
            "minecraft:crafter" => Crafter,
            "minecraft:piston" | "minecraft:sticky_piston" => Piston,
            "minecraft:piston_head" => Head,
            "minecraft:hopper" => Hopper,
            "minecraft:redstone_lamp" => Lamp,
            "minecraft:tnt" => Tnt,
            "minecraft:note_block" => Note,
            "minecraft:bell" => Bell,
            "minecraft:composter" => Composter,
            "minecraft:lectern" => Lectern,
            "minecraft:jukebox" => Jukebox,
            "minecraft:trapped_chest" => Trap,
            "minecraft:daylight_detector" => Daylight,
            key if key.ends_with("_shelf") => Shelf,
            key if key.ends_with("copper_bulb") => Bulb,
            key if key.ends_with("_button") => Button,
            "minecraft:rail" | "minecraft:powered_rail" | "minecraft:activator_rail" => Track,
            "minecraft:detector_rail" => Detector,
            key if key.contains("_weighted_pressure_plate") => Weighted,
            key if key.ends_with("_pressure_plate") => Plate,
            key if key.ends_with("_door") => Door,
            key if key.ends_with("_trapdoor") || key.ends_with("_fence_gate") => Gate,
            _ => return None,
        })
    }

    pub fn redstone_facing(self) -> Option<Direction> {
        self.property("facing").and_then(Direction::parse)
    }

    /// Whether both blocks are halves of one door, bed, plant or piston.
    pub fn same_body(self, other: State<'_>) -> bool {
        self.matches_piston_head(other)
            || other.matches_piston_head(self)
            || self.key() == other.key()
                && ["half", "part"].into_iter().any(|name| {
                    self.property(name).is_some() && self.property(name) != other.property(name)
                })
    }

    pub fn matches_piston_head(self, head: State<'_>) -> bool {
        self.redstone_part() == Some(RedstonePart::Piston)
            && self.property("extended") == Some("true")
            && head.redstone_part() == Some(RedstonePart::Head)
            && self.redstone_facing() == head.redstone_facing()
            && (self.key() == "minecraft:sticky_piston")
                == (head.property("type") == Some("sticky"))
    }

    /// Direction from an attached component to the block holding it.
    pub fn redstone_support(self) -> Option<Direction> {
        use RedstonePart::*;
        match self.redstone_part()? {
            Wire | Repeater | Comparator | Plate | Weighted => Some(Direction::Down),
            Torch => Some(
                self.redstone_facing()
                    .map_or(Direction::Down, Direction::opposite),
            ),
            Button | Lever => match self.property("face")? {
                "floor" => Some(Direction::Down),
                "ceiling" => Some(Direction::Up),
                "wall" => self.redstone_facing().map(Direction::opposite),
                _ => None,
            },
            _ => None,
        }
    }

    pub fn conducts_redstone(self) -> bool {
        !matches!(
            self.redstone_part(),
            Some(RedstonePart::Block | RedstonePart::Observer)
        ) && crate::light(self.id().0).1 == 15
            && self
                .collision()
                .is_ok_and(|boxes| boxes.iter().any(|b| b.min == [0.0; 3] && b.max == [1.0; 3]))
    }
}
