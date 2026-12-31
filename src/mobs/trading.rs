//! Villagers at work: they look for a workplace, learn a trade, fill their
//! stock and sell to players.
use super::*;
use crate::{loot, player_store};
use serde_json::Value;
use std::sync::OnceLock;
use zerqon_entities::{Offer, Trade};
use zerqon_inventory::{ComponentValue, Deal, ItemCatalog, ItemStack, Market, PotionContents};

#[derive(serde::Deserialize)]
struct Goods {
    sets: HashMap<String, (usize, Vec<String>)>,
    trades: HashMap<String, Value>,
}

fn goods() -> &'static Goods {
    static GOODS: OnceLock<Goods> = OnceLock::new();
    GOODS.get_or_init(|| {
        serde_json::from_str(include_str!("../assets/trades-26.3.json")).expect("embedded trades")
    })
}

/// By their numbers in the registries.
const CRAFTS: [&str; 15] = [
    "none",
    "armorer",
    "butcher",
    "cartographer",
    "cleric",
    "farmer",
    "fisherman",
    "fletcher",
    "leatherworker",
    "librarian",
    "mason",
    "nitwit",
    "shepherd",
    "toolsmith",
    "weaponsmith",
];
const HOMES: [&str; 7] = [
    "desert", "jungle", "plains", "savanna", "snow", "swamp", "taiga",
];
const NITWIT: u8 = 11;

pub(crate) fn craft_number(name: &str) -> Option<u8> {
    let name = name.trim_start_matches("minecraft:");
    let index = CRAFTS.iter().position(|craft| *craft == name)?;
    Some(index as u8)
}

/// The profession that a block teaches.
fn craft_of(block: &str) -> Option<u8> {
    Some(match block.strip_prefix("minecraft:")? {
        "blast_furnace" => 1,
        "smoker" => 2,
        "cartography_table" => 3,
        "brewing_stand" => 4,
        "composter" => 5,
        "barrel" => 6,
        "fletching_table" => 7,
        "cauldron" | "water_cauldron" | "lava_cauldron" | "powder_snow_cauldron" => 8,
        "lectern" => 9,
        "stonecutter" => 10,
        "loom" => 12,
        "smithing_table" => 13,
        "grindstone" => 14,
        _ => return None,
    })
}

/// What happened at the counters since the last tick.
#[derive(Clone, Debug)]
pub(crate) enum ShopNews {
    Sold {
        by: Uuid,
        visit: u64,
        lines: Vec<usize>,
    },
    Closed {
        visit: u64,
    },
}

/// Which windows may sell, and what they sold. Transactions of inventories
/// look here, since they do not hold the lock of the mobs.
#[derive(Debug, Default)]
pub(crate) struct Stalls {
    /// The visit that each trader serves.
    serving: BTreeMap<i32, u64>,
    /// Sales that are on their way to the disk.
    paying: BTreeMap<i32, usize>,
    news: Vec<(i32, ShopNews)>,
    visits: u64,
}

impl Stalls {
    pub(crate) fn tell(&mut self, trader: i32, news: ShopNews) {
        self.news.push((trader, news));
    }

    /// Whether this window may sell. After it `paid` must follow.
    pub(crate) fn pay(&mut self, trader: i32, visit: u64) -> bool {
        let serves = self.serving.get(&trader) == Some(&visit);
        if serves {
            *self.paying.entry(trader).or_default() += 1;
        }
        serves
    }

    /// The end of a sale, with its lines if it came about.
    pub(crate) fn paid(&mut self, trader: i32, sale: Option<ShopNews>) {
        if let Some(count) = self.paying.get_mut(&trader) {
            *count -= 1;
            if *count == 0 {
                self.paying.remove(&trader);
            }
        }
        self.news.extend(sale.map(|sale| (trader, sale)));
    }

    /// Begins to serve somebody, unless a sale is still under way.
    fn serve(&mut self, trader: i32) -> Option<u64> {
        if self.paying.contains_key(&trader) {
            return None;
        }
        self.visits += 1;
        self.serving.insert(trader, self.visits);
        Some(self.visits)
    }

    fn close(&mut self, trader: i32) {
        self.serving.remove(&trader);
    }

    fn take(&mut self, ours: impl Fn(i32) -> bool) -> Vec<(i32, ShopNews)> {
        // Nobody asks for the news of traders that are gone.
        let extra = self.news.len().saturating_sub(4096);
        self.news.drain(..extra);
        self.news
            .extract_if(.., |(trader, _)| ours(*trader))
            .collect()
    }
}

struct Visit {
    who: Uuid,
    session: i32,
    number: u64,
    /// The sales that the trader already knows of.
    trades: u64,
}

/// A window to open or to fill again, or to close without goods.
pub(crate) struct Counter {
    pub player: Uuid,
    pub session: i32,
    pub goods: Option<Market>,
}

#[derive(Default)]
pub(super) struct Shops {
    /// Who trades with which mob.
    open: BTreeMap<i32, Visit>,
    /// Villagers that shake their heads, and until when.
    sulking: BTreeMap<i32, u64>,
    turn: usize,
    /// What the next tick has to do.
    late: Business,
}

fn stored(stack: &ItemStack, items: &ItemCatalog) -> Result<String> {
    let stack = player_store::encode_stack(&Some(stack.clone()), items)?;
    Ok(serde_json::to_string(&stack)?)
}

fn restored(text: &str, items: &ItemCatalog) -> Result<ItemStack> {
    let stack = player_store::decode_stack(serde_json::from_str(text)?, items)?;
    Ok(stack.ok_or("A trade has an empty item")?)
}

fn plain(value: &Value, items: &ItemCatalog) -> Result<ItemStack> {
    let id = value[0]
        .as_str()
        .and_then(|name| items.item_id(name))
        .ok_or("A trade names an unknown item")?;
    let count = value[1].as_u64().unwrap_or(1).clamp(1, 64) as u8;
    let stack = ItemStack::new(id, count, Default::default())?;
    let Some(potion) = value[2].as_str() else {
        return Ok(stack);
    };
    let potion = crate::player_data::POTION_NAMES
        .iter()
        .position(|name| *name == potion)
        .ok_or("A trade names an unknown potion")?;
    let contents = PotionContents {
        potion: Some(potion as u8),
        color: None,
        effects: Vec::new(),
        custom_name: None,
    };
    Ok(items.with_component(&stack, ComponentValue::PotionContents(contents))?)
}

/// One line for the window, or nothing if this villager does not offer it.
fn offer(
    name: &str,
    home: Option<u8>,
    items: &ItemCatalog,
    dice: &mut loot::Dice,
) -> Result<Option<Offer>> {
    let trade = goods().trades.get(name).ok_or("Unknown trade")?;
    if let Some(homes) = trade["homes"].as_array() {
        let own = home.and_then(|home| HOMES.get(usize::from(home)));
        let lives = |place: &Value| {
            let place = place
                .as_str()
                .and_then(|name| name.strip_prefix("minecraft:"));
            place.is_some() && place == own.copied()
        };
        if !homes.iter().any(lives) {
            return Ok(None);
        }
    }
    let changes: Vec<_> = trade["change"].as_array().into_iter().flatten().collect();
    let Some((gives, extra)) =
        loot::adjusted(items, &plain(&trade["gives"], items)?, &changes, dice)?
    else {
        return Ok(None);
    };
    let mut extra = extra;
    if let Some(double) = trade["double"].as_array()
        && items
            .enchantments_on(&gives)
            .iter()
            .any(|(name, _)| double.iter().any(|one| one == name.as_str()))
    {
        extra *= 2;
    }
    let price = trade["wants"][1].as_u64().unwrap_or(1) + u64::from(extra);
    if price == 0 {
        return Ok(None);
    }
    let also = &trade["also"];
    let number = |key: &str| trade[key].as_u64().unwrap_or(0).min(1000) as u16;
    Ok(Some(Offer {
        wants: stored(&plain(&trade["wants"], items)?.with_count(1)?, items)?,
        price: price.min(64) as u8,
        also: (!also.is_null())
            .then(|| stored(&plain(also, items)?.with_count(1)?, items))
            .transpose()?,
        also_count: also[1].as_u64().unwrap_or(0).min(64) as u8,
        gives: stored(&gives, items)?,
        uses: 0,
        max_uses: number("uses").max(1),
        xp: number("xp"),
        discount: number("rate"),
        demand: 0,
    }))
}

/// Adds what a set of trades has for its number of lines.
fn stock(
    set: &str,
    trade: &mut Trade,
    home: Option<u8>,
    items: &ItemCatalog,
    dice: &mut loot::Dice,
) -> Result<()> {
    let Some((amount, names)) = goods().sets.get(set) else {
        return Ok(());
    };
    let mut names: Vec<_> = names.iter().collect();
    let mut found = 0;
    while found < *amount && !names.is_empty() {
        let name = names.swap_remove(dice.below(names.len() as u32) as usize);
        if let Some(offer) = offer(name, home, items, dice)? {
            trade.offers.push(offer);
            found += 1;
        }
    }
    Ok(())
}

/// Teaches the next level and brings its goods.
fn learn(trade: &mut Trade, items: &ItemCatalog, dice: &mut loot::Dice) -> Result<()> {
    let craft = CRAFTS
        .get(usize::from(trade.craft))
        .ok_or("Unknown craft")?;
    let set = format!("{craft}/level_{}", trade.level.max(1));
    stock(&set, trade, Some(trade.home), items, dice)
}

fn market(mob: &Mob, player: Uuid, items: &ItemCatalog) -> Result<Option<Market>> {
    let Some(trade) = &mob.extra.trade else {
        return Ok(None);
    };
    let fixed = mob.kind == MobKind::WanderingTrader;
    let reputation = if fixed { 0 } else { trade.reputation(player) };
    let deals = trade
        .offers
        .iter()
        .map(|offer| {
            let rate = f32::from(offer.discount) / 1000.0;
            Ok(Deal {
                wants: restored(&offer.wants, items)?.with_count(offer.price)?,
                also: offer
                    .also
                    .as_ref()
                    .map(|also| -> Result<_> {
                        Ok(restored(also, items)?.with_count(offer.also_count)?)
                    })
                    .transpose()?,
                gives: restored(&offer.gives, items)?,
                uses: offer.uses,
                max_uses: offer.max_uses,
                xp: offer.xp,
                rate,
                special: -((reputation as f32 * rate).floor() as i32),
                demand: offer.demand.into(),
            })
        })
        .collect::<Result<Vec<_>>>()?;
    Ok(Some(Market {
        trader: mob.id,
        deals,
        level: trade.level.max(1),
        xp: trade.xp,
        progress: !fixed,
        restocks: !fixed,
        ..Market::default()
    }))
}

/// Fills the stock twice a day, as far as the day allows.
fn refill(trade: &mut Trade, now: u64) -> bool {
    let day = |time: u64| time / 24_000;
    if trade.restocked != 0 && (now > trade.restocked + 12_000 || day(now) > day(trade.restocked)) {
        for _ in trade.restocks..2 {
            trade.restock(now);
        }
        for (_, value) in &mut trade.gossip {
            // Being healed is never forgotten, all else is with time.
            *value = match *value {
                101.. => *value - 1,
                100 => 100,
                1..=99 => (*value - 2).max(0),
                _ => (*value + 20).min(0),
            };
        }
        trade.gossip.retain(|(_, value)| *value != 0);
        trade.restocks = 0;
    }
    let allowed = trade.restocks == 0 || trade.restocks < 2 && now > trade.restocked + 2400;
    if allowed && trade.offers.iter().any(|offer| offer.uses > 0) {
        trade.restock(now);
        return true;
    }
    false
}

fn near(position: [f64; 3], place: [i32; 3], reach: f64) -> bool {
    (0..3).all(|axis| (f64::from(place[axis]) + 0.5 - position[axis]).abs() <= reach)
}

impl ChunkView {
    fn craft_at(&self, [x, y, z]: [i32; 3]) -> Option<u8> {
        let chunk = self.chunks.get(&(x.div_euclid(16), z.div_euclid(16)))?;
        let id = chunk.get_block(x.rem_euclid(16) as u8, y, z.rem_euclid(16) as u8)?;
        craft_of(self.blocks.state(zerqon_blocks::StateId(id)).ok()?.key())
    }

    /// The nearest free workplace, of one craft if it is known.
    fn workplace(
        &self,
        around: [f64; 3],
        craft: u8,
        taken: &std::collections::HashSet<[i32; 3]>,
    ) -> Option<([i32; 3], u8)> {
        let [x, y, z] = around.map(|axis| axis.floor() as i32);
        let mut best: Option<(i32, [i32; 3], u8)> = None;
        for dx in -16_i32..=16 {
            for dz in -16_i32..=16 {
                for dy in -4_i32..=4 {
                    let far = dx * dx + dy * dy + dz * dz;
                    if best.is_some_and(|(least, ..)| far >= least) {
                        continue;
                    }
                    let place = [x + dx, y + dy, z + dz];
                    if let Some(found) = self.craft_at(place)
                        && (craft == 0 || craft == found)
                        && !taken.contains(&place)
                    {
                        best = Some((far, place, found));
                    }
                }
            }
        }
        best.map(|(_, place, craft)| (place, craft))
    }
}

/// What a look at the villagers led to.
#[derive(Default)]
pub(crate) struct Business {
    pub counters: Vec<Counter>,
    pub orbs: Vec<([f64; 3], u32)>,
    shown: Vec<(i32, Vec<Bytes>)>,
}

impl Mobs {
    /// Starts to trade with a player, or shakes the head without goods.
    pub(crate) fn open_shop(
        &self,
        uuid: Uuid,
        session: i32,
        target: i32,
        items: &ItemCatalog,
        now: u64,
    ) -> Result<Option<(Market, Value)>> {
        let mut live = self.live.lock().map_err(|_| "mob lock poisoned")?;
        // The goods must count what the last customer bought a moment ago.
        live.hear(items, &self.players)?;
        let Some(mob) = live.engine.get(target).filter(|mob| mob.alive()).cloned() else {
            return Ok(None);
        };
        if live
            .shops
            .open
            .get(&target)
            .is_some_and(|visit| visit.who != uuid)
        {
            return Ok(None);
        }
        self.players.tell(
            uuid,
            Deed::Count("minecraft:custom", "minecraft:talked_to_villager".into(), 1),
        );
        let market = market(&mob, uuid, items)?.filter(|market| !market.deals.is_empty());
        let Some(mut market) = market.filter(|_| !mob.is_baby()) else {
            live.shops.sulking.insert(target, now + 40);
            let mut packets = vec![Bytes::from(look::sulk(target, 40))];
            packets
                .extend(mob_sound(&mob, "minecraft:entity.villager.no", 1.0, 1.0).map(Bytes::from));
            drop(live);
            self.show(target, packets)?;
            return Ok(None);
        };
        let title = match &mob.extra.name {
            Some(name) => serde_json::from_str(name)?,
            None if mob.kind == MobKind::WanderingTrader => {
                serde_json::json!({"translate": "entity.minecraft.wandering_trader"})
            }
            None => {
                let craft = mob.extra.trade.as_ref().map_or(0, |trade| trade.craft);
                let craft = CRAFTS.get(usize::from(craft)).unwrap_or(&"none");
                serde_json::json!({"translate": format!("entity.minecraft.villager.{craft}")})
            }
        };
        let Some(number) = self.players.stalls().serve(target) else {
            return Ok(None);
        };
        market.visit = number;
        let visit = Visit {
            who: uuid,
            session,
            number,
            trades: 0,
        };
        live.shops.open.insert(target, visit);
        Ok(Some((market, title)))
    }

    /// Now and then a trader with two llamas comes to a player.
    pub(crate) async fn await_caravan(&self) -> Result<()> {
        let chance = {
            let mut caravan = self.caravan.lock().map_err(|_| "mob lock poisoned")?;
            caravan.0 = caravan.0.saturating_sub(1);
            if caravan.0 > 0 {
                return Ok(());
            }
            let chance = caravan.1;
            *caravan = (24_000, (chance + 25).clamp(25, 75));
            chance
        };
        let mut dice = loot::Dice::random();
        // Of those that set out only one in ten arrives.
        if dice.below(100) > chance || dice.below(10) != 0 {
            return Ok(());
        }
        if self.bring_caravan(&mut dice).await? {
            self.caravan.lock().map_err(|_| "mob lock poisoned")?.1 = 25;
        }
        Ok(())
    }

    async fn bring_caravan(&self, dice: &mut loot::Dice) -> Result<bool> {
        let players = self.players.snapshots()?;
        if players.is_empty() {
            return Ok(false);
        }
        let near = &players[dice.below(players.len() as u32) as usize];
        let [px, _, pz] = near.position.xyz.map(|axis| axis.floor() as i32);
        let view = ChunkView {
            chunks: self.world.chunk_index()?,
            blocks: Arc::clone(&self.blocks),
            daytime: true,
        };
        let mut place = |around: [i32; 2], reach: u32| {
            (0..10).find_map(|_| {
                let [x, z] = around.map(|axis| axis + dice.below(reach * 2) as i32 - reach as i32);
                let y = view.surface_y(x, z)?;
                let dry = !view.water_at(x, y, z) && !view.water_at(x, y - 1, z);
                (view.loaded_at(x, z) && dry).then_some([x, y, z])
            })
        };
        let Some(at) = place([px, pz], 48) else {
            return Ok(false);
        };
        let middle = |[x, y, z]: [i32; 3]| [f64::from(x) + 0.5, f64::from(y), f64::from(z) + 0.5];
        let llamas = [place([at[0], at[2]], 4), place([at[0], at[2]], 4)];
        let trader = self.summon(MobKind::WanderingTrader, middle(at)).await?;
        let mut led = Vec::new();
        for llama in llamas.into_iter().flatten() {
            match self.summon(MobKind::TraderLlama, middle(llama)).await {
                Ok(llama) => led.push(llama),
                Err(error) => tracing::debug!(%error, "A llama found no room"),
            }
        }
        self.tie_to_mob(led, trader).await?;
        Ok(true)
    }

    /// Sends packets about a mob to everyone who sees it.
    fn show(&self, target: i32, packets: Vec<Bytes>) -> Result<()> {
        let live = self.live.lock().map_err(|_| "mob lock poisoned")?;
        let batches = live
            .visible
            .iter()
            .filter(|(_, visible)| visible.ids.binary_search(&target).is_ok())
            .map(|((uuid, id), _)| (*uuid, *id, packets.clone()))
            .collect();
        drop(live);
        self.players.dispatch_batches(batches)?;
        Ok(())
    }

    /// Looks after everyone who trades. Called every tick.
    pub(crate) fn mind_shops(&self, items: &ItemCatalog, now: u64) -> Result<Business> {
        let customers = self.players.snapshots()?;
        let mut business;
        let mut shown;
        {
            let mut live = self.live.lock().map_err(|_| "mob lock poisoned")?;
            let live = &mut *live;
            live.hear(items, &self.players)?;
            business = std::mem::take(&mut live.shops.late);
            shown = std::mem::take(&mut business.shown);
            let gone: Vec<_> = live
                .shops
                .open
                .iter()
                .filter(|(target, visit)| {
                    let place = live.engine.get(**target).filter(|mob| mob.alive());
                    let person = customers
                        .iter()
                        .find(|player| player.uuid == visit.who && player.id == visit.session);
                    !place.zip(person).is_some_and(|(mob, player)| {
                        (0..3)
                            .map(|axis| (mob.position[axis] - player.position.xyz[axis]).powi(2))
                            .sum::<f64>()
                            <= 64.0
                    })
                })
                .map(|(target, _)| *target)
                .collect();
            for target in gone {
                if let Some(visit) = live.shops.open.remove(&target) {
                    self.players.stalls().close(target);
                    business.counters.push(Counter {
                        player: visit.who,
                        session: visit.session,
                        goods: None,
                    });
                }
            }
            live.engine.set_busy(
                live.shops
                    .open
                    .iter()
                    .filter_map(|(target, visit)| {
                        let player = customers.iter().find(|player| player.uuid == visit.who)?;
                        let [x, y, z] = player.position.xyz;
                        Some((*target, [x, y + 1.62, z]))
                    })
                    .collect(),
            );
            let calm: Vec<_> = live
                .shops
                .sulking
                .extract_if(.., |_, until| *until <= now)
                .map(|(target, _)| target)
                .collect();
            for target in calm {
                shown.push((target, vec![look::sulk(target, 0).into()]));
            }
            if now.is_multiple_of(10) && !live.engine.is_empty() {
                let view = ChunkView {
                    chunks: self.world.chunk_index()?,
                    blocks: Arc::clone(&self.blocks),
                    daytime: true,
                };
                shown.extend(live.work(&view, items, now)?);
            }
        }
        for (target, packets) in shown {
            self.show(target, packets)?;
        }
        Ok(business)
    }
}

impl LiveMobs {
    /// Takes note of all sales and closed windows so far.
    fn hear(&mut self, items: &ItemCatalog, players: &crate::players::Players) -> Result<()> {
        let news = players
            .stalls()
            .take(|trader| self.engine.get(trader).is_some());
        for (target, news) in news {
            match news {
                ShopNews::Closed { visit } => {
                    if let Some(open) = self.shops.open.get(&target)
                        && open.number == visit
                    {
                        self.shops.open.remove(&target);
                        players.stalls().close(target);
                    }
                }
                ShopNews::Sold { by, visit, lines } => {
                    if let Some(open) = self.shops.open.get_mut(&target)
                        && open.number == visit
                    {
                        open.trades += lines.len() as u64;
                    }
                    let packets = self.sell(target, by, &lines, items, players)?;
                    self.shops.late.shown.push((target, packets));
                }
            }
        }
        Ok(())
    }

    /// Books what a player bought and lets the villager learn from it.
    fn sell(
        &mut self,
        target: i32,
        by: Uuid,
        lines: &[usize],
        items: &ItemCatalog,
        players: &crate::players::Players,
    ) -> Result<Vec<Bytes>> {
        let Some(mob) = self.engine.get(target) else {
            return Ok(Vec::new());
        };
        let (kind, position, being) = (mob.kind, mob.position, Being::mob(mob));
        let mut dice = loot::Dice::random();
        let mut risen = false;
        let mut points = 0;
        if let Some(trade) = self.engine.trade_mut(target) {
            for line in lines {
                let Some(offer) = trade.offers.get_mut(*line) else {
                    continue;
                };
                offer.uses = offer.uses.saturating_add(1);
                points += 3 + dice.below(4);
                if let Ok(item) = restored(&offer.gives, items) {
                    let villager = being.clone();
                    players.deeds.tell(by, Deed::Traded { item, villager });
                }
                if kind == MobKind::Villager {
                    trade.xp = trade.xp.saturating_add(offer.xp.into());
                    trade.gossip_about(by, if trade.reputation(by) < 25 { 2 } else { 0 });
                    if trade.can_rise() {
                        trade.level += 1;
                        learn(trade, items, &mut dice)?;
                        points += 5;
                        risen = true;
                    }
                }
            }
        }
        if points > 0 {
            let [x, y, z] = position;
            self.shops.late.orbs.push(([x, y + 0.5, z], points));
        }
        if risen {
            // Regeneration for ten seconds.
            self.engine.apply_effect(target, 9, 0, 200)?;
        }
        let mob = self.engine.get(target).ok_or("Mob disappeared")?;
        if let Some(visit) = self.shops.open.get(&target).filter(|visit| visit.who == by) {
            let goods = market(mob, by, items)?.map(|goods| Market {
                visit: visit.number,
                trades: visit.trades,
                ..goods
            });
            self.shops.late.counters.push(Counter {
                player: visit.who,
                session: visit.session,
                goods,
            });
        }
        let voice = match kind {
            MobKind::WanderingTrader => "minecraft:entity.wandering_trader.yes",
            _ => "minecraft:entity.villager.yes",
        };
        let mut packets: Vec<Bytes> = Vec::new();
        packets.extend(mob_sound(mob, voice, 1.0, 1.0).map(Bytes::from));
        if risen {
            packets.extend(look::outfit(mob).map(Bytes::from));
            packets.push(entity_packets::entity_event(target, 14).into());
        }
        Ok(packets)
    }

    /// One villager after the other looks for work and does it.
    fn work(
        &mut self,
        view: &ChunkView,
        items: &ItemCatalog,
        now: u64,
    ) -> Result<Vec<(i32, Vec<Bytes>)>> {
        let mut shown = Vec::new();
        let mut taken = std::collections::HashSet::new();
        let mut workers = Vec::new();
        for mob in self.engine.entities().filter(|mob| mob.alive()) {
            let Some(trade) = &mob.extra.trade else {
                continue;
            };
            taken.extend(trade.site);
            let idle = !mob.is_baby() && trade.craft != NITWIT;
            if mob.kind.trades() && idle && !self.shops.open.contains_key(&mob.id) {
                workers.push((mob.id, mob.kind, mob.position));
            }
        }
        if workers.is_empty() {
            return Ok(shown);
        }
        self.shops.turn = self.shops.turn.wrapping_add(1);
        let searcher = workers[self.shops.turn % workers.len()].0;
        let mut dice = loot::Dice::random();
        for (id, kind, position) in workers {
            let Some(trade) = self.engine.trade_mut(id) else {
                continue;
            };
            if kind == MobKind::WanderingTrader {
                if trade.offers.is_empty() {
                    for set in ["buying", "uncommon", "common"] {
                        let set = format!("wandering_trader/{set}");
                        stock(&set, trade, None, items, &mut dice)?;
                    }
                }
                continue;
            }
            let before = trade.craft;
            if let Some(site) = trade.site {
                let loaded = view.loaded_at(site[0], site[2]);
                if loaded && view.craft_at(site) != Some(trade.craft) {
                    trade.site = None;
                    if trade.xp == 0 && trade.level <= 1 {
                        trade.craft = 0;
                        trade.offers.clear();
                    }
                }
            } else if id == searcher
                && let Some((site, craft)) = view.workplace(position, trade.craft, &taken)
            {
                taken.insert(site);
                trade.site = Some(site);
                trade.craft = craft;
                trade.level = trade.level.max(1);
            }
            if trade.craft != 0 && trade.offers.is_empty() {
                learn(trade, items, &mut dice)?;
            }
            let mut voice = None;
            if let Some(site) = trade.site
                && near(position, site, 2.5)
                && refill(trade, now)
            {
                voice = Some(trade.craft);
            }
            let changed = trade.craft != before;
            let learned = changed && trade.craft != 0;
            if learned {
                voice = Some(trade.craft);
            }
            if !changed && voice.is_none() {
                continue;
            }
            let Some(mob) = self.engine.get(id) else {
                continue;
            };
            let mut packets: Vec<Bytes> = Vec::new();
            if changed {
                packets.extend(look::outfit(mob).map(Bytes::from));
            }
            if learned {
                packets.push(entity_packets::entity_event(id, 14).into());
            }
            if let Some(craft) = voice.and_then(|craft| CRAFTS.get(usize::from(craft))) {
                let name = format!("minecraft:entity.villager.work_{craft}");
                packets.extend(mob_sound(mob, &name, 1.0, 1.0).map(Bytes::from));
            }
            shown.push((id, packets));
        }
        Ok(shown)
    }
}
