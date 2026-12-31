//! The fight against the ender dragon, from the first bar to a second dragon.
use super::{
    commands::{all, until},
    *,
};
use serde_json::Value;
use std::path::Path;

const TITLE: &[u8] = b"entity.minecraft.ender_dragon";

fn record(root: &Path) -> Value {
    let path = root.join("worlds/world_the_end/dragon-fight.json");
    std::fs::read(path)
        .ok()
        .and_then(|bytes| serde_json::from_slice(&bytes).ok())
        .unwrap_or_default()
}

/// The next packet, or nothing for a while: the dragon often flies out of the
/// small sight of these tests, and then the End is silent.
async fn hear(client: &mut Client) -> Option<(i32, Vec<u8>)> {
    let packet = timeout(Duration::from_secs(4), client.read()).await.ok()?;
    client.inspect(packet.0, &packet.1).await;
    Some(packet)
}

async fn answering(client: &mut Client, work: impl Future<Output = ()>) {
    tokio::pin!(work);
    loop {
        tokio::select! {
            () = &mut work => return,
            _ = hear(client) => {}
        }
    }
}

/// Waits for the boss bar with this operation.
async fn bar(client: &mut Client, operation: u8) -> Vec<u8> {
    timeout(Duration::from_secs(60), async {
        loop {
            let Some((id, body)) = hear(client).await else {
                continue;
            };
            let named = body.windows(TITLE.len()).any(|part| part == TITLE);
            if id == 9 && body[16] == operation && (operation != 0 || named) {
                return body;
            }
        }
    })
    .await
    .expect("no boss bar")
}

/// Tells the server that the player stands where it is.
async fn stand(client: &mut Client) {
    let mut body = Vec::new();
    for axis in client.position {
        body.extend_from_slice(&axis.to_be_bytes());
    }
    body.push(1);
    client.send(30, &body).await;
}

pub(super) async fn travel(server: &mut Server, client: &mut Client, at: [f64; 3]) {
    let [x, y, z] = at;
    server.command(&format!(
        "execute in the_end run tp Hunter {x:?} {y:?} {z:?}"
    ));
    client.position = [f64::NAN; 3];
    timeout(Duration::from_secs(20), async {
        while client.position != at {
            hear(client).await;
        }
    })
    .await
    .expect("teleport");
    stand(client).await;
}

#[tokio::test(flavor = "multi_thread")]
#[ignore = "requires prepared official Minecraft 26.3 data"]
async fn a_dragon_falls_and_four_crystals_call_another() {
    timeout(Duration::from_secs(240), scenario())
        .await
        .expect("the fight timed out");
}

async fn scenario() {
    let directory = tempfile::tempdir().unwrap();
    let mut server = Server::start_in_mode(directory.path(), "creative");
    let mut client = Client::join(&server.address, "Hunter").await;
    let end = "execute in the_end ";
    travel(&mut server, &mut client, [0.5, 110.0, 0.5]).await;
    let shown = bar(&mut client, 0).await;
    // Pink, one piece, with music and fog.
    assert_eq!(shown[shown.len() - 3..], [0, 0, 6]);
    answering(&mut client, async {
        let dragon = format!("{end}if entity @e[type=ender_dragon] run say it flies");
        until(&mut server, &dragon, "it flies").await;
    })
    .await;
    let fight = record(directory.path());
    let y = fight["exit"][1].as_i64().expect("the portal has a place") as i32;
    assert_eq!(fight["killed"], false);
    assert_eq!(fight["gateways"].as_array().unwrap().len(), 20);
    let [heart, rim] = [[1, y, 0], [3, y, 0]];
    let there = |[x, y, z]: [i32; 3], block: &str, say: &str| {
        format!("{end}if block {x} {y} {z} {block} run say {say}")
    };
    answering(&mut client, async {
        all(
            &mut server,
            &[
                (&there(heart, "air", "closed"), "closed"),
                (&there(rim, "bedrock", "framed"), "framed"),
                ("kill @e[type=end_crystal]", "Killed 10 entities"),
                (
                    &format!("{end}run setblock 1 {} 1 chest", y + 1),
                    "Changed the block",
                ),
                (
                    &format!(
                        "{end}run item replace block 1 {} 1 container.0 with diamond 3",
                        y + 1
                    ),
                    "Replaced a slot",
                ),
            ],
        )
        .await;
    })
    .await;
    server.command("kill @e[type=ender_dragon]");
    bar(&mut client, 1).await;
    answering(&mut client, async {
        until(&mut server, &there(heart, "end_portal", "open"), "open").await;
        // What stood in the way drops what it held.
        let spilled = format!("{end}if entity @e[type=item] run say it spilled");
        until(&mut server, &spilled, "it spilled").await;
        until(
            &mut server,
            &there([0, y + 4, 0], "dragon_egg", "egg"),
            "egg",
        )
        .await;
    })
    .await;
    let fight = record(directory.path());
    assert_eq!(
        (&fight["killed"], &fight["before"]),
        (&true.into(), &true.into())
    );
    assert_eq!(fight["gateways"].as_array().unwrap().len(), 19);

    // What happened stays after a restart.
    drop(client);
    server.stop().await;
    let mut server = Server::start_in_mode(directory.path(), "creative");
    let mut client = Client::join(&server.address, "Hunter").await;
    travel(&mut server, &mut client, [1.5, f64::from(y) + 1.5, 1.5]).await;
    server
        .confirmed("give Hunter end_crystal 4", "Gave 4")
        .await;
    answering(&mut client, server.live_through(20)).await;
    let crystal = super::vehicles::entity_types()("end_crystal");
    for [x, z] in [[3, 0], [-3, 0], [0, 3], [0, -3]] {
        super::props::places(&mut client, [x, y, z], crystal).await;
    }
    answering(&mut client, async {
        until(
            &mut server,
            &there(heart, "air", "closed again"),
            "closed again",
        )
        .await;
        all(&mut server, &[("tick sprint 800", "The game is sprinting")]).await;
        let dragon = format!("{end}if entity @e[type=ender_dragon] run say it returned");
        until(&mut server, &dragon, "it returned").await;
        // The towers have their crystals again, and the four are gone.
        all(
            &mut server,
            &[
                ("kill @e[type=end_crystal]", "Killed 10 entities"),
                (
                    &format!("{end}run setblock 0 {} 0 air", y + 4),
                    "Changed the block",
                ),
                ("kill @e[type=ender_dragon]", "Killed Ender Dragon"),
            ],
        )
        .await;
        until(
            &mut server,
            &there(heart, "end_portal", "open again"),
            "open again",
        )
        .await;
        // There is only one egg.
        all(
            &mut server,
            &[(&there([0, y + 4, 0], "air", "no egg"), "no egg")],
        )
        .await;
    })
    .await;
    let left = record(directory.path())["gateways"].clone();
    let left: Vec<u64> = serde_json::from_value(left).unwrap();
    assert_eq!(left.len(), 18);

    // A pearl opens the way to the islands far away. The hole is too low for
    // a player.
    let open = (0..20_u64).find(|index| !left.contains(index)).unwrap();
    let angle = 2.0 * (std::f64::consts::PI / 20.0 * open as f64 - std::f64::consts::PI);
    let [x, z] = [96.0 * angle.cos(), 96.0 * angle.sin()].map(|axis| axis.floor() + 0.5);
    travel(&mut server, &mut client, [x, 73.9, z - 3.0]).await;
    answering(&mut client, async {
        let give = "item replace entity Hunter weapon.mainhand with ender_pearl";
        all(&mut server, &[(give, "Replaced")]).await;
        server.live_through(20).await;
    })
    .await;
    // Straight to the south.
    client.send(67, &[0, 40, 0, 0, 0, 0, 0, 0, 0, 0]).await;
    timeout(Duration::from_secs(30), async {
        while client.position[0].hypot(client.position[2]).max(0.0) < 700.0 {
            hear(&mut client).await;
        }
    })
    .await
    .expect("the pearl did not find the way");

    // The gateway over there leads back.
    let path = directory.path().join("worlds/world_the_end/gateways.json");
    let pairs: Vec<([i32; 3], [i32; 3])> =
        serde_json::from_slice(&std::fs::read(path).unwrap()).unwrap();
    let near = |at: &[i32; 3]| f64::from(at[0]).hypot(f64::from(at[2])) < 200.0;
    let there = pairs.iter().map(|(from, _)| from).find(|at| !near(at));
    let there = there.unwrap().map(f64::from);
    let inside = [there[0] + 0.5, there[1], there[2] + 0.5];
    travel(&mut server, &mut client, inside).await;
    timeout(Duration::from_secs(30), async {
        while client.position[0].hypot(client.position[2]) > 200.0 {
            stand(&mut client).await;
            hear(&mut client).await;
        }
    })
    .await
    .expect("there is no way back");
    drop(client);
    server.stop().await;
}
