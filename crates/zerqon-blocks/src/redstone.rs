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
    Piston,
    Head,
    Hopper,
    Lamp,
    Door,
    Gate,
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
            "minecraft:piston" | "minecraft:sticky_piston" => Piston,
            "minecraft:piston_head" => Head,
            "minecraft:hopper" => Hopper,
            "minecraft:redstone_lamp" => Lamp,
            key if key.ends_with("_button") => Button,
            key if key.ends_with("_door") => Door,
            key if key.ends_with("_trapdoor") || key.ends_with("_fence_gate") => Gate,
            _ => return None,
        })
    }

    pub fn redstone_facing(self) -> Option<Direction> {
        self.property("facing").and_then(Direction::parse)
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
            Wire | Repeater => Some(Direction::Down),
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
        self.redstone_part() != Some(RedstonePart::Block)
            && crate::light(self.id().0).1 == 15
            && self
                .collision()
                .is_ok_and(|boxes| boxes.iter().any(|b| b.min == [0.0; 3] && b.max == [1.0; 3]))
    }
}
