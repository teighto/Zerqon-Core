use super::*;
use crate::Crop;
use crate::trees::{Part, Tree};

impl Catalog {
    pub fn growing_plant(key: &str) -> bool {
        Crop::from_block(key).is_some()
            || sapling(key)
            || matches!(
                key,
                "minecraft:azalea"
                    | "minecraft:flowering_azalea"
                    | "minecraft:sugar_cane"
                    | "minecraft:cactus"
                    | "minecraft:sweet_berry_bush"
                    | "minecraft:nether_wart"
            )
    }

    pub fn plan_plant_growth(
        &self,
        view: &impl BlockView,
        bounds: Bounds,
        at: Position,
        roll: u32,
    ) -> Result<EditPlan, BuildError> {
        if !bounds.valid() || !bounds.contains(at) {
            return Err(BuildError::OutOfBounds);
        }
        let mut reads = Reads::new(self, view, bounds);
        grow(&mut reads, at, false, roll)?;
        Ok(reads.finish())
    }

    /// Bone meal used by a dispenser. The plan is empty if nothing can grow.
    pub fn plan_bone_meal(
        &self,
        view: &impl BlockView,
        bounds: Bounds,
        at: Position,
        roll: u32,
    ) -> Result<EditPlan, BuildError> {
        if !bounds.valid() || !bounds.contains(at) {
            return Err(BuildError::OutOfBounds);
        }
        let mut reads = Reads::new(self, view, bounds);
        grow(&mut reads, at, true, roll)?;
        Ok(reads.finish())
    }
}

impl Catalog {
    /// A grown tree without a sapling. The plan is empty if there is no room.
    pub fn plan_tree(
        &self,
        view: &impl BlockView,
        bounds: Bounds,
        root: Position,
        tree: Tree,
        roll: u32,
    ) -> Result<EditPlan, BuildError> {
        if !bounds.valid() || !bounds.contains(root) {
            return Err(BuildError::Invalid);
        }
        let mut reads = Reads::new(self, view, bounds);
        let ground = reads.get(root)?;
        let ground = ground.is_air() || !ground.has_fluid();
        if ground && supported(&mut reads, root, tree.sapling())? {
            crown(&mut reads, root, tree, roll)?;
        }
        Ok(reads.finish())
    }
}

fn sapling(key: &str) -> bool {
    matches!(
        key,
        "minecraft:oak_sapling"
            | "minecraft:birch_sapling"
            | "minecraft:spruce_sapling"
            | "minecraft:acacia_sapling"
            | "minecraft:jungle_sapling"
            | "minecraft:cherry_sapling"
            | "minecraft:dark_oak_sapling"
            | "minecraft:pale_oak_sapling"
            | "minecraft:poplar_sapling"
    )
}

fn step(pos: Position, face: Direction) -> Result<Position, BuildError> {
    pos.relative(face).ok_or(BuildError::OutOfBounds)
}

fn supported<V: BlockView>(
    reads: &mut Reads<'_, V>,
    pos: Position,
    key: &str,
) -> Result<bool, BuildError> {
    let plant = reads.catalog.resolve(key, &BTreeMap::new())?;
    vanilla::survives(reads, pos, plant)
}

fn fruit<V: BlockView>(
    reads: &mut Reads<'_, V>,
    at: Position,
    kind: Crop,
    roll: u32,
) -> Result<(), BuildError> {
    let d = Direction::HORIZONTAL[(roll as usize >> 5) % 4];
    let spot = step(at, d)?;
    if !reads.get(spot)?.is_air()
        || !reads
            .get(step(spot, Direction::Down)?)?
            .tagged("supports_stem_fruit")
    {
        return Ok(());
    }
    let (fruit, attached) = if kind == Crop::Melon {
        ("minecraft:melon", "minecraft:attached_melon_stem")
    } else {
        ("minecraft:pumpkin", "minecraft:attached_pumpkin_stem")
    };
    reads.set(spot, reads.catalog.resolve(fruit, &BTreeMap::new())?)?;
    reads.set(
        at,
        reads.catalog.resolve(
            attached,
            &BTreeMap::from([("facing".to_string(), d.name().to_owned())]),
        )?,
    )
}

pub(super) fn grow<V: BlockView>(
    reads: &mut Reads<'_, V>,
    mut at: Position,
    fertilized: bool,
    roll: u32,
) -> Result<(), BuildError> {
    let mut state = reads.get(at)?;
    if state.key() == "minecraft:pitcher_crop" && state.property("half") == Some("upper") {
        if !fertilized {
            return Ok(());
        }
        at = step(at, Direction::Down)?;
        state = reads.get(at)?;
        if state.key() != "minecraft:pitcher_crop" || state.property("half") != Some("lower") {
            return Ok(());
        }
    }
    let key = state.key();
    if key == "minecraft:grass_block" && fertilized {
        return meadow(reads, at, roll);
    }
    if !Catalog::growing_plant(key) || !supported(reads, at, key)? {
        return Ok(());
    }
    if key.ends_with("azalea") {
        // Only bone meal makes a tree of it, and not each time.
        return if fertilized && roll % 100 < 45 {
            crown(reads, at, Tree::Azalea, roll)
        } else {
            Ok(())
        };
    }
    if sapling(key) {
        if state.property("stage") == Some("0") {
            return reads.set(
                at,
                reads
                    .catalog
                    .with_properties(state.id(), [("stage", "1")])?,
            );
        }
        return tree(reads, at, key, roll);
    }
    let age = state
        .property("age")
        .and_then(|v| v.parse::<u8>().ok())
        .ok_or(BuildError::Invalid)?;
    let above = step(at, Direction::Up)?;
    if matches!(key, "minecraft:cactus" | "minecraft:sugar_cane") {
        if fertilized || !reads.bounds.contains(above) || !reads.get(above)?.is_air() {
            return Ok(());
        }
        let below = step(at, Direction::Down)?;
        if reads.get(below)?.key() == key && reads.get(step(below, Direction::Down)?)?.key() == key
        {
            return Ok(());
        }
        if age >= 15 {
            let fresh = reads.catalog.resolve(key, &BTreeMap::new())?;
            if supported(reads, above, key)? {
                reads.set(at, fresh)?;
                reads.set(above, fresh)?;
            }
        } else {
            reads.set(
                at,
                reads
                    .catalog
                    .with_properties(state.id(), [("age", (age + 1).to_string().as_str())])?,
            )?;
        }
        return Ok(());
    }
    if key == "minecraft:nether_wart" && fertilized {
        return Ok(());
    }
    let crop = Crop::from_block(key);
    let limit = crop.map_or(3, Crop::mature_age);
    let stem = matches!(crop, Some(Crop::Melon | Crop::Pumpkin));
    if age >= limit && (fertilized || !stem) {
        return Ok(());
    }
    let increment = if fertilized
        && matches!(
            crop,
            Some(Crop::Wheat | Crop::Potato | Crop::Carrot | Crop::Melon | Crop::Pumpkin)
        ) {
        2 + (roll % 4) as u8
    } else {
        1
    };
    let next = (age + increment).min(limit);
    if crop == Some(Crop::Torchflower) && next == limit {
        return reads.set(
            at,
            reads
                .catalog
                .resolve("minecraft:torchflower", &BTreeMap::new())?,
        );
    }
    let replacement = reads
        .catalog
        .with_properties(state.id(), [("age", next.to_string().as_str())])?;
    if crop == Some(Crop::Pitcher) && next >= 3 {
        let other = reads.get(above)?;
        if !other.is_air() && !(other.key() == key && other.property("half") == Some("upper")) {
            return Ok(());
        }
        reads.set(
            above,
            reads
                .catalog
                .with_properties(replacement, [("half", "upper")])?,
        )?;
    }
    reads.set(at, replacement)?;
    if let Some(kind @ (Crop::Melon | Crop::Pumpkin)) = crop
        && next == limit
        && (fertilized || age == limit)
    {
        fruit(reads, at, kind, roll)?;
    }
    Ok(())
}

fn meadow<V: BlockView>(
    reads: &mut Reads<'_, V>,
    at: Position,
    mut roll: u32,
) -> Result<(), BuildError> {
    for _ in 0..28 {
        roll = roll.wrapping_mul(1664525).wrapping_add(1013904223);
        let ground = Position::new(
            at.x + (roll % 7) as i32 - 3,
            at.y,
            at.z + ((roll >> 8) % 7) as i32 - 3,
        );
        let above = step(ground, Direction::Up)?;
        if reads.get(ground)?.key() == "minecraft:grass_block" && reads.get(above)?.is_air() {
            let key = match (roll >> 16) % 12 {
                0 => "minecraft:poppy",
                1 => "minecraft:dandelion",
                _ => "minecraft:short_grass",
            };
            reads.set(above, reads.catalog.resolve(key, &BTreeMap::new())?)?;
        }
    }
    Ok(())
}

/// What grows out of one sapling, or out of four of them.
fn kind(sapling: &str, wide: bool, roll: u32) -> Option<Tree> {
    let half = roll & 0x100 == 0;
    Some(match (sapling, wide) {
        ("minecraft:spruce_sapling", true) if half => Tree::MegaSpruce,
        ("minecraft:spruce_sapling", true) => Tree::MegaPine,
        ("minecraft:jungle_sapling", true) => Tree::MegaJungle,
        ("minecraft:dark_oak_sapling", true) => Tree::DarkOak,
        ("minecraft:pale_oak_sapling", true) => Tree::PaleOak,
        (_, true) => return None,
        ("minecraft:oak_sapling", _) if roll.is_multiple_of(10) => Tree::FancyOak,
        ("minecraft:oak_sapling", _) => Tree::Oak,
        ("minecraft:birch_sapling", _) => Tree::Birch,
        ("minecraft:spruce_sapling", _) => Tree::Spruce,
        ("minecraft:jungle_sapling", _) => Tree::PlainJungle,
        ("minecraft:acacia_sapling", _) => Tree::Acacia,
        ("minecraft:cherry_sapling", _) => Tree::Cherry,
        ("minecraft:poplar_sapling", _) => match roll % 53 {
            0..=19 => Tree::RedPoplar,
            20..=43 => Tree::OrangePoplar,
            _ => Tree::YellowPoplar,
        },
        _ => return None,
    })
}

fn tree<V: BlockView>(
    reads: &mut Reads<'_, V>,
    at: Position,
    key: &str,
    roll: u32,
) -> Result<(), BuildError> {
    if let Some(tree) = kind(key, true, roll) {
        for dx in [0, -1] {
            for dz in [0, -1] {
                let root = Position::new(at.x + dx, at.y, at.z + dz);
                let mut valid = true;
                for pos in feet(root, true) {
                    valid &= reads.get(pos)?.key() == key && supported(reads, pos, key)?;
                }
                if valid {
                    return crown(reads, root, tree, roll);
                }
            }
        }
    }
    match kind(key, false, roll) {
        Some(tree) => crown(reads, at, tree, roll),
        None => Ok(()),
    }
}

/// The blocks where a trunk stands.
fn feet(root: Position, wide: bool) -> impl Iterator<Item = Position> {
    let side = i32::from(wide);
    (0..=side)
        .flat_map(move |x| (0..=side).map(move |z| Position::new(root.x + x, root.y, root.z + z)))
}

fn crown<V: BlockView>(
    reads: &mut Reads<'_, V>,
    root: Position,
    tree: Tree,
    roll: u32,
) -> Result<(), BuildError> {
    let feet: Vec<_> = feet(root, tree.wide()).collect();
    let mut shape = BTreeMap::new();
    for ([x, y, z], part) in tree.shape(u64::from(roll)) {
        let pos = Position::new(root.x + x, root.y + y, root.z + z);
        // Wood needs its room, or nothing grows. Leaves go around obstacles.
        let leaf = matches!(part, Part::Leaves(_) | Part::Vine(_) | Part::Moss(_));
        let inside = reads.bounds.contains(pos);
        let free = inside && {
            let old = reads.get(pos)?;
            let soft = old.is_air() || old.replaceable() || old.tagged("leaves");
            soft && !old.has_fluid() || feet.contains(&pos)
        };
        if free {
            let (key, properties) = tree.block(part);
            let properties = properties
                .into_iter()
                .map(|(name, value)| (name.to_owned(), value.to_owned()));
            shape.insert(pos, reads.catalog.resolve(key, &properties.collect())?);
        } else if !leaf && tree != Tree::Mangrove {
            return Ok(());
        }
    }
    for pos in feet {
        // A foot that the trunk does not use must not stay a sapling.
        let air = reads.catalog.air();
        shape.entry(pos).or_insert(air);
        let ground = step(pos, Direction::Down)?;
        if reads.get(ground)?.key() == "minecraft:grass_block" {
            shape.insert(
                ground,
                reads.catalog.resolve("minecraft:dirt", &BTreeMap::new())?,
            );
        }
    }
    for (pos, id) in shape {
        reads.set(pos, id)?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::HashMap;

    fn grown(sapling: &str, four: bool, wall: Option<i32>, roll: u32) -> BTreeMap<String, usize> {
        let catalog = Catalog::embedded().unwrap();
        let id = |key: &str| catalog.resolve(key, &BTreeMap::new()).unwrap();
        let mut blocks = HashMap::new();
        for x in -12..=13 {
            for z in -12..=13 {
                blocks.insert((x, 63, z), id("minecraft:grass_block"));
            }
        }
        if let Some(y) = wall {
            blocks.insert((0, y, 0), id("minecraft:stone"));
        }
        let ripe = [("stage", "1")];
        let sapling = catalog.with_properties(id(sapling), ripe).unwrap();
        for (x, z) in [(0, 0), (1, 0), (0, 1), (1, 1)] {
            if four || (x, z) == (0, 0) {
                blocks.insert((x, 64, z), sapling);
            }
        }
        let air = catalog.air();
        let view = |at: Position| Some(*blocks.get(&(at.x, at.y, at.z)).unwrap_or(&air));
        let bounds = Bounds {
            min: Position::new(-100, -64, -100),
            max: Position::new(100, 319, 100),
        };
        // Each of the four can be the one that grows.
        let at = Position::new(i32::from(four), 64, i32::from(four));
        let plan = catalog.plan_plant_growth(&view, bounds, at, roll).unwrap();
        let mut counts = BTreeMap::new();
        for change in plan.changes() {
            let key = catalog.state(change.replacement).unwrap().key();
            *counts.entry(key.to_owned()).or_insert(0) += 1;
        }
        counts
    }

    #[test]
    fn saplings_become_the_trees_of_their_kind() {
        for (sapling, four, log, leaves, least) in [
            ("oak", false, "oak", "oak_leaves", 4),
            ("birch", false, "birch", "birch_leaves", 5),
            ("spruce", false, "spruce", "spruce_leaves", 5),
            ("spruce", true, "spruce", "spruce_leaves", 52),
            ("jungle", false, "jungle", "jungle_leaves", 4),
            ("jungle", true, "jungle", "jungle_leaves", 40),
            ("acacia", false, "acacia", "acacia_leaves", 5),
            ("cherry", false, "cherry", "cherry_leaves", 6),
            ("dark_oak", true, "dark_oak", "dark_oak_leaves", 24),
            ("pale_oak", true, "pale_oak", "pale_oak_leaves", 24),
            ("poplar", false, "poplar", "poplar_leaves", 7),
        ] {
            for roll in (0..2000).step_by(97) {
                let sapling = format!("minecraft:{sapling}_sapling");
                let counts = grown(&sapling, four, None, roll);
                let log = counts.get(&format!("minecraft:{log}_log"));
                assert!(log >= Some(&least), "{sapling} {roll}: {counts:?}");
                assert!(counts.keys().any(|key| key.ends_with(leaves)));
                assert!(counts.contains_key("minecraft:dirt"));
            }
        }
    }

    #[test]
    fn bone_meal_makes_an_azalea_a_tree_now_and_then() {
        let catalog = Catalog::embedded().unwrap();
        let id = |key: &str| catalog.resolve(key, &BTreeMap::new()).unwrap();
        let (moss, azalea) = (id("minecraft:moss_block"), id("minecraft:azalea"));
        let view = |at: Position| {
            Some(match (at.x, at.y, at.z) {
                (_, 63, _) => moss,
                (0, 64, 0) => azalea,
                _ => catalog.air(),
            })
        };
        let bounds = Bounds {
            min: Position::new(-100, -64, -100),
            max: Position::new(100, 319, 100),
        };
        let at = Position::new(0, 64, 0);
        let mut trees = 0;
        for roll in 0..200 {
            let plan = catalog.plan_bone_meal(&view, bounds, at, roll).unwrap();
            let keys: Vec<_> = plan
                .changes()
                .iter()
                .map(|change| catalog.state(change.replacement).unwrap().key())
                .collect();
            if keys.is_empty() {
                continue;
            }
            trees += 1;
            for part in ["oak_log", "azalea_leaves", "flowering_azalea_leaves"] {
                assert!(keys.iter().any(|key| key.ends_with(part)), "{roll}: {part}");
            }
            // Without bone meal it stays as it is.
            let plan = catalog.plan_plant_growth(&view, bounds, at, roll).unwrap();
            assert!(plan.changes().is_empty());
        }
        assert!((60..120).contains(&trees), "{trees} trees");
    }

    #[test]
    fn a_tree_needs_its_room_and_some_need_four_saplings() {
        assert!(grown("minecraft:oak_sapling", false, Some(66), 1).is_empty());
        assert!(grown("minecraft:spruce_sapling", true, Some(70), 1).is_empty());
        assert!(grown("minecraft:dark_oak_sapling", false, None, 1).is_empty());
        assert!(grown("minecraft:pale_oak_sapling", false, None, 1).is_empty());
    }
}
