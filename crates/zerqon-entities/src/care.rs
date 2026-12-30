//! What players do to mobs with what they hold: tame, heal, saddle, name.
use super::{EntityChange, EntityError, EntityWorld, Mob, MobKind, random};
use uuid::Uuid;

#[derive(Clone, Debug, PartialEq)]
pub enum Care {
    Tame,
    /// Sit down or stand up.
    Sit,
    Heal(u8),
    Saddle,
    Chest,
    Collar(u8),
    /// A JSON text component.
    Name(String),
    Mount,
    Trade,
    /// The golden apple for a weak zombie villager.
    Cure,
    Milk,
    Stew,
    Shear,
}

impl Care {
    /// Whether the item in the hand is used up.
    pub fn consumes(&self) -> bool {
        matches!(
            self,
            Self::Tame
                | Self::Heal(_)
                | Self::Saddle
                | Self::Chest
                | Self::Collar(_)
                | Self::Name(_)
                | Self::Cure
        )
    }
}

const COLORS: [&str; 16] = [
    "white",
    "orange",
    "magenta",
    "light_blue",
    "yellow",
    "lime",
    "pink",
    "gray",
    "light_gray",
    "cyan",
    "purple",
    "blue",
    "brown",
    "green",
    "red",
    "black",
];

/// Health that a pet gets back from food.
fn nourishment(kind: MobKind, item: &str) -> Option<u8> {
    let food = item.strip_prefix("minecraft:")?;
    match kind {
        MobKind::Wolf if kind.eats(item) => Some(match food {
            "cooked_beef" | "cooked_porkchop" => 16,
            "cooked_mutton" | "cooked_chicken" | "cooked_salmon" => 12,
            "cooked_rabbit" | "cooked_cod" | "rabbit_stew" => 10,
            "rotten_flesh" => 8,
            "beef" | "porkchop" | "rabbit" => 6,
            "mutton" | "chicken" | "cod" | "salmon" => 4,
            _ => 2,
        }),
        MobKind::Cat if kind.eats(item) => Some(2),
        MobKind::IronGolem if food == "iron_ingot" => Some(25),
        MobKind::Horse | MobKind::Donkey | MobKind::Mule => match food {
            "sugar" => Some(1),
            "wheat" => Some(2),
            "apple" | "carrot" => Some(3),
            "golden_carrot" => Some(4),
            "golden_apple" | "enchanted_golden_apple" => Some(10),
            "hay_block" => Some(20),
            _ => None,
        },
        MobKind::Llama | MobKind::TraderLlama => match food {
            "wheat" => Some(2),
            "hay_block" => Some(10),
            _ => None,
        },
        MobKind::HappyGhast if food == "snowball" => Some(1),
        _ => None,
    }
}

impl Mob {
    /// What a player with this item in hand can do to it, if anything.
    pub fn care(&self, player: Uuid, item: &str, sneaking: bool) -> Option<Care> {
        if !self.alive() {
            return None;
        }
        let extra = &self.extra;
        let hurt = self.health < self.maximum_health();
        if let Some(points) = nourishment(self.kind, item).filter(|_| hurt)
            && (extra.tame || self.kind == MobKind::IronGolem || self.kind == MobKind::HappyGhast)
        {
            return Some(Care::Heal(points));
        }
        if !extra.tame && !self.is_baby() && self.kind.tamed_by(item) {
            return (extra.owner.is_none() && !self.aggressive).then_some(Care::Tame);
        }
        match self.kind {
            MobKind::Cow | MobKind::Mooshroom | MobKind::Goat if !self.is_baby() => {
                if item == "minecraft:bucket" && self.kind != MobKind::Cow {
                    return Some(Care::Milk);
                }
                if self.kind == MobKind::Mooshroom {
                    match item {
                        "minecraft:bowl" => return Some(Care::Stew),
                        "minecraft:shears" if !self.sheared => return Some(Care::Shear),
                        _ => {}
                    }
                }
            }
            MobKind::SnowGolem | MobKind::Bogged if item == "minecraft:shears" && !self.sheared => {
                return Some(Care::Shear);
            }
            MobKind::ZombieVillager
                if item == "minecraft:golden_apple"
                    && self.effect_level(17) > 0.0
                    && extra.timer == 0 =>
            {
                return Some(Care::Cure);
            }
            _ => {}
        }
        if item == "minecraft:saddle"
            && !extra.saddled
            && !self.is_baby()
            && (matches!(self.kind, MobKind::Pig | MobKind::Strider | MobKind::Camel)
                || matches!(self.kind, MobKind::Horse | MobKind::Donkey | MobKind::Mule)
                    && extra.tame)
        {
            return Some(Care::Saddle);
        }
        if item == "minecraft:chest"
            && !extra.chested
            && extra.tame
            && !self.is_baby()
            && matches!(self.kind, MobKind::Donkey | MobKind::Mule | MobKind::Llama)
        {
            return Some(Care::Chest);
        }
        if self.owned_by(player) && matches!(self.kind, MobKind::Wolf | MobKind::Cat) {
            let color = item
                .strip_prefix("minecraft:")
                .and_then(|item| item.strip_suffix("_dye"))
                .and_then(|color| COLORS.iter().position(|name| *name == color));
            if let Some(color) = color {
                return (extra.mark != color as i32 + 1).then_some(Care::Collar(color as u8));
            }
        }
        if self.can_feed() && self.kind.eats(item) {
            // Feeding is the business of `feed`.
            return None;
        }
        if self.owned_by(player)
            && matches!(self.kind, MobKind::Wolf | MobKind::Cat | MobKind::Parrot)
        {
            return Some(Care::Sit);
        }
        if self.kind.trades()
            && !self.is_baby()
            && !sneaking
            && item != "minecraft:villager_spawn_egg"
        {
            return Some(Care::Trade);
        }
        let ridden = matches!(self.kind, MobKind::Pig | MobKind::Strider) && extra.saddled
            || self.kind.horselike() && !matches!(self.kind, MobKind::TraderLlama);
        (ridden && !self.is_baby() && !sneaking).then_some(Care::Mount)
    }
}

impl EntityWorld {
    /// Carries out what `Mob::care` offered.
    pub fn tend(
        &mut self,
        id: i32,
        player: Uuid,
        care: &Care,
    ) -> Result<Vec<EntityChange>, EntityError> {
        let mob = self.entities.get_mut(&id).ok_or(EntityError::Missing)?;
        if !mob.alive() {
            return Err(EntityError::Missing);
        }
        let mut changes = Vec::new();
        let status = |status| EntityChange::Status { id, status };
        match care {
            Care::Tame => {
                let chance = match mob.kind {
                    MobKind::Parrot => 10,
                    _ => 3,
                };
                if random(&mut self.random_state).is_multiple_of(chance) {
                    mob.extra.tame = true;
                    mob.extra.owner = Some(player);
                    mob.extra.sitting = matches!(mob.kind, MobKind::Wolf | MobKind::Cat);
                    // Red until somebody dyes the collar.
                    mob.extra.mark = 15;
                    if mob.kind == MobKind::Wolf {
                        mob.health = mob.maximum_health();
                        changes.push(EntityChange::Health {
                            id,
                            health: mob.health,
                        });
                    }
                    if let Some(brain) = self.brains.get_mut(&id) {
                        brain.path.clear();
                        brain.target = None;
                    }
                    changes.push(status(7));
                } else {
                    changes.push(status(6));
                }
            }
            Care::Sit => mob.extra.sitting = !mob.extra.sitting,
            Care::Heal(points) => {
                mob.health = (mob.health + f32::from(*points)).min(mob.maximum_health());
                changes.push(EntityChange::Health {
                    id,
                    health: mob.health,
                });
            }
            Care::Saddle => mob.extra.saddled = true,
            Care::Chest => mob.extra.chested = true,
            Care::Collar(color) => mob.extra.mark = i32::from(*color) + 1,
            Care::Name(name) => {
                mob.extra.name = Some(name.clone());
                mob.extra.persistent = true;
            }
            Care::Cure => {
                mob.extra.timer = 3600 + (random(&mut self.random_state) % 2401) as i32;
                mob.extra.persistent = true;
                if let Some(trade) = &mut mob.extra.trade {
                    trade.gossip_about(player, 125);
                }
                mob.effects.retain(|effect| effect.id != 17);
                changes.push(EntityChange::EffectRemoved { id, effect: 17 });
                changes.push(status(16));
            }
            Care::Shear if mob.kind == MobKind::Mooshroom => {
                // It becomes a cow in the next tick. Until then nobody gets
                // more mushrooms from it.
                if std::mem::replace(&mut mob.sheared, true) {
                    return Err(EntityError::Missing);
                }
                let extra = super::Extra {
                    name: mob.extra.name.clone(),
                    persistent: mob.extra.persistent,
                    ..Default::default()
                };
                let wanted = super::Wanted {
                    kind: MobKind::Cow,
                    position: mob.position,
                    yaw: mob.yaw,
                    age: 0,
                    extra,
                    replaces: Some(id),
                };
                let item = if mob.extra.variant == 1 {
                    "minecraft:brown_mushroom"
                } else {
                    "minecraft:red_mushroom"
                };
                self.gifts.push(super::Gift {
                    position: mob.position,
                    item,
                    count: 5,
                });
                self.wanted.push(wanted);
            }
            Care::Shear => {
                mob.sheared = true;
                let (item, count) = if mob.kind == MobKind::SnowGolem {
                    ("minecraft:carved_pumpkin", 1)
                } else {
                    ("minecraft:red_mushroom", 2)
                };
                self.gifts.push(super::Gift {
                    position: mob.position,
                    item,
                    count,
                });
            }
            Care::Milk | Care::Stew | Care::Mount | Care::Trade => {}
        }
        changes.push(EntityChange::Look { id });
        Ok(changes)
    }

    /// Villagers think worse of a player who hits one of them, and far worse
    /// when they see one die.
    pub fn blame(&mut self, player: Uuid, victim: &Mob) -> Option<EntityChange> {
        if victim.kind != MobKind::Villager {
            return None;
        }
        if let Some(mob) = self.entities.get_mut(&victim.id).filter(|mob| mob.alive()) {
            mob.extra.trade.as_mut()?.gossip_about(player, -25);
            // Angry clouds.
            return Some(EntityChange::Status {
                id: victim.id,
                status: 13,
            });
        }
        for mob in self.entities.values_mut() {
            if mob.id != victim.id
                && mob.alive()
                && super::distance_squared(mob.position, victim.position) < 16.0 * 16.0
                && let Some(trade) = &mut mob.extra.trade
            {
                trade.gossip_about(player, -125);
            }
        }
        None
    }
    /// Changes the trade of a villager in place.
    pub fn trade_mut(&mut self, id: i32) -> Option<&mut super::Trade> {
        self.entities
            .get_mut(&id)
            .filter(|mob| mob.alive())?
            .extra
            .trade
            .as_deref_mut()
    }
}
