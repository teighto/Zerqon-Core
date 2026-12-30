use super::*;
use crate::{
    config::{self, Properties, Settings},
    game_mode::GameMode,
    player_inventory::InventoryHandle,
    players::{Identity, PlayerHandle},
    runtime::State,
};
use std::path::Path;
use tokio::sync::{mpsc, watch};
use zerqon_inventory::{ComponentValue, Hand, InventoryPolicy, ItemStack};

pub(super) struct Fixture {
    pub(super) player: PlayerHandle,
    pub(super) inventory: InventoryHandle,
    rx: mpsc::Receiver<PacketBatch>,
    pub(super) state: Arc<State>,
    _directory: tempfile::TempDir,
}

pub(super) const USER: Uuid = Uuid::from_u128(42);

impl Fixture {
    pub(super) async fn new(mode: &str) -> Self {
        let directory = tempfile::tempdir().unwrap();
        config::initialize(directory.path()).unwrap();
        let settings = Settings {
            data_directory: Path::new(env!("CARGO_MANIFEST_DIR"))
                .join(".cache/vanilla/26.3")
                .to_str()
                .unwrap()
                .into(),
            world_threads: 1,
            java_plugins: false,
            spawn_mobs: false,
            update_check: false,
            ..Settings::default()
        };
        let (shutdown, _) = watch::channel(false);
        let state = State::new(
            directory.path(),
            Properties::parse(&format!(
                "online-mode=false\nlevel-type=flat\nview-distance=1\ngamemode={mode}"
            ))
            .unwrap(),
            settings,
            false,
            shutdown,
            None,
        )
        .await
        .unwrap();
        let (sender, rx) = mpsc::channel(256);
        let (disconnect, _) = watch::channel(false);
        let player = state
            .players
            .reserve(
                Identity {
                    uuid: USER,
                    name: "Player".into(),
                    properties: Vec::new(),
                },
                sender,
                disconnect,
            )
            .unwrap();
        let inventory = state
            .inventories
            .as_ref()
            .unwrap()
            .open(USER, player.id())
            .await
            .unwrap();
        player
            .initialize_game_mode(inventory.modes().unwrap().0)
            .unwrap();
        player.activate().unwrap();
        // A real viewer has a one-chunk radius. At x=0 the collision check
        // also needs the west neighbor to rule out overhanging block shapes.
        for x in -1..=1 {
            for z in -1..=1 {
                state.world.as_ref().unwrap().chunk(x, z).await.unwrap();
            }
        }
        Self {
            player,
            inventory,
            rx,
            state,
            _directory: directory,
        }
    }

    pub(super) fn trade(&self, id: i32) -> zerqon_entities::Trade {
        let live = self.mobs().live.lock().unwrap();
        *live.engine.get(id).unwrap().extra.trade.clone().unwrap()
    }

    pub(super) async fn packet(&self, id: i32, body: Vec<u8>) -> Result<()> {
        self.state
            .inventory_packet(USER, self.player.id(), &self.inventory, id, body, true)
            .await
    }

    pub(super) fn players_leave(&self, trader: i32, visit: u64) {
        let news = ShopNews::Closed { visit };
        self.state.players.stalls().tell(trader, news);
    }

    pub(super) fn mobs(&self) -> &Arc<Mobs> {
        self.state.mobs.as_ref().unwrap()
    }

    pub(super) async fn give(&self, name: &str, count: u32, hand: Hand) -> ItemStack {
        self.state
            .inventories
            .as_ref()
            .unwrap()
            .give(USER, self.player.id(), name, count)
            .await
            .unwrap();
        if hand == Hand::Off {
            self.inventory
                .swap_offhand(InventoryPolicy {
                    creative: self.inventory.modes().unwrap().0 == GameMode::Creative,
                    can_interact: true,
                    allow_drops: false,
                })
                .await
                .unwrap();
        }
        let stack = self.inventory.held_stack(hand).unwrap().unwrap();
        assert_eq!(
            self.inventory.item_key(&stack).unwrap(),
            format!("minecraft:{name}")
        );
        stack
    }

    pub(super) async fn interact(&self, id: i32, hand: Hand) -> Result<Reply> {
        self.mobs()
            .interact(USER, self.player.id(), id, hand, &self.inventory)
            .await
    }

    async fn release(&self, hand: Hand, pitch: f32) -> Result<bool> {
        self.mobs()
            .release_bucket(USER, self.player.id(), hand, &self.inventory, [0.0, pitch])
            .await
    }

    fn only_cube(&self) -> Mob {
        let live = self.mobs().live.lock().unwrap();
        assert_eq!(live.engine.len(), 1);
        let mob = live.engine.entities().next().unwrap();
        assert_eq!(mob.kind, MobKind::SulfurCube);
        assert!(mob.from_bucket);
        mob.clone()
    }

    pub(super) fn packets(&mut self) -> Vec<Bytes> {
        let mut packets = Vec::new();
        while let Ok(batch) = self.rx.try_recv() {
            packets.extend(batch.iter().cloned());
        }
        packets
    }

    fn on_disk(&self, id: i32) -> Option<Mob> {
        let config = &self.mobs().config;
        mob_store::load(&config.path, config.capacity)
            .unwrap()
            .unwrap()
            .get(id)
            .cloned()
    }
}

#[tokio::test]
#[ignore = "requires prepared official Minecraft 26.3 data"]
async fn creeper_ignition_charges_once_persists_and_explodes_for_both_hands_and_modes() {
    for (mode, hand, name) in [
        ("survival", Hand::Main, "flint_and_steel"),
        ("survival", Hand::Off, "fire_charge"),
        ("creative", Hand::Main, "fire_charge"),
        ("creative", Hand::Off, "flint_and_steel"),
    ] {
        let mut fixture = Fixture::new(mode).await;
        let original = fixture
            .give(name, if name == "fire_charge" { 2 } else { 1 }, hand)
            .await;
        let id = fixture
            .mobs()
            .summon(MobKind::Creeper, [2.5, 64., 0.5])
            .await
            .unwrap();
        let wrong_hand = if hand == Hand::Off {
            Hand::Main
        } else {
            Hand::Off
        };
        assert_eq!(
            fixture.interact(id, wrong_hand).await.unwrap(),
            Reply::Nothing
        );
        fixture.packets();
        assert_eq!(fixture.interact(id, hand).await.unwrap(), Reply::Done);
        assert_eq!(fixture.interact(id, hand).await.unwrap(), Reply::Nothing);
        let now = fixture.inventory.held_stack(hand).unwrap().unwrap();
        if mode == "creative" {
            assert_eq!(original, now);
        } else if name == "fire_charge" {
            assert_eq!(now.count(), 1);
        } else {
            assert!(
                now.patch()
                    .added()
                    .values()
                    .any(|v| matches!(v, ComponentValue::Damage(1)))
            );
        }
        let mob = fixture.on_disk(id).unwrap();
        assert!(mob.ignited);
        let meta = entity_packets::creeper_ignited(id, true);
        let batch = fixture.packets();
        assert_eq!(batch.iter().filter(|p| p.as_ref() == meta).count(), 1);
        assert_eq!(batch.iter().filter(|p| p[0] == 118).count(), 1);
        assert!(
            spawn_packets(&mob, &fixture.mobs().data)
                .unwrap()
                .iter()
                .any(|p| p.as_ref() == meta)
        );
        for tick in 1..=zerqon_entities::CREEPER_FUSE {
            fixture.mobs().tick(tick.into()).await.unwrap();
            if tick == 11 {
                fixture.mobs().flush().await.unwrap();
                assert_eq!(fixture.on_disk(id).unwrap().fuse, tick);
            }
        }
        assert!(fixture.on_disk(id).is_none());
        assert_eq!(fixture.mobs().take_explosions().unwrap().len(), 1);
    }
}

#[tokio::test]
#[ignore = "requires prepared official Minecraft 26.3 data"]
async fn creeper_ignition_rejects_far_targets_and_rolls_back_on_snapshot_error() {
    let fixture = Fixture::new("survival").await;
    let original = fixture.give("fire_charge", 1, Hand::Off).await;
    let far = fixture
        .mobs()
        .summon(MobKind::Creeper, [6.5, 64., 0.5])
        .await
        .unwrap();
    assert_eq!(
        fixture.interact(far, Hand::Off).await.unwrap(),
        Reply::Nothing
    );
    let id = fixture
        .mobs()
        .summon(MobKind::Creeper, [2.5, 64., 0.5])
        .await
        .unwrap();
    let path = &fixture.mobs().config.path;
    std::fs::write(path, b"invalid test snapshot").unwrap();
    assert!(fixture.interact(id, Hand::Off).await.is_err());
    assert_eq!(
        fixture.inventory.held_stack(Hand::Off).unwrap(),
        Some(original)
    );
    assert!(
        !fixture
            .mobs()
            .live
            .lock()
            .unwrap()
            .engine
            .get(id)
            .unwrap()
            .ignited
    );
    assert_eq!(std::fs::read(path).unwrap(), b"invalid test snapshot");
}

#[tokio::test]
#[ignore = "requires prepared official Minecraft 26.3 data"]
async fn sulfur_cube_round_trip_keeps_health_in_the_offhand_and_on_disk() {
    let mut f = Fixture::new("survival").await;
    let original = f.give("sulfur_cube_bucket", 1, Hand::Off).await;
    assert!(!f.release(Hand::Off, 0.).await.unwrap());
    assert_eq!(f.inventory.held_stack(Hand::Off).unwrap(), Some(original));
    assert_eq!(f.mobs().active_count(), Some(0));
    f.packets();
    assert!(f.release(Hand::Off, 40.).await.unwrap());
    let mob = f.only_cube();
    assert_eq!(mob.position, [0.5, 64., 2.5]);
    assert_eq!(mob.health, 8.0);
    assert_eq!(f.on_disk(mob.id), Some(mob.clone()));
    let meta = entity_packets::sulfur_cube(mob.id, false, true);
    let spawn = f.packets();
    assert!(spawn.iter().any(|p| p.as_ref() == meta));
    assert_eq!(spawn.iter().filter(|p| p[0] == 118).count(), 1);
    assert_eq!(
        f.inventory
            .item_key(&f.inventory.held_stack(Hand::Off).unwrap().unwrap())
            .unwrap(),
        "minecraft:bucket"
    );
    f.mobs()
        .live
        .lock()
        .unwrap()
        .engine
        .damage(mob.id, 2.5)
        .unwrap();
    assert_eq!(f.interact(mob.id, Hand::Off).await.unwrap(), Reply::Done);
    assert_eq!(f.interact(mob.id, Hand::Off).await.unwrap(), Reply::Nothing);
    assert!(f.on_disk(mob.id).is_none());
    let capture = f.packets();
    assert_eq!(capture.iter().filter(|p| p[0] == 118).count(), 1);
    assert_eq!(capture.iter().filter(|p| p[0] == 78).count(), 1);
    let slot = f.inventory.held_stack(Hand::Off).unwrap();
    let filled = slot.as_ref().unwrap();
    assert_eq!(
        f.inventory.item_key(filled).unwrap(),
        "minecraft:sulfur_cube_bucket"
    );
    assert_eq!(f.inventory.sulfur_cube_data(filled).unwrap(), (5.5, 0));
    let data = Path::new(env!("CARGO_MANIFEST_DIR")).join(".cache/vanilla/26.3");
    let catalog = zerqon_inventory::ItemCatalog::load(&data).unwrap();
    let stored = crate::player_store::encode_stack(&slot, &catalog).unwrap();
    assert_eq!(
        crate::player_store::decode_stack(stored, &catalog).unwrap(),
        slot
    );
    let mut wire = Vec::new();
    zerqon_inventory::encode_server_stack(&slot, &catalog, &mut wire).unwrap();
    assert_eq!(
        zerqon_inventory::decode_server_stack(&wire, &catalog, Default::default()).unwrap(),
        slot
    );
    f.release(Hand::Off, 40.).await.unwrap();
    let new = f.only_cube();
    assert_ne!(new.uuid, mob.uuid);
    assert_eq!(new.health, 5.5);
    assert!(f.inventory.held_stack(Hand::Main).unwrap().is_none());
}

#[tokio::test]
#[ignore = "requires prepared official Minecraft 26.3 data"]
async fn sulfur_cube_creative_release_preserves_stack_and_rejects_overlap() {
    let f = Fixture::new("creative").await;
    let original = f.give("sulfur_cube_bucket", 1, Hand::Main).await;
    f.release(Hand::Main, 40.).await.unwrap();
    let cube = f.only_cube();
    assert!(f.release(Hand::Main, 40.).await.is_err());
    assert_eq!(f.only_cube(), cube);
    assert_eq!(f.inventory.held_stack(Hand::Main).unwrap(), Some(original));
}

#[tokio::test]
#[ignore = "requires prepared official Minecraft 26.3 data"]
async fn sulfur_cube_rolls_back_both_slots_when_saved_capture_fails() {
    let f = Fixture::new("survival").await;
    let original = f.give("bucket", 2, Hand::Off).await;
    let id = f
        .mobs()
        .summon(MobKind::SulfurCube, [2.5, 64., 0.5])
        .await
        .unwrap();
    let path = &f.mobs().config.path;
    let bytes = std::fs::read(path).unwrap();
    std::fs::write(path, b"invalid test snapshot").unwrap();
    assert!(f.interact(id, Hand::Off).await.is_err());
    assert_eq!(f.inventory.held_stack(Hand::Off).unwrap(), Some(original));
    assert!(f.inventory.held_stack(Hand::Main).unwrap().is_none());
    assert!(f.mobs().live.lock().unwrap().engine.get(id).is_some());
    std::fs::write(path, bytes).unwrap();
    assert_eq!(f.interact(id, Hand::Off).await.unwrap(), Reply::Done);
    assert_eq!(
        f.inventory.held_stack(Hand::Off).unwrap().unwrap().count(),
        1
    );
    let filled = f.inventory.held_stack(Hand::Main).unwrap().unwrap();
    assert_eq!(
        f.inventory.item_key(&filled).unwrap(),
        "minecraft:sulfur_cube_bucket"
    );
    std::fs::write(path, b"invalid test snapshot").unwrap();
    assert!(f.release(Hand::Main, 40.).await.is_err());
    assert_eq!(f.mobs().active_count(), Some(0));
    assert_eq!(f.inventory.held_stack(Hand::Main).unwrap(), Some(filled));
}

#[tokio::test]
#[ignore = "requires prepared official Minecraft 26.3 data"]
async fn mob_trade_rollback_cannot_overwrite_a_newer_inventory() {
    let f = Fixture::new("survival").await;
    let stack = f.give("fire_charge", 1, Hand::Main).await;
    let receipt = f
        .inventory
        .consume_ignition(Hand::Main, stack)
        .await
        .unwrap();
    let new = f.give("stone", 5, Hand::Main).await;
    assert!(f.inventory.restore_mob_trade(receipt).await.is_err());
    assert_eq!(f.inventory.held_stack(Hand::Main).unwrap(), Some(new));
}
