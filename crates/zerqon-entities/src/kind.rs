//! What sets the kinds of mobs apart. Plain numbers come from the official
//! server through `kinds.rs`, habits are written here.
use crate::kinds::FACTS;
pub use crate::kinds::MobKind;

/// The group that a kind counts to when mobs appear by themselves.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub enum Category {
    Monster,
    Creature,
    Ambient,
    Axolotls,
    UndergroundWaterCreature,
    WaterCreature,
    WaterAmbient,
    Misc,
}

impl Category {
    pub const NATURAL: [Self; 7] = [
        Self::Monster,
        Self::Creature,
        Self::Ambient,
        Self::Axolotls,
        Self::UndergroundWaterCreature,
        Self::WaterCreature,
        Self::WaterAmbient,
    ];
    pub fn name(self) -> &'static str {
        match self {
            Self::Monster => "monster",
            Self::Creature => "creature",
            Self::Ambient => "ambient",
            Self::Axolotls => "axolotls",
            Self::UndergroundWaterCreature => "underground_water_creature",
            Self::WaterCreature => "water_creature",
            Self::WaterAmbient => "water_ambient",
            Self::Misc => "misc",
        }
    }
    /// How many of them may live around one player.
    pub fn limit(self) -> usize {
        match self {
            Self::Monster => 70,
            Self::Creature => 10,
            Self::Ambient => 15,
            Self::WaterAmbient => 20,
            Self::Axolotls | Self::UndergroundWaterCreature | Self::WaterCreature => 5,
            Self::Misc => 0,
        }
    }
}

pub(crate) struct Facts {
    pub name: &'static str,
    pub title: &'static str,
    pub category: Category,
    pub fireproof: bool,
    pub ambient: bool,
    pub steps: bool,
    pub width: f32,
    pub height: f32,
    pub eye: f32,
    pub health: f32,
    pub speed: f32,
    pub follow: f32,
    pub damage: f32,
    pub armor: f32,
    pub grip: f32,
    pub step: f32,
    pub safe_fall: f32,
    pub shove: f32,
}

/// How a kind gets from one place to another.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Motion {
    Walk,
    Fly,
    Swim,
    /// Swims in water and walks on land.
    Amphibious,
    Hop,
    Still,
}

/// How a kind feels about players.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Temper {
    Timid,
    /// Fights only those who hurt or annoy it.
    Provoked,
    Hostile,
}

/// What a kind throws at its target.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Shot {
    Arrow,
    Trident,
    SmallFireball,
    LargeFireball,
    DragonFireball,
    Skull,
    Snowball,
    Potion,
    Spit,
    Bullet,
    WindCharge,
    /// Not a body: the harm arrives at once.
    Beam,
    Fangs,
    Boom,
}

impl MobKind {
    pub(crate) fn facts(self) -> &'static Facts {
        &FACTS[self as usize]
    }
    pub fn category(self) -> Category {
        self.facts().category
    }
    pub fn title(self) -> &'static str {
        self.facts().title
    }
    pub fn step_height(self) -> f32 {
        self.facts().step
    }
    pub fn dimensions(self) -> [f64; 2] {
        // The usual size of these is two.
        if self == Self::SulfurCube {
            return [f64::from(0.98_f32); 2];
        }
        let facts = self.facts();
        [f64::from(facts.width), f64::from(facts.height)]
    }
    pub fn maximum_health(self) -> f32 {
        match self {
            Self::SulfurCube => 8.0,
            Self::Slime | Self::MagmaCube => 1.0,
            _ => self.facts().health,
        }
    }
    pub fn identifier(self) -> &'static str {
        self.facts().name
    }
    pub fn from_name(name: &str) -> Option<Self> {
        let name = name.strip_prefix("minecraft:").unwrap_or(name);
        Self::ALL
            .into_iter()
            .find(|kind| &kind.identifier()["minecraft:".len()..] == name)
    }
    pub fn from_spawn_egg(item: &str) -> Option<Self> {
        Self::from_name(
            item.strip_prefix("minecraft:")?
                .strip_suffix("_spawn_egg")?,
        )
    }
    /// What animals fall in love over, or what tamed ones are healed with.
    pub fn eats(self, item: &str) -> bool {
        let Some(item) = item.strip_prefix("minecraft:") else {
            return false;
        };
        match self {
            Self::Cow | Self::Mooshroom | Self::Sheep | Self::Goat => item == "wheat",
            Self::SulfurCube | Self::Frog => item == "slime_ball",
            Self::Rabbit => matches!(item, "carrot" | "golden_carrot" | "dandelion"),
            Self::Pig => matches!(item, "carrot" | "potato" | "beetroot"),
            Self::Chicken | Self::Parrot => matches!(
                item,
                "wheat_seeds"
                    | "melon_seeds"
                    | "pumpkin_seeds"
                    | "beetroot_seeds"
                    | "torchflower_seeds"
                    | "pitcher_pod"
            ),
            Self::Armadillo => item == "spider_eye",
            Self::Axolotl => item == "tropical_fish_bucket",
            Self::Bee => {
                item.ends_with("_tulip")
                    || matches!(
                        item,
                        "dandelion"
                            | "open_eyeblossom"
                            | "poppy"
                            | "blue_orchid"
                            | "allium"
                            | "azure_bluet"
                            | "oxeye_daisy"
                            | "cornflower"
                            | "lily_of_the_valley"
                            | "wither_rose"
                            | "torchflower"
                            | "sunflower"
                            | "lilac"
                            | "peony"
                            | "rose_bush"
                            | "pitcher_plant"
                            | "flowering_azalea_leaves"
                            | "flowering_azalea"
                            | "mangrove_propagule"
                            | "cherry_leaves"
                            | "pink_petals"
                            | "wildflowers"
                            | "chorus_flower"
                            | "spore_blossom"
                            | "cactus_flower"
                    )
            }
            Self::Camel => item == "cactus",
            Self::Cat | Self::Ocelot => matches!(item, "cod" | "salmon"),
            Self::Fox => matches!(item, "sweet_berries" | "glow_berries"),
            Self::HappyGhast => item == "snowball",
            Self::Hoglin => item == "crimson_fungus",
            Self::Horse | Self::Donkey | Self::Mule => matches!(
                item,
                "golden_carrot" | "golden_apple" | "enchanted_golden_apple"
            ),
            Self::Llama | Self::TraderLlama => item == "hay_block",
            Self::Nautilus => {
                matches!(
                    item,
                    "cod"
                        | "salmon"
                        | "tropical_fish"
                        | "pufferfish"
                        | "cooked_cod"
                        | "cooked_salmon"
                ) || matches!(
                    item,
                    "pufferfish_bucket" | "cod_bucket" | "salmon_bucket" | "tropical_fish_bucket"
                )
            }
            Self::Panda => item == "bamboo",
            Self::Sniffer => item == "torchflower_seeds",
            Self::Strider => item == "warped_fungus",
            Self::Turtle => item == "seagrass",
            Self::Wolf => matches!(
                item,
                "beef"
                    | "chicken"
                    | "cooked_beef"
                    | "cooked_chicken"
                    | "cooked_mutton"
                    | "cooked_porkchop"
                    | "cooked_rabbit"
                    | "mutton"
                    | "porkchop"
                    | "rabbit"
                    | "rotten_flesh"
                    | "cod"
                    | "cooked_cod"
                    | "salmon"
                    | "cooked_salmon"
                    | "tropical_fish"
                    | "pufferfish"
                    | "rabbit_stew"
            ),
            _ => false,
        }
    }
    /// Everybody that follows a player with food.
    pub const EATERS: [Self; 29] = [
        Self::Cow,
        Self::Mooshroom,
        Self::Sheep,
        Self::Goat,
        Self::Frog,
        Self::Rabbit,
        Self::Pig,
        Self::Chicken,
        Self::Armadillo,
        Self::Axolotl,
        Self::Bee,
        Self::Camel,
        Self::Cat,
        Self::Ocelot,
        Self::Fox,
        Self::Hoglin,
        Self::Horse,
        Self::Donkey,
        Self::Llama,
        Self::TraderLlama,
        Self::Nautilus,
        Self::Panda,
        Self::Sniffer,
        Self::Strider,
        Self::Turtle,
        Self::SulfurCube,
        Self::Parrot,
        Self::Mule,
        Self::HappyGhast,
    ];
    /// Whether two of them have young. The others only grow up on food.
    pub fn breeds(self) -> bool {
        !matches!(
            self,
            Self::SulfurCube | Self::Parrot | Self::Mule | Self::HappyGhast
        ) && self.has_food()
    }
    fn has_food(self) -> bool {
        matches!(
            self,
            Self::Cow
                | Self::Mooshroom
                | Self::Sheep
                | Self::Goat
                | Self::Frog
                | Self::Rabbit
                | Self::Pig
                | Self::Chicken
                | Self::Armadillo
                | Self::Axolotl
                | Self::Bee
                | Self::Camel
                | Self::Cat
                | Self::Ocelot
                | Self::Fox
                | Self::Hoglin
                | Self::Horse
                | Self::Donkey
                | Self::Llama
                | Self::TraderLlama
                | Self::Nautilus
                | Self::Panda
                | Self::Sniffer
                | Self::Strider
                | Self::Turtle
                | Self::Wolf
        )
    }
    /// Whether the young of a kind grow up. Small zombies and piglins do not.
    pub fn grows(self) -> bool {
        self.has_food()
            || matches!(
                self,
                Self::SulfurCube
                    | Self::Parrot
                    | Self::Mule
                    | Self::HappyGhast
                    | Self::Villager
                    | Self::Squid
                    | Self::GlowSquid
                    | Self::Dolphin
                    | Self::PolarBear
                    | Self::SkeletonHorse
                    | Self::ZombieHorse
                    | Self::Tadpole
            )
    }
    /// Kinds that are small for good when they appear small.
    pub fn has_small_form(self) -> bool {
        matches!(
            self,
            Self::Zombie
                | Self::Husk
                | Self::Drowned
                | Self::ZombieVillager
                | Self::ZombifiedPiglin
                | Self::Piglin
                | Self::Zoglin
        )
    }
    /// The number of the synchronized field that makes the client draw a
    /// small mob.
    pub fn baby_field(self) -> Option<u8> {
        match self {
            Self::Piglin => Some(17),
            Self::Slime | Self::MagmaCube => None,
            _ if self.grows() || self.has_small_form() => Some(16),
            _ => None,
        }
    }
    /// How large the young are next to grown ones.
    pub fn young_scale(self) -> f64 {
        match self {
            Self::HappyGhast => 0.2375,
            Self::Turtle => 0.3,
            Self::Axolotl | Self::Bee | Self::Fox | Self::Goat => 0.5,
            _ => 0.5,
        }
    }
    pub fn hostile(self) -> bool {
        // Bucket cubes count as monsters for the spawner only.
        !matches!(
            self,
            Self::SulfurCube | Self::ZombieHorse | Self::CamelHusk | Self::ZombieNautilus
        ) && self.category() == Category::Monster
    }
    /// Belongs to those that a golem fights.
    pub fn enemy(self) -> bool {
        self.hostile()
    }
    pub fn temper(self) -> Temper {
        match self {
            Self::Enderman
            | Self::ZombifiedPiglin
            | Self::Wolf
            | Self::Bee
            | Self::PolarBear
            | Self::IronGolem
            | Self::Llama
            | Self::TraderLlama
            | Self::Panda
            | Self::Dolphin
            | Self::Goat
            | Self::Nautilus => Temper::Provoked,
            _ if self.hostile() => Temper::Hostile,
            _ => Temper::Timid,
        }
    }
    pub fn neutral(self) -> bool {
        self.temper() == Temper::Provoked
    }
    /// Whether a hit on one calls its kin nearby.
    pub fn calls_kin(self) -> bool {
        matches!(
            self,
            Self::ZombifiedPiglin | Self::Wolf | Self::Bee | Self::Dolphin
        )
    }
    /// Bane of arthropods hurts these more.
    pub fn arthropod(self) -> bool {
        matches!(
            self,
            Self::Spider | Self::CaveSpider | Self::Bee | Self::Endermite | Self::Silverfish
        )
    }
    /// Smite hurts these more, healing hurts them and harming heals them.
    pub fn undead(self) -> bool {
        matches!(
            self,
            Self::Zombie
                | Self::Husk
                | Self::Drowned
                | Self::ZombieVillager
                | Self::ZombifiedPiglin
                | Self::Zoglin
                | Self::ZombieHorse
                | Self::ZombieNautilus
                | Self::CamelHusk
                | Self::Skeleton
                | Self::SkeletonHorse
                | Self::WitherSkeleton
                | Self::Stray
                | Self::Parched
                | Self::Bogged
                | Self::Phantom
                | Self::Wither
        )
    }
    pub fn illager(self) -> bool {
        matches!(
            self,
            Self::Evoker | Self::Vindicator | Self::Pillager | Self::Illusioner
        )
    }
    pub fn raider(self) -> bool {
        self.illager() || matches!(self, Self::Ravager | Self::Witch)
    }
    /// What is left of a hit after the armor that a kind is born with.
    pub(crate) fn absorb(self, amount: f32) -> f32 {
        let armor = self.facts().armor;
        if armor <= 0.0 {
            return amount;
        }
        amount * (1.0 - (armor - amount / 2.0).clamp(armor * 0.2, 20.0) / 25.0)
    }
    /// The part of a push that does not move a kind.
    pub fn grip(self) -> f64 {
        f64::from(self.facts().grip)
    }
    /// How hard its own hits push.
    pub fn shove(self) -> f64 {
        f64::from(self.facts().shove)
    }
    pub fn fireproof(self) -> bool {
        self.facts().fireproof
    }
    pub fn burns_in_daylight(self) -> bool {
        matches!(
            self,
            Self::Zombie
                | Self::ZombieVillager
                | Self::Drowned
                | Self::Skeleton
                | Self::Stray
                | Self::Bogged
                | Self::Phantom
                | Self::ZombieHorse
                | Self::ZombieNautilus
        )
    }
    pub fn uses_bow(self) -> bool {
        matches!(
            self,
            Self::Skeleton | Self::Stray | Self::Bogged | Self::Parched | Self::Illusioner
        )
    }
    pub(crate) fn bow_cooldown(self, hard: bool) -> u16 {
        match (self, hard) {
            (Self::Bogged | Self::Parched, true) => 50,
            (Self::Bogged | Self::Parched, false) => 70,
            (_, true) => 20,
            (_, false) => 40,
        }
    }
    /// What it shoots, from how far and how many ticks lie between two shots.
    pub fn shot(self) -> Option<(Shot, f64, u16)> {
        Some(match self {
            Self::Blaze => (Shot::SmallFireball, 48.0, 100),
            Self::Ghast => (Shot::LargeFireball, 64.0, 60),
            Self::Wither => (Shot::Skull, 20.0, 40),
            Self::SnowGolem => (Shot::Snowball, 10.0, 20),
            Self::Witch => (Shot::Potion, 10.0, 60),
            Self::Pillager | Self::Piglin => (Shot::Arrow, 8.0, 45),
            Self::Drowned => (Shot::Trident, 10.0, 40),
            Self::Llama | Self::TraderLlama => (Shot::Spit, 20.0, 40),
            Self::Shulker => (Shot::Bullet, 20.0, 60),
            Self::Breeze => (Shot::WindCharge, 16.0, 40),
            Self::Guardian => (Shot::Beam, 15.0, 80),
            Self::ElderGuardian => (Shot::Beam, 15.0, 60),
            Self::Evoker => (Shot::Fangs, 12.0, 100),
            Self::Warden => (Shot::Boom, 15.0, 60),
            Self::EnderDragon => (Shot::DragonFireball, 64.0, 120),
            _ => return None,
        })
    }
    /// The item that a kind holds when it appears.
    pub fn held(self) -> Option<&'static str> {
        Some(match self {
            kind if kind.uses_bow() => "minecraft:bow",
            Self::WitherSkeleton => "minecraft:stone_sword",
            Self::ZombifiedPiglin => "minecraft:golden_sword",
            Self::PiglinBrute => "minecraft:golden_axe",
            Self::Vindicator => "minecraft:iron_axe",
            Self::Pillager => "minecraft:crossbow",
            Self::Vex => "minecraft:iron_sword",
            _ => return None,
        })
    }
    pub(crate) fn climbs_walls(self) -> bool {
        matches!(self, Self::Spider | Self::CaveSpider)
    }
    pub fn motion(self) -> Motion {
        match self {
            Self::Allay
            | Self::Bat
            | Self::Bee
            | Self::Parrot
            | Self::Vex
            | Self::Phantom
            | Self::Ghast
            | Self::HappyGhast
            | Self::Blaze
            | Self::Wither
            | Self::EnderDragon => Motion::Fly,
            Self::Cod
            | Self::Salmon
            | Self::TropicalFish
            | Self::Pufferfish
            | Self::Squid
            | Self::GlowSquid
            | Self::Dolphin
            | Self::Guardian
            | Self::ElderGuardian
            | Self::Tadpole
            | Self::Nautilus
            | Self::ZombieNautilus => Motion::Swim,
            Self::Axolotl | Self::Turtle | Self::Frog | Self::Drowned => Motion::Amphibious,
            Self::Slime | Self::MagmaCube | Self::SulfurCube | Self::Rabbit => Motion::Hop,
            Self::Shulker => Motion::Still,
            _ => Motion::Walk,
        }
    }
    /// Flies through blocks.
    pub fn ghostly(self) -> bool {
        matches!(self, Self::EnderDragon | Self::Vex)
    }
    pub fn swims(self) -> bool {
        matches!(self.motion(), Motion::Swim | Motion::Amphibious)
    }
    /// Does not need air.
    pub fn breathes_water(self) -> bool {
        self.swims() || self.undead() || matches!(self, Self::Warden | Self::IronGolem)
    }
    /// Blocks per tick through air or water at an easy pace.
    pub(crate) fn glide(self) -> f64 {
        match self {
            Self::Bat | Self::Allay => 0.12,
            Self::Bee | Self::Parrot => 0.14,
            Self::Vex => 0.2,
            Self::Phantom => 0.35,
            Self::Ghast | Self::HappyGhast => 0.08,
            Self::Blaze => 0.13,
            Self::Wither => 0.2,
            Self::EnderDragon => 0.5,
            Self::Dolphin => 0.22,
            Self::Squid | Self::GlowSquid => 0.05,
            Self::Guardian | Self::ElderGuardian => 0.11,
            Self::Salmon => 0.1,
            Self::Nautilus | Self::ZombieNautilus => 0.13,
            Self::Axolotl | Self::Turtle | Self::Drowned => 0.1,
            _ => 0.07,
        }
    }
    pub fn attack_damage(self) -> f32 {
        match self {
            // With what they hold.
            Self::WitherSkeleton => 9.0,
            Self::ZombifiedPiglin => 5.0,
            Self::PiglinBrute => 13.0,
            Self::Vindicator => 13.0,
            Self::Vex => 9.0,
            Self::SulfurCube => 0.0,
            kind if kind.temper() == Temper::Timid && !kind.hunts_anything() => 0.0,
            Self::Creeper => 0.0,
            kind if kind.uses_bow() => 0.0,
            _ => self.facts().damage,
        }
    }
    pub fn walk_speed(self) -> f64 {
        match self {
            // Shares the default, which nobody walks with.
            Self::SulfurCube => 0.4,
            Self::Slime => 0.3,
            Self::Frog => 0.25,
            Self::Axolotl => 0.15,
            Self::Turtle => 0.12,
            // As f64 literals, which older worlds were simulated with.
            Self::Zombie | Self::Sheep | Self::ZombifiedPiglin | Self::Husk => 0.23,
            Self::Spider | Self::CaveSpider | Self::Enderman | Self::Rabbit => 0.3,
            Self::Cow => 0.2,
            _ => (f64::from(self.facts().speed) * 1e6).round() / 1e6,
        }
    }
    pub fn follow_range(self) -> f64 {
        f64::from(self.facts().follow)
    }
    pub(crate) fn stroll_modifier(self) -> f64 {
        match self {
            Self::Creeper | Self::Spider | Self::CaveSpider => 0.8,
            Self::Rabbit
            | Self::Evoker
            | Self::Illusioner
            | Self::Vindicator
            | Self::PiglinBrute
            | Self::Piglin
            | Self::IronGolem
            | Self::Breeze => 0.6,
            Self::Villager | Self::Warden => 0.5,
            Self::WanderingTrader => 0.35,
            Self::Ravager => 0.4,
            Self::Creaking => 0.3,
            Self::Hoglin => 0.4,
            Self::Horse | Self::Donkey | Self::Mule | Self::Llama | Self::TraderLlama => 0.7,
            _ => 1.0,
        }
    }
    /// How much faster than its usual pace it runs after a target.
    pub(crate) fn charge_modifier(self) -> f64 {
        match self {
            Self::PolarBear | Self::Bee => 1.25,
            Self::Fox | Self::Panda | Self::Warden => 1.2,
            Self::Evoker | Self::Illusioner => 0.5,
            Self::Ocelot | Self::Cat => 1.3,
            _ => 1.0,
        }
    }
    pub(crate) fn panic_modifier(self) -> f64 {
        match self {
            Self::Cow | Self::Mooshroom | Self::Goat => 2.0,
            Self::Rabbit | Self::Fox => 2.2,
            Self::Chicken => 1.4,
            Self::Villager => 0.75,
            Self::WanderingTrader => 0.5,
            Self::Horse | Self::Donkey | Self::Mule | Self::Llama | Self::TraderLlama => 1.2,
            _ => 1.25,
        }
    }
    pub(crate) fn tempt_modifier(self) -> f64 {
        match self {
            Self::Cow | Self::Mooshroom => 1.25,
            Self::Pig => 1.2,
            Self::Sheep => 1.1,
            Self::Cat | Self::Ocelot => 0.6,
            _ => 1.0,
        }
    }
    pub(crate) fn look_distance(self) -> f64 {
        if self.hostile() { 8.0 } else { 6.0 }
    }
    pub fn eye_height(self) -> f64 {
        match self {
            Self::SulfurCube => 0.35,
            _ => (f64::from(self.facts().eye) * 1e5).round() / 1e5,
        }
    }
    pub fn has_ambient_sound(self) -> bool {
        self.facts().ambient
            || matches!(
                self,
                Self::Bee | Self::Axolotl | Self::Turtle | Self::Breeze
            )
    }
    pub fn has_step_sound(self) -> bool {
        self.facts().steps
    }
    pub fn safe_fall(self) -> f64 {
        f64::from(self.facts().safe_fall)
    }
    /// Never hurt by a fall.
    pub fn falls_softly(self) -> bool {
        matches!(
            self,
            Self::Chicken
                | Self::Cat
                | Self::Ocelot
                | Self::IronGolem
                | Self::SnowGolem
                | Self::Shulker
                | Self::MagmaCube
                | Self::Slime
                | Self::Breeze
                | Self::Warden
        ) || self.motion() == Motion::Fly
    }
    /// Stays in the world when nobody is near.
    pub fn stays(self) -> bool {
        !self.hostile() && !matches!(self.category(), Category::Ambient | Category::WaterAmbient)
            || matches!(
                self,
                Self::Warden
                    | Self::ElderGuardian
                    | Self::Wither
                    | Self::EnderDragon
                    | Self::Shulker
            )
    }
    /// Kinds that a player wins over, and with what.
    pub fn tamed_by(self, item: &str) -> bool {
        match self {
            Self::Wolf => item == "minecraft:bone",
            Self::Cat => self.eats(item),
            Self::Parrot => self.eats(item),
            Self::Nautilus => {
                matches!(item, "minecraft:pufferfish" | "minecraft:pufferfish_bucket")
            }
            _ => false,
        }
    }
    /// Has an owner once tamed.
    pub fn tamable(self) -> bool {
        matches!(self, Self::Wolf | Self::Cat | Self::Parrot | Self::Nautilus) || self.horselike()
    }
    pub fn horselike(self) -> bool {
        matches!(
            self,
            Self::Horse
                | Self::Donkey
                | Self::Mule
                | Self::SkeletonHorse
                | Self::ZombieHorse
                | Self::Llama
                | Self::TraderLlama
                | Self::Camel
                | Self::CamelHusk
        )
    }
    pub fn trades(self) -> bool {
        matches!(self, Self::Villager | Self::WanderingTrader)
    }
    /// A size that the client is told, as slimes have.
    pub fn sized(self) -> bool {
        matches!(self, Self::Slime | Self::MagmaCube | Self::Phantom)
    }
    pub(crate) fn hunts_anything(self) -> bool {
        matches!(
            self,
            Self::Cat | Self::Ocelot | Self::Fox | Self::Axolotl | Self::Frog | Self::SnowGolem
        )
    }
    /// Whether a kind attacks another on sight.
    pub fn hunts(self, other: Self, small: bool) -> bool {
        use MobKind::*;
        match self {
            IronGolem => other.enemy() && other != Creeper,
            SnowGolem => other.enemy(),
            Wolf => {
                matches!(
                    other,
                    Sheep | Rabbit | Fox | Skeleton | Stray | Bogged | Parched | WitherSkeleton
                ) || other == Turtle && small
            }
            Cat => other == Rabbit || other == Turtle && small,
            Ocelot => other == Chicken || other == Turtle && small,
            Fox => matches!(other, Chicken | Rabbit) || other == Turtle && small,
            Zombie | Husk | ZombieVillager | Drowned => {
                matches!(other, Villager | WanderingTrader | IronGolem)
                    || other == Turtle && small
                    || self == Drowned && other == Axolotl
            }
            Skeleton | Stray | Bogged | Parched | Spider | CaveSpider => {
                other == IronGolem || other == Turtle && small && !self.climbs_walls()
            }
            Slime | MagmaCube => other == IronGolem,
            WitherSkeleton => matches!(other, Piglin | PiglinBrute | IronGolem),
            Piglin | PiglinBrute => {
                matches!(other, WitherSkeleton | Wither) || self == Piglin && other == Hoglin
            }
            Vindicator | Evoker | Pillager | Illusioner | Ravager => {
                matches!(other, Villager | WanderingTrader | IronGolem)
            }
            Wither => !other.undead() && other != Ghast,
            Zoglin => !matches!(other, Zoglin | Creeper),
            Warden => other != Warden,
            Axolotl => matches!(
                other,
                Cod | Salmon
                    | TropicalFish
                    | Pufferfish
                    | Squid
                    | GlowSquid
                    | Tadpole
                    | Drowned
                    | Guardian
                    | ElderGuardian
            ),
            Guardian | ElderGuardian => matches!(other, Squid | GlowSquid | Axolotl),
            Frog => matches!(other, Slime | MagmaCube) && small,
            Enderman => other == Endermite,
            PolarBear => other == Fox,
            _ => false,
        }
    }
    /// Items dropped on death: the first count is `AnimalDrop::meat`, the
    /// second `leather`. Only worlds saved by older versions still need it.
    pub fn loot(self) -> (&'static str, Option<&'static str>) {
        match self {
            Self::Pig => ("minecraft:porkchop", None),
            Self::Cow => ("minecraft:beef", Some("minecraft:leather")),
            Self::Sheep => ("minecraft:mutton", Some("minecraft:white_wool")),
            Self::Chicken => ("minecraft:chicken", Some("minecraft:feather")),
            Self::Zombie | Self::Husk => ("minecraft:rotten_flesh", None),
            Self::Spider => ("minecraft:string", None),
            Self::CaveSpider => ("minecraft:string", Some("minecraft:spider_eye")),
            Self::WitherSkeleton => ("minecraft:bone", Some("minecraft:coal")),
            Self::Rabbit => ("minecraft:rabbit", Some("minecraft:rabbit_hide")),
            Self::Creeper => ("minecraft:gunpowder", None),
            Self::Skeleton | Self::Stray | Self::Bogged | Self::Parched => {
                ("minecraft:bone", Some("minecraft:arrow"))
            }
            Self::ZombifiedPiglin => ("minecraft:rotten_flesh", Some("minecraft:gold_nugget")),
            Self::Enderman => ("minecraft:ender_pearl", None),
            _ => ("minecraft:air", None),
        }
    }
    /// Experience for a player who kills a grown one.
    pub(crate) fn bounty(self, size: u8, luck: u64) -> u64 {
        match self {
            Self::SulfurCube => 1 + luck % 2,
            Self::Slime | Self::MagmaCube => u64::from(size),
            Self::EnderDragon => 12_000,
            Self::Wither => 50,
            Self::Ravager | Self::PiglinBrute => 20,
            Self::Blaze | Self::Guardian | Self::ElderGuardian | Self::Evoker | Self::Breeze => 10,
            Self::Vex | Self::Endermite => 3,
            Self::Bat
            | Self::Villager
            | Self::WanderingTrader
            | Self::IronGolem
            | Self::SnowGolem
            | Self::Allay
            | Self::CopperGolem
            | Self::Creaking => 0,
            kind if kind.hostile() => 5,
            _ => 1 + luck % 3,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_kind_has_facts_under_its_own_name() {
        for kind in MobKind::ALL {
            let name = kind.identifier();
            assert_eq!(MobKind::from_name(name), Some(kind));
            let saved = serde_json::to_value(kind).unwrap();
            assert_eq!(saved.as_str(), name.strip_prefix("minecraft:"));
            assert!(kind.dimensions().iter().all(|side| *side > 0.0));
            assert!(kind.maximum_health() > 0.0 && kind.walk_speed() > 0.0);
        }
    }

    #[test]
    fn older_kinds_keep_their_numbers() {
        assert_eq!(MobKind::Zombie.walk_speed(), 0.23);
        assert_eq!(MobKind::Creeper.walk_speed(), 0.25);
        assert_eq!(MobKind::Zombie.eye_height(), 1.74);
        assert_eq!(MobKind::Enderman.follow_range(), 64.0);
        assert!(MobKind::Enderman.hostile() && MobKind::Enderman.neutral());
        assert!(!MobKind::SulfurCube.hostile() && !MobKind::Rabbit.hostile());
        assert!(MobKind::Wolf.neutral() && !MobKind::Wolf.hostile());
    }

    #[test]
    fn those_who_fight_can_hurt() {
        for kind in MobKind::ALL {
            let fights = kind.temper() == Temper::Hostile
                && kind != MobKind::Creeper
                && kind.shot().is_none()
                && !kind.uses_bow();
            if fights && kind != MobKind::Giant {
                assert!(kind.attack_damage() > 0.0, "{kind:?}");
            }
        }
    }
}
