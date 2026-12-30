//! The recipe book, advancements and statistics.
use super::{commands::all, *};

/// Reads until a packet with this id fits, and returns its body.
async fn packet(
    client: &mut Client,
    wanted: i32,
    what: &str,
    fits: impl Fn(&[u8]) -> bool,
) -> Vec<u8> {
    timeout(Duration::from_secs(8), async {
        loop {
            let (id, body) = client.read().await;
            client.inspect(id, &body).await;
            if id == wanted && fits(&body) {
                return body;
            }
        }
    })
    .await
    .unwrap_or_else(|_| panic!("missing packet {wanted}: {what}"))
}

fn has(body: &[u8], text: &str) -> bool {
    body.windows(text.len()).any(|part| part == text.as_bytes())
}

/// What the server wrote about a player who left.
pub(super) fn page(server: &Path, kind: &str, player: Uuid) -> serde_json::Value {
    let folder = server.join("worlds/world/players").join(kind);
    let text = std::fs::read(folder.join(format!("{player}.json"))).unwrap();
    serde_json::from_slice(&text).unwrap()
}

/// Keeps a packet for the check against the original classes.
fn keep(name: &str, id: i32, body: &[u8]) {
    if let Some(folder) = std::env::var_os("ZERQON_KEEP_PACKETS") {
        let mut whole = Vec::new();
        put_varint(id, &mut whole);
        whole.extend_from_slice(body);
        std::fs::write(Path::new(&folder).join(name), whole).unwrap();
    }
}

#[tokio::test(flavor = "multi_thread")]
#[ignore = "requires the native data pack"]
async fn crafting_teaches_recipes_and_makes_advancements() {
    let directory = tempfile::tempdir().unwrap();
    let mut server = Server::start_in_mode(directory.path(), "survival");
    let mut one = Client::join(&server.address, "One").await;
    // A log in the inventory unlocks planks, planks a crafting table.
    server.command("give One oak_log 3");
    // All recipes of one tick come together, after the book itself.
    packet(&mut one, 75, "planks", |body| {
        body[0] > 1 && body.last() == Some(&0)
    })
    .await;
    all(
        &mut server,
        &[
            ("recipe take One oak_planks", "Took 1 recipe(s) from One"),
            (
                "recipe take One oak_planks",
                "No recipes could be forgotten",
            ),
            (
                "recipe give One nothing",
                "Unknown recipe: minecraft:nothing",
            ),
        ],
    )
    .await;
    packet(&mut one, 76, "planks", |_| true).await;
    server.command("recipe give One oak_planks");
    let taught = packet(&mut one, 75, "planks again", |body| body[0] == 1).await;
    let planks = get_varint(&mut &taught[1..]).unwrap();

    // The recipe book lays the log into the grid.
    let mut place = vec![0];
    put_varint(planks, &mut place);
    place.push(0);
    one.send(39, &place).await;
    let laid = one.ordered_snapshot().await;
    assert_eq!(laid.slots[0], item_stack(OAK_PLANKS, 4));
    assert_eq!(real_count(&laid, OAK_LOG), 3);
    let made = one.crafting_click(0, 0, 1, laid.state, false).await;
    assert_eq!(real_count(&made, OAK_PLANKS), 4);
    all(
        &mut server,
        &[
            (
                "scoreboard objectives add c minecraft.crafted:minecraft.oak_planks",
                "Created",
            ),
            ("clear One oak_log", "Removed 2 item"),
        ],
    )
    .await;
    // Without the ingredients only a shadow of the recipe appears.
    one.send(39, &place).await;
    packet(&mut one, 64, "the shadow", |body| body[0] == 0).await;

    // Counts are gathered once a tick.
    let counts = loop {
        one.send(12, &[1]).await;
        let counts = packet(&mut one, 3, "statistics", |_| true).await;
        if counts[0] > 0 {
            break counts;
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    };
    keep("stats.bin", 3, &counts);

    // The root of the first tab, its toast and its line in the chat.
    server.command("give One crafting_table");
    let news = packet(&mut one, 133, "the first advancement", |body| {
        has(body, "minecraft:story/root")
    })
    .await;
    assert_eq!(news[0], 0);
    server.command("give One cobblestone");
    packet(&mut one, 124, "the chat line", |body| {
        has(body, "chat.type.advancement.task") && has(body, "advancements.story.mine_stone.title")
    })
    .await;
    let mut tab = vec![0];
    put_string("minecraft:story/root", &mut tab);
    one.send(51, &tab).await;
    packet(&mut one, 87, "the tab", |body| {
        body[0] == 1 && has(body, "minecraft:story/root")
    })
    .await;
    all(
        &mut server,
        &[
            (
                "advancement grant One only story/mine_stone",
                "Couldn't grant advancement [Stone Age] to One as they already have it",
            ),
            (
                "advancement revoke One only story/mine_stone",
                "Revoked the advancement [Stone Age] from One",
            ),
            (
                "advancement grant One only story/mine_stone nothing",
                "The advancement [Stone Age] does not contain the criterion 'nothing'",
            ),
            (
                "advancement grant One only nowhere",
                "Unknown advancement 'minecraft:nowhere'",
            ),
            (
                "gamerule show_advancement_messages false",
                "show_advancement_messages",
            ),
            ("gamerule limited_crafting true", "limited_crafting"),
            ("recipe take One *", "recipe(s) from One"),
        ],
    )
    .await;
    // Unknown recipes give nothing while crafting is limited.
    one.ordered_snapshot().await;
    server.command("give One birch_log 1");
    packet(&mut one, 75, "birch planks", |_| true).await;
    all(&mut server, &[("recipe take One *", "recipe(s) from One")]).await;
    let held = one.ordered_snapshot().await;
    let from = (9..45).find(|slot| {
        let slot = &held.slots[*slot as usize];
        slot.as_ref().is_some_and(|stack| stack.item == OAK_LOG + 2)
    });
    let from = from.expect("the birch log");
    one.crafting_click(from, 0, 0, held.state, false).await;
    let limited = one.crafting_click(1, 0, 0, held.state, false).await;
    assert!(limited.slots[1].is_some() && limited.slots[0].is_none());
    all(
        &mut server,
        &[("gamerule limited_crafting false", "limited_crafting")],
    )
    .await;

    all(
        &mut server,
        &[("advancement grant One everything", "advancements to One")],
    )
    .await;
    // Sent at once with all pictures, or in parts.
    let whole = packet(&mut one, 133, "everything", |body| {
        has(body, "minecraft:end/dragon_egg") && has(body, "minecraft:nether/root")
    })
    .await;
    keep("advancements.bin", 133, &whole);

    let uuid = one.uuid;
    one.close_crafting().await;
    drop(one);
    server.stop().await;
    drop(server);
    let read = |kind: &str| page(directory.path(), kind, uuid);
    assert_eq!(read("advancements")["minecraft:story/root"]["done"], true);
    let stats = &read("stats")["stats"];
    assert_eq!(stats["minecraft:crafted"]["minecraft:oak_planks"], 4);
    assert_eq!(stats["minecraft:custom"]["minecraft:leave_game"], 1);

    let mut server = Server::start_in_mode(directory.path(), "survival");
    let one = Client::join(&server.address, "One").await;
    all(
        &mut server,
        &[
            (
                "advancement grant One only story/root",
                "Couldn't grant advancement [Minecraft] to One as they already have it",
            ),
            ("recipe take One bread", "Took 1 recipe(s) from One"),
        ],
    )
    .await;
    drop(one);
    server.stop().await;
}

#[tokio::test(flavor = "multi_thread")]
#[ignore = "requires the native data pack"]
async fn packs_reward_players_and_statistics_fill_objectives() {
    let directory = tempfile::tempdir().unwrap();
    let mut server = Server::start_in_mode(directory.path(), "survival");
    server.stop().await;
    drop(server);
    let pack = directory.path().join("worlds/world/datapacks/deeds");
    let write = |name: &str, text: &str| {
        let path = pack.join(name);
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(path, text).unwrap();
    };
    write(
        "pack.mcmeta",
        r#"{"pack":{"min_format":88,"max_format":200,"description":"deeds"}}"#,
    );
    write(
        "data/test/advancement/stick.json",
        r#"{"criteria":{"stick":{"trigger":"minecraft:inventory_changed","conditions":{"items":[{"items":"minecraft:stick"}]}}},
           "rewards":{"function":"test:gift","experience":7}}"#,
    );
    write(
        "data/test/function/gift.mcfunction",
        "give @s diamond 2\nadvancement revoke @s only test:stick\n",
    );
    let mut server = Server::start_in_mode(directory.path(), "survival");
    let mut one = Client::join(&server.address, "One").await;
    all(
        &mut server,
        &[
            (
                "scoreboard objectives add kills minecraft.killed:minecraft.pig",
                "Created",
            ),
            (
                "scoreboard objectives add dealt minecraft.custom:minecraft.damage_dealt",
                "Created",
            ),
            ("give One stick", "Gave 1"),
        ],
    )
    .await;
    packet(&mut one, 124, "the reward", |body| has(body, "diamond")).await;
    all(
        &mut server,
        &[("xp query One levels", "One has 1 experience levels")],
    )
    .await;
    one.ordered_snapshot().await;
    drop(one);
    server.stop().await;
}
