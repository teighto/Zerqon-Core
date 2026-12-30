use super::*;

#[derive(Default)]
pub(super) struct Trace {
    messages: Vec<String>,
    updates: Vec<Vec<u8>>,
    removals: Vec<Vec<u8>>,
    movement: Vec<Vec<u8>>,
}

impl Trace {
    pub(super) fn record(&mut self, id: i32, body: &[u8]) {
        match id {
            134 => {
                let mut data = body;
                get_varint(&mut data).unwrap();
                if get_varint(&mut data).unwrap() == 1 && get_varint(&mut data).unwrap() == 26 {
                    self.movement.push(body.to_vec());
                }
            }
            135 => self.updates.push(body.to_vec()),
            79 => self.removals.push(body.to_vec()),
            124 => {
                let message = String::from_utf8_lossy(body).to_lowercase();
                if ["rejected", "failed", "error", "unsupported", "invalid"]
                    .iter()
                    .any(|key| message.contains(key))
                {
                    self.messages.push(message);
                }
            }
            _ => {}
        }
    }

    fn assert_clean(&self) {
        assert!(
            self.messages.is_empty(),
            "unexpected error messages: {:?}",
            self.messages
        );
    }

    fn speed_ticks(&self, entity: i32) -> i32 {
        self.assert_clean();
        let mut data = self
            .updates
            .first()
            .expect("missing potion effect packet 135")
            .as_slice();
        assert_eq!(get_varint(&mut data).unwrap(), entity);
        assert_eq!(get_varint(&mut data).unwrap(), 0, "speed effect");
        assert_eq!(get_varint(&mut data).unwrap(), 1, "level II");
        let ticks = get_varint(&mut data).unwrap();
        assert_eq!(data.len(), 1);
        assert_eq!(
            data[0] & !8,
            6,
            "visible particles and icon, no ambient flag"
        );
        ticks
    }
}

pub(super) async fn put_potion(player: &mut Client, slot: i16, potion: u8, item: i32) -> Vec<u8> {
    let mut body = slot.to_be_bytes().to_vec();
    put_varint(1, &mut body);
    put_varint(item, &mut body);
    // One added component, no removals, PotionContents, byte count, public codec payload.
    body.extend_from_slice(&[1, 0, 53, 5, 1, potion, 0, 0, 0]);
    player.send(57, &body).await;
    let snapshot = player.sync().await;
    player.potion_log.assert_clean();
    let stack = snapshot.slots[slot as usize]
        .as_ref()
        .expect("potion missing from creative slot");
    assert_eq!(
        (stack.item, stack.count, stack.potion),
        (item, 1, Some(potion))
    );
    body
}

async fn use_item(player: &mut Client, sequence: u8) {
    let mut body = vec![0, sequence];
    body.extend_from_slice(&[0; 8]);
    player.send(67, &body).await;
}

async fn wait_ticks(player: &mut Client, count: i64) {
    let mut until = None;
    timeout(Duration::from_secs(8), async {
        loop {
            let (id, body) = player.read().await;
            player.inspect(id, &body).await;
            if id == 115 {
                let game_time = i64::from_be_bytes(body[..8].try_into().unwrap());
                if game_time >= *until.get_or_insert(game_time + count) {
                    break;
                }
            }
        }
    })
    .await
    .expect("server clock stopped");
}

async fn wait_for_consumption(player: &mut Client, slot: usize, item: i32, milk: bool) {
    timeout(Duration::from_secs(8), async {
        loop {
            let (id, body) = player.read().await;
            player.inspect(id, &body).await;
            player.potion_log.assert_clean();
            let observed = if milk {
                &player.potion_log.removals
            } else {
                &player.potion_log.updates
            };
            if !observed.is_empty() && player.snapshot.slots[slot] == item_stack(item, 1) {
                break;
            }
        }
    })
    .await
    .unwrap_or_else(|_| {
        panic!(
            "missing consumption update in slot {slot}, got {:?}, {} updates, {} removals",
            player.snapshot.slots[slot],
            player.potion_log.updates.len(),
            player.potion_log.removals.len()
        )
    });
}

async fn quit(mut player: Client, server: &mut Server) {
    player.ordered_snapshot().await;
    player.potion_log.assert_clean();
    drop(player);
    server.player_left("PotionProbe").await;
    server.stop().await;
}

#[tokio::test]
#[ignore = "requires prepared official Minecraft 26.3 data and Java 25"]
async fn potion_survival_drink_cancel_return_containers_restart_and_milk() {
    let data = Path::new(env!("CARGO_MANIFEST_DIR")).join(".cache/vanilla/26.3/generated/reports");
    let registry: serde_json::Value =
        serde_json::from_slice(&std::fs::read(data.join("registries.json")).unwrap()).unwrap();
    let packet: serde_json::Value =
        serde_json::from_slice(&std::fs::read(data.join("packets.json")).unwrap()).unwrap();
    let id = |domain: &str, key: &str| {
        registry[domain]["entries"][key]["protocol_id"]
            .as_i64()
            .unwrap() as i32
    };
    assert_eq!(
        id("minecraft:data_component_type", "minecraft:potion_contents"),
        53
    );
    assert_eq!(id("minecraft:potion", "minecraft:strong_swiftness"), 15);
    assert_eq!(id("minecraft:mob_effect", "minecraft:speed"), 0);
    assert_eq!(id("minecraft:attribute", "minecraft:movement_speed"), 26);
    for (direction, name, number) in [
        ("serverbound", "minecraft:set_creative_mode_slot", 57),
        ("serverbound", "minecraft:use_item", 67),
        ("serverbound", "minecraft:player_action", 41),
        ("clientbound", "minecraft:update_attributes", 134),
        ("clientbound", "minecraft:update_mob_effect", 135),
        ("clientbound", "minecraft:remove_mob_effect", 79),
    ] {
        assert_eq!(packet["play"][direction][name]["protocol_id"], number);
    }
    let item = |name: &str| id("minecraft:item", name);
    let potion = item("minecraft:potion");
    let bottle = item("minecraft:glass_bottle");
    let bucket = item("minecraft:bucket");
    let directory = tempfile::tempdir().unwrap();
    let mut server = Server::start_in_mode(directory.path(), "creative");
    let mut player = Client::join(&server.address, "PotionProbe").await;
    let creative = put_potion(&mut player, 36, 15, potion).await;
    put_potion(&mut player, 38, 21, potion).await;
    let untouched = player.snapshot.slots[38].clone();
    let first = player.snapshot.slots[36].clone();
    player
        .creative_stack(37, item_stack(item("minecraft:milk_bucket"), 1))
        .await;
    server.command("gamemode survival PotionProbe");
    assert_eq!(player.next_abilities().await.flags, 0);
    use_item(&mut player, 1).await;
    player.send(41, &destroy_body(6, [0, 0, 0], 2)).await;
    wait_ticks(&mut player, 34).await;
    assert_eq!(player.ordered_snapshot().await.slots[36], first);
    assert!(player.potion_log.updates.is_empty());
    player.potion_log.assert_clean();
    use_item(&mut player, 3).await;
    wait_for_consumption(&mut player, 36, bottle, false).await;
    let initial = player.potion_log.speed_ticks(player.entity);
    assert!((1799..=1800).contains(&initial));
    wait_ticks(&mut player, 4).await;
    assert!(player.potion_log.removals.is_empty());
    let update = player.potion_log.updates[0].clone();
    let speed = player.potion_log.movement.last().unwrap().clone();
    quit(player, &mut server).await;
    let mut server = Server::start(directory.path());
    let mut player = Client::join(&server.address, "PotionProbe").await;
    player.ordered_snapshot().await;
    assert_eq!(player.login_mode.unwrap().current, 0);
    assert_eq!(player.snapshot.slots[36], item_stack(bottle, 1));
    assert_eq!(player.snapshot.slots[38], untouched);
    let resumed = player.potion_log.speed_ticks(player.entity);
    let restored = player.potion_log.updates[0].clone();
    let restored_speed = player.potion_log.movement.last().unwrap().clone();
    assert!(
        (1..initial).contains(&resumed),
        "remaining duration {resumed} of {initial}"
    );
    player.send(54, &1_i16.to_be_bytes()).await;
    assert_eq!(player.ordered_snapshot().await.selected, 1);
    use_item(&mut player, 4).await;
    wait_for_consumption(&mut player, 37, bucket, true).await;
    assert_eq!(player.potion_log.removals.len(), 1);
    let mut removed = player.potion_log.removals[0].as_slice();
    assert_eq!(get_varint(&mut removed).unwrap(), player.entity);
    assert_eq!(get_varint(&mut removed).unwrap(), 0);
    assert!(removed.is_empty());
    player.ordered_snapshot().await;
    let clear = player.potion_log.removals[0].clone();
    let normal_speed = player.potion_log.movement.last().unwrap().clone();
    quit(player, &mut server).await;
    let mut server = Server::start(directory.path());
    let mut player = Client::join(&server.address, "PotionProbe").await;
    player.ordered_snapshot().await;
    assert_eq!(player.snapshot.slots[36], item_stack(bottle, 1));
    assert_eq!(player.snapshot.slots[37], item_stack(bucket, 1));
    assert_eq!(player.snapshot.slots[38], untouched);
    assert!(player.potion_log.updates.is_empty());
    quit(player, &mut server).await;
    let work = tempfile::tempdir().unwrap();
    let data = Path::new(env!("CARGO_MANIFEST_DIR")).join(".cache/vanilla/26.3");
    let mut command = vanilla_java::oracle(&data, work.path(), "PotionOracle.java");
    command.arg("--session");
    for body in [
        creative,
        update,
        speed,
        restored,
        restored_speed,
        clear,
        normal_speed,
    ] {
        command.arg(body.iter().map(|b| format!("{b:02x}")).collect::<String>());
    }
    assert!(command.status().unwrap().success());
}
