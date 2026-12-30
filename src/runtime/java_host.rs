use super::State;
use crate::java_plugins::{JavaPluginConfig, JavaPlugins};
use crate::{Result, lifecycle::StopToken, native_query_runtime::NativeQueryRuntime};
use std::sync::{Arc, RwLock};
use std::time::{Duration, Instant};

const MIN_BACKOFF: Duration = Duration::from_secs(5);
const MAX_BACKOFF: Duration = Duration::from_secs(300);
const STABLE_UPTIME: Duration = Duration::from_secs(600);

/// All that starting the Java host needs, also when it has to start again.
#[derive(Clone)]
pub struct Launch {
    pub config: JavaPluginConfig,
    pub queries: NativeQueryRuntime,
    pub paper: Arc<super::paper::PaperLink>,
}

pub struct JavaHost {
    current: RwLock<Option<Arc<JavaPlugins>>>,
    launch: Option<Launch>,
}

impl JavaHost {
    /// A host around plugins that a test started itself.
    #[cfg(test)]
    pub fn running(plugins: JavaPlugins) -> Self {
        Self {
            current: RwLock::new(Some(Arc::new(plugins))),
            launch: None,
        }
    }

    pub fn new(launch: Option<Launch>) -> Self {
        Self {
            current: RwLock::default(),
            launch,
        }
    }

    pub fn current(&self) -> Option<Arc<JavaPlugins>> {
        self.current.read().ok().and_then(|host| host.clone())
    }

    pub(super) fn replace(&self, next: Arc<JavaPlugins>) {
        if let Ok(mut current) = self.current.write() {
            *current = Some(next);
        }
    }
}

/// Starts the host, if any Java plugin is installed, and lets its plugins in.
pub(super) async fn start(state: &Arc<State>, stop: &StopToken) -> Result<()> {
    let Some(launch) = state.java.launch.clone() else {
        return Ok(());
    };
    launch.paper.connect(state);
    let realms = state.realms.iter().filter_map(|realm| realm.tnt.as_ref());
    for tnt in state.tnt.iter().chain(realms) {
        tnt.connect(Arc::clone(&launch.paper));
    }
    let mut plugins = JavaPlugins::spawn_with_query_runtime(
        launch.config,
        launch.queries,
        Some(launch.paper),
        &state.lifecycle,
        stop,
    )
    .await?;
    let results = plugins.take_startup_results();
    state.forget_java_commands();
    state.welcome_java(plugins, results).await;
    Ok(())
}

pub(super) fn supervise(state: &Arc<State>) {
    if state.java.launch.is_none() || state.java.current().is_none() {
        return;
    }
    let weak = Arc::downgrade(state);
    let stop = state.lifecycle.token();
    tokio::spawn(async move {
        let mut backoff = MIN_BACKOFF;
        let mut started = Instant::now();
        loop {
            let Some(host) = weak.upgrade().and_then(|state| state.java.current()) else {
                return;
            };
            tokio::select! {
                _ = stop.cancelled() => return,
                _ = host.wait_closed() => {}
            }
            drop(host);
            if stop.is_stopped() {
                return;
            }
            if started.elapsed() >= STABLE_UPTIME {
                backoff = MIN_BACKOFF;
            }
            tracing::error!(
                retry_seconds = backoff.as_secs(),
                "Java plugin host stopped unexpectedly; restarting"
            );
            tokio::select! {
                _ = stop.cancelled() => return,
                _ = tokio::time::sleep(backoff) => {}
            }
            backoff = (backoff * 2).min(MAX_BACKOFF);
            let Some(state) = weak.upgrade() else {
                return;
            };
            match start(&state, &stop).await {
                Ok(()) => {
                    started = Instant::now();
                    tracing::info!("Java plugin host restarted");
                }
                Err(error) => tracing::error!(%error, "Java plugin host restart failed"),
            }
        }
    });
}
