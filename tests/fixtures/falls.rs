//! Falls on different ground, counted by the server.
use super::{
    commands::{all, until},
    *,
};

/// Goes straight down in short steps, as a falling player does.
async fn fall(player: &mut Client, [x, z]: [f64; 2], from: f64, to: f64) {
    let mut y = from;
    while y > to {
        y = (y - 0.75).max(to);
        let mut body = Vec::new();
        for value in [x, y, z] {
            body.extend_from_slice(&value.to_be_bytes());
        }
        body.push(u8::from(y == to));
        player.send(30, &body).await;
    }
    player.ordered_snapshot().await;
}

#[tokio::test(flavor = "multi_thread")]
#[ignore = "requires the native data pack"]
async fn falls_hurt_as_much_as_in_the_original() {
    let directory = tempfile::tempdir().unwrap();
    let mut server = Server::start_in_mode(directory.path(), "survival");
    let mut one = Client::join(&server.address, "One").await;
    all(
        &mut server,
        &[
            (
                "gamerule natural_health_regeneration false",
                "is now set to",
            ),
            ("fill 0 100 0 12 100 0 stone", "Successfully filled"),
            ("setblock 1 100 0 hay_block", "Changed the block at"),
            ("setblock 2 100 0 slime_block", "Changed the block at"),
            ("setblock 3 100 0 red_bed", "Changed the block at"),
            (
                "setblock 4 101 0 pointed_dripstone[vertical_direction=up,thickness=tip]",
                "Changed the block at",
            ),
            ("fill 5 100 1 5 112 1 stone", "Successfully filled"),
            (
                "fill 5 101 0 5 111 0 ladder[facing=north]",
                "Successfully filled",
            ),
            ("setblock 6 104 0 cobweb", "Changed the block at"),
            ("setblock 7 100 0 farmland", "Changed the block at"),
            ("setblock 7 101 0 wheat[age=3]", "Changed the block at"),
            ("setblock 8 101 0 oak_fence", "Changed the block at"),
        ],
    )
    .await;
    // The column, where the fall ends and the health that is left of 20.
    for (x, end, left) in [
        (0, 101.0, "13.0f"),
        (1, 101.0, "19.0f"),
        (2, 101.0, "20.0f"),
        (3, 100.5625, "18.0f"),
        (4, 101.6875, "3.0f"),
        (5, 101.0, "20.0f"),
        (6, 101.0, "20.0f"),
        (7, 100.9375, "13.0f"),
        (8, 102.5, "15.0f"),
    ] {
        all(
            &mut server,
            &[
                (
                    "effect give One instant_health 1 5",
                    "Applied|Unable to apply",
                ),
                ("data get entity One Health", "20.0f"),
                (&format!("tp One {x}.5 111 0.5"), "Teleported One"),
            ],
        )
        .await;
        one.ordered_snapshot().await;
        // Nobody is hurt twice within half a second.
        tokio::time::sleep(Duration::from_millis(600)).await;
        fall(&mut one, [f64::from(x) + 0.5, 0.5], 111.0, end).await;
        until(&mut server, "data get entity One Health", left).await;
    }
    until(&mut server, "execute if block 7 100 0 dirt", "Test passed").await;
    until(&mut server, "execute if block 7 101 0 air", "Test passed").await;
    // A cow is heavy enough, a chicken is not.
    all(
        &mut server,
        &[
            ("setblock 9 100 0 farmland", "Changed the block at"),
            ("setblock 11 100 0 farmland", "Changed the block at"),
            ("summon chicken 11.5 104 0.5", "Summoned"),
            ("summon cow 9.5 104 0.5", "Summoned"),
        ],
    )
    .await;
    until(&mut server, "execute if block 9 100 0 dirt", "Test passed").await;
    until(
        &mut server,
        "execute if block 11 100 0 farmland",
        "Test passed",
    )
    .await;
    drop(one);
    server.stop().await;
}
