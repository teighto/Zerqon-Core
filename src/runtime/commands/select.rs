//! Who a command is about: names, UUIDs and the selectors @a @e @n @p @r @s.
use super::*;
use crate::{nbt::Nbt, players::PlayerSnapshot};
use std::sync::LazyLock;
use uuid::Uuid;

const NO_PLAYER: &str = "No player was found";
const NO_ENTITY: &str = "No entity was found";

#[derive(Clone, Debug)]
pub(in crate::runtime) struct Entity {
    pub uuid: Uuid,
    pub id: i32,
    pub name: String,
    pub kind: String,
    pub dimension: Dimension,
    pub xyz: [f64; 3],
    pub yaw: f32,
    pub pitch: f32,
    /// Width and height.
    pub size: [f64; 2],
}

impl Entity {
    pub fn is_player(&self) -> bool {
        self.kind == "minecraft:player"
    }

    /// How scores and teams name it.
    pub fn owner(&self) -> String {
        if self.is_player() {
            self.name.clone()
        } else {
            self.uuid.to_string()
        }
    }
}

impl From<PlayerSnapshot> for Entity {
    fn from(player: PlayerSnapshot) -> Self {
        Self {
            uuid: player.uuid,
            id: player.id,
            name: player.name,
            kind: "minecraft:player".into(),
            dimension: player.dimension,
            xyz: player.position.xyz,
            yaw: player.position.yaw,
            pitch: player.position.pitch,
            size: [0.6, 1.8],
        }
    }
}

/// Where a command runs and for whom. `/execute` changes it.
#[derive(Clone, Debug)]
pub(in crate::runtime) struct Frame {
    pub dimension: Dimension,
    pub xyz: [f64; 3],
    pub yaw: f32,
    pub pitch: f32,
    pub entity: Option<Entity>,
    /// `/execute anchored eyes`.
    pub eyes: bool,
}

tokio::task_local! {
    static FRAME: Frame;
}

/// Runs a command somewhere else than where its sender is.
pub(super) async fn within<T>(frame: Frame, work: impl Future<Output = T>) -> T {
    FRAME.scope(frame, work).await
}

#[derive(Clone, Copy, Debug, Default, PartialEq)]
struct Range {
    min: Option<f64>,
    max: Option<f64>,
}

impl Range {
    fn parse(text: &str) -> Result<Self> {
        let bound = |text: &str| -> Result<Option<f64>> {
            if text.is_empty() {
                return Ok(None);
            }
            let value: f64 = text
                .parse()
                .map_err(|_| format!("Invalid number '{text}'"))?;
            if value.is_finite() {
                Ok(Some(value))
            } else {
                Err("Invalid number".into())
            }
        };
        let range = match text.split_once("..") {
            Some((min, max)) => Self {
                min: bound(min)?,
                max: bound(max)?,
            },
            None => Self {
                min: bound(text)?,
                max: bound(text)?,
            },
        };
        match (range.min, range.max) {
            (None, None) => Err("Expected value or range of values".into()),
            (Some(min), Some(max)) if min > max => Err("Min cannot be bigger than max".into()),
            _ => Ok(range),
        }
    }

    fn holds(self, value: f64) -> bool {
        self.min.is_none_or(|min| value >= min) && self.max.is_none_or(|max| value <= max)
    }

    /// Angles meet at 180 degrees, so a range may go across that point.
    fn turns(self, angle: f32) -> bool {
        let wrap = |angle: f64| (angle + 180.0).rem_euclid(360.0) - 180.0;
        let (min, max) = (
            wrap(self.min.unwrap_or(0.0)),
            wrap(self.max.unwrap_or(359.0)),
        );
        let angle = wrap(f64::from(angle));
        if min > max {
            angle >= min || angle <= max
        } else {
            angle >= min && angle <= max
        }
    }
}

/// Whether a number lies in a written range.
pub(super) fn in_range(text: &str, value: f64) -> Result<bool> {
    Ok(Range::parse(text)?.holds(value))
}

/// Whole numbers, as `/execute if score` and `/random` write them.
pub(super) fn whole_range(text: &str) -> Result<[i32; 2]> {
    let range = Range::parse(text)?;
    let whole = |bound: Option<f64>, open: i32| -> Result<i32> {
        match bound {
            None => Ok(open),
            Some(value) if value.fract() == 0.0 && value.abs() < 2_147_483_649.0 => {
                Ok(value as i32)
            }
            Some(value) => Err(format!("Expected whole number, not {value}").into()),
        }
    };
    Ok([whole(range.min, i32::MIN)?, whole(range.max, i32::MAX)?])
}

#[derive(Clone, Copy, Debug, PartialEq)]
enum Sort {
    Nearest,
    Furthest,
    Random,
    Arbitrary,
}

/// One condition; the flag says that it must not hold.
#[derive(Clone, Debug, PartialEq)]
enum Filter {
    Name(String, bool),
    Kind(String, bool),
    KindTag(String, bool),
    Tag(String, bool),
    Team(String, bool),
    Mode(String, bool),
    Distance(Range),
    Level(Range),
    Pitch(Range),
    Yaw(Range),
    Scores(Vec<(String, Range)>),
    Data(Nbt, bool),
}

#[derive(Clone, Debug, PartialEq)]
pub(super) enum Selector {
    Name(String),
    Uuid(Uuid),
    Variable(Variable),
}

#[derive(Clone, Debug, PartialEq)]
pub(super) struct Variable {
    letter: char,
    filters: Vec<Filter>,
    limit: usize,
    sort: Sort,
    at: [Option<f64>; 3],
    volume: [Option<f64>; 3],
}

impl Variable {
    fn new(letter: char) -> Result<Self> {
        let (limit, sort) = match letter {
            'p' | 'n' => (1, Sort::Nearest),
            'r' => (1, Sort::Random),
            's' => (1, Sort::Arbitrary),
            'a' | 'e' => (usize::MAX, Sort::Arbitrary),
            _ => return Err(format!("Unknown selector type '@{letter}'").into()),
        };
        Ok(Self {
            letter,
            filters: Vec::new(),
            limit,
            sort,
            at: [None; 3],
            volume: [None; 3],
        })
    }

    fn only_players(&self) -> bool {
        matches!(self.letter, 'a' | 'p' | 'r')
            || self.filters.iter().any(|filter| {
                matches!(filter, Filter::Kind(kind, false) if kind == "minecraft:player")
                    || matches!(filter, Filter::Mode(..) | Filter::Level(_))
            })
    }

    /// A place in the selector limits it to one world.
    fn one_world(&self) -> bool {
        self.at.iter().chain(&self.volume).any(Option::is_some)
            || self
                .filters
                .iter()
                .any(|filter| matches!(filter, Filter::Distance(_)))
    }

    fn option(&mut self, key: &str, raw: &str) -> Result<()> {
        let (value, not) = match raw.strip_prefix('!') {
            Some(value) => (value.trim_start(), true),
            None => (raw, false),
        };
        let text = || -> Result<String> {
            if value.starts_with(['"', '\'']) {
                return Ok(crate::snbt::parse_json(value)?
                    .as_str()
                    .ok_or("Expected a string")?
                    .to_owned());
            }
            Ok(value.to_owned())
        };
        let invertible = matches!(key, "name" | "type" | "tag" | "team" | "gamemode" | "nbt");
        if not && !invertible {
            return Err(format!("Option '{key}' cannot be inverted").into());
        }
        let number = || -> Result<f64> {
            let number: f64 = value
                .parse()
                .map_err(|_| format!("Invalid number '{value}'"))?;
            if number.abs() <= 30_000_000.0 {
                Ok(number)
            } else {
                Err("Number outside the allowed range".into())
            }
        };
        let axis = |letter: &str| ["x", "y", "z"].iter().position(|axis| letter == *axis);
        match key {
            "x" | "y" | "z" => self.at[axis(key).unwrap_or(0)] = Some(number()?),
            "dx" | "dy" | "dz" => self.volume[axis(&key[1..]).unwrap_or(0)] = Some(number()?),
            "distance" => {
                let range = Range::parse(value)?;
                if [range.min, range.max]
                    .into_iter()
                    .flatten()
                    .any(|v| v < 0.0)
                {
                    return Err("Distance cannot be negative".into());
                }
                self.filters.push(Filter::Distance(range));
            }
            "level" => {
                let range = Range::parse(value)?;
                if [range.min, range.max]
                    .into_iter()
                    .flatten()
                    .any(|v| v < 0.0)
                {
                    return Err("Level shouldn't be negative".into());
                }
                self.filters.push(Filter::Level(range));
            }
            "x_rotation" => self.filters.push(Filter::Pitch(Range::parse(value)?)),
            "y_rotation" => self.filters.push(Filter::Yaw(Range::parse(value)?)),
            "limit" if self.letter != 's' => {
                self.limit = value
                    .parse::<usize>()
                    .ok()
                    .filter(|limit| *limit > 0)
                    .ok_or("Limit must be at least 1")?;
            }
            "sort" if self.letter != 's' => {
                self.sort = match value {
                    "nearest" => Sort::Nearest,
                    "furthest" => Sort::Furthest,
                    "random" => Sort::Random,
                    "arbitrary" => Sort::Arbitrary,
                    _ => return Err(format!("Invalid or unknown sort type '{value}'").into()),
                }
            }
            "name" => self.filters.push(Filter::Name(text()?, not)),
            "tag" => self.filters.push(Filter::Tag(text()?, not)),
            "team" => self.filters.push(Filter::Team(text()?, not)),
            "gamemode" => {
                if !matches!(value, "survival" | "creative" | "adventure" | "spectator") {
                    return Err(format!("Invalid or unknown game mode '{value}'").into());
                }
                self.filters.push(Filter::Mode(value.into(), not));
            }
            "type" if !matches!(self.letter, 'a' | 'p' | 'r') => {
                if let Some(tag) = value.strip_prefix('#') {
                    let tag = namespaced(tag);
                    if !kind_tags().contains_key(&tag) {
                        return Err(format!("Unknown entity tag '{tag}'").into());
                    }
                    self.filters.push(Filter::KindTag(tag, not));
                } else {
                    let kind = namespaced(value);
                    if !crate::entity_packets::registries()
                        .is_none_or(|known| known.entity_types.contains_key(&kind))
                    {
                        return Err(format!("Invalid or unknown entity type '{value}'").into());
                    }
                    self.filters.push(Filter::Kind(kind, not));
                }
            }
            "scores" => {
                let inner = value
                    .strip_prefix('{')
                    .and_then(|rest| rest.strip_suffix('}'))
                    .ok_or("Expected scores in braces")?;
                let mut scores = Vec::new();
                for pair in split(inner)? {
                    let (name, range) = pair.split_once('=').ok_or("Expected a score")?;
                    scores.push((name.trim().to_owned(), Range::parse(range.trim())?));
                }
                self.filters.push(Filter::Scores(scores));
            }
            "nbt" => {
                let data = crate::snbt::parse(value)?;
                if data.fields().is_none() {
                    return Err("Expected a compound".into());
                }
                self.filters.push(Filter::Data(data, not));
            }
            "predicate" | "advancements" => {
                return Err(format!("This server cannot select by '{key}' yet").into());
            }
            "limit" | "sort" | "type" => {
                return Err(format!("Option '{key}' isn't applicable here").into());
            }
            _ => return Err(format!("Unknown option '{key}'").into()),
        }
        Ok(())
    }
}

/// Parts between commas that are not inside brackets or quotes.
fn split(text: &str) -> Result<Vec<&str>> {
    let mut parts = Vec::new();
    let (mut start, mut depth) = (0, 0_i32);
    let mut quote = None;
    let mut escaped = false;
    for (at, next) in text.char_indices() {
        match quote {
            Some(_) if escaped => escaped = false,
            Some(_) if next == '\\' => escaped = true,
            Some(open) if next == open => quote = None,
            Some(_) => {}
            None => match next {
                '"' | '\'' => quote = Some(next),
                '[' | '{' => depth += 1,
                ']' | '}' => depth -= 1,
                ',' if depth == 0 => {
                    parts.push(text[start..at].trim());
                    start = at + 1;
                }
                _ => {}
            },
        }
    }
    if quote.is_some() || depth != 0 {
        return Err("Expected end of options".into());
    }
    let last = text[start..].trim();
    if !last.is_empty() {
        parts.push(last);
    }
    Ok(parts)
}

pub(super) fn namespaced(name: &str) -> String {
    if name.contains(':') {
        name.to_owned()
    } else {
        format!("minecraft:{name}")
    }
}

impl Selector {
    pub(super) fn parse(text: &str) -> Result<Self> {
        let Some(rest) = text.strip_prefix('@') else {
            if let Ok(uuid) = Uuid::parse_str(text) {
                return Ok(Self::Uuid(uuid));
            }
            if text.is_empty() || text.len() > 16 {
                return Err("Invalid name or UUID".into());
            }
            return Ok(Self::Name(text.to_owned()));
        };
        let letter = rest.chars().next().ok_or("Missing selector type")?;
        let mut variable = Variable::new(letter)?;
        let options = &rest[letter.len_utf8()..];
        if !options.is_empty() {
            let inner = options
                .strip_prefix('[')
                .and_then(|rest| rest.strip_suffix(']'))
                .ok_or("Expected end of options")?;
            for part in split(inner)? {
                let (key, value) = part
                    .split_once('=')
                    .ok_or_else(|| format!("Expected value for option '{part}'"))?;
                variable.option(key.trim(), value.trim())?;
            }
        }
        Ok(Self::Variable(variable))
    }

    /// Whether it can only ever mean one entity.
    fn single(&self) -> bool {
        match self {
            Self::Variable(variable) => variable.limit == 1,
            _ => true,
        }
    }
}

/// The entity types behind every tag, from the data of the game.
fn kind_tags() -> &'static HashMap<String, HashSet<String>> {
    static TAGS: LazyLock<HashMap<String, HashSet<String>>> = LazyLock::new(|| {
        let source = include_str!("../../assets/entity_type_tags.json");
        serde_json::from_str(source).unwrap_or_default()
    });
    &TAGS
}

/// The kinds in a tag such as `minecraft:arrows`.
pub(in crate::runtime) fn entity_tag(tag: &str) -> Option<&'static HashSet<String>> {
    kind_tags().get(tag)
}

impl State {
    /// Where the command acts, and for whom.
    pub(in crate::runtime) fn frame(&self, source: CommandSource<'_>) -> Result<Frame> {
        if let Ok(frame) = FRAME.try_with(Clone::clone) {
            return Ok(frame);
        }
        self.frame_of(source)
    }

    /// The frame of a sender alone, whatever runs now.
    pub(super) fn frame_of(&self, source: CommandSource<'_>) -> Result<Frame> {
        match source {
            CommandSource::Console => {
                let spawn = self.world.as_ref().ok_or("World unavailable")?.spawn();
                Ok(Frame {
                    dimension: Dimension::Overworld,
                    xyz: spawn.position.map(f64::from),
                    yaw: spawn.yaw,
                    pitch: spawn.pitch,
                    entity: None,
                    eyes: false,
                })
            }
            CommandSource::Player {
                uuid, session_id, ..
            } => {
                let player = self
                    .players
                    .snapshot_of(uuid)?
                    .filter(|player| player.id == session_id)
                    .ok_or("Player is not connected")?;
                Ok(Frame {
                    dimension: player.dimension,
                    xyz: player.position.xyz,
                    yaw: player.position.yaw,
                    pitch: player.position.pitch,
                    entity: Some(player.into()),
                    eyes: false,
                })
            }
        }
    }

    pub(in crate::runtime) async fn entities_in(
        &self,
        dimension: Dimension,
    ) -> Result<Vec<Entity>> {
        let mut views = Vec::new();
        if let Some(mobs) = self.mobs_in(dimension) {
            views.extend(mobs.plugin_view()?);
            views.retain(|mob| mob["health"].as_f64().is_some_and(|health| health > 0.0));
        }
        if let Some(drops) = self.drops_in(dimension) {
            views.extend(drops.plugin_view().await?);
        }
        if let Some(tnt) = self.tnt_in(dimension) {
            views.extend(tnt.plugin_view().await?);
        }
        let mut found = Vec::with_capacity(views.len());
        for view in views {
            let number = |field: &str| view[field].as_f64().unwrap_or_default();
            let kind = view["type"].as_str().ok_or("Entity without a type")?;
            let shown = if kind == "minecraft:item" {
                view["item"]["item"].as_str().unwrap_or(kind)
            } else {
                kind
            };
            found.push(Entity {
                uuid: serde_json::from_value(view["uuid"].clone())?,
                id: view["id"].as_i64().unwrap_or_default() as i32,
                name: view["custom_name"]
                    .as_str()
                    .or_else(|| view["custom_name"]["text"].as_str())
                    .filter(|name| !name.is_empty())
                    .map_or_else(|| super::gameplay::title(shown), str::to_owned),
                kind: kind.to_owned(),
                dimension,
                xyz: [number("x"), number("y"), number("z")],
                yaw: number("yaw") as f32,
                pitch: number("pitch") as f32,
                size: [number("width"), number("height")],
            });
        }
        Ok(found)
    }

    /// Everything the text means. An empty answer is not an error here.
    pub(in crate::runtime) async fn find_entities(
        &self,
        source: CommandSource<'_>,
        text: &str,
    ) -> Result<Vec<Entity>> {
        self.find(source, &Selector::parse(text)?, false).await
    }

    async fn find(
        &self,
        source: CommandSource<'_>,
        selector: &Selector,
        only_players: bool,
    ) -> Result<Vec<Entity>> {
        let variable = match selector {
            Selector::Name(name) => {
                return Ok(self
                    .players
                    .snapshots()?
                    .into_iter()
                    .filter(|player| player.name.eq_ignore_ascii_case(name))
                    .map(Entity::from)
                    .collect());
            }
            Selector::Uuid(uuid) => {
                if let Some(player) = self.players.snapshot_of(*uuid)? {
                    return Ok(vec![player.into()]);
                }
                for dimension in Dimension::ALL {
                    let mut found = self.entities_in(dimension).await?;
                    found.retain(|entity| entity.uuid == *uuid);
                    if !found.is_empty() {
                        return Ok(found);
                    }
                }
                return Ok(Vec::new());
            }
            Selector::Variable(variable) => variable,
        };
        let frame = self.frame(source)?;
        let mut found: Vec<Entity> = if variable.letter == 's' {
            frame.entity.iter().cloned().collect()
        } else {
            let mut found: Vec<Entity> = self
                .players
                .snapshots()?
                .into_iter()
                .map(Entity::from)
                .collect();
            if !only_players && !variable.only_players() {
                for dimension in Dimension::ALL {
                    if !variable.one_world() || dimension == frame.dimension {
                        found.extend(self.entities_in(dimension).await?);
                    }
                }
            }
            found
        };
        if variable.one_world() {
            found.retain(|entity| entity.dimension == frame.dimension);
        }
        let origin = [0, 1, 2].map(|axis| variable.at[axis].unwrap_or(frame.xyz[axis]));
        if variable.volume.iter().any(Option::is_some) {
            let size = variable.volume.map(Option::unwrap_or_default);
            let low = [0, 1, 2].map(|axis| origin[axis] + size[axis].min(0.0));
            let high = [0, 1, 2].map(|axis| origin[axis] + size[axis].max(0.0) + 1.0);
            found.retain(|entity| {
                let half = entity.size[0] / 2.0;
                let from = [entity.xyz[0] - half, entity.xyz[1], entity.xyz[2] - half];
                let to = [
                    entity.xyz[0] + half,
                    entity.xyz[1] + entity.size[1],
                    entity.xyz[2] + half,
                ];
                (0..3).all(|axis| from[axis] < high[axis] && to[axis] > low[axis])
            });
        }
        // Reading all data is slow, so the other conditions go first.
        let slow = |filter: &&Filter| matches!(filter, Filter::Data(..));
        let filters = variable.filters.iter();
        for filter in filters
            .clone()
            .filter(|f| !slow(f))
            .chain(filters.filter(slow))
        {
            self.keep(&mut found, filter, origin).await?;
        }
        let distance = |entity: &Entity| distance_squared(entity.xyz, origin);
        match variable.sort {
            Sort::Nearest => found.sort_by(|a, b| distance(a).total_cmp(&distance(b))),
            Sort::Furthest => found.sort_by(|a, b| distance(b).total_cmp(&distance(a))),
            Sort::Random => found.sort_by_cached_key(|_| Uuid::new_v4()),
            Sort::Arbitrary => {}
        }
        found.truncate(variable.limit);
        Ok(found)
    }

    async fn keep(&self, found: &mut Vec<Entity>, filter: &Filter, origin: [f64; 3]) -> Result<()> {
        match filter {
            Filter::Name(name, not) => found.retain(|entity| (entity.name == *name) != *not),
            Filter::Kind(kind, not) => found.retain(|entity| (entity.kind == *kind) != *not),
            Filter::KindTag(tag, not) => {
                let kinds = kind_tags().get(tag);
                found.retain(|entity| {
                    kinds.is_some_and(|kinds| kinds.contains(&entity.kind)) != *not
                });
            }
            Filter::Tag(tag, not) => {
                let board = self.board()?;
                found.retain(|entity| {
                    let tags = board.tags(entity.uuid);
                    // `tag=` asks for entities without tags.
                    let holds = if tag.is_empty() {
                        tags.is_none_or(|tags| tags.is_empty())
                    } else {
                        tags.is_some_and(|tags| tags.contains(tag))
                    };
                    holds != *not
                });
            }
            Filter::Team(team, not) => {
                let board = self.board()?;
                found.retain(|entity| {
                    (board.team_of(&entity.owner()).unwrap_or_default() == team) != *not
                });
            }
            Filter::Mode(mode, not) => found.retain(|entity| {
                self.players
                    .game_mode_of(entity.uuid)
                    .is_some_and(|now| (now.name() == mode) != *not)
            }),
            Filter::Distance(range) => {
                found.retain(|entity| range.holds(distance_squared(entity.xyz, origin).sqrt()))
            }
            Filter::Pitch(range) => found.retain(|entity| range.turns(entity.pitch)),
            Filter::Yaw(range) => found.retain(|entity| range.turns(entity.yaw)),
            Filter::Scores(scores) => {
                let board = self.board()?;
                found.retain(|entity| {
                    let owner = entity.owner();
                    scores.iter().all(|(objective, range)| {
                        board
                            .score(&owner, objective)
                            .is_some_and(|score| range.holds(f64::from(score)))
                    })
                });
            }
            Filter::Data(wanted, not) => self.keep_by_data(found, wanted, *not).await?,
            Filter::Level(range) => {
                let inventories = self.inventories.as_ref().ok_or("Inventory unavailable")?;
                let mut kept = Vec::new();
                for entity in found.drain(..).filter(Entity::is_player) {
                    let level = inventories
                        .experience_command(entity.uuid, entity.id, "query", true, 0)
                        .await?;
                    if range.holds(f64::from(level)) {
                        kept.push(entity);
                    }
                }
                *found = kept;
            }
        }
        Ok(())
    }

    /// At least one entity.
    pub(in crate::runtime) async fn select_entities(
        &self,
        source: CommandSource<'_>,
        text: &str,
    ) -> Result<Vec<Entity>> {
        let found = self.find_entities(source, text).await?;
        if found.is_empty() {
            return Err(NO_ENTITY.into());
        }
        Ok(found)
    }

    /// Exactly one entity; a selector that could mean several is refused.
    pub(in crate::runtime) async fn select_entity(
        &self,
        source: CommandSource<'_>,
        text: &str,
    ) -> Result<Entity> {
        let selector = Selector::parse(text)?;
        if !selector.single() {
            return Err(
                "Only one entity is allowed, but the provided selector allows more than one".into(),
            );
        }
        let found = self.find(source, &selector, false).await?.pop();
        Ok(found.ok_or(NO_ENTITY)?)
    }

    pub(in crate::runtime) async fn select_players(
        &self,
        source: CommandSource<'_>,
        text: &str,
    ) -> Result<Vec<PlayerSnapshot>> {
        let selector = Selector::parse(text)?;
        if let Selector::Variable(variable) = &selector
            && !variable.only_players()
            && variable.letter != 's'
        {
            return Err(
                "Only players may be affected by this command, but the provided selector includes entities"
                    .into(),
            );
        }
        let mut players = Vec::new();
        for entity in self.find(source, &selector, true).await? {
            if entity.is_player() {
                players.extend(self.players.snapshot_of(entity.uuid)?);
            }
        }
        if players.is_empty() {
            return Err(NO_PLAYER.into());
        }
        Ok(players)
    }
}

pub(super) fn distance_squared(a: [f64; 3], b: [f64; 3]) -> f64 {
    a.iter().zip(b).map(|(a, b)| (a - b).powi(2)).sum()
}

/// Reads `~`, `^` and plain coordinates.
pub(super) fn place(frame: &Frame, args: &[String]) -> Result<[f64; 3]> {
    let [x, y, z] = args else {
        return Err("Incomplete (expected 3 coordinates)".into());
    };
    let words = [x.as_str(), y.as_str(), z.as_str()];
    let offset = |text: &str| -> Result<f64> {
        if text.is_empty() {
            return Ok(0.0);
        }
        let value: f64 = text
            .parse()
            .map_err(|_| format!("Invalid coordinate '{text}'"))?;
        if value.is_finite() {
            Ok(value)
        } else {
            Err("Invalid coordinate".into())
        }
    };
    let local = words.iter().filter(|word| word.starts_with('^')).count();
    let mut to = frame.xyz;
    if frame.eyes && local > 0 {
        to[1] += frame.entity.as_ref().map_or(0.0, eye_height);
    }
    match local {
        0 => {
            for (axis, word) in words.into_iter().enumerate() {
                to[axis] = match word.strip_prefix('~') {
                    Some(rest) => frame.xyz[axis] + offset(rest)?,
                    None => {
                        let value = offset(word)?;
                        // A whole number means the middle of the block, except for the height.
                        if axis != 1 && !word.contains('.') {
                            value + 0.5
                        } else {
                            value
                        }
                    }
                };
            }
        }
        3 => {
            let [left, up, forward] = words.map(|word| offset(&word[1..]));
            let (left, up, forward) = (left?, up?, forward?);
            let (yaw, pitch) = (
                f64::from(frame.yaw + 90.0).to_radians(),
                f64::from(-frame.pitch).to_radians(),
            );
            let rise = f64::from(-frame.pitch + 90.0).to_radians();
            let ahead = [
                yaw.cos() * pitch.cos(),
                pitch.sin(),
                yaw.sin() * pitch.cos(),
            ];
            let above = [yaw.cos() * rise.cos(), rise.sin(), yaw.sin() * rise.cos()];
            let beside = [
                -(ahead[1] * above[2] - ahead[2] * above[1]),
                -(ahead[2] * above[0] - ahead[0] * above[2]),
                -(ahead[0] * above[1] - ahead[1] * above[0]),
            ];
            for axis in 0..3 {
                to[axis] += ahead[axis] * forward + above[axis] * up + beside[axis] * left;
            }
        }
        _ => {
            return Err(
                "Cannot mix world & local coordinates (everything must either use ^ or not)".into(),
            );
        }
    }
    if to.iter().any(|axis| axis.abs() > 30_000_000.0) {
        return Err("That position is out of this world!".into());
    }
    Ok(to)
}

/// The block at written coordinates. Whole numbers name the block itself.
pub(super) fn block_place(frame: &Frame, args: &[String]) -> Result<[i32; 3]> {
    for word in args {
        if !word.starts_with(['~', '^']) && word.parse::<i32>().is_err() {
            return Err(format!("Expected a whole number, not '{word}'").into());
        }
    }
    Ok(place(frame, args)?.map(|axis| axis.floor() as i32))
}

/// Yaw and pitch, with `~` for a turn.
pub(super) fn rotation(frame: &Frame, args: &[String]) -> Result<[f32; 2]> {
    let [yaw, pitch] = args else {
        return Err("Incomplete (expected 2 angles)".into());
    };
    let angle = |text: &str, base: f32| -> Result<f32> {
        let (base, rest) = match text.strip_prefix('~') {
            Some(rest) => (base, rest),
            None => (0.0, text),
        };
        let value = if rest.is_empty() {
            0.0
        } else {
            rest.parse::<f32>()?
        };
        if value.is_finite() {
            Ok(base + value)
        } else {
            Err("Invalid angle".into())
        }
    };
    Ok([
        (angle(yaw, frame.yaw)? + 180.0).rem_euclid(360.0) - 180.0,
        angle(pitch, frame.pitch)?.clamp(-90.0, 90.0),
    ])
}

/// How an entity looks after a command.
pub(super) enum View {
    Keep,
    Turn([f32; 2]),
    Face([f64; 3]),
}

pub(super) fn eye_height(entity: &Entity) -> f64 {
    if entity.is_player() {
        1.62
    } else {
        entity.size[1] * 0.85
    }
}

/// The angles that look from one point at another.
pub(super) fn look(from: [f64; 3], to: [f64; 3]) -> [f32; 2] {
    let [dx, dy, dz] = [0, 1, 2].map(|axis| to[axis] - from[axis]);
    let flat = dx.hypot(dz);
    [
        (dz.atan2(dx).to_degrees() as f32) - 90.0,
        -(dy.atan2(flat).to_degrees() as f32),
    ]
}

#[cfg(test)]
mod tests {
    use super::*;

    fn frame(yaw: f32, pitch: f32) -> Frame {
        Frame {
            dimension: Dimension::Overworld,
            xyz: [10.0, 64.0, -5.0],
            yaw,
            pitch,
            entity: None,
            eyes: false,
        }
    }

    fn words(text: &str) -> Vec<String> {
        text.split(' ').map(str::to_owned).collect()
    }

    #[test]
    fn selectors_read_their_options() {
        let Selector::Variable(found) = Selector::parse(
            r#"@e[type=!pig, name="A, B", scores={a=1..5,b=..2}, limit=3,sort=nearest,x=1,dy=-4]"#,
        )
        .unwrap() else {
            panic!("not a variable")
        };
        assert_eq!((found.limit, found.sort), (3, Sort::Nearest));
        assert_eq!(found.at, [Some(1.0), None, None]);
        assert_eq!(found.volume, [None, Some(-4.0), None]);
        assert!(found.one_world() && !found.only_players());
        assert_eq!(found.filters[0], Filter::Kind("minecraft:pig".into(), true));
        assert_eq!(found.filters[1], Filter::Name("A, B".into(), false));
        let Filter::Scores(scores) = &found.filters[2] else {
            panic!("no scores")
        };
        assert_eq!(scores.len(), 2);
        for wrong in [
            "@",
            "@x",
            "@a[",
            "@a[limit=0]",
            "@a[distance=-1]",
            "@s[limit=1]",
            "@a[type=pig]",
            "@a[what=1]",
            "@a[name]",
            "@a[sort=up]",
            "@e[type=#none]",
            "a name that is too long",
            "@a[distance=5..1]",
            "@a[!limit=1]",
            "@a[limit=!1]",
        ] {
            assert!(Selector::parse(wrong).is_err(), "{wrong}");
        }
        assert!(Selector::parse("@e[type=#undead]").is_ok());
    }

    #[test]
    fn relative_coordinates_follow_vanilla_tilde_syntax() {
        let frame = frame(0.0, 0.0);
        assert_eq!(
            place(&frame, &words("~ ~-2.5 ~1")).unwrap(),
            [10.0, 61.5, -4.0]
        );
        // Whole numbers mean the middle of the block, but not for the height.
        assert_eq!(place(&frame, &words("4 4 4.0")).unwrap(), [4.5, 4.0, 4.0]);
        for wrong in ["~x 0 0", "NaN 0 0", "0 inf 0", "^ ~ ~", "1 2", "3e7 0 0"] {
            assert!(place(&frame, &words(wrong)).is_err(), "{wrong}");
        }
    }

    #[test]
    fn ranges_hold_their_ends_and_cross_the_turn() {
        let range = Range::parse("2..4").unwrap();
        assert!(range.holds(2.0) && range.holds(4.0) && !range.holds(4.1));
        assert!(Range::parse("..4").unwrap().holds(-9.0));
        let back = Range::parse("170..-170").unwrap_err();
        assert!(back.to_string().contains("Min"));
        let back = Range::parse("170..190").unwrap();
        assert!(back.turns(180.0) && back.turns(-175.0) && !back.turns(0.0));
        assert_eq!(whole_range("..5").unwrap(), [i32::MIN, 5]);
        assert!(whole_range("1.5").is_err());
    }

    #[test]
    fn coordinates_follow_the_source_and_its_view() {
        let near = |a: [f64; 3], b: [f64; 3]| distance_squared(a, b) < 1e-9;
        let south = frame(0.0, 0.0);
        assert_eq!(
            place(&south, &words("~1 ~ ~-1")).unwrap(),
            [11.0, 64.0, -6.0]
        );
        assert_eq!(place(&south, &words("1 2 3.0")).unwrap(), [1.5, 2.0, 3.0]);
        assert_eq!(block_place(&south, &words("-1 2 ~")).unwrap(), [-1, 2, -5]);
        assert!(block_place(&south, &words("1.5 2 3")).is_err());
        assert!(place(&south, &words("^ ~ ^")).is_err());
        // Yaw 0 looks south (+z), where the left hand points east (+x).
        assert!(near(
            place(&south, &words("^ ^ ^5")).unwrap(),
            [10.0, 64.0, 0.0]
        ));
        assert!(near(
            place(&south, &words("^1 ^ ^")).unwrap(),
            [11.0, 64.0, -5.0]
        ));
        assert!(near(
            place(&south, &words("^ ^2 ^")).unwrap(),
            [10.0, 66.0, -5.0]
        ));
        // Looking straight down, "up" points where the player faces.
        let down = frame(0.0, 90.0);
        assert!(near(
            place(&down, &words("^ ^ ^3")).unwrap(),
            [10.0, 61.0, -5.0]
        ));
        assert!(near(
            place(&down, &words("^ ^1 ^")).unwrap(),
            [10.0, 64.0, -4.0]
        ));
        assert_eq!(
            rotation(&south, &words("~190 100")).unwrap(),
            [-170.0, 90.0]
        );
        let [yaw, pitch] = look([0.0; 3], [0.0, 1.0, 1.0]);
        assert!(yaw.abs() < 1e-4 && (pitch + 45.0).abs() < 1e-4);
    }
}
