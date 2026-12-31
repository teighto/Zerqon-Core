//! /execute: other commands for others, elsewhere, and only under conditions.
use super::{
    select::{Entity, Frame, block_place, eye_height, look, place, rotation, whole_range, within},
    *,
};
use crate::nbt::Nbt;
use crate::runtime::rules::Rule;
use std::cell::Cell;
use zerqon_entities::Leash;

/// The most copies that one command may split into.
const MAX_FORKS: usize = 10_000;
const MAX_DEPTH: u32 = 32;

#[derive(Clone, Copy, Debug, PartialEq)]
pub(super) enum Outcome {
    Failed,
    Done(i32),
}

tokio::task_local! {
    static OUTCOME: Cell<Outcome>;
    /// Somebody waits for the number, so functions cannot run later.
    static WANTED: bool;
    /// What `/return` gave to the function that runs.
    static RETURNED: Cell<Option<Outcome>>;
    static DEPTH: u32;
}

/// The number that `/execute store result` gets.
pub(super) fn outcome(count: impl TryInto<i32>) {
    let _ = OUTCOME.try_with(|cell| {
        cell.set(Outcome::Done(count.try_into().unwrap_or(i32::MAX)));
    });
}

/// Runs a command and tells its number and whether `/return` ended the function.
pub(super) async fn collect<T>(
    wanted: bool,
    work: impl Future<Output = T>,
) -> (T, Outcome, Option<Outcome>) {
    let work = async {
        let answer = work.await;
        (answer, OUTCOME.with(Cell::get), RETURNED.with(Cell::get))
    };
    let work = OUTCOME.scope(Cell::new(Outcome::Done(1)), work);
    WANTED
        .scope(wanted, RETURNED.scope(Cell::new(None), work))
        .await
}

pub(super) fn wanted() -> bool {
    WANTED.try_with(|wanted| *wanted).unwrap_or(false)
}

/// Ends the function that runs this command.
pub(super) fn returned(back: Outcome) {
    let _ = RETURNED.try_with(|cell| cell.set(Some(back)));
}

/// The command only answered why it did nothing.
pub(super) fn failed() {
    let _ = OUTCOME.try_with(|cell| cell.set(Outcome::Failed));
}

pub(super) use crate::packets::commands::words;

/// Where `/execute store` puts a number.
#[derive(Clone)]
enum Place {
    Score(Vec<String>, String),
    Bar(String, bool),
    /// The type and the scale come last.
    Data(super::data::Target, crate::nbt_path::NbtPath, String, f64),
}

#[derive(Clone)]
struct Store {
    success: bool,
    place: Place,
}

#[derive(Clone)]
struct Branch {
    frame: Frame,
    stores: Vec<Store>,
}

/// The first `count` words, or why there are not enough.
fn take<'a>(args: &mut &'a [String], count: usize) -> Result<&'a [String]> {
    let Some((first, rest)) = args.split_at_checked(count) else {
        return Err("Unknown or incomplete command".into());
    };
    *args = rest;
    Ok(first)
}

fn anchor(entity: &Entity, name: &str) -> Result<[f64; 3]> {
    let [x, y, z] = entity.xyz;
    match name {
        "feet" => Ok([x, y, z]),
        "eyes" => Ok([x, y + eye_height(entity), z]),
        _ => Err(format!("Invalid entity anchor position '{name}'").into()),
    }
}

fn eyes(frame: &Frame) -> [f64; 3] {
    let mut from = frame.xyz;
    if frame.eyes {
        from[1] += frame.entity.as_ref().map_or(0.0, eye_height);
    }
    from
}

impl State {
    pub(super) async fn execute_command(
        &self,
        source: CommandSource<'_>,
        level: u8,
        args: &[String],
    ) -> Result<Vec<String>> {
        let depth = DEPTH.try_with(|depth| *depth).unwrap_or(0);
        if depth >= MAX_DEPTH {
            return Err("Commands are nested too deeply".into());
        }
        DEPTH
            .scope(depth + 1, self.execute(source, level, args))
            .await
    }

    async fn execute(
        &self,
        source: CommandSource<'_>,
        level: u8,
        mut args: &[String],
    ) -> Result<Vec<String>> {
        let mut branches = vec![Branch {
            frame: self.frame(source)?,
            stores: Vec::new(),
        }];
        // The number of a condition that ends the command.
        let mut tested = None;
        while !args.is_empty() {
            let word = take(&mut args, 1)?[0].as_str();
            if word == "run" {
                if args.is_empty() {
                    return Err("Unknown or incomplete command".into());
                }
                return self.run_branches(source, level, branches, args).await;
            }
            tested = None;
            if matches!(word, "if" | "unless") {
                let (kept, count) = self.conditions(source, branches, &mut args, word).await?;
                branches = kept;
                tested = Some(count);
            } else {
                branches = self.fork(source, branches, word, &mut args).await?;
            }
            let most = self.players.rules.get(Rule::ForkLimit);
            if branches.len() > usize::try_from(most)?.min(MAX_FORKS) {
                return Err(format!("Maximum context fork count of {most} reached").into());
            }
        }
        let Some(count) = tested else {
            return Err("Unknown or incomplete command".into());
        };
        if branches.is_empty() {
            return Err("Test failed".into());
        }
        for branch in &branches {
            self.store(branch, Outcome::Done(count)).await?;
        }
        outcome(count);
        Ok(vec![format!("Test passed, count: {count}")])
    }

    /// `as`, `at`, `positioned` and the others that change the branches.
    async fn fork(
        &self,
        source: CommandSource<'_>,
        branches: Vec<Branch>,
        word: &str,
        args: &mut &[String],
    ) -> Result<Vec<Branch>> {
        let first = take(args, 1)?[0].as_str();
        let rest: &[String] = match (word, first) {
            ("as" | "at" | "align" | "anchored" | "in" | "on" | "summon", _) => &[],
            ("positioned" | "rotated", "as") | ("positioned", "over") => take(args, 1)?,
            ("positioned", _) | ("facing", "entity") => take(args, 2)?,
            ("rotated", _) => take(args, 1)?,
            ("facing", _) => take(args, 2)?,
            ("store", "result" | "success") => {
                let kind = args.first().map_or("", String::as_str);
                let count = match kind {
                    "score" | "bossbar" => 3,
                    kind => super::data::width(kind)? + 3,
                };
                take(args, count)?
            }
            _ => return Err(format!("Incorrect argument for command: {word} {first}").into()),
        };
        let joined: Vec<String> = std::iter::once(first.to_owned())
            .chain(rest.iter().cloned())
            .collect();
        let mut out = Vec::new();
        for mut branch in branches {
            let frame = branch.frame.clone();
            let find = |text: &str| {
                let text = text.to_owned();
                let frame = frame.clone();
                async move { within(frame, self.find_entities(source, &text)).await }
            };
            let mut push = |frame: Frame| {
                out.push(Branch {
                    frame,
                    stores: branch.stores.clone(),
                });
            };
            match (word, first) {
                ("as", target) => {
                    for entity in find(target).await? {
                        push(Frame {
                            entity: Some(entity),
                            ..frame.clone()
                        });
                    }
                }
                ("at", target) => {
                    for entity in find(target).await? {
                        push(Frame {
                            dimension: entity.dimension,
                            xyz: entity.xyz,
                            yaw: entity.yaw,
                            pitch: entity.pitch,
                            ..frame.clone()
                        });
                    }
                }
                ("positioned", "as") => {
                    for entity in find(&rest[0]).await? {
                        push(Frame {
                            xyz: entity.xyz,
                            ..frame.clone()
                        });
                    }
                }
                ("positioned", "over") => {
                    let xyz = self.surface(&frame, &rest[0]).await?;
                    push(Frame {
                        xyz,
                        ..frame.clone()
                    });
                }
                ("positioned", _) => push(Frame {
                    xyz: place(&frame, &joined)?,
                    eyes: false,
                    ..frame.clone()
                }),
                ("rotated", "as") => {
                    for entity in find(&rest[0]).await? {
                        push(Frame {
                            yaw: entity.yaw,
                            pitch: entity.pitch,
                            ..frame.clone()
                        });
                    }
                }
                ("rotated", _) => {
                    let [yaw, pitch] = rotation(&frame, &joined)?;
                    push(Frame {
                        yaw,
                        pitch,
                        ..frame.clone()
                    });
                }
                ("facing", "entity") => {
                    for entity in find(&rest[0]).await? {
                        let [yaw, pitch] = look(eyes(&frame), anchor(&entity, &rest[1])?);
                        push(Frame {
                            yaw,
                            pitch,
                            ..frame.clone()
                        });
                    }
                }
                ("facing", _) => {
                    let [yaw, pitch] = look(eyes(&frame), place(&frame, &joined)?);
                    push(Frame {
                        yaw,
                        pitch,
                        ..frame.clone()
                    });
                }
                ("align", axes) => {
                    let mut xyz = frame.xyz;
                    if axes.is_empty() || axes.len() > 3 {
                        return Err(
                            "Invalid swizzle, expected combination of 'x', 'y' and 'z'".into()
                        );
                    }
                    for axis in axes.chars() {
                        let axis = "xyz"
                            .find(axis)
                            .ok_or("Invalid swizzle, expected combination of 'x', 'y' and 'z'")?;
                        xyz[axis] = xyz[axis].floor();
                    }
                    push(Frame {
                        xyz,
                        ..frame.clone()
                    });
                }
                ("anchored", name @ ("eyes" | "feet")) => push(Frame {
                    eyes: name == "eyes",
                    ..frame.clone()
                }),
                ("anchored", name) => {
                    return Err(format!("Invalid entity anchor position '{name}'").into());
                }
                ("in", name) => {
                    let to = super::blocks::dimension(name)?;
                    let scale = |dimension| {
                        if dimension == Dimension::Nether {
                            8.0
                        } else {
                            1.0
                        }
                    };
                    let factor = scale(frame.dimension) / scale(to);
                    let [x, y, z] = frame.xyz;
                    push(Frame {
                        dimension: to,
                        xyz: [x * factor, y, z * factor],
                        ..frame.clone()
                    });
                }
                ("on", "leasher") => {
                    let led = frame.entity.as_ref();
                    let holder = match self.mobs_in(frame.dimension).zip(led) {
                        Some((mobs, led)) => mobs.leasher(led.id)?,
                        None => None,
                    };
                    if let Some(Leash::Player(uuid) | Leash::Mob(uuid)) = holder {
                        for entity in find(&uuid.to_string()).await? {
                            push(Frame {
                                entity: Some(entity),
                                ..frame.clone()
                            });
                        }
                    }
                }
                // The other relations are not known to commands yet.
                (
                    "on",
                    "attacker" | "controller" | "origin" | "owner" | "passengers" | "target"
                    | "vehicle",
                ) => {}
                ("summon", kind) => {
                    let entity = self.summon_at(kind, frame.dimension, frame.xyz).await?;
                    push(Frame {
                        entity: Some(entity),
                        ..frame.clone()
                    });
                }
                ("store", how) => {
                    let place = match rest {
                        [kind, target, objective] if kind == "score" => {
                            self.board()?.objective(objective)?;
                            let holders =
                                within(frame.clone(), self.holders(source, target)).await?;
                            Place::Score(holders, objective.clone())
                        }
                        [kind, id, field] if kind == "bossbar" => {
                            let id = super::select::namespaced(id);
                            if !self.board()?.bars.contains_key(&id) {
                                return Err(format!("No bossbar exists with the ID '{id}'").into());
                            }
                            match field.as_str() {
                                "value" => Place::Bar(id, false),
                                "max" => Place::Bar(id, true),
                                _ => return Err("Expected value or max".into()),
                            }
                        }
                        [target @ .., path, kind, scale] => {
                            if !matches!(
                                kind.as_str(),
                                "byte" | "short" | "int" | "long" | "float" | "double"
                            ) {
                                return Err(format!("Unknown number type '{kind}'").into());
                            }
                            let find = self.target_at(source, &frame, target);
                            Place::Data(
                                within(frame.clone(), find).await?,
                                crate::nbt_path::NbtPath::parse(path)?,
                                kind.clone(),
                                scale
                                    .parse()
                                    .ok()
                                    .filter(|scale: &f64| scale.is_finite())
                                    .ok_or("Expected a number")?,
                            )
                        }
                        _ => return Err("Unknown or incomplete command".into()),
                    };
                    branch.stores.push(Store {
                        success: how == "success",
                        place,
                    });
                    out.push(branch);
                }
                _ => return Err(format!("Incorrect argument for command: {word} {first}").into()),
            }
        }
        Ok(out)
    }

    /// Keeps the branches where the condition holds. The number is what it counted.
    async fn conditions(
        &self,
        source: CommandSource<'_>,
        branches: Vec<Branch>,
        args: &mut &[String],
        word: &str,
    ) -> Result<(Vec<Branch>, i32)> {
        let kind = take(args, 1)?[0].as_str();
        let count = match kind {
            "block" | "biome" => 4,
            "blocks" => 10,
            "entity" | "dimension" => 1,
            "loaded" => 3,
            "function" => 1,
            "stopwatch" => 2,
            "data" => super::data::width(args.first().map_or("", String::as_str))? + 1,
            "items" => super::data::width(args.first().map_or("", String::as_str))? + 2,
            "score" => {
                if args.get(2).is_some_and(|word| word == "matches") {
                    4
                } else {
                    5
                }
            }
            _ => {
                return Err(format!("This server does not know the condition '{kind}' yet").into());
            }
        };
        let test = take(args, count)?;
        let mut kept = Vec::new();
        let mut total = 0_i32;
        for branch in branches {
            let frame = branch.frame.clone();
            let found = within(frame.clone(), self.condition(source, &frame, kind, test)).await?;
            let holds = found > 0;
            if holds == (word == "if") {
                total = total.saturating_add(if holds { found } else { 1 });
                kept.push(branch);
            }
        }
        Ok((kept, total))
    }

    async fn condition(
        &self,
        source: CommandSource<'_>,
        frame: &Frame,
        kind: &str,
        test: &[String],
    ) -> Result<i32> {
        let world = self.world_in(frame.dimension).ok_or("World unavailable")?;
        Ok(match kind {
            "block" => {
                let at = block_place(frame, &test[..3])?;
                let wanted = self.block_test(&test[3])?;
                let blocks = self.blocks.as_ref().ok_or("Blocks are unavailable")?;
                if !frame.dimension.contains_y(at[1]) {
                    return Ok(0);
                }
                let found = world.read_blocks(vec![at]).await?;
                i32::from(
                    found
                        .first()
                        .is_some_and(|state| wanted.holds(blocks, *state)),
                )
            }
            "blocks" => {
                let masked = match test[9].as_str() {
                    "all" => false,
                    "masked" => true,
                    _ => return Err("Expected all or masked".into()),
                };
                self.compare_areas(frame, &test[..9], masked)
                    .await?
                    // An empty area is alike, which still has to count as true.
                    .map_or(0, |count| i32::try_from(count.max(1)).unwrap_or(i32::MAX))
            }
            "entity" => self.find_entities(source, &test[0]).await?.len() as i32,
            "function" => i32::from(self.function_holds(source, &test[0]).await?),
            "data" => self.data_count(source, test).await?,
            "items" => self.item_count(source, test).await?,
            "stopwatch" => {
                let id = super::select::namespaced(&test[0]);
                let seconds = self.ledger()?.watches.get(&id).map(|watch| watch.seconds());
                let seconds = seconds.ok_or_else(|| format!("Stopwatch '{id}' does not exist"))?;
                i32::from(super::select::in_range(&test[1], seconds)?)
            }
            "dimension" => i32::from(super::blocks::dimension(&test[0])? == frame.dimension),
            "loaded" => {
                let [x, _, z] = block_place(frame, test)?;
                let at = (x.div_euclid(16), z.div_euclid(16));
                let chunks = world.cached_chunks()?;
                i32::from(chunks.iter().any(|chunk| (chunk.x, chunk.z) == at))
            }
            "biome" => {
                let at = block_place(frame, &test[..3])?;
                let tag = test[3].starts_with('#');
                let wanted = super::select::namespaced(test[3].trim_start_matches('#'));
                let data = self.data.as_ref().ok_or("Biomes are unavailable")?;
                let biome = data.biome_name(world.biome_in(at)).unwrap_or_default();
                i32::from(data.is_biome(biome, &wanted, tag))
            }
            _ => {
                let owner = |holders: Vec<String>| -> Result<String> {
                    match <[String; 1]>::try_from(holders) {
                        Ok([owner]) => Ok(owner),
                        Err(_) => Err("Only one entity is allowed".into()),
                    }
                };
                let left = owner(self.holders(source, &test[0]).await?)?;
                if test[2] == "matches" {
                    let [min, max] = whole_range(&test[3])?;
                    let board = self.board()?;
                    board.objective(&test[1])?;
                    let score = board.score(&left, &test[1]);
                    return Ok(i32::from(
                        score.is_some_and(|score| (min..=max).contains(&score)),
                    ));
                }
                let right = owner(self.holders(source, &test[3]).await?)?;
                let board = self.board()?;
                board.objective(&test[1])?;
                board.objective(&test[4])?;
                let (Some(a), Some(b)) =
                    (board.score(&left, &test[1]), board.score(&right, &test[4]))
                else {
                    return Ok(0);
                };
                i32::from(match test[2].as_str() {
                    "=" => a == b,
                    "<" => a < b,
                    "<=" => a <= b,
                    ">" => a > b,
                    ">=" => a >= b,
                    other => return Err(format!("Invalid operation '{other}'").into()),
                })
            }
        })
    }

    async fn run_branches(
        &self,
        source: CommandSource<'_>,
        level: u8,
        branches: Vec<Branch>,
        words: &[String],
    ) -> Result<Vec<String>> {
        let single = branches.len() == 1;
        let mut lines = Vec::new();
        let mut total = 0_i32;
        let mut any = false;
        for branch in branches {
            let acting = branch.frame.entity.clone().filter(Entity::is_player);
            let source = match &acting {
                Some(player) => CommandSource::Player {
                    uuid: player.uuid,
                    session_id: player.id,
                    name: &player.name,
                },
                None => source,
            };
            let work = async {
                let answer = Box::pin(self.run_words(source, level, words)).await;
                (answer, OUTCOME.with(Cell::get))
            };
            let needed = wanted() || !branch.stores.is_empty();
            let work = WANTED.scope(needed, OUTCOME.scope(Cell::new(Outcome::Done(1)), work));
            let (answer, mut result) = within(branch.frame.clone(), work).await;
            match answer {
                Ok(found) => lines.extend(found),
                Err(error) => {
                    result = Outcome::Failed;
                    if single && branch.stores.is_empty() {
                        return Err(error);
                    }
                    if crate::managed_tasks::is_cancelled(error.as_ref()) {
                        return Err(error);
                    }
                }
            }
            if let Outcome::Done(count) = result {
                any = true;
                total = total.saturating_add(count);
            }
            self.store(&branch, result).await?;
            // `/return` also ends the other branches.
            if RETURNED
                .try_with(|back| back.get().is_some())
                .unwrap_or(false)
            {
                break;
            }
        }
        if any {
            outcome(total);
        } else {
            failed();
        }
        Ok(lines)
    }

    async fn store(&self, branch: &Branch, result: Outcome) -> Result<()> {
        for store in &branch.stores {
            let value = match result {
                Outcome::Failed => 0,
                Outcome::Done(_) if store.success => 1,
                Outcome::Done(count) => count,
            };
            match &store.place {
                Place::Score(holders, objective) => self.change_board(|board| {
                    for holder in holders {
                        board.edit_score(holder, objective, |score| score.value = value)?;
                    }
                    Ok(())
                })?,
                Place::Bar(id, max) => self.store_bar(id, *max, value)?,
                Place::Data(target, path, kind, scale) => {
                    let value = f64::from(value) * scale;
                    let value = match kind.as_str() {
                        "byte" => Nbt::Byte(value.floor() as i64 as i8),
                        "short" => Nbt::Short(value.floor() as i64 as i16),
                        "int" => Nbt::Int(value.floor() as i32),
                        "long" => Nbt::Long(value.floor() as i64),
                        "float" => Nbt::Float(value as f32),
                        _ => Nbt::Double(value),
                    };
                    self.data_store(target, path, value).await?;
                }
            }
        }
        Ok(())
    }

    /// The top of the column, as the named heightmap counts it.
    async fn surface(&self, frame: &Frame, map: &str) -> Result<[f64; 3]> {
        let solid = match map {
            "world_surface" => false,
            "motion_blocking" | "motion_blocking_no_leaves" | "ocean_floor" => true,
            _ => return Err(format!("Unknown heightmap '{map}'").into()),
        };
        let blocks = self.blocks.as_ref().ok_or("Blocks are unavailable")?;
        let world = self.world_in(frame.dimension).ok_or("World unavailable")?;
        let [x, z] = [frame.xyz[0], frame.xyz[2]].map(|axis| axis.floor() as i32);
        let chunk = world.chunk(x.div_euclid(16), z.div_euclid(16)).await?;
        let (local_x, local_z) = (x.rem_euclid(16) as u8, z.rem_euclid(16) as u8);
        let low = frame.dimension.min_y();
        let high = low + frame.dimension.height() as i32;
        let counts = |y: i32| {
            let Some(block) = chunk
                .get_block(local_x, y, local_z)
                .and_then(|state| blocks.state(zerqon_blocks::StateId(state)).ok())
            else {
                return false;
            };
            let key = block.key();
            if !solid {
                return !matches!(
                    key,
                    "minecraft:air" | "minecraft:cave_air" | "minecraft:void_air"
                );
            }
            let fluid = matches!(key, "minecraft:water" | "minecraft:lava");
            if map == "motion_blocking_no_leaves" && key.ends_with("_leaves") {
                return false;
            }
            block.collision().is_ok_and(|boxes| !boxes.is_empty()) || fluid && map != "ocean_floor"
        };
        let top = (low..high)
            .rev()
            .find(|y| counts(*y))
            .map_or(low, |y| y + 1);
        Ok([frame.xyz[0], f64::from(top), frame.xyz[2]])
    }
}

#[test]
fn brackets_keep_words_together() {
    assert_eq!(words("  a  b "), ["a", "b"]);
    assert_eq!(
        words(r#"tp @e[type = pig, name="a ] b"] ~ ~ ~"#),
        ["tp", r#"@e[type = pig, name="a ] b"]"#, "~", "~", "~"]
    );
    assert_eq!(words(r#"tellraw @a {"text": "a b"}"#).len(), 3);
    // Ordinary talk has brackets and apostrophes as well.
    assert_eq!(
        words("say it's [not closed"),
        ["say", "it's", "[not", "closed"]
    );
    assert_eq!(words("say :] a ] b"), ["say", ":]", "a", "]", "b"]);
}
