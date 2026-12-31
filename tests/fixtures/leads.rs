//! Leads on a real server: mobs that follow, knots on fences and what cuts
//! them.
use super::commands::{all, answering, until, wait_for};
use super::props::{finish, hit, places, select, vanishes};
use super::vehicles::{SET, appears, click, entity_types, found, put_player, start};
use super::*;

const POST: [i32; 3] = [12, 100, 12];

fn sound(name: &str) -> i32 {
    let path = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
        .join(".cache/vanilla/26.3/generated/reports/registries.json");
    let registries: serde_json::Value =
        serde_json::from_slice(&std::fs::read(path).unwrap()).unwrap();
    let entry = &registries["minecraft:sound_event"]["entries"][format!("minecraft:{name}")];
    entry["protocol_id"].as_i64().unwrap() as i32
}

/// Reads until the client is told who leads the mob. Nobody has the number 0.
async fn led(client: &mut Client, mob: i32, holder: i32) {
    let link = [mob.to_be_bytes(), holder.to_be_bytes()].concat();
    wait_for(client, 102, &link).await;
}

async fn count(client: &mut Client, slot: usize) -> i32 {
    client.ordered_snapshot().await;
    client.snapshot.slots[slot]
        .as_ref()
        .map_or(0, |stack| stack.count)
}

/// Brings the lead that fell down to the player, who then has all three.
async fn fallen(server: &mut Server, client: &mut Client) {
    for _ in 0..40 {
        server.command("tp @e[type=item] Driver");
        answering(client, server.live_through(5)).await;
        if count(client, 36).await == 3 {
            return;
        }
    }
    panic!("no lead fell down");
}

#[tokio::test]
#[ignore = "requires prepared official Minecraft 26.3 data"]
async fn leads_pull_mobs_and_hold_them_on_fences() {
    let directory = tempfile::tempdir().unwrap();
    let types = entity_types();
    let (cow_kind, knot_kind) = (types("cow"), types("leash_knot"));
    let (mut server, mut client) = start(directory.path(), "survival").await;
    all(
        &mut server,
        &[
            ("setblock 12 100 12 oak_fence", SET),
            ("give Driver lead 3", "Gave 3"),
            ("give Driver shears", "Gave 1"),
        ],
    )
    .await;
    put_player(&mut server, &mut client, [4.5, 100.0, 4.5]).await;
    all(
        &mut server,
        &[("summon cow 6.5 100 4.5", "Summoned new Cow")],
    )
    .await;
    let cow = appears(&mut client, cow_kind).await;
    let me = client.entity;

    click(&mut client, cow, false).await;
    led(&mut client, cow, me).await;
    assert_eq!(count(&mut client, 36).await, 2);
    answering(&mut client, async {
        until(
            &mut server,
            "execute as @e[type=cow] on leasher if entity @s[name=Driver]",
            "Test passed",
        )
        .await;
    })
    .await;

    // It walks after the player.
    put_player(&mut server, &mut client, [12.5, 100.0, 9.5]).await;
    answering(&mut client, async {
        until(
            &mut server,
            &found("cow", ",x=12.5,y=100,z=9.5,distance=..4"),
            "count: 1",
        )
        .await;
    })
    .await;

    // A click on the fence ties it there, one on the knot takes it back.
    let knot = places(&mut client, POST, knot_kind).await;
    led(&mut client, cow, knot).await;
    assert_eq!(count(&mut client, 36).await, 2);
    click(&mut client, knot, false).await;
    led(&mut client, cow, me).await;
    vanishes(&mut client, knot).await;
    places(&mut client, POST, knot_kind).await;

    // All of it is there again after a restart.
    finish(server, client).await;
    let mut server = Server::start_in_mode(directory.path(), "survival");
    let mut client = Client::join(&server.address, "Driver").await;
    put_player(&mut server, &mut client, [300.5, 120.0, 0.5]).await;
    client.ordered_snapshot().await;
    // The server has to notice that the player is far away.
    answering(&mut client, server.live_through(20)).await;
    server.command("tp Driver 12.5 100.0 9.5");
    let knot = appears(&mut client, knot_kind).await;
    let me = client.entity;
    click(&mut client, knot, false).await;
    let cow = timeout(Duration::from_secs(8), async {
        loop {
            let (id, body) = client.read().await;
            client.inspect(id, &body).await;
            if id == 102 && body[4..] == me.to_be_bytes() {
                return i32::from_be_bytes(body[..4].try_into().unwrap());
            }
        }
    })
    .await
    .expect("the cow is still tied");
    let knot = places(&mut client, POST, knot_kind).await;
    led(&mut client, cow, knot).await;

    // A blow takes the knot off. The lead falls down.
    hit(&mut client, knot).await;
    led(&mut client, cow, 0).await;
    vanishes(&mut client, knot).await;
    fallen(&mut server, &mut client).await;

    // So do shears, which wear out a little.
    click(&mut client, cow, false).await;
    led(&mut client, cow, me).await;
    select(&mut client, 1).await;
    click(&mut client, cow, false).await;
    let mut snip = Vec::new();
    put_varint(sound("item.shears.snip") + 1, &mut snip);
    wait_for(&mut client, 118, &snip).await;
    fallen(&mut server, &mut client).await;

    // Too far away, it breaks.
    select(&mut client, 0).await;
    click(&mut client, cow, false).await;
    led(&mut client, cow, me).await;
    server.command("tp @e[type=cow] 12.5 100 24.5");
    led(&mut client, cow, 0).await;
    fallen(&mut server, &mut client).await;
    finish(server, client).await;
}
