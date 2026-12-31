//! The fight against the ender dragon on the main island of the End.
use super::{noise::Noise, *};
use crate::{
    boss_bars::Bar,
    deeds::Deed,
    item_drops::{Gem, ItemDrops},
    mobs::Mobs,
    nbt::{Kind, Nbt},
    props::{Body, Prop},
    tnt::{Blast, Source, TntService},
};
use serde::{Deserialize, Serialize};
use std::{
    collections::{BTreeMap, BTreeSet},
    io::Write,
};
use zerqon_blocks::StateId;
use zerqon_entities::dragon::Den;
use zerqon_world::{ChunkKey, Dimension};

const FILE: &str = "dragon-fight.json";
/// Who keeps the island loaded.
const HOLDER: &str = "minecraft:dragon";
/// The fight goes on while somebody is this close to its middle.
const REACH: f64 = 192.0;
const MIDDLE: [i32; 3] = [0, 128, 0];
/// The island reaches this many chunks far.
const ARENA: i32 = 8;
const GROWL: i32 = 3001;
/// The bar darkens nothing, but plays music and brings fog.
const MOOD: u8 = 6;
const TOWERS: usize = 10;

type Cell = [i32; 3];

#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize)]
enum Stage {
    Start,
    Preparing,
    Towers,
    Dragon,
}

/// Four crystals call a new dragon.
#[derive(Clone, Debug, Deserialize, Serialize)]
struct Revival {
    stage: Stage,
    time: u32,
    crystals: Vec<Uuid>,
}

#[derive(Clone, Debug, Default, Deserialize, Serialize)]
#[serde(default)]
struct Fight {
    /// Nobody has ever been here, so nothing is built yet.
    unseen: bool,
    killed: bool,
    /// Somebody won here before.
    before: bool,
    dragon: Option<Uuid>,
    /// The middle of the portal, at the height of its frame.
    exit: Option<Cell>,
    gateways: Vec<u8>,
    /// How high the towers are, in the order of the circle.
    towers: Vec<i32>,
    revival: Option<Revival>,
}

pub(crate) struct Lair {
    live: tokio::sync::Mutex<Live>,
    news: Mutex<News>,
}

#[derive(Default)]
struct News {
    /// Who hit which crystal.
    strikers: BTreeMap<i32, Uuid>,
    /// Somebody put a crystal down.
    placed: bool,
}

struct Live {
    fight: Option<Fight>,
    opened: bool,
    bar: Bar,
    shown: bool,
    awake: bool,
    loaded: bool,
    /// The dragon died, but the portal is not open yet.
    beaten: bool,
    /// When a victory that could not be finished is tried again.
    again: u64,
    /// Ticks since the dragon was there.
    missing: u32,
}

impl Default for Lair {
    fn default() -> Self {
        let mut bar = Bar::new(title(None));
        bar.color = 0;
        bar.max = 10_000;
        bar.value = bar.max;
        bar.flags = MOOD;
        Self {
            live: tokio::sync::Mutex::new(Live {
                fight: None,
                opened: false,
                bar,
                shown: false,
                awake: false,
                loaded: false,
                beaten: false,
                again: 0,
                missing: 0,
            }),
            news: Mutex::default(),
        }
    }
}

fn title(name: Option<&str>) -> serde_json::Value {
    match name {
        Some(name) => serde_json::json!({"text": name}),
        None => serde_json::json!({"translate": "entity.minecraft.ender_dragon"}),
    }
}

/// Ticks between two attempts to finish a victory.
const RETRY: u64 = 40;

/// Where a tower stands.
fn tower(index: usize) -> [i32; 2] {
    let angle = 2.0 * (std::f64::consts::PI / 10.0 * index as f64 - std::f64::consts::PI);
    [42.0 * angle.cos(), 42.0 * angle.sin()].map(|axis| axis.floor() as i32)
}

/// How far a tower of this height reaches from its middle.
fn girth(height: i32) -> i32 {
    2 + (height - 76) / 9
}

fn caged(height: i32) -> bool {
    matches!(height, 79 | 82)
}

fn gateway(index: u8) -> Cell {
    let angle = 2.0 * (std::f64::consts::PI / 20.0 * f64::from(index) - std::f64::consts::PI);
    let [x, z] = [96.0 * angle.cos(), 96.0 * angle.sin()].map(|axis| axis.floor() as i32);
    [x, 75, z]
}

fn shuffled(count: u8) -> Vec<u8> {
    let mut list: Vec<u8> = (0..count).collect();
    let mut dice = crate::loot::Dice::random();
    for index in (1..list.len()).rev() {
        list.swap(
            index,
            (dice.unit() * (index + 1) as f64) as usize % (index + 1),
        );
    }
    list
}

/// A new permutation of all heights, or what is missing of the known ones.
fn heights(known: [Option<i32>; TOWERS]) -> Vec<i32> {
    let mut rest: Vec<i32> = (0..TOWERS as i32).map(|step| 76 + 3 * step).collect();
    rest.retain(|height| !known.contains(&Some(*height)));
    known
        .into_iter()
        .map(|height| height.unwrap_or_else(|| rest.pop().unwrap_or(76)))
        .collect()
}

/// The frame of the portal around its middle.
fn podium([x, y, z]: Cell, active: bool, paint: &Paint) -> Vec<(Cell, u32)> {
    let mut edits = BTreeMap::new();
    for dx in -4..=4_i32 {
        for dy in -1..=4_i32 {
            for dz in -4..=4_i32 {
                let far = f64::from(dx * dx + dy * dy + dz * dz);
                let inner = far < 2.5 * 2.5;
                if far >= 3.5 * 3.5 {
                    continue;
                }
                let block = match dy {
                    ..0 if inner => paint.bedrock,
                    ..0 => paint.end_stone,
                    1.. => paint.air,
                    0 if !inner => paint.bedrock,
                    0 if active => paint.portal,
                    0 => paint.air,
                };
                edits.insert([x + dx, y + dy, z + dz], block);
            }
        }
    }
    for up in 0..4 {
        edits.insert([x, y + up, z], paint.bedrock);
    }
    for (side, [dx, dz]) in [[0, -1], [0, 1], [-1, 0], [1, 0]].into_iter().enumerate() {
        edits.insert([x + dx, y + 2, z + dz], paint.torches[side]);
    }
    edits.into_iter().collect()
}

/// A tower with its cage, all but the crystal.
fn spike(index: usize, height: i32, paint: &Paint) -> Vec<(Cell, u32)> {
    let [x, z] = tower(index);
    let radius = girth(height);
    let mut edits = BTreeMap::new();
    for dx in -radius..=radius {
        for dz in -radius..=radius {
            let round = dx * dx + dz * dz <= radius * radius + 1;
            for y in 40..=height + 10 {
                if round && y < height {
                    edits.insert([x + dx, y, z + dz], paint.obsidian);
                } else if y > 65 {
                    edits.insert([x + dx, y, z + dz], paint.air);
                }
            }
        }
    }
    if caged(height) {
        for dx in -2..=2_i32 {
            for dz in -2..=2_i32 {
                for up in 0..=3 {
                    let top = up == 3;
                    if dx.abs() == 2 || dz.abs() == 2 || top {
                        let along = dx.abs() == 2 || top;
                        let across = dz.abs() == 2 || top;
                        let sides = [
                            along && dz != -2,
                            along && dz != 2,
                            across && dx != -2,
                            across && dx != 2,
                        ];
                        let bars = sides
                            .iter()
                            .enumerate()
                            .fold(0, |sum, (bit, on)| sum | usize::from(*on) << bit);
                        edits.insert([x + dx, height + up, z + dz], paint.bars[bars]);
                    }
                }
            }
        }
    }
    edits.insert([x, height, z], paint.bedrock);
    edits.insert([x, height + 1, z], paint.fire);
    edits.into_iter().collect()
}

/// The blocks that the fight builds with.
struct Paint {
    air: u32,
    bedrock: u32,
    end_stone: u32,
    obsidian: u32,
    portal: u32,
    gateway: u32,
    egg: u32,
    fire: u32,
    /// North, south, west and east.
    torches: [u32; 4],
    /// By the sides they reach to, the lowest bit is north, then as above.
    bars: Vec<u32>,
}

impl Paint {
    fn mix(blocks: &zerqon_blocks::Catalog) -> Result<Self> {
        let state = |name: &str, properties: &[(&str, &str)]| -> Result<u32> {
            let id = blocks.resolve(&format!("minecraft:{name}"), &BTreeMap::new())?;
            let own = properties.iter().copied();
            Ok(blocks.with_properties(id, own)?.0)
        };
        let plain = |name: &str| state(name, &[]);
        let torch = |side: &str| state("wall_torch", &[("facing", side)]);
        let bars = |sides: usize| {
            let on = |bit: usize| {
                if sides >> bit & 1 == 1 {
                    "true"
                } else {
                    "false"
                }
            };
            state(
                "iron_bars",
                &[
                    ("north", on(0)),
                    ("south", on(1)),
                    ("west", on(2)),
                    ("east", on(3)),
                ],
            )
        };
        Ok(Self {
            air: plain("air")?,
            bedrock: plain("bedrock")?,
            end_stone: plain("end_stone")?,
            obsidian: plain("obsidian")?,
            portal: plain("end_portal")?,
            gateway: plain("end_gateway")?,
            egg: plain("dragon_egg")?,
            fire: plain("fire")?,
            torches: [
                torch("north")?,
                torch("south")?,
                torch("west")?,
                torch("east")?,
            ],
            bars: (0..16).map(bars).collect::<Result<_>>()?,
        })
    }
}

/// Whether a crystal reaches into this box.
fn within(gem: &Gem, low: [f64; 3], high: [f64; 3]) -> bool {
    let [x, y, z] = gem.at;
    let own = [[x - 1.0, y, z - 1.0], [x + 1.0, y + 2.0, z + 1.0]];
    (0..3).all(|axis| own[0][axis] < high[axis] && own[1][axis] > low[axis])
}

/// Whether a crystal belongs to this tower.
fn crowns(gem: &Gem, index: usize, height: i32) -> bool {
    let radius = f64::from(girth(height));
    let [x, z] = tower(index).map(f64::from);
    within(
        gem,
        [x - radius, -64.0, z - radius],
        [x + radius, 320.0, z + radius],
    )
}

struct Scene<'a> {
    state: &'a State,
    world: &'a Arc<World>,
    mobs: &'a Arc<Mobs>,
    drops: &'a Arc<ItemDrops>,
    tnt: &'a Arc<TntService>,
}

impl State {
    /// One tick of the fight.
    pub(crate) async fn tick_lair(&self, tick: u64) -> Result<()> {
        let mut realms = self.realms.iter();
        let Some(realm) = realms.find(|realm| realm.world.dimension == Dimension::End) else {
            return Ok(());
        };
        let (Some(mobs), Some(drops), Some(tnt)) = (&realm.mobs, &realm.drops, &realm.tnt) else {
            return Ok(());
        };
        let scene = Scene {
            state: self,
            world: &realm.world,
            mobs,
            drops,
            tnt,
        };
        let mut live = self.lair.live.lock().await;
        scene.tick(&mut live, tick).await
    }

    pub(super) fn crystal_placed(&self) {
        self.lair.news(|news| news.placed = true);
    }

    pub(super) fn crystal_struck(&self, crystal: i32, by: Option<Uuid>) {
        if let Some(by) = by {
            self.lair.news(|news| {
                news.strikers.insert(crystal, by);
            });
        }
    }
}

impl Lair {
    fn news<T>(&self, work: impl FnOnce(&mut News) -> T) -> T {
        work(&mut self.news.lock().unwrap_or_else(|error| error.into_inner()))
    }
}

impl Scene<'_> {
    async fn tick(&self, live: &mut Live, tick: u64) -> Result<()> {
        if !live.opened {
            live.fight = self.load()?;
            if live.fight.is_none() && self.untouched()? {
                // The first visitor makes the world save the island, so this
                // has to be known before.
                let fight = Fight {
                    unseen: true,
                    ..Fight::default()
                };
                self.save(&fight)?;
                live.fight = Some(fight);
            }
            live.opened = true;
        }
        let slain = self.mobs.take_slain()?;
        let own = live.fight.as_ref().and_then(|fight| fight.dragon);
        live.beaten |= own.is_some_and(|dragon| slain.contains(&dragon));
        if live.beaten
            && tick >= live.again
            && let Some(fight) = &mut live.fight
        {
            match self.won(fight).await {
                Ok(()) => {
                    live.beaten = false;
                    self.save(fight)?;
                }
                Err(error) => {
                    live.again = tick + RETRY;
                    tracing::warn!(%error, "Could not open the portal of the dragon yet");
                }
            }
        }
        let quiet = live.fight.as_ref().is_some_and(|fight| fight.killed);
        self.show(live, !quiet)?;
        if tick.is_multiple_of(20) {
            self.watch(live)?;
        }
        if live.bar.players.is_empty() {
            if live.awake {
                self.world.ticket(HOLDER, &arena(), false)?;
                live.awake = false;
                live.loaded = false;
            }
            return Ok(());
        }
        if !live.awake {
            self.world.ticket(HOLDER, &arena(), true)?;
            live.awake = true;
        }
        if !live.loaded {
            if !tick.is_multiple_of(2) {
                return Ok(());
            }
            self.world.keep_forced().await?;
            let chunks = self.world.chunk_index()?;
            let imported = self.imported();
            // An imported world may lack parts of its island for good.
            if !imported && !arena().iter().all(|column| chunks.contains_key(column)) {
                return Ok(());
            }
            live.loaded = true;
        }
        if live.fight.as_ref().is_none_or(|fight| fight.unseen) {
            let fresh = live.fight.is_some();
            let fight = self.survey(fresh).await?;
            self.save(&fight)?;
            live.fight = Some(fight);
        }
        let Live {
            fight: Some(fight),
            bar,
            missing,
            beaten,
            ..
        } = live
        else {
            return Ok(());
        };
        let placed = self
            .state
            .lair
            .news(|news| std::mem::take(&mut news.placed));
        let lost = self.drops.take_lost_gems().await;
        let gems = self.drops.gems().await;
        if !lost.is_empty() {
            let strikers = self
                .state
                .lair
                .news(|news| std::mem::take(&mut news.strikers));
            let lost = lost.into_iter();
            let lost = lost.map(|id| (id, strikers.get(&id).copied())).collect();
            self.mobs.crystals_lost(lost).await?;
        }
        if placed && fight.killed && fight.revival.is_none() {
            self.revive(fight, &gems).await?;
        }
        if fight.revival.is_some() {
            self.advance(fight, &gems, &bar.players).await?;
        }
        if !fight.killed && !*beaten {
            self.mind(fight, bar, missing).await?;
        }
        if tick.is_multiple_of(20) {
            let guards = (0..TOWERS)
                .filter(|&index| {
                    gems.iter()
                        .any(|gem| crowns(gem, index, fight.towers[index]))
                })
                .count();
            use rules::Rule;
            let rules = &self.state.players.rules;
            self.mobs.set_den(Den {
                master: fight.dragon.filter(|_| !fight.killed),
                guards: guards as u32,
                crystals: gems.iter().map(|gem| (gem.id, gem.at)).collect(),
                first: !fight.before,
                breaks: rules.enabled(Rule::MobGriefing),
                drops: rules.enabled(Rule::MobDrops),
            })?;
        }
        Ok(())
    }

    fn imported(&self) -> bool {
        self.world.store.generation_policy() == zerqon_world::GenerationPolicy::ExistingOnly
    }

    fn load(&self) -> Result<Option<Fight>> {
        let fight: Fight = match std::fs::read(self.world.store.root().join(FILE)) {
            Ok(bytes) => serde_json::from_slice(&bytes)?,
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(None),
            Err(error) => return Err(error.into()),
        };
        if fight.unseen {
            return Ok(Some(fight));
        }
        let high = |height: &i32| (76..=103).contains(height);
        if fight.towers.len() != TOWERS || !fight.towers.iter().all(high) {
            return Err("The record of the dragon fight is damaged".into());
        }
        Ok(Some(fight))
    }

    fn save(&self, fight: &Fight) -> Result<()> {
        let root = self.world.store.root();
        let mut file = tempfile::NamedTempFile::new_in(root)?;
        serde_json::to_writer(&mut file, fight)?;
        file.flush()?;
        file.as_file().sync_all()?;
        file.persist(root.join(FILE))?;
        Ok(())
    }

    /// Shows the bar or takes it away.
    fn show(&self, live: &mut Live, shown: bool) -> Result<()> {
        if live.shown == shown {
            return Ok(());
        }
        live.shown = shown;
        let packet = if shown {
            live.bar.packet()?
        } else {
            live.bar.gone()
        };
        self.tell(&live.bar, packet)
    }

    fn tell(&self, bar: &Bar, packet: bytes::Bytes) -> Result<()> {
        for &player in &bar.players {
            self.state.players.send_to(player, packet.clone())?;
        }
        Ok(())
    }

    /// Finds who takes part.
    fn watch(&self, live: &mut Live) -> Result<()> {
        let near: BTreeSet<Uuid> = self
            .world
            .players
            .snapshots()?
            .into_iter()
            .filter(|player| {
                let away = (0..3)
                    .map(|axis| (player.position.xyz[axis] - f64::from(MIDDLE[axis])).powi(2))
                    .sum::<f64>();
                away < REACH * REACH
            })
            .map(|player| player.uuid)
            .collect();
        if live.shown {
            for &left in live.bar.players.difference(&near) {
                self.state.players.send_to(left, live.bar.gone())?;
            }
            let packet = live.bar.packet()?;
            for &new in near.difference(&live.bar.players) {
                self.state.players.send_to(new, packet.clone())?;
            }
        }
        live.bar.players = near;
        Ok(())
    }

    async fn build(&self, edits: Vec<(Cell, u32)>) -> Result<usize> {
        self.state.build(self.world, edits).await
    }

    fn paint(&self) -> Result<Paint> {
        Paint::mix(self.blocks()?)
    }

    fn blocks(&self) -> Result<&zerqon_blocks::Catalog> {
        let blocks = self.state.blocks.as_deref();
        blocks.ok_or_else(|| "Block catalog unavailable".into())
    }

    async fn names(&self, cells: Vec<Cell>) -> Result<BTreeMap<Cell, String>> {
        let states = self.world.read_blocks(cells.clone()).await?;
        let blocks = self.blocks()?;
        cells
            .into_iter()
            .zip(states)
            .map(|(cell, id)| Ok((cell, blocks.state(StateId(id))?.key().to_owned())))
            .collect()
    }

    /// Whether nobody has been on the island yet.
    fn untouched(&self) -> Result<bool> {
        if self.imported() {
            return Ok(false);
        }
        let keys: Vec<_> = (-4..4)
            .flat_map(|x| (-4..4).map(move |z| ChunkKey::new(x, z)))
            .collect();
        let snapshot = self.world.store.snapshot_domain(&keys, &[], &[])?;
        Ok(snapshot.chunks.iter().all(|chunk| chunk.chunk().is_none()))
    }

    /// Finds out what happened here before anybody kept a record.
    async fn survey(&self, fresh: bool) -> Result<Fight> {
        let column = |x: i32, z: i32| (1..200).map(move |y| [x, y, z]);
        let cells = [0, 1, 3].into_iter().flat_map(|x| column(x, 0));
        let middle = self.names(cells.collect()).await?;
        let is = |at: Cell, name: &str| middle.get(&at).is_some_and(|key| key == name);
        let portal = (1..200)
            .rev()
            .find(|&y| is([1, y, 0], "minecraft:end_portal"));
        let frame = (1..200)
            .rev()
            .find(|&y| is([3, y, 0], "minecraft:bedrock") && is([0, y, 0], "minecraft:bedrock"));
        let mut known = [None; TOWERS];
        for (index, height) in known.iter_mut().enumerate() {
            let [x, z] = tower(index);
            let cells = (76..=104).map(|y| [x, y, z]).collect();
            let blocks = self.names(cells).await?;
            let mut top = blocks.iter().rev();
            let top = top.find(|(_, key)| key.as_str() == "minecraft:bedrock");
            *height = top.map(|([_, y, _], _)| 76 + (y - 76) / 3 * 3);
        }
        let killed = portal.is_some() && !fresh;
        let mut fight = Fight {
            unseen: false,
            killed,
            before: killed,
            dragon: None,
            exit: portal.or(frame).map(|y| [0, y, 0]),
            gateways: shuffled(20),
            towers: heights(known),
            revival: None,
        };
        tracing::info!(fresh, killed, "Looked at the island of the dragon");
        if killed {
            return Ok(fight);
        }
        let paint = self.paint()?;
        if fresh || fight.exit.is_none() {
            self.open(&mut fight, false).await?;
        }
        let gems = self.drops.gems().await;
        if fresh {
            let towers = fight.towers.iter().enumerate();
            let edits = towers.flat_map(|(index, &height)| spike(index, height, &paint));
            self.build(edits.collect()).await?;
        }
        for (index, &height) in fight.towers.iter().enumerate() {
            if !gems.iter().any(|gem| crowns(gem, index, height)) {
                self.crown(index, height, None).await?;
            }
        }
        fight.dragon = self.mobs.wyrms()?.first().map(|dragon| dragon.uuid);
        Ok(fight)
    }

    /// Puts a crystal on a tower.
    async fn crown(&self, index: usize, height: i32, target: Option<Cell>) -> Result<()> {
        let [x, z] = tower(index).map(f64::from);
        let at = [x + 0.5, f64::from(height) + 1.0, z + 0.5];
        let mut crystal = Prop::new(Body::Crystal, at, 0.0);
        if let Some(target) = target {
            aim(&mut crystal, Some(target));
            crystal.extra.insert("Invulnerable".into(), Nbt::Byte(1));
        }
        self.drops.exhibit_new(crystal).await?;
        Ok(())
    }

    /// Builds the portal home, with or without a way through.
    async fn open(&self, fight: &mut Fight, active: bool) -> Result<()> {
        let exit = match fight.exit {
            Some(exit) => exit,
            None => {
                let blocks = self.names((1..200).map(|y| [0, y, 0]).collect()).await?;
                let solid = |y: &i32| blocks[&[0, *y, 0]] != "minecraft:air";
                let mut y = (1..200).rev().find(solid).unwrap_or(64);
                while y > 63 && blocks[&[0, y, 0]] == "minecraft:bedrock" {
                    y -= 1;
                }
                *fight.exit.insert([0, y, 0])
            }
        };
        let edits = podium(exit, active, &self.paint()?);
        self.build(edits).await?;
        Ok(())
    }

    async fn won(&self, fight: &mut Fight) -> Result<()> {
        self.open(fight, true).await?;
        let paint = self.paint()?;
        if let Some(&index) = fight.gateways.last() {
            let at = gateway(index);
            let frame = crate::gateways::frame(at, paint.gateway, paint.bedrock, paint.air);
            self.build(frame).await?;
            self.world.make_noise(&[Noise::effect(at, 3000, 0, None)])?;
        }
        if !fight.before
            && let Some([x, y, z]) = fight.exit
        {
            let egg = vec![([x, y + 4, z], paint.egg)];
            self.build(egg).await?;
        }
        fight.gateways.pop();
        fight.before = true;
        fight.killed = true;
        fight.dragon = None;
        Ok(())
    }

    /// Follows the dragon, or calls one.
    async fn mind(&self, fight: &mut Fight, bar: &mut Bar, missing: &mut u32) -> Result<()> {
        let dragons = self.mobs.wyrms()?;
        let own = dragons.iter().find(|one| Some(one.uuid) == fight.dragon);
        if let Some(dragon) = own {
            *missing = 0;
            let value = (dragon.health * bar.max as f32) as i32;
            let title = title(dragon.name.as_deref());
            if bar.title != title {
                bar.title = title;
                bar.value = value;
                self.tell(bar, bar.packet()?)?;
            } else if bar.value != value {
                bar.value = value;
                self.tell(bar, bar.progress())?;
            }
            return Ok(());
        }
        *missing += 1;
        if fight.dragon.is_some() && *missing < 1200 {
            return Ok(());
        }
        *missing = 0;
        let found = dragons.first().map(|dragon| dragon.uuid);
        fight.dragon = Some(match found {
            Some(dragon) => dragon,
            None => self.mobs.call_dragon(MIDDLE.map(f64::from)).await?,
        });
        self.save(fight)
    }

    /// Looks whether four crystals stand around the portal.
    async fn revive(&self, fight: &mut Fight, gems: &[Gem]) -> Result<()> {
        if fight.exit.is_none() {
            self.open(fight, true).await?;
        }
        let Some([x, y, z]) = fight.exit else {
            return Ok(());
        };
        let mut crystals = Vec::new();
        for [dx, dz] in [[0, -3], [3, 0], [0, 3], [-3, 0]] {
            let low = [x + dx, y + 1, z + dz].map(f64::from);
            let high = low.map(|axis| axis + 1.0);
            let before = crystals.len();
            let here = gems.iter().filter(|gem| within(gem, low, high));
            crystals.extend(here.map(|gem| gem.uuid));
            if crystals.len() == before {
                return Ok(());
            }
        }
        self.open(fight, false).await?;
        fight.revival = Some(Revival {
            stage: Stage::Start,
            time: 0,
            crystals,
        });
        self.save(fight)
    }

    async fn point(&self, gem: &Gem, target: Option<Cell>, safe: Option<bool>) -> Result<()> {
        self.drops
            .rewrite_prop(gem.id, |prop, _| {
                aim(prop, target);
                match safe {
                    Some(true) => {
                        prop.extra.insert("Invulnerable".into(), Nbt::Byte(1));
                    }
                    Some(false) => {
                        prop.extra.remove("Invulnerable");
                    }
                    None => {}
                }
                Ok(())
            })
            .await?;
        Ok(())
    }

    /// The crystals on the towers are as they were before.
    async fn calm(&self, fight: &Fight, gems: &[Gem]) -> Result<()> {
        for gem in gems {
            if (0..TOWERS).any(|index| crowns(gem, index, fight.towers[index])) {
                self.point(gem, None, Some(false)).await?;
            }
        }
        Ok(())
    }

    fn growl(&self) -> Result<()> {
        self.world
            .make_noise(&[Noise::effect(MIDDLE, GROWL, 0, None)])
    }

    async fn burst(&self, at: [f64; 3], power: f32, breaks: bool) -> Result<()> {
        let blast = Blast {
            power,
            breaks,
            fire: false,
            source: Source::Block,
        };
        let [x, y, z] = at;
        let crystal = serde_json::json!({
            "type": "minecraft:end_crystal", "uuid": Uuid::new_v4(), "id": 0,
            "x": x, "y": y, "z": z, "yaw": 0.0, "pitch": 0.0,
            "motion_x": 0.0, "motion_y": 0.0, "motion_z": 0.0,
            "on_ground": true, "width": 2.0, "height": 2.0,
        });
        self.tnt.explode(at, blast, &crystal).await
    }

    /// One tick of the way to a new dragon.
    async fn advance(
        &self,
        fight: &mut Fight,
        gems: &[Gem],
        watchers: &BTreeSet<Uuid>,
    ) -> Result<()> {
        let Some(revival) = &mut fight.revival else {
            return Ok(());
        };
        let own: Vec<&Gem> = gems
            .iter()
            .filter(|gem| revival.crystals.contains(&gem.uuid))
            .collect();
        if own.len() < revival.crystals.len() {
            // Somebody broke one of them.
            fight.revival = None;
            self.calm(fight, gems).await?;
            self.open(fight, true).await?;
            return self.save(fight);
        }
        let time = revival.time;
        revival.time += 1;
        let mut next = None;
        match revival.stage {
            Stage::Start => {
                for gem in &own {
                    self.point(gem, Some(MIDDLE), None).await?;
                }
                next = Some(Stage::Preparing);
            }
            Stage::Preparing if time >= 100 => next = Some(Stage::Towers),
            Stage::Preparing => {
                if matches!(time, 0 | 50..=52 | 95..) {
                    self.growl()?;
                }
            }
            Stage::Towers => {
                let index = (time / 40) as usize;
                let rebuild = time % 40 == 39;
                if index >= TOWERS {
                    next = Some(Stage::Dragon);
                } else if time.is_multiple_of(40) {
                    let [x, z] = tower(index);
                    let top = [x, fight.towers[index] + 1, z];
                    for gem in &own {
                        self.point(gem, Some(top), None).await?;
                    }
                } else if rebuild {
                    self.rebuild(index, fight.towers[index]).await?;
                }
            }
            Stage::Dragon => match time {
                0 => {
                    for gem in &own {
                        self.point(gem, Some(MIDDLE), None).await?;
                    }
                }
                100.. => {
                    fight.revival = None;
                    fight.killed = false;
                    self.calm(fight, gems).await?;
                    for gem in &own {
                        self.point(gem, None, None).await?;
                    }
                    let ids: BTreeSet<i32> = own.iter().map(|gem| gem.id).collect();
                    let burst: Vec<_> = own.iter().map(|gem| gem.at).collect();
                    self.drops.discard_props(&ids).await?;
                    for at in burst {
                        self.burst(at, 6.0, false).await?;
                    }
                    let dragon = self.mobs.call_dragon(MIDDLE.map(f64::from)).await?;
                    fight.dragon = Some(dragon);
                    let dragons = self.mobs.wyrms()?;
                    let being = dragons.into_iter().find(|one| one.uuid == dragon);
                    if let Some(being) = being.map(|one| one.being) {
                        for &player in watchers {
                            let being = being.clone();
                            self.world.players.tell(player, Deed::Summoned(being));
                        }
                    }
                    return self.save(fight);
                }
                1..=4 | 80.. => self.growl()?,
                _ => {}
            },
        }
        if let Some(stage) = next {
            if let Some(revival) = &mut fight.revival {
                revival.stage = stage;
                revival.time = 0;
            }
            self.save(fight)?;
        }
        Ok(())
    }

    /// Clears the top of a tower with a bang and builds it anew.
    async fn rebuild(&self, index: usize, height: i32) -> Result<()> {
        let [x, z] = tower(index);
        let paint = self.paint()?;
        let mut cells = Vec::new();
        for dx in -10..=10 {
            for dy in -10..=10 {
                for dz in -10..=10 {
                    cells.push([x + dx, height + dy, z + dz]);
                }
            }
        }
        let edits = cells.into_iter().map(|cell| (cell, paint.air)).collect();
        self.build(edits).await?;
        let at = [f64::from(x) + 0.5, f64::from(height), f64::from(z) + 0.5];
        self.burst(at, 5.0, true).await?;
        self.build(spike(index, height, &paint)).await?;
        self.crown(index, height, Some(MIDDLE)).await
    }
}

/// Points the beam of a crystal somewhere.
fn aim(crystal: &mut Prop, target: Option<Cell>) {
    match target {
        Some(target) => {
            let list = target.map(Nbt::Int).to_vec();
            let list = Nbt::List(Kind::Ints, list);
            crystal.extra.insert("beam_target".into(), list);
        }
        None => {
            crystal.extra.remove("beam_target");
        }
    }
}

fn arena() -> Vec<(i32, i32)> {
    (-ARENA..=ARENA)
        .flat_map(|x| (-ARENA..=ARENA).map(move |z| (x, z)))
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn towers_and_gateways_stand_in_circles() {
        let mut places = BTreeSet::new();
        for index in 0..TOWERS {
            let [x, z] = tower(index);
            assert!((f64::from(x).hypot(f64::from(z)) - 42.0).abs() < 1.5);
            places.insert([x, z]);
        }
        assert_eq!(places.len(), TOWERS);
        assert_eq!(tower(0), [42, 0]);
        let gates: BTreeSet<_> = (0..20).map(gateway).collect();
        assert_eq!(gates.len(), 20);
        assert!(gates.contains(&[96, 75, 0]));
        let mut order = shuffled(20);
        order.sort_unstable();
        assert_eq!(order, (0..20).collect::<Vec<_>>());
    }

    #[test]
    fn every_height_is_used_once() {
        let mut known = [None; TOWERS];
        known[3] = Some(82);
        known[7] = Some(103);
        let mut all = heights(known);
        assert_eq!((all[3], all[7]), (82, 103));
        all.sort_unstable();
        assert_eq!(all, (0..10).map(|step| 76 + 3 * step).collect::<Vec<_>>());
    }
}
