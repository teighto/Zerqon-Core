use super::{
    blast_tests::{at, fallen, scene},
    review_tests::{actor, state},
    *,
};
use crate::{
    player_inventory::{InventoryServiceError, PluginChange},
    players::{PacketBatch, PlayerHandle, Position as Place},
};
use std::collections::BTreeMap;
use tokio::sync::mpsc;
use zerqon_inventory::{BlockPosition, Face, Hand, UseOnRequest};

/// Clicks one block with one item after another.
struct Bench {
    state: Arc<State>,
    world: Arc<World>,
    player: PlayerHandle,
    inventory: crate::player_inventory::InventoryHandle,
    receiver: mpsc::Receiver<PacketBatch>,
    _directory: tempfile::TempDir,
}

const UUID: Uuid = Uuid::from_u128(42);
const TARGET: [i32; 3] = [8, 104, 8];

impl Bench {
    async fn new(mode: &str) -> (Self, impl Fn(&str) -> u32) {
        let (directory, state) = state().await;
        let (world, block) = scene(&state).await;
        world.redstone.bind(state.blocks.as_ref().unwrap());
        let (player, inventory, receiver) = actor(&state).await;
        player.set_movement_input(0).unwrap();
        state
            .command(CommandSource::Console, &format!("gamemode {mode} Builder"))
            .await
            .unwrap();
        let place = Place {
            xyz: [6.5, 104.0, 8.5],
            yaw: -90.0,
            pitch: 0.0,
            on_ground: true,
        };
        assert!(state.players.teleport_in(UUID, None, place).unwrap());
        let bench = Self {
            state,
            world,
            player,
            inventory,
            receiver,
            _directory: directory,
        };
        (bench, block)
    }

    /// Empties the inventory and leaves only this item in the hand.
    async fn hold(&self, item: &str, count: u32) {
        let inventories = self.state.inventories.as_ref().unwrap();
        let id = self.player.id();
        // Many changes in a row have to wait for their share of the queue.
        loop {
            let change = PluginChange {
                slots: (0..41).map(|slot| (slot, None)).collect(),
                ..PluginChange::default()
            };
            match inventories.plugin_change(UUID, id, change).await {
                Err(InventoryServiceError::RateLimited) => {
                    tokio::time::sleep(Duration::from_millis(50)).await;
                }
                result => break result.unwrap(),
            }
        }
        if !item.is_empty() {
            loop {
                match inventories.give(UUID, id, item, count).await {
                    Err(InventoryServiceError::RateLimited) => {
                        tokio::time::sleep(Duration::from_millis(50)).await;
                    }
                    result => {
                        result.unwrap();
                        break;
                    }
                }
            }
        }
    }

    async fn click(&self, face: Face, hit: [f32; 3]) -> Result<()> {
        let [x, y, z] = TARGET;
        let action = BlockInteraction::Place(UseOnRequest {
            hand: Hand::Main,
            block: BlockPosition { x, y, z },
            face,
            hit,
            inside: false,
            world_border_hit: false,
            sequence: 1,
        });
        self.state
            .edit_block(UUID, self.player.id(), &self.inventory, action)
            .await
    }

    fn items(&self) -> BTreeMap<String, u32> {
        let catalog = self.state.items.as_ref().unwrap();
        let mut items = BTreeMap::new();
        let inventories = self.state.inventories.as_ref().unwrap();
        let (slots, _) = inventories.plugin_slots(UUID).unwrap();
        for stack in slots.iter().flatten() {
            let key = &catalog.item(stack.item()).unwrap().key;
            *items
                .entry(key.trim_start_matches("minecraft:").to_owned())
                .or_default() += u32::from(stack.count());
        }
        items
    }

    async fn block(&self) -> String {
        let id = at(&self.world, TARGET).await;
        let rules = self.state.blocks.as_ref().unwrap();
        let state = rules.state(zerqon_blocks::StateId(id)).unwrap();
        state.key().trim_start_matches("minecraft:").to_owned()
    }

    async fn redstone(&self, ticks: std::ops::Range<u64>) {
        for tick in ticks {
            self.world.tick_redstone(&self.state, tick).await.unwrap();
        }
    }

    /// The names of the sounds that reached the player since the last look.
    fn heard(&mut self) -> Vec<String> {
        let mut heard = Vec::new();
        while let Ok(batch) = self.receiver.try_recv() {
            for packet in batch {
                if packet[0] == 119 && packet[1] == 0 {
                    let length = usize::from(packet[2]);
                    heard.push(String::from_utf8(packet[3..3 + length].to_vec()).unwrap());
                }
            }
        }
        heard
    }
}

fn counted(text: &str) -> BTreeMap<String, u32> {
    text.split_whitespace()
        .map(|entry| {
            let (count, name) = entry.split_once('*').unwrap();
            (name.to_owned(), count.parse().unwrap())
        })
        .collect()
}

#[tokio::test]
#[ignore = "requires prepared official Minecraft 26.3 data"]
async fn clicks_with_items_change_blocks_and_items_like_the_original() {
    let (mut bench, block) = Bench::new("survival").await;
    // Block, item and its count; then the block, the items and a sound.
    let cases = [
        (
            "oak_log[axis=x]",
            "1*iron_axe",
            "stripped_oak_log[axis=x]",
            "1*iron_axe",
            "",
        ),
        (
            "exposed_copper",
            "1*iron_axe",
            "copper_block",
            "1*iron_axe",
            "",
        ),
        (
            "waxed_copper_block",
            "1*iron_axe",
            "copper_block",
            "1*iron_axe",
            "",
        ),
        (
            "weathered_cut_copper_stairs[half=top]",
            "1*iron_axe",
            "exposed_cut_copper_stairs[half=top]",
            "1*iron_axe",
            "",
        ),
        (
            "copper_block",
            "2*honeycomb",
            "waxed_copper_block",
            "1*honeycomb",
            "",
        ),
        (
            "waxed_copper_block",
            "2*honeycomb",
            "waxed_copper_block",
            "2*honeycomb",
            "",
        ),
        ("podzol", "1*iron_shovel", "dirt_path", "1*iron_shovel", ""),
        ("rooted_dirt", "1*iron_hoe", "dirt", "1*iron_hoe", ""),
        (
            "composter",
            "2*pumpkin_pie",
            "composter[level=1]",
            "1*pumpkin_pie",
            "",
        ),
        (
            "composter[level=7]",
            "2*pumpkin_pie",
            "composter[level=7]",
            "2*pumpkin_pie",
            "",
        ),
        (
            "composter[level=8]",
            "",
            "composter",
            "",
            "block.composter.empty",
        ),
        (
            "cake",
            "2*red_candle",
            "red_candle_cake",
            "1*red_candle",
            "block.cake.add_candle",
        ),
        (
            "candle_cake[lit=true]",
            "1*flint_and_steel",
            "candle_cake[lit=true]",
            "1*flint_and_steel",
            "",
        ),
        (
            "campfire",
            "1*iron_shovel",
            "campfire[lit=false]",
            "1*iron_shovel",
            "",
        ),
        (
            "flower_pot",
            "2*azalea",
            "potted_azalea_bush",
            "1*azalea",
            "",
        ),
        ("potted_poppy", "", "flower_pot", "1*poppy", ""),
        (
            "potted_poppy",
            "2*dandelion",
            "potted_poppy",
            "2*dandelion",
            "",
        ),
        (
            "beehive[honey_level=5]",
            "1*shears",
            "beehive",
            "1*shears",
            "block.beehive.shear",
        ),
        (
            "beehive[honey_level=5]",
            "2*glass_bottle",
            "beehive",
            "1*glass_bottle 1*honey_bottle",
            "",
        ),
        (
            "pumpkin",
            "1*shears",
            "carved_pumpkin[facing=west]",
            "1*shears",
            "block.pumpkin.carve",
        ),
        ("note_block[note=24]", "", "note_block[note=0]", "", ""),
        (
            "cauldron",
            "1*water_bucket",
            "water_cauldron[level=3]",
            "1*bucket",
            "item.bucket.empty",
        ),
        (
            "cauldron",
            "1*lava_bucket",
            "lava_cauldron",
            "1*bucket",
            "item.bucket.empty_lava",
        ),
        (
            "cauldron",
            "1*powder_snow_bucket",
            "powder_snow_cauldron[level=3]",
            "1*bucket",
            "item.bucket.empty_powder_snow",
        ),
        (
            "lava_cauldron",
            "2*bucket",
            "cauldron",
            "1*bucket 1*lava_bucket",
            "item.bucket.fill_lava",
        ),
        (
            "water_cauldron[level=3]",
            "1*bucket",
            "cauldron",
            "1*water_bucket",
            "item.bucket.fill",
        ),
        (
            "water_cauldron[level=2]",
            "1*bucket",
            "water_cauldron[level=2]",
            "1*bucket",
            "",
        ),
        (
            "water_cauldron[level=1]",
            "1*glass_bottle",
            "cauldron",
            "1*potion",
            "item.bottle.fill",
        ),
        (
            "water_cauldron[level=3]",
            "1*red_shulker_box",
            "water_cauldron[level=2]",
            "1*shulker_box",
            "",
        ),
        (
            "respawn_anchor[charges=3]",
            "2*glowstone",
            "respawn_anchor[charges=4]",
            "1*glowstone",
            "block.respawn_anchor.charge",
        ),
        (
            "end_portal_frame",
            "2*ender_eye",
            "end_portal_frame[eye=true]",
            "1*ender_eye",
            "",
        ),
        (
            "oxidized_copper_golem_statue",
            "",
            "oxidized_copper_golem_statue[copper_golem_pose=sitting]",
            "",
            "entity.copper_golem_become_statue",
        ),
        (
            "daylight_detector",
            "",
            "daylight_detector[inverted=true]",
            "",
            "",
        ),
        (
            "bell[attachment=floor,facing=west]",
            "",
            "bell[attachment=floor,facing=west]",
            "",
            "block.bell.use",
        ),
        (
            "lever[face=floor]",
            "",
            "lever[face=floor,powered=true]",
            "",
            "block.lever.click",
        ),
    ];
    for (before, held, after, left, sound) in cases {
        bench
            .world
            .edit_blocks(vec![(TARGET, block(before))])
            .await
            .unwrap();
        let (count, item) = held.split_once('*').unwrap_or(("0", ""));
        bench.hold(item, count.parse().unwrap()).await;
        bench.heard();
        let clicked = bench.click(Face::West, [0.0, 0.5, 0.5]).await;
        // An item without any use on this block is refused without a trace.
        let fine = clicked.as_ref().err().is_none_or(|error| {
            before == after && error.to_string().contains("implemented for this item")
        });
        assert!(fine, "{before} + {held}: {clicked:?}");
        let id = at(&bench.world, TARGET).await;
        assert_eq!(
            id,
            block(after),
            "{before} + {held}: {}",
            bench.block().await
        );
        assert_eq!(bench.items(), counted(left), "{before} + {held}");
        let heard = bench.heard();
        assert_eq!(
            heard.iter().filter(|name| *name == sound).count(),
            usize::from(!sound.is_empty()),
            "{before} + {held}: {heard:?}"
        );
    }
    // A shield in the other hand is raised instead of using the axe.
    let log = vec![(TARGET, block("oak_log"))];
    bench.world.edit_blocks(log).await.unwrap();
    bench.hold("iron_axe", 1).await;
    let items = bench.state.items.as_ref().unwrap();
    let shield = items.item_id("minecraft:shield").unwrap();
    let shield = zerqon_inventory::ItemStack::new(shield, 1, Default::default()).unwrap();
    let change = PluginChange {
        slots: [(40, Some(shield))].into(),
        ..PluginChange::default()
    };
    let inventories = bench.state.inventories.as_ref().unwrap();
    let id = bench.player.id();
    inventories.plugin_change(UUID, id, change).await.unwrap();
    bench.click(Face::West, [0.0, 0.5, 0.5]).await.unwrap();
    assert_eq!(at(&bench.world, TARGET).await, block("oak_log"));
    let fallen = fallen(&bench.state).await;
    for (item, count) in [("bone_meal", 1), ("honeycomb", 3), ("pumpkin_seeds", 4)] {
        assert_eq!(
            fallen.get(&format!("minecraft:{item}")),
            Some(&count),
            "{fallen:?}"
        );
    }
    assert!(fallen.contains_key("minecraft:hanging_roots"), "{fallen:?}");
}

#[tokio::test]
#[ignore = "requires prepared official Minecraft 26.3 data"]
async fn a_cake_feeds_only_the_hungry_and_candles_go_out_before_the_cake_is_eaten() {
    let (bench, block) = Bench::new("survival").await;
    let id = bench.player.id();
    let place = async |name: &str| {
        let edit = vec![(TARGET, block(name))];
        bench.world.edit_blocks(edit).await.unwrap();
    };
    let click = async |height: f32| {
        bench.click(Face::West, [0.0, height, 0.5]).await.unwrap();
        at(&bench.world, TARGET).await
    };
    bench.hold("", 0).await;
    place("cake").await;
    assert_eq!(click(0.3).await, block("cake"), "nobody was hungry");
    bench.state.players.exhaust(UUID, id, 40.0).unwrap();
    for _ in 0..12 {
        bench.state.players.hunger_tick().unwrap();
    }
    let before = bench.state.players.saved_location(UUID, id).unwrap().hunger;
    assert!(before.level < 20, "{before:?}");
    assert_eq!(click(0.3).await, block("cake[bites=1]"));
    let after = bench.state.players.saved_location(UUID, id).unwrap().hunger;
    assert_eq!(after.level, (before.level + 2).min(20));
    place("red_candle_cake[lit=true]").await;
    assert_eq!(click(0.9).await, block("red_candle_cake"));
}

#[tokio::test]
#[ignore = "requires prepared official Minecraft 26.3 data"]
async fn composters_ripen_and_power_rings_bells_plays_notes_and_switches_bulbs() {
    let (mut bench, block) = Bench::new("survival").await;
    let beside = [TARGET[0], TARGET[1], TARGET[2] + 1];
    let set = |name: &str, power: &str| vec![(TARGET, block(name)), (beside, block(power))];
    bench
        .world
        .edit_blocks(set("composter[level=7]", "air"))
        .await
        .unwrap();
    bench.redstone(1..15).await;
    assert_eq!(at(&bench.world, TARGET).await, block("composter[level=7]"));
    bench.redstone(15..30).await;
    assert_eq!(at(&bench.world, TARGET).await, block("composter[level=8]"));
    assert_eq!(bench.heard(), ["block.composter.ready"]);
    let mut tick = 30;
    for (name, powered, sound) in [
        (
            "bell[attachment=floor]",
            "bell[attachment=floor,powered=true]",
            "block.bell.use",
        ),
        (
            "copper_bulb",
            "copper_bulb[lit=true,powered=true]",
            "block.copper_bulb.turn_on",
        ),
        (
            "copper_bulb[lit=true]",
            "copper_bulb[powered=true]",
            "block.copper_bulb.turn_off",
        ),
        (
            "oak_trapdoor",
            "oak_trapdoor[open=true,powered=true]",
            "block.wooden_trapdoor.open",
        ),
        (
            "cherry_fence_gate",
            "cherry_fence_gate[open=true,powered=true]",
            "block.cherry_wood_fence_gate.open",
        ),
    ] {
        bench.world.edit_blocks(set(name, "air")).await.unwrap();
        bench.redstone(tick..tick + 3).await;
        bench.heard();
        let edits = vec![(beside, block("redstone_block"))];
        bench.world.edit_blocks(edits).await.unwrap();
        bench.redstone(tick + 3..tick + 6).await;
        assert_eq!(
            at(&bench.world, TARGET).await,
            block(powered),
            "{name}: {}",
            bench.block().await
        );
        assert_eq!(bench.heard(), [sound], "{name}");
        tick += 6;
    }
}

#[tokio::test]
#[ignore = "requires prepared official Minecraft 26.3 data"]
async fn the_last_eye_opens_the_portal_and_touched_eggs_jump() {
    let (bench, block) = Bench::new("survival").await;
    // The clicked frame closes the western side of the ring.
    let center = [TARGET[0] + 2, TARGET[1], TARGET[2]];
    let mut ring = Vec::new();
    for along in -1..=1 {
        for (offset, facing) in [
            ([-2, along], "east"),
            ([2, along], "west"),
            ([along, -2], "south"),
            ([along, 2], "north"),
        ] {
            let place = [center[0] + offset[0], center[1], center[2] + offset[1]];
            let eye = place != TARGET;
            let frame = format!("end_portal_frame[facing={facing},eye={eye}]");
            ring.push((place, block(&frame)));
        }
    }
    bench.world.edit_blocks(ring).await.unwrap();
    bench.hold("ender_eye", 1).await;
    bench.click(Face::Up, [0.5, 1.0, 0.5]).await.unwrap();
    for x in -1..=1 {
        for z in -1..=1 {
            let place = [center[0] + x, center[1], center[2] + z];
            assert_eq!(at(&bench.world, place).await, block("end_portal"));
        }
    }
    let egg = vec![(TARGET, block("dragon_egg"))];
    bench.world.edit_blocks(egg).await.unwrap();
    bench.hold("", 0).await;
    bench.click(Face::Up, [0.5, 1.0, 0.5]).await.unwrap();
    assert_eq!(at(&bench.world, TARGET).await, block("air"));
}

#[tokio::test]
#[ignore = "requires prepared official Minecraft 26.3 data"]
async fn a_charged_anchor_explodes_outside_the_nether_and_water_saves_the_terrain() {
    let (bench, block) = Bench::new("survival").await;
    let ground = [TARGET[0], TARGET[1] - 1, TARGET[2]];
    bench.hold("", 0).await;
    let anchor = block("respawn_anchor[charges=1]");
    let above = [TARGET[0], TARGET[1] + 1, TARGET[2]];
    let edits = vec![(TARGET, anchor), (above, block("water"))];
    bench.world.edit_blocks(edits).await.unwrap();
    bench.click(Face::West, [0.0, 0.5, 0.5]).await.unwrap();
    assert_eq!(at(&bench.world, ground).await, block("stone"));
    let edits = vec![(TARGET, anchor), (above, block("air"))];
    bench.world.edit_blocks(edits).await.unwrap();
    bench.click(Face::West, [0.0, 0.5, 0.5]).await.unwrap();
    assert_ne!(at(&bench.world, ground).await, block("stone"));
    assert!(bench.inventory.respawn_place().unwrap().is_none());
}

#[tokio::test]
#[ignore = "requires prepared official Minecraft 26.3 data"]
async fn an_anchor_in_the_nether_sets_the_spawn_and_each_return_costs_a_charge() {
    let (bench, block) = Bench::new("survival").await;
    let nether = Arc::clone(bench.state.world_in(Dimension::Nether).unwrap());
    let mut edits = Vec::new();
    for x in 5..=11 {
        for z in 5..=11 {
            edits.push(([x, 103, z], block("netherrack")));
            for y in 104..108 {
                edits.push(([x, y, z], block("air")));
            }
        }
    }
    nether.edit_blocks(edits).await.unwrap();
    let anchor = block("respawn_anchor[charges=2]");
    nether.edit_blocks(vec![(TARGET, anchor)]).await.unwrap();
    let place = Place {
        xyz: [6.5, 104.0, 8.5],
        yaw: -90.0,
        pitch: 0.0,
        on_ground: true,
    };
    let there = Some(Dimension::Nether);
    let players = &bench.state.players;
    assert!(players.teleport_in(UUID, there, place).unwrap());
    if players.snapshot_of(UUID).unwrap().unwrap().dimension != Dimension::Nether {
        // The connection finishes a change of the dimension.
        let id = bench.player.id();
        players
            .change_dimension(UUID, id, Dimension::Nether, place, &bench.receiver)
            .unwrap();
    }
    bench.hold("", 0).await;
    bench.click(Face::West, [0.0, 0.5, 0.5]).await.unwrap();
    let spawn = bench.inventory.respawn_place().unwrap().unwrap();
    assert_eq!(
        (spawn.dimension, spawn.position),
        (Dimension::Nether, TARGET)
    );
    assert!(!spawn.forced);
    let rules = bench.state.blocks.as_ref().unwrap();
    for left in [1, 0] {
        let exit = nether.anchor_exit(TARGET, rules, true).await.unwrap();
        assert_eq!(exit.unwrap().xyz, [8.5, 104.0, 7.5]);
        let expected = block(&format!("respawn_anchor[charges={left}]"));
        assert_eq!(at(&nether, TARGET).await, expected);
    }
    let exit = nether.anchor_exit(TARGET, rules, true).await.unwrap();
    assert!(exit.is_none());
}

impl Bench {
    async fn holder(&self, at: [i32; 3]) -> crate::holder::Holder {
        let (id, record) = self.world.block_record(at).await.unwrap();
        let rules = self.state.blocks.as_ref().unwrap();
        let block = rules.state(zerqon_blocks::StateId(id)).unwrap();
        let items = self.state.items.as_ref().unwrap();
        crate::holder::Holder::read(block.key(), record.as_deref(), items).unwrap()
    }

    /// The names of the items in a block; empty slots are dots.
    async fn kept(&self, at: [i32; 3]) -> String {
        let items = self.state.items.as_ref().unwrap();
        let holder = self.holder(at).await;
        let names: Vec<_> = holder
            .slots
            .iter()
            .map(|slot| match slot {
                Some(stack) => {
                    let key = &items.item(stack.item()).unwrap().key;
                    let name = key.trim_start_matches("minecraft:");
                    format!("{}*{name}", stack.count())
                }
                None => ".".into(),
            })
            .collect();
        names.join(" ")
    }

    async fn place(&self, blocks: &[([i32; 3], u32)]) {
        self.world.edit_blocks(blocks.to_vec()).await.unwrap();
    }
}

#[tokio::test]
#[ignore = "requires prepared official Minecraft 26.3 data"]
async fn blocks_take_and_return_items_and_tell_comparators_about_them() {
    let (mut bench, block) = Bench::new("survival").await;
    let behind = [TARGET[0], TARGET[1], TARGET[2] + 1];
    let comparator = block("comparator[facing=north]");
    let dust = [behind[0], behind[1], behind[2] + 1];
    let wire = block("redstone_wire");
    let mut tick = 1;
    // Block, held item, hit height and depth; then the block, its items, what
    // is left, the sound and the reading of a comparator.
    let cases = [
        (
            "jukebox",
            "1*music_disc_cat",
            [0.5, 0.5],
            "jukebox[has_record=true]",
            "1*music_disc_cat",
            "",
            "",
            2,
        ),
        ("", "1*stick", [0.5, 0.5], "jukebox", ".", "1*stick", "", 0),
        (
            "lectern[facing=west]",
            "1*writable_book",
            [0.5, 0.5],
            "lectern[facing=west,has_book=true]",
            "1*writable_book",
            "",
            "item.book.put",
            15,
        ),
        (
            "chiseled_bookshelf[facing=west]",
            "2*enchanted_book",
            [0.2, 0.9],
            "chiseled_bookshelf[facing=west,slot_5_occupied=true]",
            ". . . . . 1*enchanted_book",
            "1*enchanted_book",
            "block.chiseled_bookshelf.insert.enchanted",
            6,
        ),
        (
            "",
            "2*book",
            [0.8, 0.5],
            "chiseled_bookshelf[facing=west,slot_1_occupied=true,slot_5_occupied=true]",
            ". 1*book . . . 1*enchanted_book",
            "1*book",
            "block.chiseled_bookshelf.insert",
            2,
        ),
        (
            "",
            "1*stick",
            [0.2, 0.9],
            "chiseled_bookshelf[facing=west,slot_1_occupied=true]",
            ". 1*book . . . .",
            "1*stick 1*enchanted_book",
            "block.chiseled_bookshelf.pickup.enchanted",
            6,
        ),
        (
            "",
            "1*stick",
            [0.2, 0.9],
            "chiseled_bookshelf[facing=west,slot_1_occupied=true]",
            ". 1*book . . . .",
            "1*stick",
            "",
            6,
        ),
        (
            "decorated_pot",
            "3*stick",
            [0.5, 0.5],
            "decorated_pot",
            "1*stick",
            "2*stick",
            "block.decorated_pot.insert",
            1,
        ),
        (
            "",
            "3*stick",
            [0.5, 0.5],
            "decorated_pot",
            "2*stick",
            "2*stick",
            "block.decorated_pot.insert",
            1,
        ),
        (
            "",
            "1*stone",
            [0.5, 0.5],
            "decorated_pot",
            "2*stick",
            "1*stone",
            "block.decorated_pot.insert_fail",
            1,
        ),
        (
            "",
            "",
            [0.5, 0.5],
            "decorated_pot",
            "2*stick",
            "",
            "block.decorated_pot.insert_fail",
            1,
        ),
        (
            "oak_shelf[facing=west]",
            "7*stone",
            [0.5, 0.1],
            "oak_shelf[facing=west]",
            "7*stone . .",
            "",
            "block.shelf.place_item",
            0,
        ),
        (
            "",
            "3*dirt",
            [0.5, 0.1],
            "oak_shelf[facing=west]",
            "3*dirt . .",
            "7*stone",
            "block.shelf.single_swap",
            0,
        ),
        (
            "",
            "",
            [0.5, 0.1],
            "oak_shelf[facing=west]",
            ". . .",
            "3*dirt",
            "block.shelf.take_item",
            0,
        ),
        (
            "campfire",
            "2*beef",
            [0.5, 0.5],
            "campfire",
            "1*beef . . .",
            "1*beef",
            "",
            0,
        ),
        (
            "",
            "2*porkchop",
            [0.5, 0.5],
            "campfire",
            "1*beef 1*porkchop . .",
            "1*porkchop",
            "",
            0,
        ),
    ];
    for (before, held, [height, depth], after, kept, left, sound, reading) in cases {
        let name = format!("{before} -> {after} + {held}");
        if !before.is_empty() {
            let air = block("air");
            bench
                .place(&[(TARGET, air), (behind, air), (dust, air)])
                .await;
            bench.place(&[(TARGET, block(before))]).await;
            bench.place(&[(behind, comparator), (dust, wire)]).await;
        }
        let (count, item) = held.split_once('*').unwrap_or(("0", ""));
        bench.hold(item, count.parse().unwrap()).await;
        bench.heard();
        bench.click(Face::West, [0.0, height, depth]).await.unwrap();
        let id = at(&bench.world, TARGET).await;
        assert_eq!(id, block(after), "{name}: {}", bench.block().await);
        assert_eq!(bench.kept(TARGET).await, kept, "{name}");
        assert_eq!(bench.items(), counted(left), "{name}");
        let heard = bench.heard();
        let wanted: Vec<_> = (!sound.is_empty()).then_some(sound).into_iter().collect();
        assert_eq!(heard, wanted, "{name}");
        bench.redstone(tick..tick + 8).await;
        tick += 8;
        let read = (0..=15)
            .find(|power| {
                let wires = ["none", "side"].map(|side| {
                    block(&format!(
                        "redstone_wire[north=side,south=side,east={side},west={side},power={power}]"
                    ))
                });
                wires.contains(&now(&bench, dust))
            })
            .unwrap_or(99);
        // A shelf is only read from its back.
        assert_eq!(read, reading, "{name}");
    }
}

fn now(bench: &Bench, [x, y, z]: [i32; 3]) -> u32 {
    let chunks = bench.world.chunk_index().unwrap();
    let chunk = &chunks[&(x.div_euclid(16), z.div_euclid(16))];
    chunk
        .get_block(x.rem_euclid(16) as u8, y, z.rem_euclid(16) as u8)
        .unwrap()
}

#[tokio::test]
#[ignore = "requires prepared official Minecraft 26.3 data"]
async fn stored_items_fall_out_of_mined_and_exploded_blocks() {
    let (bench, block) = Bench::new("creative").await;
    bench.place(&[(TARGET, block("decorated_pot"))]).await;
    for _ in 0..3 {
        bench.hold("diamond", 1).await;
        bench.click(Face::West, [0.0, 0.5, 0.5]).await.unwrap();
    }
    assert_eq!(bench.kept(TARGET).await, "3*diamond");
    let [x, y, z] = TARGET;
    let request = zerqon_inventory::PlayerActionRequest {
        action: zerqon_inventory::PlayerAction::StartDestroyBlock,
        block: BlockPosition { x, y, z },
        face: Face::Up,
        sequence: 1,
    };
    bench.hold("", 0).await;
    let action = BlockInteraction::Break(request);
    let id = bench.player.id();
    bench
        .state
        .edit_block(UUID, id, &bench.inventory, action)
        .await
        .unwrap();
    let found = fallen(&bench.state).await;
    assert_eq!(found.get("minecraft:diamond"), Some(&3), "{found:?}");

    let anchor = [x, y, z + 1];
    bench
        .place(&[
            (TARGET, block("jukebox")),
            (anchor, block("respawn_anchor[charges=1]")),
        ])
        .await;
    bench.hold("music_disc_cat", 1).await;
    bench.click(Face::West, [0.0, 0.5, 0.5]).await.unwrap();
    let anchored = bench.state.blocks.as_ref().unwrap();
    let state = anchored
        .state(zerqon_blocks::StateId(at(&bench.world, anchor).await))
        .unwrap();
    let hand = Hand::Main;
    bench.hold("", 0).await;
    let used = bench
        .state
        .use_anchor(UUID, id, &bench.inventory, hand, anchor, state)
        .await;
    assert!(used.unwrap());
    assert_eq!(at(&bench.world, TARGET).await, block("air"));
    let found = fallen(&bench.state).await;
    assert_eq!(found.get("minecraft:music_disc_cat"), Some(&1), "{found:?}");
}

#[tokio::test]
#[ignore = "requires prepared official Minecraft 26.3 data"]
async fn food_cooks_on_a_campfire_only_while_it_burns() {
    let (bench, block) = Bench::new("survival").await;
    bench.place(&[(TARGET, block("campfire[lit=false]"))]).await;
    bench.hold("beef", 1).await;
    bench.click(Face::West, [0.0, 0.5, 0.5]).await.unwrap();
    for tick in 1..=130 {
        bench.state.tick_furnaces(tick * 5).await.unwrap();
    }
    assert_eq!(bench.kept(TARGET).await, "1*beef . . .");
    // The food stays while the fire is lit.
    bench.place(&[(TARGET, block("campfire"))]).await;
    for tick in 1..=119 {
        bench.state.tick_furnaces(tick * 5).await.unwrap();
    }
    assert_eq!(bench.kept(TARGET).await, "1*beef . . .");
    assert!(fallen(&bench.state).await.is_empty());
    bench.state.tick_furnaces(600).await.unwrap();
    assert_eq!(bench.kept(TARGET).await, ". . . .");
    let found = fallen(&bench.state).await;
    assert_eq!(found.get("minecraft:cooked_beef"), Some(&1), "{found:?}");
}

#[tokio::test]
#[ignore = "requires prepared official Minecraft 26.3 data"]
async fn a_jukebox_gives_a_signal_until_the_song_is_over() {
    let (bench, block) = Bench::new("survival").await;
    let lamp = [TARGET[0], TARGET[1], TARGET[2] + 1];
    bench
        .place(&[(TARGET, block("jukebox")), (lamp, block("redstone_lamp"))])
        .await;
    bench.redstone(1..4).await;
    bench.hold("music_disc_11", 1).await;
    bench.click(Face::West, [0.0, 0.5, 0.5]).await.unwrap();
    bench.redstone(4..8).await;
    assert_eq!(
        at(&bench.world, lamp).await,
        block("redstone_lamp[lit=true]")
    );
    // 71 seconds of music and one more.
    bench.redstone(1400..1410).await;
    assert_eq!(
        at(&bench.world, lamp).await,
        block("redstone_lamp[lit=true]")
    );
    bench.redstone(1445..1455).await;
    assert_eq!(at(&bench.world, lamp).await, block("redstone_lamp"));
    assert_eq!(bench.kept(TARGET).await, "1*music_disc_11");
}

#[tokio::test]
#[ignore = "requires prepared official Minecraft 26.3 data"]
async fn powered_shelves_join_and_swap_the_whole_hotbar() {
    let (mut bench, block) = Bench::new("survival").await;
    let [x, y, z] = TARGET;
    // Seen from the west, the left end lies to the north.
    let row: Vec<_> = (-1..=2).map(|step| [x, y, z + step]).collect();
    for &at in &row {
        bench.place(&[(at, block("oak_shelf[facing=west]"))]).await;
        bench
            .place(&[([at[0] + 1, y, at[2]], block("redstone_block"))])
            .await;
        bench.redstone(1..3).await;
    }
    let part = |part: &str| {
        block(&format!(
            "oak_shelf[facing=west,powered=true,side_chain={part}]"
        ))
    };
    let parts = ["left", "center", "right", "unconnected"];
    for (at_, wanted) in row.iter().zip(parts) {
        assert_eq!(at(&bench.world, *at_).await, part(wanted), "{at_:?}");
    }
    bench.hold("stone", 5).await;
    bench.heard();
    bench.click(Face::West, [0.0, 0.5, 0.5]).await.unwrap();
    assert_eq!(bench.kept(row[0]).await, "5*stone . .");
    assert!(bench.items().is_empty());
    assert_eq!(bench.heard(), ["block.shelf.multi_swap"]);
    bench.click(Face::West, [0.0, 0.5, 0.5]).await.unwrap();
    assert_eq!(bench.items(), counted("5*stone"));
    // The end of the row falls off, and the rest stays together.
    bench.place(&[(row[0], block("air"))]).await;
    bench.redstone(3..6).await;
    assert_eq!(at(&bench.world, row[1]).await, part("left"));
    assert_eq!(at(&bench.world, row[2]).await, part("right"));
    let source = [x + 1, y, row[2][2]];
    bench.place(&[(source, block("air"))]).await;
    bench.redstone(6..9).await;
    assert_eq!(
        at(&bench.world, row[2]).await,
        block("oak_shelf[facing=west]")
    );
}

#[tokio::test]
#[ignore = "requires prepared official Minecraft 26.3 data"]
async fn hoppers_feed_jukeboxes_bookshelves_and_pots() {
    let (bench, block) = Bench::new("survival").await;
    let above = [TARGET[0], TARGET[1] + 1, TARGET[2]];
    for (target, item, after, kept, left) in [
        (
            "jukebox",
            "music_disc_cat",
            "jukebox[has_record=true]",
            "1*music_disc_cat",
            0,
        ),
        ("jukebox", "stick", "jukebox", ".", 2),
        (
            "chiseled_bookshelf",
            "book",
            "chiseled_bookshelf[slot_0_occupied=true,slot_1_occupied=true]",
            "1*book 1*book . . . .",
            0,
        ),
        ("decorated_pot", "stick", "decorated_pot", "2*stick", 0),
        ("oak_shelf", "stick", "oak_shelf", "2*stick . .", 0),
    ] {
        let air = block("air");
        bench.place(&[(above, air), (TARGET, air)]).await;
        bench
            .place(&[
                (TARGET, block(target)),
                (above, block("hopper[facing=down]")),
            ])
            .await;
        let items = bench.state.items.as_ref().unwrap();
        let id = items.item_id(&format!("minecraft:{item}")).unwrap();
        let count = if item.starts_with("music") { 1 } else { 2 };
        let stack = zerqon_inventory::ItemStack::new(id, count, Default::default()).unwrap();
        let slots = [(0, Some(stack))].into();
        let filled = bench.world.set_container_slots(&bench.state, above, slots);
        assert!(filled.await.unwrap());
        for _ in 0..3 {
            bench.world.tick_hoppers(&bench.state).await.unwrap();
        }
        let name = format!("{target} + {item}");
        assert_eq!(at(&bench.world, TARGET).await, block(after), "{name}");
        assert_eq!(bench.kept(TARGET).await, kept, "{name}");
        let (_, record) = bench.world.block_record(above).await.unwrap();
        let text = String::from_utf8(record.unwrap()).unwrap();
        assert_eq!(text.contains(item), left > 0, "{name}: {text}");
    }
}

#[tokio::test]
#[ignore = "requires prepared official Minecraft 26.3 data"]
async fn books_are_written_signed_and_read_from_a_lectern() {
    let (mut bench, block) = Bench::new("survival").await;
    let id = bench.player.id();
    bench.hold("writable_book", 1).await;
    let text = |out: &mut Vec<u8>, text: &str| {
        out.push(text.len() as u8);
        out.extend_from_slice(text.as_bytes());
    };
    let mut packet = vec![0, 3];
    for page in ["one", "two \"quoted\"", "three"] {
        text(&mut packet, page);
    }
    let mut draft = packet.clone();
    draft.push(0);
    bench.state.book_written(UUID, id, &draft).await.unwrap();
    assert_eq!(bench.items(), counted("1*writable_book"));
    packet.push(1);
    text(&mut packet, "Diary");
    assert!(
        bench
            .state
            .book_written(UUID, id, &packet[1..])
            .await
            .is_err()
    );
    bench.state.book_written(UUID, id, &packet).await.unwrap();
    assert_eq!(bench.items(), counted("1*written_book"));
    // A signed book cannot be written again.
    bench.state.book_written(UUID, id, &draft).await.unwrap();
    assert_eq!(bench.items(), counted("1*written_book"));

    let below = [TARGET[0], TARGET[1] - 1, TARGET[2]];
    let lamp = [below[0], below[1] - 1, below[2]];
    bench
        .place(&[
            (TARGET, block("lectern[facing=west]")),
            (lamp, block("redstone_lamp")),
        ])
        .await;
    bench.redstone(1..3).await;
    bench.click(Face::West, [0.0, 0.5, 0.5]).await.unwrap();
    let holder = bench.holder(TARGET).await;
    let book = holder.slots[0].as_ref().unwrap();
    assert_eq!(crate::holder::pages(book), 3);
    let value = book.patch().added().values().next().unwrap().to_json();
    assert_eq!(value["title"], "Diary");
    assert_eq!(value["author"], "Builder");
    while bench.receiver.try_recv().is_ok() {}
    bench.click(Face::West, [0.0, 0.5, 0.5]).await.unwrap();
    let mut opened = Vec::new();
    while let Ok(batch) = bench.receiver.try_recv() {
        opened.extend(batch.into_iter().map(|packet| packet.to_vec()));
    }
    let window: Vec<_> = opened.iter().filter(|p| p.get(1) == Some(&111)).collect();
    assert_eq!(
        window.iter().map(|p| p[0]).collect::<Vec<_>>(),
        [60, 18, 19]
    );

    let press = async |button: u8| {
        bench
            .state
            .lectern_packet(UUID, id, &bench.inventory, 17, &[111, button], true)
            .await
            .unwrap()
    };
    assert!(press(2).await);
    assert_eq!(bench.holder(TARGET).await.numbers, [1]);
    assert_eq!(
        at(&bench.world, TARGET).await,
        block("lectern[facing=west,has_book=true,powered=true]")
    );
    bench.redstone(3..4).await;
    // The pulse goes through the block below.
    assert_eq!(
        at(&bench.world, lamp).await,
        block("redstone_lamp[lit=true]")
    );
    bench.redstone(4..12).await;
    assert_eq!(at(&bench.world, lamp).await, block("redstone_lamp"));
    assert!(press(102).await);
    assert!(press(2).await);
    assert_eq!(bench.holder(TARGET).await.numbers, [2]);
    assert!(press(3).await);
    assert_eq!(
        at(&bench.world, TARGET).await,
        block("lectern[facing=west]")
    );
    assert_eq!(bench.items(), counted("1*written_book"));
    assert!(bench.holder(TARGET).await.slots[0].is_none());
}
