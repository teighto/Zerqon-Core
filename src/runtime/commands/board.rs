//! /scoreboard, /team, /tag, /trigger, /teammsg and /bossbar.
use super::{
    select::{Entity, namespaced},
    *,
};
use crate::{
    boss_bars::Bar,
    packets, rich_text,
    scoreboard::{self, Board, COLORS, COUNTED, MEASURED},
};
use bytes::Bytes;
use serde_json::{Value, json};
use std::collections::BTreeSet;
use uuid::Uuid;

const VISIBILITY: [&str; 4] = ["always", "never", "hideForOtherTeams", "hideForOwnTeam"];
const COLLISION: [&str; 4] = ["always", "never", "pushOtherTeams", "pushOwnTeam"];

fn one(line: String) -> Result<Vec<String>> {
    Ok(vec![line])
}

fn plural(count: usize, one: &str, many: &str) -> String {
    format!("{count} {}", if count == 1 { one } else { many })
}

fn whole(text: &str) -> Result<i32> {
    Ok(text
        .parse()
        .map_err(|_| format!("Invalid integer '{text}'"))?)
}

fn flag(text: &str) -> Result<bool> {
    Ok(text
        .parse()
        .map_err(|_| format!("Invalid boolean, expected 'true' or 'false' but found '{text}'"))?)
}

fn index(names: &[&str], text: &str) -> Result<u8> {
    Ok(names
        .iter()
        .position(|name| *name == text)
        .ok_or_else(|| format!("Expected one of: {}", names.join(", ")))? as u8)
}

/// A name that objectives, teams and tags may have.
fn word(text: &str) -> Result<&str> {
    let fits = |c: char| c.is_ascii_alphanumeric() || matches!(c, '_' | '-' | '.' | '+');
    if text.is_empty() || !text.chars().all(fits) {
        return Err(format!("Invalid name '{text}'").into());
    }
    Ok(text)
}

/// A text component as commands write it. Plain words also work.
pub(super) fn component(raw: &str) -> Result<Value> {
    let value = if raw.starts_with(['{', '[', '"', '\'']) {
        crate::snbt::parse_json(raw)?
    } else {
        Value::String(raw.to_owned())
    };
    rich_text::packet(0, &value)?;
    Ok(value)
}

/// `minecraft.mined:minecraft.stone`; the original also knows short forms.
fn statistic(name: &str) -> bool {
    name.split_once(':').is_some_and(|(kind, value)| {
        let kind = kind.strip_prefix("minecraft.").unwrap_or_default();
        let value = value.strip_prefix("minecraft.").unwrap_or_default();
        match kind {
            "custom" => crate::journal::CUSTOM.contains(&value),
            _ => crate::journal::KINDS.contains(&kind) && !value.is_empty(),
        }
    })
}

fn criterion(name: &str) -> Result<&str> {
    let team = |prefix: &str| {
        name.strip_prefix(prefix)
            .is_some_and(|color| COLORS.contains(&color))
    };
    if matches!(name, "dummy" | "trigger")
        || MEASURED.contains(&name)
        || COUNTED.contains(&name)
        || team("teamkill.")
        || team("killedByTeam.")
        || statistic(name)
    {
        Ok(name)
    } else {
        Err(format!("Unknown criterion '{name}'").into())
    }
}

fn number_format(args: &[String]) -> Result<Option<Value>> {
    Ok(match args {
        [] => None,
        [kind] if kind == "blank" => Some(json!({})),
        [kind, rest @ ..] if kind == "fixed" => Some(json!({"fixed": component(&rest.join(" "))?})),
        [kind, rest @ ..] if kind == "styled" => {
            let style = crate::snbt::parse_json(&rest.join(" "))?;
            if !style.is_object() {
                return Err("Expected a style".into());
            }
            Some(json!({"styled": style}))
        }
        _ => return Err("Expected blank, fixed or styled".into()),
    })
}

fn floor_div(a: i32, b: i32) -> i32 {
    let quotient = a.wrapping_div(b);
    if a.wrapping_rem(b) != 0 && (a < 0) != (b < 0) {
        quotient - 1
    } else {
        quotient
    }
}

/// What `/scoreboard players operation` leaves in both scores.
fn operate(operation: &str, target: i32, source: i32) -> Result<(i32, i32)> {
    let target = match operation {
        "=" => source,
        "+=" => target.wrapping_add(source),
        "-=" => target.wrapping_sub(source),
        "*=" => target.wrapping_mul(source),
        "/=" if source != 0 => floor_div(target, source),
        "%=" if source != 0 => target.wrapping_sub(floor_div(target, source).wrapping_mul(source)),
        "/=" | "%=" => return Err("Cannot divide by zero".into()),
        "<" => target.min(source),
        ">" => target.max(source),
        "><" => return Ok((source, target)),
        _ => return Err("Invalid operation".into()),
    };
    Ok((target, source))
}

impl State {
    pub(in crate::runtime) fn board(&self) -> Result<std::sync::MutexGuard<'_, Board>> {
        self.players.board()
    }

    /// Changes the board and tells everyone who sees it.
    pub(in crate::runtime) fn change_board<T>(
        &self,
        change: impl FnOnce(&mut Board) -> Result<T>,
    ) -> Result<T> {
        // The packets leave in the order of the changes.
        let mut board = self.board()?;
        let result = change(&mut board);
        for packet in board.take_news() {
            self.players.broadcast(packet)?;
        }
        result
    }

    /// Who a score is about: `*`, a selector or any name.
    pub(super) async fn holders(
        &self,
        source: CommandSource<'_>,
        text: &str,
    ) -> Result<Vec<String>> {
        if text == "*" {
            let all: Vec<_> = self.board()?.owners().cloned().collect();
            if all.is_empty() {
                return Err("No relevant score holders could be found".into());
            }
            return Ok(all);
        }
        if text.starts_with('@') {
            let found = self.select_entities(source, text).await?;
            return Ok(found.iter().map(Entity::owner).collect());
        }
        if let Some(player) = self
            .players
            .snapshots()?
            .into_iter()
            .find(|player| player.name.eq_ignore_ascii_case(text))
        {
            return Ok(vec![player.name]);
        }
        Ok(vec![text.to_owned()])
    }

    pub(super) async fn scoreboard_command(
        &self,
        source: CommandSource<'_>,
        command: &Builtin,
        args: &[String],
    ) -> Result<Vec<String>> {
        match args {
            [group, action, rest @ ..] if group == "objectives" => {
                self.objectives_command(command, action, rest)
            }
            [group, action, rest @ ..] if group == "players" => {
                self.scores_command(source, command, action, rest).await
            }
            _ => usage(command),
        }
    }

    fn objectives_command(
        &self,
        command: &Builtin,
        action: &str,
        args: &[String],
    ) -> Result<Vec<String>> {
        match (action, args) {
            ("list", []) => {
                let board = self.board()?;
                let names: Vec<_> = board
                    .objectives()
                    .map(|(_, objective)| format!("[{}]", rich_text::plain(&objective.title)))
                    .collect();
                one(if names.is_empty() {
                    "There are no objectives".into()
                } else {
                    format!(
                        "There are {}: {}",
                        plural(names.len(), "objective", "objectives"),
                        names.join(", ")
                    )
                })
            }
            ("add", [name, kind, title @ ..]) => {
                let name = word(name)?;
                let title = match title {
                    [] => json!(name),
                    _ => component(&title.join(" "))?,
                };
                let shown = rich_text::plain(&title);
                self.change_board(|board| board.add_objective(name, criterion(kind)?, title))?;
                one(format!("Created new objective [{shown}]"))
            }
            ("remove", [name]) => {
                self.change_board(|board| board.remove_objective(name))?;
                one(format!("Removed objective [{name}]"))
            }
            ("setdisplay", [slot, objective @ ..]) if objective.len() < 2 => {
                let id = scoreboard::slot(slot)
                    .ok_or_else(|| format!("Unknown display slot '{slot}'"))?;
                let objective = objective.first().map(String::as_str);
                self.change_board(|board| {
                    if board.slot(id) == objective {
                        return Err(match objective {
                            Some(_) => {
                                "Nothing changed. That display slot is already showing that objective"
                            }
                            None => "Nothing changed. That display slot is already empty",
                        }
                        .into());
                    }
                    board.show(id, objective)
                })?;
                one(match objective {
                    Some(name) => format!("Set display slot {slot} to show objective {name}"),
                    None => format!("Cleared any objectives in display slot {slot}"),
                })
            }
            ("modify", [name, field, rest @ ..]) => {
                let reply = match (field.as_str(), rest) {
                    ("displayname", [_, ..]) => {
                        let title = component(&rest.join(" "))?;
                        let shown = rich_text::plain(&title);
                        self.change_board(|board| {
                            board.edit_objective(name, |objective| objective.title = title)
                        })?;
                        format!("Changed the display name of {name} to [{shown}]")
                    }
                    ("rendertype", [kind]) => {
                        let hearts = index(&["integer", "hearts"], kind)? == 1;
                        self.change_board(|board| {
                            board.edit_objective(name, |objective| objective.hearts = hearts)
                        })?;
                        format!("Changed the render type of objective [{name}]")
                    }
                    ("displayautoupdate", [value]) => {
                        let value = flag(value)?;
                        self.change_board(|board| {
                            board.edit_objective(name, |objective| objective.auto_update = value)
                        })?;
                        format!(
                            "{} display auto-update for objective [{name}]",
                            if value { "Enabled" } else { "Disabled" }
                        )
                    }
                    ("numberformat", rest) => {
                        let format = number_format(rest)?;
                        self.change_board(|board| {
                            board.edit_objective(name, |objective| objective.format = format)
                        })?;
                        format!("Changed number format of objective [{name}]")
                    }
                    _ => return usage(command),
                };
                one(reply)
            }
            _ => usage(command),
        }
    }

    async fn scores_command(
        &self,
        source: CommandSource<'_>,
        command: &Builtin,
        action: &str,
        args: &[String],
    ) -> Result<Vec<String>> {
        let whom = |owners: &[String]| match owners {
            [owner] => owner.clone(),
            _ => format!("{} entities", owners.len()),
        };
        match (action, args) {
            ("list", []) => {
                let board = self.board()?;
                let names: Vec<_> = board.owners().cloned().collect();
                one(if names.is_empty() {
                    "There are no tracked entities".into()
                } else {
                    format!(
                        "There are {}: {}",
                        plural(names.len(), "tracked entity", "tracked entities"),
                        names.join(", ")
                    )
                })
            }
            ("list", [target]) => {
                let owners = self.holders(source, target).await?;
                let [owner] = owners.as_slice() else {
                    return Err("Only one entity is allowed".into());
                };
                let board = self.board()?;
                let lines: Vec<_> = board
                    .scores_of(owner)
                    .map(|(name, score)| format!("[{name}]: {}", score.value))
                    .collect();
                if lines.is_empty() {
                    return one(format!("{owner} has no scores to show"));
                }
                let head = format!("{owner} has {}:", plural(lines.len(), "score", "scores"));
                Ok(std::iter::once(head).chain(lines).collect())
            }
            ("get", [target, objective]) => {
                let owners = self.holders(source, target).await?;
                let [owner] = owners.as_slice() else {
                    return Err("Only one entity is allowed".into());
                };
                let board = self.board()?;
                board.objective(objective)?;
                let score = board.score(owner, objective).ok_or_else(|| {
                    format!("Can't get value of {objective} for {owner}; none is set")
                })?;
                one(format!("{owner} has {score} [{objective}]"))
            }
            ("set" | "add" | "remove", [target, objective, amount]) => {
                let amount = whole(amount)?;
                if action != "set" && amount < 0 {
                    return Err("Integer must not be less than 0".into());
                }
                let owners = self.holders(source, target).await?;
                let last = self.change_board(|board| {
                    writable(board, objective)?;
                    let mut last = 0;
                    for owner in &owners {
                        last = board.edit_score(owner, objective, |score| {
                            score.value = match action {
                                "set" => amount,
                                "add" => score.value.wrapping_add(amount),
                                _ => score.value.wrapping_sub(amount),
                            };
                        })?;
                    }
                    Ok(last)
                })?;
                let whom = whom(&owners);
                let now = if owners.len() == 1 {
                    format!(" (now {last})")
                } else {
                    String::new()
                };
                one(match action {
                    "set" => format!("Set [{objective}] for {whom} to {amount}"),
                    "add" => format!("Added {amount} to [{objective}] for {whom}{now}"),
                    _ => format!("Removed {amount} from [{objective}] for {whom}{now}"),
                })
            }
            ("reset", [target, objective @ ..]) if objective.len() < 2 => {
                let owners = self.holders(source, target).await?;
                let objective = objective.first().map(String::as_str);
                self.change_board(|board| {
                    if let Some(name) = objective {
                        board.objective(name)?;
                    }
                    for owner in &owners {
                        board.reset(owner, objective);
                    }
                    Ok(())
                })?;
                one(match objective {
                    Some(name) => format!("Reset [{name}] for {}", whom(&owners)),
                    None => format!("Reset all scores for {}", whom(&owners)),
                })
            }
            ("enable", [target, objective]) => {
                let owners = self.holders(source, target).await?;
                let count = self.change_board(|board| {
                    if board.objective(objective)?.criterion != "trigger" {
                        return Err("Enable only works on trigger-objectives".into());
                    }
                    let mut count = 0;
                    for owner in &owners {
                        if board
                            .entry(owner, objective)
                            .is_none_or(|score| !score.enabled)
                        {
                            board.edit_score(owner, objective, |score| score.enabled = true)?;
                            board.mark();
                            count += 1;
                        }
                    }
                    Ok(count)
                })?;
                if count == 0 {
                    return Err("Nothing changed. That trigger is already enabled".into());
                }
                one(format!(
                    "Enabled trigger [{objective}] for {}",
                    whom(&owners)
                ))
            }
            ("operation", [targets, to, operation, sources, from]) => {
                let targets = self.holders(source, targets).await?;
                let sources = self.holders(source, sources).await?;
                let last = self.change_board(|board| {
                    writable(board, to)?;
                    board.objective(from)?;
                    let mut last = 0;
                    for target in &targets {
                        for other in &sources {
                            let a = board.score(target, to).unwrap_or(0);
                            let b = board.score(other, from).unwrap_or(0);
                            let (a, swapped) = operate(operation, a, b)?;
                            last = board.edit_score(target, to, |score| score.value = a)?;
                            if operation == "><" {
                                board.edit_score(other, from, |score| score.value = swapped)?;
                            }
                        }
                    }
                    Ok(last)
                })?;
                one(match targets.as_slice() {
                    [target] => format!("Set [{to}] for {target} to {last}"),
                    _ => format!("Updated [{to}] for {} entities", targets.len()),
                })
            }
            ("display", [field, target, objective, rest @ ..]) => {
                let owners = self.holders(source, target).await?;
                let (display, format) = match field.as_str() {
                    "name" if rest.is_empty() => (Some(None), None),
                    "name" => (Some(Some(component(&rest.join(" "))?)), None),
                    "numberformat" => (None, Some(number_format(rest)?)),
                    _ => return usage(command),
                };
                self.change_board(|board| {
                    for owner in &owners {
                        board.edit_score(owner, objective, |score| {
                            if let Some(display) = &display {
                                score.display.clone_from(display);
                            }
                            if let Some(format) = &format {
                                score.format.clone_from(format);
                            }
                        })?;
                    }
                    board.mark();
                    Ok(())
                })?;
                one(format!(
                    "Changed how [{objective}] is shown for {}",
                    whom(&owners)
                ))
            }
            _ => usage(command),
        }
    }

    pub(super) async fn team_command(
        &self,
        source: CommandSource<'_>,
        command: &Builtin,
        args: &[String],
    ) -> Result<Vec<String>> {
        let Some((action, args)) = args.split_first() else {
            return usage(command);
        };
        match (action.as_str(), args) {
            ("list", []) => {
                let board = self.board()?;
                let names: Vec<_> = board
                    .teams()
                    .map(|(_, team)| format!("[{}]", rich_text::plain(&team.title)))
                    .collect();
                one(if names.is_empty() {
                    "There are no teams".into()
                } else {
                    format!(
                        "There are {}: {}",
                        plural(names.len(), "team", "teams"),
                        names.join(", ")
                    )
                })
            }
            ("list", [name]) => {
                let board = self.board()?;
                let members: Vec<_> = board.team(name)?.members.iter().cloned().collect();
                one(if members.is_empty() {
                    format!("There are no members on team [{name}]")
                } else {
                    format!(
                        "Team [{name}] has {}: {}",
                        plural(members.len(), "member", "members"),
                        members.join(", ")
                    )
                })
            }
            ("add", [name, title @ ..]) => {
                let name = word(name)?;
                let title = match title {
                    [] => json!(name),
                    _ => component(&title.join(" "))?,
                };
                let shown = rich_text::plain(&title);
                self.change_board(|board| board.add_team(name, title))?;
                one(format!("Created team [{shown}]"))
            }
            ("remove", [name]) => {
                self.change_board(|board| board.remove_team(name))?;
                one(format!("Removed team [{name}]"))
            }
            ("empty", [name]) => {
                let count = self.change_board(|board| {
                    let members = board.team(name)?.members.clone();
                    if members.is_empty() {
                        return Err("Nothing changed. That team is already empty".into());
                    }
                    for member in &members {
                        board.leave(member)?;
                    }
                    Ok(members.len())
                })?;
                one(format!(
                    "Removed {} from team [{name}]",
                    plural(count, "member", "members")
                ))
            }
            ("join", [name, members @ ..]) if members.len() < 2 => {
                let owners = match members {
                    [] => vec![
                        self.frame(source)?
                            .entity
                            .ok_or("An entity is required to run this command here")?
                            .owner(),
                    ],
                    _ => self.holders(source, &members[0]).await?,
                };
                self.change_board(|board| {
                    owners.iter().try_for_each(|owner| board.join(name, owner))
                })?;
                one(match owners.as_slice() {
                    [owner] => format!("Added {owner} to team [{name}]"),
                    _ => format!("Added {} members to team [{name}]", owners.len()),
                })
            }
            ("leave", [members]) => {
                let owners = self.holders(source, members).await?;
                self.change_board(|board| {
                    for owner in &owners {
                        board.leave(owner)?;
                    }
                    Ok(())
                })?;
                one(match owners.as_slice() {
                    [owner] => format!("Removed {owner} from any team"),
                    _ => format!("Removed {} members from any team", owners.len()),
                })
            }
            ("modify", [name, option, value @ ..]) if !value.is_empty() => {
                let text = value.join(" ");
                let reply = format!("Updated {option} of team [{name}] to {text}");
                match option.as_str() {
                    "displayName" | "prefix" | "suffix" => {
                        let value = component(&text)?;
                        self.change_board(|board| {
                            board.edit_team(name, |team| match option.as_str() {
                                "displayName" => team.title = value,
                                "prefix" => team.prefix = value,
                                _ => team.suffix = value,
                            })
                        })?;
                    }
                    "color" => {
                        let color = match text.as_str() {
                            "reset" => None,
                            _ => Some(index(&COLORS, &text)?),
                        };
                        self.change_board(|board| {
                            board.edit_team(name, |team| team.color = color)
                        })?;
                    }
                    "friendlyFire" | "seeFriendlyInvisibles" => {
                        let value = flag(&text)?;
                        self.change_board(|board| {
                            board.edit_team(name, |team| {
                                if option == "friendlyFire" {
                                    team.friendly_fire = value;
                                } else {
                                    team.see_invisible = value;
                                }
                            })
                        })?;
                    }
                    "nametagVisibility" | "deathMessageVisibility" => {
                        let value = index(&VISIBILITY, &text)?;
                        self.change_board(|board| {
                            board.edit_team(name, |team| {
                                if option == "nametagVisibility" {
                                    team.name_tags = value;
                                } else {
                                    team.death_messages = value;
                                }
                            })
                        })?;
                    }
                    "collisionRule" => {
                        let value = index(&COLLISION, &text)?;
                        self.change_board(|board| {
                            board.edit_team(name, |team| team.collision = value)
                        })?;
                    }
                    _ => return usage(command),
                }
                one(reply)
            }
            _ => usage(command),
        }
    }

    pub(super) async fn tag_command(
        &self,
        source: CommandSource<'_>,
        command: &Builtin,
        args: &[String],
    ) -> Result<Vec<String>> {
        let [target, action, name @ ..] = args else {
            return usage(command);
        };
        let found = self.select_entities(source, target).await?;
        let whom = match found.as_slice() {
            [entity] => entity.name.clone(),
            _ => format!("{} entities", found.len()),
        };
        match (action.as_str(), name) {
            ("list", []) => {
                let board = self.board()?;
                let tags: BTreeSet<_> = found
                    .iter()
                    .filter_map(|entity| board.tags(entity.uuid))
                    .flatten()
                    .cloned()
                    .collect();
                one(if tags.is_empty() {
                    format!("{whom} has no tags")
                } else {
                    let names: Vec<_> = tags.iter().map(String::as_str).collect();
                    format!(
                        "{whom} has {}: {}",
                        plural(tags.len(), "tag", "tags"),
                        names.join(", ")
                    )
                })
            }
            ("add" | "remove", [name]) => {
                let name = word(name)?;
                let add = action == "add";
                let mut board = self.board()?;
                let mut count = 0;
                for entity in &found {
                    count += usize::from(if add {
                        board.add_tag(entity.uuid, entity.is_player(), name)
                    } else {
                        board.remove_tag(entity.uuid, name)
                    });
                }
                if count == 0 {
                    return Err(if add {
                        "Target either already has the tag or has too many tags"
                    } else {
                        "Target does not have this tag"
                    }
                    .into());
                }
                one(if add {
                    format!("Added tag '{name}' to {whom}")
                } else {
                    format!("Removed tag '{name}' from {whom}")
                })
            }
            _ => usage(command),
        }
    }

    pub(super) fn trigger_command(
        &self,
        source: CommandSource<'_>,
        command: &Builtin,
        args: &[String],
    ) -> Result<Vec<String>> {
        let player = self.source_player(source)?;
        let (objective, action, amount) = match args {
            [objective] => (objective, "add", 1),
            [objective, action, amount] if matches!(action.as_str(), "add" | "set") => {
                (objective, action.as_str(), whole(amount)?)
            }
            _ => return usage(command),
        };
        self.change_board(|board| {
            if board.objective(objective)?.criterion != "trigger" {
                return Err("You can only trigger objectives that are 'trigger' type".into());
            }
            if board
                .entry(&player.name, objective)
                .is_none_or(|score| !score.enabled)
            {
                return Err("You cannot trigger this objective yet".into());
            }
            board.edit_score(&player.name, objective, |score| {
                score.enabled = false;
                score.value = if action == "set" {
                    amount
                } else {
                    score.value.wrapping_add(amount)
                };
            })?;
            board.mark();
            Ok(())
        })?;
        one(match (action, args.len()) {
            ("add", 1) => format!("Triggered [{objective}]"),
            ("add", _) => format!("Triggered [{objective}] (added {amount} to value)"),
            _ => format!("Triggered [{objective}] (set value to {amount})"),
        })
    }

    pub(super) fn team_message_command(
        &self,
        source: CommandSource<'_>,
        command: &Builtin,
        args: &[String],
    ) -> Result<Vec<String>> {
        if args.is_empty() {
            return usage(command);
        }
        let sender = self
            .frame(source)?
            .entity
            .ok_or("An entity is required to run this command here")?;
        let message = args.join(" ");
        let board = self.board()?;
        let name = board
            .team_of(&sender.owner())
            .ok_or("You must be on a team to message your team")?;
        let team = board.team(name)?;
        let mut line = json!({
            "translate": "chat.type.team.text",
            "with": [
                {"text": "", "extra": ["[", team.title, "]"]},
                sender.name, message,
            ],
        });
        if let Some(color) = team.color {
            line["with"][0]["color"] = COLORS[usize::from(color & 15)].into();
        }
        let others = Bytes::from(rich_text::system_chat(&line, false)?);
        line["translate"] = "chat.type.team.sent".into();
        let own = Bytes::from(rich_text::system_chat(&line, false)?);
        for player in self.players.snapshots()? {
            if player.uuid == sender.uuid {
                self.players.send_to(player.uuid, own.clone())?;
            } else if team.members.contains(&player.name) {
                self.players.send_to(player.uuid, others.clone())?;
            }
        }
        Ok(Vec::new())
    }

    pub(super) async fn bossbar_command(
        &self,
        source: CommandSource<'_>,
        command: &Builtin,
        args: &[String],
    ) -> Result<Vec<String>> {
        let Some((action, args)) = args.split_first() else {
            return usage(command);
        };
        let missing = |id: &str| format!("No bossbar exists with the ID '{id}'");
        match (action.as_str(), args) {
            ("list", []) => {
                let board = self.board()?;
                let names: Vec<_> = board
                    .bars
                    .values()
                    .map(|bar| format!("[{}]", rich_text::plain(&bar.title)))
                    .collect();
                one(if names.is_empty() {
                    "There are no custom bossbars active".into()
                } else {
                    format!(
                        "There are {} active: {}",
                        plural(names.len(), "custom bossbar", "custom bossbars"),
                        names.join(", ")
                    )
                })
            }
            ("add", [id, title @ ..]) if !title.is_empty() => {
                let title = component(&title.join(" "))?;
                let shown = rich_text::plain(&title);
                let id = namespaced(id);
                let mut board = self.board()?;
                if board.bars.contains_key(&id) {
                    return Err(format!("A bossbar already exists with the ID '{id}'").into());
                }
                board.bars.insert(id, Bar::new(title));
                board.mark();
                one(format!("Created custom bossbar [{shown}]"))
            }
            ("remove", [id]) => {
                let id = namespaced(id);
                let mut board = self.board()?;
                let bar = board.bars.remove(&id).ok_or_else(|| missing(&id))?;
                board.mark();
                for player in &bar.players {
                    self.players.send_to(*player, bar.gone())?;
                }
                one(format!(
                    "Removed custom bossbar [{}]",
                    rich_text::plain(&bar.title)
                ))
            }
            ("get", [id, field]) => {
                let id = namespaced(id);
                let online = self.players.snapshots()?;
                let board = self.board()?;
                let bar = board.bars.get(&id).ok_or_else(|| missing(&id))?;
                let shown = rich_text::plain(&bar.title);
                one(match field.as_str() {
                    "value" => format!("Custom bossbar [{shown}] has a value of {}", bar.value),
                    "max" => format!("Custom bossbar [{shown}] has a maximum of {}", bar.max),
                    "visible" => format!(
                        "Custom bossbar [{shown}] is currently {}",
                        if bar.visible { "shown" } else { "hidden" }
                    ),
                    "players" => {
                        let names: Vec<_> = online
                            .iter()
                            .filter(|player| bar.players.contains(&player.uuid))
                            .map(|player| player.name.as_str())
                            .collect();
                        if names.is_empty() {
                            format!("Custom bossbar [{shown}] has no players currently online")
                        } else {
                            format!(
                                "Custom bossbar [{shown}] has {} currently online: {}",
                                plural(names.len(), "player", "players"),
                                names.join(", ")
                            )
                        }
                    }
                    _ => return usage(command),
                })
            }
            ("set", [id, field, value @ ..]) if field == "players" || !value.is_empty() => {
                let id = namespaced(id);
                let text = value.join(" ");
                let mut players = None;
                if field == "players" {
                    let mut chosen = BTreeSet::new();
                    if !text.is_empty() {
                        let found = self.select_players(source, &text).await?;
                        chosen.extend(found.iter().map(|player| player.uuid));
                    }
                    players = Some(chosen);
                }
                let mut board = self.board()?;
                let before = board.bars.get(&id).ok_or_else(|| missing(&id))?.clone();
                let mut bar = before.clone();
                match field.as_str() {
                    "players" => bar.players = players.unwrap_or_default(),
                    "name" => bar.title = component(&text)?,
                    "color" => bar.color = index(&crate::boss_bars::COLORS, &text)?,
                    "style" => bar.style = index(&crate::boss_bars::STYLES, &text)?,
                    "value" | "max" => {
                        let least = i32::from(field == "max");
                        let number = whole(&text)?;
                        if number < least {
                            return Err(format!("Integer must not be less than {least}").into());
                        }
                        if field == "max" {
                            bar.max = number;
                        } else {
                            bar.value = number;
                        }
                    }
                    "visible" => bar.visible = flag(&text)?,
                    _ => return usage(command),
                }
                self.show_bar(&before, &bar)?;
                let shown = rich_text::plain(&bar.title);
                board.bars.insert(id, bar);
                board.mark();
                one(format!("Custom bossbar [{shown}] has changed its {field}"))
            }
            _ => usage(command),
        }
    }

    /// What the server can complete in a command.
    pub(crate) fn known_names(&self, prefix: &str) -> packets::commands::Known {
        let mut known = packets::commands::Known {
            players: self.players.suggest_names(prefix, 100),
            ..Default::default()
        };
        if let Ok(board) = self.board() {
            known.objectives = board.objectives().map(|(name, _)| name.clone()).collect();
            known.teams = board.teams().map(|(name, _)| name.clone()).collect();
            known.bars = board.bars.keys().cloned().collect();
        }
        known.functions = self.known_functions();
        known.tables = crate::loot::names_of_tables()
            .map(|name| format!("minecraft:{name}"))
            .collect();
        let tree = self.players.journals.tree();
        known.advancements = tree.list.iter().map(|one| one.id.clone()).collect();
        if let Some(inventories) = &self.inventories {
            known.recipes = inventories.crafting().book.names().cloned().collect();
        }
        self.known_structures(&mut known);
        known
    }

    /// What a player who joins has to know about teams, scores and their bars.
    pub(crate) fn board_greeting(&self, uuid: Uuid) -> Result<Vec<Bytes>> {
        let board = self.board()?;
        let mut packets = board.greeting()?;
        for bar in board.bars.values() {
            if bar.visible && bar.players.contains(&uuid) {
                packets.push(bar.packet()?);
            }
        }
        Ok(packets)
    }

    pub(super) fn store_bar(&self, id: &str, max: bool, value: i32) -> Result<()> {
        let mut board = self.board()?;
        let Some(before) = board.bars.get(id).cloned() else {
            return Ok(());
        };
        let mut bar = before.clone();
        if max {
            bar.max = value.max(1);
        } else {
            bar.value = value.max(0);
        }
        self.show_bar(&before, &bar)?;
        board.bars.insert(id.to_owned(), bar);
        board.mark();
        Ok(())
    }

    /// Follows what the server measures and saves the board from time to time.
    pub(crate) async fn tick_board(&self, tick: u64) -> Result<()> {
        let wanted = {
            let board = self.board()?;
            MEASURED.map(|criterion| board.follows(criterion))
        };
        if wanted.contains(&true) {
            for player in self.players.snapshots()? {
                self.measure(&player, wanted).await?;
            }
        }
        if tick.is_multiple_of(200) {
            self.save_board().await?;
            self.save_ledger(false).await?;
        }
        Ok(())
    }

    async fn measure(
        &self,
        player: &crate::players::PlayerSnapshot,
        wanted: [bool; 6],
    ) -> Result<()> {
        let Some(view) = self.players.plugin_view(player.uuid)? else {
            return Ok(());
        };
        let number = |field: &str| view[field].as_f64().unwrap_or_default();
        let mut values = [
            Some((number("health") + number("absorption")).ceil() as i32),
            Some(number("food") as i32),
            Some(number("air") as i32),
            Some(self.players.armor_points(player.uuid)),
            None,
            None,
        ];
        if (wanted[4] || wanted[5])
            && let Some(inventories) = &self.inventories
        {
            let total = inventories.plugin_experience(player.uuid)?;
            values[4] = i32::try_from(total).ok();
            values[5] = i32::try_from(crate::menus::experience_level(total)).ok();
        }
        self.change_board(|board| {
            for ((criterion, value), wanted) in MEASURED.iter().zip(values).zip(wanted) {
                if let Some(value) = value.filter(|_| wanted) {
                    board.measure(&player.name, criterion, value)?;
                }
            }
            Ok(())
        })
    }

    /// Entities that are gone leave no tags behind.
    pub(crate) async fn save_board(&self) -> Result<()> {
        let Some(world) = &self.world else {
            return Ok(());
        };
        let tagged: BTreeSet<Uuid> = self.board()?.tagged().collect();
        if !tagged.is_empty() {
            let mut alive = BTreeSet::new();
            for dimension in Dimension::ALL {
                alive.extend(self.entities_in(dimension).await?.iter().map(|e| e.uuid));
            }
            for uuid in tagged.difference(&alive) {
                self.change_board(|board| {
                    board.forget(*uuid);
                    Ok(())
                })?;
            }
        }
        let Some(bytes) = self.board()?.unsaved()? else {
            return Ok(());
        };
        let root = world.storage().root().to_owned();
        let stored = world.execute(move || Board::store(&root, &bytes)).await;
        if stored.is_err() {
            self.board()?.mark();
        }
        stored
    }

    /// A player died, maybe by the hand of another.
    pub(crate) fn count_death(&self, victim: &str, killer: Option<&str>) -> Result<()> {
        self.change_board(|board| {
            board.count(victim, "deathCount")?;
            let Some(killer) = killer.filter(|killer| *killer != victim) else {
                return Ok(());
            };
            board.count(killer, "playerKillCount")?;
            board.count(killer, "totalKillCount")?;
            let color = |board: &Board, name: &str| {
                let team = board.team(board.team_of(name)?).ok()?;
                Some(COLORS[usize::from(team.color? & 15)])
            };
            if let Some(color) = color(board, victim) {
                board.count(killer, &format!("teamkill.{color}"))?;
            }
            if let Some(color) = color(board, killer) {
                board.count(victim, &format!("killedByTeam.{color}"))?;
            }
            Ok(())
        })
    }

    fn show_bar(&self, before: &Bar, now: &Bar) -> Result<()> {
        let watchers = |bar: &Bar| -> BTreeSet<Uuid> {
            if bar.visible {
                bar.players.clone()
            } else {
                BTreeSet::new()
            }
        };
        let (old, new) = (watchers(before), watchers(now));
        for player in old.difference(&new) {
            self.players.send_to(*player, before.gone())?;
        }
        let packet = now.packet()?;
        for player in &new {
            self.players.send_to(*player, packet.clone())?;
        }
        Ok(())
    }

    /// Fills in the parts of a component that depend on the world.
    pub(super) async fn resolve_text(
        &self,
        source: CommandSource<'_>,
        text: Value,
    ) -> Result<Value> {
        Ok(match text {
            Value::Array(parts) => {
                let mut done = Vec::with_capacity(parts.len());
                for part in parts {
                    done.push(Box::pin(self.resolve_text(source, part)).await?);
                }
                Value::Array(done)
            }
            Value::Object(mut fields) => {
                if let Some(Value::String(selector)) = fields.remove("selector") {
                    let found = self.find_entities(source, &selector).await?;
                    let names: Vec<_> = found.into_iter().map(|entity| entity.name).collect();
                    fields.insert("text".into(), names.join(", ").into());
                }
                if let Some(score) = fields.remove("score") {
                    let name = score["name"].as_str().ok_or("A score needs a name")?;
                    let objective = score["objective"]
                        .as_str()
                        .ok_or("A score needs an objective")?;
                    let owners = self.holders(source, name).await?;
                    let value = owners
                        .first()
                        .and_then(|owner| self.board().ok()?.score(owner, objective));
                    let shown = value.map(|value| value.to_string()).unwrap_or_default();
                    fields.insert("text".into(), shown.into());
                }
                for field in ["extra", "with"] {
                    if let Some(parts) = fields.remove(field) {
                        let parts = Box::pin(self.resolve_text(source, parts)).await?;
                        fields.insert(field.into(), parts);
                    }
                }
                Value::Object(fields)
            }
            other => other,
        })
    }
}

fn writable(board: &Board, objective: &str) -> Result<()> {
    let criterion = &board.objective(objective)?.criterion;
    if MEASURED.contains(&criterion.as_str()) {
        return Err(format!("Scoreboard objective '{objective}' is read-only").into());
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn operations_follow_the_floor() {
        for (operation, a, b, wanted) in [
            ("=", 1, 5, (5, 5)),
            ("+=", i32::MAX, 1, (i32::MIN, 1)),
            ("/=", -7, 2, (-4, 2)),
            ("%=", -7, 2, (1, 2)),
            ("%=", 7, -2, (-1, -2)),
            ("<", 3, 2, (2, 2)),
            (">", 3, 2, (3, 2)),
            ("><", 3, 2, (2, 3)),
            ("/=", i32::MIN, -1, (i32::MIN, -1)),
        ] {
            assert_eq!(
                operate(operation, a, b).unwrap(),
                wanted,
                "{a} {operation} {b}"
            );
        }
        assert!(operate("/=", 1, 0).is_err() && operate("%=", 1, 0).is_err());
        assert!(operate("^", 1, 1).is_err());
    }

    #[test]
    fn names_and_criteria_are_checked() {
        assert!(word("a-b.c_1+").is_ok() && word("a b").is_err() && word("").is_err());
        assert!(criterion("health").is_ok() && criterion("teamkill.red").is_ok());
        assert!(criterion("teamkill.").is_err() && criterion("what").is_err());
        assert!(component("{text:hi,color:red}").is_ok() && component("{").is_err());
        assert_eq!(number_format(&["blank".into()]).unwrap(), Some(json!({})));
        assert!(number_format(&["other".into()]).is_err());
    }
}
