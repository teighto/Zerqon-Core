//! Redstone, pistons, hoppers and falling blocks through a real server.
use super::*;
use zerqon_blocks::{Catalog, StateId};

type Pos = [i32; 3];
// Entity types in the registry of the official 26.3 server.
const ARROW: i32 = 6;
const ITEM: i32 = 72;
const SNOWBALL: i32 = 123;
const TNT: i32 = 136;

struct Site {
    _directory: tempfile::TempDir,
    server: Server,
    client: Client,
    blocks: Catalog,
    sequence: i32,
}

impl Site {
    async fn new() -> Self {
        let directory = tempfile::tempdir().unwrap();
        let server = Server::start_in_mode(directory.path(), "creative");
        let client = Client::join(&server.address, "Engineer").await;
        Self {
            _directory: directory,
            server,
            client,
            blocks: Catalog::embedded().unwrap(),
            sequence: 900,
        }
    }

    async fn set(&mut self, [x, y, z]: Pos, block: &str) {
        let command = format!("setblock {x} {y} {z} minecraft:{block}");
        self.server
            .confirmed(&command, "Changed the block at")
            .await;
    }

    async fn click(&mut self, at: Pos) {
        self.sequence += 1;
        // Stand beside the block, within reach.
        let [x, y, z] = at.map(f64::from);
        let beside = [x + 0.5, y + 1.0, z - 1.5];
        self.server.command(&format!(
            "tp Engineer {} {} {}",
            beside[0], beside[1], beside[2]
        ));
        // The player may already stand there. A click sent before the teleport
        // is confirmed would be ignored, so wait for the packet itself.
        self.client.position = [f64::NAN; 3];
        while self.client.position != beside {
            let (id, body) = timeout(Duration::from_secs(5), self.client.read())
                .await
                .expect("teleport to the clicked block");
            self.client.inspect(id, &body).await;
        }
        self.client.use_block(at, self.sequence).await;
    }

    fn matches(&self, at: Pos, block: &str, property: Option<(&str, &str)>) -> bool {
        self.client.block_updates.get(&at).is_some_and(|&id| {
            let state = self.blocks.state(StateId(id as u32)).unwrap();
            state.key() == format!("minecraft:{block}")
                && property.is_none_or(|(name, value)| state.property(name) == Some(value))
        })
    }

    async fn within(&mut self, limit: u64, at: Pos, block: &str, property: Option<(&str, &str)>) {
        let started = std::time::Instant::now();
        while !self.matches(at, block, property) {
            let left = Duration::from_millis(limit).saturating_sub(started.elapsed());
            let Ok((id, body)) = timeout(left, self.client.read()).await else {
                let found = self.client.block_updates.get(&at).map(|&id| {
                    let state = self.blocks.state(StateId(id as u32)).unwrap();
                    format!(
                        "{} {:?}",
                        state.key(),
                        property.map(|(name, _)| state.property(name))
                    )
                });
                panic!("{at:?} is {found:?}, expected {block} {property:?}");
            };
            self.client.inspect(id, &body).await;
        }
    }

    async fn expect(&mut self, at: Pos, block: &str, property: Option<(&str, &str)>) {
        self.within(20_000, at, block, property).await;
    }

    async fn finish(mut self) {
        drop(self.client);
        self.server.player_left("Engineer").await;
        self.server.stop().await;
    }
}

#[tokio::test]
#[ignore = "requires prepared official Minecraft 26.3 data"]
async fn levers_wires_torches_repeaters_and_buttons_drive_lamps_and_doors() {
    let mut site = Site::new().await;
    // Lever, four wires and a repeater into a lamp.
    site.set([2, 64, 4], "lever[face=floor,facing=north]").await;
    for x in 3..=6 {
        site.set([x, 64, 4], "redstone_wire").await;
    }
    site.set([7, 64, 4], "repeater[facing=west,delay=4]").await;
    site.set([8, 64, 4], "redstone_lamp").await;
    // A torch on a block that the same wire powers.
    site.set([6, 64, 5], "stone").await;
    site.set([6, 64, 6], "redstone_wall_torch[facing=south]")
        .await;
    site.click([2, 64, 4]).await;
    site.expect([3, 64, 4], "redstone_wire", Some(("power", "15")))
        .await;
    site.expect([6, 64, 4], "redstone_wire", Some(("power", "12")))
        .await;
    site.expect([8, 64, 4], "redstone_lamp", Some(("lit", "true")))
        .await;
    site.click([2, 64, 4]).await;
    site.expect([8, 64, 4], "redstone_lamp", Some(("lit", "false")))
        .await;
    // A button opens an iron door and releases it again.
    site.set([4, 64, 8], "iron_door[half=lower,facing=north]")
        .await;
    site.set([4, 65, 8], "iron_door[half=upper,facing=north]")
        .await;
    site.set([5, 64, 8], "stone_button[face=floor,facing=north]")
        .await;
    site.click([5, 64, 8]).await;
    site.expect([4, 65, 8], "iron_door", Some(("open", "true")))
        .await;
    site.expect([4, 64, 8], "iron_door", Some(("open", "false")))
        .await;
    // Wire falls off when its support goes away.
    site.set([4, 63, 4], "air").await;
    site.expect([4, 64, 4], "air", None).await;
    site.finish().await;
}

#[tokio::test]
#[ignore = "requires prepared official Minecraft 26.3 data"]
async fn clocks_in_many_chunks_do_not_stop_other_circuits() {
    let mut site = Site::new().await;
    site.set([-6, 64, -6], "lever[face=floor,facing=north]")
        .await;
    site.set([-5, 64, -6], "redstone_lamp").await;
    for [x, z] in [
        [4, 4],
        [20, 4],
        [4, 20],
        [20, 20],
        [-12, 4],
        [4, -12],
        [20, -12],
        [-12, 20],
    ] {
        site.set([x, 64, z], "stone").await;
        site.set([x + 1, 64, z + 1], "redstone_wire").await;
        site.set([x + 1, 64, z + 2], "redstone_wire").await;
        site.set([x, 64, z + 2], "redstone_wire").await;
        site.set([x, 64, z + 1], "repeater[facing=south]").await;
        site.set([x + 1, 64, z], "redstone_wall_torch[facing=east]")
            .await;
    }
    for _ in 0..2 {
        site.expect([21, 64, 20], "redstone_wall_torch", Some(("lit", "false")))
            .await;
        site.expect([21, 64, 20], "redstone_wall_torch", Some(("lit", "true")))
            .await;
    }
    for lit in ["true", "false", "true", "false"] {
        site.click([-6, 64, -6]).await;
        // Every batch waits for the disk, and that of a test machine may take
        // a whole tick for one. Without fair turns the lamp never changes.
        site.within(10_000, [-5, 64, -6], "redstone_lamp", Some(("lit", lit)))
            .await;
    }
    site.finish().await;
}

#[tokio::test]
#[ignore = "requires prepared official Minecraft 26.3 data"]
async fn pistons_push_and_pull_blocks_and_stop_at_obsidian() {
    let mut site = Site::new().await;
    // Slime would also hold on to the ground, so the machine hangs in the air.
    site.set([2, 66, 4], "stone").await;
    site.set([3, 67, 4], "sticky_piston[facing=east]").await;
    site.set([4, 67, 4], "slime_block").await;
    site.set([5, 67, 4], "stone").await;
    site.set([4, 68, 4], "oak_planks").await;
    site.set([2, 67, 4], "lever[face=floor,facing=north]").await;
    site.click([2, 67, 4]).await;
    site.expect([3, 67, 4], "sticky_piston", Some(("extended", "true")))
        .await;
    site.expect([4, 67, 4], "piston_head", Some(("type", "sticky")))
        .await;
    site.expect([5, 67, 4], "slime_block", None).await;
    site.expect([6, 67, 4], "stone", None).await;
    site.expect([5, 68, 4], "oak_planks", None).await;
    site.click([2, 67, 4]).await;
    site.expect([3, 67, 4], "sticky_piston", Some(("extended", "false")))
        .await;
    site.expect([4, 67, 4], "slime_block", None).await;
    site.expect([4, 68, 4], "oak_planks", None).await;
    site.expect([5, 67, 4], "stone", None).await;
    site.expect([6, 67, 4], "air", None).await;
    // Plants and torches break; obsidian does not move.
    site.set([3, 64, 8], "piston[facing=east]").await;
    site.set([4, 64, 8], "short_grass").await;
    site.set([2, 64, 8], "lever[face=floor,facing=north]").await;
    site.click([2, 64, 8]).await;
    site.expect([4, 64, 8], "piston_head", Some(("type", "normal")))
        .await;
    site.set([3, 64, 11], "piston[facing=east]").await;
    site.set([4, 64, 11], "obsidian").await;
    site.set([2, 64, 11], "lever[face=floor,facing=north]")
        .await;
    site.click([2, 64, 11]).await;
    site.expect([2, 64, 11], "lever", Some(("powered", "true")))
        .await;
    tokio::time::sleep(Duration::from_millis(500)).await;
    site.client.ordered_snapshot().await;
    assert!(site.matches([4, 64, 11], "obsidian", None));
    assert!(site.matches([3, 64, 11], "piston", Some(("extended", "false"))));
    site.finish().await;
}

#[tokio::test]
#[ignore = "requires prepared official Minecraft 26.3 data"]
async fn hoppers_keep_their_speed_among_many_others_and_obey_redstone() {
    let mut site = Site::new().await;
    // Fillers that have nothing to move, but still take part.
    site.server
        .confirmed(
            "fill -14 64 8 -5 65 27 minecraft:hopper",
            "Successfully filled",
        )
        .await;
    site.set([2, 63, 3], "chest").await;
    site.set([2, 64, 3], "hopper[facing=down]").await;
    site.set([2, 65, 3], "chest").await;
    site.client.creative_stack(36, stone(8)).await;
    site.click([2, 65, 3]).await;
    let slots = site.client.snapshot.slots.len();
    // The first hotbar slot follows the 27 chest and 27 storage slots.
    assert_eq!(slots, 63);
    site.client.menu_click(54, 0, 1).await;
    site.client.close_menu().await;
    // Eight items need 64 ticks, plus one stage through the hopper.
    site.server.live_through(100).await;
    site.click([2, 63, 3]).await;
    assert_eq!(site.client.snapshot.slots[0], stone(8));
    site.client.close_menu().await;

    site.set([3, 64, 3], "redstone_block").await;
    site.expect([2, 64, 3], "hopper", Some(("enabled", "false")))
        .await;
    site.client.creative_stack(36, stone(2)).await;
    site.click([2, 65, 3]).await;
    site.client.menu_click(54, 0, 1).await;
    site.client.close_menu().await;
    tokio::time::sleep(Duration::from_millis(1500)).await;
    site.click([2, 65, 3]).await;
    assert_eq!(site.client.snapshot.slots[0], stone(2));
    site.client.close_menu().await;
    site.finish().await;
}

#[tokio::test]
#[ignore = "requires prepared official Minecraft 26.3 data"]
async fn falling_blocks_land_replace_plants_and_harden_in_water() {
    let mut site = Site::new().await;
    site.set([3, 70, 4], "sand").await;
    site.expect([3, 64, 4], "sand", None).await;
    site.expect([3, 70, 4], "air", None).await;
    site.set([5, 64, 4], "short_grass").await;
    site.set([5, 67, 4], "gravel").await;
    site.expect([5, 64, 4], "gravel", None).await;
    site.set([7, 64, 4], "water").await;
    site.set([7, 67, 4], "red_concrete_powder").await;
    site.expect([7, 64, 4], "red_concrete", None).await;
    // Removing the support starts a fall.
    site.set([3, 63, 4], "air").await;
    site.expect([3, 63, 4], "sand", None).await;
    site.finish().await;
}

#[tokio::test]
#[ignore = "requires prepared official Minecraft 26.3 data"]
async fn redstone_lights_tnt_and_plates_follow_the_player() {
    let mut site = Site::new().await;
    // The player places the plate, stands on it and walks away.
    let plate = site.blocks.item_id("minecraft:oak_pressure_plate").unwrap() as i32;
    site.client.creative_stack(36, item_stack(plate, 1)).await;
    site.click([6, 63, 4]).await;
    site.expect([6, 64, 4], "oak_pressure_plate", Some(("powered", "false")))
        .await;
    site.set([7, 64, 4], "redstone_lamp").await;
    site.server.command("tp Engineer 6.5 64 4.5");
    site.expect([6, 64, 4], "oak_pressure_plate", Some(("powered", "true")))
        .await;
    site.expect([7, 64, 4], "redstone_lamp", Some(("lit", "true")))
        .await;
    // It stays down for as long as somebody stands there.
    tokio::time::sleep(Duration::from_millis(2500)).await;
    site.client.ordered_snapshot().await;
    assert!(site.matches([6, 64, 4], "oak_pressure_plate", Some(("powered", "true"))));
    site.server.command("tp Engineer 0.5 64 0.5");
    site.expect([7, 64, 4], "redstone_lamp", Some(("lit", "false")))
        .await;
    assert!(site.matches([6, 64, 4], "oak_pressure_plate", Some(("powered", "false"))));

    site.set([10, 64, 4], "tnt").await;
    site.set([11, 64, 4], "dirt").await;
    site.set([9, 64, 4], "redstone_block").await;
    site.expect([10, 64, 4], "air", None).await;
    // The primed entity explodes four seconds later and takes the dirt with it.
    site.expect([11, 64, 4], "air", None).await;
    site.finish().await;
}

impl Site {
    /// Puts items into the first slots of the container at `at`.
    async fn stock(&mut self, at: Pos, size: i16, item: &str, count: i32) -> i32 {
        let data = Path::new(env!("CARGO_MANIFEST_DIR")).join(".cache/vanilla/26.3");
        let items = zerqon_inventory::ItemCatalog::load(&data).unwrap();
        let mut stack = stone(count).unwrap();
        stack.item = items.item_id(&format!("minecraft:{item}")).unwrap().0 as i32;
        self.client.creative_stack(36, Some(stack)).await;
        self.click(at).await;
        assert_eq!(self.client.snapshot.slots.len(), size as usize + 36);
        self.client.menu_click(size + 27, 0, 1).await;
        self.client.close_menu().await;
        self.client.creative_stack(36, None).await;
        items.item_id(&format!("minecraft:{item}")).unwrap().0 as i32
    }

    /// Waits for a new entity of the type with this registry number.
    async fn appears(&mut self, kind: i32) {
        timeout(Duration::from_secs(8), async {
            loop {
                let (id, body) = self.client.read().await;
                self.client.inspect(id, &body).await;
                if id == 1 {
                    let mut body = body.as_slice();
                    get_varint(&mut body).unwrap();
                    take(&mut body, 16).unwrap();
                    if get_varint(&mut body).unwrap() == kind {
                        break;
                    }
                }
            }
        })
        .await
        .unwrap_or_else(|_| panic!("no entity of type {kind} appeared"));
    }

    /// Waits until a dispenser has this state, as far as it was ever seen.
    async fn triggered(&mut self, at: Pos, wanted: bool) {
        let wait = async {
            loop {
                let known = self.client.block_updates.get(&at).map(|&id| {
                    let state = self.blocks.state(StateId(id as u32)).unwrap();
                    state.property("triggered") == Some("true")
                });
                if known.unwrap_or(false) == wanted {
                    break;
                }
                let (id, body) = self.client.read().await;
                self.client.inspect(id, &body).await;
            }
        };
        let done = timeout(Duration::from_secs(20), wait).await;
        assert!(done.is_ok(), "{at:?} is never triggered={wanted}");
    }

    async fn pulse(&mut self, at: Pos) {
        // The part behind the signal must notice both of its ends.
        let part = [at[0] + 1, at[1], at[2]];
        self.triggered(part, false).await;
        self.set(at, "redstone_block").await;
        self.triggered(part, true).await;
        self.set(at, "air").await;
    }
}

#[tokio::test]
#[ignore = "requires prepared official Minecraft 26.3 data"]
async fn observers_report_changes_and_comparators_measure_and_subtract() {
    let mut site = Site::new().await;
    // The observer looks north. Its back powers the wire behind it.
    site.set([2, 64, 4], "observer[facing=north]").await;
    site.set([2, 64, 5], "redstone_wire").await;
    site.set([2, 64, 3], "stone").await;
    site.expect([2, 64, 5], "redstone_wire", Some(("power", "15")))
        .await;
    site.expect([2, 64, 4], "observer", Some(("powered", "false")))
        .await;
    site.expect([2, 64, 5], "redstone_wire", Some(("power", "0")))
        .await;

    // Seven slices of cake read 14, each eaten one takes 2 away.
    site.set([4, 64, 4], "cake").await;
    site.set([5, 64, 4], "comparator[facing=west]").await;
    site.set([6, 64, 4], "redstone_wire").await;
    site.expect([6, 64, 4], "redstone_wire", Some(("power", "14")))
        .await;
    site.set([4, 64, 4], "cake[bites=2]").await;
    site.expect([6, 64, 4], "redstone_wire", Some(("power", "10")))
        .await;
    // A side signal of 13 is stronger, so comparing gives nothing.
    site.set([5, 64, 5], "redstone_wire").await;
    site.set([5, 64, 6], "redstone_wire").await;
    site.set([5, 64, 7], "redstone_wire").await;
    site.set([5, 64, 8], "redstone_block").await;
    site.expect([6, 64, 4], "redstone_wire", Some(("power", "0")))
        .await;
    site.set([4, 64, 4], "cake").await;
    site.expect([6, 64, 4], "redstone_wire", Some(("power", "14")))
        .await;
    // Subtracting leaves 14 - 13.
    site.click([5, 64, 4]).await;
    site.expect([5, 64, 4], "comparator", Some(("mode", "subtract")))
        .await;
    site.expect([6, 64, 4], "redstone_wire", Some(("power", "1")))
        .await;

    // Items in a container, seen through a solid block as well.
    site.set([9, 64, 4], "barrel").await;
    site.set([10, 64, 4], "stone").await;
    site.set([11, 64, 4], "comparator[facing=west]").await;
    site.set([12, 64, 4], "redstone_wire").await;
    site.stock([9, 64, 4], 27, "stone", 64).await;
    site.expect([12, 64, 4], "redstone_wire", Some(("power", "1")))
        .await;
    for _ in 0..5 {
        site.stock([9, 64, 4], 27, "stone", 64).await;
    }
    // Six of 27 stacks: 1 + floor(14 * 6 / 27).
    site.expect([12, 64, 4], "redstone_wire", Some(("power", "4")))
        .await;
    site.finish().await;
}

#[tokio::test]
#[ignore = "requires prepared official Minecraft 26.3 data"]
async fn dispensers_shoot_place_and_light_while_droppers_fill_containers() {
    let mut site = Site::new().await;
    // A dropper hands one item per pulse to the chest in front of it.
    site.set([2, 64, 4], "dropper[facing=east]").await;
    site.set([3, 64, 4], "chest").await;
    site.stock([2, 64, 4], 9, "stone", 3).await;
    for _ in 0..2 {
        site.pulse([1, 64, 4]).await;
        tokio::time::sleep(Duration::from_millis(500)).await;
    }
    site.click([3, 64, 4]).await;
    assert_eq!(site.client.snapshot.slots[0], stone(2));
    site.client.close_menu().await;
    site.click([2, 64, 4]).await;
    assert_eq!(site.client.snapshot.slots[0], stone(1));
    site.client.close_menu().await;
    // Without a container the item flies out.
    site.set([6, 65, 4], "dropper[facing=east]").await;
    site.stock([6, 65, 4], 9, "stone", 1).await;
    site.pulse([5, 65, 4]).await;
    site.appears(ITEM).await;

    // Water goes out with the first pulse and back in with the second.
    site.set([2, 64, 8], "dispenser[facing=east]").await;
    let water = site.stock([2, 64, 8], 9, "water_bucket", 1).await;
    site.pulse([1, 64, 8]).await;
    site.expect([3, 64, 8], "water", Some(("level", "0"))).await;
    site.pulse([1, 64, 8]).await;
    site.expect([3, 64, 8], "air", None).await;
    site.click([2, 64, 8]).await;
    let bucket = site.client.snapshot.slots[0].clone().unwrap();
    site.client.close_menu().await;
    assert_eq!((bucket.item, bucket.count), (water, 1));

    for (z, item, kind) in [
        (12, "arrow", ARROW),
        (14, "tnt", TNT),
        (16, "snowball", SNOWBALL),
    ] {
        site.set([2, 65, z], "dispenser[facing=east]").await;
        site.stock([2, 65, z], 9, item, 1).await;
        site.pulse([1, 65, z]).await;
        site.appears(kind).await;
    }
    site.finish().await;
}
