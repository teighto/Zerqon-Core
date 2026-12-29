async fn setup(with_plugin: bool, count: i32) -> (tempfile::TempDir, Server, Client) {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path();
    std::fs::write(path.join("eula.txt"), "eula=true\n").unwrap();
    std::fs::write(path.join("server.properties"),"server-ip=127.0.0.1\nserver-port=0\nmax-players=4\nonline-mode=false\nlevel-type=flat\nview-distance=1\nnetwork-compression-threshold=-1\n").unwrap();
    let mut settings = format!(
        "java_plugins={with_plugin}\nspawn_mobs=false\nconnection_throttle_ms=0\nupdate_check=false\nworld_sync_interval_ms=0\n"
    );
    for i in 0..100 {
        settings.push_str(&format!("[[anvil.custom-enchantments]]\nid='test:e{i}'\nsupported-items=['minecraft:diamond_sword']\n"));
    }
    std::fs::write(path.join("server.settings"), settings).unwrap();
    if with_plugin {
        let root = Path::new(env!("CARGO_MANIFEST_DIR"));
        std::fs::create_dir_all(path.join("plugins/java-plugins")).unwrap();
        std::fs::create_dir_all(path.join("libraries")).unwrap();
        for name in ["zerqon-java-host-0.0.1.jar", "gson-2.13.2.jar"] {
            std::fs::copy(
                root.join("libraries").join(name),
                path.join("libraries").join(name),
            )
            .unwrap();
        }
        std::fs::copy(
            root.join("target/java-plugins/anvil-plugin.jar"),
            path.join("plugins/java-plugins/anvil.jar"),
        )
        .expect("build Java fixtures first");
    }
    let mut server = Server::start_in_mode(path, "survival");
    let mut client = Client::join(&server.address, "Smith").await;
    server.command("setblock 2 64 0 anvil");
    server.command("give Smith diamond_sword");
    client.sync().await;
    let list = (0..count)
        .map(|i| format!("test:e{i}=1"))
        .collect::<Vec<_>>()
        .join(",");
    server.command(&format!("givebook Smith {list}"));
    client.sync().await;
    assert_eq!(
        client.snapshot.slots[37]
            .as_ref()
            .unwrap()
            .enchantments
            .len(),
        count as usize
    );
    server.command("xp set Smith 50 levels");
    client.sync().await;
    assert_eq!(client.experience, 5345);
    open(&mut client, count).await;
    (dir, server, client)
}

async fn open(client: &mut Client, count: i32) {
    client.use_block([2, 64, 0], 801).await;
    assert_eq!(client.menu_type, Some(8));
    for book in [false, true] {
        let slot = (3..39)
            .find(|&index| {
                client.snapshot.slots[index]
                    .as_ref()
                    .is_some_and(|s| s.enchantments.is_empty() != book)
            })
            .unwrap();
        client.menu_click(slot as i16, 0, 1).await;
    }
    let result = client.snapshot.slots[2].as_ref().expect("no preview");
    assert_eq!(
        result.enchantments,
        (43..43 + count).map(|i| (i, 1)).collect()
    );
}

#[tokio::test]
#[ignore = "requires prepared 26.3 data and built Java host and fixtures"]
async fn java_reprices_a_survival_purchase_before_debit() {
    let (_dir, mut server, mut client) = setup(true, 99).await;
    assert_eq!(client.menu_data.get(&0), Some(&7));
    client.menu_click(2, 0, 0).await;
    assert_eq!(
        client.snapshot.cursor.as_ref().unwrap().enchantments.len(),
        99
    );
    assert_eq!(client.experience, 3553, "50 - 7 = 43 levels");
    client.close_menu().await;
    server.stop().await;
}

#[tokio::test]
#[ignore = "requires prepared 26.3 data and built Java host and fixtures"]
async fn java_veto_leaves_both_inputs_and_levels_untouched() {
    let (_dir, mut server, mut client) = setup(true, 100).await;
    assert_eq!(client.menu_data.get(&0), Some(&39));
    assert!(
        client
            .anvil_message
            .as_deref()
            .unwrap()
            .contains("Anvil cost: 42 levels")
    );
    let before = client.snapshot.clone();
    let mut click = crafting_click_body(2, 0, 1, client.snapshot.state, false);
    click[0] = client.container as u8;
    client.send(18, &click).await;
    let corrected = timeout(Duration::from_secs(8), client.sync())
        .await
        .expect("missing inventory correction after anvil veto");
    assert_same_inventory(&corrected, &before);
    assert_eq!(client.menu_data.get(&0), Some(&39));
    assert_same_inventory(&client.ordered_snapshot().await, &before);
    assert_eq!(client.experience, 5345);
    client.close_menu().await;
    assert_eq!(client.snapshot.slots.iter().flatten().count(), 2);
    server.stop().await;
}

#[tokio::test]
#[ignore = "requires prepared 26.3 data"]
async fn survival_debits_real_levels_once_and_recovers_owned_inputs_on_restart() {
    let (dir, mut server, mut client) = setup(false, 100).await;
    assert_eq!(client.menu_data.get(&0), Some(&39));
    assert!(
        client
            .anvil_message
            .as_deref()
            .unwrap()
            .contains("Anvil cost: 100 levels")
    );
    let before = client.snapshot.slots.clone();
    client.menu_click(2, 0, 1).await;
    assert_eq!(
        client.snapshot.slots, before,
        "the capped display cannot fund a purchase"
    );
    assert_eq!(client.experience, 5345);
    server.child.kill().unwrap();
    server.child.wait().unwrap();
    drop(client);
    drop(server);
    let mut server = Server::start(dir.path());
    let mut client = Client::join(&server.address, "Smith").await;
    client.ordered_snapshot().await;
    assert_eq!(client.snapshot.slots.iter().flatten().count(), 2);
    open(&mut client, 100).await;
    server.command("xp set Smith 111 levels");
    client.sync().await;
    let mut rename = Vec::new();
    put_string("Клинок", &mut rename);
    client.send(49, &rename).await;
    client.ordered_snapshot().await;
    let mut expected = client.snapshot.slots[2].clone().unwrap();
    assert_eq!(expected.lore, ["Anvil cost: 101 levels"]);
    expected.lore.clear();
    assert_eq!(expected.name.as_deref(), Some("Клинок"));
    let mut body = crafting_click_body(2, 0, 1, client.snapshot.state, false);
    body[0] = client.container as u8;
    client.send(18, &body).await;
    client.send(18, &body).await;
    client.ordered_snapshot().await;
    assert_eq!(client.experience, 160, "111 - 101 leaves 10 levels");
    assert_eq!(client.menu_data.get(&0), Some(&0));
    assert!(client.snapshot.slots[..3].iter().all(Option::is_none));
    client.close_menu().await;
    assert_eq!(
        client.snapshot.slots.iter().flatten().collect::<Vec<_>>(),
        vec![&expected]
    );
    drop(client);
    server.player_left("Smith").await;
    let client = Client::join(&server.address, "Smith").await;
    assert_eq!(client.experience, 160);
    assert_eq!(
        client.snapshot.slots.iter().flatten().collect::<Vec<_>>(),
        vec![&expected]
    );
    server.stop().await;
    let mut server = Server::start(dir.path());
    let client = Client::join(&server.address, "Smith").await;
    assert_eq!(client.experience, 160);
    assert_eq!(
        client.snapshot.slots.iter().flatten().collect::<Vec<_>>(),
        vec![&expected]
    );
    server.stop().await;
}

#[tokio::test]
#[ignore = "requires prepared 26.3 data"]
async fn creative_anvil_repairs_only_needed_materials_and_charges_no_xp() {
    let dir = tempfile::tempdir().unwrap();
    let mut server = Server::start_in_mode(dir.path(), "creative");
    let mut client = Client::join(&server.address, "Smith").await;
    let items = zerqon_inventory::ItemCatalog::load(
        &Path::new(env!("CARGO_MANIFEST_DIR")).join(".cache/vanilla/26.3"),
    )
    .unwrap();
    let item = |name| items.item_id(name).unwrap().0 as i32;
    server.command("setblock 2 64 0 damaged_anvil");
    let mut body = 36_i16.to_be_bytes().to_vec();
    put_varint(1, &mut body);
    put_varint(item("minecraft:diamond_sword"), &mut body);
    // Serverbound components include their byte length. Damage 500 uses two bytes.
    body.extend_from_slice(&[1, 0, 3, 2]);
    put_varint(500, &mut body);
    client.send(57, &body).await;
    let before = client.sync().await;
    assert_eq!(before.slots[36].as_ref().unwrap().damage, 500);
    client
        .creative_stack(37, item_stack(item("minecraft:diamond"), 4))
        .await;
    client.use_block([2, 64, 0], 801).await;
    client.menu_click(30, 0, 1).await;
    client.menu_click(31, 0, 1).await;
    assert_eq!(client.menu_data.get(&0), Some(&2));
    let before = client.snapshot.clone();
    let mut oversized = Vec::new();
    put_string(&"😀".repeat(26), &mut oversized);
    client.send(49, &oversized).await;
    let after = client.ordered_snapshot().await;
    assert_eq!(after.slots, before.slots);
    assert_eq!(after.state, before.state);
    let result = client.menu_click(2, 0, 0).await;
    assert_eq!(
        result.cursor,
        item_stack(item("minecraft:diamond_sword"), 1)
    );
    assert_eq!(result.slots[1], item_stack(item("minecraft:diamond"), 2));
    assert!(result.slots[0].is_none() && result.slots[2].is_none());
    assert_eq!(client.experience, 0);
    client.close_menu().await;
    server.stop().await;
}
