//! Windows made of text, profiles and answers that can be clicked.
use super::{commands::all, *};

async fn packet(client: &mut Client, wanted: i32) -> Vec<u8> {
    timeout(Duration::from_secs(5), async {
        loop {
            let (id, body) = client.read().await;
            client.inspect(id, &body).await;
            if id == wanted {
                return body;
            }
        }
    })
    .await
    .unwrap()
}

#[tokio::test(flavor = "multi_thread")]
#[ignore = "requires the native data pack"]
async fn dialogs_open_and_answers_can_be_clicked() {
    let directory = tempfile::tempdir().unwrap();
    let mut server = Server::start_in_mode(directory.path(), "survival");
    let mut one = Client::join(&server.address, "One").await;
    server.command("dialog show One quick_actions");
    assert_eq!(packet(&mut one, 143).await, [2]);
    server.command("dialog show One {type:notice,title:Welcome}");
    let shown = packet(&mut one, 143).await;
    assert_eq!(shown[..2], [0, 10]);
    assert!(shown.windows(7).any(|part| part == b"Welcome"));
    server.command("dialog clear One");
    assert_eq!(packet(&mut one, 142).await, Vec::<u8>::new());
    all(
        &mut server,
        &[
            ("dialog show One {type:notice}", "No key title"),
            (
                "dialog show One nothing",
                "Can't find element 'minecraft:nothing'",
            ),
            (
                "fetchprofile entity One",
                "Resolved profile for entity One: {id: [I;",
            ),
            (
                "fetchprofile name Somebody",
                "Failed to resolve profile for name Somebody",
            ),
            ("op One", "Made One a server operator"),
        ],
    )
    .await;
    one.command("seed").await;
    // The news about the operator comes first.
    let mut answer = String::new();
    while !answer.contains("Seed: ") {
        answer = String::from_utf8_lossy(&packet(&mut one, 124).await).into_owned();
    }
    assert!(answer.contains("copy_to_clipboard"), "{answer}");
    drop(one);
    server.stop().await;
}
