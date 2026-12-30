//! /function, /schedule, /return, /datapack, /random, /stopwatch and /transfer.
use super::{
    execute::{Outcome, collect, failed, returned},
    ledger::{Ledger, Planned, Watch},
    packs::{Library, Line, fill_in},
    select::{Frame, namespaced, whole_range, within},
    *,
};
use crate::lifecycle::Stopped;
use crate::nbt::Nbt;
use crate::runtime::rules::Rule;
use std::{
    cell::{Cell, RefCell},
    sync::{
        Mutex, MutexGuard, RwLock,
        atomic::{AtomicBool, AtomicU32, Ordering::Relaxed},
    },
};
use uuid::Uuid;
use zerqon_protocol::codec::{put_string, put_varint};

/// Commands that one call may run, as `max_command_sequence_length` starts.
const MAX_COMMANDS: usize = 65_536;
/// Functions that wait for each other. Plain calls do not count.
const MAX_WAITING: usize = 512;
const MAX_NESTED: u32 = 24;
/// The rights of commands in functions.
const LEVEL: u8 = 2;

/// Everything that commands keep for the running server.
#[derive(Default)]
pub(in crate::runtime) struct Memory {
    ledger: Mutex<Ledger>,
    library: RwLock<Arc<Library>>,
    /// The functions of `#minecraft:tick`.
    every_tick: RwLock<Vec<String>>,
    loaded: AtomicBool,
    /// Minutes until an idle player has to go.
    pub(super) idle: AtomicU32,
    /// How far from the spawn point only operators build.
    pub(in crate::runtime) spawn_area: std::sync::atomic::AtomicI32,
}

struct Call {
    name: String,
    frame: Frame,
    lines: Arc<Vec<Vec<String>>>,
    at: usize,
}

tokio::task_local! {
    /// Calls that the running function continues with after this command.
    static CALLS: RefCell<Vec<Call>>;
    static BUDGET: Cell<usize>;
    static NESTED: u32;
}

fn spend() -> bool {
    BUDGET.with(|budget| {
        let left = budget.get();
        budget.set(left.saturating_sub(1));
        left > 0
    })
}

/// `10`, `1.5s` or `2d` in ticks.
pub(super) fn ticks(text: &str) -> Result<u64> {
    let (number, unit) = match text.char_indices().last() {
        Some((end, 'd')) => (&text[..end], 24_000.0),
        Some((end, 's')) => (&text[..end], 20.0),
        Some((end, 't')) => (&text[..end], 1.0),
        _ => (text, 1.0),
    };
    let number: f64 = number
        .parse()
        .map_err(|_| format!("Invalid time '{text}'"))?;
    if !(0.0..=1.0e9).contains(&number) {
        return Err("The time is out of range".into());
    }
    Ok((number * unit).round() as u64)
}

/// A number below `limit` from 64 random bits.
fn below(roll: u64, limit: u64) -> u64 {
    ((u128::from(roll) * u128::from(limit)) >> 64) as u64
}

fn chance() -> u64 {
    // The fixed bits of the two halves do not meet.
    let roll = Uuid::new_v4().as_u128();
    (roll >> 64) as u64 ^ (roll as u64).rotate_left(17)
}

/// The next number of a sequence that always gives the same ones.
fn next(state: &mut u64) -> u64 {
    *state = state.wrapping_add(0x9e37_79b9_7f4a_7c15);
    let mut roll = *state;
    roll = (roll ^ (roll >> 30)).wrapping_mul(0xbf58_476d_1ce4_e5b9);
    roll = (roll ^ (roll >> 27)).wrapping_mul(0x94d0_49bb_1331_11eb);
    roll ^ (roll >> 31)
}

fn sequence_start(seed: u64, name: &str) -> u64 {
    // FNV-1a keeps different names apart.
    name.bytes()
        .fold(0xcbf2_9ce4_8422_2325 ^ seed, |hash, byte| {
            (hash ^ u64::from(byte)).wrapping_mul(0x0100_0000_01b3)
        })
}

impl State {
    pub(super) fn ledger(&self) -> Result<MutexGuard<'_, Ledger>> {
        Ok(self
            .memory
            .ledger
            .lock()
            .map_err(|_| "Command data lock poisoned")?)
    }

    fn library(&self) -> Result<Arc<Library>> {
        let library = self.memory.library.read();
        Ok(Arc::clone(
            &*library.map_err(|_| "Data pack lock poisoned")?,
        ))
    }

    /// Called once, before anyone can join.
    pub(in crate::runtime) async fn open_commands(&self) -> Result<()> {
        let idle = self.properties.player_idle_timeout_minutes;
        self.memory.idle.store(idle, Relaxed);
        let area = self.properties.spawn_protection;
        self.memory.spawn_area.store(area, Relaxed);
        let Some(world) = &self.world else {
            return Ok(());
        };
        let ledger = Ledger::open(&world.storage())?;
        *self.ledger()? = ledger;
        self.load_packs().await
    }

    pub(in crate::runtime) fn reload_advancements(&self) -> Result<()> {
        let library = self.library()?;
        self.load_advancements(&library.advancements);
        Ok(())
    }

    async fn load_packs(&self) -> Result<()> {
        let world = self.world.as_ref().ok_or("World unavailable")?;
        let root = world.storage().root().to_owned();
        let disabled = self.ledger()?.disabled.clone();
        let library = tokio::task::spawn_blocking(move || {
            // The folder shows where data packs belong.
            std::fs::create_dir_all(root.join("datapacks"))?;
            Library::load(&root, &disabled)
        })
        .await??;
        if !library.packs.is_empty() {
            tracing::info!(
                packs = library.packs.len(),
                functions = library.functions.len(),
                "Loaded data packs"
            );
        }
        self.load_advancements(&library.advancements);
        let every_tick = library.resolve("#minecraft:tick");
        *self
            .memory
            .every_tick
            .write()
            .map_err(|_| "Data pack lock poisoned")? = every_tick;
        *self
            .memory
            .library
            .write()
            .map_err(|_| "Data pack lock poisoned")? = Arc::new(library);
        self.memory.loaded.store(false, Relaxed);
        Ok(())
    }

    /// `complete` also stores the time of the stopwatches.
    pub(crate) async fn save_ledger(&self, complete: bool) -> Result<()> {
        let Some(world) = &self.world else {
            return Ok(());
        };
        let Some(bytes) = self.ledger()?.unsaved(complete)? else {
            return Ok(());
        };
        let root = world.storage().root().to_owned();
        let stored = world.execute(move || Ledger::store(&root, &bytes)).await;
        if stored.is_err() {
            self.ledger()?.mark();
        }
        stored
    }

    pub(crate) fn idle_minutes(&self) -> u32 {
        self.memory.idle.load(Relaxed)
    }

    /// The functions of data packs that run by themselves.
    pub(crate) async fn tick_functions(&self) -> Result<()> {
        let mut names = Vec::new();
        if !self.memory.loaded.swap(true, Relaxed) {
            names.extend(self.library()?.resolve("#minecraft:load"));
        }
        names.extend(self.ledger()?.due());
        let every_tick = self.memory.every_tick.read();
        names.extend_from_slice(&every_tick.map_err(|_| "Data pack lock poisoned")?);
        if names.is_empty() {
            return Ok(());
        }
        let library = self.library()?;
        for name in names {
            for name in library.resolve(&name) {
                let source = CommandSource::Console;
                let frame = self.frame(source)?;
                let call = self.prepare(&library, name, frame, &Nbt::End);
                let done = match call {
                    Ok(call) => self.run_function(source, call).await.map(drop),
                    Err(error) => Err(error),
                };
                if let Err(error) = done {
                    if crate::managed_tasks::is_cancelled(error.as_ref()) {
                        return Err(error);
                    }
                    tracing::warn!(%error, "A function of a data pack failed");
                }
            }
        }
        Ok(())
    }

    /// Runs a command for a player with the rights of a function.
    pub(in crate::runtime) async fn run_as(&self, uuid: uuid::Uuid, words: &[&str]) -> Result<()> {
        let Some(player) = self.players.snapshot_of(uuid)? else {
            return Ok(());
        };
        let source = CommandSource::Player {
            uuid,
            session_id: player.id,
            name: &player.name,
        };
        let frame = self.frame_of(source)?;
        let words: Vec<_> = words.iter().map(|word| (*word).to_owned()).collect();
        within(frame, self.run_words(source, LEVEL, &words)).await?;
        Ok(())
    }

    fn prepare(&self, library: &Library, name: String, frame: Frame, values: &Nbt) -> Result<Call> {
        let lines = library.functions.get(&name).ok_or("Unknown function")?;
        let mut ready = Vec::with_capacity(lines.len());
        for line in lines.iter() {
            ready.push(match line {
                Line::Plain(words) => words.clone(),
                Line::Macro(line) => {
                    let line = fill_in(line, values)
                        .map_err(|error| format!("Failed to run {name}: {error}"))?;
                    super::execute::words(&line)
                }
            });
        }
        Ok(Call {
            name,
            frame,
            lines: Arc::new(ready),
            at: 0,
        })
    }

    /// Runs one function and all that it calls. The answer is what `/return` gave.
    async fn run_function(&self, source: CommandSource<'_>, call: Call) -> Result<Option<Outcome>> {
        let nested = NESTED.try_with(|nested| *nested).unwrap_or(0);
        if nested >= MAX_NESTED {
            return Err("Functions are nested too deeply".into());
        }
        let most = usize::try_from(self.players.rules.get(Rule::CommandLimit))?.min(MAX_COMMANDS);
        let work = NESTED.scope(nested + 1, self.run_calls(source, call));
        if BUDGET.try_with(Cell::get).is_ok() {
            work.await
        } else {
            BUDGET.scope(Cell::new(most), work).await
        }
    }

    async fn run_calls(&self, source: CommandSource<'_>, first: Call) -> Result<Option<Outcome>> {
        let name = first.name.clone();
        let mut result = None;
        let mut stack = vec![first];
        while let Some(call) = stack.last_mut() {
            let lines = Arc::clone(&call.lines);
            let Some(words) = lines.get(call.at) else {
                stack.pop();
                continue;
            };
            call.at += 1;
            if *self.shutdown.borrow() {
                return Err(Stopped.into());
            }
            if !spend() {
                return Err(format!("{name} ran too many commands").into());
            }
            let frame = call.frame.clone();
            let acting = frame.entity.clone().filter(select::Entity::is_player);
            let source = match &acting {
                Some(player) => CommandSource::Player {
                    uuid: player.uuid,
                    session_id: player.id,
                    name: &player.name,
                },
                None => source,
            };
            let line = async {
                let answer = collect(false, Box::pin(self.run_words(source, LEVEL, words))).await;
                (answer, CALLS.with(RefCell::take))
            };
            let ((answer, _, back), calls) =
                within(frame, CALLS.scope(RefCell::default(), line)).await;
            if let Err(error) = answer {
                if crate::managed_tasks::is_cancelled(error.as_ref()) {
                    return Err(error);
                }
                tracing::debug!(function = %name, %error, "Command in a function failed");
            }
            if let Some(back) = back {
                if stack.len() == 1 {
                    result = Some(back);
                }
                stack.pop();
                continue;
            }
            stack.extend(calls.into_iter().rev());
            if stack.len() > MAX_WAITING {
                return Err(format!("{name} calls too many functions inside each other").into());
            }
        }
        Ok(result)
    }

    pub(super) async fn function_command(
        &self,
        source: CommandSource<'_>,
        command: &Builtin,
        args: &[String],
    ) -> Result<Vec<String>> {
        let [name, rest @ ..] = args else {
            return usage(command);
        };
        let values = match rest {
            [] => Nbt::End,
            [text] if text.starts_with('{') => crate::snbt::parse(text)?,
            [with, place @ ..] if with == "with" => {
                let mut place = place;
                let (_, data) = self.data_target(source, &mut place).await?;
                match place {
                    [] => data,
                    [path] => {
                        let path = crate::nbt_path::NbtPath::parse(path)?;
                        match path.get(&data).as_slice() {
                            [value] => (*value).clone(),
                            _ => return Err("The path must lead to one value".into()),
                        }
                    }
                    _ => return usage(command),
                }
            }
            _ => return usage(command),
        };
        if !matches!(values, Nbt::End | Nbt::Compound(_)) {
            return Err("The arguments of a function must be a compound".into());
        }
        let library = self.library()?;
        let names = library.resolve(name);
        if names.is_empty() {
            return Err(match name.strip_prefix('#') {
                Some(tag) => format!("Unknown function tag '{}'", namespaced(tag)),
                None => format!("Unknown function {}", namespaced(name)),
            }
            .into());
        }
        let frame = self.frame(source)?;
        let mut calls = Vec::new();
        for name in &names {
            calls.push(self.prepare(&library, name.clone(), frame.clone(), &values)?);
        }
        let shown = match names.as_slice() {
            [name] => format!("Running function {name}"),
            names => format!("Running functions {}", names.join(", ")),
        };
        // Inside a function the call waits for the end of the command, so that
        // functions may call each other for as long as they like.
        if !super::execute::wanted() {
            let left = CALLS.try_with(|waiting| {
                waiting.borrow_mut().append(&mut calls);
            });
            if left.is_ok() {
                return Ok(vec![shown]);
            }
        }
        let mut result = None;
        for call in calls {
            let back = self.run_function(source, call).await?;
            result = result.or(back);
        }
        Ok(vec![match result {
            Some(Outcome::Done(value)) => {
                outcome(value);
                match names.as_slice() {
                    [name] => format!("Function {name} returned {value}"),
                    _ => shown,
                }
            }
            _ => {
                failed();
                shown
            }
        }])
    }

    pub(super) async fn return_command(
        &self,
        source: CommandSource<'_>,
        level: u8,
        command: &Builtin,
        args: &[String],
    ) -> Result<Vec<String>> {
        let back = match args {
            [word] if word == "fail" => Outcome::Failed,
            [word, rest @ ..] if word == "run" && !rest.is_empty() => {
                let run = Box::pin(self.run_words(source, level, rest));
                let (answer, result, _) = collect(true, run).await;
                match answer {
                    Ok(_) => result,
                    Err(error) if crate::managed_tasks::is_cancelled(error.as_ref()) => {
                        return Err(error);
                    }
                    Err(_) => Outcome::Failed,
                }
            }
            [value] => Outcome::Done(
                value
                    .parse()
                    .map_err(|_| format!("Invalid integer '{value}'"))?,
            ),
            _ => return usage(command),
        };
        returned(back);
        match back {
            Outcome::Done(value) => outcome(value),
            Outcome::Failed => failed(),
        }
        Ok(Vec::new())
    }

    pub(super) fn schedule_command(
        &self,
        command: &Builtin,
        args: &[String],
    ) -> Result<Vec<String>> {
        match args {
            [action, name, time, mode @ ..] if action == "function" && mode.len() < 2 => {
                let append = match mode.first().map(String::as_str) {
                    None | Some("replace") => false,
                    Some("append") => true,
                    _ => return usage(command),
                };
                let wait = ticks(time)?;
                if wait == 0 {
                    return Err("Can't schedule for current tick".into());
                }
                if self.library()?.resolve(name).is_empty() {
                    return Err(format!("Unknown function {name}").into());
                }
                let function = match name.strip_prefix('#') {
                    Some(tag) => format!("#{}", namespaced(tag)),
                    None => namespaced(name),
                };
                let mut ledger = self.ledger()?;
                if !append {
                    ledger.planned.retain(|plan| plan.function != function);
                }
                if ledger.planned.len() >= MAX_COMMANDS {
                    return Err("Too many functions are scheduled".into());
                }
                let shown = format!("Scheduled function '{function}' in {wait} tick(s)");
                ledger.planned.push(Planned {
                    ticks: wait,
                    function,
                });
                ledger.mark();
                Ok(vec![shown])
            }
            [action, name] if action == "clear" => {
                let function = match name.strip_prefix('#') {
                    Some(tag) => format!("#{}", namespaced(tag)),
                    None => namespaced(name),
                };
                let mut ledger = self.ledger()?;
                let before = ledger.planned.len();
                ledger.planned.retain(|plan| plan.function != function);
                let count = before - ledger.planned.len();
                if count == 0 {
                    return Err(format!("There are no schedules with id {function}").into());
                }
                ledger.mark();
                outcome(count);
                Ok(vec![format!(
                    "Removed {count} schedule(s) with id {function}"
                )])
            }
            _ => usage(command),
        }
    }

    pub(super) async fn pack_command(
        &self,
        command: &Builtin,
        args: &[String],
    ) -> Result<Vec<String>> {
        match args {
            [action, rest @ ..] if action == "list" && rest.len() < 2 => {
                let library = self.library()?;
                let list = |wanted: bool| {
                    let packs: Vec<_> = library
                        .packs
                        .iter()
                        .filter(|(_, on)| **on == wanted)
                        .map(|(name, _)| format!("[{name}]"))
                        .collect();
                    let kind = if wanted { "enabled" } else { "available" };
                    match packs.len() {
                        0 => format!("There are no data packs {kind}"),
                        count => {
                            format!(
                                "There are {count} data pack(s) {kind}: {}",
                                packs.join(", ")
                            )
                        }
                    }
                };
                match rest.first().map(String::as_str) {
                    None => Ok(vec![list(true), list(false)]),
                    Some("enabled") => Ok(vec![list(true)]),
                    Some("available") => Ok(vec![list(false)]),
                    _ => usage(command),
                }
            }
            [action, name] if matches!(action.as_str(), "enable" | "disable") => {
                let name = name.trim_matches('"');
                let on = action == "enable";
                match self.library()?.packs.get(name) {
                    None => return Err(format!("Unknown data pack '{name}'").into()),
                    Some(now) if *now == on => {
                        return Err(format!("Pack '{name}' is already {action}d").into());
                    }
                    Some(_) => {}
                }
                {
                    let mut ledger = self.ledger()?;
                    if on {
                        ledger.disabled.remove(name);
                    } else {
                        ledger.disabled.insert(name.to_owned());
                    }
                    ledger.mark();
                }
                self.load_packs().await?;
                let verb = if on { "Enabling" } else { "Disabling" };
                Ok(vec![format!("{verb} data pack [{name}]")])
            }
            _ => usage(command),
        }
    }

    pub(super) async fn reload_command(&self) -> Result<Vec<String>> {
        self.load_packs().await?;
        let count = self.library()?.functions.len();
        Ok(vec![format!(
            "Reloaded the data packs: {count} function(s)"
        )])
    }

    pub(super) fn random_command(
        &self,
        source: CommandSource<'_>,
        command: &Builtin,
        level: u8,
        args: &[String],
    ) -> Result<Vec<String>> {
        let sequenced = matches!(args, [_, _, _, ..]) || args.first().is_some_and(|a| a == "reset");
        if sequenced && level < LEVEL {
            return denied();
        }
        let seed = self.world.as_ref().map_or(0, |world| world.seed);
        let roll = match args {
            [action, name, rest @ ..] if action == "reset" && rest.len() < 2 => {
                let seed = match rest.first() {
                    Some(seed) => seed.parse::<i64>()? as u64,
                    None => seed,
                };
                let mut ledger = self.ledger()?;
                let count = if name == "*" {
                    std::mem::take(&mut ledger.sequences).len()
                } else {
                    let name = namespaced(name);
                    let start = sequence_start(seed, &name);
                    ledger.sequences.insert(name, start);
                    1
                };
                ledger.mark();
                outcome(count);
                return Ok(vec![format!("Reset {count} random sequence(s)")]);
            }
            [action, range, name @ ..]
                if matches!(action.as_str(), "value" | "roll") && name.len() < 2 =>
            {
                let [min, max] = whole_range(range)?;
                let size = i64::from(max) - i64::from(min) + 1;
                if !(2..=i64::from(i32::MAX)).contains(&size) {
                    return Err("The range must hold 2 to 2147483647 values".into());
                }
                let roll = match name.first() {
                    None => chance(),
                    Some(name) => {
                        let name = namespaced(name);
                        let start = sequence_start(seed, &name);
                        let mut ledger = self.ledger()?;
                        ledger.mark();
                        next(ledger.sequences.entry(name).or_insert(start))
                    }
                };
                let value = i64::from(min) + below(roll, size as u64) as i64;
                (action == "roll", i32::try_from(value)?, min, max)
            }
            _ => return usage(command),
        };
        let (public, value, min, max) = roll;
        outcome(value);
        if public {
            let name = self.source_label(source);
            self.broadcast_chat(&format!("{name} rolled {value} (from {min} to {max})"))?;
            return Ok(Vec::new());
        }
        Ok(vec![format!("Randomized value: {value}")])
    }

    pub(super) fn stopwatch_command(
        &self,
        command: &Builtin,
        args: &[String],
    ) -> Result<Vec<String>> {
        let [action, id, rest @ ..] = args else {
            return usage(command);
        };
        let id = namespaced(id);
        let mut ledger = self.ledger()?;
        let missing = || format!("Stopwatch '{id}' does not exist");
        let line = match (action.as_str(), rest) {
            ("create", []) => {
                if ledger.watches.contains_key(&id) {
                    return Err(format!("Stopwatch '{id}' already exists").into());
                }
                ledger.watches.insert(id.clone(), Watch::new());
                format!("Created stopwatch '{id}'")
            }
            ("restart", []) => {
                *ledger.watches.get_mut(&id).ok_or_else(missing)? = Watch::new();
                format!("Restarted stopwatch '{id}'")
            }
            ("remove", []) => {
                ledger.watches.remove(&id).ok_or_else(missing)?;
                format!("Removed stopwatch '{id}'")
            }
            ("query", rest) if rest.len() < 2 => {
                let scale = match rest.first() {
                    Some(scale) => scale.parse::<f64>()?,
                    None => 1.0,
                };
                let seconds = ledger.watches.get(&id).ok_or_else(missing)?.seconds();
                outcome((seconds * scale) as i32);
                return Ok(vec![format!(
                    "Stopwatch '{id}' has been running for {seconds:.3} second(s)"
                )]);
            }
            _ => return usage(command),
        };
        ledger.mark();
        Ok(vec![line])
    }

    pub(super) async fn transfer_command(
        &self,
        source: CommandSource<'_>,
        command: &Builtin,
        args: &[String],
    ) -> Result<Vec<String>> {
        let (host, rest) = match args {
            [host, rest @ ..] if rest.len() < 3 => (host, rest),
            _ => return usage(command),
        };
        let port = match rest.first() {
            Some(port) => port
                .parse::<u16>()
                .ok()
                .filter(|port| *port > 0)
                .ok_or_else(|| format!("Invalid port '{port}'"))?,
            None => 25565,
        };
        let players = match rest.get(1) {
            Some(players) => self.select_players(source, players).await?,
            None => vec![self.source_player(source)?],
        };
        if host.len() > 255 {
            return Err("The host name is too long".into());
        }
        let mut packet = vec![];
        put_varint(132, &mut packet);
        put_string(host, &mut packet);
        put_varint(i32::from(port), &mut packet);
        let packet = bytes::Bytes::from(packet);
        for player in &players {
            self.players.send_to(player.uuid, packet.clone())?;
        }
        outcome(players.len());
        let whom = match players.as_slice() {
            [player] => player.name.clone(),
            players => format!("{} players", players.len()),
        };
        Ok(vec![format!("Transferring {whom} to {host}:{port}")])
    }

    pub(super) fn idle_command(&self, command: &Builtin, args: &[String]) -> Result<Vec<String>> {
        let [minutes] = args else {
            return usage(command);
        };
        let minutes = minutes
            .parse::<u32>()
            .ok()
            .filter(|minutes| *minutes <= 1_000_000)
            .ok_or("Expected the minutes as a whole number")?;
        {
            // The same lock as for the other settings in this file.
            let access = self.access.lock().map_err(|_| "Access lock poisoned")?;
            let path = access.directory().join("server.properties");
            crate::config::set_property(&path, "player-idle-timeout", &minutes.to_string())?;
        }
        self.memory.idle.store(minutes, Relaxed);
        outcome(minutes);
        Ok(vec![if minutes == 0 {
            "The player idle timeout is now disabled".into()
        } else {
            format!("The player idle timeout is now {minutes} minute(s)")
        }])
    }

    /// Names that the client can complete.
    pub(super) fn known_functions(&self) -> Vec<String> {
        self.library()
            .map(|library| library.functions.keys().cloned().collect())
            .unwrap_or_default()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn times_have_units() {
        for (text, wanted) in [("7", 7), ("7t", 7), ("1.5s", 30), ("2d", 48_000), ("0", 0)] {
            assert_eq!(ticks(text).unwrap(), wanted);
        }
        for wrong in ["", "s", "-1", "1h", "NaN"] {
            assert!(ticks(wrong).is_err(), "{wrong}");
        }
    }

    #[test]
    fn rolls_reach_every_value() {
        let mut seen = [0; 6];
        for _ in 0..6000 {
            seen[below(chance(), 6) as usize] += 1;
        }
        assert!(
            seen.iter().all(|count| (700..1300).contains(count)),
            "{seen:?}"
        );
        let (mut a, mut b) = (sequence_start(1, "x:a"), sequence_start(1, "x:a"));
        assert_eq!(next(&mut a), next(&mut b));
        assert_ne!(sequence_start(1, "x:a"), sequence_start(2, "x:a"));
        assert_ne!(sequence_start(1, "x:a"), sequence_start(1, "x:b"));
    }
}
