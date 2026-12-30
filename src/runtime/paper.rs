//! The channel to Bukkit plugins.
//!
//! Plugins run in the Java host one callback at a time. What they read is asked
//! while the callback runs, and what they change comes back when it ends.
use super::State;
use crate::{
    Result,
    java_plugins::{JavaPluginResult, JavaPlugins, PaperAnswer, PaperQueries},
};
use serde_json::{Value, json};
use std::{
    collections::{HashMap, HashSet},
    pin::Pin,
    sync::{
        Arc, Mutex, OnceLock, Weak,
        atomic::{AtomicBool, Ordering},
    },
};
use uuid::Uuid;

mod effects;
mod entities;
mod events;
mod menus;
mod queries;
pub(super) use effects::PAPER_OWNER;
pub(super) use entities::particle;
pub(super) use events::Near;
pub(crate) use events::{Click, Clicked};

tokio::task_local! {
    /// Set while changes of one callback are applied. Events they cause are
    /// part of the same turn, and must not wait for its end.
    static APPLYING: ();
}

/// Lets the Java host ask about a server that is still being put together.
#[derive(Default)]
pub struct PaperLink(OnceLock<Weak<State>>);

impl PaperLink {
    pub(super) fn connect(&self, state: &Arc<State>) {
        // A second call would name the same server.
        let _ = self.0.set(Arc::downgrade(state));
    }
    pub(crate) fn state(&self) -> Option<Arc<State>> {
        self.0.get()?.upgrade()
    }
}

impl PaperQueries for PaperLink {
    fn ask(&self, query: Value) -> PaperAnswer<'_> {
        Box::pin(async move {
            let state = self.state().ok_or("The server is not running")?;
            state
                .paper_query(&query)
                .await
                .map_err(|error| error.to_string())
        })
    }
}

pub(super) struct Paper {
    link: Arc<PaperLink>,
    turn: tokio::sync::Mutex<()>,
    /// Whether any Bukkit plugin is loaded.
    active: AtomicBool,
    events: Mutex<HashSet<String>>,
    /// Words that plugins chose for a player who joins or leaves.
    announcements: Mutex<HashMap<Uuid, Value>>,
    windows: Mutex<HashMap<Uuid, menus::Window>>,
}

/// What plugins decided about an event, and what they said.
#[derive(Default, Debug)]
pub(crate) struct Verdict {
    pub cancelled: bool,
    pub no_drops: bool,
    pub deny_item: bool,
    pub command: Option<String>,
    pub damage: Option<f32>,
    pub death: Option<Value>,
    /// What plugins changed about an explosion.
    pub explosion: Option<Value>,
    /// The natural changes that must not happen, by their place in the list.
    pub kept: Vec<usize>,
    /// The text of a sign after plugins changed it.
    pub lines: Option<Value>,
    /// The text that replaces "joined the game"; null hides it.
    pub announcement: Option<Value>,
    pub replies: Vec<String>,
    pub suggestions: Vec<String>,
}

impl Paper {
    pub(super) fn new(link: Arc<PaperLink>) -> Self {
        Self {
            link,
            turn: tokio::sync::Mutex::default(),
            active: AtomicBool::new(false),
            events: Mutex::default(),
            announcements: Mutex::default(),
            windows: Mutex::default(),
        }
    }
    fn announcements(&self) -> std::sync::MutexGuard<'_, HashMap<Uuid, Value>> {
        self.announcements
            .lock()
            .unwrap_or_else(|error| error.into_inner())
    }
    fn subscribed(&self, event: &str) -> bool {
        self.active.load(Ordering::Acquire)
            && self
                .events
                .lock()
                .unwrap_or_else(|error| error.into_inner())
                .contains(event)
    }
    fn subscribe(&self, events: HashSet<String>) {
        *self
            .events
            .lock()
            .unwrap_or_else(|error| error.into_inner()) = events;
    }
}

type Turn<'a> = Pin<Box<dyn Future<Output = Result<Verdict>> + Send + 'a>>;

impl State {
    pub(crate) fn paper_wants(&self, event: &str) -> bool {
        self.paper.subscribed(event)
    }

    pub(crate) fn paper_active(&self) -> bool {
        self.paper.active.load(Ordering::Acquire)
    }

    /// Tells the Bukkit plugins about an event and applies what they changed.
    /// The caller must not hold gameplay, world or inventory locks. The work
    /// continues if the caller goes away, because a callback cannot be undone.
    pub(crate) fn paper_event(&self, event: Value) -> Turn<'_> {
        Box::pin(async move {
            if !self.paper_active() {
                return Ok(Verdict::default());
            }
            let java = self.java.current().ok_or("Java plugins unavailable")?;
            let state = self.paper.link.state().ok_or("The server is stopping")?;
            let nested = APPLYING.try_with(|()| ()).is_ok();
            tokio::spawn(async move {
                let _turn = match nested {
                    true => None,
                    false => Some(state.paper.turn.lock().await),
                };
                let effects = java.paper(event).await?;
                Ok(state.apply_paper(effects).await)
            })
            .await?
        })
    }

    /// Asks about something no player did. A plugin that fails does not decide.
    pub(crate) async fn paper_asks(&self, event: Value) -> Verdict {
        let name = event["event"].as_str().unwrap_or_default().to_owned();
        self.paper_event(event).await.unwrap_or_else(|error| {
            tracing::warn!(event = name, %error, "Bukkit plugins did not get an event");
            Verdict::default()
        })
    }

    /// The same with the player who caused the event.
    pub(crate) async fn paper_player_event(
        &self,
        uuid: Uuid,
        session: i32,
        name: &str,
        mut event: Value,
    ) -> Result<Verdict> {
        if !self.paper_active() {
            return Ok(Verdict::default());
        }
        let context = self.player_context(uuid, Some(session)).await?;
        event["event"] = json!(name);
        event["player"] = serde_json::to_value(context.player)?;
        self.paper_event(event).await
    }

    /// Asks only if a plugin listens. A plugin that fails does not decide.
    pub(crate) async fn paper_decides(
        &self,
        uuid: Uuid,
        session: i32,
        name: &str,
        event: Value,
    ) -> Verdict {
        if !self.paper_wants(name) {
            return Verdict::default();
        }
        match self.paper_player_event(uuid, session, name, event).await {
            Ok(verdict) => verdict,
            Err(error) => {
                tracing::warn!(event = name, %error, "Bukkit plugins did not get an event");
                Verdict::default()
            }
        }
    }

    async fn apply_paper(self: &Arc<Self>, effects: Vec<Value>) -> Verdict {
        APPLYING.scope((), self.apply_effects(effects)).await
    }

    /// Takes over a host that has just loaded its plugins.
    pub(super) async fn welcome_java(
        self: &Arc<Self>,
        java: JavaPlugins,
        results: Vec<JavaPluginResult>,
    ) {
        let effects = java.take_effects();
        self.paper.active.store(
            results.iter().any(|result| result.title.is_some()),
            Ordering::Release,
        );
        self.java.replace(Arc::new(java));
        self.apply_paper(effects).await;
        for result in results {
            let plugin = result.title.as_ref().unwrap_or(&result.name).clone();
            if let Some(error) = &result.error {
                tracing::error!(%plugin, %error, "Java plugin failed to load");
            } else {
                tracing::info!(%plugin, "Loaded Java plugin");
                self.apply_java(result).await;
            }
        }
    }

    /// One tick for schedulers and movement events of the plugins.
    pub async fn paper_tick(&self, tick: u64) {
        if let Err(error) = self
            .paper_event(json!({"event": "tick", "tick": tick}))
            .await
            && !*self.shutdown.borrow()
        {
            tracing::warn!(%error, "Bukkit plugins missed a tick");
        }
    }

    pub(super) fn paper_command_known(&self, name: &str) -> bool {
        self.commands.lock().is_ok_and(|commands| {
            commands
                .get(name)
                .is_some_and(|(owner, _)| owner == PAPER_OWNER)
        })
    }

    /// Runs a command of a Bukkit plugin, which gets the line as it was typed.
    pub(super) async fn paper_command(
        &self,
        source: super::CommandSource<'_>,
        line: &str,
    ) -> Result<Vec<String>> {
        let event = json!({"event": "command", "line": line});
        let verdict = match source {
            super::CommandSource::Console => self.paper_event(event).await?,
            super::CommandSource::Player {
                uuid, session_id, ..
            } => {
                self.paper_player_event(uuid, session_id, "command", event)
                    .await?
            }
        };
        Ok(verdict.replies)
    }
}
