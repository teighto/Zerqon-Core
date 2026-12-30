use super::*;
use serde_json::json;
use zerqon_blocks::Catalog;

async fn translated(client: &mut Client, expected: serde_json::Value) {
    timeout(Duration::from_secs(8), async {
        loop {
            let (id, body) = client.read().await;
            client.inspect(id, &body).await;
            if id == 124 {
                let message = feedback::component(&body);
                if message["translate"] == expected["translate"] {
                    assert_eq!(message, expected);
                    return;
                }
            }
        }
    })
    .await
    .unwrap_or_else(|_| panic!("missing feedback {expected}"));
}

fn empty(snapshot: &Snapshot) {
    assert!(snapshot.slots.iter().all(Option::is_none));
    assert!(snapshot.cursor.is_none());
    assert!(snapshot.hands.iter().all(Option::is_none));
    assert!(snapshot.worn.iter().all(Option::is_none));
}

async fn clear_scenario() {
    let dir = tempfile::tempdir().unwrap();
    let mut server = Server::start_in_mode(dir.path(), "creative");
    let mut actor = Client::join(&server.address, "Admin").await;
    let mut target = Client::join(&server.address, "Target").await;
    let blocks = Catalog::embedded().unwrap();
    let stack = |name: &str, count| {
        item_stack(
            blocks.item_id(&format!("minecraft:{name}")).unwrap() as i32,
            count,
        )
    };
    server
        .confirmed("op Admin", "Made Admin a server operator")
        .await;
    server.confirmed("clear", "Usage: /clear <targets>").await;
    target.creative_stack(1, stack("oak_log", 1)).await;
    target.creative_stack(36, stone(6)).await;
    target.creative_stack(45, stack("stick", 2)).await;
    let before = target.click(36, 0, false).await;
    assert_eq!(before.cursor, stone(6));
    assert_eq!(before.slots[0], stack("oak_planks", 4));
    target.command("clear").await;
    target.chat_containing("you do not have permission").await;
    assert_eq!(target.ordered_snapshot().await.cursor, stone(6));
    actor.command("clear Target").await;
    translated(&mut actor,json!({"translate":"commands.clear.success.single","with":[{"text":"9"},{"text":"Target"}]})).await;
    let after = target.sync().await;
    assert_ne!(before.state, after.state);
    empty(&after);
    actor.creative_stack(36, stone(3)).await;
    actor.command("clear").await;
    translated(
        &mut actor,
        json!({"translate":"commands.clear.success.single","with":[{"text":"3"},{"text":"Admin"}]}),
    )
    .await;
    empty(&actor.snapshot);

    // A workbench input is owned by the player. Clearing only this slot must
    // still commit a player revision, with no phantom result or returned log.
    server
        .confirmed("setblock 2 64 0 crafting_table", "Changed the block at")
        .await;
    target.creative_stack(36, stack("oak_log", 1)).await;
    target.use_block([2, 64, 0], 41).await;
    assert_eq!(target.menu_type, Some(12));
    target.menu_click(37, 0, 0).await;
    target.menu_click(1, 0, 0).await;
    assert_eq!(target.snapshot.slots[0], stack("oak_planks", 4));
    server
        .confirmed("clear Target", "Removed 1 item(s) from player Target")
        .await;
    empty(&target.sync().await);
    empty(&target.close_menu().await);

    // Stored goods stay in the block inventory while the player's own slots
    // are cleared. Reopening after a restart verifies both sides on disk.
    server
        .confirmed("setblock -2 64 2 barrel", "Changed the block at")
        .await;
    let barrel = [-2, 64, 2];
    target.creative_stack(36, stack("diamond", 7)).await;
    target.creative_stack(37, stone(5)).await;
    target.use_block(barrel, 42).await;
    assert_eq!(target.menu_type, Some(2));
    target.menu_click(54, 0, 1).await;
    assert_eq!(target.snapshot.slots[0], stack("diamond", 7));
    server
        .confirmed("clear Target", "Removed 5 item(s) from player Target")
        .await;
    assert_eq!(target.sync().await.slots[0], stack("diamond", 7));
    empty(&target.close_menu().await);
    server
        .confirmed("clear Target", "No items were found on player Target")
        .await;
    drop((target, actor));
    server.stop().await;
    drop(server);
    let mut server = Server::start(dir.path());
    let mut target = Client::join(&server.address, "Target").await;
    empty(&target.snapshot);
    target.use_block(barrel, 43).await;
    assert_eq!(target.snapshot.slots[0], stack("diamond", 7));
    drop(target);
    server.stop().await;
}

#[tokio::test]
#[ignore = "requires prepared official Minecraft 26.3 data"]
async fn clear_counts_owned_items_and_preserves_a_shared_container_across_restart() {
    timeout(Duration::from_secs(65), clear_scenario())
        .await
        .expect("clear scenario timed out");
}

async fn default_scenario() {
    let directory = tempfile::tempdir().unwrap();
    let mut server = Server::start_in_mode(directory.path(), "creative");
    let mut actor = Client::join(&server.address, "Admin").await;
    assert_login_mode(&actor, 1, 0x0d);
    let path = directory.path().join("server.properties");
    let mut original = std::fs::read_to_string(&path)
        .unwrap()
        .replace('\n', "\r\n");
    original.push_str("# admin note\r\nmotd=keep=equals\r\nowner-setting=keep");
    std::fs::write(&path, &original).unwrap();
    actor.command("defaultgamemode survival").await;
    actor.chat_containing("you do not have permission").await;
    server
        .confirmed("op Admin", "Made Admin a server operator")
        .await;
    actor.command("defaultgamemode builder").await;
    actor.chat_containing("Usage: /defaultgamemode").await;
    assert_eq!(std::fs::read_to_string(&path).unwrap(), original);
    let invalid = format!("{original}\r\ngamemode=survival\r\n");
    std::fs::write(&path, &invalid).unwrap();
    actor.command("defaultgamemode survival").await;
    actor.chat_containing("§c").await;
    assert_eq!(std::fs::read_to_string(&path).unwrap(), invalid);
    let established = Client::join(&server.address, "Established").await;
    assert_login_mode(&established, 1, 0x0d);
    std::fs::write(&path, &original).unwrap();
    actor.command("defaultgamemode survival").await;
    translated(&mut actor,json!({"translate":"commands.defaultgamemode.success","with":[{"translate":"gameMode.survival"}]})).await;
    assert_eq!(
        std::fs::read_to_string(&path).unwrap(),
        original.replace("gamemode=creative", "gamemode=survival")
    );
    let fresh = Client::join(&server.address, "Fresh").await;
    assert_login_mode(&fresh, 0, 0);
    assert_eq!(actor.tab_mode(established.uuid, "Established").await, 1);
    drop((actor, established, fresh));
    server.stop().await;
    drop(server);
    let mut server = Server::start(directory.path());
    let existing = Client::join(&server.address, "Established").await;
    let fresh = Client::join(&server.address, "AfterRestart").await;
    assert_login_mode(&existing, 1, 0x0d);
    assert_login_mode(&fresh, 0, 0);
    server
        .confirmed(
            "defaultgamemode creative",
            "The default game mode is now creative",
        )
        .await;
    let latest = Client::join(&server.address, "Last").await;
    assert_login_mode(&latest, 1, 0x0d);
    assert_eq!(std::fs::read_to_string(&path).unwrap(), original);
    drop((existing, fresh, latest));
    server.stop().await;
}

#[tokio::test]
#[ignore = "requires prepared official Minecraft 26.3 data"]
async fn default_mode_is_persistent_and_only_changes_new_player_records() {
    timeout(Duration::from_secs(65), default_scenario())
        .await
        .expect("default mode scenario timed out");
}
