use super::*;

// Independently decode protocol 777 entity ownership and event ordering.
const BOBBER: i32 = 160;
const ROD: i32 = 1186;
const RETRIEVE: i32 = 643;
const SPLASH: i32 = 644;
const THROW: i32 = 645;

async fn until(client: &mut Client, mut ready: impl FnMut(i32, &[u8]) -> bool) {
    loop {
        let (id, body) = client.read().await;
        client.inspect(id, &body).await;
        if id == 124 {
            let text = String::from_utf8_lossy(&body);
            assert!(!text.contains("rejected:"), "{text}");
        }
        if ready(id, &body) {
            return;
        }
    }
}

fn hook(mut bytes: &[u8], owner: i32) -> Option<i32> {
    let id = get_varint(&mut bytes).unwrap();
    take(&mut bytes, 16).unwrap();
    if get_varint(&mut bytes).unwrap() != BOBBER {
        return None;
    }
    assert!(id > 0 && id != owner);
    for _ in 0..3 {
        assert!(f64::from_be_bytes(take(&mut bytes, 8).unwrap().try_into().unwrap()).is_finite());
    }
    let velocity = zerqon_protocol::get_lp_vec3(&mut bytes).unwrap();
    assert!(velocity.iter().all(|v| v.is_finite()));
    take(&mut bytes, 3).unwrap();
    assert_eq!(
        get_varint(&mut bytes).unwrap(),
        owner,
        "line attached to wrong player"
    );
    assert!(bytes.is_empty());
    Some(id)
}

fn sound(mut bytes: &[u8], sound: i32, entity: i32) -> bool {
    get_varint(&mut bytes).unwrap() == sound + 1
        && get_varint(&mut bytes).unwrap() == 7
        && get_varint(&mut bytes).unwrap() == entity
}

fn removes(mut bytes: &[u8], id: i32) -> bool {
    (0..get_varint(&mut bytes).unwrap()).any(|_| get_varint(&mut bytes).unwrap() == id)
}

async fn rod(client: &mut Client, sequence: i32, hand: u8, previous: Option<i32>) -> i32 {
    let mut body = vec![hand];
    put_varint(sequence, &mut body);
    body.extend_from_slice(&0_f32.to_be_bytes());
    body.extend_from_slice(&45_f32.to_be_bytes());
    client.send(67, &body).await;
    let owner = client.entity;
    let mut spawned = None;
    let mut removed = false;
    let mut heard = false;
    until(client, |id, mut bytes| {
        match id {
            1 => {
                if let Some(hook) = hook(bytes, owner) {
                    assert!(spawned.replace(hook).is_none());
                }
            }
            4 => {
                assert_eq!(get_varint(&mut bytes).unwrap(), sequence);
                return true;
            }
            78 => removed |= previous.is_some_and(|id| removes(bytes, id)),
            118 => {
                heard |= sound(
                    bytes,
                    if previous.is_some() { RETRIEVE } else { THROW },
                    owner,
                )
            }
            _ => {}
        }
        false
    })
    .await;
    assert!(heard, "missing fishing sound at {sequence}");
    assert_eq!(removed, previous.is_some());
    assert_eq!(spawned.is_some(), previous.is_none());
    spawned.or(previous).unwrap()
}

#[tokio::test]
#[ignore = "requires prepared official Minecraft 26.3 data"]
async fn fishing_bite_catch_and_observer_cleanup_on_native_tcp() {
    timeout(Duration::from_secs(75), async {
        let directory = tempfile::tempdir().unwrap();
        let mut server = Server::start_in_mode(directory.path(), "survival");
        let mut player = Client::join(&server.address, "Angler").await;
        server.command("give Angler fishing_rod");
        assert_eq!(player.sync().await.slots[36], item_stack(ROD, 1));
        server
            .confirmed("setblock 0 63 2 water", "Changed the block at")
            .await;
        let id = rod(&mut player, 811, 0, None).await;
        let mut moved = false;
        let mut biting = false;
        until(&mut player, |packet, mut data| {
            match packet {
                35 => moved |= get_varint(&mut data).unwrap() == id,
                101 if get_varint(&mut data).unwrap() == id => biting |= data == [9, 8, 1, 255],
                78 => assert!(!removes(data, id), "lost hook before bite"),
                118 if sound(data, SPLASH, id) => return true,
                _ => {}
            }
            false
        })
        .await;
        assert!(moved && biting);
        rod(&mut player, 812, 0, Some(id)).await;
        let inventory = player.ordered_snapshot().await;
        assert_eq!(inventory.slots[36].as_ref().unwrap().damage, 1);
        let catch = inventory.slots[37].clone().unwrap();
        // Fish, junk or, from open water only, treasure.
        assert!(catch.count >= 1);

        // A second use cannot collect the same bite. Hand swap and hook
        // removal can reach the client in either order.
        let next = rod(&mut player, 813, 0, None).await;
        assert_ne!(id, next);
        let mut swap = vec![7];
        swap.extend_from_slice(&0_i64.to_be_bytes());
        swap.extend_from_slice(&[0, 17]);
        player.send(41, &swap).await;
        let (mut updated, mut removed) = (false, false);
        until(&mut player, |packet, data| {
            removed |= packet == 78 && removes(data, next);
            updated |= packet == 18;
            updated && removed
        })
        .await;
        assert_eq!(player.snapshot.slots[45].as_ref().unwrap().damage, 1);
        assert_eq!(player.snapshot.slots[37], Some(catch.clone()));

        // Enter the area with a cast already in progress. The owner's spawn
        // must precede the hook's, otherwise vanilla discards it immediately.
        let mut observer = Client::join(&server.address, "Bank").await;
        assert_eq!(observer.tab_mode(player.uuid, "Angler").await, 0);
        server.confirmed("tp Bank 25 64 0", "Teleported Bank").await;
        let (mut arrived, mut left) = (false, false);
        until(&mut observer, |packet, data| {
            arrived |= packet == 73;
            left |= packet == 78 && removes(data, player.entity);
            arrived && left
        })
        .await;
        observer.ordered_snapshot().await;
        let cast = rod(&mut player, 814, 1, None).await;
        server.confirmed("tp Bank 0 64 0", "Teleported Bank").await;
        let mut owner_seen = false;
        until(&mut observer, |packet, mut data| {
            if packet == 1 {
                if hook(data, player.entity) == Some(cast) {
                    assert!(owner_seen);
                    return true;
                }
                owner_seen |= get_varint(&mut data).unwrap() == player.entity;
            }
            false
        })
        .await;
        rod(&mut player, 815, 1, Some(cast)).await;
        until(&mut observer, |packet, data| {
            packet == 78 && removes(data, cast)
        })
        .await;
        assert_eq!(player.snapshot.slots[45].as_ref().unwrap().damage, 1);
        for _ in 0..2 {
            until(&mut observer, |packet, _| packet == 115).await;
        }
        let live = rod(&mut player, 816, 1, None).await;
        let mut seen_hook = false;
        let mut seen_hand = false;
        until(&mut observer, |packet, mut data| {
            seen_hook |= packet == 1 && hook(data, player.entity) == Some(live);
            if packet == 123 && get_varint(&mut data).unwrap() == player.entity {
                assert_eq!(data, [1, 1, 6], "offhand swing");
                seen_hand = true;
            }
            seen_hook && seen_hand
        })
        .await;
        drop(player);
        until(&mut observer, |packet, data| {
            packet == 78 && removes(data, live)
        })
        .await;
        drop(observer);
        server.stop().await;
        drop(server);
        let mut server = Server::start_in_mode(directory.path(), "survival");
        let player = Client::join(&server.address, "Angler").await;
        assert_eq!(player.snapshot.slots[45].as_ref().unwrap().damage, 1);
        assert_eq!(player.snapshot.slots[37], Some(catch));
        assert_eq!(player.snapshot.slots.iter().flatten().count(), 2);
        drop(player);
        server.stop().await;
    })
    .await
    .expect("fishing session timed out");
}

#[tokio::test]
#[ignore = "requires prepared official Minecraft 26.3 data"]
async fn fishing_ground_contact_and_death_cancel_on_native_tcp() {
    timeout(Duration::from_secs(30), async {
        let directory = tempfile::tempdir().unwrap();
        let mut server = Server::start_in_mode(directory.path(), "survival");
        let mut player = Client::join(&server.address, "Dry").await;
        server.command("give Dry fishing_rod");
        player.sync().await;
        for (sequence, mode) in [(820, "survival"), (822, "creative")] {
            if mode == "creative" {
                server.command("gamemode creative Dry");
                player.next_abilities().await;
            }
            let id = rod(&mut player, sequence, 0, None).await;
            until(&mut player, |packet, mut data| {
                packet == 35 && get_varint(&mut data).unwrap() == id && data.last() == Some(&1)
            })
            .await;
            rod(&mut player, sequence + 1, 0, Some(id)).await;
            let inventory = player.ordered_snapshot().await;
            assert_eq!(inventory.slots[36].as_ref().unwrap().damage, 2, "{mode}");
            assert_eq!(inventory.slots.iter().flatten().count(), 1);
        }
        let id = rod(&mut player, 824, 0, None).await;
        server.confirmed("kill Dry", "Killed Dry").await;
        until(&mut player, |packet, data| {
            packet == 78 && removes(data, id)
        })
        .await;
        assert_eq!(player.health, Some(0.));
        drop(player);
        server.stop().await;
    })
    .await
    .expect("grounded hook or death cleanup timed out");
}
