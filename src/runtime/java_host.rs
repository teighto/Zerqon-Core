use super::State;
use crate::java_plugins::{JavaPluginConfig, JavaPlugins};
use crate::native_query_runtime::NativeQueryRuntime;
use std::sync::{Arc, RwLock};
use std::time::{Duration, Instant};

const MIN_BACKOFF: Duration = Duration::from_secs(5);
const MAX_BACKOFF: Duration = Duration::from_secs(300);
const STABLE_UPTIME: Duration = Duration::from_secs(600);

pub struct JavaHost {
    current: RwLock<Option<Arc<JavaPlugins>>>,
    restart: Option<(JavaPluginConfig, NativeQueryRuntime)>,
}

impl JavaHost {
    pub fn new(
        plugins: Option<JavaPlugins>,
        restart: Option<(JavaPluginConfig, NativeQueryRuntime)>,
    ) -> Self {
        Self {
            current: RwLock::new(plugins.map(Arc::new)),
            restart,
        }
    }

    pub fn current(&self) -> Option<Arc<JavaPlugins>> {
        self.current.read().ok().and_then(|host| host.clone())
    }

    fn replace(&self, next: Arc<JavaPlugins>) {
        if let Ok(mut current) = self.current.write() {
            *current = Some(next);
        }
    }
}

pub(super) fn supervise(state: &Arc<State>) {
    if state.java.restart.is_none() || state.java.current().is_none() {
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
            let Some((config, runtime)) = state.java.restart.clone() else {
                return;
            };
            match JavaPlugins::spawn_with_query_runtime(config, runtime, &state.lifecycle, &stop)
                .await
            {
                Ok(mut plugins) => {
                    let results = plugins.take_startup_results();
                    state.forget_java_commands();
                    for result in results {
                        if let Some(error) = &result.error {
                            tracing::error!(plugin = result.name, %error, "Java plugin failed to load");
                        } else {
                            state.apply_java(result);
                        }
                    }
                    state.java.replace(Arc::new(plugins));
                    started = Instant::now();
                    tracing::info!("Java plugin host restarted");
                }
                Err(error) => tracing::error!(%error, "Java plugin host restart failed"),
            }
        }
    });
}
