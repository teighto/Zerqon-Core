use super::{
    AnimalDrop, EntityChange, EntityError, EntityWorld, MAX_ENTITIES, Mob, MobKind, SpawnHabitat,
    WorldQuery, random,
};
use uuid::Uuid;

/// The wool of a sheep by the number of its coat.
pub const WOOL: [&str; 16] = [
    "minecraft:white_wool",
    "minecraft:orange_wool",
    "minecraft:magenta_wool",
    "minecraft:light_blue_wool",
    "minecraft:yellow_wool",
    "minecraft:lime_wool",
    "minecraft:pink_wool",
    "minecraft:gray_wool",
    "minecraft:light_gray_wool",
    "minecraft:cyan_wool",
    "minecraft:purple_wool",
    "minecraft:blue_wool",
    "minecraft:brown_wool",
    "minecraft:green_wool",
    "minecraft:red_wool",
    "minecraft:black_wool",
];

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum AnimalAction {
    Milk,
    Shear,
    Dye(u8),
}

impl AnimalDrop {
    pub fn items(self) -> (&'static str, Option<&'static str>) {
        let (primary, secondary) = self.kind.loot();
        (
            primary,
            self.wool
                .and_then(|id| WOOL.get(usize::from(id)).copied())
                .or(secondary),
        )
    }

    pub(super) fn valid_wool(&self) -> bool {
        match self.wool {
            None => (1..=2).contains(&self.meat) && self.leather <= 1,
            Some(id) if usize::from(id) < WOOL.len() => {
                if self.meat == 0 {
                    (1..=3).contains(&self.leather)
                } else {
                    self.meat <= 2 && self.leather == 1
                }
            }
            _ => false,
        }
    }
}

impl Mob {
    pub(super) fn valid_coat(&self) -> bool {
        match self.kind {
            MobKind::Sheep => self.coat < 16 && self.grazing <= 40,
            MobKind::Rabbit => self.coat <= 5 && !self.sheared && self.grazing == 0,
            _ => self.coat == 0 && !self.sheared && self.grazing == 0,
        }
    }
    pub(super) fn choose_coat(&mut self, habitat: SpawnHabitat, rng: &mut u64) {
        self.coat = match self.kind {
            MobKind::Rabbit => match habitat {
                SpawnHabitat::Desert => 4,
                SpawnHabitat::Snow => {
                    if random(rng).is_multiple_of(5) {
                        3
                    } else {
                        1
                    }
                }
                _ => match random(rng) % 10 {
                    0..=4 => 0,
                    5..=8 => 5,
                    _ => 2,
                },
            },
            MobKind::Sheep => match random(rng) % 1000 {
                0..=49 => 15,
                50..=99 => 7,
                100..=149 => 8,
                150..=178 => 12,
                179 => 6,
                _ => 0,
            },
            _ => 0,
        };
    }
    pub fn animal_action(&self, item: &str) -> Option<AnimalAction> {
        if !self.alive() {
            return None;
        }
        match self.kind {
            MobKind::Cow if !self.is_baby() && item == "minecraft:bucket" => {
                Some(AnimalAction::Milk)
            }
            MobKind::Sheep if !self.sheared => {
                if item == "minecraft:shears" && !self.is_baby() {
                    return Some(AnimalAction::Shear);
                }
                let color = item.strip_suffix("_dye")?;
                let id = WOOL
                    .iter()
                    .position(|name| name.strip_suffix("_wool") == Some(color))?
                    as u8;
                (self.coat != id).then_some(AnimalAction::Dye(id))
            }
            _ => None,
        }
    }
    pub(super) fn tick_grazing(
        &mut self,
        world: &impl WorldQuery,
        rng: &mut u64,
        interrupted: bool,
        changes: &mut Vec<EntityChange>,
    ) {
        if interrupted || !self.on_ground {
            self.grazing = 0;
        } else if self.grazing > 0 {
            self.grazing -= 1;
            if self.grazing == 4 {
                changes.push(EntityChange::AteGrass { id: self.id });
            }
        } else if (self.sheared || self.is_baby())
            && random(rng).is_multiple_of(if self.is_baby() { 50 } else { 1000 })
            && world.grass_at(self.position.map(|n| n.floor() as i32))
        {
            self.grazing = 40;
            changes.push(EntityChange::Graze { id: self.id });
        }
    }
}

impl EntityWorld {
    pub fn animal_interaction(
        &mut self,
        id: i32,
        action: AnimalAction,
        drop_id: Uuid,
    ) -> Result<EntityChange, EntityError> {
        let mob = self.entities.get_mut(&id).ok_or(EntityError::Missing)?;
        if !mob.alive() {
            return Err(EntityError::Missing);
        }
        match action {
            AnimalAction::Milk if mob.kind == MobKind::Cow && !mob.is_baby() => {}
            AnimalAction::Shear if mob.kind == MobKind::Sheep && !mob.is_baby() && !mob.sheared => {
                if drop_id.is_nil()
                    || self.identities.contains(&drop_id)
                    || self.pending_loot.contains_key(&drop_id)
                {
                    return Err(EntityError::Duplicate);
                }
                if self.pending_loot.len() >= MAX_ENTITIES {
                    return Err(EntityError::Capacity);
                }
                // Save the fleece and its own delivery ID alongside the shorn
                // flag. Future shears must not reuse a previous drop tombstone.
                self.pending_loot.insert(
                    drop_id,
                    AnimalDrop {
                        kind: mob.kind,
                        position: mob.position,
                        meat: 0,
                        leather: 1 + (random(&mut self.random_state) % 3) as u8,
                        wool: Some(mob.coat),
                        death: None,
                    },
                );
                mob.sheared = true;
            }
            AnimalAction::Dye(color)
                if mob.kind == MobKind::Sheep
                    && !mob.sheared
                    && color < 16
                    && color != mob.coat =>
            {
                mob.coat = color;
            }
            _ => return Err(EntityError::Invalid("invalid animal interaction")),
        }
        Ok(EntityChange::AnimalAction { id, action })
    }

    pub fn grazed(&mut self, id: i32) -> Result<Vec<EntityChange>, EntityError> {
        let mob = self.entities.get_mut(&id).ok_or(EntityError::Missing)?;
        if mob.kind != MobKind::Sheep || !mob.alive() || mob.grazing != 4 {
            return Ok(Vec::new());
        }
        mob.grazing = 3;
        mob.sheared = false;
        let mut changes = vec![EntityChange::Coat { id }];
        if mob.is_baby() {
            mob.age = (mob.age + 1200).min(0);
            if !mob.is_baby() {
                mob.age = mob.forced_age;
                changes.push(EntityChange::AgeChanged { id, baby: false });
            }
        }
        Ok(changes)
    }
}
