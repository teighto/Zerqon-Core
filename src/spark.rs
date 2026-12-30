//! The reports of the built-in `/spark` command: TPS, tick times, CPU, memory,
//! disk, ping and slow ticks. CPU profiles live in [`crate::profiling`].
use std::{
    collections::VecDeque,
    path::{Path, PathBuf},
    sync::{Arc, Mutex, MutexGuard},
    time::{Duration, Instant},
};

const PREFIX: &str = "§8[§e⚡§8]§7 ";
const HISTORY: Duration = Duration::from_secs(15 * 60);
const TICKS_PER_SECOND: usize = 20;
/// Ticks that the monitor averages before it reports slow ones.
const LEARNING: usize = 120;
const MEGABYTE: f64 = 1024.0 * 1024.0;

fn seconds(value: u64) -> Duration {
    Duration::from_secs(value)
}

fn locked<T>(value: &Mutex<T>) -> MutexGuard<'_, T> {
    value.lock().unwrap_or_else(|error| error.into_inner())
}

/// Start and length of every tick in the last 15 minutes.
#[derive(Default)]
pub struct TickHistory {
    ticks: VecDeque<(Instant, f32)>,
}

pub struct Durations {
    pub average: f64,
    pub minimum: f64,
    pub median: f64,
    pub high: f64,
    pub highest: f64,
    pub maximum: f64,
}

impl TickHistory {
    pub fn push(&mut self, started: Instant, busy: Duration) {
        while self.ticks.len() >= HISTORY.as_secs() as usize * TICKS_PER_SECOND
            || self
                .ticks
                .front()
                .is_some_and(|(at, _)| started.saturating_duration_since(*at) > HISTORY)
        {
            self.ticks.pop_front();
        }
        self.ticks.push_back((started, busy.as_secs_f32() * 1000.0));
    }

    fn within(&self, now: Instant, window: Duration) -> impl Iterator<Item = &(Instant, f32)> {
        self.ticks
            .iter()
            .rev()
            .take_while(move |(at, _)| now.saturating_duration_since(*at) <= window)
    }

    /// Until the server has run for the whole window, only its uptime counts.
    pub fn tps(&self, now: Instant, window: Duration) -> f64 {
        let mut ticks = self.within(now, window);
        let Some(&(last, _)) = ticks.next() else {
            return if self.ticks.is_empty() { 20.0 } else { 0.0 };
        };
        let (count, first) = ticks.fold((0_u32, last), |(count, _), (at, _)| (count + 1, *at));
        let mut span = last.saturating_duration_since(first);
        // A stalled server has no new ticks, so the pause must count as well.
        let quiet = now.saturating_duration_since(last);
        if quiet > Duration::from_millis(150) {
            span += quiet;
        }
        if count == 0 {
            return if quiet > Duration::from_secs(1) {
                0.0
            } else {
                20.0
            };
        }
        (f64::from(count) / span.as_secs_f64().max(0.001)).min(20.0)
    }

    pub fn durations(&self, now: Instant, window: Duration) -> Option<Durations> {
        let mut times: Vec<f32> = self.within(now, window).map(|(_, busy)| *busy).collect();
        if times.is_empty() {
            return None;
        }
        times.sort_unstable_by(f32::total_cmp);
        let at = |percent: usize| {
            f64::from(times[(percent * times.len()).div_ceil(100).saturating_sub(1)])
        };
        Some(Durations {
            average: times.iter().map(|&time| f64::from(time)).sum::<f64>() / times.len() as f64,
            minimum: at(0),
            median: at(50),
            high: at(95),
            highest: at(99),
            maximum: at(100),
        })
    }

    /// `/tps`, worded as on Spigot and Paper.
    pub fn tps_line(&self, now: Instant) -> String {
        let values = [60, 300, 900].map(|window| tps_label(self.tps(now, seconds(window))));
        format!("§6TPS from last 1m, 5m, 15m: {}", values.join("§6, "))
    }

    /// The boss bar of `/tpsbar`.
    pub fn bar_title(&self, now: Instant) -> String {
        let window = seconds(5);
        let time = self
            .durations(now, window)
            .map_or_else(|| "§7-".into(), |times| duration_label(times.average));
        format!(
            "§7TPS§e: {}   §7MSPT§e: {time}",
            tps_label(self.tps(now, window))
        )
    }

    /// `/mspt`, worded as on Paper.
    pub fn mspt_lines(&self, now: Instant) -> Vec<String> {
        let values = [5, 10, 60].map(|window| match self.durations(now, seconds(window)) {
            Some(times) => [times.average, times.minimum, times.maximum]
                .map(duration_label)
                .join("§7/"),
            None => "§7-".into(),
        });
        vec![
            "§6Server tick times §e(§7avg§e/§7min§e/§7max§e)§6 from last 5s§7,§6 10s§7,§6 1m§e:"
                .into(),
            format!("§6◴ {}", values.join("§e, ")),
        ]
    }
}

fn tps_label(tps: f64) -> String {
    let color = match tps {
        tps if tps > 18.0 => 'a',
        tps if tps > 16.0 => 'e',
        _ => 'c',
    };
    format!("§{color}{tps:.1}")
}

fn duration_label(milliseconds: f64) -> String {
    let color = match milliseconds {
        ms if ms >= 50.0 => 'c',
        ms if ms >= 40.0 => 'e',
        _ => 'a',
    };
    format!("§{color}{milliseconds:.1}")
}

fn share_label(share: f64) -> String {
    let color = match share {
        share if share > 0.9 => 'c',
        share if share > 0.65 => 'e',
        _ => 'a',
    };
    format!("§{color}{:.0}%", share * 100.0)
}

fn bar(share: f64) -> String {
    let filled = (share.clamp(0.0, 1.0) * 40.0).round() as usize;
    format!(
        "§8[§a{}§7{}§8]",
        "|".repeat(filled),
        ".".repeat(40 - filled)
    )
}

fn size(bytes: u64) -> String {
    let megabytes = bytes as f64 / MEGABYTE;
    if megabytes >= 1024.0 {
        format!("{:.1} GB", megabytes / 1024.0)
    } else {
        format!("{megabytes:.0} MB")
    }
}

#[derive(Clone, Copy, Default)]
struct Memory {
    process: u64,
    used: u64,
    total: u64,
}

#[derive(Default)]
struct Usage {
    /// Time, share of the process and share of the whole computer, 0 to 1.
    cpu: VecDeque<(Instant, f32, f32)>,
    memory: Memory,
}

enum Threshold {
    Percent(u32),
    Milliseconds(u32),
}

struct Monitor {
    threshold: Threshold,
    seen: Vec<f32>,
    average: Option<f32>,
}

pub struct Spark {
    directory: PathBuf,
    usage: Mutex<Usage>,
    monitor: Mutex<Option<Monitor>>,
}

pub enum Request {
    Tps,
    Ping(Option<String>),
    Health,
    Monitor(MonitorRequest),
}

pub enum MonitorRequest {
    Toggle,
    Percent(u32),
    Milliseconds(u32),
}

pub const USAGE: &str = "Usage: /spark tps | ping [player] | health | tickmonitor [--threshold <percent>|--threshold-tick <ms>] | profiler start|stop|status";

/// `None` leaves the arguments to the profiler.
pub fn parse(args: &[String]) -> Option<Result<Request, &'static str>> {
    let mut words = args.iter().map(String::as_str);
    let name = words.next()?;
    let rest: Vec<_> = words.collect();
    let request = match (name, rest.as_slice()) {
        ("tps" | "cpu", []) => Request::Tps,
        ("ping", []) => Request::Ping(None),
        // The original spark spells the target as a flag.
        ("ping", [player] | ["--player", player]) => Request::Ping(Some((*player).to_owned())),
        ("health" | "healthreport" | "ht", []) => Request::Health,
        ("tickmonitor" | "tickmonitoring", []) => Request::Monitor(MonitorRequest::Toggle),
        ("tickmonitor" | "tickmonitoring", [flag, value]) => {
            match (
                *flag,
                value
                    .parse::<u32>()
                    .ok()
                    .filter(|v| (1..=100_000).contains(v)),
            ) {
                ("--threshold", Some(value)) => Request::Monitor(MonitorRequest::Percent(value)),
                ("--threshold-tick", Some(value)) => {
                    Request::Monitor(MonitorRequest::Milliseconds(value))
                }
                _ => return Some(Err(USAGE)),
            }
        }
        (
            "tps" | "cpu" | "ping" | "health" | "healthreport" | "ht" | "tickmonitor"
            | "tickmonitoring",
            _,
        ) => return Some(Err(USAGE)),
        _ => return None,
    };
    Some(Ok(request))
}

fn prefixed(lines: Vec<String>) -> Vec<String> {
    lines
        .into_iter()
        .map(|line| format!("{PREFIX}{line}"))
        .collect()
}

impl Spark {
    pub fn new(directory: &Path) -> Self {
        Self {
            directory: directory.to_owned(),
            usage: Mutex::default(),
            monitor: Mutex::default(),
        }
    }

    /// Samples the CPU and memory once a second until the server is dropped.
    pub fn start(self: &Arc<Self>) -> std::io::Result<()> {
        let spark = Arc::downgrade(self);
        std::thread::Builder::new()
            .name("zerqon-spark".into())
            .spawn(move || {
                let Ok(pid) = sysinfo::get_current_pid() else {
                    return;
                };
                let cores = std::thread::available_parallelism().map_or(1, usize::from) as f32;
                let what = sysinfo::ProcessRefreshKind::nothing()
                    .with_cpu()
                    .with_memory();
                let Ok(mut system) = sysinfo::System::new() else {
                    return;
                };
                // Usage is the difference between two samples.
                let mut ready = false;
                loop {
                    system.refresh_cpu_usage();
                    system.refresh_memory();
                    system.refresh_processes_specifics(
                        sysinfo::ProcessesToUpdate::Some(&[pid]),
                        false,
                        what,
                    );
                    let Some(spark) = spark.upgrade() else {
                        return;
                    };
                    if let Some(process) = system.process(pid) {
                        spark.record(
                            Instant::now(),
                            ready.then_some((
                                process.cpu_usage() / 100.0 / cores,
                                system.global_cpu_usage() / 100.0,
                            )),
                            Memory {
                                process: process.memory(),
                                used: system.used_memory(),
                                total: system.total_memory(),
                            },
                        );
                        ready = true;
                    }
                    drop(spark);
                    std::thread::sleep(Duration::from_secs(1));
                }
            })?;
        Ok(())
    }

    fn record(&self, now: Instant, cpu: Option<(f32, f32)>, memory: Memory) {
        let mut usage = locked(&self.usage);
        usage.memory = memory;
        while usage.cpu.len() >= HISTORY.as_secs() as usize {
            usage.cpu.pop_front();
        }
        if let Some((process, system)) = cpu {
            usage
                .cpu
                .push_back((now, process.clamp(0.0, 1.0), system.clamp(0.0, 1.0)));
        }
    }

    pub fn tps(&self, history: &TickHistory, now: Instant) -> Vec<String> {
        let rates =
            [5, 10, 60, 300, 900].map(|window| tps_label(history.tps(now, seconds(window))));
        let times = [10, 60, 300].map(|window| match history.durations(now, seconds(window)) {
            Some(times) => [times.minimum, times.median, times.high, times.maximum]
                .map(duration_label)
                .join("§7/"),
            None => "§7-".into(),
        });
        let mut lines = vec![
            "TPS from last 5s, 10s, 1m, 5m, 15m:".into(),
            format!(" {}", rates.join("§7, ")),
            String::new(),
            "Tick durations (min/med/95%ile/max ms) from last 10s, 1m, 5m:".into(),
            format!(" {}", times.join("§7;  ")),
        ];
        let usage = locked(&self.usage);
        if !usage.cpu.is_empty() {
            let average = |window: u64, pick: fn(&(Instant, f32, f32)) -> f32| {
                let recent: Vec<_> = usage
                    .cpu
                    .iter()
                    .rev()
                    .take_while(|(at, ..)| now.saturating_duration_since(*at) <= seconds(window))
                    .map(pick)
                    .collect();
                if recent.is_empty() {
                    return "§7-".to_owned();
                }
                share_label(f64::from(recent.iter().sum::<f32>()) / recent.len() as f64)
            };
            let row = |pick| {
                [10, 60, 900]
                    .map(|window| average(window, pick))
                    .join("§7, ")
            };
            lines.extend([
                String::new(),
                "CPU usage from last 10s, 1m, 15m:".into(),
                format!(" {}§8  (system)", row(|sample| sample.2)),
                format!(" {}§8  (process)", row(|sample| sample.1)),
            ]);
        }
        prefixed(lines)
    }

    /// Reads the disk list, so call it from a blocking thread.
    pub fn storage(&self) -> Vec<String> {
        let mut lines = Vec::new();
        let memory = locked(&self.usage).memory;
        if memory.total > 0 {
            let share = memory.used as f64 / memory.total as f64;
            lines.extend([
                "Memory usage:".into(),
                format!(
                    " §f{} §7/ §f{}   §7({}§7)",
                    size(memory.used),
                    size(memory.total),
                    share_label(share)
                ),
                format!(" {}", bar(share)),
                format!(" §7Server process: §f{}", size(memory.process)),
            ]);
        }
        let path =
            std::fs::canonicalize(&self.directory).unwrap_or_else(|_| self.directory.clone());
        // Windows adds a prefix that mount points do not have.
        let text = path.to_string_lossy();
        let path = Path::new(text.strip_prefix(r"\\?\").unwrap_or(&text));
        let disks = sysinfo::Disks::new_with_refreshed_list();
        if let Some(disk) = disks
            .iter()
            .flat_map(|disks| disks.iter())
            .filter(|disk| disk.total_space() > 0 && path.starts_with(disk.mount_point()))
            .max_by_key(|disk| disk.mount_point().components().count())
        {
            let used = disk.total_space().saturating_sub(disk.available_space());
            let share = used as f64 / disk.total_space() as f64;
            lines.extend([
                String::new(),
                "Disk usage:".into(),
                format!(
                    " §f{} §7/ §f{}   §7({}§7)",
                    size(used),
                    size(disk.total_space()),
                    share_label(share)
                ),
                format!(" {}", bar(share)),
            ]);
        }
        prefixed(lines)
    }

    pub fn ping(&self, players: &[(String, i32)], target: Option<&str>) -> Vec<String> {
        if let Some(target) = target {
            let found = players
                .iter()
                .find(|(name, _)| name.eq_ignore_ascii_case(target));
            return prefixed(vec![match found {
                Some((name, ping)) => format!("Player §f{name}§7 has §a{ping}§7 ms ping."),
                None => format!("§cPing data is not available for '{target}'."),
            }]);
        }
        let mut pings: Vec<_> = players.iter().map(|(_, ping)| *ping).collect();
        if pings.is_empty() {
            return prefixed(vec![
                "§cThere is not enough data to show ping averages yet.".into(),
            ]);
        }
        pings.sort_unstable();
        let at = |percent: usize| pings[(percent * pings.len()).div_ceil(100).saturating_sub(1)];
        prefixed(vec![
            "Average Pings (min/med/95%ile/max ms) from now:".into(),
            format!(" §a{}§7/§a{}§7/§a{}§7/§a{}", at(0), at(50), at(95), at(100)),
        ])
    }

    pub fn set_monitor(&self, request: MonitorRequest) -> Vec<String> {
        let mut monitor = locked(&self.monitor);
        let threshold = match request {
            MonitorRequest::Toggle if monitor.is_some() => {
                *monitor = None;
                return prefixed(vec!["Tick monitor disabled.".into()]);
            }
            MonitorRequest::Toggle => Threshold::Percent(100),
            MonitorRequest::Percent(value) => Threshold::Percent(value),
            MonitorRequest::Milliseconds(value) => Threshold::Milliseconds(value),
        };
        *monitor = Some(Monitor {
            threshold,
            seen: Vec::with_capacity(LEARNING),
            average: None,
        });
        prefixed(vec![
            "Tick monitor enabled. Before the monitor becomes fully active, the server's average tick rate will be calculated over a period of 120 ticks (approx 6 seconds).".into(),
        ])
    }

    /// Returns what the operators and the console should see about this tick.
    pub fn observe(&self, tick: u64, busy: Duration) -> Vec<String> {
        let mut monitor = locked(&self.monitor);
        let Some(monitor) = monitor.as_mut() else {
            return Vec::new();
        };
        let time = busy.as_secs_f32() * 1000.0;
        let Some(average) = monitor.average else {
            monitor.seen.push(time);
            if monitor.seen.len() < LEARNING {
                return Vec::new();
            }
            let average = monitor.seen.iter().sum::<f32>() / monitor.seen.len() as f32;
            let maximum = monitor.seen.iter().copied().fold(0.0, f32::max);
            let minimum = monitor.seen.iter().copied().fold(f32::MAX, f32::min);
            monitor.average = Some(average);
            monitor.seen = Vec::new();
            let limit = match monitor.threshold {
                Threshold::Percent(percent) => format!(
                    "Starting now, any ticks with >{percent}% increase in duration compared to the average will be reported."
                ),
                Threshold::Milliseconds(limit) => {
                    format!("Starting now, any ticks with duration >{limit} will be reported.")
                }
            };
            return prefixed(vec![
                "§6Analysis is now complete.".into(),
                format!("§8> §7Max: §f{maximum:.2}ms"),
                format!("§8> §7Min: §f{minimum:.2}ms"),
                format!("§8> §7Average: §f{average:.2}ms"),
                limit,
            ]);
        };
        let increase = (time - average) * 100.0 / average.max(0.01);
        let slow = match monitor.threshold {
            Threshold::Percent(percent) => increase > percent as f32,
            Threshold::Milliseconds(limit) => time > limit as f32,
        };
        if !slow {
            return Vec::new();
        }
        prefixed(vec![format!(
            "Tick §8#{tick}§7 lasted {}§7 ms. (§f{increase:.0}%§7 increase from avg)",
            duration_label(f64::from(time))
        )])
    }
}

/// Formatting codes make sense only in the game, not in the console or its log.
pub fn plain(text: &str) -> String {
    let mut plain = String::with_capacity(text.len());
    let mut characters = text.chars();
    while let Some(character) = characters.next() {
        if character == '§' {
            characters.next();
        } else {
            plain.push(character);
        }
    }
    plain
}

#[cfg(test)]
mod tests {
    use super::*;

    fn history(start: Instant, ticks: u64, gap: u64, busy: u64) -> TickHistory {
        let mut history = TickHistory::default();
        for index in 0..ticks {
            history.push(
                start + Duration::from_millis(index * gap),
                Duration::from_millis(busy),
            );
        }
        history
    }

    #[test]
    fn windows_report_the_rate_of_their_own_period() {
        let start = Instant::now();
        let mut history = history(start, 1200, 50, 2);
        // One minute at 20 TPS, then ten seconds at 10 TPS.
        for index in 0..100 {
            history.push(
                start + Duration::from_millis(60_000 + index * 100),
                Duration::from_millis(80),
            );
        }
        let now = start + Duration::from_millis(69_950);
        assert!((history.tps(now, seconds(5)) - 10.0).abs() < 0.2);
        assert!((18.0..19.0).contains(&history.tps(now, seconds(60))));
        let times = history.durations(now, seconds(5)).unwrap();
        assert_eq!((times.minimum, times.maximum), (80.0, 80.0));
        assert_eq!(history.durations(now, seconds(900)).unwrap().median, 2.0);
    }

    #[test]
    fn a_healthy_server_shows_twenty_and_a_stalled_one_does_not() {
        let start = Instant::now();
        assert_eq!(TickHistory::default().tps(start, seconds(5)), 20.0);
        let history = history(start, 100, 50, 1);
        let now = start + Duration::from_millis(4_980);
        assert_eq!(
            history.tps_line(now),
            "§6TPS from last 1m, 5m, 15m: §a20.0§6, §a20.0§6, §a20.0"
        );
        assert!(history.tps(now + seconds(4), seconds(10)) < 12.0);
        assert_eq!(history.tps(now + seconds(30), seconds(5)), 0.0);
        assert!(history.mspt_lines(now)[1].contains("§a1.0§7/§a1.0§7/§a1.0"));
    }

    #[test]
    fn the_monitor_learns_the_average_and_then_reports_slow_ticks() {
        let spark = Spark::new(Path::new("."));
        assert!(spark.observe(1, seconds(1)).is_empty());
        spark.set_monitor(MonitorRequest::Percent(100));
        for tick in 0..119 {
            assert!(spark.observe(tick, Duration::from_millis(10)).is_empty());
        }
        assert_eq!(spark.observe(120, Duration::from_millis(10)).len(), 5);
        assert!(spark.observe(121, Duration::from_millis(19)).is_empty());
        let report = spark.observe(122, Duration::from_millis(60)).remove(0);
        assert_eq!(
            plain(&report),
            "[⚡] Tick #122 lasted 60.0 ms. (500% increase from avg)"
        );
        spark.set_monitor(MonitorRequest::Toggle);
        assert!(spark.observe(123, seconds(1)).is_empty());
    }

    #[test]
    fn requests_reject_bad_arguments_and_leave_the_profiler_alone() {
        let words = |text: &str| -> Vec<String> { text.split(' ').map(str::to_owned).collect() };
        assert!(parse(&[]).is_none());
        assert!(parse(&words("profiler start")).is_none());
        for good in [
            "tps",
            "ping",
            "ping Alex",
            "health",
            "tickmonitor --threshold 50",
        ] {
            assert!(matches!(parse(&words(good)), Some(Ok(_))), "{good}");
        }
        for bad in [
            "tps 5",
            "ping a b",
            "tickmonitor --threshold 0",
            "tickmonitor 5",
        ] {
            assert!(matches!(parse(&words(bad)), Some(Err(_))), "{bad}");
        }
    }

    #[test]
    fn the_process_and_its_disk_are_measured() {
        let spark = Arc::new(Spark::new(Path::new(".")));
        spark.start().unwrap();
        let deadline = Instant::now() + seconds(20);
        while locked(&spark.usage).cpu.is_empty() {
            assert!(Instant::now() < deadline, "no CPU samples");
            std::thread::sleep(Duration::from_millis(50));
        }
        let report = plain(&spark.storage().join("\n"));
        assert!(report.contains("Memory usage:"), "{report}");
        assert!(report.contains("Disk usage:"), "{report}");
        assert!(locked(&spark.usage).memory.process > 0);
    }
}
