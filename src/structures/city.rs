//! Cities on the outer islands of the End, with the same luck as in the
//! official game.
use super::{
    jigsaw::Piece,
    library::{Library, Processor},
    sites::{Block, Chance, Terrain},
    template::{Mirror, Point, Turn, carry},
};
use crate::Result;
use std::{cell::Cell, rc::Rc, sync::Arc};

/// A city begins only this high.
const LOWEST: i32 = 60;
const DEEPEST: i32 = 8;

const TOWER_BRIDGES: [(u8, Point); 4] = [
    (0, [1, -1, 0]),
    (1, [6, -1, 1]),
    (3, [0, -1, 5]),
    (2, [5, -1, 6]),
];
const FAT_TOWER_BRIDGES: [(u8, Point); 4] = [
    (0, [4, -1, 0]),
    (1, [12, -1, 4]),
    (3, [0, -1, 8]),
    (2, [8, -1, 12]),
];

#[derive(Clone, Copy)]
enum Section {
    House,
    Tower,
    Bridge,
    FatTower,
}

#[derive(Clone)]
struct Part {
    piece: Piece,
    /// Parts of the same branch may touch each other.
    branch: Rc<Cell<i32>>,
}

struct City<'a> {
    library: &'a Library,
    chance: Chance,
    processors: Arc<[Processor]>,
    /// There is one ship at most.
    ship: bool,
}

impl City<'_> {
    fn part(&self, at: Point, name: &str, turn: Turn, whole: bool) -> Result<Part> {
        let block = Block {
            name: format!("end_city/{name}"),
            processors: &self.processors,
            turn,
            mirror: Mirror::None,
            pivot: [0, 0],
            look: 0,
            waterlog: false,
            // Otherwise the air of the template stays out.
            legacy: !whole,
        };
        Ok(Part {
            piece: self.library.put(block, at)?,
            branch: Rc::default(),
        })
    }

    /// Adds a part whose place is told from another one.
    fn add(
        &self,
        list: &mut Vec<Part>,
        from: &Part,
        offset: Point,
        name: &str,
        turn: Turn,
        whole: bool,
    ) -> Result<Part> {
        let way = carry(offset, Mirror::None, from.piece.turn, [0, 0]);
        let at = std::array::from_fn(|axis| from.piece.at[axis] + way[axis]);
        let part = self.part(at, name, turn, whole)?;
        list.push(part.clone());
        Ok(part)
    }

    fn coin(&mut self) -> bool {
        self.chance.bits(1) != 0
    }

    /// Lets one more section grow, unless it would run into another branch.
    fn branch(
        &mut self,
        section: Section,
        depth: i32,
        from: &Part,
        offset: Point,
        list: &mut Vec<Part>,
    ) -> Result<bool> {
        if depth > DEEPEST {
            return Ok(false);
        }
        let mut own = Vec::new();
        let grown = match section {
            Section::House => self.house(depth, from, offset, &mut own)?,
            Section::Tower => self.tower(depth, from, &mut own)?,
            Section::Bridge => self.bridge(depth, from, &mut own)?,
            Section::FatTower => self.fat_tower(depth, from, &mut own)?,
        };
        if !grown {
            return Ok(false);
        }
        let number = self.chance.bits(32);
        for part in &own {
            part.branch.set(number);
            let mut others = list.iter();
            let other = others.find(|other| other.piece.bounds.touches(&part.piece.bounds));
            if other.is_some_and(|other| other.branch.get() != from.branch.get()) {
                return Ok(false);
            }
        }
        list.append(&mut own);
        Ok(true)
    }

    fn house(
        &mut self,
        depth: i32,
        from: &Part,
        offset: Point,
        list: &mut Vec<Part>,
    ) -> Result<bool> {
        let turn = from.piece.turn;
        let floor = self.add(list, from, offset, "base_floor", turn, true)?;
        match self.chance.below(3) {
            0 => {
                self.add(list, &floor, [-1, 4, -1], "base_roof", turn, true)?;
            }
            1 => {
                let second = self.add(list, &floor, [-1, 0, -1], "second_floor_2", turn, false)?;
                let roof = self.add(list, &second, [-1, 8, -1], "second_roof", turn, false)?;
                self.branch(Section::Tower, depth + 1, &roof, [0; 3], list)?;
            }
            _ => {
                let second = self.add(list, &floor, [-1, 0, -1], "second_floor_2", turn, false)?;
                let third = self.add(list, &second, [-1, 4, -1], "third_floor_2", turn, false)?;
                let roof = self.add(list, &third, [-1, 8, -1], "third_roof", turn, true)?;
                self.branch(Section::Tower, depth + 1, &roof, [0; 3], list)?;
            }
        }
        Ok(true)
    }

    fn tower(&mut self, depth: i32, from: &Part, list: &mut Vec<Part>) -> Result<bool> {
        let turn = from.piece.turn;
        let x = 3 + self.chance.below(2);
        let z = 3 + self.chance.below(2);
        let base = self.add(list, from, [x, -3, z], "tower_base", turn, true)?;
        let mut top = self.add(list, &base, [0, 7, 0], "tower_piece", turn, true)?;
        let mut hub = (self.chance.below(3) == 0).then(|| top.clone());
        let height = 1 + self.chance.below(3);
        for floor in 0..height {
            top = self.add(list, &top, [0, 4, 0], "tower_piece", turn, true)?;
            if floor < height - 1 && self.coin() {
                hub = Some(top.clone());
            }
        }
        if let Some(hub) = hub {
            for (side, offset) in TOWER_BRIDGES {
                if self.coin() {
                    let turn = Turn((turn.0 + side) % 4);
                    let end = self.add(list, &hub, offset, "bridge_end", turn, true)?;
                    self.branch(Section::Bridge, depth + 1, &end, [0; 3], list)?;
                }
            }
        } else if depth != 7 {
            return self.branch(Section::FatTower, depth + 1, &top, [0; 3], list);
        }
        self.add(list, &top, [-1, 4, -1], "tower_top", turn, true)?;
        Ok(true)
    }

    fn bridge(&mut self, depth: i32, from: &Part, list: &mut Vec<Part>) -> Result<bool> {
        let turn = from.piece.turn;
        let length = self.chance.below(4) + 1;
        let mut last = self.add(list, from, [0, 0, -4], "bridge_piece", turn, true)?;
        last.branch.set(-1);
        let mut up = 0;
        for _ in 0..length {
            if self.coin() {
                last = self.add(list, &last, [0, up, -4], "bridge_piece", turn, true)?;
                up = 0;
                continue;
            }
            let (name, far) = if self.coin() {
                ("bridge_steep_stairs", -4)
            } else {
                ("bridge_gentle_stairs", -8)
            };
            last = self.add(list, &last, [0, up, far], name, turn, true)?;
            up = 4;
        }
        if !self.ship && self.chance.below(10 - depth) == 0 {
            let x = -8 + self.chance.below(8);
            let z = -70 + self.chance.below(10);
            self.add(list, &last, [x, up, z], "ship", turn, true)?;
            self.ship = true;
        } else if !self.branch(Section::House, depth + 1, &last, [-3, up + 1, -11], list)? {
            return Ok(false);
        }
        let back = Turn((turn.0 + 2) % 4);
        let end = self.add(list, &last, [4, up, 0], "bridge_end", back, true)?;
        end.branch.set(-1);
        Ok(true)
    }

    fn fat_tower(&mut self, depth: i32, from: &Part, list: &mut Vec<Part>) -> Result<bool> {
        let turn = from.piece.turn;
        let base = self.add(list, from, [-3, 4, -3], "fat_tower_base", turn, true)?;
        let mut top = self.add(list, &base, [0, 4, 0], "fat_tower_middle", turn, true)?;
        for _ in 0..2 {
            if self.chance.below(3) == 0 {
                break;
            }
            top = self.add(list, &top, [0, 8, 0], "fat_tower_middle", turn, true)?;
            for (side, offset) in FAT_TOWER_BRIDGES {
                if self.coin() {
                    let turn = Turn((turn.0 + side) % 4);
                    let end = self.add(list, &top, offset, "bridge_end", turn, true)?;
                    self.branch(Section::Bridge, depth + 1, &end, [0; 3], list)?;
                }
            }
        }
        self.add(list, &top, [-2, 8, -2], "fat_tower_top", turn, true)?;
        Ok(true)
    }
}

impl Library {
    pub(super) fn end_city(
        &self,
        chunk: [i32; 2],
        seed: u64,
        terrain: &dyn Terrain,
    ) -> Result<Vec<Piece>> {
        let mut chance = Chance::chunk(seed, chunk[0], chunk[1]);
        let turn = Turn(chance.below(4) as u8);
        let [x, z] = chunk.map(|axis| axis * 16 + 7);
        let dx = if matches!(turn.0, 1 | 2) { -5 } else { 5 };
        let dz = if turn.0 >= 2 { -5 } else { 5 };
        let corners = [[x, z], [x, z + dz], [x + dx, z], [x + dx, z + dz]];
        let heights = corners.map(|[x, z]| terrain.surface(x, z));
        let y = heights.into_iter().min().unwrap_or(0);
        if y < LOWEST {
            return Ok(Vec::new());
        }
        let mut city = City {
            library: self,
            chance,
            processors: Arc::from([]),
            ship: false,
        };
        let mut list = vec![city.part([x, y, z], "base_floor", turn, true)?];
        let floor = list[0].clone();
        let second = city.add(
            &mut list,
            &floor,
            [-1, 0, -1],
            "second_floor_1",
            turn,
            false,
        )?;
        let third = city.add(
            &mut list,
            &second,
            [-1, 4, -1],
            "third_floor_1",
            turn,
            false,
        )?;
        let roof = city.add(&mut list, &third, [-1, 8, -1], "third_roof", turn, true)?;
        city.branch(Section::Tower, 1, &roof, [0; 3], &mut list)?;
        Ok(list.into_iter().map(|part| part.piece).collect())
    }
}
