//! Keeps the journals of the players: judges what they did, unlocks, rewards,
//! shows and saves.
use super::{State, rules::Rule};
use crate::{
    Result,
    advancements::{
        Advancement, Frame, Tree,
        judge::{self, Judge, Subject},
        named, names,
    },
    deeds::{Being, Deed},
    journal::{CUSTOM, Journal, KINDS},
    player_data::POTION_NAMES,
    rich_text,
};
use bytes::Bytes;
use serde_json::{Value, json};
use std::{
    cell::RefCell,
    collections::{BTreeMap, BTreeSet, HashMap},
    future::Future,
    pin::Pin,
    sync::Arc,
    time::{SystemTime, UNIX_EPOCH},
};
use uuid::Uuid;
use zerqon_blocks::StateId;
use zerqon_inventory::{ComponentValue, ItemStack};
use zerqon_protocol::codec::{get_varint, put_string};
use zerqon_world::Dimension;

/// How often the journals of a player are written, like the original.
const SAVE_TICKS: u64 = 6000;
/// The inventory is looked at more often than the surroundings.
const STOCK_TICKS: u64 = 4;
pub(crate) const LOOK_TICKS: u64 = 20;
/// Conditions look at blocks near blocks, but not forever.
const ROUNDS: usize = 4;

type Work<'a, T> = Pin<Box<dyn Future<Output = Result<T>> + Send + 'a>>;

fn now() -> i64 {
    let since = SystemTime::now().duration_since(UNIX_EPOCH);
    since.map_or(0, |since| since.as_millis() as i64)
}

fn trigger(deed: &Deed) -> Option<&'static str> {
    Some(match deed {
        Deed::Count(..) | Deed::Smelted { .. } | Deed::Gained(_) => return None,
        Deed::Made(_) => "recipe_crafted",
        Deed::Automated(_) => "crafter_recipe_crafted",
        Deed::Brewed(_) => "brewed_potion",
        Deed::Enchanted { .. } => "enchanted_item",
        Deed::Placed { .. } => "placed_block",
        Deed::UsedOn { .. } => "item_used_on_block",
        Deed::Mined { .. } => "bee_nest_destroyed",
        Deed::Consumed(_) => "consume_item",
        Deed::Filled(_) => "filled_bucket",
        Deed::Bred { .. } => "bred_animals",
        Deed::Tamed(_) => "tame_animal",
        Deed::Summoned(_) => "summoned_entity",
        Deed::Cured { .. } => "cured_zombie_villager",
        Deed::Traded { .. } => "villager_trade",
        Deed::Interacted { .. } => "player_interacted_with_entity",
        Deed::Hurt { .. } => "player_hurt_entity",
        Deed::Killed { .. } => "player_killed_entity",
        Deed::Harmed(_) => "entity_hurt_player",
        Deed::Died(_) => "entity_killed_player",
        Deed::Slept => "slept_in_bed",
        Deed::Fished { .. } => "fishing_rod_hooked",
        Deed::Beacon(_) => "construct_beacon",
        Deed::Shot(_) => "shot_crossbow",
        Deed::Pierced { .. } => "killed_by_arrow",
        Deed::Landed { .. } => "fall_from_height",
        Deed::Stock(_) => "inventory_changed",
        Deed::Located => "location",
        Deed::Entered(_) => "enter_block",
        Deed::Effects(_) => "effects_changed",
        Deed::Traveled { .. } => "changed_dimension",
        Deed::Returned { .. } => "nether_travel",
        Deed::Floated { .. } => "levitation",
        Deed::Unlocked(_) => "recipe_unlocked",
        Deed::Simple { trigger, .. } => trigger,
    })
}

/// Whether every wanted thing has a partner of its own.
fn paired<T>(wanted: &Value, mut found: Vec<&T>, fits: impl Fn(&Value, &T) -> bool) -> bool {
    let Some(wanted) = wanted.as_array() else {
        return wanted.is_null();
    };
    wanted.iter().all(|wanted| {
        let place = found.iter().position(|one| fits(wanted, one));
        place.map(|place| found.swap_remove(place)).is_some()
    })
}

fn of(being: &Being) -> Subject<'_> {
    Subject {
        being: Some(being),
        ..Subject::default()
    }
}

fn meets(judge: &Judge<'_>, wanted: &Value, deed: &Deed) -> bool {
    let one = |wanted: &Value, name: &str| {
        wanted.is_null()
            || names(wanted, &|_| Vec::new())
                .iter()
                .any(|known| known == name)
    };
    let known = trigger(deed).map_or(&[][..], conditions);
    let mut keys = wanted
        .as_object()
        .into_iter()
        .flat_map(|wanted| wanted.keys());
    if keys.any(|key| key != "player" && !known.contains(&key.as_str())) {
        return false;
    }
    if !judge.holds(&wanted["player"], Subject::default()) {
        return false;
    }
    match deed {
        Deed::Count(..) | Deed::Smelted { .. } | Deed::Gained(_) => false,
        Deed::Made(made) | Deed::Automated(made) => {
            one(&wanted["recipes"], &made.recipe)
                && paired(
                    &wanted["ingredients"],
                    made.used.iter().collect(),
                    |want, have| judge.item(want, Some(have)),
                )
        }
        Deed::Brewed(bottle) => bottle.patch().added().values().any(|part| match part {
            ComponentValue::PotionContents(potion) => potion
                .potion
                .and_then(|id| POTION_NAMES.get(usize::from(id)))
                .is_some_and(|name| one(&wanted["potion"], &named(name))),
            _ => false,
        }),
        Deed::Enchanted { item, levels } => {
            judge.item(&wanted["item"], Some(item))
                && judge::within(&wanted["levels"], f64::from(*levels))
        }
        Deed::Placed {
            item,
            at,
            dimension,
        }
        | Deed::UsedOn {
            item,
            at,
            dimension,
        } => {
            let about = Subject {
                being: None,
                at: Some(*at),
                tool: Some(item),
            };
            *dimension == judge.dimension && judge.holds(&wanted["location"], about)
        }
        Deed::Mined { block, tool, bees } => {
            one(&wanted["blocks"], block)
                && judge.item(&wanted["item"], tool.as_ref())
                && judge::within(&wanted["num_bees_inside"], f64::from(*bees))
        }
        Deed::Consumed(item) | Deed::Filled(item) | Deed::Shot(item) => {
            judge.item(&wanted["item"], Some(item))
        }
        Deed::Bred { child } => {
            // The parents are of the same kind as their child.
            [&wanted["child"], &wanted["parent"], &wanted["partner"]]
                .into_iter()
                .all(|wanted| judge.holds(wanted, of(child)))
        }
        Deed::Tamed(being) | Deed::Summoned(being) => judge.holds(&wanted["entity"], of(being)),
        Deed::Cured { zombie, villager } => {
            judge.holds(&wanted["zombie"], of(zombie))
                && judge.holds(&wanted["villager"], of(villager))
        }
        Deed::Traded { item, villager } => {
            judge.item(&wanted["item"], Some(item))
                && judge.holds(&wanted["villager"], of(villager))
        }
        Deed::Interacted { item, with } => {
            judge.item(&wanted["item"], item.as_ref()) && judge.holds(&wanted["entity"], of(with))
        }
        Deed::Hurt { victim, blow } => {
            judge.holds(&wanted["entity"], of(victim)) && judge.blow(&wanted["damage"], blow)
        }
        Deed::Killed { victim, blow } => {
            judge.holds(&wanted["entity"], of(victim)) && judge.blow(&wanted["killing_blow"], blow)
        }
        Deed::Harmed(blow) => judge.blow(&wanted["damage"], blow),
        Deed::Died(by) => by.as_ref().is_some_and(|by| {
            wanted["killing_blow"].is_null() && judge.holds(&wanted["entity"], of(by))
        }),
        Deed::Fished { rod, caught } => {
            judge.item(&wanted["rod"], Some(rod))
                && wanted["entity"].is_null()
                && (wanted["item"].is_null()
                    || caught
                        .iter()
                        .any(|one| judge.item(&wanted["item"], Some(one))))
        }
        Deed::Beacon(level) => judge::within(&wanted["level"], f64::from(*level)),
        Deed::Pierced { weapon, victims } => {
            let kinds: BTreeSet<_> = victims.iter().map(|victim| &victim.kind).collect();
            judge.item(&wanted["fired_from_weapon"], Some(weapon))
                && judge::within(&wanted["unique_entity_types"], kinds.len() as f64)
                && paired(
                    &wanted["victims"],
                    victims.iter().collect(),
                    |want, have| judge.holds(want, of(have)),
                )
        }
        Deed::Landed { from, to } => {
            let start = from.map(|axis| axis.floor() as i32);
            judge.place(&wanted["start_position"], *from, start)
                && judge::distance(&wanted["distance"], *from, *to)
        }
        Deed::Stock(stacks) => {
            let slots = &wanted["slots"];
            let full = stacks.iter().filter(|stack| {
                let most = judge.items.effective_max_stack(stack);
                most.is_ok_and(|most| stack.count() >= most)
            });
            judge::within(&slots["occupied"], stacks.len() as f64)
                && judge::within(&slots["empty"], (41 - stacks.len().min(41)) as f64)
                && judge::within(&slots["full"], full.count() as f64)
                && wanted["items"].as_array().is_none_or(|items| {
                    items
                        .iter()
                        .all(|want| stacks.iter().any(|stack| judge.item(want, Some(stack))))
                })
        }
        Deed::Entered(block) => one(&wanted["blocks"], block) && wanted["state"].is_null(),
        Deed::Effects(effects) => {
            // Nobody but the player itself is known as the source.
            wanted["source"].is_null()
                && wanted["effects"].as_object().is_none_or(|wanted| {
                    wanted.iter().all(|(name, wanted)| {
                        effects.get(&named(name)).is_some_and(|(level, ticks)| {
                            judge::within(&wanted["amplifier"], f64::from(*level))
                                && judge::within(&wanted["duration"], f64::from(*ticks))
                        })
                    })
                })
        }
        Deed::Traveled { from, to } => {
            one(&wanted["from"], from.key()) && one(&wanted["to"], to.key())
        }
        Deed::Returned { from } => {
            let start = from.map(|axis| axis.floor() as i32);
            judge.place(&wanted["start_position"], *from, start)
                && judge::distance(&wanted["distance"], *from, judge.player)
        }
        Deed::Floated { from, ticks } => {
            judge::distance(&wanted["distance"], *from, judge.player)
                && judge::within(&wanted["duration"], *ticks as f64)
        }
        Deed::Unlocked(recipe) => one(&wanted["recipes"], recipe),
        Deed::Located | Deed::Slept => true,
        Deed::Simple { item, .. } => judge.item(&wanted["item"], item.as_ref()),
    }
}

/// Statistics with their amounts, and the recipes that a deed teaches.
type Tallied = (Vec<(String, String, i32)>, Vec<String>);

/// The file of an advancement inside of its data pack.
fn plugin_file(id: &str) -> Result<String> {
    let (space, path) = id.split_once(':').ok_or("Not a full name")?;
    let plain = |text: &str, more: &str| {
        !text.is_empty()
            && text.chars().all(|letter| {
                letter.is_ascii_lowercase() || letter.is_ascii_digit() || more.contains(letter)
            })
    };
    let steps = path
        .split('/')
        .all(|step| !step.is_empty() && !step.starts_with('.'));
    if !plain(space, "_-") || !plain(path, "_-./") || !steps {
        return Err(format!("Not a name for a file: {id}").into());
    }
    Ok(format!("data/{space}/advancement/{path}.json"))
}

/// The name of a statistic as an objective knows it.
fn statistic_criterion(kind: &str, name: &str) -> String {
    let dotted = |name: &str| name.replacen(':', ".", 1);
    format!("{}:{}", dotted(kind), dotted(name))
}

/// Statistics that change all the time; Bukkit tells plugins nothing of them.
fn frequent(name: &str) -> bool {
    let name = name.strip_prefix("minecraft:").unwrap_or(name);
    name.ends_with("_one_cm")
        || matches!(
            name,
            "play_time"
                | "total_world_time"
                | "time_since_death"
                | "time_since_rest"
                | "sneak_time"
        )
}

/// What `meets` looks at beside the player. A condition with anything else
/// is never met, so that nothing is given away by mistake.
fn conditions(trigger: &str) -> &'static [&'static str] {
    match trigger {
        "recipe_crafted" | "crafter_recipe_crafted" => &["recipes", "ingredients"],
        "recipe_unlocked" => &["recipes"],
        "brewed_potion" => &["potion"],
        "enchanted_item" => &["item", "levels"],
        "placed_block" | "item_used_on_block" => &["location"],
        "bee_nest_destroyed" => &["blocks", "item", "num_bees_inside"],
        "bred_animals" => &["child", "parent", "partner"],
        "tame_animal" => &["entity"],
        "cured_zombie_villager" => &["zombie", "villager"],
        "villager_trade" => &["item", "villager"],
        "player_interacted_with_entity" => &["item", "entity"],
        "player_hurt_entity" => &["entity", "damage"],
        "player_killed_entity" | "entity_killed_player" => &["entity", "killing_blow"],
        "entity_hurt_player" => &["damage"],
        "fishing_rod_hooked" => &["rod", "entity", "item"],
        "construct_beacon" => &["level"],
        "killed_by_arrow" => &["fired_from_weapon", "unique_entity_types", "victims"],
        "fall_from_height" | "nether_travel" => &["start_position", "distance"],
        "inventory_changed" => &["slots", "items"],
        "enter_block" => &["blocks", "state"],
        "effects_changed" => &["effects", "source"],
        "changed_dimension" => &["from", "to"],
        "levitation" => &["distance", "duration"],
        "consume_item" | "filled_bucket" | "shot_crossbow" | "used_totem" => &["item"],
        _ => &[],
    }
}

/// Whom `/advancement` means beside the named one.
#[derive(Clone, Copy, PartialEq)]
pub(crate) enum Reach {
    Only,
    From,
    Until,
    Through,
}

impl State {
    /// Called when data packs are read.
    pub(in crate::runtime) fn load_advancements(&self, packs: &BTreeMap<String, Value>) {
        let Some(items) = &self.items else {
            return;
        };
        let mut packs = packs.clone();
        let plugins = &self.players.journals.plugins;
        let plugins = plugins.lock().unwrap_or_else(|error| error.into_inner());
        packs.extend(
            plugins
                .iter()
                .map(|(id, value)| (id.clone(), value.clone())),
        );
        drop(plugins);
        let tree = Tree::load(items, &|tag| self.names_in("item", tag), &packs);
        let mut slot = self
            .players
            .journals
            .tree
            .write()
            .unwrap_or_else(|error| error.into_inner());
        *slot = Arc::new(tree);
        let version = &self.players.journals.version;
        version.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        // Everybody gets the new ones from the start.
        for journal in self.players.journals.all().values_mut() {
            journal.greeted = false;
        }
    }

    fn names_in(&self, registry: &str, tag: &str) -> Vec<String> {
        let list = |names: Option<&std::collections::HashSet<String>>| {
            names.map_or_else(Vec::new, |names| names.iter().cloned().collect())
        };
        let Some(data) = &self.data else {
            return Vec::new();
        };
        match registry {
            "item" => list(data.item_tag(tag)),
            "block" => list(data.block_tag(tag)),
            "worldgen/biome" => list(data.biome_tag(tag)),
            "entity_type" => list(super::commands::entity_tag(tag)),
            _ => Vec::new(),
        }
    }

    /// Reads the journal of somebody who joins. The packets go to the client.
    pub(crate) async fn open_journal(
        &self,
        uuid: Uuid,
        id: i32,
        name: &str,
    ) -> Result<Vec<Vec<u8>>> {
        let (Some(world), Some(inventories)) = (&self.world, &self.inventories) else {
            return Ok(Vec::new());
        };
        let root = world.storage().root().to_owned();
        let mut journal = tokio::task::spawn_blocking(move || Journal::open(&root, uuid)).await??;
        journal.session = id;
        journal.name = name.to_owned();
        journal.tell_everything();
        let book = &inventories.crafting().book;
        let recipes = &mut journal.recipes;
        recipes.known.retain(|recipe| book.get(recipe).is_some());
        recipes.fresh = &recipes.fresh & &recipes.known;
        let shown = recipes.known.iter().map(|recipe| {
            let fresh = recipes.fresh.contains(recipe);
            (recipe.as_str(), if fresh { 2 } else { 0 })
        });
        let packets = vec![recipes.settings_packet(), book.add_packet(shown, true)];
        self.players.know_recipes(uuid, &recipes.known);
        self.players.journals.all().insert(uuid, journal);
        Ok(packets)
    }

    /// Writes the journal of somebody who leaves.
    pub(crate) async fn close_journal(&self, uuid: Uuid, id: i32) -> Result<()> {
        self.players.deeds.count(uuid, "leave_game", 1);
        self.record_deeds().await?;
        let journal = {
            let mut all = self.players.journals.all();
            if all.get(&uuid).is_none_or(|journal| journal.session != id) {
                return Ok(());
            }
            all.remove(&uuid)
        };
        self.players.forget_recipes(uuid);
        match journal {
            Some(journal) => self.store_journal(uuid, &journal).await,
            None => Ok(()),
        }
    }

    fn store_journal<'a>(&'a self, uuid: Uuid, journal: &Journal) -> Work<'a, ()> {
        let tree = self.players.journals.tree();
        let done = |id: &str| {
            let index = tree.find(id);
            index.is_some_and(|index| tree.done(index, &journal.progress))
        };
        let pages = journal.pages(done);
        Box::pin(async move {
            let (pages, world) = (pages?, self.world.as_ref().ok_or("World unavailable")?);
            let root = world.storage().root().to_owned();
            tokio::task::spawn_blocking(move || pages.store(&root, uuid)).await?
        })
    }

    /// Writes those whose turn it is, or everybody.
    pub(crate) async fn save_journals(&self, turn: Option<u64>) -> Result<()> {
        let due: Vec<_> = {
            let mut all = self.players.journals.all();
            all.iter_mut()
                .filter(|(_, journal)| {
                    journal.dirty
                        && turn.is_none_or(|tick| {
                            (tick + journal.session as u64).is_multiple_of(SAVE_TICKS)
                        })
                })
                .map(|(uuid, journal)| {
                    journal.dirty = false;
                    (*uuid, self.store_journal(*uuid, journal))
                })
                .collect()
        };
        for (uuid, stored) in due {
            if let Err(error) = stored.await {
                self.players
                    .journals
                    .with(uuid, |journal| journal.dirty = true);
                return Err(error);
            }
        }
        Ok(())
    }

    pub(crate) async fn tick_journals(&self, tick: u64) -> Result<()> {
        self.look_around(tick)?;
        self.record_deeds().await?;
        self.show_progress()?;
        self.pay_points().await?;
        self.save_journals(Some(tick)).await
    }

    async fn record_deeds(&self) -> Result<()> {
        let mut by_player: BTreeMap<Uuid, Vec<Deed>> = BTreeMap::new();
        for (uuid, deed) in self.players.deeds.take() {
            by_player.entry(uuid).or_default().push(deed);
        }
        for (uuid, deeds) in by_player {
            self.record(uuid, deeds).await?;
        }
        Ok(())
    }

    /// What no place in the code tells: the inventory, the place, the effects.
    fn look_around(&self, tick: u64) -> Result<()> {
        let deeds = &self.players.deeds;
        if let Some(inventories) = &self.inventories {
            let due: Vec<_> = self
                .players
                .journals
                .all()
                .iter()
                .filter(|(_, journal)| (tick + journal.session as u64).is_multiple_of(STOCK_TICKS))
                .map(|(uuid, _)| *uuid)
                .collect();
            for uuid in due {
                // Somebody who is just leaving has no inventory any more.
                if let Ok((slots, selected)) = inventories.plugin_slots(uuid) {
                    self.players
                        .journals
                        .with(uuid, |journal| look_at_stock(journal, slots, selected))
                        .into_iter()
                        .flatten()
                        .for_each(|deed| deeds.tell(uuid, deed));
                }
            }
        }
        for look in self.players.look(tick)? {
            let uuid = look.uuid;
            for (name, amount) in &look.counts {
                deeds.count(uuid, name, *amount);
            }
            self.players.journals.with(uuid, |journal| {
                let seen = &mut journal.seen;
                deeds.tell(uuid, Deed::Located);
                deeds.tell(
                    uuid,
                    Deed::Simple {
                        trigger: "tick",
                        item: None,
                    },
                );
                if let Some(from) = seen.dimension.replace(look.dimension)
                    && from != look.dimension
                {
                    let to = look.dimension;
                    deeds.tell(uuid, Deed::Traveled { from, to });
                    if to == Dimension::Overworld
                        && from == Dimension::Nether
                        && let Some(from) = seen.left_at
                    {
                        deeds.tell(uuid, Deed::Returned { from });
                    }
                }
                if look.dimension == Dimension::Overworld {
                    seen.left_at = Some(look.at);
                }
                let floats = look.effects.contains_key("minecraft:levitation");
                seen.floating = match seen.floating {
                    Some((from, since)) if floats => {
                        let ticks = tick.saturating_sub(since);
                        deeds.tell(uuid, Deed::Floated { from, ticks });
                        Some((from, since))
                    }
                    _ => floats.then_some((look.at, tick)),
                };
                if seen.effects != look.effects {
                    seen.effects = look.effects;
                    deeds.tell(uuid, Deed::Effects(seen.effects.clone()));
                }
                if look.wet && !seen.wet {
                    deeds.tell(uuid, Deed::Entered("minecraft:water"));
                }
                seen.wet = look.wet;
            });
        }
        Ok(())
    }

    async fn record(&self, uuid: Uuid, deeds: Vec<Deed>) -> Result<()> {
        for deed in &deeds {
            let (counts, recipes) = self.tally(deed)?;
            for (kind, name, amount) in counts {
                self.count(uuid, &kind, &name, amount).await?;
            }
            self.unlock_recipes(uuid, recipes.iter().map(String::as_str))
                .await?;
        }
        let tree = self.players.journals.tree();
        let mut reached = BTreeSet::new();
        let sorted = self.players.journals.with(uuid, |journal| {
            let open = |goal: &(usize, usize)| {
                let one = &tree.list[goal.0];
                !journal.progress.has(&one.id, &one.criteria[goal.1].name)
            };
            let mut wanted = Vec::new();
            for (place, deed) in deeds.iter().enumerate() {
                if let Deed::Gained(items) = deed {
                    let goals = items.iter().flat_map(|item| tree.goals_of_item(*item));
                    reached.extend(goals.copied().filter(open));
                }
                let goals = match deed {
                    Deed::Stock(_) => &tree.about_items,
                    _ => trigger(deed).map_or(&[][..], |name| tree.goals(name)),
                };
                wanted.extend(
                    goals
                        .iter()
                        .filter(|goal| open(goal))
                        .map(|goal| (*goal, place)),
                );
            }
            (wanted, journal.seen.gear.clone())
        });
        let Some((wanted, gear)) = sorted else {
            return Ok(());
        };
        if !wanted.is_empty()
            && let Some(player) = self.players.snapshot_of(uuid)?
        {
            let fulfilled = self.judge(&tree, &wanted, &deeds, &gear, &player).await?;
            reached.extend(fulfilled);
        }
        for goal in reached {
            self.award(uuid, &tree, goal).await?;
        }
        Ok(())
    }

    async fn judge(
        &self,
        tree: &Tree,
        wanted: &[((usize, usize), usize)],
        deeds: &[Deed],
        gear: &BTreeMap<&'static str, ItemStack>,
        player: &crate::players::PlayerSnapshot,
    ) -> Result<Vec<(usize, usize)>> {
        let (Some(items), Some(blocks), Some(data), Some(world)) = (
            &self.items,
            &self.blocks,
            &self.data,
            self.world_in(player.dimension),
        ) else {
            return Ok(Vec::new());
        };
        let mut known: HashMap<[i32; 3], Option<StateId>> = HashMap::new();
        for _ in 0..ROUNDS {
            let (fulfilled, missing) = {
                let missing = RefCell::new(BTreeSet::new());
                let judge = Judge {
                    items,
                    tag: &|registry, tag| self.names_in(registry, tag),
                    block: &|at| match known.get(&at) {
                        Some(id) => id.and_then(|id| blocks.state(id).ok()),
                        None => {
                            missing.borrow_mut().insert(at);
                            None
                        }
                    },
                    biome: &|at| {
                        let biome = data.biome_name(world.biome_in(at));
                        biome.map(str::to_owned)
                    },
                    structures: &|at| world.structures_at(at),
                    dimension: player.dimension,
                    player: player.position.xyz,
                    gear,
                };
                let fulfilled: Vec<_> = wanted
                    .iter()
                    .filter(|(goal, deed)| {
                        meets(&judge, &tree.criterion(*goal).conditions, &deeds[*deed])
                    })
                    .map(|(goal, _)| *goal)
                    .collect();
                (fulfilled, missing.into_inner())
            };
            if missing.is_empty() {
                return Ok(fulfilled);
            }
            for at in missing {
                let id = match world.read_blocks(vec![at]).await {
                    Ok(ids) => ids.first().copied().map(StateId),
                    // Above or below the world there is nothing.
                    Err(_) if !*self.shutdown.borrow() => None,
                    Err(error) => return Err(error),
                };
                known.insert(at, id);
            }
        }
        Ok(Vec::new())
    }

    async fn count(&self, uuid: Uuid, kind: &str, name: &str, amount: i32) -> Result<()> {
        if amount > 0 && !frequent(name) && self.paper_wants("player_statistic") {
            let known = self.players.journals.with(uuid, |journal| {
                (journal.session, journal.amount(kind, name))
            });
            if let Some((session, before)) = known {
                let event = json!({
                    "kind": kind, "name": name,
                    "before": before, "after": before.saturating_add(amount),
                });
                let verdict = self.paper_decides(uuid, session, "player_statistic", event);
                if verdict.await.cancelled {
                    return Ok(());
                }
            }
        }
        let counted = self.players.journals.with(uuid, |journal| {
            journal.count(kind, name, amount);
            journal.name.clone()
        });
        let Some(player) = counted.filter(|_| amount > 0) else {
            return Ok(());
        };
        let criterion = statistic_criterion(kind, name);
        self.change_board(|board| {
            if board.follows(&criterion) {
                board.add(&player, &criterion, amount)?;
            }
            Ok(())
        })
    }

    /// The statistics behind a deed, and the recipes that it teaches.
    fn tally(&self, deed: &Deed) -> Result<Tallied> {
        const CUSTOM: &str = "minecraft:custom";
        let mut recipes = Vec::new();
        let counts = RefCell::new(Vec::new());
        let count = |kind: &str, name: &str, amount: i32| {
            let entry = (kind.to_owned(), name.to_owned(), amount);
            counts.borrow_mut().push(entry);
        };
        let custom = |name: &str, amount| count(CUSTOM, &format!("minecraft:{name}"), amount);
        let item = |kind: &str, stack: &ItemStack, amount: i32| -> Result<()> {
            let items = self.items.as_ref().ok_or("Items are unavailable")?;
            count(kind, &items.item(stack.item())?.key, amount);
            Ok(())
        };
        // Damage is counted in tenths.
        let tenths = |harm: f32| (harm * 10.0).round() as i32;
        match deed {
            Deed::Count(kind, name, amount) => count(kind, name, *amount),
            Deed::Made(made) => {
                let count = u32::from(made.output.count()) * made.times;
                item("minecraft:crafted", &made.output, count as i32)?;
                if !made.special {
                    recipes.push(made.recipe.clone());
                }
            }
            Deed::Smelted {
                recipes: used,
                output,
                count,
            } => {
                item("minecraft:crafted", output, *count as i32)?;
                recipes.extend(used.iter().cloned());
            }
            Deed::Enchanted { .. } => custom("enchant_item", 1),
            Deed::Placed { item: stack, .. }
            | Deed::UsedOn { item: stack, .. }
            | Deed::Consumed(stack) => item("minecraft:used", stack, 1)?,
            Deed::Mined { block, tool, .. } => {
                count("minecraft:mined", block, 1);
                if let Some(tool) = tool
                    && let Some(items) = &self.items
                    && items
                        .effective_component(tool, "minecraft:max_damage")?
                        .is_some()
                {
                    item("minecraft:used", tool, 1)?;
                }
            }
            Deed::Bred { .. } => custom("animals_bred", 1),
            Deed::Traded { .. } => custom("traded_with_villager", 1),
            Deed::Hurt { blow, .. } => custom("damage_dealt", tenths(blow.taken)),
            Deed::Harmed(blow) if blow.blocked => {
                custom("damage_blocked_by_shield", tenths(blow.dealt));
            }
            Deed::Harmed(blow) => custom("damage_taken", tenths(blow.taken)),
            Deed::Killed { victim, .. } => {
                let player = victim.kind == "minecraft:player";
                custom(if player { "player_kills" } else { "mob_kills" }, 1);
                count("minecraft:killed", &victim.kind, 1);
            }
            Deed::Died(by) => {
                custom("deaths", 1);
                custom("time_since_death", i32::MIN);
                custom("time_since_rest", i32::MIN);
                if let Some(by) = by {
                    count("minecraft:killed_by", &by.kind, 1);
                }
            }
            Deed::Slept => custom("time_since_rest", i32::MIN),
            Deed::Fished { caught, .. } => {
                let fish = self.names_in("item", "minecraft:fishes");
                let items = self.items.as_ref().ok_or("Items are unavailable")?;
                for stack in caught {
                    if fish.contains(&items.item(stack.item())?.key) {
                        custom("fish_caught", 1);
                    }
                }
            }
            _ => {}
        }
        Ok((counts.into_inner(), recipes))
    }

    /// Marks a criterion as reached. Gives the rewards if it was the last one.
    pub(crate) fn award<'a>(
        &'a self,
        uuid: Uuid,
        tree: &'a Tree,
        goal: (usize, usize),
    ) -> Work<'a, bool> {
        Box::pin(async move {
            let (index, one) = (goal.0, &tree.list[goal.0]);
            let criterion = &one.criteria[goal.1].name;
            if self.paper_wants("player_criterion") {
                let session = self.players.journals.with(uuid, |journal| {
                    let reached = journal.progress.reached(&one.id);
                    let new = !reached.is_some_and(|names| names.contains_key(criterion));
                    new.then_some(journal.session)
                });
                let Some(session) = session.flatten() else {
                    return Ok(false);
                };
                let event = json!({"advancement": one.id, "criterion": criterion});
                let verdict = self.paper_decides(uuid, session, "player_criterion", event);
                if verdict.await.cancelled {
                    return Ok(false);
                }
            }
            let news = self.players.journals.with(uuid, |journal| {
                let before = tree.done(index, &journal.progress);
                if !journal.progress.reach(&one.id, criterion, now()) {
                    return None;
                }
                let done = !before && tree.done(index, &journal.progress);
                journal.dirty = true;
                journal.changed.insert(index);
                if done {
                    journal.roots.insert(tree.root(index));
                }
                Some((done, journal.name.clone(), journal.session))
            });
            let Some((done, name, session)) = news.flatten() else {
                return Ok(false);
            };
            if done {
                self.reward(uuid, one).await?;
                self.announce((uuid, session), tree, index, &name).await?;
            }
            Ok(true)
        })
    }

    async fn reward(&self, uuid: Uuid, one: &Advancement) -> Result<()> {
        let rewards = &one.rewards;
        let lists = |key: &str| {
            let list = rewards[key].as_array().into_iter().flatten();
            list.filter_map(Value::as_str)
        };
        if let Some(points) = rewards["experience"].as_i64().filter(|points| *points != 0) {
            let points = i32::try_from(points)?;
            self.players.journals.with(uuid, |journal| {
                journal.points = journal.points.saturating_add(points);
            });
        }
        let recipes: Vec<_> = lists("recipes").map(named).collect();
        self.unlock_recipes(uuid, recipes.iter().map(String::as_str))
            .await?;
        let mut lines: Vec<Vec<&str>> = lists("loot")
            .map(|table| vec!["loot", "give", "@s", "loot", table])
            .collect();
        lines.extend(
            rewards["function"]
                .as_str()
                .map(|name| vec!["function", name]),
        );
        for line in lines {
            if let Err(error) = self.run_as(uuid, &line).await {
                if crate::managed_tasks::is_cancelled(error.as_ref()) {
                    return Err(error);
                }
                tracing::warn!(advancement = %one.id, %error, "A reward could not be given");
            }
        }
        Ok(())
    }

    async fn announce(
        &self,
        (uuid, session): (Uuid, i32),
        tree: &Tree,
        index: usize,
        name: &str,
    ) -> Result<()> {
        let one = &tree.list[index];
        let shown = one.display.as_ref().filter(|display| {
            display.announces && self.players.rules.enabled(Rule::ShowAdvancementMessages)
        });
        let mut line = shown.map(|display| {
            let kind = match display.frame {
                Frame::Task => "task",
                Frame::Goal => "goal",
                Frame::Challenge => "challenge",
            };
            json!({
                "translate": format!("chat.type.advancement.{kind}"),
                "with": [self.players.name_text(uuid, name), tree.name(index)],
            })
        });
        let event = json!({"advancement": one.id, "message": line});
        let verdict = self
            .paper_decides(uuid, session, "player_advancement", event)
            .await;
        let changed = verdict.announcement.is_some();
        if let Some(chosen) = verdict.announcement {
            line = Some(chosen).filter(|line| !line.is_null());
        }
        let Some(line) = line else {
            return Ok(());
        };
        let words = match shown.map(|display| display.frame) {
            Some(Frame::Goal) => "has reached the goal",
            Some(Frame::Challenge) => "has completed the challenge",
            _ => "has made the advancement",
        };
        if changed {
            tracing::info!("[Chat] {}", rich_text::plain(&line));
        } else {
            tracing::info!("[Chat] {name} {words} [{}]", tree.title(index));
        }
        let line = rich_text::system_chat(&line, false)?.into();
        let news = &self.players.journals.news;
        news.lock().map_err(|_| "news poisoned")?.push(line);
        Ok(())
    }

    /// Returns how many of them were new.
    pub(crate) async fn unlock_recipes<'a>(
        &self,
        uuid: Uuid,
        recipes: impl IntoIterator<Item = &'a str>,
    ) -> Result<usize> {
        let Some(inventories) = &self.inventories else {
            return Ok(0);
        };
        let mut recipes: Vec<&str> = recipes.into_iter().collect();
        if !recipes.is_empty() && self.paper_wants("player_recipes") {
            let session = self.players.journals.with(uuid, |journal| {
                recipes.retain(|recipe| !journal.recipes.known.contains(*recipe));
                journal.session
            });
            if let Some(session) = session.filter(|_| !recipes.is_empty()) {
                let event = json!({ "recipes": recipes });
                let verdict = self
                    .paper_decides(uuid, session, "player_recipes", event)
                    .await;
                let mut place = 0;
                recipes.retain(|_| {
                    place += 1;
                    !verdict.kept.contains(&(place - 1))
                });
            }
        }
        let crafting = inventories.crafting();
        let book = &crafting.book;
        let new = self.players.journals.with(uuid, |journal| {
            let known = &mut journal.recipes;
            let new: Vec<_> = recipes
                .into_iter()
                .filter(|recipe| book.get(recipe).is_some())
                .filter(|recipe| known.known.insert((*recipe).to_owned()))
                .collect();
            known
                .fresh
                .extend(new.iter().map(|recipe| (*recipe).to_owned()));
            if !new.is_empty() {
                journal.dirty = true;
                self.players.know_recipes(uuid, &journal.recipes.known);
                let names = new.iter().map(|recipe| (*recipe).to_owned());
                journal.taught.extend(names);
            }
            new
        });
        let new = new.unwrap_or_default();
        for recipe in &new {
            let deed = Deed::Unlocked((*recipe).to_owned());
            self.players.deeds.tell(uuid, deed);
        }
        Ok(new.len())
    }

    pub(crate) fn forget_recipes<'a>(
        &self,
        uuid: Uuid,
        recipes: impl IntoIterator<Item = &'a str>,
    ) -> Result<usize> {
        let Some(inventories) = &self.inventories else {
            return Ok(0);
        };
        let gone = self.players.journals.with(uuid, |journal| {
            let known = &mut journal.recipes;
            let gone: Vec<_> = recipes
                .into_iter()
                .filter(|recipe| known.known.remove(*recipe))
                .collect();
            for recipe in &gone {
                known.fresh.remove(*recipe);
            }
            journal
                .taught
                .retain(|recipe| !gone.contains(&recipe.as_str()));
            journal.dirty |= !gone.is_empty();
            self.players.know_recipes(uuid, &journal.recipes.known);
            gone
        });
        let gone = gone.unwrap_or_default();
        if !gone.is_empty() {
            let packet = inventories
                .crafting()
                .book
                .remove_packet(gone.iter().copied());
            self.players.send_to(uuid, packet.into())?;
        }
        Ok(gone.len())
    }

    /// Tells the clients what changed since the last tick.
    /// One reward can bring dozens of recipes and further advancements, so
    /// everything of a tick goes out together.
    fn show_progress(&self) -> Result<()> {
        let tree = self.players.journals.tree();
        let lines = &self.players.journals.news;
        let lines = std::mem::take(&mut *lines.lock().map_err(|_| "news poisoned")?);
        if !lines.is_empty() {
            let players = self.players.snapshots()?;
            let batches = players
                .iter()
                .map(|player| (player.uuid, player.id, lines.clone()));
            self.players.dispatch_batches(batches.collect())?;
        }
        let book = self.inventories.as_ref().map(|all| all.crafting());
        let mut packets: Vec<(Uuid, i32, Vec<Bytes>)> = Vec::new();
        for (uuid, journal) in self.players.journals.all().iter_mut() {
            let mut batch = Vec::new();
            let taught = std::mem::take(&mut journal.taught);
            if let Some(crafting) = &book
                && !taught.is_empty()
            {
                let book = &crafting.book;
                let shown = taught.iter().map(|recipe| {
                    let toast = book.get(recipe).is_some_and(|recipe| recipe.notifies);
                    (recipe.as_str(), 2 | u8::from(toast))
                });
                batch.push(book.add_packet(shown, false).into());
            }
            self.progress_packet(&tree, journal, &mut batch);
            if !batch.is_empty() {
                packets.push((*uuid, journal.session, batch));
            }
        }
        self.players.dispatch_batches(packets)?;
        Ok(())
    }

    async fn pay_points(&self) -> Result<()> {
        let Some(inventories) = &self.inventories else {
            return Ok(());
        };
        let mut due = Vec::new();
        for (uuid, journal) in self.players.journals.all().iter_mut() {
            let points = std::mem::take(&mut journal.points);
            if points != 0 {
                due.push((*uuid, journal.session, points));
            }
        }
        for (uuid, id, points) in due {
            let paid = inventories.experience_command(uuid, id, "add", false, points);
            if let Err(error) = paid.await {
                tracing::debug!(%uuid, %error, "Experience of an advancement was lost");
            }
        }
        Ok(())
    }

    fn progress_packet(&self, tree: &Tree, journal: &mut Journal, batch: &mut Vec<Bytes>) {
        let reset = !journal.greeted;
        if reset {
            journal.greeted = true;
            journal.visible.clear();
            let ids = journal.progress.ids();
            journal.changed = ids.filter_map(|id| tree.find(id)).collect();
            let tops = tree.list.iter().enumerate();
            let tops = tops.filter(|(_, one)| one.parent.is_none());
            journal.roots = tops.map(|(index, _)| index).collect();
        } else if journal.changed.is_empty() && journal.roots.is_empty() {
            return;
        }
        let (mut add, mut gone) = (BTreeSet::new(), Vec::new());
        for root in std::mem::take(&mut journal.roots) {
            let now = tree.visible(root, &journal.progress);
            let before = journal.visible.remove(&root).unwrap_or_default();
            gone.extend(
                before
                    .difference(&now)
                    .map(|index| tree.list[*index].id.as_str()),
            );
            add.extend(now.difference(&before));
            journal.visible.insert(root, now);
        }
        let started = |index: &usize| journal.progress.reached(&tree.list[*index].id).is_some();
        let mut changed = std::mem::take(&mut journal.changed);
        changed.extend(add.iter().filter(|index| started(index)));
        changed.retain(|index| {
            let tab = journal.visible.get(&tree.root(*index));
            tab.is_some_and(|tab| tab.contains(index))
        });
        if reset || !add.is_empty() || !gone.is_empty() || !changed.is_empty() {
            let packet = tree.packet(reset, &add, &gone, &changed, &journal.progress, true);
            batch.push(packet.into());
        }
    }

    /// The packets of the recipe book and the advancement screen.
    pub(crate) fn journal_packet(&self, uuid: Uuid, id: i32, mut body: &[u8]) -> Result<()> {
        let bit = |body: &mut &[u8]| -> Result<bool> {
            let (first, rest) = body.split_first().ok_or("Packet is too short")?;
            *body = rest;
            Ok(*first != 0)
        };
        match id {
            47 => {
                let kind = usize::try_from(get_varint(&mut body)?)?;
                let settings = [bit(&mut body)?, bit(&mut body)?];
                if kind >= 4 || !body.is_empty() {
                    return Err("Invalid recipe book settings".into());
                }
                self.players.journals.with(uuid, |journal| {
                    journal.recipes.settings[kind * 2..][..2].copy_from_slice(&settings);
                    journal.dirty = true;
                });
            }
            48 => {
                let page = get_varint(&mut body)?;
                let inventories = self.inventories.as_ref().ok_or("Inventory unavailable")?;
                if let Some(recipe) = inventories.crafting().book.page(page) {
                    self.players.journals.with(uuid, |journal| {
                        journal.dirty |= journal.recipes.fresh.remove(recipe);
                    });
                }
            }
            51 => {
                if get_varint(&mut body)? != 0 {
                    return Ok(());
                }
                let tab = zerqon_protocol::codec::get_string(&mut body, 32_767)?;
                let tree = self.players.journals.tree();
                let known = tree.find(tab).map(|index| &tree.list[index]);
                let shown = known.is_some_and(|one| one.parent.is_none() && one.display.is_some());
                let mut packet = vec![87, u8::from(shown)];
                if shown {
                    put_string(tab, &mut packet);
                }
                self.players.send_to(uuid, packet.into())?;
            }
            _ => return Err("Not a packet of the journal".into()),
        }
        Ok(())
    }

    /// The answer to the statistics screen.
    pub(crate) fn tell_counts(&self, uuid: Uuid) -> Result<()> {
        let packet = self.players.journals.with(uuid, |journal| {
            journal.counts_packet(|kind, name| self.count_number(kind, name))
        });
        if let Some(packet) = packet {
            self.players.send_to(uuid, packet.into())?;
        }
        Ok(())
    }

    /// The numbers that clients know a statistic by.
    pub(crate) fn count_number(&self, kind: &str, name: &str) -> Option<(i32, i32)> {
        let kind = KINDS
            .iter()
            .position(|known| Some(*known) == kind.strip_prefix("minecraft:"))?;
        let data = self.data.as_ref()?;
        let id = match KINDS[kind] {
            "custom" => {
                let name = name.strip_prefix("minecraft:")?;
                CUSTOM.iter().position(|known| *known == name)? as i32
            }
            "mined" => data.block_type(name)?,
            "killed" | "killed_by" => data.entity_type(name)?,
            _ => self.items.as_ref()?.item_id(name)?.0 as i32,
        };
        Some((kind as i32, id))
    }

    /// Sets a statistic without telling plugins about it.
    pub(crate) fn set_statistic(
        &self,
        uuid: Uuid,
        kind: &str,
        name: &str,
        value: i32,
    ) -> Result<()> {
        let name_of = self.players.journals.with(uuid, |journal| {
            let before = journal.amount(kind, name);
            journal.count(kind, name, value.saturating_sub(before));
            journal.name.clone()
        });
        let Some(player) = name_of else {
            return Ok(());
        };
        let criterion = statistic_criterion(kind, name);
        self.change_board(|board| {
            if board.follows(&criterion) {
                board.put(&player, &criterion, value)?;
            }
            Ok(())
        })
    }

    /// Advancements that a plugin made. With `persist` they stay in a data pack.
    pub(crate) async fn add_advancements(
        &self,
        entries: BTreeMap<String, Value>,
        persist: bool,
    ) -> Result<()> {
        if persist {
            let mut files = vec![(
                "pack.mcmeta".to_owned(),
                json!({"pack": {
                    "description": "Advancements of plugins", "min_format": 121, "max_format": 121,
                }}),
            )];
            for (id, value) in &entries {
                files.push((plugin_file(id)?, value.clone()));
            }
            let root = self.plugin_pack()?;
            tokio::task::spawn_blocking(move || -> Result<()> {
                for (name, value) in files {
                    let path = root.join(name);
                    std::fs::create_dir_all(path.parent().ok_or("No folder")?)?;
                    std::fs::write(path, serde_json::to_vec_pretty(&value)?)?;
                }
                Ok(())
            })
            .await??;
        }
        let plugins = &self.players.journals.plugins;
        plugins
            .lock()
            .map_err(|_| "plugins poisoned")?
            .extend(entries);
        self.reload_advancements()?;
        // Clients must know the new ones before a player reaches them.
        self.show_progress()
    }

    /// As in the original, it goes when data packs are read the next time.
    pub(crate) async fn drop_advancement(&self, id: &str) -> Result<()> {
        let path = self.plugin_pack()?.join(plugin_file(id)?);
        let plugins = &self.players.journals.plugins;
        plugins.lock().map_err(|_| "plugins poisoned")?.remove(id);
        match tokio::fs::remove_file(path).await {
            Err(error) if error.kind() != std::io::ErrorKind::NotFound => Err(error.into()),
            _ => Ok(()),
        }
    }

    fn plugin_pack(&self) -> Result<std::path::PathBuf> {
        let world = self.world.as_ref().ok_or("World unavailable")?;
        Ok(world.storage().root().join("datapacks").join("bukkit"))
    }

    /// The journal of somebody who may be away.
    pub(crate) async fn any_journal<T: Send + 'static>(
        &self,
        uuid: Uuid,
        read: impl FnOnce(&Journal) -> T + Clone + Send + 'static,
    ) -> Result<T> {
        let look = read.clone();
        if let Some(found) = self.players.journals.with(uuid, |journal| look(journal)) {
            return Ok(found);
        }
        let world = self.world.as_ref().ok_or("World unavailable")?;
        let root = world.storage().root().to_owned();
        tokio::task::spawn_blocking(move || Ok(read(&Journal::open(&root, uuid)?))).await?
    }

    /// Grants or revokes advancements. Returns for how many something changed.
    pub(crate) async fn change_progress(
        &self,
        uuid: Uuid,
        tree: &Tree,
        chosen: &BTreeSet<usize>,
        criterion: Option<&str>,
        grant: bool,
    ) -> Result<usize> {
        let mut count = 0;
        for index in chosen {
            let one = &tree.list[*index];
            let places = (0..one.criteria.len())
                .filter(|place| criterion.is_none_or(|name| one.criteria[*place].name == name));
            let mut news = false;
            if grant {
                let held = self
                    .players
                    .journals
                    .with(uuid, |journal| tree.done(*index, &journal.progress));
                if held != Some(false) {
                    continue;
                }
                for place in places {
                    news |= self.award(uuid, tree, (*index, place)).await?;
                }
            } else {
                self.players.journals.with(uuid, |journal| {
                    for place in places {
                        news |= journal.progress.lose(&one.id, &one.criteria[place].name);
                    }
                    if news {
                        journal.dirty = true;
                        journal.changed.insert(*index);
                        journal.roots.insert(tree.root(*index));
                    }
                });
            }
            count += usize::from(news);
        }
        Ok(count)
    }
}

/// The advancements that belong to a word of `/advancement`.
pub(crate) fn chosen(tree: &Tree, index: usize, reach: Reach) -> BTreeSet<usize> {
    let mut found = BTreeSet::from([index]);
    if matches!(reach, Reach::Until | Reach::Through) {
        let mut at = index;
        while let Some(parent) = tree.list[at].parent {
            found.insert(parent);
            at = parent;
        }
    }
    if matches!(reach, Reach::From | Reach::Through) {
        let mut open = vec![index];
        while let Some(at) = open.pop() {
            found.insert(at);
            open.extend(&tree.list[at].children);
        }
    }
    found
}

/// Finds what is new in the inventory since the last look.
fn look_at_stock(
    journal: &mut Journal,
    slots: Vec<zerqon_inventory::Slot>,
    selected: u8,
) -> Vec<Deed> {
    let seen = &mut journal.seen;
    let held = usize::from(selected);
    let places = [
        ("mainhand", held),
        ("offhand", 40),
        ("feet", 36),
        ("legs", 37),
        ("chest", 38),
        ("head", 39),
    ];
    seen.gear = places
        .into_iter()
        .filter_map(|(name, slot)| Some((name, slots.get(slot)?.clone()?)))
        .collect();
    if seen.stock.as_ref() == Some(&slots) {
        return Vec::new();
    }
    let before = seen.stock.take().unwrap_or_default();
    let changed = slots.iter().enumerate().filter_map(|(slot, stack)| {
        let stack = stack.as_ref()?;
        (before.get(slot) != Some(&Some(stack.clone()))).then_some(stack.item())
    });
    let gained: BTreeSet<_> = changed.collect();
    let all = slots.iter().flatten().cloned().collect();
    seen.stock = Some(slots);
    vec![Deed::Gained(gained.into_iter().collect()), Deed::Stock(all)]
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_condition_of_the_game_is_known_by_its_name() {
        let stick = zerqon_inventory::ItemDef {
            id: zerqon_inventory::ItemId(1),
            key: "minecraft:stick".into(),
            max_stack: 64,
            max_damage: None,
        };
        let items = zerqon_inventory::ItemCatalog::from_definitions(vec![stick], Vec::new());
        let tree = Tree::load(&items.unwrap(), &|_| Vec::new(), &BTreeMap::new());
        let mut seen = 0;
        for criterion in tree.list.iter().flat_map(|one| &one.criteria) {
            let known = conditions(&criterion.trigger);
            let Some(wanted) = criterion.conditions.as_object() else {
                continue;
            };
            for key in wanted.keys().filter(|key| *key != "player") {
                // The rest belongs to parts of the game that are still missing.
                if !known.is_empty() {
                    assert!(
                        known.contains(&key.as_str()),
                        "{}: {key}",
                        criterion.trigger
                    );
                    seen += 1;
                }
            }
        }
        assert!(seen > 3700, "{seen}");
    }
}
