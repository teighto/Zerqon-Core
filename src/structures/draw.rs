//! Draws the rooms that are described step by step.
use super::{
    halls::{BROKEN_END, DOORS, FILLER, Way, inside, oriented},
    jigsaw::Piece,
    raise::{Canvas, at_place},
    rooms::{Fill, Step, Work},
    shafts::beside,
    template::{Bounds, Point, parse_state, turn_state},
};
use crate::{Result, decor::Decor, loot::Dice};
use std::sync::Arc;
use zerqon_blocks::{Direction, StateId};
use zerqon_entities::MobKind;
use zerqon_world::{MIN_Y, WORLD_HEIGHT};

const SIDES: [Direction; 4] = [
    Direction::North,
    Direction::East,
    Direction::South,
    Direction::West,
];

/// Where one room is drawn, and in which chunk.
struct Room<'p> {
    name: &'p str,
    flags: &'p [&'static str],
    bounds: Bounds,
    way: Way,
    clip: Bounds,
    seed: u64,
}

pub(super) fn clip(x: i32, z: i32) -> Bounds {
    Bounds {
        min: [x * 16, MIN_Y, z * 16],
        max: [x * 16 + 15, MIN_Y + WORLD_HEIGHT as i32 - 1, z * 16 + 15],
    }
}

impl Canvas<'_> {
    pub(super) fn draw(
        &mut self,
        name: &str,
        flags: &[&'static str],
        piece: &Piece,
        clip: Bounds,
        seed: u64,
    ) -> Result<()> {
        let room = Room {
            name,
            flags,
            bounds: piece.bounds,
            way: Way::of(piece),
            clip,
            seed,
        };
        match name {
            FILLER => return self.filler(&room),
            BROKEN_END => return self.broken_end(&room),
            _ => {}
        }
        self.steps(&room, name, [0; 3], flags)?;
        match name {
            "temple/desert" => self.cellar(&room),
            "temple/swamp_hut" => {
                let at = inside(&room.bounds, room.way, [2, 2, 5]);
                if clip.contains(at) {
                    self.inhabit(MobKind::Witch, at);
                }
                let beside = inside(&room.bounds, room.way, [3, 2, 5]);
                if clip.contains(beside) {
                    self.inhabit(MobKind::Cat, beside);
                }
                Ok(())
            }
            _ => Ok(()),
        }
    }

    fn steps(&mut self, room: &Room<'_>, name: &str, from: Point, flags: &[&str]) -> Result<()> {
        let steps: Arc<[Step]> = self.room(name)?;
        for (number, step) in steps.iter().enumerate() {
            let only = step.only.as_deref();
            if only.is_some_and(|only| !flags.contains(&only)) {
                continue;
            }
            let place = |at: Point| {
                let at = std::array::from_fn(|axis| at[axis] + from[axis]);
                inside(&room.bounds, room.way, at)
            };
            let salt = room.seed ^ (number as u64 + 1) << 32;
            match &step.work {
                Work::Cuboid {
                    min,
                    max,
                    shell,
                    core,
                    solid_only,
                    luck,
                } => {
                    for at in (Bounds {
                        min: *min,
                        max: *max,
                    })
                    .cells()
                    {
                        let edge =
                            (0..3).any(|axis| at[axis] == min[axis] || at[axis] == max[axis]);
                        let at = place(at);
                        if !room.clip.contains(at)
                            || *solid_only && self.empty(at)
                            || *luck < 1.0 && at_place(at, salt).unit() >= *luck
                        {
                            continue;
                        }
                        let state = match if edge { shell } else { core } {
                            Fill::Block(state) => *state,
                            Fill::Masonry => {
                                let block = masonry(room.name, edge, &mut at_place(at, room.seed));
                                parse_state(self.blocks(), block)?
                            }
                        };
                        self.set_turned(at, state, room.way)?;
                    }
                }
                Work::Down([x0, z0, x1, z1], state) => {
                    for x in *x0..=*x1 {
                        for z in *z0..=*z1 {
                            let mut at = place([x, -1, z]);
                            while room.clip.contains(at)
                                && at[1] > MIN_Y + 1
                                && self.replaceable(at)
                            {
                                self.set_turned(at, *state, room.way)?;
                                at[1] -= 1;
                            }
                        }
                    }
                }
                Work::Chest(at, table) => {
                    let at = place(*at);
                    if room.clip.contains(at) {
                        self.chest(at, table, room.seed)?;
                    }
                }
                Work::Dispenser(at, state, table) => {
                    let at = place(*at);
                    if room.clip.contains(at) {
                        self.set_turned(at, *state, room.way)?;
                        self.stock(at, table, room.seed)?;
                    }
                }
                Work::Spawner(at, kind) => {
                    let at = place(*at);
                    if room.clip.contains(at) {
                        self.nest(at, *kind)?;
                    }
                }
                Work::Door(at, bars) => {
                    let kind = room.flags.iter().find(|flag| DOORS.contains(flag));
                    let kind = if *bars {
                        "bars"
                    } else {
                        kind.unwrap_or(&"open")
                    };
                    self.steps(room, "stronghold/door", *at, &[kind])?;
                }
            }
        }
        Ok(())
    }

    /// The end of a corridor that leads nowhere.
    fn filler(&mut self, room: &Room<'_>) -> Result<()> {
        for at in room.bounds.cells() {
            if !room.clip.contains(at) {
                continue;
            }
            let across = if room.way.along_z() { 0 } else { 2 };
            let wall = [across, 1].iter().any(|&axis| {
                at[axis] == room.bounds.min[axis] || at[axis] == room.bounds.max[axis]
            });
            self.put(at, if wall { "stone_bricks" } else { "cave_air" })?;
        }
        Ok(())
    }

    /// A bridge that has fallen down.
    fn broken_end(&mut self, room: &Room<'_>) -> Result<()> {
        let mut dice = Dice::new(room.seed);
        let mut beams = Vec::new();
        for (y, longest) in [(3, 8), (4, 8), (5, 8), (2, 5), (0, 3), (1, 3)] {
            for x in 0..5 {
                let length = dice.below(longest) as i32;
                if y != 5 || x % 4 == 0 {
                    beams.push((x, y, length));
                }
            }
        }
        for (x, y, length) in beams {
            for z in 0..=length {
                let at = inside(&room.bounds, room.way, [x, y, z]);
                if room.clip.contains(at) {
                    self.put(at, "nether_bricks")?;
                }
            }
        }
        Ok(())
    }

    /// The sand in the cellar of a pyramid, some of which hides something.
    fn cellar(&mut self, room: &Room<'_>) -> Result<()> {
        let mut dice = Dice::new(room.seed);
        let side = [["left", "right"][dice.below(2) as usize]];
        self.steps(room, "temple/cellar_stairs", [0; 3], &side)?;
        self.steps(room, "temple/cellar", [0; 3], &[])?;
        let mut sand: Vec<Point> = Bounds {
            min: [14, -3, 11],
            max: [18, -1, 15],
        }
        .cells()
        .collect();
        for y in [-3, -2] {
            sand.extend([[19, y, 13], [13, y, 13], [16, y, 16], [16, y, 10]]);
        }
        let roof = [14 + dice.below(5) as i32, 0, 11 + dice.below(5) as i32];
        let mut hidden = vec![roof];
        for _ in 0..5 + dice.below(3) {
            let index = dice.below(sand.len() as u32) as usize;
            hidden.push(sand.swap_remove(index));
        }
        let above = Bounds {
            min: [14, 0, 11],
            max: [18, 0, 15],
        };
        let place = |at| inside(&room.bounds, room.way, at);
        for at in above.cells().map(place) {
            if room.clip.contains(at) {
                let whole = at_place(at, room.seed).unit() < 0.33;
                self.put(at, if whole { "sandstone" } else { "sand" })?;
            }
        }
        for at in sand.into_iter().map(place) {
            if room.clip.contains(at) {
                self.put(at, "sand")?;
            }
        }
        for at in hidden.into_iter().map(place) {
            if room.clip.contains(at) {
                self.put(at, "suspicious_sand")?;
                let seed = at_place(at, room.seed).next();
                self.keep(
                    at,
                    &Decor::Buried {
                        table: "archaeology/desert_pyramid".into(),
                        seed,
                        brushed: 0,
                    },
                )?;
            }
        }
        Ok(())
    }

    /// A chest below the sand of a beach.
    pub(super) fn treasure(&mut self, at: Point, seed: u64) -> Result<()> {
        let [x, _, z] = at;
        let highest = MIN_Y + WORLD_HEIGHT as i32 - 1;
        let solid = |canvas: &Self, y: i32| {
            let at = [x, y, z];
            !canvas.empty(at) && !matches!(canvas.key(at), Some("minecraft:water"))
        };
        let Some(ground) = (MIN_Y..=highest).rev().find(|y| solid(self, *y)) else {
            return Ok(());
        };
        let stone = [
            "minecraft:sandstone",
            "minecraft:stone",
            "minecraft:andesite",
            "minecraft:granite",
            "minecraft:diorite",
        ];
        let found = (MIN_Y + 1..=ground + 1).rev().find(|y| {
            let below = self.key([x, y - 1, z]);
            below.is_some_and(|below| stone.contains(&below))
        });
        let Some(y) = found else {
            return Ok(());
        };
        let at = [x, y, z];
        let open = |canvas: &Self, at: Point| {
            canvas.empty(at) || matches!(canvas.key(at), Some("minecraft:water" | "minecraft:lava"))
        };
        let Some(below) = self.block([x, y - 1, z]) else {
            return Ok(());
        };
        let cover = match self.block(at) {
            Some(state) if !open(self, at) => state,
            _ => parse_state(self.blocks(), "sand")?,
        };
        for side in Direction::ALL {
            let next = beside(at, side);
            if !self.has(next) || !open(self, next) {
                continue;
            }
            let under = [next[0], next[1] - 1, next[2]];
            let hangs = side != Direction::Up && open(self, under);
            self.set(next, if hangs { below } else { cover })?;
        }
        self.chest(at, "chests/buried_treasure", seed)
    }

    /// A chest that looks away from the wall behind it.
    pub(super) fn chest(&mut self, at: Point, table: &str, seed: u64) -> Result<()> {
        if self.key(at) == Some("minecraft:chest") {
            return Ok(());
        }
        let wall = |canvas: &Self, side: Direction| {
            let state = canvas.block(beside(at, side));
            let state = state.and_then(|id| canvas.blocks().state(id).ok());
            state.is_some_and(|block| block.solid_render())
        };
        let walls: Vec<_> = SIDES.into_iter().filter(|side| wall(self, *side)).collect();
        let facing = match walls[..] {
            [one] => one.opposite(),
            _ => {
                let order = [
                    Direction::North,
                    Direction::South,
                    Direction::West,
                    Direction::East,
                ];
                let free = order.into_iter().find(|side| !walls.contains(side));
                free.unwrap_or(Direction::North)
            }
        };
        self.put(at, &format!("chest[facing={}]", facing.name()))?;
        self.stock(at, table, seed)
    }

    /// A block out of which mobs of one kind come.
    pub(super) fn nest(&mut self, at: Point, kind: MobKind) -> Result<()> {
        self.put(at, "spawner")?;
        let mob = kind.identifier().to_owned();
        self.keep(at, &Decor::Spawner { mob: Some(mob) })
    }

    /// Fences and bars join what stands beside them.
    pub(super) fn join(&mut self, places: &[Point]) -> Result<()> {
        for &at in places {
            let Some(id) = self.block(at) else {
                continue;
            };
            let state = self.blocks().state(id)?;
            if !(state.key().ends_with("_fence") || state.key().ends_with("_bars")) {
                continue;
            }
            let mut sides = Vec::new();
            for side in SIDES {
                // Behind the edge of the chunk the plan decides.
                if let Some(next) = self.block(beside(at, side)) {
                    let next = self.blocks().state(next)?;
                    let joined = state.joins(next, side);
                    sides.push((side.name(), if joined { "true" } else { "false" }));
                }
            }
            let next = self.blocks().with_properties(id, sides)?;
            if next != id {
                self.set(at, next)?;
            }
        }
        Ok(())
    }

    pub(super) fn put_turned(&mut self, at: Point, block: &str, way: Way) -> Result<()> {
        let state = parse_state(self.blocks(), block)?;
        self.set_turned(at, state, way)
    }

    fn set_turned(&mut self, at: Point, state: StateId, way: Way) -> Result<()> {
        let (mirror, turn) = way.look();
        let state = turn_state(self.blocks(), state, mirror, turn)?;
        self.set(at, state)?;
        self.drawn.push(at);
        Ok(())
    }

    fn empty(&self, at: Point) -> bool {
        self.key(at).is_none_or(|key| key.ends_with("air"))
    }

    /// What a building fills up without asking.
    pub(super) fn replaceable(&self, at: Point) -> bool {
        self.empty(at)
            || matches!(
                self.key(at),
                Some(
                    "minecraft:water"
                        | "minecraft:lava"
                        | "minecraft:glow_lichen"
                        | "minecraft:seagrass"
                        | "minecraft:tall_seagrass"
                )
            )
    }

    pub(super) fn sturdy(&self, at: Point, side: Direction) -> bool {
        let state = self.block(at).and_then(|id| self.blocks().state(id).ok());
        state.is_some_and(|block| block.sturdy(side))
    }

    /// Whether a chain can hang from this block.
    pub(super) fn hangs(&self, at: Point) -> bool {
        let state = self.block(at).and_then(|id| self.blocks().state(id).ok());
        state.is_some_and(|block| {
            let falls = block.key().ends_with("sand") || block.key().ends_with("gravel");
            !falls && block.sturdy_center(Direction::Down)
        })
    }
}

/// The looks of the stone of a building.
fn masonry(room: &str, edge: bool, dice: &mut Dice) -> &'static str {
    if room.starts_with("temple") {
        return if dice.unit() < 0.4 {
            "cobblestone"
        } else {
            "mossy_cobblestone"
        };
    }
    if !edge {
        return "cave_air";
    }
    match dice.unit() {
        luck if luck < 0.2 => "cracked_stone_bricks",
        luck if luck < 0.5 => "mossy_stone_bricks",
        luck if luck < 0.55 => "infested_stone_bricks",
        _ => "stone_bricks",
    }
}

/// The box of a building that stands alone in its chunk.
pub(super) fn alone([x, z]: [i32; 2], y: i32, size: Point, way: Way) -> Bounds {
    let deep = |at: i32, along: bool| if along { at + size[2] - 1 } else { at };
    let entrance = match way {
        Way::North => [x, y, deep(z, true)],
        Way::West => [deep(x, true), y, z],
        _ => [x, y, z],
    };
    oriented(entrance, [0; 3], size, way)
}
