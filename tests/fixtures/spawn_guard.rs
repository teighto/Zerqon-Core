//! The area around the spawn where only operators build.
use super::*;

/// The state of a block after the server answered this sequence, and whether it named the reason.
async fn answer(client: &mut Client, sequence: i32, block: [i32; 3]) -> (Option<i32>, bool) {
    let at = block_position_bytes(block);
    let mut state = None;
    let mut told = false;
    timeout(Duration::from_secs(8), async {
        loop {
            let (id, body) = client.read().await;
            client.inspect(id, &body).await;
            if id == 8 && body.starts_with(&at) {
                state = Some(get_varint(&mut &body[8..]).unwrap());
            }
            let reason = b"build.spawn_protection";
            told |= id == 124 && body.windows(reason.len()).any(|part| part == reason);
            if id == 4 && get_varint(&mut body.as_slice()).unwrap() == sequence {
                return;
            }
        }
    })
    .await
    .expect("no answer to a block action");
    (state, told)
}

/// Waits until the client saw everything that the console did before.
async fn settled(client: &mut Client) {
    client.command("tps").await;
    timeout(Duration::from_secs(8), client.chat_containing("TPS"))
        .await
        .expect("no answer to a command");
}

#[tokio::test(flavor = "multi_thread")]
#[ignore = "requires official26.3 generated data"]
async fn only_operators_build_at_the_spawn() {
    timeout(Duration::from_secs(60), scenario())
        .await
        .expect("spawn protection timed out");
}

async fn scenario() {
    let directory = tempfile::tempdir().unwrap();
    let mut server = Server::start_in_mode(directory.path(), "creative");
    server.stop().await;
    // Other tests build at the spawn, so they turn the usual protection off.
    let path = directory.path().join("server.properties");
    let text = std::fs::read_to_string(&path).unwrap();
    assert!(text.contains("spawn-protection=0"));
    std::fs::write(&path, text.replace("spawn-protection=0", "")).unwrap();
    let mut server = Server::start_in_mode(directory.path(), "creative");
    let mut guest = Client::join(&server.address, "Guest").await;
    server.command("give Guest stone 9");
    settled(&mut guest).await;

    // Without operators nothing is protected.
    guest.send(66, &place_body([2, 63, 2], 1)).await;
    let (state, told) = answer(&mut guest, 1, [2, 64, 2]).await;
    assert!(state.is_some_and(|state| state > 0) && !told, "{state:?}");

    let mut owner = Client::join(&server.address, "Owner").await;
    server
        .confirmed("op Owner", "Made Owner a server operator")
        .await;
    guest.send(41, &destroy_body(0, [2, 64, 2], 2)).await;
    let (kept, told) = answer(&mut guest, 2, [2, 64, 2]).await;
    assert_eq!((kept, told), (state, true));
    guest.send(66, &place_body([3, 63, 2], 3)).await;
    assert!(answer(&mut guest, 3, [3, 64, 2]).await.1);
    server
        .confirmed("execute if block 3 64 2 air run say free", "free")
        .await;

    // Buckets find their target themselves.
    server.command("clear Guest");
    server.command("give Guest water_bucket");
    settled(&mut guest).await;
    let mut pour = vec![0];
    put_varint(4, &mut pour);
    for angle in [0.0_f32, 60.0] {
        pour.extend_from_slice(&angle.to_be_bytes());
    }
    guest.send(67, &pour).await;
    answer(&mut guest, 4, [0, 64, 1]).await;
    server
        .confirmed("execute unless block 0 64 1 water run say dry", "dry")
        .await;

    // The operator builds.
    owner.send(41, &destroy_body(0, [2, 64, 2], 5)).await;
    assert_eq!(answer(&mut owner, 5, [2, 64, 2]).await, (Some(0), false));
    // The same bucket works once the spawn is elsewhere.
    server
        .confirmed("setworldspawn 100 64 100", "spawn point")
        .await;
    guest.send(67, &pour).await;
    answer(&mut guest, 4, [0, 64, 1]).await;
    server
        .confirmed("execute if block 0 64 1 water run say wet", "wet")
        .await;

    drop((guest, owner));
    server.stop().await;
}
