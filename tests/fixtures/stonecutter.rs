use super::*;
use zerqon_inventory::ItemCatalog;

fn rows(mut packet: &[u8]) -> Vec<(i32, i32, i32)> {
    let properties = [
        "minecraft:smithing_template",
        "minecraft:smithing_base",
        "minecraft:smithing_addition",
        "minecraft:brewing_input",
        "minecraft:brewing_reagent",
    ];
    assert_eq!(get_varint(&mut packet).unwrap(), properties.len() as i32);
    for property in properties {
        assert_eq!(get_string(&mut packet, 256).unwrap(), property);
        let count = get_varint(&mut packet).unwrap();
        assert!((1..=1658).contains(&count));
        let mut unique = std::collections::BTreeSet::new();
        for _ in 0..count {
            let id = get_varint(&mut packet).unwrap();
            assert!((1..1658).contains(&id) && unique.insert(id));
        }
    }
    let rows = (0..get_varint(&mut packet).unwrap())
        .map(|_| {
            assert_eq!(get_varint(&mut packet).unwrap(), 2);
            let input = get_varint(&mut packet).unwrap();
            assert_eq!(get_varint(&mut packet).unwrap(), 5);
            let output = get_varint(&mut packet).unwrap();
            let count = get_varint(&mut packet).unwrap();
            assert_eq!(take(&mut packet, 2).unwrap(), [0, 0]);
            (input, output, count)
        })
        .collect();
    assert!(packet.is_empty());
    rows
}

async fn select(player: &mut Client, menu: i32, button: i32) {
    let mut payload = Vec::new();
    put_varint(menu, &mut payload);
    put_varint(button, &mut payload);
    player.send(17, &payload).await;
    player.ordered_snapshot().await;
}

async fn input(player: &mut Client, count: i32) {
    let slot = player.snapshot.slots[2..]
        .iter()
        .position(|v| v == &stone(count))
        .unwrap()
        + 2;
    player.menu_click(slot as i16, 0, 1).await;
    assert_eq!(player.snapshot.slots[0], stone(count));
    assert_eq!(player.snapshot.slots[1], None);
    assert_eq!(player.menu_data.get(&0), Some(&-1));
}

#[tokio::test]
#[ignore = "requires prepared official Minecraft 26.3 data"]
async fn stonecutter_select_take_replay_shift_close_clear_and_disconnect() {
    timeout(Duration::from_secs(60), async {
        let path = Path::new(env!("CARGO_MANIFEST_DIR")).join(".cache/vanilla/26.3");
        let items = ItemCatalog::load(&path).unwrap();
        let slab = items.item_id("minecraft:stone_slab").unwrap().0 as i32;
        let stone_id = items.item_id("minecraft:stone").unwrap().0 as i32;
        let dir = tempfile::tempdir().unwrap();
        let mut server = Server::start_in_mode(dir.path(), "survival");
        let mut player = Client::join(&server.address, "Cutter").await;
        let menu_block = [2, 64, 0];
        let options = rows(player.recipe_packet.as_ref().unwrap());
        let button = options
            .iter()
            .filter(|row| row.0 == stone_id)
            .position(|row| row.1 == slab && row.2 == 2)
            .unwrap() as i32;
        server.command("give Cutter stonecutter");
        player.sync().await;
        player.use_block([2, 63, 0], 500).await;
        assert!(player.snapshot.slots[36].is_none());
        server.command("give Cutter stone 5");
        player.sync().await;
        player.use_block(menu_block, 501).await;
        assert_eq!(player.menu_type, Some(24));
        let container = player.container;
        input(&mut player, 5).await;
        select(&mut player, container + 1, button).await;
        select(&mut player, container, 999).await;
        assert_eq!(player.menu_data[&0], -1);
        assert!(player.snapshot.slots[1].is_none());
        select(&mut player, container, button).await;
        assert_eq!(player.menu_data[&0], button as i16);
        assert_eq!(player.snapshot.slots[1], item_stack(slab, 2));
        let mut click = crafting_click_body(1, 0, 0, player.snapshot.state, true);
        click[0] = container as u8;
        for _ in 0..2 {
            player.send(18, &click).await;
            player.ordered_snapshot().await;
            assert_eq!(player.snapshot.slots[0], stone(4));
            assert_eq!(player.snapshot.cursor, item_stack(slab, 2));
        }
        player.menu_click(29, 0, 0).await;
        player.menu_click(1, 0, 1).await;
        assert!(player.snapshot.slots[..2].iter().all(Option::is_none));
        assert_eq!(real_count(&player.snapshot, slab), 10);
        player.close_menu().await;
        assert_eq!(real_count(&player.snapshot, slab), 10);
        assert_eq!(real_count(&player.snapshot, stone_id), 0);

        server.command("give Cutter stone 3");
        player.sync().await;
        player.use_block(menu_block, 502).await;
        input(&mut player, 3).await;
        let id = player.container;
        select(&mut player, id, button).await;
        player.close_menu().await;
        assert_eq!(real_count(&player.snapshot, stone_id), 3);
        assert_eq!(real_count(&player.snapshot, slab), 10);
        player.use_block(menu_block, 503).await;
        input(&mut player, 3).await;
        let id = player.container;
        select(&mut player, id, button).await;
        drop(player);
        server.player_left("Cutter").await;
        server.stop().await;
        drop(server);
        let mut server = Server::start_in_mode(dir.path(), "survival");
        let mut player = Client::join(&server.address, "Cutter").await;
        assert_eq!(real_count(&player.snapshot, stone_id), 3);
        assert_eq!(real_count(&player.snapshot, slab), 10);
        player.use_block(menu_block, 504).await;
        input(&mut player, 3).await;
        let id = player.container;
        select(&mut player, id, button).await;
        server
            .confirmed("clear Cutter", "Removed 13 item(s) from player Cutter")
            .await;
        player.ordered_snapshot().await;
        assert!(player.snapshot.slots.iter().all(Option::is_none));
        assert_eq!(player.menu_data[&0], -1);
        player.menu_click(1, 0, 0).await;
        assert!(player.snapshot.cursor.is_none());
        drop(player);
        server.stop().await;
    })
    .await
    .expect("stonecutter interaction timed out");
}

#[tokio::test]
#[ignore = "requires official Minecraft 26.3 reports and Java 25"]
async fn java_decodes_every_stonecutter_recipe_sent_to_a_real_connection() {
    let dir = tempfile::tempdir().unwrap();
    let mut server = Server::start_in_mode(dir.path(), "survival");
    let player = Client::join(&server.address, "RecipeProbe").await;
    let packet = player
        .recipe_packet
        .as_ref()
        .expect("missing Update Recipes");
    std::fs::write(dir.path().join("stonecutting.bin"), packet).unwrap();
    drop(player);
    server.stop().await;
    let data = Path::new(env!("CARGO_MANIFEST_DIR")).join(".cache/vanilla/26.3");
    let status = vanilla_java::oracle(&data, dir.path(), "StonecuttingProbe.java")
        .arg(data.join("data/minecraft/recipe"))
        .status()
        .unwrap();
    assert!(status.success());
}
