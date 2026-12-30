use crate::{
    Result,
    config::{Properties, Settings},
    runtime::State,
};
use std::{
    collections::VecDeque,
    io::BufRead,
    path::PathBuf,
    sync::Arc,
    time::{Duration, Instant},
};
#[cfg(test)]
use tokio::sync::watch;
use tokio::{
    net::TcpListener,
    sync::{Semaphore, mpsc},
    task::JoinSet,
    time::MissedTickBehavior,
};
use zerqon_protocol::{MINECRAFT_VERSION, PROTOCOL_VERSION};

mod jobs;
use jobs::{Kind as JobKind, OrderedJobs};
#[cfg(test)]
mod responsiveness_tests;

#[derive(Clone, Copy, Debug)]
enum ConsoleControl {
    Tps,
    Version,
    Help,
}

pub(crate) fn console_version() -> String {
    format!(
        "This server is running Zerqon version {} (MC: {MINECRAFT_VERSION})",
        env!("CARGO_PKG_VERSION")
    )
}

fn submit_console_line(
    line: String,
    commands: &mpsc::Sender<String>,
    controls: &mpsc::Sender<ConsoleControl>,
    lifecycle: &crate::lifecycle::Lifecycle,
) -> bool {
    let control = match line.trim() {
        "stop" | "/stop" => {
            lifecycle.stop();
            return false;
        }
        "tps" | "/tps" => Some(ConsoleControl::Tps),
        "version" | "/version" => Some(ConsoleControl::Version),
        "help" | "/help" => Some(ConsoleControl::Help),
        "" => return true,
        _ => None,
    };
    if let Some(control) = control {
        match controls.try_send(control) {
            Ok(()) => {}
            Err(mpsc::error::TrySendError::Full(_)) => {
                tracing::warn!("Console control queue is full; request rejected")
            }
            Err(mpsc::error::TrySendError::Closed(_)) => return false,
        }
    } else {
        match commands.try_send(line) {
            Ok(()) => {}
            Err(mpsc::error::TrySendError::Full(_)) => {
                tracing::warn!("Console command queue is full; command rejected")
            }
            Err(mpsc::error::TrySendError::Closed(_)) => return false,
        }
    }
    true
}

pub struct TickStats {
    samples: VecDeque<(Instant, Duration, [Duration; 4])>,
    pub history: crate::spark::TickHistory,
    failures: std::collections::HashMap<String, (Instant, u64)>,
}
impl TickStats {
    pub fn bar(&self) -> (String, f32) {
        self.bar_at(Instant::now())
    }
    fn bar_at(&self, now: Instant) -> (String, f32) {
        (
            self.history.bar_title(now),
            (self.tps_at(now).unwrap_or(0.0) / 20.0).clamp(0.0, 1.0) as f32,
        )
    }
    pub fn new() -> Self {
        Self {
            samples: VecDeque::with_capacity(1200),
            history: crate::spark::TickHistory::default(),
            failures: std::collections::HashMap::new(),
        }
    }
    fn report_failure(&mut self, now: Instant, failure: &str) {
        let subsystem = failure.split(':').next().unwrap_or(failure).to_owned();
        let entry = self.failures.entry(subsystem).or_insert((now, 0));
        if entry.1 == 0 || now.duration_since(entry.0) >= Duration::from_secs(10) {
            let repeated = entry.1.saturating_sub(1);
            tracing::error!(repeated, "Tick subsystem failed: {failure}");
            *entry = (now, 1);
        } else {
            entry.1 = entry.1.saturating_add(1);
        }
    }
    #[cfg(test)]
    fn record(&mut self, now: Instant, busy: Duration) {
        self.record_phases(now, busy, [Duration::ZERO; 4]);
    }

    fn record_phases(&mut self, now: Instant, busy: Duration, phases: [Duration; 4]) {
        if self.samples.len() == 1200 {
            self.samples.pop_front();
        }
        self.samples.push_back((now, busy, phases));
        self.history.push(now, busy);
    }
    pub fn report(&self) -> String {
        let summary = self.report_at(Instant::now());
        if self.samples.len() < 2 {
            return summary;
        }
        // Compute quantiles on demand only. The per-player boss bar uses
        // report_at and never sorts the sample window.
        let mut times: Vec<_> = self.samples.iter().map(|sample| sample.1).collect();
        times.sort_unstable();
        let percentile =
            |p: usize| times[(p * times.len()).div_ceil(100) - 1].as_secs_f64() * 1000.0;
        let average = |i: usize| {
            self.samples
                .iter()
                .map(|s| s.2[i].as_secs_f64())
                .sum::<f64>()
                * 1000.0
                / times.len() as f64
        };
        format!(
            "{summary} | p50/p95/p99 {:.3}/{:.3}/{:.3} ms | mean ms players {:.3} entities {:.3} world {:.3} plugins {:.3}",
            percentile(50),
            percentile(95),
            percentile(99),
            average(0),
            average(1),
            average(2),
            average(3)
        )
    }
    fn tps_at(&self, now: Instant) -> Option<f64> {
        if self.samples.len() < 2 {
            return None;
        }
        let elapsed = now
            .saturating_duration_since(self.samples.front()?.0)
            .as_secs_f64();
        Some(((self.samples.len() - 1) as f64 / elapsed.max(0.001)).min(20.0))
    }
    fn report_at(&self, now: Instant) -> String {
        if self.samples.is_empty() {
            return "TPS warming up (no tick samples)".into();
        }
        let Some(tps) = self.tps_at(now) else {
            return "TPS warming up (1 tick sample)".into();
        };
        let mspt = self
            .samples
            .iter()
            .map(|(_, busy, _)| busy.as_secs_f64() * 1000.0)
            .sum::<f64>()
            / self.samples.len().max(1) as f64;
        format!(
            "TPS {tps:.2} | tick work {mspt:.3} ms | samples {}",
            self.samples.len()
        )
    }
}

pub async fn run(
    directory: PathBuf,
    properties: Properties,
    settings: Settings,
    status_only: bool,
    no_console: bool,
    lifecycle: &crate::lifecycle::Lifecycle,
) -> Result<()> {
    let stop = lifecycle.token();
    stop.check()?;
    let bind = if properties.address.is_empty() {
        "0.0.0.0"
    } else {
        &properties.address
    };
    let listener = TcpListener::bind((bind, properties.port)).await?;
    let local_address = listener.local_addr()?;
    let update_monitor = if !status_only && settings.update_check {
        Some(
            crate::updates::UpdateChecker::new(env!("CARGO_PKG_VERSION"))?.spawn(
                Duration::from_secs(settings.update_check_interval_hours * 3600),
            )?,
        )
    } else {
        None
    };
    let update_receiver = update_monitor
        .as_ref()
        .map(crate::updates::UpdateMonitor::subscribe);
    let prepared = State::new_with_lifecycle(
        &directory,
        properties,
        settings,
        status_only,
        update_receiver,
        lifecycle,
        &stop,
    )
    .await;
    let state = match prepared {
        Ok(state) => state,
        Err(error) => {
            if let Some(monitor) = update_monitor {
                monitor.stop().await;
            }
            return Err(error);
        }
    };
    if let Err(error) = state.spark.start() {
        tracing::warn!(%error, "CPU and memory usage will not be shown in /spark");
    }
    let (commands_tx, commands) = mpsc::channel::<String>(32);
    let (controls_tx, controls) = mpsc::channel::<ConsoleControl>(8);
    if !no_console {
        let console_lifecycle = lifecycle.clone();
        let started = std::thread::Builder::new()
            .name("zerqon-console".into())
            .spawn(move || {
                for line in std::io::stdin().lock().lines() {
                    match line {
                        Ok(line) if line.len() <= 4096 => {
                            if !submit_console_line(
                                line,
                                &commands_tx,
                                &controls_tx,
                                &console_lifecycle,
                            ) {
                                break;
                            }
                        }
                        Ok(_) => {}
                        Err(_) => break,
                    }
                }
            });
        if let Err(error) = started {
            lifecycle.stop();
            if let Some(monitor) = update_monitor {
                monitor.stop().await;
            }
            let cleanup = shutdown_components(&state).await;
            return match cleanup {
                Ok(()) => Err(error.into()),
                Err(cleanup) => Err(format!("{error}; {cleanup}").into()),
            };
        }
    }
    if let Err(error) = lifecycle.mark_ready() {
        if let Some(monitor) = update_monitor {
            monitor.stop().await;
        }
        let cleanup = shutdown_components(&state).await;
        return match cleanup {
            Ok(()) => Err(error.into()),
            Err(cleanup) => Err(format!("{error}; {cleanup}").into()),
        };
    }
    tracing::info!(
        "Zerqon {} | Minecraft {MINECRAFT_VERSION} | protocol {PROTOCOL_VERSION}",
        env!("CARGO_PKG_VERSION")
    );
    tracing::info!(
        "Network threads: {}; world threads: {}",
        state.settings.network_threads,
        state.settings.world_threads
    );
    if !state.properties.online_mode {
        tracing::warn!("Offline mode: player identities are not authenticated");
    }
    if state.settings.proxy_protocol {
        tracing::info!(
            trusted_networks = state.settings.trusted_proxies.len(),
            "PROXY protocol v1/v2 required, direct Minecraft connections disabled"
        );
    }
    tracing::info!("Listening on {local_address}");
    if local_address.ip().is_loopback() {
        tracing::warn!(
            "Only this computer can join; set server-ip= (empty) in server.properties to accept other players"
        );
    }
    if !state.properties.unknown_keys.is_empty() {
        tracing::warn!(
            keys = state.properties.unknown_keys.join(", "),
            "Ignoring server.properties keys that Zerqon does not use yet"
        );
    }

    let mut failures = match ready_jobs(lifecycle) {
        Ok(Some(jobs)) => {
            accept_loop(
                listener,
                Arc::clone(&state),
                commands,
                controls,
                !no_console,
                lifecycle,
                jobs,
            )
            .await
        }
        Ok(None) => Vec::new(),
        Err(error) => vec![error.to_string()],
    };
    lifecycle.stop();
    if let Some(monitor) = update_monitor {
        monitor.stop().await;
    }
    if let Err(error) = shutdown_components(&state).await {
        failures.push(error.to_string());
    }
    if failures.is_empty() {
        Ok(())
    } else {
        Err(failures.join("; ").into())
    }
}

fn ready_jobs(lifecycle: &crate::lifecycle::Lifecycle) -> Result<Option<OrderedJobs>> {
    match OrderedJobs::new(lifecycle) {
        Ok(jobs) => Ok(Some(jobs)),
        Err(error)
            if lifecycle.token().is_stopped()
                && matches!(
                    error.downcast_ref::<crate::lifecycle::RegistrationError>(),
                    Some(crate::lifecycle::RegistrationError::Stopped)
                ) =>
        {
            Ok(None)
        }
        Err(error) => Err(error),
    }
}

async fn run_tick(state: Arc<State>, tick: u64) -> Result<()> {
    if *state.shutdown.borrow() {
        return Err(crate::lifecycle::Stopped.into());
    }
    let started = Instant::now();
    let mut failures = Vec::new();
    let mut cancellation = None;
    // In a frozen world only the players go on.
    let running = state.pace.advance();
    if running && let Err(error) = crate::runtime::daylight::tick(&state, tick).await {
        if *state.shutdown.borrow() && crate::managed_tasks::is_cancelled(error.as_ref()) {
            cancellation = Some(error);
        } else {
            failures.push(format!("world clock: {error}"));
        }
    }
    {
        // Each wear transaction owns a gameplay reader until its blocking
        // worker settles. A second read can deadlock behind a queued writer.
        if let Some(inventories) = &state.inventories {
            match state.players.take_wear() {
                Ok(worn) => {
                    for (uuid, id, amount, shield) in worn {
                        if let Some((slot, cost)) = shield {
                            match inventories.wear_shield(uuid, id, slot, cost).await {
                                Ok(true) => {
                                    let event = crate::entity_packets::entity_event(
                                        id,
                                        if slot == 45 { 48 } else { 47 },
                                    );
                                    if let Err(error) = state
                                        .players
                                        .broadcast_in(state.dimension_of(uuid), event.into())
                                    {
                                        tracing::debug!(%error,"Shield break event failed");
                                    }
                                }
                                Ok(false) => {}
                                Err(error) => tracing::debug!(%error,"Shield wear was not saved"),
                            }
                        }
                        if amount == 0 {
                            continue;
                        }
                        match inventories.wear_armor(uuid, id, amount).await {
                            Ok(broken) => {
                                for index in broken {
                                    let event =
                                        crate::entity_packets::entity_event(id, 44 + index as u8);
                                    if let Err(error) = state
                                        .players
                                        .broadcast_in(state.dimension_of(uuid), event.into())
                                    {
                                        tracing::debug!(%error, "Armor break event failed");
                                    }
                                }
                            }
                            Err(error) => tracing::debug!(%error, "Armor wear was not saved"),
                        }
                    }
                }
                Err(error) => failures.push(format!("armor wear: {error}")),
            }
        }
        if let Err(error) = state.throwables.tick(&state).await {
            failures.push(format!("throwable item: {error}"));
        }
        let _gameplay = state.gameplay.read().await;
        if let Err(error) = environment_tick(&state, tick) {
            failures.push(format!("player surroundings: {error}"));
        }
        if let Err(error) = state.players.hunger_tick() {
            failures.push(format!("player hunger: {error}"));
        }
    }
    if let Err(error) = state.players.tracking_tick() {
        failures.push(format!("player tracking: {error}"));
    }
    if let Err(error) = state.fishing.tick(&state, tick) {
        failures.push(format!("fishing: {error}"));
    }
    let players_done = Instant::now();
    if running
        && !*state.shutdown.borrow()
        && let Some(mobs) = &state.mobs
        && let Err(error) = mobs
            .tick_with_inventory(tick, state.inventories.as_deref())
            .await
    {
        if *state.shutdown.borrow() && crate::managed_tasks::is_cancelled(error.as_ref()) {
            cancellation = Some(error);
        } else if error
            .downcast_ref::<crate::mob_store::StoreError>()
            .is_some()
        {
            tracing::error!(%error,"Mob tick failed");
        } else {
            failures.push(format!("mob tick: {error}"));
        }
    }
    if running
        && !*state.shutdown.borrow()
        && let (Some(mobs), Some(tnt)) = (&state.mobs, &state.tnt)
    {
        match mobs.take_explosions() {
            Ok(explosions) => {
                for (position, creeper) in explosions {
                    let blast = crate::tnt::Blast::CREEPER;
                    if let Err(error) = tnt.explode(position, blast, &creeper).await {
                        tracing::warn!(%error, "Creeper explosion failed");
                    }
                }
            }
            Err(error) => failures.push(format!("creeper explosions: {error}")),
        }
    }
    if running
        && !*state.shutdown.borrow()
        && let Some(tnt) = &state.tnt
        && let Err(error) = tnt.tick(tick).await
    {
        if *state.shutdown.borrow() && crate::managed_tasks::is_cancelled(error.as_ref()) {
            cancellation = Some(error);
        } else {
            failures.push(format!("TNT tick: {error}"));
        }
    }
    if running
        && !*state.shutdown.borrow()
        && let Some(drops) = &state.drops
        && let Err(error) = async {
            if let Some(mobs) = &state.mobs {
                state.settle_mobs(mobs, drops).await?;
            }
            let candidates = drops.tick(tick).await?;
            for (uuid, id, key) in candidates {
                state.pickup_item(uuid, id, key).await?;
            }
            Ok::<_, Box<dyn std::error::Error + Send + Sync>>(())
        }
        .await
    {
        if *state.shutdown.borrow() && crate::managed_tasks::is_cancelled(error.as_ref()) {
            cancellation = Some(error);
        } else {
            failures.push(format!("item tick: {error}"));
        }
    }
    for realm in &state.realms {
        if !running || *state.shutdown.borrow() {
            break;
        }
        if let Some(mobs) = &realm.mobs {
            if let Err(error) = mobs
                .tick_with_inventory(tick, state.inventories.as_deref())
                .await
            {
                failures.push(format!("{} mob tick: {error}", realm.world.dimension.key()));
            }
            if let Some(tnt) = &realm.tnt {
                match mobs.take_explosions() {
                    Ok(explosions) => {
                        for (position, creeper) in explosions {
                            let blast = crate::tnt::Blast::CREEPER;
                            if let Err(error) = tnt.explode(position, blast, &creeper).await {
                                tracing::warn!(%error, "Creeper explosion failed");
                            }
                        }
                    }
                    Err(error) => failures.push(format!("creeper explosions: {error}")),
                }
            }
        }
        if let Some(tnt) = &realm.tnt
            && let Err(error) = tnt.tick(tick).await
        {
            failures.push(format!("{} TNT tick: {error}", realm.world.dimension.key()));
        }
        if let Some(drops) = &realm.drops
            && let Err(error) = async {
                if let Some(mobs) = &realm.mobs {
                    state.settle_mobs(mobs, drops).await?;
                }
                for (uuid, id, key) in drops.tick(tick).await? {
                    state.pickup_item(uuid, id, key).await?;
                }
                Ok::<_, Box<dyn std::error::Error + Send + Sync>>(())
            }
            .await
        {
            failures.push(format!(
                "{} item tick: {error}",
                realm.world.dimension.key()
            ));
        }
    }
    if !*state.shutdown.borrow()
        && let Err(error) = state.tick_journals(tick).await
        && !*state.shutdown.borrow()
    {
        failures.push(format!("progress: {error}"));
    }
    if !*state.shutdown.borrow()
        && let Err(error) = state.tick_board(tick).await
        && !*state.shutdown.borrow()
    {
        failures.push(format!("scoreboard: {error}"));
    }
    if running
        && !*state.shutdown.borrow()
        && let Err(error) = state.tick_functions().await
        && !*state.shutdown.borrow()
    {
        failures.push(format!("functions: {error}"));
    }
    if let Err(error) = state.tick_cameras() {
        failures.push(format!("spectators: {error}"));
    }
    if let Err(error) = state.tick_digging() {
        failures.push(format!("digging: {error}"));
    }
    let entities_done = Instant::now();
    if running
        && !*state.shutdown.borrow()
        && tick.is_multiple_of(5)
        && let Err(error) = state.tick_furnaces(tick).await
    {
        if *state.shutdown.borrow() && crate::managed_tasks::is_cancelled(error.as_ref()) {
            cancellation = Some(error);
        } else {
            failures.push(format!("furnace tick: {error}"));
        }
    }
    if running
        && !*state.shutdown.borrow()
        && tick.is_multiple_of(10)
        && let Err(error) = crate::runtime::nature::tick(&state, tick).await
    {
        if *state.shutdown.borrow() && crate::managed_tasks::is_cancelled(error.as_ref()) {
            cancellation = Some(error);
        } else {
            failures.push(format!("natural changes: {error}"));
        }
    }
    if !*state.shutdown.borrow()
        && tick.is_multiple_of(5)
        && let Err(error) = state.refresh_menus().await
    {
        if *state.shutdown.borrow() && crate::managed_tasks::is_cancelled(error.as_ref()) {
            cancellation = Some(error);
        } else {
            failures.push(format!("container tick: {error}"));
        }
    }
    if !*state.shutdown.borrow()
        && let Some(inventories) = &state.inventories
        && let Err(error) = inventories.checkpoint_tick(tick).await
    {
        if *state.shutdown.borrow() && crate::managed_tasks::is_cancelled(&error) {
            cancellation = Some(error.into());
        } else {
            failures.push(format!("player checkpoint: {error}"));
        }
    }
    for world in state
        .world
        .iter()
        .chain(state.realms.iter().map(|realm| &realm.world))
    {
        if running
            && !*state.shutdown.borrow()
            && let Err(error) = world.tick_fluids(&state, tick).await
        {
            if *state.shutdown.borrow() && crate::managed_tasks::is_cancelled(error.as_ref()) {
                cancellation = Some(error);
            } else {
                failures.push(format!("{} fluid tick: {error}", world.dimension.key()));
            }
        }
        if running
            && !*state.shutdown.borrow()
            && let Err(error) = world.tick_redstone(&state, tick).await
        {
            if *state.shutdown.borrow() && crate::managed_tasks::is_cancelled(error.as_ref()) {
                cancellation = Some(error);
            } else {
                failures.push(format!("{} redstone tick: {error}", world.dimension.key()));
            }
        }
        if running
            && !*state.shutdown.borrow()
            && let Err(error) = world.tick_gravity(&state, tick).await
            && !*state.shutdown.borrow()
        {
            failures.push(format!("{} gravity: {error}", world.dimension.key()));
        }
        if running
            && !*state.shutdown.borrow()
            && tick.is_multiple_of(8)
            && let Err(error) = world.tick_hoppers(&state).await
        {
            if *state.shutdown.borrow() && crate::managed_tasks::is_cancelled(error.as_ref()) {
                cancellation = Some(error);
            } else {
                failures.push(format!("{} hopper tick: {error}", world.dimension.key()));
            }
        }
        if !*state.shutdown.borrow()
            && let Err(error) = world.schedule_lighting()
        {
            failures.push(format!("{} lighting: {error}", world.dimension.key()));
        }
    }
    if !*state.shutdown.borrow()
        && let Err(error) = state.settle_hits().await
    {
        failures.push(format!("player damage: {error}"));
    }
    if !*state.shutdown.borrow()
        && let Err(error) = state.settle_deaths(None).await
    {
        failures.push(format!("player deaths: {error}"));
    }
    let world_done = Instant::now();
    if !*state.shutdown.borrow()
        && let Err(error) = state.event(zerqon_plugin_api::Event::Tick { tick }).await
    {
        failures.push(format!("plugin tick: {error}"));
    }
    if !*state.shutdown.borrow() {
        state.plugin_tick(tick).await;
        state.paper_tick(tick).await;
    }
    let finished = Instant::now();
    if let Some(line) = state.pace.finish() {
        tracing::info!("{line}");
        if let Err(error) = state.tell_operators(&line) {
            tracing::debug!(%error, "Sprint report was not delivered");
        }
    }
    // A stop request interrupts whatever the tick was doing. Only a failed world
    // turns that into an error; otherwise /stop would sometimes exit with one.
    let storage_lost = state
        .world
        .iter()
        .chain(state.realms.iter().map(|realm| &realm.world))
        .any(|world| world.check_health().is_err());
    if *state.shutdown.borrow() && !storage_lost && !failures.is_empty() {
        tracing::debug!(
            failures = failures.join("; "),
            "Tick interrupted by shutdown"
        );
        failures.clear();
    }
    if let Ok(mut stats) = state.stats.lock() {
        stats.record_phases(
            started,
            finished - started,
            [
                players_done - started,
                entities_done - players_done,
                world_done - entities_done,
                finished - world_done,
            ],
        );
        for failure in &failures {
            stats.report_failure(Instant::now(), failure);
        }
    }
    for line in state.spark.observe(tick, finished - started) {
        tracing::info!("{}", crate::spark::plain(&line));
        if let Err(error) = state.tell_operators(&line) {
            tracing::debug!(%error, "Tick monitor message was not delivered");
        }
    }
    if !failures.is_empty() && storage_lost {
        Err(failures.join("; ").into())
    } else if let Some(error) = cancellation {
        Err(error)
    } else {
        Ok(())
    }
}

async fn run_console(state: Arc<State>, line: String) -> Result<()> {
    match state
        .typed_command(crate::runtime::CommandSource::Console, line.trim())
        .await
    {
        Ok(replies) => {
            for reply in replies {
                tracing::info!("{}", crate::spark::plain(&reply));
            }
        }
        Err(error) => tracing::warn!(%error, "Command failed"),
    }
    Ok(())
}

// A 55 ms tick must not consume the 50 ms deadline while its slot is busy
// and then sleep until 100 ms. Completion wakes the outer select. Skip
// coalesces any older deadlines when the freed slot polls the timer again.
async fn tick_due(timer: &mut tokio::time::Interval, available: bool) -> tokio::time::Instant {
    if !available {
        return std::future::pending().await;
    }
    timer.tick().await
}

async fn accept_loop(
    listener: TcpListener,
    state: Arc<State>,
    mut commands: mpsc::Receiver<String>,
    mut controls: mpsc::Receiver<ConsoleControl>,
    console_enabled: bool,
    lifecycle: &crate::lifecycle::Lifecycle,
    mut jobs: OrderedJobs,
) -> Vec<String> {
    let mut shutdown = lifecycle.subscribe();
    let permits = Arc::new(Semaphore::new(state.settings.max_connections));
    let mut clients = JoinSet::new();
    let mut tick = tokio::time::interval(Duration::from_millis(50));
    tick.set_missed_tick_behavior(MissedTickBehavior::Skip);
    let mut commands_open = console_enabled;
    let mut controls_open = console_enabled;
    let mut tick_number = 0u64;
    let mut update_notifications = crate::updates::NotificationState::default();
    let mut failures = Vec::new();
    let mut omitted_failures = 0_u64;
    loop {
        if *shutdown.borrow() {
            break;
        }
        let period = state.pace.period();
        if tick.period() != period {
            tick = tokio::time::interval_at(tokio::time::Instant::now() + period, period);
            tick.set_missed_tick_behavior(MissedTickBehavior::Skip);
        }
        tokio::select! {
            _=shutdown.changed()=>break,
            _=tick_due(&mut tick,jobs.available(JobKind::Tick))=>{
                if let Some(updates) = &state.updates {
                    let update = updates.borrow();
                    if let Some(message) = update_notifications.next(true, update.as_ref()) {
                        tracing::info!("{message}");
                    }
                }
                tick_number=tick_number.wrapping_add(1);
                if let Err(error)=jobs.submit(JobKind::Tick,run_tick(Arc::clone(&state),tick_number)) {
                    if !*shutdown.borrow() { record_failure(&mut failures,&mut omitted_failures,error.to_string()); }
                    break;
                }
            },
            control=controls.recv(),if controls_open=>{
                match control {
                    Some(ConsoleControl::Tps)=>tracing::info!("{}", crate::spark::plain(&state.tps_line())),
                    Some(ConsoleControl::Version)=>tracing::info!("{}",console_version()),
                    Some(ConsoleControl::Help)=>tracing::info!("{}",crate::runtime::console_help()),
                    None=>controls_open=false,
                }
            },
            line=commands.recv(),if commands_open&&jobs.available(JobKind::Console)=>{
                match line {
                    Some(line)=>if let Err(error)=jobs.submit(JobKind::Console,run_console(Arc::clone(&state),line)) {
                        if !*shutdown.borrow() { record_failure(&mut failures,&mut omitted_failures,error.to_string()); }
                        break;
                    },
                    None=>commands_open=false,
                }
            },
            result=jobs.next(),if jobs.has_pending()=>{
                match result {
                    Some(completion)=>{
                        if completion.cancelled { tracing::debug!(?completion.kind,"Server work cancelled before completion"); }
                        if let Err(error)=completion.result { tracing::error!(?completion.kind,%error,"Server work failed");record_failure(&mut failures,&mut omitted_failures,error);lifecycle.stop(); }
                    },
                    None=>{record_failure(&mut failures,&mut omitted_failures,"Server worker stopped unexpectedly".into());break;},
                }
            },
            accepted=listener.accept()=>{
                let (socket,peer)=match accepted { Ok(client)=>client, Err(error)=>{record_failure(&mut failures,&mut omitted_failures,error.to_string());break;} };
                let Ok(permit)=Arc::clone(&permits).try_acquire_owned() else {drop(socket);continue;};
                let state=Arc::clone(&state);
                clients.spawn(async move {
                    let _permit=permit;
                    if let Err(error)=crate::connection::handle(socket,Arc::clone(&state)).await{tracing::debug!(%peer,%error,"Connection closed");}
                });
            },
            Some(result)=clients.join_next(),if !clients.is_empty()=>{if let Err(error)=result{tracing::error!(%error,"Connection task failed");record_failure(&mut failures,&mut omitted_failures,error.to_string());}},
        }
    }
    lifecycle.stop();
    commands.close();
    let mut cancelled_commands = 0;
    while commands.try_recv().is_ok() {
        cancelled_commands += 1;
    }
    if cancelled_commands > 0 {
        tracing::warn!(
            count = cancelled_commands,
            "Queued console commands cancelled by shutdown"
        );
    }
    let clients_drain = async {
        let mut errors = Vec::new();
        let mut omitted = 0;
        while let Some(result) = clients.join_next().await {
            if let Err(error) = result {
                record_failure(&mut errors, &mut omitted, error.to_string());
            }
        }
        if omitted > 0 {
            errors.push(format!("{omitted} additional connection shutdown failures"));
        }
        errors
    };
    let (job_failures, client_failures) = tokio::join!(jobs.drain(), clients_drain);
    for error in job_failures.into_iter().chain(client_failures) {
        record_failure(&mut failures, &mut omitted_failures, error);
    }
    if omitted_failures > 0 {
        failures.push(format!(
            "{omitted_failures} additional server work failures"
        ));
    }
    failures
}

fn environment_tick(state: &State, tick: u64) -> Result<()> {
    let Some(blocks) = &state.blocks else {
        return Ok(());
    };
    let targets = state.players.environment_targets()?;
    let mut views = std::collections::HashMap::new();
    let mut samples = Vec::with_capacity(targets.len());
    for player in &targets {
        let min_y = player.dimension.min_y();
        let below_world = player.xyz[1] < f64::from(min_y - 64);
        let sample = if !player.survival || below_world {
            crate::players::Surroundings {
                below_world,
                ..Default::default()
            }
        } else {
            let Some(world) = state.world_in(player.dimension) else {
                continue;
            };
            let chunks = match views.entry(player.dimension) {
                std::collections::hash_map::Entry::Occupied(entry) => entry.into_mut(),
                std::collections::hash_map::Entry::Vacant(entry) => {
                    entry.insert(world.environment_view(&targets, tick)?)
                }
            };
            // Missing terrain is not air. Wait for the worker rather than
            // granting breath or extinguishing fire based on a partial view.
            if !chunks.contains_key(&crate::world_view::center(player.xyz[0], player.xyz[2])) {
                continue;
            }
            crate::players::Surroundings {
                border_damage: world.border_damage(player.xyz),
                ..crate::environment::sample(chunks, blocks, player.xyz, min_y)
            }
        };
        samples.push((player.uuid, player.id, sample));
    }
    state.players.environment_tick(&samples)?;
    Ok(())
}

fn record_failure(failures: &mut Vec<String>, omitted: &mut u64, error: String) {
    if failures.len() < 32 {
        let mut error = error;
        let mut end = error.len().min(1024);
        while !error.is_char_boundary(end) {
            end -= 1;
        }
        error.truncate(end);
        failures.push(error);
    } else {
        *omitted = omitted.saturating_add(1);
    }
}

async fn shutdown_components(state: &State) -> Result<()> {
    state.sessions.drain().await;
    let mut failures = Vec::new();
    if let Err(error) = crate::runtime::daylight::shutdown(state).await {
        failures.push(format!("world clock: {error}"));
    }
    if let Err(error) = state.save_ledger(true).await {
        failures.push(format!("command data: {error}"));
    }
    if let Err(error) = state.save_board().await {
        failures.push(format!("scoreboard: {error}"));
    }
    for world in state
        .world
        .iter()
        .chain(state.realms.iter().map(|realm| &realm.world))
    {
        if let Err(error) = world.save_fluid_ticks().await {
            failures.push(format!("{} fluid ticks: {error}", world.dimension.key()));
        }
        if let Err(error) = world.save_redstone_ticks().await {
            failures.push(format!("{} redstone ticks: {error}", world.dimension.key()));
        }
    }
    if let Some(world) = &state.world
        && let Err(error) = world.check_health()
    {
        tracing::error!(%error, "World remained unavailable during shutdown");
        failures.push(format!("world: {error}"));
    }
    if let Some(mobs) = &state.mobs
        && let Err(error) = mobs.flush().await
    {
        tracing::error!(%error,"Mob snapshot shutdown save failed");
        failures.push(format!("mob snapshot: {error}"));
    }
    if let Some(drops) = &state.drops
        && let Err(error) = drops.flush().await
    {
        failures.push(format!("item snapshot: {error}"));
    }
    for realm in &state.realms {
        if let Err(error) = realm.world.check_health() {
            failures.push(format!("{}: {error}", realm.world.dimension.key()));
        }
        if let Some(mobs) = &realm.mobs
            && let Err(error) = mobs.flush().await
        {
            failures.push(format!(
                "{} mob snapshot: {error}",
                realm.world.dimension.key()
            ));
        }
        if let Some(drops) = &realm.drops
            && let Err(error) = drops.flush().await
        {
            failures.push(format!(
                "{} item snapshot: {error}",
                realm.world.dimension.key()
            ));
        }
    }
    match state.profiler.shutdown().await {
        Ok(messages) => {
            for message in messages {
                tracing::info!("{message}");
            }
        }
        Err(error) => {
            tracing::error!(%error,"Profiler shutdown failed");
            failures.push(format!("profiler: {error}"));
        }
    }
    if let Err(error) = state.event(zerqon_plugin_api::Event::Disable).await {
        tracing::error!(%error,"Plugin shutdown failed");
        failures.push(format!("plugins: {error}"));
    }
    if let Err(error) = state.flush_plugin_storage().await {
        tracing::error!(%error,"Plugin storage was not saved");
        failures.push(format!("plugin storage: {error}"));
    }
    // The dimensions share a single transaction database. Wait for deferred
    // writes after all shutdown saves, while errors can still reach the caller.
    if let Some(world) = &state.world {
        let store = Arc::clone(&world.store);
        match tokio::task::spawn_blocking(move || store.sync()).await {
            Ok(Ok(_)) => {}
            Ok(Err(error)) => failures.push(format!("final world sync: {error}")),
            Err(error) => failures.push(format!("final world sync worker: {error}")),
        }
    }
    if failures.is_empty() {
        Ok(())
    } else {
        Err(format!("shutdown failed: {}", failures.join("; ")).into())
    }
}

#[cfg(test)]
mod light_update_tests;

#[cfg(test)]
mod tests {
    use super::*;
    #[tokio::test]
    async fn busy_tick_leaves_one_overdue_deadline_ready_without_a_burst() {
        let period = Duration::from_secs(10);
        let due = tokio::time::Instant::now() - period * 2 - Duration::from_millis(50);
        let mut timer = tokio::time::interval_at(due, period);
        timer.set_missed_tick_behavior(MissedTickBehavior::Skip);
        assert!(
            tokio::time::timeout(Duration::from_millis(10), tick_due(&mut timer, false))
                .await
                .is_err(),
            "a busy worker consumed the overdue tick"
        );
        let scheduled = tokio::time::timeout(Duration::from_secs(1), tick_due(&mut timer, true))
            .await
            .unwrap();
        assert_eq!(scheduled, due);
        assert!(
            tokio::time::timeout(Duration::from_millis(10), tick_due(&mut timer, true))
                .await
                .is_err(),
            "old deadlines must not create a burst of catch-up ticks"
        );
    }
    #[tokio::test]
    #[ignore = "requires prepared official Minecraft 26.3 data"]
    async fn armor_tick_and_queued_world_writer_both_finish() {
        use crate::players::{ArmorStats, Identity};
        let directory = tempfile::tempdir().unwrap();
        crate::config::initialize(directory.path()).unwrap();
        let settings = Settings {
            data_directory: std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
                .join(".cache/vanilla/26.3")
                .to_string_lossy()
                .into_owned(),
            java_plugins: false,
            update_check: false,
            spawn_mobs: false,
            ..Settings::default()
        };
        let (shutdown, _) = watch::channel(false);
        let state = State::new(
            directory.path(),
            Properties::parse("online-mode=false\ngamemode=survival\n").unwrap(),
            settings,
            false,
            shutdown,
            None,
        )
        .await
        .unwrap();
        let (outbound, _receiver) = mpsc::channel(32);
        let (disconnect, _closed) = watch::channel(false);
        let uuid = uuid::Uuid::from_u128(42);
        let player = state
            .players
            .reserve(
                Identity {
                    uuid,
                    name: "Armorer".into(),
                    properties: vec![],
                },
                outbound,
                disconnect,
            )
            .unwrap();
        let inventory = state
            .inventories
            .as_ref()
            .unwrap()
            .open(uuid, player.id())
            .await
            .unwrap();
        player.activate().unwrap();
        state
            .players
            .change_game_mode(uuid, player.id(), crate::game_mode::GameMode::Survival)
            .unwrap();
        state
            .players
            .set_armor(
                uuid,
                player.id(),
                ArmorStats {
                    worn: true,
                    ..Default::default()
                },
                Default::default(),
            )
            .unwrap();
        state
            .players
            .mob_attack(player.id(), [1., 64., 1.], 2., (100, "Zombie", false))
            .unwrap();
        // Queue the tick's first reader, then a writer, before releasing the
        // initial barrier. A recursive read would queue behind the writer.
        let barrier = state.gameplay.write().await;
        let mut tick = Box::pin(run_tick(Arc::clone(&state), 1));
        let mut writer = Box::pin(state.gameplay.write());
        std::future::poll_fn(|cx| {
            assert!(tick.as_mut().poll(cx).is_pending());
            assert!(writer.as_mut().poll(cx).is_pending());
            std::task::Poll::Ready(())
        })
        .await;
        drop(barrier);
        let (result, ()) = tokio::time::timeout(Duration::from_secs(3), async {
            tokio::join!(tick, async {
                drop(writer.await);
            })
        })
        .await
        .expect("armor wear deadlocked with world writer");
        result.unwrap();
        assert!(state.players.take_armor_wear().unwrap().is_empty());
        inventory.close_and_drain().await.unwrap();
        drop(player);
        state.lifecycle.stop();
        shutdown_components(&state).await.unwrap();
    }

    #[test]
    fn tick_report_warms_up_before_any_samples() {
        assert_eq!(
            TickStats::new().report(),
            "TPS warming up (no tick samples)"
        );
    }

    #[test]
    fn tick_percentiles_use_nearest_rank_and_drop_the_oldest_sample() {
        let mut stats = TickStats::new();
        let start = Instant::now();
        stats.record(start, Duration::from_secs(60));
        for i in 1..=1200 {
            let d = Duration::from_micros(i * 100);
            stats.record_phases(
                start,
                d,
                [Duration::ZERO, d, Duration::ZERO, Duration::ZERO],
            );
        }
        let report = stats.report();
        assert!(
            report.contains("p50/p95/p99 60.000/114.000/118.800 ms"),
            "{report}"
        );
        assert!(report.contains("entities 60.050"), "{report}");
        assert_eq!(stats.samples.len(), 1200);
    }
    #[test]
    fn tpsbar_reports_half_progress_for_ten_ticks_per_second() {
        let start = Instant::now();
        let mut stats = TickStats::new();
        for index in 0..=10 {
            stats.record(
                start + Duration::from_millis(index * 100),
                Duration::from_millis(5),
            );
        }
        let (_, progress) = stats.bar_at(start + Duration::from_secs(1));
        assert_eq!(progress, 0.5);
    }
    #[test]
    fn tpsbar_warmup_has_zero_progress_and_healthy_rate_is_bounded() {
        let start = Instant::now();
        let mut stats = TickStats::new();
        assert_eq!(stats.bar_at(start).1, 0.0);
        stats.record(start, Duration::from_millis(1));
        assert_eq!(stats.bar_at(start).1, 0.0);
        for index in 1..=20 {
            stats.record(
                start + Duration::from_millis(index * 50),
                Duration::from_millis(1),
            );
        }
        assert_eq!(stats.bar_at(start + Duration::from_secs(1)).1, 1.0);
        assert_eq!(stats.bar_at(start + Duration::from_secs(2)).1, 0.5);
    }
    #[test]
    fn tpsbar_caps_burst_tick_rates_at_full() {
        let start = Instant::now();
        let mut stats = TickStats::new();
        for index in 0..=20 {
            stats.record(
                start + Duration::from_millis(index * 25),
                Duration::from_millis(1),
            );
        }
        assert_eq!(stats.bar_at(start + Duration::from_millis(500)).1, 1.0);
    }

    #[tokio::test]
    #[ignore = "requires prepared official Minecraft 26.3 data"]
    async fn shutdown_flushes_pending_world_writes_before_reporting_success() {
        let directory = tempfile::tempdir().unwrap();
        crate::config::initialize(directory.path()).unwrap();
        let settings = Settings {
            data_directory: std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
                .join(".cache/vanilla/26.3")
                .to_string_lossy()
                .into_owned(),
            java_plugins: false,
            update_check: false,
            spawn_mobs: false,
            // Do not start the periodic sync worker. Enable deferred writes
            // manually below to isolate the shutdown barrier.
            world_sync_interval_ms: 0,
            ..Settings::default()
        };
        let (shutdown, _) = watch::channel(false);
        let state = State::new(
            directory.path(),
            Properties::parse("online-mode=false\nlevel-type=flat\nview-distance=1\n").unwrap(),
            settings,
            false,
            shutdown,
            None,
        )
        .await
        .unwrap();
        let store = &state.world.as_ref().unwrap().store;
        store.set_deferred_sync(true);
        store
            .save(&zerqon_world::Chunk::flat(
                2,
                3,
                state.data.as_ref().unwrap().flat,
            ))
            .unwrap();
        state.lifecycle.stop();
        shutdown_components(&state).await.unwrap();
        assert!(
            !store.sync().unwrap(),
            "shutdown left unsynced transactions"
        );
    }

    #[tokio::test]
    #[ignore = "requires prepared official Minecraft 26.3 data"]
    async fn mob_save_failure_does_not_skip_profiler_shutdown() {
        use crate::{config, players::Identity, profiling::ProfilerServiceError};
        let directory = tempfile::tempdir().unwrap();
        config::initialize(directory.path()).unwrap();
        let settings = Settings {
            data_directory: std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
                .join(".cache/vanilla/26.3")
                .to_string_lossy()
                .into_owned(),
            java_plugins: false,
            update_check: false,
            spawn_mobs: false,
            ..Settings::default()
        };
        let (shutdown, _) = watch::channel(false);
        let state = State::new(
            directory.path(),
            Properties::parse("online-mode=false\nview-distance=1\n").unwrap(),
            settings,
            false,
            shutdown,
            None,
        )
        .await
        .unwrap();
        let (outbound, _receiver) = mpsc::channel(32);
        let (disconnect, _closed) = watch::channel(false);
        let player = state
            .players
            .reserve(
                Identity {
                    uuid: uuid::Uuid::from_u128(1),
                    name: "Tester".into(),
                    properties: vec![],
                },
                outbound,
                disconnect,
            )
            .unwrap();
        player.activate().unwrap();
        let mobs = state.mobs.as_ref().unwrap();
        mobs.summon(zerqon_entities::MobKind::Pig, [2.5, 64.0, 0.5])
            .await
            .unwrap();
        mobs.tick(1).await.unwrap();
        std::fs::write(
            directory.path().join("worlds/world/entities.zqe"),
            b"corrupt shutdown snapshot",
        )
        .unwrap();
        assert!(
            run_tick(Arc::clone(&state), 100).await.is_ok(),
            "mob snapshot save failure must remain retryable"
        );
        assert!(
            !*state.shutdown.borrow(),
            "retryable mob save failure stopped the server"
        );
        assert!(shutdown_components(&state).await.is_err());
        assert!(matches!(
            state
                .profiler
                .execute(&["profiler".into(), "start".into()], true)
                .await,
            Err(ProfilerServiceError::ShuttingDown)
        ));
    }

    #[tokio::test]
    #[ignore = "requires prepared official Minecraft 26.3 data"]
    async fn normal_stop_while_mob_tick_waits_for_gameplay_does_not_fail_shutdown() {
        use crate::{config, players::Identity};
        use std::future::Future;
        let directory = tempfile::tempdir().unwrap();
        config::initialize(directory.path()).unwrap();
        let settings = Settings {
            data_directory: std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
                .join(".cache/vanilla/26.3")
                .to_string_lossy()
                .into_owned(),
            java_plugins: false,
            update_check: false,
            spawn_mobs: false,
            ..Settings::default()
        };
        let (shutdown, _) = watch::channel(false);
        let state = State::new(
            directory.path(),
            Properties::parse("online-mode=false\nview-distance=1\n").unwrap(),
            settings,
            false,
            shutdown,
            None,
        )
        .await
        .unwrap();
        let (outbound, _receiver) = mpsc::channel(32);
        let (disconnect, _closed) = watch::channel(false);
        let player = state
            .players
            .reserve(
                Identity {
                    uuid: uuid::Uuid::from_u128(2),
                    name: "StopTester".into(),
                    properties: vec![],
                },
                outbound,
                disconnect,
            )
            .unwrap();
        player.activate().unwrap();
        state
            .mobs
            .as_ref()
            .unwrap()
            .summon(zerqon_entities::MobKind::Pig, [2.5, 64.0, 0.5])
            .await
            .unwrap();
        let blocker = state.gameplay.write().await;
        let mut tick = Box::pin(run_tick(Arc::clone(&state), 1));
        std::future::poll_fn(|context| {
            assert!(tick.as_mut().poll(context).is_pending());
            std::task::Poll::Ready(())
        })
        .await;
        state.lifecycle.stop();
        drop(blocker);
        let tick = tokio::time::timeout(Duration::from_secs(5), tick).await;
        drop(player);
        let cleanup = shutdown_components(&state).await;
        let drain = state
            .lifecycle
            .drain(tokio::time::Instant::now() + Duration::from_secs(5))
            .await;
        assert!(
            matches!(&tick, Ok(Ok(())))
                || matches!(&tick, Ok(Err(error)) if crate::managed_tasks::is_cancelled(error.as_ref())),
            "normal stop was reported as a failed mob tick: {tick:?}"
        );
        assert!(cleanup.is_ok(), "shutdown cleanup failed: {cleanup:?}");
        assert!(drain.is_ok(), "lifecycle cleanup failed: {drain:?}");
        assert!(state.lifecycle.pending().is_empty());
    }

    #[tokio::test]
    #[ignore = "requires prepared official Minecraft 26.3 data"]
    async fn failed_world_shutdown_reports_failure_and_still_disables_plugins_and_profiler() {
        use crate::{
            config, game_data::GameData, players::Identity, profiling::ProfilerServiceError,
        };
        let directory = tempfile::tempdir().unwrap();
        config::initialize(directory.path()).unwrap();
        let data_path =
            std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join(".cache/vanilla/26.3");
        let data = GameData::load(&data_path).unwrap();
        let store = zerqon_world::WorldStore::open(directory.path().join("worlds/world")).unwrap();
        let mut chunk = zerqon_world::Chunk::flat(0, 0, data.flat);
        chunk.set_block(2, 63, 0, u32::MAX).unwrap();
        store.save(&chunk).unwrap();
        drop(store);
        drop(data);
        let settings = Settings {
            data_directory: data_path.to_string_lossy().into_owned(),
            java_plugins: false,
            update_check: false,
            spawn_mobs: false,
            ..Settings::default()
        };
        let (shutdown, _) = watch::channel(false);
        let state = State::new(
            directory.path(),
            Properties::parse("online-mode=false\nview-distance=1\n").unwrap(),
            settings,
            false,
            shutdown,
            None,
        )
        .await
        .unwrap();
        let observer = wat::parse_str(
            "(module (memory (export \"memory\") 1)
                (func (export \"zerqon_abi_version\") (result i32) i32.const 1)
                (func (export \"zerqon_on_event\") (result i32) i32.const 0))",
        )
        .unwrap();
        drop(
            state
                .plugins
                .load(
                    "shutdown-witness",
                    &observer,
                    &state.lifecycle.token(),
                    tokio::time::Instant::now() + Duration::from_secs(5),
                )
                .await
                .unwrap(),
        );
        let (outbound, _receiver) = mpsc::channel(32);
        let (disconnect, _closed) = watch::channel(false);
        let uuid = uuid::Uuid::from_u128(3);
        let player = state
            .players
            .reserve(
                Identity {
                    uuid,
                    name: "FailedWorld".into(),
                    properties: Vec::new(),
                },
                outbound,
                disconnect,
            )
            .unwrap();
        let inventory = state
            .inventories
            .as_ref()
            .unwrap()
            .open(uuid, player.id())
            .await
            .unwrap();
        player.activate().unwrap();
        state
            .inventories
            .as_ref()
            .unwrap()
            .give(uuid, player.id(), "stone", 1)
            .await
            .unwrap();
        let edit = state
            .edit_block(
                uuid,
                player.id(),
                &inventory,
                crate::runtime::BlockInteraction::Place(zerqon_inventory::UseOnRequest {
                    hand: zerqon_inventory::Hand::Main,
                    block: zerqon_inventory::BlockPosition { x: 2, y: 63, z: 0 },
                    face: zerqon_inventory::Face::Up,
                    hit: [0.5, 1.0, 0.5],
                    inside: false,
                    world_border_hit: false,
                    sequence: 1,
                }),
            )
            .await;
        let stopped_by_world = *state.shutdown.borrow();
        let health = state.world.as_ref().unwrap().check_health();
        drop(inventory);
        drop(player);
        state.lifecycle.stop();
        let cleanup = shutdown_components(&state).await;
        let disabled = state.plugins.list().is_empty();
        let profiler = state
            .profiler
            .execute(&["profiler".into(), "start".into()], true)
            .await;
        let drain = state
            .lifecycle
            .drain(tokio::time::Instant::now() + Duration::from_secs(5))
            .await;
        let edit = edit.expect_err("corrupt stored block was accepted");
        assert!(
            stopped_by_world,
            "corruption did not stop the world: {edit}"
        );
        assert!(
            matches!(health, Err(error) if !crate::managed_tasks::is_cancelled(error.as_ref()))
        );
        assert!(
            matches!(cleanup, Err(error) if !crate::managed_tasks::is_cancelled(error.as_ref())),
            "world failure was hidden by shutdown"
        );
        assert!(disabled, "world failure skipped plugin Disable");
        assert!(matches!(profiler, Err(ProfilerServiceError::ShuttingDown)));
        assert!(
            matches!(
                &drain,
                Err(crate::lifecycle::DrainError::Cleanup { failures, omitted: 0 })
                    if failures.len() == 1 && failures[0].contains("unknown block state")
            ),
            "accepted world failure was lost or cleanup did not finish: {drain:?}"
        );
        assert!(state.lifecycle.pending().is_empty());
    }
}
