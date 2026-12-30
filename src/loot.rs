//! Loot tables of the original game: what blocks, mobs and chests give.
use crate::Result;
use serde_json::Value;
use std::{
    collections::{BTreeMap, HashMap},
    io::Read,
    sync::OnceLock,
};
use zerqon_blocks::State;
use zerqon_entities::{Death, MobKind};
use zerqon_inventory::{
    ArmorTrim, ComponentValue, CookingBook, ItemCatalog, ItemStack, PotionContents, Slot,
    StewEffect, ValidatedPatch,
};

const ASSET: &[u8] = include_bytes!("../crates/zerqon-blocks/assets/loot-26.3.json.zlib");
/// Tables that call each other cannot go deeper than this.
const MAX_DEPTH: u8 = 8;

#[derive(serde::Deserialize)]
struct Tables {
    tables: HashMap<String, Value>,
    tags: HashMap<String, Vec<String>>,
}

fn tables() -> &'static Tables {
    static TABLES: OnceLock<Tables> = OnceLock::new();
    TABLES.get_or_init(|| {
        let mut text = Vec::new();
        flate2::read::ZlibDecoder::new(ASSET)
            .read_to_end(&mut text)
            .expect("embedded loot tables");
        serde_json::from_slice(&text).expect("embedded loot tables")
    })
}

/// A repeatable source of chance.
pub(crate) struct Dice(u64);

impl Dice {
    pub(crate) fn new(seed: u64) -> Self {
        Self(seed)
    }
    pub(crate) fn random() -> Self {
        Self(uuid::Uuid::new_v4().as_u128() as u64)
    }
    pub(crate) fn next(&mut self) -> u64 {
        self.0 = self.0.wrapping_add(0x9e37_79b9_7f4a_7c15);
        let mut x = self.0;
        x = (x ^ (x >> 30)).wrapping_mul(0xbf58_476d_1ce4_e5b9);
        x = (x ^ (x >> 27)).wrapping_mul(0x94d0_49bb_1331_11eb);
        x ^ (x >> 31)
    }
    pub(crate) fn unit(&mut self) -> f64 {
        (self.next() >> 11) as f64 / (1u64 << 53) as f64
    }
    /// A whole number below the limit.
    pub(crate) fn below(&mut self, limit: u32) -> u32 {
        (self.next() % u64::from(limit.max(1))) as u32
    }
    fn chance(&mut self, chance: f64) -> bool {
        self.unit() < chance
    }
}

/// What happened, as far as loot tables ask.
pub(crate) struct Cause<'a> {
    pub items: &'a ItemCatalog,
    pub block: Option<State<'a>>,
    /// The block at an offset from the broken one.
    pub beside: &'a dyn Fn([i32; 3]) -> Option<State<'a>>,
    pub tool: &'a Slot,
    /// The power of an explosion that loses a part of the drops.
    pub explosion: Option<f32>,
    /// A player or a mob did it, not the world.
    pub by_entity: bool,
    pub scene: Scene<'a>,
}

/// What only the tables of mobs, chests and fishing ask.
#[derive(Clone, Copy, Default)]
pub(crate) struct Scene<'a> {
    pub victim: Option<(MobKind, Death)>,
    /// Recipes for the meat of burning animals.
    pub smelt: Option<&'a CookingBook>,
    pub biome: Option<&'a str>,
    /// A fishing hook with nothing but water around it.
    pub open_water: bool,
    pub luck: f64,
}

struct Roll<'a, 'b> {
    cause: &'a Cause<'b>,
    dice: &'a mut Dice,
    drops: Vec<ItemStack>,
}

/// An item on its way through the modifiers.
struct Draft {
    stack: ItemStack,
    count: i64,
    state: BTreeMap<String, String>,
    /// What traders ask more for a good enchantment.
    cost: u32,
}

/// The items that a broken block leaves without looking at its hardness.
pub(crate) fn block_drops(
    blocks: &zerqon_blocks::Catalog,
    cause: &Cause<'_>,
    dice: &mut Dice,
) -> Result<Vec<ItemStack>> {
    let Some(block) = cause.block else {
        return Ok(Vec::new());
    };
    let own = format!("blocks/{}", block.key().trim_start_matches("minecraft:"));
    let name = if tables().tables.contains_key(&own) {
        own
    } else {
        // Blocks on walls share the table of the standing kind.
        let item = &blocks.item(block.item())?.key;
        format!("blocks/{}", item.trim_start_matches("minecraft:"))
    };
    roll(&name, cause, dice)
}

/// Every item that one roll of a table gives; unknown tables give nothing.
pub(crate) fn roll(name: &str, cause: &Cause<'_>, dice: &mut Dice) -> Result<Vec<ItemStack>> {
    let mut roll = Roll {
        cause,
        dice,
        drops: Vec::new(),
    };
    roll.table(name, &[], 0)?;
    Ok(roll.drops)
}

/// An item for sale, changed as its trade says, and what it costs more for it.
/// Nothing comes back if the trader cannot make it.
pub(crate) fn adjusted(
    items: &ItemCatalog,
    stack: &ItemStack,
    changes: &[&Value],
    dice: &mut Dice,
) -> Result<Option<(ItemStack, u32)>> {
    let nothing = |_| None;
    let cause = Cause {
        items,
        block: None,
        beside: &nothing,
        tool: &None,
        explosion: None,
        by_entity: false,
        scene: Scene::default(),
    };
    let mut roll = Roll {
        cause: &cause,
        dice,
        drops: Vec::new(),
    };
    let mut draft = Draft {
        stack: stack.clone(),
        count: i64::from(stack.count()),
        state: BTreeMap::new(),
        cost: 0,
    };
    for change in changes {
        roll.modify(change, &mut draft)?;
    }
    if draft.count <= 0 {
        return Ok(None);
    }
    let stack = draft.stack.with_count(draft.count.min(64) as u8)?;
    Ok(Some((stack, draft.cost)))
}

/// Tables of the game, such as `chests/simple_dungeon`.
pub(crate) fn names_of_tables() -> impl Iterator<Item = &'static str> {
    tables().tables.keys().map(String::as_str)
}

/// What a mob leaves when it dies.
pub(crate) fn mob_drops(
    kind: MobKind,
    death: Death,
    items: &ItemCatalog,
    smelt: &CookingBook,
    dice: &mut Dice,
) -> Result<Vec<ItemStack>> {
    let name = kind.identifier().trim_start_matches("minecraft:");
    let cause = Cause {
        items,
        block: None,
        beside: &|_| None,
        tool: &None,
        explosion: None,
        by_entity: true,
        scene: Scene {
            victim: Some((kind, death)),
            smelt: Some(smelt),
            ..Scene::default()
        },
    };
    roll(&format!("entities/{name}"), &cause, dice)
}

fn list(value: Option<&Value>) -> &[Value] {
    match value {
        Some(Value::Array(values)) => values,
        Some(value) => std::slice::from_ref(value),
        None => &[],
    }
}

fn kind(value: &Value) -> &str {
    value
        .as_str()
        .or_else(|| value["type"].as_str())
        .unwrap_or("")
        .trim_start_matches("minecraft:")
}

fn names(value: &Value, key: &str) -> bool {
    match value {
        Value::Array(values) => values.iter().any(|value| names(value, key)),
        Value::String(name) if name.starts_with('#') => tables()
            .tags
            .get(name)
            .is_some_and(|members| members.iter().any(|member| member == key)),
        Value::String(name) => name == key,
        _ => false,
    }
}

/// The names in a list, or in the tag that stands for it.
fn members(value: &Value) -> Vec<String> {
    match value {
        Value::String(name) if name.starts_with('#') => {
            tables().tags.get(name).cloned().unwrap_or_default()
        }
        _ => list(Some(value))
            .iter()
            .filter_map(Value::as_str)
            .map(str::to_owned)
            .collect(),
    }
}

fn within(range: &Value, value: f64) -> bool {
    match range {
        Value::Number(exact) => exact.as_f64() == Some(value),
        _ => {
            range["min"].as_f64().is_none_or(|min| value >= min)
                && range["max"].as_f64().is_none_or(|max| value <= max)
        }
    }
}

impl Roll<'_, '_> {
    fn table(&mut self, name: &str, outer: &[&Value], depth: u8) -> Result<()> {
        if depth > MAX_DEPTH {
            return Err("Loot tables refer to each other too deeply".into());
        }
        let Some(table) = tables().tables.get(name) else {
            return Ok(());
        };
        let mut modifiers: Vec<&Value> = list(table.get("modifier")).iter().collect();
        modifiers.extend(outer);
        for pool in list(table.get("pools")) {
            if !self.allows(pool)? {
                continue;
            }
            let mut inner: Vec<&Value> = list(pool.get("modifier")).iter().collect();
            inner.extend(&modifiers);
            let bonus = self.number(&pool["bonus_rolls"]) * self.cause.scene.luck;
            let rolls = self.number(&pool["rolls"]).round() as i64 + bonus.floor() as i64;
            for _ in 0..rolls {
                let mut choices = Vec::new();
                for entry in list(pool.get("entries")) {
                    self.expand(entry, &mut choices)?;
                }
                let luck = self.cause.scene.luck;
                let total: i64 = choices.iter().map(|entry| weight(entry, luck)).sum();
                if total <= 0 {
                    continue;
                }
                let mut left = i64::from(self.dice.below(total as u32));
                for entry in choices {
                    left -= weight(entry, luck);
                    if left < 0 {
                        self.entry(entry, &inner, depth)?;
                        break;
                    }
                }
            }
        }
        Ok(())
    }

    /// Entries that take part in the choice.
    fn expand<'v>(&mut self, entry: &'v Value, out: &mut Vec<&'v Value>) -> Result<bool> {
        if !self.allows(entry)? {
            return Ok(false);
        }
        match kind(entry) {
            "alternatives" => {
                for child in list(entry.get("children")) {
                    if self.expand(child, out)? {
                        return Ok(true);
                    }
                }
                Ok(false)
            }
            "group" | "sequence" => {
                for child in list(entry.get("children")) {
                    if !self.expand(child, out)? && kind(entry) == "sequence" {
                        return Ok(false);
                    }
                }
                Ok(true)
            }
            _ => {
                out.push(entry);
                Ok(true)
            }
        }
    }

    fn entry(&mut self, entry: &Value, outer: &[&Value], depth: u8) -> Result<()> {
        let mut modifiers: Vec<&Value> = list(entry.get("modifier")).iter().collect();
        modifiers.extend(outer);
        match kind(entry) {
            "item" => {
                let name = entry["name"].as_str().ok_or("Loot without an item")?;
                self.item(name, &modifiers)
            }
            "tag" => {
                let members = entry["name"]
                    .as_str()
                    .and_then(|name| tables().tags.get(name));
                let Some(members) = members.filter(|members| !members.is_empty()) else {
                    return Ok(());
                };
                let index = self.dice.below(members.len() as u32) as usize;
                self.item(&members[index], &modifiers)
            }
            "loot_table" => {
                let name = entry["value"].as_str().unwrap_or("");
                self.table(name.trim_start_matches("minecraft:"), &modifiers, depth + 1)
            }
            _ => Ok(()),
        }
    }

    fn item(&mut self, name: &str, modifiers: &[&Value]) -> Result<()> {
        let items = self.cause.items;
        let id = items
            .item_id(name)
            .ok_or_else(|| format!("Loot names an unknown item {name}"))?;
        let mut draft = Draft {
            stack: ItemStack::new(id, 1, ValidatedPatch::default())?,
            count: 1,
            state: BTreeMap::new(),
            cost: 0,
        };
        for modifier in modifiers {
            if self.allows(modifier)? {
                self.modify(modifier, &mut draft)?;
            }
        }
        if draft.count <= 0 {
            return Ok(());
        }
        if !draft.state.is_empty() {
            let state = ComponentValue::BlockState(draft.state);
            draft.stack = items.with_component(&draft.stack, state)?;
        }
        let most = i64::from(items.effective_max_stack(&draft.stack)?.max(1));
        while draft.count > 0 {
            let count = draft.count.min(most);
            draft.count -= count;
            self.drops.push(draft.stack.with_count(count as u8)?);
        }
        Ok(())
    }

    fn modify(&mut self, modifier: &Value, draft: &mut Draft) -> Result<()> {
        let items = self.cause.items;
        match kind(modifier) {
            "set_count" => {
                let count = self.number(&modifier["count"]).round() as i64;
                let add = modifier["add"].as_bool() == Some(true);
                draft.count = if add { draft.count + count } else { count };
            }
            "explosion_decay" => {
                if let Some(power) = self.cause.explosion {
                    let chance = 1.0 / f64::from(power);
                    draft.count = (0..draft.count)
                        .filter(|_| self.dice.chance(chance))
                        .count() as i64;
                }
            }
            "limit_count" => {
                let limit = &modifier["limit"];
                if let Some(min) = limit["min"].as_i64() {
                    draft.count = draft.count.max(min);
                }
                if let Some(max) = limit["max"].as_i64().or_else(|| limit.as_i64()) {
                    draft.count = draft.count.min(max);
                }
            }
            "apply_bonus" => {
                let level = self.enchantment(&modifier["enchantment"])?;
                let parameters = &modifier["parameters"];
                match modifier["formula"].as_str().unwrap_or("") {
                    "minecraft:ore_drops" if level > 0 => {
                        let bonus = i64::from(self.dice.below(level + 2)) - 1;
                        draft.count *= bonus.max(0) + 1;
                    }
                    "minecraft:uniform_bonus_count" => {
                        let most = parameters["bonusMultiplier"].as_u64().unwrap_or(0) as u32;
                        draft.count += i64::from(self.dice.below(most * level + 1));
                    }
                    "minecraft:binomial_with_bonus_count" => {
                        let extra = parameters["extra"].as_u64().unwrap_or(0) as u32;
                        let chance = parameters["probability"].as_f64().unwrap_or(0.0);
                        for _ in 0..level + extra {
                            draft.count += i64::from(self.dice.chance(chance));
                        }
                    }
                    _ => {}
                }
            }
            "enchanted_count_increase" => {
                let level = self.enchantment(&modifier["enchantment"])?;
                if level > 0 {
                    let more = f64::from(level) * self.number(&modifier["count"]);
                    draft.count += more.round() as i64;
                    if let Some(limit) = modifier["limit"].as_i64().filter(|limit| *limit > 0) {
                        draft.count = draft.count.min(limit);
                    }
                }
            }
            "copy_state" => {
                if let Some(block) = self.cause.block {
                    for name in list(modifier.get("properties"))
                        .iter()
                        .filter_map(Value::as_str)
                    {
                        if let Some(value) = block.property(name) {
                            draft.state.insert(name.to_owned(), value.to_owned());
                        }
                    }
                }
            }
            "furnace_smelt" => {
                let cooked = self.cause.scene.smelt;
                if let Some((cooked, _)) = cooked.and_then(|book| book.campfire(&draft.stack)) {
                    draft.stack = cooked.with_count(1)?;
                }
            }
            "set_damage" => {
                let left = self.number(&modifier["damage"]).clamp(0.0, 1.0);
                if let Some(most) = items.item(draft.stack.item())?.max_damage {
                    let damage = ((1.0 - left) * f64::from(most)).floor() as u32;
                    let damage = ComponentValue::Damage(damage.min(most.saturating_sub(1)));
                    draft.stack = items.with_component(&draft.stack, damage)?;
                }
            }
            "enchant_randomly" => {
                let seed = self.dice.next() as i32;
                let options = members(&modifier["options"]);
                draft.stack = items.enchant_randomly(&draft.stack, &options, seed)?;
                if let Some((_, level)) = items.enchantments_on(&draft.stack).first() {
                    let level = u32::from(*level);
                    draft.cost = 2 + self.dice.below(5 + level * 10) + 3 * level;
                }
            }
            "enchant_with_levels" => {
                let levels = self.number(&modifier["levels"]).round().max(0.0) as u32;
                let seed = self.dice.next() as i32;
                let options = members(&modifier["options"]);
                draft.stack = items.enchant_with_levels(&draft.stack, levels, &options, seed)?;
                draft.cost = levels;
            }
            "set_enchantments" => {
                let mut added = Vec::new();
                for (name, level) in modifier["enchantments"].as_object().into_iter().flatten() {
                    added.push((name.clone(), self.number(level).round() as u8));
                }
                draft.stack = items.with_enchantments(&draft.stack, added)?;
            }
            "set_random_dyes" => {
                let count = self.number(&modifier["number_of_dyes"]).round().max(0.0);
                let dyes: Vec<_> = (0..count as u32)
                    .map(|_| self.dice.below(16) as u8)
                    .collect();
                draft.stack = items.dyed(&draft.stack, &dyes)?;
            }
            // There are no structures to lead to yet.
            "exploration_map" if modifier["search_radius"].is_number() => {
                draft.cost = 0;
                if modifier.get("zoom").is_none() && draft.stack.count() == 1 {
                    let key = &items.item(draft.stack.item())?.key;
                    if key.ends_with("_map") && key != "minecraft:map" {
                        draft.count = 0;
                    }
                }
            }
            "set_potion" | "set_random_potion" => {
                let options = members(&modifier["options"]);
                let wanted = match options.len() {
                    0 => modifier["id"].as_str().unwrap_or(""),
                    many => &options[self.dice.below(many as u32) as usize],
                };
                let potion = crate::player_data::POTION_NAMES
                    .iter()
                    .position(|name| wanted == *name)
                    .ok_or("Loot names an unknown potion")?;
                let contents = PotionContents {
                    potion: Some(potion as u8),
                    color: None,
                    effects: Vec::new(),
                    custom_name: None,
                };
                let contents = ComponentValue::PotionContents(contents);
                draft.stack = items.with_component(&draft.stack, contents)?;
            }
            "set_stew_effect" => {
                let effects = list(modifier.get("effects"));
                if !effects.is_empty() {
                    let effect = &effects[self.dice.below(effects.len() as u32) as usize];
                    let id = crate::player_data::EFFECTS
                        .iter()
                        .position(|name| effect["type"] == *name)
                        .ok_or("Loot names an unknown effect")?;
                    let seconds = self.number(&effect["duration"]).round() as i32;
                    // Saturation works at once and has no seconds.
                    let duration = if id == 22 { seconds } else { seconds * 20 };
                    let stew = vec![StewEffect {
                        id: id as u8,
                        duration,
                    }];
                    let stew = ComponentValue::SuspiciousStewEffects(stew);
                    draft.stack = items.with_component(&draft.stack, stew)?;
                }
            }
            "set_ominous_bottle_amplifier" => {
                let level = self.number(&modifier["amplifier"]).round().clamp(0.0, 4.0);
                let level = ComponentValue::OminousBottleAmplifier(level as u8);
                draft.stack = items.with_component(&draft.stack, level)?;
            }
            "set_components" => {
                let trim = &modifier["components"]["minecraft:trim"];
                if let (Some(material), Some(pattern)) =
                    (trim["material"].as_str(), trim["pattern"].as_str())
                {
                    let trim = ComponentValue::Trim(ArmorTrim {
                        material: material.into(),
                        pattern: pattern.into(),
                    });
                    draft.stack = items.with_component(&draft.stack, trim)?;
                }
            }
            "set_name" => {
                if let Some(name) = modifier["name"]["translate"].as_str() {
                    let name = ComponentValue::TranslatedItemName(name.into());
                    draft.stack = items.with_component(&draft.stack, name)?;
                }
            }
            // Maps lead to structures. Without one the map stays blank, and
            // the tables themselves throw blank maps away.
            "filtered" | "discard" => draft.count = 0,
            _ => {}
        }
        Ok(())
    }

    fn number(&mut self, value: &Value) -> f64 {
        if let Some(value) = value.as_f64() {
            return value;
        }
        match kind(value) {
            "uniform" => {
                let (min, max) = (self.number(&value["min"]), self.number(&value["max"]));
                // Whole limits give whole numbers, each with the same chance.
                if value["min"].is_i64() && value["max"].is_i64() {
                    min + f64::from(self.dice.below((max - min).max(0.0) as u32 + 1))
                } else {
                    min + self.dice.unit() * (max - min)
                }
            }
            "binomial" => {
                let chance = self.number(&value["p"]);
                let tries = self.number(&value["n"]).round() as i64;
                (0..tries).filter(|_| self.dice.chance(chance)).count() as f64
            }
            "add" => list(value.get("inputs"))
                .iter()
                .map(|part| self.number(part))
                .sum(),
            _ => 0.0,
        }
    }

    fn enchantment(&self, name: &Value) -> Result<u32> {
        if let Some((_, death)) = self.cause.scene.victim {
            let looting = name == "minecraft:looting";
            return Ok(if looting { death.looting.into() } else { 0 });
        }
        let (Some(tool), Some(name)) = (self.cause.tool, name.as_str()) else {
            return Ok(0);
        };
        level(self.cause.items, tool, name)
    }

    /// Whether the dead mob, its killer or the fishing hook is as asked.
    fn matches_entity(&self, condition: &Value) -> bool {
        let wanted = &condition["predicate"];
        let hook = &wanted["minecraft:type_specific/fishing_hook"];
        if !hook.is_null() {
            return hook["in_open_water"] == self.cause.scene.open_water;
        }
        let Some((kind, death)) = self.cause.scene.victim else {
            return self.cause.by_entity;
        };
        match condition["entity"].as_str() {
            Some("attacker") => {
                death.by_skeleton && wanted["minecraft:entity_type"] == "#minecraft:skeletons"
            }
            Some("direct_attacker") => death.smelts && !wanted["minecraft:equipment"].is_null(),
            Some("this") => wanted.as_object().is_some_and(|wanted| {
                wanted.iter().all(|(part, value)| match part.as_str() {
                    "minecraft:entity_type" => *value == kind.identifier(),
                    "minecraft:flags" => value.as_object().is_some_and(|flags| {
                        flags
                            .iter()
                            .all(|(flag, on)| *on == (flag == "is_on_fire" && death.burning))
                    }),
                    "minecraft:type_specific/cube_mob" => {
                        within(&value["size"], f64::from(death.size.max(1)))
                    }
                    "minecraft:type_specific/sheep" => value["sheared"] == death.sheared,
                    "minecraft:components" => value.as_object().is_some_and(|parts| {
                        parts.iter().all(|(part, value)| match part.as_str() {
                            "minecraft:sheep/color" => zerqon_entities::WOOL
                                .get(usize::from(death.coat))
                                .and_then(|wool| wool.strip_prefix("minecraft:"))
                                .and_then(|wool| wool.strip_suffix("_wool"))
                                .is_some_and(|color| *value == color),
                            // Other climates do not have their own animals yet.
                            _ => value == "minecraft:temperate",
                        })
                    }),
                    _ => false,
                })
            }),
            _ => false,
        }
    }

    fn allows(&mut self, part: &Value) -> Result<bool> {
        for condition in list(part.get("condition")) {
            if !self.holds(condition)? {
                return Ok(false);
            }
        }
        Ok(true)
    }

    fn holds(&mut self, condition: &Value) -> Result<bool> {
        Ok(match kind(condition) {
            "survives_explosion" => match self.cause.explosion {
                Some(power) => self.dice.chance(1.0 / f64::from(power)),
                None => true,
            },
            "match_block" => self.cause.block.is_some_and(|block| fits(block, condition)),
            "location_check" if !condition["predicate"]["biomes"].is_null() => self
                .cause
                .scene
                .biome
                .is_some_and(|biome| names(&condition["predicate"]["biomes"], biome)),
            "location_check" => {
                let offset = ["offsetX", "offsetY", "offsetZ"]
                    .map(|name| condition[name].as_i64().unwrap_or(0) as i32);
                let wanted = &condition["predicate"]["block"];
                !wanted.is_null()
                    && (self.cause.beside)(offset).is_some_and(|block| fits(block, wanted))
            }
            "tool/can_shear" => match self.cause.tool {
                Some(tool) => self.cause.items.item(tool.item())?.key == "minecraft:shears",
                None => false,
            },
            "tool/can_silk_touch" => self.enchantment(&Value::from("minecraft:silk_touch"))? > 0,
            "match_tool" => match self.cause.tool {
                Some(tool) => {
                    let wanted = &condition["predicate"]["items"];
                    wanted.is_null() || names(wanted, &self.cause.items.item(tool.item())?.key)
                }
                None => false,
            },
            "any_of" => {
                for term in list(condition.get("terms")) {
                    if self.holds(term)? {
                        return Ok(true);
                    }
                }
                false
            }
            "all_of" => {
                for term in list(condition.get("terms")) {
                    if !self.holds(term)? {
                        return Ok(false);
                    }
                }
                true
            }
            "inverted" => !self.holds(&condition["term"])?,
            "random_chance" => {
                let chance = self.number(&condition["chance"]);
                self.dice.chance(chance)
            }
            "table_bonus" => {
                let level = self.enchantment(&condition["enchantment"])? as usize;
                let chances = list(condition.get("chances"));
                let chance = chances
                    .get(level)
                    .or(chances.last())
                    .and_then(Value::as_f64);
                self.dice.chance(chance.unwrap_or(0.0))
            }
            "entity_properties" => self.matches_entity(condition),
            "killed_by_player" => {
                let victim = self.cause.scene.victim;
                victim.is_some_and(|(_, death)| death.by_player)
            }
            "random_chance_with_enchanted_bonus" => {
                let level = self.enchantment(&condition["enchantment"])?;
                let chance = if level == 0 {
                    self.number(&condition["unenchanted_chance"])
                } else {
                    let bonus = &condition["enchanted_chance"];
                    let base = bonus["base"].as_f64().or(bonus.as_f64()).unwrap_or(0.0);
                    let more = bonus["per_level_above_first"].as_f64().unwrap_or(0.0);
                    base + more * f64::from(level - 1)
                };
                self.dice.chance(chance)
            }
            _ => false,
        })
    }
}

fn weight(entry: &Value, luck: f64) -> i64 {
    let quality = entry["quality"].as_f64().unwrap_or(0.0) * luck;
    (entry["weight"].as_f64().unwrap_or(1.0) + quality)
        .floor()
        .max(0.0) as i64
}

fn fits(block: State<'_>, wanted: &Value) -> bool {
    let blocks = &wanted["blocks"];
    (blocks.is_null() || names(blocks, block.key()))
        && wanted["state"].as_object().is_none_or(|state| {
            state.iter().all(|(name, value)| {
                block.property(name).is_some_and(|now| match value {
                    Value::String(value) => now == value,
                    range => now.parse().is_ok_and(|now| within(range, now)),
                })
            })
        })
}

/// The level of an enchantment on an item.
pub(crate) fn level(items: &ItemCatalog, stack: &ItemStack, enchantment: &str) -> Result<u32> {
    Ok(items
        .effective_component(stack, "minecraft:enchantments")?
        .and_then(|levels| levels.get(enchantment)?.as_u64())
        .unwrap_or(0) as u32)
}

/// Experience that a block gives to the player who mined it.
pub(crate) fn block_experience(block: &str, silk: bool, dice: &mut Dice) -> u32 {
    if silk {
        return 0;
    }
    let (min, max) = match block.trim_start_matches("minecraft:") {
        "coal_ore" | "deepslate_coal_ore" => (0, 2),
        "diamond_ore" | "deepslate_diamond_ore" | "emerald_ore" | "deepslate_emerald_ore" => (3, 7),
        "lapis_ore" | "deepslate_lapis_ore" | "nether_quartz_ore" => (2, 5),
        "nether_gold_ore" => (0, 1),
        "redstone_ore" | "deepslate_redstone_ore" => (1, 5),
        "sculk" => (1, 1),
        "sculk_catalyst" | "sculk_sensor" | "calibrated_sculk_sensor" | "sculk_shrieker" => (5, 5),
        "spawner" => return 15 + dice.below(15) + dice.below(15),
        _ => return 0,
    };
    min + dice.below(max - min + 1)
}

#[cfg(test)]
mod tests {
    use super::*;
    use zerqon_blocks::{Catalog, StateId};

    fn drops(
        key: &str,
        properties: &[(&str, &str)],
        tool: Option<(&str, &[(&str, u8)])>,
        seed: u64,
    ) -> BTreeMap<String, u32> {
        // Hundreds of rolls share one catalog.
        static CATALOGS: OnceLock<(Catalog, ItemCatalog)> = OnceLock::new();
        let (blocks, items) = CATALOGS.get_or_init(|| {
            let blocks = Catalog::embedded().unwrap();
            (blocks, crate::test_support::items())
        });
        let properties = properties
            .iter()
            .map(|(a, b)| ((*a).into(), (*b).into()))
            .collect();
        let id = blocks.resolve(key, &properties).unwrap();
        let tool = tool.map(|(key, levels)| {
            let mut patch = ValidatedPatch::default();
            if !levels.is_empty() {
                let levels = levels
                    .iter()
                    .map(|(name, level)| ((*name).into(), *level))
                    .collect();
                let id = items.component_id("minecraft:enchantments").unwrap();
                patch = ValidatedPatch::new(
                    BTreeMap::from([(id, ComponentValue::Enchantments(levels))]),
                    Default::default(),
                    items,
                )
                .unwrap();
            }
            ItemStack::new(items.item_id(key).unwrap(), 1, patch).unwrap()
        });
        let cause = Cause {
            items,
            block: Some(blocks.state(id).unwrap()),
            beside: &|_| None,
            tool: &tool,
            explosion: None,
            by_entity: true,
            scene: Default::default(),
        };
        let mut found = BTreeMap::new();
        for drop in block_drops(blocks, &cause, &mut Dice::new(seed)).unwrap() {
            *found
                .entry(items.item(drop.item()).unwrap().key.clone())
                .or_default() += u32::from(drop.count());
        }
        found
    }

    /// Rolls a table that is not about a block and counts what comes out.
    fn roll_many(name: &str, scene: &Scene, rounds: u64) -> BTreeMap<String, u32> {
        static ITEMS: OnceLock<ItemCatalog> = OnceLock::new();
        let items = ITEMS.get_or_init(crate::test_support::items);
        let cause = Cause {
            items,
            block: None,
            beside: &|_| None,
            tool: &None,
            explosion: None,
            by_entity: true,
            scene: *scene,
        };
        let mut found = BTreeMap::new();
        for seed in 0..rounds {
            for stack in roll(name, &cause, &mut Dice::new(seed)).unwrap() {
                assert!(stack.count() <= items.effective_max_stack(&stack).unwrap());
                *found
                    .entry(items.item(stack.item()).unwrap().key.clone())
                    .or_default() += u32::from(stack.count());
            }
        }
        found
    }

    #[test]
    #[ignore = "requires prepared official Minecraft 26.3 data"]
    fn every_chest_and_gameplay_table_can_be_rolled() {
        let scene = Scene {
            open_water: true,
            ..Scene::default()
        };
        let mut rolled = 0;
        for name in names_of_tables() {
            if name.starts_with("blocks/") {
                continue;
            }
            // Some tables only give something to a certain mob or tool.
            let found = roll_many(name, &scene, 20);
            rolled += 1;
            if name.starts_with("chests/") {
                assert!(!found.is_empty(), "{name}");
            }
        }
        assert!(rolled > 200, "{rolled}");
    }

    #[test]
    #[ignore = "requires prepared official Minecraft 26.3 data"]
    fn mobs_drop_by_the_way_they_died() {
        let victim = |kind, death| Scene {
            victim: Some((kind, death)),
            ..Scene::default()
        };
        let by_player = Death {
            by_player: true,
            ..Death::default()
        };
        let plain = roll_many("entities/zombie", &victim(MobKind::Zombie, by_player), 2000);
        assert!((1600..2400).contains(&plain["minecraft:rotten_flesh"]));
        // Iron, carrots and potatoes need a player: 2.5 % in all.
        assert!((5..40).contains(&plain["minecraft:iron_ingot"]));
        let alone = Death::default();
        let alone = roll_many("entities/zombie", &victim(MobKind::Zombie, alone), 2000);
        assert!(!alone.contains_key("minecraft:iron_ingot"));
        let looted = Death {
            looting: 3,
            ..by_player
        };
        let looted = roll_many("entities/zombie", &victim(MobKind::Zombie, looted), 2000);
        assert!(looted["minecraft:rotten_flesh"] > plain["minecraft:rotten_flesh"] * 2);
    }

    #[test]
    #[ignore = "requires prepared official Minecraft 26.3 data"]
    fn treasure_needs_open_water_and_luck_brings_more() {
        let share = |open_water, luck| {
            let scene = Scene {
                open_water,
                luck,
                ..Scene::default()
            };
            let found = roll_many("gameplay/fishing", &scene, 4000);
            let count = |names: &[&str]| -> u32 {
                let all = names.iter();
                all.filter_map(|name| found.get(&format!("minecraft:{name}")))
                    .sum()
            };
            let treasure = count(&["name_tag", "saddle", "enchanted_book", "nautilus_shell"]);
            let fish = count(&["cod", "salmon", "tropical_fish", "pufferfish"]);
            (fish, treasure)
        };
        let (fish, treasure) = share(false, 0.0);
        assert!((3300..3700).contains(&fish), "{fish}");
        assert_eq!(treasure, 0);
        let (fish, treasure) = share(true, 0.0);
        assert!((3200..3600).contains(&fish), "{fish}");
        assert!((80..200).contains(&treasure), "{treasure}");
        let (_, lucky) = share(true, 3.0);
        assert!(lucky > treasure * 3 / 2, "{lucky}");
    }

    fn one(key: &str, count: u32) -> BTreeMap<String, u32> {
        BTreeMap::from([(format!("minecraft:{key}"), count)])
    }

    #[test]
    #[ignore = "requires official 26.3 data"]
    fn blocks_leave_what_the_original_tables_name() {
        assert_eq!(
            drops("minecraft:stone", &[], None, 1),
            one("cobblestone", 1)
        );
        let silk: &[(&str, u8)] = &[("minecraft:silk_touch", 1)];
        assert_eq!(
            drops(
                "minecraft:stone",
                &[],
                Some(("minecraft:iron_pickaxe", silk)),
                1
            ),
            one("stone", 1)
        );
        assert_eq!(
            drops(
                "minecraft:oak_leaves",
                &[],
                Some(("minecraft:shears", &[])),
                1
            ),
            one("oak_leaves", 1)
        );
        assert_eq!(drops("minecraft:glass", &[], None, 1), BTreeMap::new());
        assert_eq!(drops("minecraft:bedrock", &[], None, 1), BTreeMap::new());
        assert_eq!(drops("minecraft:wall_torch", &[], None, 1), one("torch", 1));
        assert_eq!(
            drops("minecraft:oak_wall_sign", &[], None, 1),
            one("oak_sign", 1)
        );
        assert_eq!(
            drops("minecraft:oak_door", &[("half", "lower")], None, 1),
            one("oak_door", 1)
        );
        assert_eq!(
            drops("minecraft:oak_door", &[("half", "upper")], None, 1),
            BTreeMap::new()
        );
        assert_eq!(
            drops("minecraft:oak_slab", &[("type", "double")], None, 1),
            one("oak_slab", 2)
        );
        assert_eq!(
            drops("minecraft:candle", &[("candles", "3")], None, 1),
            one("candle", 3)
        );
        assert_eq!(
            drops("minecraft:potted_poppy", &[], None, 1),
            BTreeMap::from([
                ("minecraft:flower_pot".into(), 1),
                ("minecraft:poppy".into(), 1),
            ])
        );
        assert_eq!(
            drops(
                "minecraft:snow",
                &[("layers", "3")],
                Some(("minecraft:iron_shovel", &[])),
                1
            ),
            one("snowball", 3)
        );
    }

    #[test]
    #[ignore = "requires official 26.3 data"]
    fn fortune_multiplies_ores_within_the_original_limits() {
        let fortune: &[(&str, u8)] = &[("minecraft:fortune", 3)];
        let mut seen = std::collections::BTreeSet::new();
        for seed in 0..400 {
            let plain = drops(
                "minecraft:diamond_ore",
                &[],
                Some(("minecraft:iron_pickaxe", &[])),
                seed,
            );
            assert_eq!(plain, one("diamond", 1));
            let lucky = drops(
                "minecraft:diamond_ore",
                &[],
                Some(("minecraft:iron_pickaxe", fortune)),
                seed,
            );
            seen.insert(lucky["minecraft:diamond"]);
            let dust = drops(
                "minecraft:redstone_ore",
                &[],
                Some(("minecraft:iron_pickaxe", fortune)),
                seed,
            );
            assert!((4..=8).contains(&dust["minecraft:redstone"]));
            let wheat = drops("minecraft:wheat", &[("age", "7")], None, seed);
            assert_eq!(wheat["minecraft:wheat"], 1);
            assert!(
                wheat
                    .get("minecraft:wheat_seeds")
                    .is_none_or(|count| *count <= 4)
            );
        }
        assert_eq!(seen, (1..=4).collect());
    }

    #[test]
    #[ignore = "requires official 26.3 data"]
    fn every_block_state_rolls_without_errors() {
        let blocks = Catalog::embedded().unwrap();
        let items = crate::test_support::items();
        for id in 0..blocks.state_count() as u32 {
            let cause = Cause {
                items: &items,
                block: Some(blocks.state(StateId(id)).unwrap()),
                beside: &|_| None,
                tool: &None,
                explosion: Some(4.0),
                by_entity: false,
                scene: Default::default(),
            };
            block_drops(&blocks, &cause, &mut Dice::new(u64::from(id))).unwrap();
        }
    }
}
