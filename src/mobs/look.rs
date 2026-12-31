//! What the client draws of a mob: its synchronized fields and its gear.
use super::*;
use crate::entity_fields::{self as fields, Field};
use zerqon_protocol::codec::put_varint;

/// Numbers in `Extra::variant` of kinds whose look depends on the climate.
const CLIMATES: [&str; 3] = ["temperate", "warm", "cold"];
const CATS: [&str; 11] = [
    "tabby",
    "black",
    "red",
    "siamese",
    "british_shorthair",
    "calico",
    "persian",
    "ragdoll",
    "white",
    "jellie",
    "all_black",
];
const WOLVES: [&str; 9] = [
    "pale", "woods", "ashen", "black", "chestnut", "rusty", "snowy", "spotted", "striped",
];

/// The numbers of the equipment slots in packets.
const MAIN_HAND: u8 = 0;
const SADDLE: u8 = 7;

struct Meta(Vec<u8>);

impl Meta {
    fn new(id: i32) -> Self {
        let mut packet = vec![101];
        put_varint(id, &mut packet);
        Self(packet)
    }
    fn field(&mut self, (index, serializer): Field) -> &mut Vec<u8> {
        self.0.extend_from_slice(&[index, serializer]);
        &mut self.0
    }
    fn byte(&mut self, field: Field, value: u8) {
        self.field(field).push(value);
    }
    fn flag(&mut self, field: Field, value: bool) {
        self.byte(field, u8::from(value));
    }
    fn number(&mut self, field: Field, value: i32) {
        put_varint(value, self.field(field));
    }
    fn long(&mut self, field: Field, value: i64) {
        let out = self.field(field);
        let mut rest = value as u64;
        while rest > 0x7f {
            out.push(rest as u8 | 0x80);
            rest >>= 7;
        }
        out.push(rest as u8);
    }
    fn end(mut self) -> Vec<u8> {
        self.0.push(255);
        self.0
    }
}

fn number(id: i32, field: Field, value: i32) -> Vec<u8> {
    let mut meta = Meta::new(id);
    meta.number(field, value);
    meta.end()
}

/// Whom a guardian looks at.
pub(super) fn beam(id: i32, target: i32) -> Vec<u8> {
    number(id, fields::GUARDIAN_ATTACK_TARGET, target)
}

/// A villager that shakes its head for as many ticks.
pub(super) fn sulk(id: i32, ticks: i32) -> Vec<u8> {
    number(id, fields::ABSTRACT_VILLAGER_UNHAPPY_COUNTER, ticks)
}

/// The clothes of a villager show its home, its work and its level.
pub(super) fn outfit(mob: &Mob) -> Option<Vec<u8>> {
    let trade = mob.extra.trade.as_ref()?;
    let field = match mob.kind {
        MobKind::Villager => fields::VILLAGER_VILLAGER_DATA,
        MobKind::ZombieVillager => fields::ZOMBIE_VILLAGER_VILLAGER_DATA,
        _ => return None,
    };
    let mut meta = Meta::new(mob.id);
    let out = meta.field(field);
    for value in [trade.home, trade.craft, trade.level.max(1)] {
        put_varint(i32::from(value), out);
    }
    Some(meta.end())
}

/// Eyes that glow red as long as it is angry.
pub(super) fn angry(mob: &Mob, active: bool) -> Option<Vec<u8>> {
    let field = match mob.kind {
        MobKind::Wolf => fields::WOLF_ANGER_END_TIME,
        MobKind::Bee => fields::BEE_ANGER_END_TIME,
        _ => return None,
    };
    let mut meta = Meta::new(mob.id);
    meta.long(field, if active { 1 << 48 } else { -1 });
    Some(meta.end())
}

pub(super) fn small(mob: &Mob, baby: bool) -> Option<Vec<u8>> {
    let index = mob.kind.baby_field()?;
    let mut meta = Meta::new(mob.id);
    meta.flag((index, 8), baby);
    Some(meta.end())
}

fn name(mob: &Mob, meta: &mut Meta) -> Result<()> {
    let Some(name) = &mob.extra.name else {
        return Ok(());
    };
    let text = serde_json::from_str(name).unwrap_or_else(|_| name.as_str().into());
    let out = meta.field(fields::ENTITY_CUSTOM_NAME);
    out.push(1);
    crate::rich_text::encode(&text, out)
}

/// Every field that one mob has and another of its kind may not have.
pub(super) fn details(mob: &Mob, data: &GameData) -> Result<Option<Vec<u8>>> {
    let extra = &mob.extra;
    let mut meta = Meta::new(mob.id);
    let empty = meta.0.len();
    name(mob, &mut meta)?;
    if extra.silent {
        meta.flag(fields::ENTITY_SILENT, true);
    }
    let known = |registry: &str, names: &[&str]| {
        let name = names.get(usize::try_from(extra.variant).ok()?)?;
        data.look(registry, name)
    };
    if matches!(
        mob.kind,
        MobKind::Wolf | MobKind::Cat | MobKind::Parrot | MobKind::Nautilus
    ) {
        let flags = u8::from(extra.sitting) | u8::from(extra.tame) << 2;
        meta.byte(fields::TAMABLE_ANIMAL_FLAGS, flags);
        let out = meta.field(fields::TAMABLE_ANIMAL_OWNERUUID);
        out.push(u8::from(extra.owner.is_some()));
        if let Some(owner) = extra.owner {
            out.extend_from_slice(owner.as_bytes());
        }
    }
    if mob.kind.horselike() {
        meta.byte(
            fields::ABSTRACT_HORSE_FLAGS,
            u8::from(extra.tame) << 1 | u8::from(mob.love_ticks > 0) << 3,
        );
    }
    // The default collar is red.
    let collar = if extra.mark == 0 { 14 } else { extra.mark - 1 };
    match mob.kind {
        MobKind::Sheep => meta.byte(fields::SHEEP_WOOL, mob.coat | u8::from(mob.sheared) << 4),
        MobKind::Rabbit => meta.number(fields::RABBIT_TYPE, i32::from(mob.coat)),
        MobKind::Wolf => {
            meta.number(fields::WOLF_COLLAR_COLOR, collar);
            if let Some(id) = known("minecraft:wolf_variant", &WOLVES) {
                meta.number(fields::WOLF_VARIANT, id);
            }
        }
        MobKind::Cat => {
            meta.number(fields::CAT_COLLAR_COLOR, collar);
            if let Some(id) = known("minecraft:cat_variant", &CATS) {
                meta.number(fields::CAT_VARIANT, id);
            }
        }
        MobKind::Cow => {
            if let Some(id) = known("minecraft:cow_variant", &CLIMATES) {
                meta.number(fields::COW_VARIANT, id);
            }
        }
        MobKind::Pig => {
            if let Some(id) = known("minecraft:pig_variant", &CLIMATES) {
                meta.number(fields::PIG_VARIANT, id);
            }
        }
        MobKind::Chicken => {
            if let Some(id) = known("minecraft:chicken_variant", &CLIMATES) {
                meta.number(fields::CHICKEN_VARIANT, id);
            }
        }
        MobKind::Frog => {
            if let Some(id) = known("minecraft:frog_variant", &CLIMATES) {
                meta.number(fields::FROG_VARIANT, id);
            }
        }
        MobKind::ZombieNautilus => {
            if let Some(id) = known("minecraft:zombie_nautilus_variant", &CLIMATES) {
                meta.number(fields::ZOMBIE_NAUTILUS_VARIANT, id);
            }
        }
        MobKind::Mooshroom => meta.number(fields::MUSHROOM_COW_TYPE, extra.variant),
        MobKind::Parrot => meta.number(fields::PARROT_VARIANT, extra.variant),
        MobKind::Fox => meta.number(fields::FOX_TYPE, extra.variant),
        MobKind::Axolotl => meta.number(fields::AXOLOTL_VARIANT, extra.variant),
        MobKind::TropicalFish => meta.number(fields::TROPICAL_FISH_TYPE_VARIANT, extra.variant),
        MobKind::Salmon => meta.number(fields::SALMON_TYPE, extra.variant),
        MobKind::Horse => {
            meta.number(fields::HORSE_TYPE_VARIANT, extra.variant | extra.mark << 8);
        }
        MobKind::Llama | MobKind::TraderLlama => {
            meta.flag(fields::ABSTRACT_CHESTED_HORSE_CHEST, extra.chested);
            meta.number(fields::LLAMA_STRENGTH, extra.mark);
            meta.number(fields::LLAMA_VARIANT, extra.variant);
        }
        MobKind::Donkey | MobKind::Mule => {
            meta.flag(fields::ABSTRACT_CHESTED_HORSE_CHEST, extra.chested);
        }
        MobKind::Panda => {
            meta.byte(fields::PANDA_MAIN_GENE, extra.variant as u8);
            meta.byte(fields::PANDA_HIDDEN_GENE, extra.mark as u8);
        }
        MobKind::Goat => meta.flag(fields::GOAT_IS_SCREAMING_GOAT, extra.variant != 0),
        MobKind::Slime | MobKind::MagmaCube => {
            meta.number(fields::ABSTRACT_CUBE_MOB_SIZE, i32::from(extra.size.max(1)));
        }
        MobKind::Phantom => meta.number(fields::PHANTOM_SIZE, i32::from(extra.size)),
        MobKind::SnowGolem => {
            meta.byte(fields::SNOW_GOLEM_PUMPKIN, u8::from(!mob.sheared) << 4);
        }
        MobKind::EnderDragon => {
            meta.number(fields::ENDER_DRAGON_PHASE, i32::from(extra.phase));
        }
        MobKind::Bogged => meta.flag(fields::BOGGED_SHEARED, mob.sheared),
        MobKind::Villager | MobKind::ZombieVillager => {
            let field = if mob.kind == MobKind::Villager {
                fields::VILLAGER_VILLAGER_DATA
            } else {
                meta.flag(fields::ZOMBIE_VILLAGER_CONVERTING, extra.timer > 0);
                fields::ZOMBIE_VILLAGER_VILLAGER_DATA
            };
            if let Some(trade) = &extra.trade {
                let out = meta.field(field);
                for value in [trade.home, trade.craft, trade.level.max(1)] {
                    put_varint(i32::from(value), out);
                }
            }
        }
        _ => {}
    }
    Ok((meta.0.len() > empty).then(|| meta.end()))
}

/// One item in a slot of the body.
fn gear(id: i32, slot: u8, item: &str) -> Option<Vec<u8>> {
    let mut packet = entity_packets::main_hand(id, item)?;
    let mut head = Vec::new();
    put_varint(id, &mut head);
    // The packet number comes first, then the mob, then the slot.
    packet[1 + head.len()] = slot;
    Some(packet)
}

pub(super) fn equipment(mob: &Mob) -> Vec<Bytes> {
    let held = mob.extra.held.as_deref().or(mob.kind.held());
    let saddle = mob.extra.saddled.then_some("minecraft:saddle");
    [(MAIN_HAND, held), (SADDLE, saddle)]
        .into_iter()
        .filter_map(|(slot, item)| Some(gear(mob.id, slot, item?)?.into()))
        .collect()
}

/// How a kind looks where it was born, if that depends on the place.
pub(super) fn native(kind: MobKind, biome: &str, data: &GameData) -> Option<i32> {
    let name = biome.trim_start_matches("minecraft:");
    match kind {
        MobKind::Cow | MobKind::Pig | MobKind::Chicken | MobKind::Frog => {
            let group = if kind == MobKind::Frog {
                "frogs"
            } else {
                "farm_animals"
            };
            let lives = |climate: &str| {
                let tag = format!("minecraft:spawns_{climate}_variant_{group}");
                data.biome_tag(&tag)
                    .is_some_and(|biomes| biomes.contains(biome))
            };
            Some(if lives("warm") {
                1
            } else if lives("cold") {
                2
            } else {
                0
            })
        }
        MobKind::Wolf => Some(match name {
            "forest" => 1,
            "snowy_taiga" => 2,
            "old_growth_pine_taiga" => 3,
            "old_growth_spruce_taiga" => 4,
            name if name.contains("jungle") => 5,
            "grove" => 6,
            name if name.contains("savanna") => 7,
            name if name.contains("badlands") => 8,
            _ => 0,
        }),
        MobKind::Fox => Some(i32::from(
            data.biome_tag("minecraft:spawns_snow_foxes")
                .is_some_and(|biomes| biomes.contains(biome)),
        )),
        _ => None,
    }
}

/// The clothes that villagers wear in a biome.
pub(super) fn home(biome: &str) -> u8 {
    let name = biome.trim_start_matches("minecraft:");
    match name {
        name if name.contains("desert") || name.contains("badlands") => 0,
        name if name.contains("jungle") => 1,
        name if name.contains("savanna") => 3,
        name if name.contains("snowy")
            || name.contains("frozen")
            || matches!(name, "ice_spikes" | "grove" | "jagged_peaks") =>
        {
            4
        }
        name if name.contains("swamp") => 5,
        name if name.contains("taiga") || name.contains("windswept") => 6,
        _ => 2,
    }
}

impl LiveMobs {
    /// Lets an inhabitant of a new structure move in.
    pub(super) fn house(
        &mut self,
        id: i32,
        newborn: crate::structures::Newborn,
        view: &ChunkView,
        habitat: zerqon_entities::SpawnHabitat,
    ) -> Result<Option<EntityChange>> {
        let (kind, at) = (newborn.kind, newborn.at);
        let spawned = self
            .engine
            .spawn_in(id, Uuid::new_v4(), kind, at, view, habitat);
        Ok(match spawned {
            Ok(change) => Some(change),
            // Some stand a little inside of a block.
            Err(
                zerqon_entities::EntityError::Collision | zerqon_entities::EntityError::Physics(_),
            ) => {
                let above = [at[0], at[1] + 1.0, at[2]];
                self.engine
                    .spawn_in(id, Uuid::new_v4(), kind, above, view, habitat)
                    .ok()
            }
            Err(zerqon_entities::EntityError::Capacity) => None,
            Err(error) => return Err(error.into()),
        })
    }

    /// Gives it the age and the profession that its structure wants.
    pub(super) fn engage(
        &mut self,
        change: &mut EntityChange,
        newborn: crate::structures::Newborn,
    ) {
        let EntityChange::Spawned(mob) = change else {
            return;
        };
        if let Some(extra) = self.engine.extra_mut(mob.id) {
            extra.persistent = true;
            if let (Some(trade), Some(craft)) = (extra.trade.as_mut(), newborn.craft) {
                trade.craft = craft;
            }
        }
        if let Some(live) = self.engine.orient(mob.id, newborn.yaw, newborn.baby) {
            *mob = live;
        }
    }

    /// Fits a mob that has just appeared to the land around it.
    pub(super) fn settle_in(&mut self, change: &mut EntityChange, world: &World, data: &GameData) {
        let EntityChange::Spawned(mob) = change else {
            return;
        };
        let at = mob.position.map(|axis| axis.floor() as i32);
        let Some(biome) = data.biome_name(world.biome_in(at)) else {
            return;
        };
        // Those that changed their shape keep their clothes.
        if mob.extra.persistent {
            return;
        }
        let look = native(mob.kind, biome, data);
        let lives = matches!(mob.kind, MobKind::Villager | MobKind::ZombieVillager);
        if look.is_none() && !lives {
            return;
        }
        if let Some(extra) = self.engine.extra_mut(mob.id) {
            if let Some(look) = look {
                extra.variant = look;
            }
            if let Some(trade) = extra.trade.as_mut().filter(|_| lives) {
                trade.home = home(biome);
            }
            mob.extra = extra.clone();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn villagers_dress_for_their_climate() {
        for (biome, look) in [
            ("minecraft:plains", 2),
            ("minecraft:desert", 0),
            ("minecraft:wooded_badlands", 0),
            ("minecraft:bamboo_jungle", 1),
            ("minecraft:savanna_plateau", 3),
            ("minecraft:snowy_taiga", 4),
            ("minecraft:mangrove_swamp", 5),
            ("minecraft:old_growth_pine_taiga", 6),
            ("minecraft:windswept_forest", 6),
        ] {
            assert_eq!(home(biome), look, "{biome}");
        }
    }
}
