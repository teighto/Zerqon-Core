use serde::{Deserialize, Serialize};

#[cfg(feature = "native-types")]
pub mod native;

pub const ABI_VERSION: u32 = 1;
pub const MAX_EVENT_BYTES: usize = 65_536;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SenderKind {
    Console,
    Player,
}

/// Events a plugin receives only after it returns [`Action::Subscribe`] from `Enable`.
/// Plugins built before these events existed never see them.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Subscription {
    PlayerChat,
    BlockBreak,
    BlockInteract,
    PlayerDeath,
}

/// What the host allows a callback to do while it handles an event.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum EventPhase {
    Enable,
    Disable,
    Command,
    /// The server waits for the answer and honours [`Action::Cancel`].
    Decision,
    Other,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(tag = "event", rename_all = "snake_case", deny_unknown_fields)]
pub enum Event {
    Enable {
        server_version: String,
    },
    Disable,
    Command {
        sender: String,
        sender_kind: SenderKind,
        #[serde(default)]
        operator: bool,
        command: String,
        args: Vec<String>,
    },
    Tick {
        tick: u64,
    },
    PlayerJoin {
        uuid: String,
        name: String,
    },
    PlayerQuit {
        uuid: String,
        name: String,
    },
    /// A task created with [`Action::Schedule`] is due.
    Timer {
        id: String,
    },
    /// A valid chat line, before anybody sees it. Can be cancelled.
    PlayerChat {
        uuid: String,
        name: String,
        message: String,
    },
    /// A player finished breaking a block. Can be cancelled.
    BlockBreak {
        uuid: String,
        name: String,
        dimension: String,
        x: i32,
        y: i32,
        z: i32,
    },
    /// A player right-clicked a block: to place, open, ignite or use it. Can be cancelled.
    /// It is sent once per hand. Buckets and spawn eggs are aimed by the server, so
    /// they report the block that would change, and nothing if no block would.
    BlockInteract {
        uuid: String,
        name: String,
        dimension: String,
        x: i32,
        y: i32,
        z: i32,
        item: Option<String>,
    },
    PlayerDeath {
        uuid: String,
        name: String,
    },
}

impl<'de> Deserialize<'de> for Event {
    fn deserialize<D: serde::Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        #[derive(Deserialize)]
        #[serde(tag = "event", rename_all = "snake_case", deny_unknown_fields)]
        enum WireEvent {
            Enable {
                server_version: String,
            },
            Disable {},
            Command {
                sender: String,
                sender_kind: SenderKind,
                #[serde(default)]
                operator: bool,
                command: String,
                args: Vec<String>,
            },
            Tick {
                tick: u64,
            },
            PlayerJoin {
                uuid: String,
                name: String,
            },
            PlayerQuit {
                uuid: String,
                name: String,
            },
            Timer {
                id: String,
            },
            PlayerChat {
                uuid: String,
                name: String,
                message: String,
            },
            BlockBreak {
                uuid: String,
                name: String,
                dimension: String,
                x: i32,
                y: i32,
                z: i32,
            },
            BlockInteract {
                uuid: String,
                name: String,
                dimension: String,
                x: i32,
                y: i32,
                z: i32,
                item: Option<String>,
            },
            PlayerDeath {
                uuid: String,
                name: String,
            },
        }
        Ok(match WireEvent::deserialize(deserializer)? {
            WireEvent::Enable { server_version } => Self::Enable { server_version },
            WireEvent::Disable {} => Self::Disable,
            WireEvent::Command {
                sender,
                sender_kind,
                operator,
                command,
                args,
            } => Self::Command {
                sender,
                sender_kind,
                operator,
                command,
                args,
            },
            WireEvent::Tick { tick } => Self::Tick { tick },
            WireEvent::PlayerJoin { uuid, name } => Self::PlayerJoin { uuid, name },
            WireEvent::PlayerQuit { uuid, name } => Self::PlayerQuit { uuid, name },
            WireEvent::Timer { id } => Self::Timer { id },
            WireEvent::PlayerChat {
                uuid,
                name,
                message,
            } => Self::PlayerChat {
                uuid,
                name,
                message,
            },
            WireEvent::BlockBreak {
                uuid,
                name,
                dimension,
                x,
                y,
                z,
            } => Self::BlockBreak {
                uuid,
                name,
                dimension,
                x,
                y,
                z,
            },
            WireEvent::BlockInteract {
                uuid,
                name,
                dimension,
                x,
                y,
                z,
                item,
            } => Self::BlockInteract {
                uuid,
                name,
                dimension,
                x,
                y,
                z,
                item,
            },
            WireEvent::PlayerDeath { uuid, name } => Self::PlayerDeath { uuid, name },
        })
    }
}

impl Event {
    pub fn phase(&self) -> EventPhase {
        match self {
            Self::Enable { .. } => EventPhase::Enable,
            Self::Disable => EventPhase::Disable,
            Self::Command { .. } => EventPhase::Command,
            Self::PlayerChat { .. } | Self::BlockBreak { .. } | Self::BlockInteract { .. } => {
                EventPhase::Decision
            }
            Self::Tick { .. }
            | Self::PlayerJoin { .. }
            | Self::PlayerQuit { .. }
            | Self::Timer { .. }
            | Self::PlayerDeath { .. } => EventPhase::Other,
        }
    }

    /// The subscription that delivers this event, or `None` when every plugin gets it.
    pub fn subscription(&self) -> Option<Subscription> {
        match self {
            Self::PlayerChat { .. } => Some(Subscription::PlayerChat),
            Self::BlockBreak { .. } => Some(Subscription::BlockBreak),
            Self::BlockInteract { .. } => Some(Subscription::BlockInteract),
            Self::PlayerDeath { .. } => Some(Subscription::PlayerDeath),
            _ => None,
        }
    }

    /// The UUID and name of the player an event is about. Commands carry only a name.
    pub fn player(&self) -> Option<(&str, &str)> {
        match self {
            Self::PlayerJoin { uuid, name }
            | Self::PlayerQuit { uuid, name }
            | Self::PlayerChat { uuid, name, .. }
            | Self::BlockBreak { uuid, name, .. }
            | Self::BlockInteract { uuid, name, .. }
            | Self::PlayerDeath { uuid, name } => Some((uuid, name)),
            _ => None,
        }
    }
}

pub const MAX_TEXT_BYTES: usize = 4096;
pub const MAX_TIMERS: usize = 64;
/// About 11 days at 20 ticks per second.
pub const MAX_TIMER_TICKS: u64 = 20_000_000;
pub const MAX_STORAGE_KEY_BYTES: usize = 128;
pub const MAX_STORAGE_VALUE_BYTES: usize = 16_384;
pub const MAX_STORAGE_BYTES: usize = 1_048_576;

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "action", rename_all = "snake_case", deny_unknown_fields)]
pub enum Action {
    Log {
        level: LogLevel,
        message: String,
    },
    Reply {
        message: String,
    },
    RegisterCommand {
        name: String,
        description: String,
        permission: Option<String>,
    },
    /// Ask for optional events. Only valid in `Enable`.
    Subscribe {
        events: Vec<Subscription>,
    },
    /// Stop the chat line or block action this callback is about.
    Cancel,
    /// Send a line to one player, identified by UUID.
    SendMessage {
        player: String,
        message: String,
    },
    /// Send a line to everybody.
    Broadcast {
        message: String,
    },
    Kick {
        player: String,
        reason: String,
    },
    /// Move a player. Without `dimension` the player stays in the current one.
    Teleport {
        player: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        dimension: Option<String>,
        x: f64,
        y: f64,
        z: f64,
    },
    GiveItem {
        player: String,
        item: String,
        count: u32,
    },
    /// Place a block, for example `minecraft:oak_log[axis=x]`.
    SetBlock {
        dimension: String,
        x: i32,
        y: i32,
        z: i32,
        block: String,
    },
    /// Run a built-in server command with console rights. Plugin commands are refused.
    RunCommand {
        command: String,
    },
    /// Deliver [`Event::Timer`] after `delay` ticks, then every `repeat` ticks if it is set.
    /// The same `id` replaces the previous task. Tasks do not survive a restart.
    Schedule {
        id: String,
        delay: u64,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        repeat: Option<u64>,
    },
    CancelTask {
        id: String,
    },
    /// Save a value for this plugin. It survives restarts.
    StorageSet {
        key: String,
        value: String,
    },
    StorageDelete {
        key: String,
    },
}

impl Action {
    pub fn reply(message: impl Into<String>) -> Self {
        Self::Reply {
            message: message.into(),
        }
    }
    pub fn log(message: impl Into<String>) -> Self {
        Self::Log {
            level: LogLevel::Info,
            message: message.into(),
        }
    }
    /// A command that every player can use.
    pub fn command(name: impl Into<String>, description: impl Into<String>) -> Self {
        Self::RegisterCommand {
            name: name.into(),
            description: description.into(),
            permission: None,
        }
    }
    pub fn subscribe(events: impl Into<Vec<Subscription>>) -> Self {
        Self::Subscribe {
            events: events.into(),
        }
    }
    pub fn send_message(player: impl Into<String>, message: impl Into<String>) -> Self {
        Self::SendMessage {
            player: player.into(),
            message: message.into(),
        }
    }
    pub fn broadcast(message: impl Into<String>) -> Self {
        Self::Broadcast {
            message: message.into(),
        }
    }
    pub fn store(key: impl Into<String>, value: impl Into<String>) -> Self {
        Self::StorageSet {
            key: key.into(),
            value: value.into(),
        }
    }

    /// Whether the action makes sense for the event being handled.
    pub fn allowed_during(&self, phase: EventPhase) -> Result<(), &'static str> {
        let allowed = match self {
            Self::Log { .. } | Self::StorageSet { .. } | Self::StorageDelete { .. } => true,
            Self::RegisterCommand { .. } if phase != EventPhase::Enable => {
                return Err("invalid command registration");
            }
            Self::Reply { .. } if phase != EventPhase::Command => {
                return Err("replies require a command event");
            }
            Self::Cancel if phase != EventPhase::Decision => {
                return Err("only chat and block events can be cancelled");
            }
            Self::Subscribe { .. } if phase != EventPhase::Enable => {
                return Err("subscriptions require Enable");
            }
            Self::RegisterCommand { .. }
            | Self::Reply { .. }
            | Self::Cancel
            | Self::Subscribe { .. } => true,
            Self::Schedule { .. } | Self::CancelTask { .. } => phase != EventPhase::Disable,
            Self::SendMessage { .. }
            | Self::Broadcast { .. }
            | Self::Kick { .. }
            | Self::Teleport { .. }
            | Self::GiveItem { .. }
            | Self::SetBlock { .. }
            | Self::RunCommand { .. } => !matches!(phase, EventPhase::Enable | EventPhase::Disable),
        };
        if allowed {
            Ok(())
        } else {
            Err("this action is unavailable while the plugin starts or stops")
        }
    }

    /// Checks sizes and formats. The server still resolves names of players, items and blocks.
    pub fn check(&self) -> Result<(), &'static str> {
        let valid = match self {
            Self::Log { message, .. } => {
                if message.len() > MAX_TEXT_BYTES {
                    return Err("log message exceeds 4096 bytes");
                }
                true
            }
            Self::Reply { message } => {
                if message.len() > MAX_TEXT_BYTES {
                    return Err("reply exceeds 4096 bytes");
                }
                true
            }
            Self::RegisterCommand {
                name,
                description,
                permission,
            } => {
                if !identifier(name)
                    || name.bytes().any(|byte| byte.is_ascii_uppercase())
                    || description.len() > 256
                    || permission
                        .as_ref()
                        .is_some_and(|text| text.len() > 128 || text.is_empty())
                {
                    return Err("invalid command registration");
                }
                true
            }
            Self::Subscribe { events } => events.len() <= 16,
            Self::Cancel => true,
            Self::SendMessage { player, message } => {
                uuid_text(player) && message.len() <= MAX_TEXT_BYTES
            }
            Self::Broadcast { message } => message.len() <= MAX_TEXT_BYTES,
            Self::Kick { player, reason } => uuid_text(player) && reason.len() <= 1024,
            Self::Teleport {
                player,
                dimension,
                x,
                y,
                z,
            } => {
                uuid_text(player)
                    && dimension.as_deref().is_none_or(resource)
                    && [x, y, z].iter().all(|value| value.is_finite())
                    && x.abs() <= 30_000_000.0
                    && z.abs() <= 30_000_000.0
                    && y.abs() <= 2048.0
            }
            Self::GiveItem {
                player,
                item,
                count,
            } => uuid_text(player) && resource(item) && (1..=4096).contains(count),
            Self::SetBlock {
                dimension,
                x,
                z,
                block,
                ..
            } => {
                resource(dimension)
                    && x.unsigned_abs() <= 30_000_000
                    && z.unsigned_abs() <= 30_000_000
                    && !block.is_empty()
                    && block.len() <= 1024
            }
            Self::RunCommand { command } => {
                !command.trim().is_empty()
                    && command.len() <= MAX_TEXT_BYTES
                    && !command.chars().any(char::is_control)
            }
            Self::Schedule { id, delay, repeat } => {
                identifier(id)
                    && (1..=MAX_TIMER_TICKS).contains(delay)
                    && repeat.is_none_or(|ticks| (1..=MAX_TIMER_TICKS).contains(&ticks))
            }
            Self::CancelTask { id } => identifier(id),
            Self::StorageSet { key, value } => {
                storage_key(key) && value.len() <= MAX_STORAGE_VALUE_BYTES
            }
            Self::StorageDelete { key } => storage_key(key),
        };
        if valid {
            Ok(())
        } else {
            Err("plugin action has an invalid field")
        }
    }
}

pub fn storage_key(key: &str) -> bool {
    !key.is_empty() && key.len() <= MAX_STORAGE_KEY_BYTES && !key.chars().any(char::is_control)
}

fn identifier(name: &str) -> bool {
    (1..=64).contains(&name.len())
        && name
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || byte == b'-' || byte == b'_')
}

fn resource(name: &str) -> bool {
    (1..=256).contains(&name.len())
        && name.bytes().all(|byte| {
            byte.is_ascii_lowercase() || byte.is_ascii_digit() || b"/_.-:".contains(&byte)
        })
}

fn uuid_text(text: &str) -> bool {
    text.len() == 36
        && text.bytes().enumerate().all(|(index, byte)| match index {
            8 | 13 | 18 | 23 => byte == b'-',
            _ => byte.is_ascii_hexdigit(),
        })
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum LogLevel {
    Info,
    Warn,
    Error,
}

#[cfg(target_arch = "wasm32")]
#[allow(unsafe_code)]
pub mod guest;

#[macro_export]
macro_rules! export_plugin {
    ($handler:path) => {
        #[cfg(target_arch = "wasm32")]
        #[unsafe(no_mangle)]
        pub extern "C" fn zerqon_abi_version() -> u32 {
            $crate::ABI_VERSION
        }

        #[cfg(target_arch = "wasm32")]
        #[unsafe(no_mangle)]
        pub extern "C" fn zerqon_on_event() -> i32 {
            $crate::guest::dispatch($handler)
        }
    };
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn disable_rejects_unknown_fields_without_changing_abi_one_wire_shape() {
        assert_eq!(
            serde_json::to_string(&Event::Disable).unwrap(),
            r#"{"event":"disable"}"#
        );
        assert!(serde_json::from_str::<Event>(r#"{"event":"disable","operator":true}"#).is_err());
        assert!(serde_json::from_str::<Event>(r#"{"event":"disable","event":"enable"}"#).is_err());
        assert_eq!(
            serde_json::from_str::<Event>(r#"{"event":"disable"}"#).unwrap(),
            Event::Disable
        );
    }

    #[test]
    fn command_requires_explicit_sender_kind_and_keeps_player_console_distinct() {
        let json = r#"{"event":"command","sender":"CONSOLE","sender_kind":"player","command":"admin","args":[]}"#;
        let event: Event = serde_json::from_str(json).unwrap();
        assert_eq!(
            serde_json::to_value(event).unwrap()["sender_kind"],
            "player"
        );
        assert!(
            serde_json::from_str::<Event>(
                r#"{"event":"command","sender":"CONSOLE","command":"admin","args":[]}"#
            )
            .is_err()
        );
    }
    #[test]
    fn new_events_round_trip_and_name_their_subscription() {
        let block = |item: bool| {
            let (uuid, name) = (
                "00000000-0000-0000-0000-000000000001".to_owned(),
                "Alex".to_owned(),
            );
            let dimension = "minecraft:the_nether".to_owned();
            let (x, y, z) = (-1, 70, 5);
            if item {
                let item = Some("minecraft:stone".to_owned());
                Event::BlockInteract {
                    uuid,
                    name,
                    dimension,
                    x,
                    y,
                    z,
                    item,
                }
            } else {
                Event::BlockBreak {
                    uuid,
                    name,
                    dimension,
                    x,
                    y,
                    z,
                }
            }
        };
        for (event, subscription, phase) in [
            (
                block(false),
                Some(Subscription::BlockBreak),
                EventPhase::Decision,
            ),
            (
                block(true),
                Some(Subscription::BlockInteract),
                EventPhase::Decision,
            ),
            (Event::Timer { id: "a".into() }, None, EventPhase::Other),
        ] {
            let json = serde_json::to_string(&event).unwrap();
            assert_eq!(serde_json::from_str::<Event>(&json).unwrap(), event);
            assert_eq!(event.subscription(), subscription);
            assert_eq!(event.phase(), phase);
        }
    }

    #[test]
    fn actions_are_limited_to_the_right_phase() {
        let player = "00000000-0000-0000-0000-000000000001";
        let world = Action::send_message(player, "hi");
        assert!(world.allowed_during(EventPhase::Enable).is_err());
        assert!(world.allowed_during(EventPhase::Disable).is_err());
        assert!(world.allowed_during(EventPhase::Other).is_ok());
        assert!(Action::Cancel.allowed_during(EventPhase::Decision).is_ok());
        assert!(Action::Cancel.allowed_during(EventPhase::Command).is_err());
        assert!(
            Action::reply("x")
                .allowed_during(EventPhase::Other)
                .is_err()
        );
        assert!(
            Action::store("k", "v")
                .allowed_during(EventPhase::Disable)
                .is_ok()
        );
    }

    #[test]
    fn invalid_action_fields_are_rejected() {
        let player = "00000000-0000-0000-0000-000000000001".to_owned();
        let teleport = |x| Action::Teleport {
            player: player.clone(),
            dimension: None,
            x,
            y: 64.0,
            z: 0.0,
        };
        assert!(teleport(1.5).check().is_ok());
        assert!(teleport(f64::NAN).check().is_err());
        assert!(teleport(3.1e7).check().is_err());
        assert!(
            Action::send_message("Alex", "names are not UUIDs")
                .check()
                .is_err()
        );
        assert!(
            Action::GiveItem {
                player: player.clone(),
                item: "stone".into(),
                count: 0
            }
            .check()
            .is_err()
        );
        assert!(
            Action::Schedule {
                id: "t".into(),
                delay: 0,
                repeat: None
            }
            .check()
            .is_err()
        );
        assert!(
            Action::Schedule {
                id: "t".into(),
                delay: 1,
                repeat: Some(0)
            }
            .check()
            .is_err()
        );
        assert!(
            Action::RunCommand {
                command: "say a\nstop".into()
            }
            .check()
            .is_err()
        );
        assert!(Action::store("", "v").check().is_err());
        assert!(
            Action::store("k", "v".repeat(MAX_STORAGE_VALUE_BYTES + 1))
                .check()
                .is_err()
        );
    }
}
