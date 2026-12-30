use super::*;

struct Node {
    name: String,
    children: Vec<usize>,
    executable: bool,
    parser: Option<i32>,
    provider: bool,
    redirect: Option<usize>,
}

// Decode the server output from the socket, independently of the tree builder.
fn decode(mut data: &[u8]) -> Vec<Node> {
    let count = get_varint(&mut data).unwrap() as usize;
    let mut nodes = Vec::new();
    for index in 0..count {
        let flags = take(&mut data, 1).unwrap()[0];
        assert_eq!(flags & !0x1f, 0);
        let children = (0..get_varint(&mut data).unwrap())
            .map(|_| {
                let id = get_varint(&mut data).unwrap() as usize;
                assert!(id > index && id < count);
                id
            })
            .collect();
        let redirect = (flags & 8 != 0).then(|| get_varint(&mut data).unwrap() as usize);
        assert!(redirect.is_none_or(|id| id < count));
        let name = if flags & 3 == 0 {
            assert_eq!(index, 0);
            String::new()
        } else {
            get_string(&mut data, 128).unwrap().to_owned()
        };
        let parser = if flags & 3 == 2 {
            let id = get_varint(&mut data).unwrap();
            match id {
                3 => {
                    let bounds = take(&mut data, 1).unwrap()[0];
                    assert_eq!(bounds & !3, 0);
                    let mut bound = |bit, open| {
                        if bounds & bit == 0 {
                            return open;
                        }
                        i32::from_be_bytes(take(&mut data, 4).unwrap().try_into().unwrap())
                    };
                    let min = bound(1, i32::MIN);
                    let max = bound(2, i32::MAX);
                    if name == "count" {
                        // Particles and loot slots may count from zero.
                        assert!([0, 1].contains(&min), "{min}");
                        assert!([99, 16_384, i32::MAX].contains(&max), "{max}");
                    }
                }
                2 => {
                    // A bit for each limit that follows.
                    let limits = take(&mut data, 1).unwrap()[0];
                    take(&mut data, 8 * limits.count_ones() as usize).unwrap();
                }
                4 => assert_eq!(take(&mut data, 9).unwrap(), [1, 0, 0, 0, 0, 0, 0, 0, 0]),
                5 => assert!(matches!(get_varint(&mut data).unwrap(), 0 | 2)),
                6 => {
                    // Bit 2 means players only; bit 1 limits the argument to one of them.
                    let kind = take(&mut data, 1).unwrap()[0];
                    let expected: &[u8] = match name.as_str() {
                        "targets" => &[0, 2],
                        "players" | "viewers" => &[2],
                        "player" => &[3],
                        "target" => &[1, 3],
                        "entities" => &[0],
                        _ => &[1],
                    };
                    assert!(expected.contains(&kind), "{name} {kind}");
                }
                1 => {
                    let limits = take(&mut data, 1).unwrap()[0];
                    assert_eq!(take(&mut data, 4).unwrap(), 0.0_f32.to_be_bytes());
                    if name == "integrity" {
                        assert_eq!(limits, 3);
                        assert_eq!(take(&mut data, 4).unwrap(), 1.0_f32.to_be_bytes());
                    } else {
                        assert_eq!(limits, 1);
                    }
                }
                31 => assert!(take(&mut data, 1).unwrap()[0] < 2),
                0 | 8..=16 | 21..=27 | 29 | 30 | 32..=41 | 49..=52 | 58 | 59 | 61 => {}
                44..=47 => assert!(
                    get_string(&mut data, 128)
                        .unwrap()
                        .starts_with("minecraft:")
                ),
                43 => assert_eq!(take(&mut data, 4).unwrap(), 1_i32.to_be_bytes()),
                _ => panic!("unexpected parser {id} for {name}"),
            }
            Some(id)
        } else {
            None
        };
        let provider = flags & 16 != 0;
        if provider {
            assert_eq!(get_string(&mut data, 128).unwrap(), "minecraft:ask_server");
        }
        nodes.push(Node {
            name,
            children,
            parser,
            provider,
            redirect,
            executable: flags & 4 != 0,
        });
    }
    assert_eq!(get_varint(&mut data).unwrap(), 0);
    assert!(data.is_empty());
    nodes
}

fn find<'a>(tree: &'a [Node], path: &str) -> Option<&'a Node> {
    let mut node = tree.first()?;
    for name in path.split_whitespace() {
        node = node
            .children
            .iter()
            .map(|&id| &tree[id])
            .find(|n| n.name == name)?;
    }
    Some(node)
}

async fn packet(client: &mut Client, expected: i32) -> Vec<u8> {
    timeout(Duration::from_secs(10), async {
        loop {
            let (id, body) = client.read().await;
            if id == expected {
                return body;
            }
            client.inspect(id, &body).await;
        }
    })
    .await
    .unwrap_or_else(|_| panic!("missing command packet {expected}"))
}

async fn complete(client: &mut Client, text: &str, expected: &[&str]) {
    let mut body = Vec::new();
    put_varint(901, &mut body);
    put_string(text, &mut body);
    client.send(15, &body).await;
    let raw = packet(client, 15).await;
    let mut data = raw.as_slice();
    assert_eq!(get_varint(&mut data).unwrap(), 901);
    let start = text
        .rfind(' ')
        .map_or(usize::from(text.starts_with('/')), |i| i + 1);
    assert_eq!(
        get_varint(&mut data).unwrap() as usize,
        text[..start].encode_utf16().count()
    );
    assert_eq!(
        get_varint(&mut data).unwrap() as usize,
        text[start..].encode_utf16().count()
    );
    let results: Vec<_> = (0..get_varint(&mut data).unwrap())
        .map(|_| {
            let value = get_string(&mut data, 128).unwrap();
            assert_eq!(take(&mut data, 1).unwrap(), [0]);
            value
        })
        .collect();
    assert_eq!(results, expected, "{text}");
    assert!(data.is_empty());
}

#[tokio::test]
#[ignore = "requires prepared official Minecraft 26.3 data"]
async fn live_completion_tracks_online_names_and_operator_changes() {
    let directory = tempfile::tempdir().unwrap();
    let mut server = Server::start_in_mode(directory.path(), "survival");
    let mut player = Client::join(&server.address, "Builder").await;
    let observer = Client::join(&server.address, "Observer").await;
    complete(&mut player, "/gamemode c", &[]).await;
    complete(&mut player, "/defaultgamemode c", &[]).await;
    complete(&mut player, "/clear o", &[]).await;
    complete(&mut player, "/help gam", &[]).await;
    complete(&mut player, "/?", &["?"]).await;
    complete(&mut player, "/? gam", &[]).await;
    complete(&mut player, "/time ", &["query"]).await;
    complete(&mut player, "/msg obs", &["Observer"]).await;

    server.command("op Builder");
    let tree = decode(&packet(&mut player, 16).await);
    for path in [
        "gamemode creative",
        "gamemode survival",
        "defaultgamemode creative",
        "defaultgamemode survival",
        "clear",
        "difficulty normal",
        "time set noon",
        "time query day",
        "whitelist list",
        "weather thunder",
        "xp set targets amount levels",
        "banlist ips",
        "spark profiler start",
        "summon skeleton",
        "summon minecraft:tnt",
    ] {
        assert!(
            find(&tree, path).is_some_and(|node| node.executable),
            "{path}"
        );
    }
    assert!(find(&tree, "gamemode spectator").is_some_and(|node| node.executable));
    assert!(find(&tree, "defaultgamemode spectator").is_some_and(|node| node.executable));
    assert!(!find(&tree, "defaultgamemode").unwrap().executable);
    for path in [
        "gamemode creative targets",
        "clear targets",
        "whitelist add player",
        "op player",
    ] {
        let node = find(&tree, path).unwrap();
        assert!(
            node.provider && node.parser == Some(6) && node.executable,
            "{path}"
        );
    }
    for (path, parser) in [
        ("tp location", 10),
        ("give targets item", 14),
        ("give targets item count", 3),
        ("tp targets destination", 6),
        ("kill targets", 6),
        ("scoreboard players set targets objective score", 3),
        ("execute if block pos block", 13),
        ("weather clear duration", 43),
        ("setblock position block", 12),
        ("time add ticks", 4),
    ] {
        assert_eq!(find(&tree, path).unwrap().parser, Some(parser), "{path}");
    }
    assert!(find(&tree, "help command").unwrap().provider);
    assert!(find(&tree, "? command").unwrap().provider);
    complete(&mut player, "/gamemode c", &["creative"]).await;
    complete(
        &mut player,
        "/defaultgamemode ",
        &["adventure", "creative", "spectator", "survival"],
    )
    .await;
    complete(&mut player, "/clear obs", &["Observer"]).await;
    complete(&mut player, "/gamemode creative ob", &["Observer"]).await;
    complete(&mut player, "/help gam", &["gamemode", "gamerule"]).await;
    complete(&mut player, "/? gam", &["gamemode", "gamerule"]).await;
    complete(&mut player, "/difficulty h", &["hard"]).await;
    complete(&mut player, "/weather r", &["rain"]).await;
    complete(&mut player, "/time set n", &["night", "noon"]).await;
    complete(&mut player, "/whitelist a", &["add"]).await;
    complete(&mut player, "/xp set Builder 3 l", &["levels"]).await;
    complete(&mut player, "/tp Builder O", &["Observer"]).await;
    complete(&mut player, "/give bu", &["Builder"]).await;
    complete(&mut player, "op bu", &["Builder"]).await;
    // `run` leads back to all commands and the rest to more of /execute.
    assert_eq!(find(&tree, "execute run").unwrap().redirect, Some(0));
    let again = find(&tree, "execute as targets").unwrap().redirect.unwrap();
    assert_eq!(tree[again].name, "execute");
    server
        .confirmed("scoreboard objectives add kills dummy", "[kills]")
        .await;
    server.confirmed("team add red", "[red]").await;
    complete(
        &mut player,
        "/execute as @a[limit=1] at @s run gamem",
        &["gamemode"],
    )
    .await;
    complete(&mut player, "/execute as @a run gamemode c", &["creative"]).await;
    complete(&mut player, "/scoreboard players set @a k", &["kills"]).await;
    complete(&mut player, "/team join r", &["red"]).await;
    complete(&mut player, "/msg 😀", &[]).await;
    // Reads the structure files.
    server
        .confirmed("place template igloo/top 100 100 100", "Loaded template")
        .await;
    complete(
        &mut player,
        "/place structure village_p",
        &["minecraft:village_plains"],
    )
    .await;
    complete(
        &mut player,
        "/locate structure #minecraft:vil",
        &["#minecraft:village"],
    )
    .await;
    complete(
        &mut player,
        "/place feature pile_h",
        &["minecraft:pile_hay"],
    )
    .await;
    drop(observer);
    server.player_left("Observer").await;
    complete(&mut player, "/msg obs", &[]).await;
    server.command("deop Builder");
    let tree = decode(&packet(&mut player, 16).await);
    assert!(find(&tree, "gamemode").is_none());
    assert!(find(&tree, "defaultgamemode").is_none());
    assert!(find(&tree, "clear").is_none());
    assert!(find(&tree, "time set").is_none());
    assert!(find(&tree, "spark profiler start").is_none());
    assert!(find(&tree, "time query day").is_some());
    complete(&mut player, "/gamemode c", &[]).await;
    drop(player);
    server.stop().await;
}
