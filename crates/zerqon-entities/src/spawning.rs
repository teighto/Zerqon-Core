//! Mobs that appear by themselves, by the tables of the biomes.
use super::{
    Category, EntityChange, EntityError, EntityWorld, MobKind, Motion, PlayerTarget, SpawnHabitat,
    WorldQuery, distance_squared, physics, random, valid_position,
};
use std::collections::BTreeMap;
use uuid::Uuid;

/// One line of a biome's table.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct SpawnEntry {
    pub kind: MobKind,
    pub weight: u32,
    pub low: u8,
    pub high: u8,
}

/// Everything that appears in one biome.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Spawns {
    pub groups: BTreeMap<Category, Vec<SpawnEntry>>,
}

impl Spawns {
    fn pick(&self, category: Category, luck: u64) -> Option<SpawnEntry> {
        let entries = self.groups.get(&category)?;
        let total: u64 = entries.iter().map(|entry| u64::from(entry.weight)).sum();
        let mut left = luck.checked_rem(total)?;
        entries.iter().copied().find(|entry| {
            let hit = left < u64::from(entry.weight);
            left = left.saturating_sub(u64::from(entry.weight));
            hit
        })
    }
}

/// Where a kind can stand when it appears.
fn suits(
    kind: MobKind,
    [x, y, z]: [i32; 3],
    world: &impl WorldQuery,
    bright: &mut dyn FnMut() -> bool,
) -> bool {
    if kind == MobKind::Strider {
        return world.lava_at(x, y, z);
    }
    let wet = world.water_at(x, y, z);
    if kind.motion() == Motion::Swim || matches!(kind, MobKind::Axolotl | MobKind::Drowned) {
        // Two blocks of water at least.
        if !wet || !world.water_at(x, y - 1, z) {
            return false;
        }
        return match kind {
            MobKind::Drowned => !bright(),
            MobKind::GlowSquid | MobKind::Axolotl => y < 30,
            _ => y > 45,
        };
    }
    if wet || world.lava_at(x, y, z) || !world.block_solid(x, y - 1, z) {
        return false;
    }
    match kind {
        MobKind::Bat => y < 50 && !bright(),
        MobKind::Slime => {
            // One chunk in ten, deep down.
            let (cx, cz) = (i64::from(x.div_euclid(16)), i64::from(z.div_euclid(16)));
            let mut seed = (cx.wrapping_mul(0x4c1906) ^ cz.wrapping_mul(0x5ac0db)) as u64;
            y < 40 && random(&mut seed).is_multiple_of(10)
        }
        MobKind::Rabbit => world.rabbit_ground(x, y - 1, z),
        // By day too, but not beside torches.
        MobKind::Pillager => world.block_light_near(x, y, z) <= 8,
        MobKind::Ghast
        | MobKind::Blaze
        | MobKind::MagmaCube
        | MobKind::ZombifiedPiglin
        | MobKind::Piglin
        | MobKind::Hoglin => true,
        kind if kind.category() == Category::Monster => !bright(),
        _ => true,
    }
}

/// Where a spawner may put a kind. It needs no ground, but monsters want the dark.
fn hatches(kind: MobKind, [x, y, z]: [i32; 3], world: &impl WorldQuery) -> bool {
    if kind.motion() == Motion::Swim || matches!(kind, MobKind::Axolotl | MobKind::Drowned) {
        return world.water_at(x, y, z);
    }
    match kind {
        MobKind::Strider => world.lava_at(x, y, z),
        MobKind::Blaze
        | MobKind::Ghast
        | MobKind::Hoglin
        | MobKind::MagmaCube
        | MobKind::Piglin
        | MobKind::Silverfish
        | MobKind::ZombifiedPiglin => true,
        kind if kind.category() == Category::Monster => {
            !world.daylit_at(x, y, z) && world.block_light_near(x, y, z) == 0
        }
        kind if kind.category() == Category::Creature => {
            world.block_solid(x, y - 1, z)
                && (world.daylit_at(x, y, z) || world.block_light_near(x, y, z) > 8)
        }
        _ => true,
    }
}

impl EntityWorld {
    /// What comes out of a spawner when its time is over, and whether it waits again.
    /// Without any place for a mob it tries once more soon.
    pub fn spawn_from(
        &mut self,
        spawner: [i32; 3],
        kind: MobKind,
        world: &impl WorldQuery,
        habitat: SpawnHabitat,
        mut identity: impl FnMut() -> Option<(i32, Uuid)>,
    ) -> Result<(Vec<EntityChange>, bool), EntityError> {
        const CROWD: usize = 6;
        let mut born = Vec::new();
        if self.peaceful && kind.category() == Category::Monster {
            return Ok((born, false));
        }
        for _ in 0..4 {
            let rng = &mut self.random_state;
            let mut luck = || (random(rng) >> 11) as f64 / (1u64 << 53) as f64;
            let position = [
                f64::from(spawner[0]) + (luck() - luck()) * 4.0 + 0.5,
                f64::from(spawner[1]) + (luck() * 3.0).floor() - 1.0,
                f64::from(spawner[2]) + (luck() - luck()) * 4.0 + 0.5,
            ];
            let cell = position.map(|axis| axis.floor() as i32);
            if !valid_position(position)
                || !world.loaded_at(cell[0], cell[2])
                || !matches!(physics::try_overlaps(position, kind, world), Ok(false))
                || !hatches(kind, cell, world)
            {
                continue;
            }
            let middle = spawner.map(|axis| f64::from(axis) + 0.5);
            let crowd = self.nearby(middle, 9.0)?;
            let crowd = crowd.iter().filter(|mob| {
                let near = |axis: usize| (mob.position[axis] - middle[axis]).abs() <= 4.5;
                mob.kind == kind && (0..3).all(near)
            });
            if crowd.count() >= CROWD {
                return Ok((born, true));
            }
            let Some((id, uuid)) = identity() else {
                break;
            };
            match self.spawn_in(id, uuid, kind, position, world, habitat) {
                Ok(change) => born.push(change),
                Err(EntityError::Collision | EntityError::Physics(_)) => {}
                Err(EntityError::Capacity) => break,
                Err(error) => return Err(error),
            }
        }
        let done = !born.is_empty();
        Ok((born, done))
    }

    /// The herds that a new chunk begins with. The first one is certain, more
    /// come with this chance.
    pub fn populate(
        &mut self,
        world: &impl WorldQuery,
        (chunk_x, chunk_z): (i32, i32),
        spawns: &Spawns,
        chance: f64,
        habitat: SpawnHabitat,
        mut identity: impl FnMut() -> Option<(i32, Uuid)>,
    ) -> Result<Vec<EntityChange>, EntityError> {
        let mut born = Vec::new();
        for _ in 0..8 {
            let Some(entry) = spawns.pick(Category::Creature, random(&mut self.random_state))
            else {
                break;
            };
            let rng = &mut self.random_state;
            let mut x = (random(rng) % 16) as i32;
            let mut z = (random(rng) % 16) as i32;
            let spread = u64::from(entry.high.saturating_sub(entry.low)) + 1;
            let size = u64::from(entry.low) + random(rng) % spread;
            for _ in 0..size {
                for _ in 0..4 {
                    let at = [chunk_x * 16 + x, chunk_z * 16 + z];
                    let rng = &mut self.random_state;
                    x = (x + (random(rng) % 9) as i32 - 4).clamp(0, 15);
                    z = (z + (random(rng) % 9) as i32 - 4).clamp(0, 15);
                    let Some(top) = world.surface_height(at[0], at[1]) else {
                        continue;
                    };
                    let cell = [at[0], top.floor() as i32, at[1]];
                    let place = [f64::from(at[0]) + 0.5, top, f64::from(at[1]) + 0.5];
                    if !valid_position(place)
                        || !suits(entry.kind, cell, world, &mut || true)
                        || !matches!(physics::try_overlaps(place, entry.kind, world), Ok(false))
                    {
                        continue;
                    }
                    let Some((id, uuid)) = identity() else {
                        return Ok(born);
                    };
                    match self.spawn_in(id, uuid, entry.kind, place, world, habitat) {
                        Ok(change) => {
                            born.push(change);
                            break;
                        }
                        Err(EntityError::Collision | EntityError::Physics(_)) => {}
                        Err(EntityError::Capacity) => return Ok(born),
                        Err(error) => return Err(error),
                    }
                }
            }
            let luck = (random(&mut self.random_state) >> 11) as f64 / (1_u64 << 53) as f64;
            if luck >= chance {
                break;
            }
        }
        Ok(born)
    }

    /// One attempt of every category that has room. `calm` lets animals
    /// appear, which happens far more rarely.
    #[allow(clippy::too_many_arguments)]
    pub fn spawn_naturally<'a>(
        &mut self,
        world: &impl WorldQuery,
        players: &[PlayerTarget],
        calm: bool,
        table: impl Fn(Category, i32, i32, i32) -> Option<&'a Spawns>,
        habitat: impl Fn(i32, i32) -> SpawnHabitat,
        mut identity: impl FnMut() -> Option<(i32, Uuid)>,
    ) -> Result<Vec<EntityChange>, EntityError> {
        let mut born = Vec::new();
        let players: Vec<_> = players
            .iter()
            .filter(|player| player.id > 0 && valid_position(player.position))
            .collect();
        if players.is_empty() {
            return Ok(born);
        }
        let mut counts = BTreeMap::<Category, usize>::new();
        for mob in self.entities.values() {
            // Named and tamed ones do not take the room of wild ones.
            if !mob.extra.persistent && !mob.extra.tame {
                *counts.entry(mob.kind.category()).or_default() += 1;
            }
        }
        let mut lights = 3;
        for category in Category::NATURAL {
            let monsters = category == Category::Monster;
            if monsters && (self.peaceful || !self.monsters) {
                continue;
            }
            let patient = matches!(category, Category::Creature);
            let room = category.limit() * players.len();
            if patient && !calm || counts.get(&category).copied().unwrap_or(0) >= room {
                continue;
            }
            let rng = &mut self.random_state;
            let player = players[(random(rng) % players.len() as u64) as usize];
            let mut offset = |span: u64| (random(rng) % span) as i32 - (span / 2) as i32;
            let x = player.position[0].floor() as i32 + offset(129);
            let z = player.position[2].floor() as i32 + offset(129);
            let height = player.position[1].floor() as i32;
            if !world.loaded_at(x, z) {
                continue;
            }
            let surface = world.surface_height(x, z).map(|top| top.floor() as i32);
            let start = height - 48 + (random(&mut self.random_state) % 97) as i32;
            let wet = !matches!(
                category,
                Category::Monster | Category::Creature | Category::Ambient
            );
            let y = if wet {
                start
            } else if random(&mut self.random_state).is_multiple_of(2) || patient {
                let Some(top) = surface else { continue };
                top
            } else {
                match world.floor_below(x, start, z, 24) {
                    Some(floor) => floor.floor() as i32,
                    None if monsters && world.water_at(x, start, z) => start,
                    None => continue,
                }
            };
            let Some(spawns) = table(category, x, y, z) else {
                continue;
            };
            let Some(entry) = spawns.pick(category, random(&mut self.random_state)) else {
                continue;
            };
            let spread = u64::from(entry.high.saturating_sub(entry.low)) + 1;
            let size = u64::from(entry.low) + random(&mut self.random_state) % spread;
            for index in 0..size.min(8) {
                let (x, z) = if index == 0 {
                    (x, z)
                } else {
                    let rng = &mut self.random_state;
                    (
                        x + (random(rng) % 11) as i32 - 5,
                        z + (random(rng) % 11) as i32 - 5,
                    )
                };
                if !world.loaded_at(x, z) {
                    continue;
                }
                let floor = if wet || world.water_at(x, y, z) || entry.kind == MobKind::Strider {
                    f64::from(y)
                } else {
                    match world.floor_below(x, y + 2, z, 6) {
                        Some(floor) => floor,
                        None => continue,
                    }
                };
                let position = [f64::from(x) + 0.5, floor, f64::from(z) + 0.5];
                if !valid_position(position)
                    || players
                        .iter()
                        .any(|player| distance_squared(position, player.position) < 24.0 * 24.0)
                {
                    continue;
                }
                let cell = [x, floor.floor() as i32, z];
                let mut bright = || {
                    if lights == 0 {
                        return true;
                    }
                    lights -= 1;
                    world.daylit_at(x, cell[1], z) || world.block_light_near(x, cell[1], z) > 0
                };
                if !suits(entry.kind, cell, world, &mut bright) {
                    continue;
                }
                match physics::try_overlaps(position, entry.kind, world) {
                    Ok(false) => {}
                    _ => continue,
                }
                if self.nearby(position, 24.0)?.len() >= 24 {
                    break;
                }
                let Some((id, uuid)) = identity() else {
                    return Ok(born);
                };
                match self.spawn_in(id, uuid, entry.kind, position, world, habitat(x, z)) {
                    Ok(EntityChange::Spawned(mob)) => {
                        // One in twenty zombies stays small for good, and so
                        // does one in five piglins.
                        let share = match entry.kind {
                            MobKind::Piglin => 5,
                            kind if kind.has_small_form() => 20,
                            _ => 0,
                        };
                        let small =
                            share != 0 && random(&mut self.random_state).is_multiple_of(share);
                        let young = patient
                            && entry.kind.breeds()
                            && index > 0
                            && random(&mut self.random_state).is_multiple_of(20);
                        let mob = match self.entities.get_mut(&mob.id) {
                            Some(live) if small || young => {
                                live.age = if young { -24_000 } else { -1 };
                                live.clone()
                            }
                            _ => mob,
                        };
                        born.push(EntityChange::Spawned(mob));
                    }
                    Ok(_) | Err(EntityError::Collision | EntityError::Physics(_)) => {}
                    Err(EntityError::Capacity) => return Ok(born),
                    Err(error) => return Err(error),
                }
            }
        }
        Ok(born)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A dark plain with a pond in the east.
    struct Plain;
    impl WorldQuery for Plain {
        fn block_solid(&self, x: i32, y: i32, _: i32) -> bool {
            y < if x > 40 { 40 } else { 64 }
        }
        fn water_at(&self, x: i32, y: i32, _: i32) -> bool {
            x > 40 && (40..64).contains(&y)
        }
        fn surface_y(&self, x: i32, _: i32) -> Option<i32> {
            Some(if x > 40 { 40 } else { 64 })
        }
        fn floor_below(&self, x: i32, y: i32, _: i32, depth: i32) -> Option<f64> {
            let floor = if x > 40 { return None } else { 64 };
            (y >= floor && y - floor <= depth).then_some(f64::from(floor))
        }
    }

    fn table() -> Spawns {
        let entry = |kind, weight| SpawnEntry {
            kind,
            weight,
            low: 1,
            high: 4,
        };
        Spawns {
            groups: BTreeMap::from([
                (
                    Category::Monster,
                    vec![entry(MobKind::Zombie, 95), entry(MobKind::Witch, 5)],
                ),
                (Category::Creature, vec![entry(MobKind::Horse, 1)]),
                (Category::WaterAmbient, vec![entry(MobKind::Cod, 10)]),
            ]),
        }
    }

    #[test]
    fn every_group_finds_its_own_ground() {
        let mut world = EntityWorld::new(9, 1000).unwrap();
        let spawns = table();
        let player = PlayerTarget {
            id: 900_000,
            position: [0.5, 64.0, 0.5],
            attackable: true,
        };
        let mut next = 0;
        for _ in 0..3000 {
            world
                .spawn_naturally(
                    &Plain,
                    &[player],
                    true,
                    |_, _, _, _| Some(&spawns),
                    |_, _| SpawnHabitat::Temperate,
                    || {
                        next += 1;
                        Some((next, Uuid::from_u128(next as u128)))
                    },
                )
                .unwrap();
        }
        let count = |kind| world.entities().filter(|mob| mob.kind == kind).count();
        assert!(count(MobKind::Zombie) > count(MobKind::Witch));
        assert!(count(MobKind::Witch) > 0 && count(MobKind::Horse) > 0);
        assert!(count(MobKind::Cod) > 0);
        assert!(count(MobKind::Zombie) + count(MobKind::Witch) <= 70 + 4);
        assert!(count(MobKind::Horse) <= 10 + 4 && count(MobKind::Cod) <= 20 + 4);
        assert!(
            world
                .entities()
                .any(|mob| mob.kind == MobKind::Zombie && mob.is_baby())
        );
        for mob in world.entities() {
            assert_eq!(mob.kind == MobKind::Cod, mob.position[0] > 41.0);
            assert!(distance_squared(mob.position, player.position) >= 24.0 * 24.0);
        }
        // All of it survives a restart.
        let saved = serde_json::to_string(&world.snapshot()).unwrap();
        EntityWorld::restore(serde_json::from_str(&saved).unwrap(), 1000).unwrap();
    }

    #[test]
    fn peace_and_the_rule_keep_monsters_away() {
        let spawns = table();
        for peaceful in [true, false] {
            let mut world = EntityWorld::new(9, 1000).unwrap();
            world.set_peaceful(peaceful);
            world.set_monsters(peaceful);
            let player = PlayerTarget {
                id: 900_000,
                position: [0.5, 64.0, 0.5],
                attackable: true,
            };
            let mut next = 0;
            for _ in 0..500 {
                let identity = || {
                    next += 1;
                    Some((next, Uuid::from_u128(next as u128)))
                };
                world
                    .spawn_naturally(
                        &Plain,
                        &[player],
                        false,
                        |_, _, _, _| Some(&spawns),
                        |_, _| SpawnHabitat::Temperate,
                        identity,
                    )
                    .unwrap();
            }
            assert!(world.entities().all(|mob| mob.kind == MobKind::Cod));
        }
    }

    #[test]
    fn a_spawner_stops_when_it_is_crowded() {
        let mut world = EntityWorld::new(3, 1000).unwrap();
        let mut next = 0;
        let mut identity = || {
            next += 1;
            Some((next, Uuid::from_u128(next as u128)))
        };
        let at = [0, 64, 0];
        let place = SpawnHabitat::Temperate;
        let mut waits = 0;
        for _ in 0..200 {
            let kind = MobKind::CaveSpider;
            let (born, done) = world
                .spawn_from(at, kind, &Plain, place, &mut identity)
                .unwrap();
            assert!(born.len() <= 4 && (done || born.is_empty()));
            waits += usize::from(done);
        }
        assert!(waits > 50);
        let mobs: Vec<_> = world.entities().collect();
        assert!((6..=9).contains(&mobs.len()), "{}", mobs.len());
        for mob in mobs {
            assert!((mob.position[0] - 0.5).abs() <= 4.0 && mob.position[1] >= 64.0);
        }
        world.set_peaceful(true);
        let far = [30, 64, 30];
        let calm = world.spawn_from(far, MobKind::Zombie, &Plain, place, &mut identity);
        assert_eq!(calm.unwrap().0.len(), 0);
    }

    #[test]
    fn a_new_chunk_gets_its_herd() {
        let entry = SpawnEntry {
            kind: MobKind::Sheep,
            weight: 1,
            low: 4,
            high: 4,
        };
        let spawns = Spawns {
            groups: [(Category::Creature, vec![entry])].into(),
        };
        let mut world = EntityWorld::new(5, 64).unwrap();
        let mut next = 0;
        let mut identity = || {
            next += 1;
            Some((next, Uuid::from_u128(next as u128)))
        };
        let temperate = SpawnHabitat::Temperate;
        let born = world
            .populate(&Plain, (-2, 1), &spawns, 0.0, temperate, &mut identity)
            .unwrap();
        assert!((1..=4).contains(&born.len()), "{}", born.len());
        for mob in world.entities() {
            assert_eq!(mob.kind, MobKind::Sheep);
            assert!((-32.0..-16.0).contains(&mob.position[0]) && mob.position[1] == 64.0);
        }
        // Not in the pond.
        let wet = world
            .populate(&Plain, (4, 0), &spawns, 0.0, temperate, &mut identity)
            .unwrap();
        assert!(wet.is_empty());
    }
}
