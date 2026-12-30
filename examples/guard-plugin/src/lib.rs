//! Spawn protection, a chat filter, homes and a few helper commands.
//! Shows how a plugin reacts to players and changes the world.
//! The native reads exist only in WASM, so other targets build an empty crate.
#![cfg(target_arch = "wasm32")]

use zerqon_plugin_api::{
    Action, Event, Subscription,
    guest::NativeReads,
    native::{NativePlayer, NativeSource},
};

const PROTECTED_RADIUS: i32 = 5;
const FORBIDDEN: &str = "badword";

type Failure = Box<dyn std::error::Error>;

fn handle(event: Event) -> Vec<Action> {
    match event {
        Event::Enable { .. } => vec![
            Action::subscribe([
                Subscription::PlayerChat,
                Subscription::BlockBreak,
                Subscription::BlockInteract,
                Subscription::PlayerDeath,
            ]),
            Action::command("sethome", "Remember this place"),
            Action::command("home", "Return to the remembered place"),
            Action::command("guard", "/guard kit|floor|below|day|countdown"),
        ],
        Event::PlayerChat { uuid, message, .. } if message.contains(FORBIDDEN) => vec![
            Action::Cancel,
            Action::send_message(uuid, "Please be polite"),
        ],
        Event::BlockBreak {
            uuid,
            dimension,
            x,
            z,
            ..
        }
        | Event::BlockInteract {
            uuid,
            dimension,
            x,
            z,
            ..
        } if protected(&dimension, x, z) && !operator() => vec![
            Action::Cancel,
            Action::send_message(uuid, "The spawn is protected"),
        ],
        Event::PlayerDeath { uuid, .. } => match caller() {
            Ok(player) => {
                let at = player.position;
                vec![Action::send_message(
                    uuid,
                    format!("You died at {:.0} {:.0} {:.0}", at.x, at.y, at.z),
                )]
            }
            Err(_) => Vec::new(),
        },
        Event::Timer { id } if id == "countdown" => vec![Action::broadcast("Go!")],
        Event::Command { command, args, .. } => run(&command, &args)
            .unwrap_or_else(|error| vec![Action::reply(format!("Failed: {error}"))]),
        _ => Vec::new(),
    }
}

fn run(command: &str, args: &[String]) -> Result<Vec<Action>, Failure> {
    let player = caller()?;
    let id = player.uuid.to_string();
    let at = player.position;
    let mut reads = NativeReads::current()?;
    let dimension = reads
        .worlds()?
        .iter()
        .find(|world| world.uuid == player.world_uuid)
        .map(|world| world.dimension.clone())
        .ok_or("unknown world")?;
    // The block under the player's feet.
    let [x, y, z] = [at.x, at.y - 1.0, at.z].map(|value| value.floor() as i32);
    Ok(match (command, args.first().map(String::as_str)) {
        ("sethome", _) => vec![
            Action::store(
                format!("home/{id}"),
                format!("{dimension} {} {} {}", at.x, at.y, at.z),
            ),
            Action::reply("Home saved"),
        ],
        ("home", _) => {
            let Some(home) = reads.storage(&format!("home/{id}"))? else {
                return Ok(vec![Action::reply("Use /sethome first")]);
            };
            let mut parts = home.split(' ');
            let mut next = || parts.next().ok_or("the saved home is damaged");
            vec![
                Action::Teleport {
                    player: id,
                    dimension: Some(next()?.into()),
                    x: next()?.parse()?,
                    y: next()?.parse()?,
                    z: next()?.parse()?,
                },
                Action::reply("Welcome home"),
            ]
        }
        ("guard", Some("kit")) => vec![
            Action::GiveItem {
                player: id,
                item: "minecraft:bread".into(),
                count: 3,
            },
            Action::reply("Enjoy"),
        ],
        ("guard", Some("floor")) => (-1..=1)
            .flat_map(|dx| (-1..=1).map(move |dz| (dx, dz)))
            .map(|(dx, dz)| Action::SetBlock {
                dimension: dimension.clone(),
                x: x + dx,
                y,
                z: z + dz,
                block: "minecraft:oak_log[axis=x]".into(),
            })
            .chain([Action::reply("Floor placed")])
            .collect(),
        ("guard", Some("below")) => vec![Action::reply(format!(
            "Below you: {}",
            reads.block(&dimension, x, y, z)?
        ))],
        ("guard", Some("day")) => vec![Action::RunCommand {
            command: "time set 1000".into(),
        }],
        ("guard", Some("countdown")) => vec![
            Action::Schedule {
                id: "countdown".into(),
                delay: 20,
                repeat: None,
            },
            Action::broadcast("Ready..."),
        ],
        _ => vec![Action::reply("Usage: /guard kit|floor|below|day|countdown")],
    })
}

fn protected(dimension: &str, x: i32, z: i32) -> bool {
    dimension == "minecraft:overworld" && x.abs() <= PROTECTED_RADIUS && z.abs() <= PROTECTED_RADIUS
}

fn operator() -> bool {
    caller().is_ok_and(|player| player.operator)
}

/// The player this event is about.
fn caller() -> Result<NativePlayer, Failure> {
    let mut reads = NativeReads::current()?;
    let NativeSource::Player { uuid, session_id } = *reads.source()? else {
        return Err("this command requires a player".into());
    };
    Ok(reads
        .player(uuid, Some(session_id))?
        .ok_or("the player has left")?)
}

zerqon_plugin_api::export_plugin!(handle);
