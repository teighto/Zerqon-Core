//! Bows, shields, thrown items, brewing and enchanting through a real server.
use super::*;
use zerqon_blocks::Catalog;

fn aim(sequence: i32, yaw: f32, pitch: f32) -> Vec<u8> {
    let mut body = vec![0];
    put_varint(sequence, &mut body);
    body.extend_from_slice(&yaw.to_be_bytes());
    body.extend_from_slice(&pitch.to_be_bytes());
    body
}

async fn read_for(client: &mut Client, time: u64) {
    let _ = timeout(Duration::from_millis(time), async {
        loop {
            let (id, body) = client.read().await;
            client.inspect(id, &body).await;
        }
    })
    .await;
}

async fn until(client: &mut Client, label: &str, seconds: u64, ready: impl Fn(&Client) -> bool) {
    timeout(Duration::from_secs(seconds), async {
        while !ready(client) {
            let (id, body) = client.read().await;
            client.inspect(id, &body).await;
        }
    })
    .await
    .unwrap_or_else(|_| {
        panic!(
            "timed out: {label}; health {:?}, slots {:?}",
            client.health, client.snapshot.slots
        )
    });
}

async fn place_player(server: &mut Server, client: &mut Client, name: &str, at: [f64; 3]) {
    // `2` would mean the middle of the block, `2.0` does not.
    server.command(&format!("tp {name} {:?} {:?} {:?}", at[0], at[1], at[2]));
    // The target may equal the current position, so wait for the packet itself.
    client.position = [f64::NAN; 3];
    until(client, "teleport", 5, |c| c.position == at).await;
}

async fn shoot(client: &mut Client, sequence: i32) {
    client.send(67, &aim(sequence, 0.0, -2.0)).await;
    read_for(client, 1200).await;
    client.send(41, &destroy_body(6, [0, 0, 0], 0)).await;
}

#[tokio::test]
#[ignore = "requires prepared official Minecraft 26.3 data"]
async fn a_player_bow_hurts_and_a_raised_shield_stops_the_arrow() {
    let items = Catalog::embedded().unwrap();
    let arrow = items.item_id("minecraft:arrow").unwrap() as i32;
    let directory = tempfile::tempdir().unwrap();
    let mut server = Server::start_in_mode(directory.path(), "survival");
    let mut archer = Client::join(&server.address, "Archer").await;
    let mut target = Client::join(&server.address, "Target").await;
    server.confirmed("give Archer bow 1", "Gave 1").await;
    server.confirmed("give Archer arrow 4", "Gave 4").await;
    server.confirmed("give Target shield 1", "Gave 1").await;
    place_player(&mut server, &mut archer, "Archer", [0.5, 64.0, 1.5]).await;
    place_player(&mut server, &mut target, "Target", [0.5, 64.0, 8.5]).await;
    read_for(&mut target, 3000).await;

    shoot(&mut archer, 31).await;
    until(&mut target, "arrow damage", 5, |c| {
        c.health.is_some_and(|h| h < 20.0)
    })
    .await;
    let wounded = target.health.unwrap();
    assert!((10.0..=17.0).contains(&wounded), "{wounded}");
    let arrows = |c: &Client| -> i32 {
        c.snapshot
            .slots
            .iter()
            .flatten()
            .filter(|s| s.item == arrow)
            .map(|s| s.count)
            .sum()
    };
    until(&mut archer, "spent arrow", 5, |c| arrows(c) == 3).await;

    // Face the archer behind the shield.
    let mut turn = Vec::new();
    for value in [0.5_f64, 64.0, 8.5] {
        turn.extend_from_slice(&value.to_be_bytes());
    }
    turn.extend_from_slice(&180.0_f32.to_be_bytes());
    turn.extend_from_slice(&0.0_f32.to_be_bytes());
    turn.push(1);
    target.send(31, &turn).await;
    target.send(67, &aim(32, 180.0, 0.0)).await;
    read_for(&mut target, 500).await;
    let before = target.health.unwrap();
    shoot(&mut archer, 33).await;
    until(&mut archer, "second arrow", 5, |c| arrows(c) == 2).await;
    read_for(&mut target, 1500).await;
    assert!(
        target.health.unwrap() >= before,
        "the shield did not stop the arrow"
    );
    drop(archer);
    drop(target);
    server.player_left("Target").await;
    server.stop().await;
}

#[tokio::test]
#[ignore = "requires prepared official Minecraft 26.3 data"]
async fn pearls_teleport_and_splash_potions_hurt_everyone_nearby() {
    let items = Catalog::embedded().unwrap();
    let splash = items.item_id("minecraft:splash_potion").unwrap() as i32;
    let directory = tempfile::tempdir().unwrap();
    let mut server = Server::start_in_mode(directory.path(), "creative");
    let mut thrower = Client::join(&server.address, "Thrower").await;
    let mut witness = Client::join(&server.address, "Witness").await;
    potion_session::put_potion(&mut thrower, 36, 26, splash).await;
    server.command("gamemode survival Thrower");
    server.command("gamemode survival Witness");
    server
        .confirmed("give Thrower ender_pearl 2", "Gave 2")
        .await;
    place_player(&mut server, &mut thrower, "Thrower", [0.5, 64.0, 0.5]).await;
    place_player(&mut server, &mut witness, "Witness", [2.0, 64.0, 0.5]).await;
    read_for(&mut witness, 3000).await;
    thrower.send(67, &aim(41, 0.0, 90.0)).await;
    until(&mut witness, "splash damage", 5, |c| {
        c.health.is_some_and(|h| h < 20.0)
    })
    .await;
    until(&mut thrower, "own splash damage", 5, |c| {
        c.health.is_some_and(|h| h < 20.0)
    })
    .await;
    until(&mut thrower, "thrown potion", 5, |c| {
        c.snapshot.slots[36].is_none()
    })
    .await;

    thrower.send(54, &1_i16.to_be_bytes()).await;
    thrower.send(67, &aim(42, 0.0, -10.0)).await;
    until(&mut thrower, "pearl teleport", 8, |c| c.position[2] > 6.0).await;
    assert!(thrower.health.unwrap() > 0.0);
    drop(thrower);
    drop(witness);
    server.player_left("Witness").await;
    server.stop().await;
}

#[tokio::test]
#[ignore = "requires prepared official Minecraft 26.3 data"]
async fn brewing_makes_awkward_potions_and_the_table_enchants_a_sword() {
    let items = Catalog::embedded().unwrap();
    let id = |name: &str| items.item_id(&format!("minecraft:{name}")).unwrap() as i32;
    let directory = tempfile::tempdir().unwrap();
    let mut server = Server::start_in_mode(directory.path(), "creative");
    let mut client = Client::join(&server.address, "Alchemist").await;
    server
        .confirmed(
            "setblock 2 64 0 minecraft:brewing_stand",
            "Changed the block at",
        )
        .await;
    server
        .confirmed(
            "setblock 2 64 2 minecraft:enchanting_table",
            "Changed the block at",
        )
        .await;
    potion_session::put_potion(&mut client, 36, 0, id("potion")).await;
    client
        .creative_stack(37, item_stack(id("nether_wart"), 1))
        .await;
    client
        .creative_stack(38, item_stack(id("blaze_powder"), 1))
        .await;
    client
        .creative_stack(39, item_stack(id("diamond_sword"), 1))
        .await;
    client
        .creative_stack(40, item_stack(id("lapis_lazuli"), 3))
        .await;

    client.use_block([2, 64, 0], 51).await;
    // Five machine slots and 27 storage slots come before the hotbar.
    assert_eq!(client.snapshot.slots.len(), 41);
    for slot in 32..=34 {
        client.menu_click(slot, 0, 1).await;
    }
    let started = std::time::Instant::now();
    assert_eq!(
        client.snapshot.slots[0].as_ref().map(|s| s.potion),
        Some(Some(0))
    );
    assert_eq!(client.snapshot.slots[3], item_stack(id("nether_wart"), 1));
    until(&mut client, "brewing", 60, |c| {
        c.snapshot.slots[0]
            .as_ref()
            .is_some_and(|s| s.potion == Some(3))
    })
    .await;
    assert!(started.elapsed() > Duration::from_secs(18));
    assert_eq!(client.snapshot.slots[3], None);
    client.close_menu().await;

    client.use_block([2, 64, 2], 52).await;
    assert_eq!(client.snapshot.slots.len(), 38);
    for slot in 32..=33 {
        client.menu_click(slot, 0, 1).await;
    }
    until(&mut client, "offers", 5, |c| {
        // Without bookshelves only the first offer is always there.
        c.menu_data.get(&0).is_some_and(|v| *v > 0)
    })
    .await;
    let menu = client.container;
    client.send(17, &[menu as u8, 0]).await;
    client.ordered_snapshot().await;
    let sword = client.snapshot.slots[0].clone().expect("sword");
    assert!(
        sword.item == id("diamond_sword") && !sword.enchantments.is_empty(),
        "{sword:?}"
    );
    client.close_menu().await;
    drop(client);
    server.player_left("Alchemist").await;
    server.stop().await;
}

#[tokio::test]
#[ignore = "requires prepared official Minecraft 26.3 data"]
async fn smithing_grindstone_and_loom_work_in_the_game() {
    let items = Catalog::embedded().unwrap();
    let id = |name: &str| items.item_id(&format!("minecraft:{name}")).unwrap() as i32;
    let directory = tempfile::tempdir().unwrap();
    let mut server = Server::start_in_mode(directory.path(), "creative");
    let mut client = Client::join(&server.address, "Smith").await;
    for (z, block) in [(0, "smithing_table"), (1, "grindstone"), (2, "loom")] {
        server
            .confirmed(
                &format!("setblock 2 64 {z} minecraft:{block}"),
                "Changed the block at",
            )
            .await;
    }
    for (slot, item) in [
        (36, "diamond_sword"),
        (37, "netherite_upgrade_smithing_template"),
        (38, "netherite_ingot"),
        (39, "white_banner"),
        (40, "red_dye"),
    ] {
        client.creative_stack(slot, item_stack(id(item), 1)).await;
    }
    server
        .confirmed(
            "enchant Smith sharpness 3",
            "Applied enchantment Sharpness 3",
        )
        .await;
    server.command("gamemode survival Smith");
    until(&mut client, "enchanted sword", 5, |c| {
        c.snapshot.slots[36]
            .as_ref()
            .is_some_and(|s| !s.enchantments.is_empty())
    })
    .await;

    // Three inputs, the result and 27 storage slots come before the hotbar.
    client.use_block([2, 64, 0], 61).await;
    assert_eq!(client.snapshot.slots.len(), 40);
    for slot in 31..=33 {
        client.menu_click(slot, 0, 1).await;
    }
    let made = client.menu_click(3, 0, 1).await;
    assert!(made.slots[..4].iter().all(Option::is_none), "{made:?}");
    let sword = made
        .slots
        .iter()
        .flatten()
        .find(|s| s.item == id("netherite_sword"));
    assert!(
        sword.is_some_and(|s| s.enchantments.len() == 1),
        "{sword:?}"
    );
    client.close_menu().await;

    client.use_block([2, 64, 1], 62).await;
    assert_eq!(client.snapshot.slots.len(), 39);
    let find = |c: &Client, item: i32| {
        let slot = c
            .snapshot
            .slots
            .iter()
            .position(|s| s.as_ref().is_some_and(|s| s.item == item));
        slot.expect("item in the menu") as i16
    };
    client
        .menu_click(find(&client, id("netherite_sword")), 0, 1)
        .await;
    let clean = client.menu_click(2, 0, 1).await;
    assert!(clean.slots[..3].iter().all(Option::is_none), "{clean:?}");
    let sword = clean
        .slots
        .iter()
        .flatten()
        .find(|s| s.item == id("netherite_sword"));
    assert!(
        sword.is_some_and(|s| s.enchantments.is_empty()),
        "{sword:?}"
    );
    client.close_menu().await;

    client.use_block([2, 64, 2], 63).await;
    assert_eq!(client.snapshot.slots.len(), 40);
    for item in ["white_banner", "red_dye"] {
        client.menu_click(find(&client, id(item)), 0, 1).await;
    }
    let menu = client.container;
    client.send(17, &[menu as u8, 2]).await;
    client.ordered_snapshot().await;
    let done = client.menu_click(3, 0, 1).await;
    let banner = done
        .slots
        .iter()
        .flatten()
        .find(|s| s.item == id("white_banner"));
    // Dye 14 is red.
    assert!(
        banner.is_some_and(|s| s.banner.len() == 1 && s.banner[0].1 == 14),
        "{done:?}"
    );
    client.close_menu().await;
    drop(client);
    server.player_left("Smith").await;
    server.stop().await;
}
