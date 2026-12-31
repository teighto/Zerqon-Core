//! What mobs do to the world beyond their own bodies: they lay eggs, throw
//! potions, light fires and blow up.
use super::*;
use crate::{
    mobs::{Mobs, Throw},
    players::throwables::Kind,
    tnt::{Blast, Source, TntService},
};
use std::collections::BTreeMap;
use zerqon_blocks::StateId;
use zerqon_entities::{Gift, Shot};
use zerqon_inventory::{ComponentValue, ItemStack, PotionContents};

impl State {
    pub(crate) async fn run_mobs(&self, mobs: &Mobs, tick: u64) -> Result<()> {
        if mobs.shooting()?
            && let Some(drops) = self.drops_in(mobs.world().dimension)
        {
            mobs.show_things(drops.targets().await)?;
        }
        mobs.tick_with_inventory(tick, self.inventories.as_deref())
            .await
    }

    pub(crate) async fn mob_explosions(&self, mobs: &Mobs, tnt: &TntService) -> Result<()> {
        for burst in mobs.take_explosions()? {
            let blast = Blast {
                power: burst.power,
                breaks: true,
                fire: burst.fire,
                source: Source::Mob,
            };
            if let Err(error) = tnt.explode(burst.at, blast, &burst.source).await {
                tracing::warn!(%error, "Explosion of a mob failed");
            }
        }
        Ok(())
    }

    fn age(&self) -> Result<u64> {
        self.world.as_ref().ok_or("World unavailable")?.game_time()
    }

    /// Opens the window of a trader for a player.
    pub(crate) async fn open_trade(&self, uuid: Uuid, session: i32, trader: i32) -> Result<()> {
        let (Some(items), Some(mobs)) = (&self.items, self.mobs_in(self.dimension_of(uuid))) else {
            return Ok(());
        };
        let now = self.age()?;
        let Some((market, title)) = mobs.open_shop(uuid, session, trader, items, now)? else {
            return Ok(());
        };
        let visit = market.visit;
        let market = Box::new(market);
        let open = mixed::ItemAction::Trade { market, title };
        let result = mixed::edit_item(self, uuid, session, None, open).await;
        if result.is_err() {
            let closed = crate::mobs::ShopNews::Closed { visit };
            self.players.stalls().tell(trader, closed);
        }
        result
    }

    /// Books sales, sends new goods and closes windows without a trader.
    async fn mind_shops(&self, mobs: &Mobs, items: &zerqon_inventory::ItemCatalog) -> Result<()> {
        let business = mobs.mind_shops(items, self.age()?)?;
        for (at, points) in business.orbs {
            self.throwables
                .drop_experience(mobs.world().dimension, at, points)?;
        }
        for counter in business.counters {
            let action = match counter.goods {
                Some(goods) => mixed::ItemAction::Goods(Box::new(goods)),
                None => mixed::ItemAction::CloseCurrent,
            };
            let done = mixed::edit_item(self, counter.player, counter.session, None, action).await;
            if let Err(error) = done {
                // The player may have left in the meantime.
                tracing::debug!(%error, "A trade window could not change");
            }
        }
        Ok(())
    }

    /// Carries out what the last tick of the mobs asked for.
    pub(crate) async fn mob_tasks(&self, mobs: &Mobs) -> Result<()> {
        let tasks = mobs.take_tasks()?;
        let Some(items) = &self.items else {
            return Ok(());
        };
        self.mind_shops(mobs, items).await?;
        if mobs.world().dimension == zerqon_world::Dimension::Overworld
            && self.settings.spawn_mobs
            && self.players.rules.enabled(rules::Rule::Traders)
            && let Err(error) = mobs.await_caravan().await
        {
            tracing::debug!(%error, "No room for a wandering trader");
        }
        let dimension = mobs.world().dimension;
        for hit in tasks.struck {
            let Some(drops) = self.drops_in(dimension) else {
                continue;
            };
            let mode = hit.shooter.and_then(|uuid| self.players.game_mode_of(uuid));
            if let Some(shooter) = hit.shooter {
                // Nobody knows what a shooter who has left may do.
                if !mode.is_some_and(|mode| mode.builds()) {
                    continue;
                }
                if let Some(exhibit) = drops.exhibit(hit.id).await
                    && self.guards(shooter, dimension, &exhibit.bounds)?
                {
                    continue;
                }
            }
            let creative = mode == Some(crate::game_mode::GameMode::Creative);
            let blow = crate::item_drops::Blow::Shot { creative };
            match drops.knock(hit.id, blow).await? {
                Some(toll) => self.finish_toll(dimension, toll, hit.shooter).await?,
                None => {
                    drops
                        .strike(hit.id, hit.damage, creative, hit.fiery)
                        .await?;
                }
            }
        }
        for touch in tasks.touched {
            if let Err(error) = self.touch_block(dimension, touch).await {
                tracing::debug!(%error, "A block did not notice a projectile");
            }
        }
        for at in tasks.fallen {
            self.dragon_falls(dimension, at)?;
        }
        for (at, fireball) in tasks.breaths {
            self.dragon_breath(mobs, at, fireball)?;
        }
        if !tasks.rammed.is_empty() {
            let result = self.ram_blocks(mobs.world(), tasks.rammed).await;
            if let Err(error) = result {
                tracing::debug!(%error, "The dragon broke nothing");
            }
        }
        for throw in tasks.throws {
            let (kind, stack) = self.thrown(&throw, items)?;
            self.throwables.dispense(
                self,
                kind,
                stack,
                dimension,
                [throw.from, throw.velocity],
                true,
            )?;
        }
        let mut gifts = tasks.gifts;
        if !self.players.rules.enabled(rules::Rule::MobDrops) {
            gifts.clear();
        }
        let leaves = self.players.rules.enabled(rules::Rule::EntityDrops);
        let leads = tasks.leads.into_iter();
        gifts.extend(
            leads
                .filter(|(_, lost)| leaves || !lost)
                .map(|(at, _)| Gift {
                    position: at,
                    item: "minecraft:lead",
                    count: 1,
                }),
        );
        if !gifts.is_empty() {
            let mut records = Vec::new();
            for gift in gifts {
                let id = items.item_id(gift.item).ok_or("Unknown item of a mob")?;
                let stack = ItemStack::new(id, gift.count, Default::default())?;
                let key = zerqon_world::DropKey::new(Uuid::new_v4());
                let at = gift.position.map(|axis| axis.floor() as i32);
                let mut record = crate::item_drops::mined_record(key, stack, at);
                record.position = gift.position;
                records.push(record);
            }
            match self.paper_items_drop(dimension, records).await {
                Err(error) if error.is::<crate::item_drops::ItemsFull>() => {}
                result => result?,
            }
        }
        if self.players.rules.enabled(rules::Rule::MobGriefing) {
            self.light_fires(mobs.world(), tasks.sparks).await?;
        }
        Ok(())
    }

    /// The whole server hears the end of a dragon.
    fn dragon_falls(&self, dimension: zerqon_world::Dimension, at: [f64; 3]) -> Result<()> {
        let everywhere = self.players.rules.enabled(rules::Rule::GlobalSounds);
        for player in self.players.snapshots()? {
            let feet = player.position.xyz;
            let here = player.dimension == dimension;
            let away: f64 = (0..3).map(|axis| (feet[axis] - at[axis]).powi(2)).sum();
            if !everywhere && (!here || away > 64.0 * 64.0) {
                continue;
            }
            let packet =
                crate::players::throwables::global_event(if here { at } else { feet }, 1028);
            self.players.send_to(player.uuid, packet)?;
        }
        Ok(())
    }

    fn dragon_breath(&self, mobs: &Mobs, at: [f64; 3], fireball: bool) -> Result<()> {
        let dimension = mobs.world().dimension;
        let mut place = at;
        if fireball {
            // It falls at the feet of whoever is close.
            let near = |feet: &[f64; 3]| {
                let way: [f64; 3] = std::array::from_fn(|axis| feet[axis] - at[axis]);
                way.iter().map(|part| part * part).sum::<f64>() < 16.0
            };
            let targets = self.players.combat_targets_in(dimension)?;
            let mut feet = targets.iter().map(|target| target.position);
            place = feet.find(near).unwrap_or(at);
            let cell = at.map(|axis| axis.floor() as i32);
            let splash = Noise::effect(cell, 2006, 1, None);
            mobs.world().make_noise(&[splash])?;
        }
        self.throwables.breathe(dimension, place, fireball)
    }

    /// Takes away what a dragon flew through.
    async fn ram_blocks(&self, world: &Arc<World>, cells: Vec<[i32; 3]>) -> Result<()> {
        let Some(blocks) = &self.blocks else {
            return Ok(());
        };
        let air = blocks.resolve("minecraft:air", &BTreeMap::new())?.0;
        let first = cells[0];
        let edits = cells.into_iter().map(|cell| (cell, air)).collect();
        self.build(world, edits).await?;
        world.make_noise(&[Noise::effect(first, 2008, 0, None)])
    }

    fn thrown(
        &self,
        throw: &Throw,
        items: &zerqon_inventory::ItemCatalog,
    ) -> Result<(Kind, ItemStack)> {
        let (kind, item) = match throw.shot {
            Shot::Snowball => (Kind::Snowball, "minecraft:snowball"),
            Shot::WindCharge => (Kind::Wind, "minecraft:wind_charge"),
            _ => (Kind::Splash, "minecraft:splash_potion"),
        };
        let id = items.item_id(item).ok_or("Unknown thrown item")?;
        let mut stack = ItemStack::new(id, 1, Default::default())?;
        if matches!(kind, Kind::Splash | Kind::Lingering) {
            let contents = ComponentValue::PotionContents(PotionContents {
                potion: Some(throw.potion),
                color: None,
                effects: Vec::new(),
                custom_name: None,
            });
            stack = items.with_component(&stack, contents)?;
        }
        Ok((kind, stack))
    }

    /// Starts a fire in places that are free and have ground below.
    async fn light_fires(&self, world: &Arc<World>, places: Vec<[i32; 3]>) -> Result<()> {
        let Some(blocks) = &self.blocks else {
            return Ok(());
        };
        for at @ [x, y, z] in places {
            let chunks = world.chunk_index()?;
            let Some(chunk) = chunks.get(&(x.div_euclid(16), z.div_euclid(16))) else {
                continue;
            };
            let state = |y| {
                chunk
                    .get_block(x.rem_euclid(16) as u8, y, z.rem_euclid(16) as u8)
                    .and_then(|id| blocks.state(StateId(id)).ok())
            };
            let (Some(here), Some(below)) = (state(y), state(y - 1)) else {
                continue;
            };
            if !here.is_air() || !below.solid_render() {
                continue;
            }
            let fire = match below.key() {
                "minecraft:soul_sand" | "minecraft:soul_soil" => "minecraft:soul_fire",
                _ => "minecraft:fire",
            };
            let fire = blocks.resolve(fire, &BTreeMap::new())?;
            match world.edit_blocks_if(vec![(at, here.id().0, fire.0)]).await {
                Err(error) if error.is::<BulkEditConflict>() => {}
                result => {
                    result?;
                }
            }
        }
        Ok(())
    }
}
