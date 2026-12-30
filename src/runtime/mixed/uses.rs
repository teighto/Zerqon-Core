//! What a right click does to blocks besides opening menus and placing.
//!
//! `on_block` is the answer of the block itself, `with_item` that of a tool
//! which transforms it. Both only plan. The transaction in the parent module
//! commits blocks, items and food together.
use super::{BlockInteraction, holders::Tune};
use crate::{
    Result,
    deeds::Deed,
    drop_record::DropRecord,
    game_data::GameData,
    holder::Holder,
    loot::{Cause, Dice},
    runtime::noise::{BLOCK_SOUNDS, Noise},
};
use std::collections::BTreeMap;
use uuid::Uuid;
use zerqon_blocks::{Catalog, Direction, Position, State, StateId};
use zerqon_inventory::{
    ComponentValue, CookingBook, Hand, InventoryPolicy, ItemCatalog, ItemStack, PotionContents,
    Slot, ValidatedPatch,
};

/// The potion id of plain water.
const WATER: u8 = 0;

/// What becomes of the clicked stack.
#[derive(Default)]
pub(super) enum Hold {
    #[default]
    Keep,
    /// One item is used up.
    Spend,
    /// The tool wears by one.
    Wear,
    /// The whole stack becomes another one.
    Become(ItemStack),
    /// One item turns into another. Creative players get it in addition, a
    /// limited one only if they have none yet.
    Swap { result: ItemStack, limited: bool },
    /// These places of the hotbar get other stacks.
    Hotbar(Vec<(usize, Slot)>),
}

/// An item that appears in the world.
pub(super) struct Spill {
    stack: ItemStack,
    /// Position and velocity, or the usual ones of a broken block.
    from: Option<([f64; 3], [f64; 3])>,
    /// Whether it appears without the game rule for block drops.
    pub always: bool,
}

impl Spill {
    /// Pops out of the top of a block.
    pub(super) fn above(stack: ItemStack, block: [i32; 3], dice: &mut Dice) -> Self {
        let [x, y, z] = block.map(f64::from);
        let mut around = || (dice.unit() - 0.5) * 0.7;
        let place = [x + 0.5 + around(), y + 1.01, z + 0.5 + around()];
        let mut push = || dice.unit() * 0.2 - 0.1;
        let speed = [push(), 0.2, push()];
        Self {
            stack,
            from: Some((place, speed)),
            always: true,
        }
    }

    pub(super) fn record(self, key: zerqon_world::DropKey, block: [i32; 3]) -> DropRecord {
        let mut record = crate::item_drops::mined_record(key, self.stack, block);
        if let Some((position, velocity)) = self.from {
            record.position = position;
            record.velocity = velocity;
        }
        record
    }
}

/// The complete effect of one click. An empty one still ends the click.
#[derive(Default)]
pub(super) struct Use {
    pub changes: Vec<(Position, StateId)>,
    /// New contents of blocks that hold items.
    pub records: Vec<(Position, Holder)>,
    pub tune: Option<Tune>,
    pub hold: Hold,
    /// Goes to the inventory, or to the ground if that is full.
    pub gift: Option<ItemStack>,
    pub spill: Vec<Spill>,
    pub noises: Vec<Noise>,
    pub ate_cake: bool,
}

impl Use {
    /// Whether the record of the player changes.
    pub fn pays(&self) -> bool {
        !matches!(self.hold, Hold::Keep) || self.gift.is_some() || self.ate_cake
    }

    /// Whether anything besides blocks changes.
    pub fn acts(&self) -> bool {
        self.pays() || !self.records.is_empty() || !self.spill.is_empty() || !self.noises.is_empty()
    }
}

impl Use {
    /// Puts the items where they belong; what does not fit is returned.
    pub fn settle(
        &self,
        record: &mut crate::player_record::PlayerRecord,
        items: &ItemCatalog,
        hand: Hand,
        creative: bool,
    ) -> Result<Vec<ItemStack>> {
        let index = match hand {
            Hand::Main => 36 + usize::from(record.inventory.selected()),
            Hand::Off => 45,
        };
        let policy = InventoryPolicy {
            creative,
            can_interact: true,
            allow_drops: true,
        };
        let held = record.inventory.slots()[index].clone();
        let slot = index as i16;
        let less = |stack: &ItemStack| -> Result<Slot> {
            Ok(match stack.count() {
                1 => None,
                count => Some(stack.with_count(count - 1)?),
            })
        };
        let mut gifts: Vec<ItemStack> = self.gift.iter().cloned().collect();
        if let Hold::Hotbar(stacks) = &self.hold {
            for (place, stack) in stacks {
                let slot = 36 + *place as i16;
                record.inventory.set_slot(items, slot, stack.clone())?;
            }
        }
        if let Some(held) = &held {
            match &self.hold {
                Hold::Keep | Hold::Hotbar(_) => {}
                Hold::Become(stack) => {
                    record
                        .inventory
                        .set_slot(items, slot, Some(stack.clone()))?;
                }
                _ if creative => {
                    if let Hold::Swap { result, limited } = &self.hold {
                        let owned = record.inventory.slots()[5..]
                            .iter()
                            .flatten()
                            .any(|stack| stack.same_kind(result));
                        if !(*limited && owned) {
                            gifts.push(result.clone());
                        }
                    }
                }
                Hold::Spend => record.inventory.set_slot(items, slot, less(held)?)?,
                Hold::Wear => {
                    let worn = crate::ignition_item::wear_tool(items, held)?;
                    record.inventory.set_slot(items, slot, worn)?;
                }
                Hold::Swap { result, .. } if held.count() == 1 => {
                    record
                        .inventory
                        .set_slot(items, slot, Some(result.clone()))?;
                }
                Hold::Swap { result, .. } => {
                    record.inventory.set_slot(items, slot, less(held)?)?;
                    gifts.push(result.clone());
                }
            }
        }
        let mut rest = Vec::new();
        for gift in gifts {
            rest.extend(
                record
                    .inventory
                    .insert_pickup(items, &gift, policy)?
                    .remainder,
            );
        }
        Ok(rest)
    }
}

/// A finished click, for those who count what players do.
pub(super) struct Done<'a> {
    pub action: &'a BlockInteraction,
    pub held: Option<&'a ItemStack>,
    pub plan: &'a zerqon_blocks::EditPlan,
    pub answer: Option<&'a Use>,
    /// The block reacted by itself, like a door.
    pub switched: bool,
    /// The item changed the block, like a hoe.
    pub tool: bool,
    /// What a bucket became.
    pub filled: Option<&'static str>,
    pub creative: bool,
    pub dimension: zerqon_world::Dimension,
}

impl Done<'_> {
    pub(super) fn deeds(
        &self,
        rules: &Catalog,
        items: &ItemCatalog,
        target: Position,
        view: &dyn Fn(Position) -> Option<StateId>,
    ) -> Result<Vec<Deed>> {
        let place = |at: Position| [at.x, at.y, at.z];
        let mut deeds = Vec::new();
        let count = |name: &str| Deed::Count("minecraft:custom", format!("minecraft:{name}"), 1);
        let clicked = view(target).and_then(|id| rules.state(id).ok());
        let clicked = clicked.map_or("", short);
        let dimension = self.dimension;
        match self.action {
            BlockInteraction::Mined { expected, .. } => {
                if !self.creative && !self.plan.changes().is_empty() {
                    deeds.push(Deed::Mined {
                        block: rules.state(StateId(*expected))?.key().to_owned(),
                        tool: self.held.cloned(),
                        bees: 0,
                    });
                }
            }
            BlockInteraction::Punch(_) if clicked == "note_block" => {
                deeds.push(count("play_noteblock"));
            }
            BlockInteraction::Bucket { item, .. } => {
                if let Some(result) = self.filled {
                    let key = items.item(item.item())?.key.clone();
                    deeds.push(Deed::Count("minecraft:used", key, 1));
                    if result != "minecraft:bucket"
                        && let Some(id) = items.item_id(result)
                    {
                        let bucket = ItemStack::new(id, 1, Default::default())?;
                        deeds.push(Deed::Filled(bucket));
                    }
                } else if let Some(change) = self.plan.changes().first() {
                    deeds.push(Deed::Placed {
                        item: item.clone(),
                        at: place(change.position),
                        dimension,
                    });
                }
            }
            BlockInteraction::Place(_) => {
                let pays = self
                    .answer
                    .is_some_and(|used| !matches!(used.hold, Hold::Keep));
                if let Some(used) = self.answer {
                    let empty = self.held.is_some_and(|held| {
                        items
                            .item(held.item())
                            .is_ok_and(|item| item.key == "minecraft:bucket")
                    });
                    deeds.extend(match clicked {
                        _ if used.ate_cake => Some(count("eat_cake_slice")),
                        "note_block" => Some(count("tune_noteblock")),
                        "bell" => Some(count("bell_ring")),
                        "flower_pot" if pays => Some(count("pot_flower")),
                        "jukebox" if pays => Some(count("play_record")),
                        "campfire" | "soul_campfire" if pays => {
                            Some(count("interact_with_campfire"))
                        }
                        _ if pays && clicked.ends_with("cauldron") => {
                            let full = clicked != "cauldron";
                            let taken = full && empty;
                            Some(count(if taken {
                                "use_cauldron"
                            } else {
                                "fill_cauldron"
                            }))
                        }
                        _ => None,
                    });
                }
                let Some(item) = self.held.cloned() else {
                    return Ok(deeds);
                };
                if self.tool || pays {
                    deeds.push(Deed::UsedOn {
                        item,
                        at: place(target),
                        dimension,
                    });
                } else if self.answer.is_none()
                    && !self.switched
                    && let Some(change) = self.plan.changes().first()
                {
                    let at = self.plan.target().unwrap_or(change.position);
                    deeds.push(Deed::Placed {
                        item,
                        at: place(at),
                        dimension,
                    });
                }
            }
            _ => {}
        }
        Ok(deeds)
    }
}

pub(super) struct Click<'a> {
    pub rules: &'a Catalog,
    pub items: &'a ItemCatalog,
    pub view: &'a dyn Fn(Position) -> Option<StateId>,
    pub target: Position,
    pub face: Direction,
    /// The hit point inside of the block.
    pub hit: [f32; 3],
    pub held: &'a Slot,
    pub main_hand: bool,
    pub other: &'a Slot,
    pub by: Uuid,
    pub yaw: f32,
    pub hungry: bool,
    pub creative: bool,
    /// The nine stacks of the hotbar and the one in the hand.
    pub hotbar: &'a [Slot],
    pub selected: usize,
    /// The items that a block holds openly.
    pub kept: &'a dyn Fn(Position) -> Option<Holder>,
    pub book: &'a CookingBook,
    pub data: &'a GameData,
    /// The registry id of a block, for block events.
    pub kind: &'a dyn Fn(&str) -> Option<i32>,
}

/// The block of a bare name without the namespace.
fn short(state: State<'_>) -> &str {
    state.key().trim_start_matches("minecraft:")
}

fn number(state: State<'_>, name: &str) -> u8 {
    state
        .property(name)
        .and_then(|value| value.parse().ok())
        .unwrap_or(0)
}

/// The next value of a property that a click cycles through.
fn cycled(value: &str, values: &[&'static str]) -> &'static str {
    let at = values.iter().position(|other| *other == value);
    values[at.map_or(0, |at| (at + 1) % values.len())]
}

/// How often one item adds a layer to a composter.
fn compost_chance(layers: &str) -> f64 {
    match layers.trim_start_matches("minecraft:compostable/") {
        "low" => 0.3,
        "low_medium" => 0.5,
        "medium" => 0.65,
        "medium_high" => 0.85,
        _ => 1.0,
    }
}

/// The next cleaner stage of copper.
fn scraped(name: &str) -> Option<String> {
    let (newer, rest) = [
        ("oxidized_", "weathered_"),
        ("weathered_", "exposed_"),
        ("exposed_", ""),
    ]
    .into_iter()
    .find_map(|(old, new)| Some((new, name.strip_prefix(old)?)))?;
    Some(match (newer, rest) {
        ("", "copper") => "copper_block".into(),
        _ => format!("{newer}{rest}"),
    })
}

fn facing(yaw: f32) -> Direction {
    match (f64::from(yaw) / 90.0).round().rem_euclid(4.0) as u8 {
        0 => Direction::South,
        1 => Direction::West,
        2 => Direction::North,
        _ => Direction::East,
    }
}

impl<'a> Click<'a> {
    pub(super) fn at(&self) -> [i32; 3] {
        [self.target.x, self.target.y, self.target.z]
    }

    pub(super) fn state(&self, at: Position) -> Option<State<'a>> {
        self.rules.state((self.view)(at)?).ok()
    }

    fn beside(&self, offset: [i32; 3]) -> Position {
        Position::new(
            self.target.x + offset[0],
            self.target.y + offset[1],
            self.target.z + offset[2],
        )
    }

    pub(super) fn held_name(&self) -> &'a str {
        name_of(self.items, self.held)
    }

    fn item(&self, name: &str) -> Result<ItemStack> {
        let id = self
            .items
            .item_id(&format!("minecraft:{name}"))
            .ok_or("missing item")?;
        Ok(ItemStack::new(id, 1, Default::default())?)
    }

    fn water_bottle(&self) -> Result<ItemStack> {
        let component = self
            .items
            .component_id("minecraft:potion_contents")
            .ok_or("missing potion component")?;
        let contents = ComponentValue::PotionContents(PotionContents {
            potion: Some(WATER),
            color: None,
            effects: Vec::new(),
            custom_name: None,
        });
        let patch = ValidatedPatch::new(
            [(component, contents)].into(),
            Default::default(),
            self.items,
        )?;
        let id = self
            .items
            .item_id("minecraft:potion")
            .ok_or("missing item")?;
        Ok(ItemStack::new(id, 1, patch)?)
    }

    fn holds_water_bottle(&self) -> bool {
        self.held_name() == "potion"
            && self.held.as_ref().is_some_and(|stack| {
                stack.patch().added().values().any(|value| {
                    matches!(value, ComponentValue::PotionContents(contents)
                        if contents.potion == Some(WATER))
                })
            })
    }

    pub(super) fn sound(&self, name: &str, pitch: f32) -> Noise {
        Noise::sound(name, BLOCK_SOUNDS, self.at(), [1.0, pitch], None)
    }

    fn with(&self, state: State<'_>, property: &str, value: &str) -> Result<StateId> {
        Ok(self
            .rules
            .with_properties(state.id(), [(property, value)])?)
    }

    fn block(&self, name: &str) -> Result<StateId> {
        Ok(self
            .rules
            .resolve(&format!("minecraft:{name}"), &BTreeMap::new())?)
    }

    /// Another block with the same properties, if there is one of that name.
    fn turned(&self, state: State<'_>, name: &str) -> Option<StateId> {
        let plain = self.block(name).ok()?;
        let target = self.rules.state(plain).ok()?;
        let kept: Vec<_> = state
            .properties()
            .filter(|(property, _)| target.property(property).is_some())
            .collect();
        self.rules.with_properties(plain, kept).ok()
    }

    fn loot(&self, table: &str, state: State<'_>, dice: &mut Dice) -> Result<Vec<ItemStack>> {
        let beside = |offset| self.state(self.beside(offset));
        let cause = Cause {
            items: self.items,
            block: Some(state),
            beside: &beside,
            tool: self.held,
            explosion: None,
            by_entity: true,
            scene: Default::default(),
        };
        crate::loot::roll(table, &cause, dice)
    }

    fn drops(&self, table: &str, state: State<'_>, dice: &mut Dice) -> Result<Vec<Spill>> {
        Ok(self
            .loot(table, state, dice)?
            .into_iter()
            .map(|stack| Spill {
                stack,
                from: None,
                always: false,
            })
            .collect())
    }

    /// The block answers the click. `None` leaves it to the held item.
    pub fn on_block(&self, dice: &mut Dice) -> Result<Option<Use>> {
        let Some(state) = self.state(self.target) else {
            return Ok(None);
        };
        let empty_hand = self.held.is_none();
        let name = short(state);
        if crate::holder::capacity(state.key()).is_some()
            && let Some(used) = self.on_holder(state, dice)?
        {
            return Ok(Some(used));
        }
        let change = |id| Use {
            changes: vec![(self.target, id)],
            ..Use::default()
        };
        Ok(match name {
            "composter" => self.composter(state, dice)?,
            "cauldron" | "water_cauldron" | "lava_cauldron" | "powder_snow_cauldron" => {
                self.cauldron(state)?
            }
            "cake" => {
                let candle = self.held_name();
                if state.property("bites") == Some("0")
                    && (candle == "candle" || candle.ends_with("_candle"))
                {
                    Some(Use {
                        hold: Hold::Spend,
                        noises: vec![self.sound("block.cake.add_candle", 1.0)],
                        ..change(self.block(&format!("{candle}_cake"))?)
                    })
                } else {
                    self.eat(state)?
                }
            }
            _ if name.ends_with("candle_cake") => {
                if matches!(self.held_name(), "flint_and_steel" | "fire_charge") {
                    None
                } else if self.hit[1] > 0.5 && empty_hand && state.property("lit") == Some("true") {
                    Some(self.extinguish(state)?)
                } else {
                    let whole = self.rules.state(self.block("cake")?)?;
                    match self.eat(whole)? {
                        Some(mut meal) => {
                            let table = format!("blocks/{name}");
                            meal.spill = self.drops(&table, state, dice)?;
                            Some(meal)
                        }
                        None => None,
                    }
                }
            }
            _ if (name == "candle" || name.ends_with("_candle"))
                && empty_hand
                && state.property("lit") == Some("true") =>
            {
                Some(self.extinguish(state)?)
            }
            "campfire" | "soul_campfire"
                if self.held_name().ends_with("_shovel")
                    && state.property("lit") == Some("true") =>
            {
                Some(Use {
                    hold: Hold::Wear,
                    noises: vec![Noise::effect(self.at(), 1009, 0, None)],
                    ..change(self.with(state, "lit", "false")?)
                })
            }
            "flower_pot" => self.pot(state)?,
            _ if name.starts_with("potted_") => self.pot(state)?,
            "beehive" | "bee_nest" if number(state, "honey_level") >= 5 => {
                let empty = change(self.with(state, "honey_level", "0")?);
                match self.held_name() {
                    "shears" => Some(Use {
                        hold: Hold::Wear,
                        spill: self.drops("harvest/beehive", state, dice)?,
                        noises: vec![self.sound("block.beehive.shear", 1.0)],
                        ..empty
                    }),
                    "glass_bottle" => Some(Use {
                        hold: Hold::Swap {
                            result: self.item("honey_bottle")?,
                            limited: false,
                        },
                        noises: vec![Noise::sound(
                            "item.bottle.fill",
                            BLOCK_SOUNDS,
                            self.at(),
                            [1.0, 1.0],
                            Some(self.by),
                        )],
                        ..empty
                    }),
                    _ => None,
                }
            }
            "sweet_berry_bush" => {
                let age = number(state, "age");
                if age <= 1 || !self.main_hand || age != 3 && self.held_name() == "bone_meal" {
                    None
                } else {
                    Some(Use {
                        spill: self.drops("harvest/sweet_berry_bush", state, dice)?,
                        noises: vec![self.sound(
                            "block.sweet_berry_bush.pick_berries",
                            0.8 + dice.unit() as f32 * 0.4,
                        )],
                        ..change(self.with(state, "age", "1")?)
                    })
                }
            }
            "cave_vines" | "cave_vines_plant"
                if self.main_hand && state.property("berries") == Some("true") =>
            {
                Some(Use {
                    spill: self.drops("harvest/cave_vine", state, dice)?,
                    noises: vec![self.sound(
                        "block.cave_vines.pick_berries",
                        0.8 + dice.unit() as f32 * 0.4,
                    )],
                    ..change(self.with(state, "berries", "false")?)
                })
            }
            "pumpkin" if self.held_name() == "shears" => Some(self.carve(state, dice)?),
            "note_block" => {
                let top = ["skeleton_skull", "wither_skeleton_skull"].contains(&self.held_name())
                    || self.held_name().ends_with("_head");
                if !self.main_hand || top && self.face == Direction::Up {
                    None
                } else {
                    let note = ((number(state, "note") + 1) % 25).to_string();
                    let next = self.with(state, "note", &note)?;
                    Some(Use {
                        noises: self.note(self.rules.state(next)?).into_iter().collect(),
                        ..change(next)
                    })
                }
            }
            "daylight_detector" if self.main_hand => {
                let inverted = state.property("inverted").unwrap_or("false");
                Some(change(self.with(
                    state,
                    "inverted",
                    cycled(inverted, &["true", "false"]),
                )?))
            }
            "bell" if self.main_hand && self.rings(state) => {
                let side = self.face.id();
                Some(Use {
                    noises: self.ring(side),
                    ..Use::default()
                })
            }
            "respawn_anchor" => {
                let charges = number(state, "charges");
                if charges >= 4 || self.held_name() != "glowstone" {
                    None
                } else {
                    Some(Use {
                        hold: Hold::Spend,
                        noises: vec![self.sound("block.respawn_anchor.charge", 1.0)],
                        ..change(self.with(state, "charges", &(charges + 1).to_string())?)
                    })
                }
            }
            "dragon_egg" if self.main_hand => Some(self.hop(state, dice)?),
            _ if name.ends_with("copper_golem_statue") && !self.held_name().ends_with("_axe") => {
                let poses = ["standing", "sitting", "running", "star"];
                let pose = state.property("copper_golem_pose").unwrap_or("star");
                Some(Use {
                    noises: vec![self.sound("entity.copper_golem_become_statue", 1.0)],
                    ..change(self.with(state, "copper_golem_pose", cycled(pose, &poses))?)
                })
            }
            _ => None,
        })
    }

    /// A left click, which some blocks answer before they are mined.
    pub fn punch(&self, dice: &mut Dice) -> Result<Option<Use>> {
        let Some(state) = self.state(self.target) else {
            return Ok(None);
        };
        Ok(match short(state) {
            "note_block" => Some(Use {
                noises: self.note(state).into_iter().collect(),
                ..Use::default()
            }),
            "dragon_egg" => Some(self.hop(state, dice)?),
            _ => None,
        })
    }

    fn composter(&self, state: State<'_>, dice: &mut Dice) -> Result<Option<Use>> {
        let level = number(state, "level");
        let layers = match self.held {
            Some(stack) => self
                .items
                .effective_component(stack, "minecraft:compostable")?,
            None => None,
        };
        if level < 8
            && let Some(layers) = layers
        {
            if level == 7 {
                return Ok(Some(Use::default()));
            }
            let chance = compost_chance(layers["layers"].as_str().unwrap_or(""));
            let grows = level == 0 || dice.unit() < chance;
            let mut used = Use {
                hold: Hold::Spend,
                noises: vec![Noise::effect(self.at(), 1500, i32::from(grows), None)],
                ..Use::default()
            };
            if grows {
                let next = self.with(state, "level", &(level + 1).to_string())?;
                used.changes.push((self.target, next));
            }
            return Ok(Some(used));
        }
        if level != 8 || !self.main_hand {
            return Ok(None);
        }
        Ok(Some(Use {
            changes: vec![(self.target, self.with(state, "level", "0")?)],
            spill: vec![Spill::above(self.item("bone_meal")?, self.at(), dice)],
            noises: vec![self.sound("block.composter.empty", 1.0)],
            ..Use::default()
        }))
    }

    fn cauldron(&self, state: State<'_>) -> Result<Option<Use>> {
        let liquid = short(state);
        let level = number(state, "level");
        let submerged = self.state(self.beside([0, 1, 0])).is_some_and(|above| {
            above.key() == "minecraft:water" || above.property("waterlogged") == Some("true")
        });
        let poured = |block: StateId, sound: &str| -> Result<Option<Use>> {
            Ok(Some(Use {
                changes: vec![(self.target, block)],
                hold: Hold::Swap {
                    result: self.item("bucket")?,
                    limited: true,
                },
                noises: vec![self.sound(sound, 1.0)],
                ..Use::default()
            }))
        };
        let full = |block: &str| -> Result<StateId> {
            let block = self.block(block)?;
            self.with(self.rules.state(block)?, "level", "3")
        };
        let lower = || -> Result<StateId> {
            match level {
                0 | 1 => self.block("cauldron"),
                _ => self.with(state, "level", &(level - 1).to_string()),
            }
        };
        let washed = |hold: Hold| -> Result<Option<Use>> {
            Ok(Some(Use {
                changes: vec![(self.target, lower()?)],
                hold,
                ..Use::default()
            }))
        };
        let held = self.held_name();
        match (held, liquid) {
            ("water_bucket", _) => poured(full("water_cauldron")?, "item.bucket.empty"),
            ("lava_bucket" | "powder_snow_bucket", _) if submerged => Ok(Some(Use::default())),
            ("lava_bucket", _) => poured(self.block("lava_cauldron")?, "item.bucket.empty_lava"),
            ("powder_snow_bucket", _) => poured(
                full("powder_snow_cauldron")?,
                "item.bucket.empty_powder_snow",
            ),
            ("bucket", "lava_cauldron") | ("bucket", "water_cauldron" | "powder_snow_cauldron")
                if liquid == "lava_cauldron" || level == 3 =>
            {
                let (result, sound) = match liquid {
                    "lava_cauldron" => ("lava_bucket", "item.bucket.fill_lava"),
                    "water_cauldron" => ("water_bucket", "item.bucket.fill"),
                    _ => ("powder_snow_bucket", "item.bucket.fill_powder_snow"),
                };
                Ok(Some(Use {
                    changes: vec![(self.target, self.block("cauldron")?)],
                    hold: Hold::Swap {
                        result: self.item(result)?,
                        limited: true,
                    },
                    noises: vec![self.sound(sound, 1.0)],
                    ..Use::default()
                }))
            }
            ("potion", "cauldron" | "water_cauldron") if self.holds_water_bottle() && level < 3 => {
                let filled = self.rules.state(self.block("water_cauldron")?)?;
                Ok(Some(Use {
                    changes: vec![(
                        self.target,
                        self.with(filled, "level", &(level + 1).to_string())?,
                    )],
                    hold: Hold::Swap {
                        result: self.item("glass_bottle")?,
                        limited: true,
                    },
                    noises: vec![self.sound("item.bottle.empty", 1.0)],
                    ..Use::default()
                }))
            }
            ("glass_bottle", "water_cauldron") => Ok(Some(Use {
                changes: vec![(self.target, lower()?)],
                hold: Hold::Swap {
                    result: self.water_bottle()?,
                    limited: true,
                },
                noises: vec![self.sound("item.bottle.fill", 1.0)],
                ..Use::default()
            })),
            (_, "water_cauldron") => {
                let Some(stack) = self.held else {
                    return Ok(None);
                };
                let one = stack.with_count(1)?;
                if held.ends_with("_shulker_box") {
                    let plain = self
                        .items
                        .item_id("minecraft:shulker_box")
                        .ok_or("missing item")?;
                    return washed(Hold::Swap {
                        result: ItemStack::new(plain, 1, one.patch().clone())?,
                        limited: false,
                    });
                }
                let mut added = stack.patch().added().clone();
                if held.ends_with("_banner") {
                    let Some(ComponentValue::BannerPatterns(layers)) = added
                        .values_mut()
                        .find(|value| matches!(value, ComponentValue::BannerPatterns(_)))
                    else {
                        return Ok(None);
                    };
                    if layers.pop().is_none() {
                        return Ok(None);
                    }
                    added.retain(|_, value| {
                        !matches!(value, ComponentValue::BannerPatterns(layers) if layers.is_empty())
                    });
                    let removed = stack.patch().removed().clone();
                    let patch = ValidatedPatch::new(added, removed, self.items)?;
                    return washed(Hold::Swap {
                        result: ItemStack::new(stack.item(), 1, patch)?,
                        limited: false,
                    });
                }
                if !held.starts_with("leather_") && held != "wolf_armor" {
                    return Ok(None);
                }
                let before = added.len();
                added.retain(|_, value| !matches!(value, ComponentValue::DyedColor(_)));
                if added.len() == before {
                    return Ok(None);
                }
                let removed = stack.patch().removed().clone();
                let patch = ValidatedPatch::new(added, removed, self.items)?;
                washed(Hold::Become(ItemStack::new(
                    stack.item(),
                    stack.count(),
                    patch,
                )?))
            }
            _ => Ok(None),
        }
    }

    fn eat(&self, cake: State<'_>) -> Result<Option<Use>> {
        if !self.main_hand || !self.hungry {
            return Ok(None);
        }
        let next = match number(cake, "bites") {
            bites @ 0..6 => self.with(cake, "bites", &(bites + 1).to_string())?,
            _ => self.rules.air(),
        };
        Ok(Some(Use {
            changes: vec![(self.target, next)],
            ate_cake: true,
            ..Use::default()
        }))
    }

    fn extinguish(&self, state: State<'_>) -> Result<Use> {
        Ok(Use {
            changes: vec![(self.target, self.with(state, "lit", "false")?)],
            noises: vec![self.sound("block.candle.extinguish", 1.0)],
            ..Use::default()
        })
    }

    fn pot(&self, state: State<'_>) -> Result<Option<Use>> {
        let plant = match self.held {
            Some(stack) => self
                .rules
                .item_block(stack.item().0)?
                .map(|block| self.rules.state(block))
                .transpose()?
                .and_then(|block| {
                    let name = match short(block) {
                        "azalea" => "azalea_bush",
                        "flowering_azalea" => "flowering_azalea_bush",
                        name => name,
                    };
                    self.block(&format!("potted_{name}")).ok()
                }),
            None => None,
        };
        let content = short(state).strip_prefix("potted_");
        Ok(match (plant, content) {
            (Some(plant), None) => Some(Use {
                changes: vec![(self.target, plant)],
                hold: Hold::Spend,
                ..Use::default()
            }),
            (Some(_), Some(_)) => Some(Use::default()),
            (None, _) if !self.main_hand => None,
            (None, None) => Some(Use::default()),
            (None, Some(content)) => Some(Use {
                changes: vec![(self.target, self.block("flower_pot")?)],
                gift: Some(self.item(match content {
                    "azalea_bush" => "azalea",
                    "flowering_azalea_bush" => "flowering_azalea",
                    content => content,
                })?),
                ..Use::default()
            }),
        })
    }

    fn carve(&self, state: State<'_>, dice: &mut Dice) -> Result<Use> {
        let side = if self.face.horizontal() {
            self.face
        } else {
            facing(self.yaw).opposite()
        };
        let carved = self.rules.state(self.block("carved_pumpkin")?)?;
        let [x, y, z] = self.at().map(f64::from);
        let [dx, _, dz] = side.offset().map(f64::from);
        let mut spill = Vec::new();
        for stack in self.loot("carve/pumpkin", state, dice)? {
            let mut shake = || dice.unit() * 0.02;
            let speed = [0.05 * dx + shake(), 0.05, 0.05 * dz + shake()];
            spill.push(Spill {
                stack,
                from: Some(([x + 0.5 + dx * 0.65, y + 0.1, z + 0.5 + dz * 0.65], speed)),
                always: true,
            });
        }
        Ok(Use {
            changes: vec![(self.target, self.with(carved, "facing", side.name())?)],
            hold: Hold::Wear,
            spill,
            noises: vec![self.sound("block.pumpkin.carve", 1.0)],
            ..Use::default()
        })
    }

    /// The tone of a note block, unless something covers it.
    fn note(&self, state: State<'_>) -> Option<Noise> {
        let above = self.state(self.beside([0, 1, 0]));
        note_sounds(state, above)
            .then(|| (self.kind)("minecraft:note_block"))
            .flatten()
            .map(|kind| Noise::acted(self.at(), kind, [0, 0]))
    }

    fn rings(&self, bell: State<'_>) -> bool {
        if !self.face.horizontal() || f64::from(self.hit[1]) > 0.812_399_983_406_066_9 {
            return false;
        }
        let along = bell
            .property("facing")
            .and_then(Direction::parse)
            .is_some_and(|facing| facing.axis() == self.face.axis());
        match bell.property("attachment") {
            Some("floor") => along,
            Some("single_wall" | "double_wall") => !along,
            _ => true,
        }
    }

    fn ring(&self, side: u8) -> Vec<Noise> {
        let mut noises = vec![Noise::sound(
            "block.bell.use",
            BLOCK_SOUNDS,
            self.at(),
            [2.0, 1.0],
            None,
        )];
        let kind = (self.kind)("minecraft:bell");
        noises.extend(kind.map(|kind| Noise::acted(self.at(), kind, [1, side])));
        noises
    }

    /// A touched dragon egg jumps to a free place on the ground nearby.
    fn hop(&self, state: State<'_>, dice: &mut Dice) -> Result<Use> {
        for _ in 0..1000 {
            let mut step = |range: u32| dice.below(range) as i32 - dice.below(range) as i32;
            let offset = [step(16), step(8), step(16)];
            let place = self.beside(offset);
            let below = Position::new(place.x, place.y - 1, place.z);
            if self.state(place).is_some_and(State::is_air)
                && self.state(below).is_some_and(|block| !block.is_air())
            {
                let [x, y, z] = offset;
                let packed = ((x + 16) & 255) << 16 | ((y + 8) & 255) << 8 | ((z + 16) & 255);
                return Ok(Use {
                    changes: vec![(place, state.id()), (self.target, self.rules.air())],
                    noises: vec![Noise::effect(self.at(), 2015, packed, None)],
                    ..Use::default()
                });
            }
        }
        Ok(Use::default())
    }

    /// A tool or another item that transforms the clicked block.
    pub fn with_item(&self, dice: &mut Dice) -> Result<Option<Use>> {
        let Some(state) = self.state(self.target) else {
            return Ok(None);
        };
        let held = self.held_name();
        let name = short(state);
        if self.guards()?
            && ["_axe", "_shovel", "_hoe"]
                .iter()
                .any(|end| held.ends_with(end))
        {
            return Ok(Some(Use::default()));
        }
        let own =
            |name: &str| Noise::sound(name, BLOCK_SOUNDS, self.at(), [1.0, 1.0], Some(self.by));
        if held.ends_with("_axe") {
            let (next, sound, effect) = if let Some(plain) = name.strip_prefix("waxed_") {
                (plain.to_owned(), "item.axe.wax_off", Some(3004))
            } else if let Some(cleaner) = scraped(name) {
                (cleaner, "item.axe.scrape", Some(3005))
            } else {
                (format!("stripped_{name}"), "item.axe.strip", None)
            };
            let Some(next) = self.turned(state, &next) else {
                return Ok(None);
            };
            return Ok(Some(self.worked(
                state,
                next,
                own(sound),
                effect,
                Hold::Wear,
            )?));
        }
        if held == "honeycomb" {
            let Some(next) = self.turned(state, &format!("waxed_{name}")) else {
                return Ok(None);
            };
            let sound = own("item.honeycomb.wax_on");
            return Ok(Some(self.worked(
                state,
                next,
                sound,
                Some(3003),
                Hold::Spend,
            )?));
        }
        if held.ends_with("_shovel") {
            let soft = matches!(
                name,
                "grass_block" | "dirt" | "podzol" | "coarse_dirt" | "mycelium" | "rooted_dirt"
            );
            let clear = self
                .state(self.beside([0, 1, 0]))
                .is_some_and(State::is_air);
            if !soft || !clear || self.face == Direction::Down {
                return Ok(None);
            }
            return Ok(Some(Use {
                changes: vec![(self.target, self.block("dirt_path")?)],
                hold: Hold::Wear,
                noises: vec![own("item.shovel.flatten")],
                ..Use::default()
            }));
        }
        if held.ends_with("_hoe") && name == "rooted_dirt" {
            let step = self.face.offset().map(f64::from);
            let [x, y, z] = self.at().map(f64::from);
            let mut spill = Vec::new();
            for stack in self.loot("till/rooted_dirt", state, dice)? {
                let mut axis = |origin: f64, step: f64| {
                    let shift = if step == 0.0 {
                        dice.unit() * 0.5 - 0.25
                    } else {
                        step * 0.625
                    };
                    origin + 0.5 + shift
                };
                let place = [axis(x, step[0]), axis(y, step[1]) - 0.125, axis(z, step[2])];
                let lift = if step[1] == 0.0 {
                    dice.unit() * 0.1
                } else {
                    step[1] * 0.1 + 0.1
                };
                let mut speed = |step: f64| {
                    if step == 0.0 {
                        dice.unit() * 0.2 - 0.1
                    } else {
                        step * 0.1
                    }
                };
                let push = [speed(step[0]), lift, speed(step[2])];
                spill.push(Spill {
                    stack,
                    from: Some((place, push)),
                    always: false,
                });
            }
            return Ok(Some(Use {
                changes: vec![(self.target, self.block("dirt")?)],
                hold: Hold::Wear,
                spill,
                noises: vec![own("item.hoe.till")],
                ..Use::default()
            }));
        }
        if held == "ender_eye"
            && name == "end_portal_frame"
            && state.property("eye") == Some("false")
        {
            let mut used = Use {
                changes: vec![(self.target, self.with(state, "eye", "true")?)],
                hold: Hold::Spend,
                noises: vec![Noise::effect(self.at(), 1503, 0, None)],
                ..Use::default()
            };
            if let Some(center) = self.ring_center(state) {
                let portal = self.block("end_portal")?;
                for x in -1..=1 {
                    for z in -1..=1 {
                        let place = Position::new(center.x + x, center.y, center.z + z);
                        used.changes.push((place, portal));
                    }
                }
                let middle = [center.x, center.y, center.z];
                used.noises
                    .push(Noise::effect(middle, 1038, 0, None).everywhere());
            }
            return Ok(Some(used));
        }
        Ok(None)
    }

    /// A shield in the other hand goes before the tool.
    fn guards(&self) -> Result<bool> {
        Ok(match self.other {
            Some(stack) if self.main_hand => self
                .items
                .effective_component(stack, "minecraft:blocks_attacks")?
                .is_some(),
            _ => false,
        })
    }

    /// Doors and double chests change both halves at once.
    fn worked(
        &self,
        state: State<'_>,
        next: StateId,
        sound: Noise,
        effect: Option<i32>,
        hold: Hold,
    ) -> Result<Use> {
        let mut used = Use {
            changes: vec![(self.target, next)],
            hold,
            noises: vec![sound],
            ..Use::default()
        };
        let show = |at: Position| {
            effect.map(|event| Noise::effect([at.x, at.y, at.z], event, 0, Some(self.by)))
        };
        used.noises.extend(show(self.target));
        let name = short(self.rules.state(next)?);
        let chest = name.ends_with("_chest");
        let other = if name.ends_with("_door") {
            match state.property("half") {
                Some("upper") => self.target.relative(Direction::Down),
                _ => self.target.relative(Direction::Up),
            }
        } else if chest {
            let facing = state.property("facing").and_then(Direction::parse);
            match (state.property("type"), facing) {
                (Some("left"), Some(facing)) => facing
                    .counter_clockwise()
                    .and_then(|side| self.target.relative(side.opposite())),
                (Some("right"), Some(facing)) => facing
                    .counter_clockwise()
                    .and_then(|side| self.target.relative(side)),
                _ => None,
            }
        } else {
            None
        };
        if let Some(at) = other
            && let Some(half) = self.state(at)
            && half.key() == state.key()
            && let Some(next) = self.turned(half, name)
        {
            used.changes.push((at, next));
            if chest {
                used.noises.extend(show(at));
            }
        }
        Ok(used)
    }

    /// The middle of a portal whose other eleven frames have their eyes.
    fn ring_center(&self, frame: State<'_>) -> Option<Position> {
        let inward = frame.property("facing").and_then(Direction::parse)?;
        let [dx, _, dz] = inward.offset();
        (-1..=1)
            .map(|along| self.beside([dx * 2 + dz * along, 0, dz * 2 + dx * along]))
            .find(|center| {
                Direction::HORIZONTAL.into_iter().all(|side| {
                    let [sx, _, sz] = side.offset();
                    (-1..=1).all(|along| {
                        let at = Position::new(
                            center.x - sx * 2 + sz * along,
                            center.y,
                            center.z - sz * 2 + sx * along,
                        );
                        self.state(at).is_some_and(|other| {
                            other.key() == "minecraft:end_portal_frame"
                                && other.property("facing") == Some(side.name())
                                && (at == self.target || other.property("eye") == Some("true"))
                        })
                    })
                })
            })
    }
}

pub(super) fn name_of<'a>(items: &'a ItemCatalog, slot: &Slot) -> &'a str {
    slot.as_ref()
        .and_then(|stack| items.item(stack.item()).ok())
        .map_or("", |item| item.key.trim_start_matches("minecraft:"))
}

/// Mob heads sound even when they are covered; other instruments need air.
pub(in crate::runtime) fn note_sounds(note: State<'_>, above: Option<State<'_>>) -> bool {
    matches!(
        note.property("instrument"),
        Some(
            "zombie"
                | "skeleton"
                | "creeper"
                | "dragon"
                | "wither_skeleton"
                | "piglin"
                | "custom_head"
        )
    ) || above.is_none_or(State::is_air)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::Value;

    /// The rules of the game for axes are data. They follow from block names.
    #[test]
    #[ignore = "requires prepared official Minecraft 26.3 data"]
    fn axes_transform_every_block_of_the_data_file_and_no_other() {
        let data = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join(".cache/vanilla/26.3");
        let items = ItemCatalog::load(&data).unwrap();
        let rules = Catalog::embedded().unwrap();
        let axe = ItemStack::new(
            items.item_id("minecraft:iron_axe").unwrap(),
            1,
            Default::default(),
        )
        .unwrap();
        let file = data.join("data/minecraft/block_transformer/axe.json");
        let kinds: Value = serde_json::from_slice(&std::fs::read(file).unwrap()).unwrap();
        let mut expected = BTreeMap::new();
        for rule in kinds
            .as_array()
            .unwrap()
            .iter()
            .flat_map(|kind| kind["block_state_provider"]["rules"].as_array().unwrap())
        {
            let from = rule["if_true"]["blocks"].as_str().unwrap().to_owned();
            let to = rule["then"]["source"]["id"].as_str();
            let to = to.or(rule["then"]["id"].as_str()).unwrap();
            expected.insert(from, to.to_owned());
        }
        assert!(expected.len() > 100);
        let game = GameData::load(&data).unwrap();
        let (hotbar, book) = (vec![None; 9], CookingBook::default());
        let target = Position::new(0, 64, 0);
        let mut seen = std::collections::BTreeSet::new();
        for id in 0..rules.state_count() as u32 {
            let state = rules.state(StateId(id)).unwrap();
            if !seen.insert(state.key()) {
                continue;
            }
            let view = |at: Position| {
                Some(if at == target {
                    state.id()
                } else {
                    rules.air()
                })
            };
            let click = Click {
                rules: &rules,
                items: &items,
                view: &view,
                target,
                face: Direction::Up,
                hit: [0.5; 3],
                held: &Some(axe.clone()),
                main_hand: true,
                other: &None,
                by: Uuid::nil(),
                yaw: 0.0,
                hungry: false,
                kind: &|_| None,
                creative: false,
                hotbar: &hotbar,
                selected: 0,
                kept: &|_| None,
                book: &book,
                data: &game,
            };
            let used = click.with_item(&mut Dice::new(1)).unwrap();
            let next = used.map(|used| rules.state(used.changes[0].1).unwrap().key().to_owned());
            assert_eq!(next.as_ref(), expected.get(state.key()), "{}", state.key());
        }
    }
}
