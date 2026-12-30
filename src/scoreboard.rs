//! Objectives, scores, teams and tags of the world, with the packets that show them.
use crate::{Result, rich_text};
use bytes::Bytes;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::{
    collections::{BTreeMap, BTreeSet},
    io::{Read, Write},
    path::Path,
};
use uuid::Uuid;
use zerqon_protocol::codec::{put_string, put_varint};

const FILE: &str = "scoreboard.json";
const MAX_FILE: u64 = 64 * 1024 * 1024;
const MAX_TAGS: usize = 1024;

pub(crate) const COLORS: [&str; 16] = [
    "black",
    "dark_blue",
    "dark_green",
    "dark_aqua",
    "dark_red",
    "dark_purple",
    "gold",
    "gray",
    "dark_gray",
    "blue",
    "green",
    "aqua",
    "red",
    "light_purple",
    "yellow",
    "white",
];

/// What the server itself counts, and may not be set by commands.
pub(crate) const MEASURED: [&str; 6] = ["health", "food", "air", "armor", "xp", "level"];
pub(crate) const COUNTED: [&str; 3] = ["deathCount", "playerKillCount", "totalKillCount"];

#[derive(Clone, Debug, Deserialize, Serialize)]
pub(crate) struct Objective {
    pub criterion: String,
    pub title: Value,
    #[serde(default)]
    pub hearts: bool,
    /// Whether a changed score also changes how its line is shown.
    #[serde(default)]
    pub auto_update: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub format: Option<Value>,
}

#[derive(Clone, Debug, Default, Deserialize, Serialize)]
pub(crate) struct Score {
    pub value: i32,
    /// Whether the player may use `/trigger` once.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub enabled: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub display: Option<Value>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub format: Option<Value>,
}

#[derive(Clone, Debug, Deserialize, Serialize)]
pub(crate) struct Team {
    pub title: Value,
    pub prefix: Value,
    pub suffix: Value,
    pub color: Option<u8>,
    pub friendly_fire: bool,
    pub see_invisible: bool,
    /// always, never, hideForOtherTeams, hideForOwnTeam.
    pub name_tags: u8,
    pub death_messages: u8,
    /// always, never, pushOtherTeams, pushOwnTeam.
    pub collision: u8,
    pub members: BTreeSet<String>,
}

#[derive(Default, Deserialize, Serialize)]
pub(crate) struct Board {
    world: Uuid,
    objectives: BTreeMap<String, Objective>,
    /// By the name of the player or the UUID of the entity.
    scores: BTreeMap<String, BTreeMap<String, Score>>,
    /// Which objective a display slot shows.
    slots: BTreeMap<u8, String>,
    teams: BTreeMap<String, Team>,
    tags: BTreeMap<Uuid, BTreeSet<String>>,
    /// Tagged players, who come back after they leave.
    #[serde(default)]
    players: BTreeSet<Uuid>,
    #[serde(default)]
    pub(crate) bars: BTreeMap<String, crate::boss_bars::Bar>,
    #[serde(skip)]
    news: Vec<Bytes>,
    #[serde(skip)]
    dirty: bool,
}

pub(crate) fn slot(name: &str) -> Option<u8> {
    match name {
        "list" => Some(0),
        "sidebar" => Some(1),
        "below_name" => Some(2),
        _ => {
            let color = name.strip_prefix("sidebar.team.")?;
            let index = COLORS.iter().position(|known| *known == color)?;
            Some(3 + index as u8)
        }
    }
}

fn encode_format(format: Option<&Value>, out: &mut Vec<u8>) -> Result<()> {
    let Some(format) = format else {
        out.push(0);
        return Ok(());
    };
    out.push(1);
    if let Some(text) = format.get("fixed") {
        out.push(2);
        rich_text::encode(text, out)
    } else if let Some(style) = format.get("styled") {
        out.push(1);
        // A style is a component that has no content.
        zerqon_inventory::encode_text(style, out)?;
        Ok(())
    } else {
        out.push(0);
        Ok(())
    }
}

fn objective_packet(name: &str, objective: &Objective, method: u8) -> Result<Bytes> {
    let mut out = vec![108];
    put_string(name, &mut out);
    out.push(method);
    rich_text::encode(&objective.title, &mut out)?;
    out.push(u8::from(objective.hearts));
    encode_format(objective.format.as_ref(), &mut out)?;
    Ok(out.into())
}

fn score_packet(owner: &str, objective: &str, score: &Score) -> Result<Bytes> {
    let mut out = vec![112];
    put_string(owner, &mut out);
    put_string(objective, &mut out);
    put_varint(score.value, &mut out);
    match &score.display {
        Some(text) => {
            out.push(1);
            rich_text::encode(text, &mut out)?;
        }
        None => out.push(0),
    }
    encode_format(score.format.as_ref(), &mut out)?;
    Ok(out.into())
}

fn slot_packet(slot: u8, objective: &str) -> Bytes {
    let mut out = vec![100, slot];
    put_string(objective, &mut out);
    out.into()
}

fn team_packet(name: &str, team: &Team, method: u8, players: &[&str]) -> Result<Bytes> {
    let mut out = vec![111];
    put_string(name, &mut out);
    out.push(method);
    if matches!(method, 0 | 2) {
        for text in [&team.title, &team.prefix, &team.suffix] {
            rich_text::encode(text, &mut out)?;
        }
        out.extend_from_slice(&[team.name_tags, team.collision]);
        match team.color {
            Some(color) => out.extend_from_slice(&[1, color]),
            None => out.push(0),
        }
        out.push(u8::from(team.friendly_fire) | u8::from(team.see_invisible) << 1);
    }
    if matches!(method, 0 | 3 | 4) {
        put_varint(players.len() as i32, &mut out);
        for player in players {
            put_string(player, &mut out);
        }
    }
    Ok(out.into())
}

impl Board {
    pub(crate) fn open(store: &zerqon_world::WorldStore) -> Result<Self> {
        let path = store.root().join(FILE);
        let world = store.uuid()?;
        crate::player_store::reject_inventory_links(&path)?;
        let board: Self = match std::fs::File::open(&path) {
            Ok(file) => {
                if !file.metadata()?.is_file() || file.metadata()?.len() > MAX_FILE {
                    return Err("Invalid scoreboard.json".into());
                }
                let mut bytes = Vec::new();
                file.take(MAX_FILE).read_to_end(&mut bytes)?;
                serde_json::from_slice(&bytes)?
            }
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => Self {
                world,
                ..Self::default()
            },
            Err(error) => return Err(error.into()),
        };
        if board.world != world {
            return Err("The scoreboard belongs to a different world".into());
        }
        // Everything the file says can be shown, or the server says so now.
        board.greeting()?;
        Ok(board)
    }

    /// The text to store if something changed since the last time.
    pub(crate) fn unsaved(&mut self) -> Result<Option<Vec<u8>>> {
        if !self.dirty {
            return Ok(None);
        }
        let bytes = serde_json::to_vec(self)?;
        self.dirty = false;
        Ok(Some(bytes))
    }

    pub(crate) fn store(root: &Path, bytes: &[u8]) -> Result<()> {
        let path = root.join(FILE);
        crate::player_store::reject_inventory_links(&path)?;
        let mut file = tempfile::NamedTempFile::new_in(root)?;
        file.write_all(bytes)?;
        file.as_file().sync_all()?;
        file.persist(path)?;
        Ok(())
    }

    /// After a failed save the next one tries again.
    pub(crate) fn mark(&mut self) {
        self.dirty = true;
    }

    /// Packets for everyone about the changes so far.
    pub(crate) fn take_news(&mut self) -> Vec<Bytes> {
        std::mem::take(&mut self.news)
    }

    /// What a player who joins has to know.
    pub(crate) fn greeting(&self) -> Result<Vec<Bytes>> {
        let mut out = Vec::new();
        for (name, team) in &self.teams {
            let members: Vec<_> = team.members.iter().map(String::as_str).collect();
            out.push(team_packet(name, team, 0, &members)?);
        }
        let shown: BTreeSet<_> = self.slots.values().collect();
        for name in shown {
            out.extend(self.introduction(name)?);
        }
        out.extend(
            self.slots
                .iter()
                .map(|(slot, objective)| slot_packet(*slot, objective)),
        );
        Ok(out)
    }

    fn introduction(&self, name: &str) -> Result<Vec<Bytes>> {
        let objective = self.objective(name)?;
        let mut out = vec![objective_packet(name, objective, 0)?];
        for (owner, scores) in &self.scores {
            if let Some(score) = scores.get(name) {
                out.push(score_packet(owner, name, score)?);
            }
        }
        Ok(out)
    }

    fn shown(&self, objective: &str) -> bool {
        self.slots.values().any(|shown| shown == objective)
    }

    // Objectives

    pub(crate) fn objective(&self, name: &str) -> Result<&Objective> {
        Ok(self
            .objectives
            .get(name)
            .ok_or_else(|| format!("Unknown scoreboard objective '{name}'"))?)
    }

    pub(crate) fn objectives(&self) -> impl Iterator<Item = (&String, &Objective)> {
        self.objectives.iter()
    }

    pub(crate) fn add_objective(
        &mut self,
        name: &str,
        criterion: &str,
        title: Value,
    ) -> Result<()> {
        if self.objectives.contains_key(name) {
            return Err("An objective already exists by that name".into());
        }
        rich_text::packet(0, &title)?;
        self.objectives.insert(
            name.to_owned(),
            Objective {
                criterion: criterion.to_owned(),
                title,
                hearts: criterion == "health",
                auto_update: false,
                format: None,
            },
        );
        self.dirty = true;
        Ok(())
    }

    pub(crate) fn remove_objective(&mut self, name: &str) -> Result<()> {
        self.objective(name)?;
        let slots: Vec<u8> = self
            .slots
            .iter()
            .filter(|(_, shown)| *shown == name)
            .map(|(slot, _)| *slot)
            .collect();
        for slot in slots {
            self.show(slot, None)?;
        }
        self.objectives.remove(name);
        for scores in self.scores.values_mut() {
            scores.remove(name);
        }
        self.scores.retain(|_, scores| !scores.is_empty());
        self.dirty = true;
        Ok(())
    }

    pub(crate) fn edit_objective(
        &mut self,
        name: &str,
        edit: impl FnOnce(&mut Objective),
    ) -> Result<()> {
        let mut objective = self.objective(name)?.clone();
        edit(&mut objective);
        let packet = objective_packet(name, &objective, 2)?;
        if self.shown(name) {
            self.news.push(packet);
        }
        self.objectives.insert(name.to_owned(), objective);
        self.dirty = true;
        Ok(())
    }

    pub(crate) fn slot(&self, slot: u8) -> Option<&str> {
        self.slots.get(&slot).map(String::as_str)
    }

    pub(crate) fn show(&mut self, slot: u8, objective: Option<&str>) -> Result<()> {
        if let Some(name) = objective
            && !self.shown(name)
        {
            let packets = self.introduction(name)?;
            self.news.extend(packets);
        }
        let before = match objective {
            Some(name) => self.slots.insert(slot, name.to_owned()),
            None => self.slots.remove(&slot),
        };
        self.news.push(slot_packet(slot, objective.unwrap_or("")));
        if let Some(before) = before.filter(|before| !self.shown(before)) {
            let mut out = vec![108];
            put_string(&before, &mut out);
            out.push(1);
            self.news.push(out.into());
        }
        self.dirty = true;
        Ok(())
    }

    // Scores

    pub(crate) fn owners(&self) -> impl Iterator<Item = &String> {
        self.scores.keys()
    }

    pub(crate) fn scores_of(&self, owner: &str) -> impl Iterator<Item = (&String, &Score)> {
        self.scores.get(owner).into_iter().flatten()
    }

    pub(crate) fn score(&self, owner: &str, objective: &str) -> Option<i32> {
        Some(self.scores.get(owner)?.get(objective)?.value)
    }

    pub(crate) fn entry(&self, owner: &str, objective: &str) -> Option<&Score> {
        self.scores.get(owner)?.get(objective)
    }

    /// Changes one score, which starts at zero, and shows it.
    pub(crate) fn edit_score(
        &mut self,
        owner: &str,
        objective: &str,
        edit: impl FnOnce(&mut Score),
    ) -> Result<i32> {
        self.objective(objective)?;
        let known = self.entry(owner, objective);
        let mut score = known.cloned().unwrap_or_default();
        let before = known.map(|score| score.value);
        edit(&mut score);
        let packet = score_packet(owner, objective, &score)?;
        let value = score.value;
        if self.shown(objective) {
            self.news.push(packet);
        }
        self.scores
            .entry(owner.to_owned())
            .or_default()
            .insert(objective.to_owned(), score);
        self.dirty |= before != Some(value);
        Ok(value)
    }

    pub(crate) fn reset(&mut self, owner: &str, objective: Option<&str>) {
        let Some(scores) = self.scores.get_mut(owner) else {
            return;
        };
        match objective {
            Some(objective) => {
                scores.remove(objective);
            }
            None => scores.clear(),
        }
        if scores.is_empty() {
            self.scores.remove(owner);
        }
        let mut out = vec![80];
        put_string(owner, &mut out);
        match objective {
            Some(objective) => {
                out.push(1);
                put_string(objective, &mut out);
            }
            None => out.push(0),
        }
        self.news.push(out.into());
        self.dirty = true;
    }

    /// Sets what the server measures itself, for every objective that follows it.
    pub(crate) fn measure(&mut self, owner: &str, criterion: &str, value: i32) -> Result<()> {
        self.follow(criterion, |board, name| {
            if board.score(owner, name) != Some(value) {
                board.edit_score(owner, name, |score| score.value = value)?;
            }
            Ok(())
        })
    }

    pub(crate) fn count(&mut self, owner: &str, criterion: &str) -> Result<()> {
        self.add(owner, criterion, 1)
    }

    pub(crate) fn add(&mut self, owner: &str, criterion: &str, amount: i32) -> Result<()> {
        self.follow(criterion, |board, name| {
            board.edit_score(owner, name, |score| {
                score.value = score.value.wrapping_add(amount);
            })?;
            Ok(())
        })
    }

    pub(crate) fn put(&mut self, owner: &str, criterion: &str, value: i32) -> Result<()> {
        self.follow(criterion, |board, name| {
            board.edit_score(owner, name, |score| score.value = value)?;
            Ok(())
        })
    }

    pub(crate) fn follows(&self, criterion: &str) -> bool {
        self.objectives
            .values()
            .any(|objective| objective.criterion == criterion)
    }

    fn follow(
        &mut self,
        criterion: &str,
        mut change: impl FnMut(&mut Self, &str) -> Result<()>,
    ) -> Result<()> {
        let names: Vec<String> = self
            .objectives
            .iter()
            .filter(|(_, objective)| objective.criterion == criterion)
            .map(|(name, _)| name.clone())
            .collect();
        names.iter().try_for_each(|name| change(self, name))
    }

    // Teams

    pub(crate) fn team(&self, name: &str) -> Result<&Team> {
        Ok(self
            .teams
            .get(name)
            .ok_or_else(|| format!("Unknown team '{name}'"))?)
    }

    pub(crate) fn teams(&self) -> impl Iterator<Item = (&String, &Team)> {
        self.teams.iter()
    }

    pub(crate) fn team_of(&self, owner: &str) -> Option<&str> {
        self.teams
            .iter()
            .find(|(_, team)| team.members.contains(owner))
            .map(|(name, _)| name.as_str())
    }

    pub(crate) fn add_team(&mut self, name: &str, title: Value) -> Result<()> {
        if self.teams.contains_key(name) {
            return Err("A team already exists by that name".into());
        }
        let team = Team {
            title,
            prefix: json!(""),
            suffix: json!(""),
            color: None,
            friendly_fire: true,
            see_invisible: true,
            name_tags: 0,
            death_messages: 0,
            collision: 0,
            members: BTreeSet::new(),
        };
        self.news.push(team_packet(name, &team, 0, &[])?);
        self.teams.insert(name.to_owned(), team);
        self.dirty = true;
        Ok(())
    }

    pub(crate) fn remove_team(&mut self, name: &str) -> Result<()> {
        let packet = team_packet(name, self.team(name)?, 1, &[])?;
        self.news.push(packet);
        self.teams.remove(name);
        self.dirty = true;
        Ok(())
    }

    pub(crate) fn edit_team(&mut self, name: &str, edit: impl FnOnce(&mut Team)) -> Result<()> {
        let mut team = self.team(name)?.clone();
        edit(&mut team);
        self.news.push(team_packet(name, &team, 2, &[])?);
        self.teams.insert(name.to_owned(), team);
        self.dirty = true;
        Ok(())
    }

    /// Everyone is in one team at most.
    pub(crate) fn join(&mut self, name: &str, owner: &str) -> Result<()> {
        self.team(name)?;
        self.leave(owner)?;
        if let Some(team) = self.teams.get_mut(name) {
            team.members.insert(owner.to_owned());
            self.news.push(team_packet(name, team, 3, &[owner])?);
        }
        self.dirty = true;
        Ok(())
    }

    pub(crate) fn leave(&mut self, owner: &str) -> Result<bool> {
        let Some(name) = self.team_of(owner).map(str::to_owned) else {
            return Ok(false);
        };
        if let Some(team) = self.teams.get_mut(&name) {
            team.members.remove(owner);
            self.news.push(team_packet(&name, team, 4, &[owner])?);
        }
        self.dirty = true;
        Ok(true)
    }

    /// Whether one of these two may not hurt the other.
    pub(crate) fn friends(&self, a: &str, b: &str) -> bool {
        self.team_of(a).is_some_and(|name| {
            self.team_of(b) == Some(name)
                && self.teams.get(name).is_some_and(|team| !team.friendly_fire)
        })
    }

    /// The name with what the team puts around it.
    pub(crate) fn decorated(&self, owner: &str) -> Option<Value> {
        let team = self.teams.get(self.team_of(owner)?)?;
        let mut name = json!({"text": "", "extra": [team.prefix, owner, team.suffix]});
        if let Some(color) = team.color {
            name["color"] = COLORS[usize::from(color & 15)].into();
        }
        Some(name)
    }

    // Tags

    pub(crate) fn tags(&self, entity: Uuid) -> Option<&BTreeSet<String>> {
        self.tags.get(&entity)
    }

    pub(crate) fn add_tag(&mut self, entity: Uuid, player: bool, tag: &str) -> bool {
        if player {
            self.players.insert(entity);
        }
        let tags = self.tags.entry(entity).or_default();
        let added = tags.len() < MAX_TAGS && tags.insert(tag.to_owned());
        self.dirty |= added;
        added
    }

    pub(crate) fn remove_tag(&mut self, entity: Uuid, tag: &str) -> bool {
        let Some(tags) = self.tags.get_mut(&entity) else {
            return false;
        };
        let removed = tags.remove(tag);
        if tags.is_empty() {
            self.tags.remove(&entity);
            self.players.remove(&entity);
        }
        self.dirty |= removed;
        removed
    }

    /// Tagged entities that are not players.
    pub(crate) fn tagged(&self) -> impl Iterator<Item = Uuid> {
        self.tags
            .keys()
            .filter(|entity| !self.players.contains(entity))
            .copied()
    }

    /// An entity that is gone needs no tags or scores.
    pub(crate) fn forget(&mut self, entity: Uuid) {
        self.dirty |= self.tags.remove(&entity).is_some();
        let owner = entity.to_string();
        if self.scores.contains_key(&owner) {
            self.reset(&owner, None);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ids(board: &mut Board) -> Vec<u8> {
        board.take_news().iter().map(|packet| packet[0]).collect()
    }

    #[test]
    fn only_shown_objectives_reach_the_clients() {
        let mut board = Board::default();
        board.add_objective("a", "dummy", json!("A")).unwrap();
        assert!(board.add_objective("a", "dummy", json!("A")).is_err());
        board
            .edit_score("Alex", "a", |score| score.value = 5)
            .unwrap();
        assert!(ids(&mut board).is_empty());
        board.show(1, Some("a")).unwrap();
        assert_eq!(ids(&mut board), [108, 112, 100]);
        // The second slot needs no second introduction.
        board.show(0, Some("a")).unwrap();
        assert_eq!(ids(&mut board), [100]);
        board
            .edit_score("Alex", "a", |score| score.value += 1)
            .unwrap();
        let news = board.take_news();
        assert_eq!(&news[0][..], b"\x70\x04Alex\x01a\x06\x00\x00");
        assert_eq!(board.greeting().unwrap().len(), 4);
        board.remove_objective("a").unwrap();
        assert_eq!(ids(&mut board), [100, 100, 108]);
        assert_eq!(board.score("Alex", "a"), None);
        assert!(board.greeting().unwrap().is_empty());
        assert!(board.show(1, Some("a")).is_err());
    }

    #[test]
    fn a_member_changes_teams_and_keeps_only_one() {
        let mut board = Board::default();
        board.add_team("red", json!("Red")).unwrap();
        board.add_team("blue", json!("Blue")).unwrap();
        board
            .edit_team("red", |team| {
                team.color = Some(12);
                team.friendly_fire = false;
            })
            .unwrap();
        ids(&mut board);
        board.join("blue", "Alex").unwrap();
        board.join("red", "Alex").unwrap();
        board.join("red", "Steve").unwrap();
        let news = board.take_news();
        assert_eq!(&news[1][..], b"\x6f\x04blue\x04\x01\x04Alex");
        assert_eq!(&news[2][..], b"\x6f\x03red\x03\x01\x04Alex");
        assert_eq!(board.team_of("Alex"), Some("red"));
        assert!(board.friends("Alex", "Steve") && !board.friends("Alex", "Nobody"));
        assert_eq!(board.decorated("Alex").unwrap()["color"], "red");
        assert!(board.leave("Alex").unwrap() && !board.leave("Alex").unwrap());
        assert!(!board.friends("Alex", "Steve"));
    }

    #[test]
    fn counted_scores_and_tags_survive_a_restart() {
        let mut board = Board::default();
        board
            .add_objective("deaths", "deathCount", json!("Deaths"))
            .unwrap();
        board.count("Alex", "deathCount").unwrap();
        board.count("Alex", "deathCount").unwrap();
        board.measure("Alex", "health", 20).unwrap();
        let entity = Uuid::from_u128(7);
        assert!(board.add_tag(entity, false, "vip") && !board.add_tag(entity, false, "vip"));
        let bytes = board.unsaved().unwrap().unwrap();
        assert!(board.unsaved().unwrap().is_none());
        let mut again: Board = serde_json::from_slice(&bytes).unwrap();
        assert_eq!(again.score("Alex", "deaths"), Some(2));
        assert!(again.tags(entity).unwrap().contains("vip"));
        again.forget(entity);
        assert!(again.tags(entity).is_none());
        assert_eq!(slot("sidebar.team.white"), Some(18));
        assert_eq!(slot("sidebar.team.none"), None);
    }
}
