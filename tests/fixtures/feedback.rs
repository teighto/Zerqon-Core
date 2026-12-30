use super::*;
use serde_json::{Value, json};

// These fixtures use ASCII names and translations. Parse the actual NBT
// types, nesting and packet boundary independently of the server encoder.
fn string(data: &mut &[u8]) -> String {
    let len = u16::from_be_bytes(take(data, 2).unwrap().try_into().unwrap());
    String::from_utf8(take(data, usize::from(len)).unwrap().to_vec()).unwrap()
}

fn compound(data: &mut &[u8], depth: u8) -> Value {
    assert!(depth < 6);
    let mut fields = serde_json::Map::new();
    loop {
        let tag = take(data, 1).unwrap()[0];
        if tag == 0 {
            return Value::Object(fields);
        }
        let key = string(data);
        let value = match tag {
            1 => Value::Bool(read_bool(data)),
            8 => Value::String(string(data)),
            9 => {
                assert_eq!(take(data, 1).unwrap(), [10], "expected a list of compounds");
                let count = i32::from_be_bytes(take(data, 4).unwrap().try_into().unwrap());
                assert!((0..=16).contains(&count));
                Value::Array((0..count).map(|_| compound(data, depth + 1)).collect())
            }
            _ => panic!("unexpected chat tag {tag} in {key}"),
        };
        assert!(fields.insert(key, value).is_none());
    }
}

pub(super) fn component(mut body: &[u8]) -> Value {
    let value = match take(&mut body, 1).unwrap()[0] {
        8 => Value::String(string(&mut body)),
        10 => compound(&mut body, 0),
        tag => panic!("unexpected component tag {tag}"),
    };
    assert_eq!(body, [0], "expected overlay=false and no trailing data");
    value
}

fn admin(sender: &str, message: &Value) -> Value {
    json!({
        "translate": "chat.type.admin", "color": "gray", "italic": true,
        "with": [{"text": sender}, message]
    })
}

type Messages = [Vec<Value>; 3];

async fn collect_until(client: &mut Client, prefix: &str, out: &mut Vec<Value>) {
    timeout(Duration::from_secs(8), async {
        loop {
            let (id, body) = client.read().await;
            client.inspect(id, &body).await;
            if id == 124 {
                let message = component(&body);
                if message.as_str().is_some_and(|s| s.starts_with(prefix)) {
                    break;
                }
                out.push(message);
            }
        }
    })
    .await
    .unwrap_or_else(|_| panic!("missing feedback marker {prefix:?}, got {out:?}"));
}

async fn drain_broadcast(
    server: &mut Server,
    clients: &mut [Client; 3],
    mut messages: Messages,
) -> Messages {
    // Console /say goes through the same ordered outbound queues as operator
    // notifications. Reaching it proves absence without guessing a delay.
    server.command("say feedback-end");
    for (client, out) in clients.iter_mut().zip(&mut messages) {
        collect_until(client, "[Server] feedback-end", out).await;
    }
    messages
}

async fn execute(
    server: &mut Server,
    clients: &mut [Client; 3],
    actor: usize,
    command: &str,
) -> Messages {
    let mut messages = Messages::default();
    let client = &mut clients[actor];
    client.command(command).await;
    // The second command completes after the first command has enqueued all
    // its notices. Direct command replies can precede earlier queue delivery.
    client.command("version").await;
    collect_until(
        client,
        "This server is running Zerqon",
        &mut messages[actor],
    )
    .await;
    drain_broadcast(server, clients, messages).await
}

async fn scenario() {
    let dir = tempfile::tempdir().unwrap();
    let mut server = Server::start_in_mode(dir.path(), "survival");
    let mut clients = [
        Client::join(&server.address, "Admin").await,
        Client::join(&server.address, "Helper").await,
        Client::join(&server.address, "Guest").await,
    ];
    drain_broadcast(&mut server, &mut clients, Messages::default()).await;
    server
        .confirmed("op Admin", "Made Admin a server operator")
        .await;
    let granted = json!({"translate":"commands.op.success","with":[{"text":"Admin"}]});
    assert_eq!(
        drain_broadcast(&mut server, &mut clients, Messages::default()).await,
        [vec![admin("Server", &granted)], vec![], vec![]]
    );

    let granted = json!({"translate":"commands.op.success","with":[{"text":"Helper"}]});
    assert_eq!(
        execute(&mut server, &mut clients, 0, "op Helper").await,
        [
            vec![granted.clone()],
            vec![admin("Admin", &granted)],
            vec![]
        ]
    );

    let [lines, helper, guest] = execute(&mut server, &mut clients, 0, "help").await;
    assert!(helper.is_empty() && guest.is_empty());
    assert!(lines.iter().all(|l| {
        l.as_str()
            .is_some_and(|s| s.starts_with('/') && !s.contains(['\n', '\r']))
    }));
    for root in ["/help", "/op", "/deop", "/gamemode", "/save-all"] {
        assert_eq!(
            lines
                .iter()
                .filter(|l| l.as_str().unwrap().split_whitespace().next() == Some(root))
                .count(),
            1,
            "{root}: {lines:?}"
        );
    }
    let [lines, helper, guest] = execute(&mut server, &mut clients, 0, "help gamemode").await;
    assert!(helper.is_empty() && guest.is_empty());
    assert_eq!(
        lines,
        [
            "survival",
            "creative",
            "adventure",
            "spectator",
            "0",
            "1",
            "2",
            "3"
        ]
        .map(|mode| json!(format!("/gamemode {mode} [<targets>]")))
    );

    let [admin_lines, helper, guest] = execute(&mut server, &mut clients, 2, "help").await;
    assert!(admin_lines.is_empty() && helper.is_empty());
    assert!(guest.contains(&json!("/version")) && guest.contains(&json!("/list [uuids]")));
    assert!(guest.iter().all(|line| {
        !["/op", "/deop", "/gamemode", "/save-all"]
            .contains(&line.as_str().unwrap().split_whitespace().next().unwrap())
    }));
    assert_eq!(
        execute(&mut server, &mut clients, 2, "help gamemode").await,
        [
            vec![],
            vec![],
            vec![json!("Unknown command or insufficient permissions")]
        ]
    );

    let own = json!({"translate":"commands.gamemode.success.self","with":[{"translate":"gameMode.creative"}]});
    assert_eq!(
        execute(&mut server, &mut clients, 0, "gamemode creative").await,
        [vec![own.clone()], vec![admin("Admin", &own)], vec![]]
    );
    let other = json!({"translate":"commands.gamemode.success.other","with":[{"text":"Guest"},{"translate":"gameMode.creative"}]});
    let changed =
        json!({"translate":"gameMode.changed","with":[{"translate":"gameMode.creative"}]});
    assert_eq!(
        execute(&mut server, &mut clients, 0, "gamemode creative Guest").await,
        [
            vec![other.clone()],
            vec![admin("Admin", &other)],
            vec![changed]
        ]
    );
    let revoked = json!({"translate":"commands.deop.success","with":[{"text":"Helper"}]});
    assert_eq!(
        execute(&mut server, &mut clients, 0, "deop Helper").await,
        [vec![revoked], vec![], vec![]]
    );
    let own = json!({"translate":"commands.gamemode.success.self","with":[{"translate":"gameMode.survival"}]});
    assert_eq!(
        execute(&mut server, &mut clients, 0, "gamemode survival").await,
        [vec![own], vec![], vec![]]
    );
    assert_eq!(
        execute(&mut server, &mut clients, 1, "op Guest").await,
        [
            vec![],
            vec![json!(
                "§cI'm sorry, but you do not have permission to perform this command. Please contact the server administrators if you believe that this is in error."
            )],
            vec![]
        ]
    );
    drop(clients);
    server.stop().await;
}

#[tokio::test]
#[ignore = "requires prepared official Minecraft 26.3 data"]
async fn operator_notifications_are_private_translated_and_help_is_one_line_per_packet() {
    timeout(Duration::from_secs(60), scenario())
        .await
        .expect("command feedback scenario timed out");
}
