//! The official structure files: templates, pools, rules and where they stand.
//! They come from the server archive that the person already has.
use super::{
    rooms::{self, Rooms},
    template::{Template, parse_state},
};
use crate::{Result, game_data::GameData, nbt::Nbt};
use serde_json::Value;
use std::{
    collections::{BTreeMap, HashMap, HashSet},
    fs::{self, File},
    io::{Cursor, Read, Seek, Write},
    path::Path,
    sync::{Arc, Mutex, OnceLock},
};
use zerqon_blocks::{Catalog, State, StateId};

const PACK: &str = "structures-26.3.zip";
const INNER: &str = "META-INF/versions/26.3/server-26.3.jar";
const FOLDERS: [&str; 5] = [
    "structure/",
    "worldgen/structure/",
    "worldgen/structure_set/",
    "worldgen/template_pool/",
    "worldgen/processor_list/",
];
const MAX_INNER: u64 = 64 * 1024 * 1024;
const MAX_FILE: u64 = 4 * 1024 * 1024;

pub(super) fn plain(name: &str) -> &str {
    name.strip_prefix("minecraft:").unwrap_or(name)
}

/// A question about one block.
#[derive(Clone, Debug)]
pub(super) enum Test {
    Always,
    Block(String, f64),
    State(StateId, f64),
    Tag(HashSet<String>),
    Never,
}

impl Test {
    pub(super) fn holds(&self, block: Option<State<'_>>, luck: &mut dyn FnMut() -> f64) -> bool {
        match self {
            Self::Always => true,
            Self::Never => false,
            Self::Block(name, chance) => {
                block.is_some_and(|block| block.key() == name)
                    && (*chance >= 1.0 || luck() < *chance)
            }
            Self::State(state, chance) => {
                block.is_some_and(|block| block.id() == *state)
                    && (*chance >= 1.0 || luck() < *chance)
            }
            Self::Tag(names) => block.is_some_and(|block| names.contains(block.key())),
        }
    }
}

#[derive(Clone, Debug)]
pub(super) struct Rule {
    pub input: Test,
    /// What stands in the world at this place.
    pub location: Test,
    /// The greatest chance and the distance at which it is reached.
    pub far: Option<(f64, f64)>,
    pub output: StateId,
    pub loot: Option<String>,
}

#[derive(Clone, Debug)]
pub(super) enum Processor {
    /// Leaves this share of the blocks, or of those with the tag.
    Rot(f64, Option<HashSet<String>>),
    /// Never replaces these blocks of the world.
    Protected(HashSet<String>),
    Rules(Vec<Rule>),
    /// The same rules for at most so many blocks of a piece.
    Capped(u32, Vec<Rule>),
}

#[derive(Clone, Debug)]
pub(super) enum Element {
    Empty,
    Single {
        location: String,
        processors: Arc<[Processor]>,
        rigid: bool,
        /// Its air does not replace anything.
        legacy: bool,
        waterlog: Option<bool>,
    },
    List(Vec<Element>, bool),
    Feature(String, bool),
    /// A room with its properties.
    Drawn(&'static str, Arc<[&'static str]>),
    Shaft(super::shafts::Shaft),
    /// A chest below a beach.
    Treasure,
}

impl Element {
    /// Whether nothing of it shows above the ground.
    pub(super) fn hidden(&self) -> bool {
        match self {
            Self::Shaft(_) | Self::Treasure => true,
            Self::Drawn(name, _) => !name.starts_with("temple"),
            _ => false,
        }
    }

    pub(super) fn rigid(&self) -> bool {
        match self {
            Self::Empty | Self::Drawn(..) | Self::Shaft(_) | Self::Treasure => false,
            Self::Single { rigid, .. } | Self::List(_, rigid) | Self::Feature(_, rigid) => *rigid,
        }
    }
}

#[derive(Debug)]
pub(super) struct Pool {
    /// Every element as often as its weight says.
    pub elements: Vec<Arc<Element>>,
    pub fallback: String,
    height: OnceLock<i32>,
}

#[derive(Clone, Copy, Debug)]
pub(super) enum Height {
    Constant(i32),
    Between(i32, i32),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Adaptation {
    None,
    /// The ground follows the buildings.
    Beard,
    /// Rock closes around it.
    Buried,
}

#[derive(Debug)]
pub(super) struct Jigsaw {
    pub pool: String,
    pub start: Option<String>,
    pub size: u32,
    pub height: Height,
    pub projected: bool,
    pub expansion: bool,
    pub reach: i32,
    pub padding: i32,
    pub waterlog: bool,
    pub aliases: Vec<Value>,
}

#[derive(Debug)]
pub(super) enum Plan {
    Jigsaw(Box<Jigsaw>),
    /// One of the kinds whose way to build is a part of the program.
    Own(String, Value),
}

#[derive(Debug)]
pub(super) struct Structure {
    pub name: String,
    pub biomes: Vec<(bool, String)>,
    pub adaptation: Adaptation,
    pub plan: Plan,
}

#[derive(Debug)]
pub(super) struct Set {
    pub name: String,
    pub placement: Placement,
    pub structures: Vec<(String, u32)>,
}

#[derive(Debug)]
pub(super) struct Placement {
    pub spacing: i32,
    pub separation: i32,
    pub triangular: bool,
    pub salt: i32,
    pub frequency: f32,
    pub method: String,
    /// Not close to anything of another set.
    pub away: Option<(String, i32)>,
    /// Around the middle of the world instead of on a grid.
    pub rings: Option<Rings>,
}

#[derive(Debug)]
pub(super) struct Rings {
    pub distance: i32,
    pub spread: i32,
    pub count: i32,
    /// The biomes that it looks for nearby.
    pub preferred: Vec<(bool, String)>,
}

pub(crate) struct Library {
    pub(super) blocks: Arc<Catalog>,
    archive: Mutex<zip::ZipArchive<Cursor<Vec<u8>>>>,
    templates: Mutex<HashMap<String, Arc<Template>>>,
    pools: HashMap<String, Pool>,
    pub(super) structures: BTreeMap<String, Structure>,
    pub(super) sets: Vec<Set>,
    tags: BTreeMap<String, Vec<String>>,
    pub(super) rooms: Rooms,
}

impl std::fmt::Debug for Library {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "Library({} structures)", self.structures.len())
    }
}

/// Copies what structures need out of the server archive, once.
fn pack(directory: &Path) -> Result<Vec<u8>> {
    let path = directory.join(PACK);
    if let Ok(bytes) = fs::read(&path)
        && zip::ZipArchive::new(Cursor::new(&bytes)).is_ok_and(|archive| archive.len() > 1000)
    {
        return Ok(bytes);
    }
    let mut outer = zip::ZipArchive::new(File::open(directory.join("server.jar"))?)?;
    let inner = outer.by_name(INNER)?;
    if inner.size() > MAX_INNER {
        return Err("the server archive is larger than expected".into());
    }
    let mut bytes = Vec::new();
    inner.take(MAX_INNER).read_to_end(&mut bytes)?;
    let mut inner = zip::ZipArchive::new(Cursor::new(bytes))?;
    let mut out = zip::ZipWriter::new(Cursor::new(Vec::new()));
    for index in 0..inner.len() {
        let file = inner.by_index_raw(index)?;
        let name = file.name()?.into_owned();
        let Some(rest) = name.strip_prefix("data/minecraft/") else {
            continue;
        };
        let wanted = FOLDERS.iter().any(|folder| rest.starts_with(folder))
            || rest.starts_with("tags/worldgen/structure/");
        if wanted && !name.ends_with('/') && file.size() <= MAX_FILE {
            out.raw_copy_file(file)?;
        }
    }
    let bytes = out.finish()?.into_inner();
    // The next start is faster with it, but works without it as well.
    let kept = tempfile::NamedTempFile::new_in(directory).and_then(|mut file| {
        file.write_all(&bytes)?;
        file.as_file().sync_all()?;
        file.persist(&path).map_err(|error| error.error)
    });
    if let Err(error) = kept {
        tracing::debug!(%error, "Could not keep the structure files");
    }
    Ok(bytes)
}

fn read<R: Read + Seek>(archive: &mut zip::ZipArchive<R>, name: &str) -> Result<Vec<u8>> {
    let mut bytes = Vec::new();
    archive
        .by_name(name)?
        .take(MAX_FILE + 1)
        .read_to_end(&mut bytes)?;
    if bytes.len() as u64 > MAX_FILE {
        return Err("a structure file is too large".into());
    }
    Ok(bytes)
}

fn text(value: &Value) -> Result<String> {
    Ok(plain(value.as_str().ok_or("a structure file lacks a name")?).to_owned())
}

struct Reader<'a> {
    blocks: &'a Catalog,
    data: &'a GameData,
    lists: HashMap<String, Arc<[Processor]>>,
    templates: HashSet<String>,
}

impl Reader<'_> {
    fn tag(&self, value: &Value) -> HashSet<String> {
        let name = value.as_str().unwrap_or_default();
        let name = name.strip_prefix('#').unwrap_or(name);
        self.data.block_tag(name).cloned().unwrap_or_default()
    }

    fn state(&self, value: &Value) -> Result<StateId> {
        if let Some(name) = value.as_str() {
            return parse_state(self.blocks, name);
        }
        let name = value["id"].as_str().or(value["Name"].as_str());
        let fields = value["properties"].as_object();
        let fields = fields.or(value["Properties"].as_object());
        let properties = fields
            .into_iter()
            .flatten()
            .filter_map(|(key, value)| Some((key.clone(), value.as_str()?.to_owned())))
            .collect();
        Ok(self
            .blocks
            .resolve(name.ok_or("a rule lacks a block")?, &properties)?)
    }

    fn test(&self, value: &Value) -> Result<Test> {
        let kind = value["predicate_type"].as_str().unwrap_or_default();
        let chance = value["probability"].as_f64().unwrap_or(1.0);
        let block = || -> Result<String> { Ok(format!("minecraft:{}", text(&value["block"])?)) };
        Ok(match plain(kind) {
            "always_true" => Test::Always,
            "block_match" | "random_block_match" => Test::Block(block()?, chance),
            "blockstate_match" | "random_blockstate_match" => {
                Test::State(self.state(&value["block_state"])?, chance)
            }
            "tag_match" => Test::Tag(self.tag(&value["tag"])),
            other => {
                tracing::debug!(other, "Unknown structure test");
                Test::Never
            }
        })
    }

    fn rules(&self, value: &Value) -> Result<Vec<Rule>> {
        let rules = value["rules"].as_array().into_iter().flatten();
        rules
            .map(|rule| {
                let far = &rule["position_predicate"];
                Ok(Rule {
                    input: self.test(&rule["input_predicate"])?,
                    location: self.test(&rule["location_predicate"])?,
                    far: far["max_dist"]
                        .as_f64()
                        .map(|distance| (far["max_chance"].as_f64().unwrap_or(0.0), distance)),
                    output: self.state(&rule["output_state"])?,
                    loot: rule["block_entity_modifier"]["loot_table"]
                        .as_str()
                        .map(|name| plain(name).to_owned()),
                })
            })
            .collect()
    }

    fn processors(&self, value: &Value) -> Result<Arc<[Processor]>> {
        if let Some(name) = value.as_str() {
            let list = self.lists.get(plain(name)).cloned();
            return Ok(list.unwrap_or_else(|| Arc::from([])));
        }
        let list = value["processors"].as_array().or(value.as_array());
        let mut out = Vec::new();
        for value in list.into_iter().flatten() {
            let kind = value["processor_type"].as_str().unwrap_or_default();
            out.push(match plain(kind) {
                "rule" => Processor::Rules(self.rules(value)?),
                "block_rot" => Processor::Rot(
                    value["integrity"].as_f64().unwrap_or(1.0),
                    value.get("rottable_blocks").map(|tag| self.tag(tag)),
                ),
                "protected_blocks" => Processor::Protected(self.tag(&value["value"])),
                "capped" => Processor::Capped(
                    value["limit"].as_u64().unwrap_or(1) as u32,
                    self.rules(&value["delegate"])?,
                ),
                _ => continue,
            });
        }
        Ok(out.into())
    }

    fn element(&self, value: &Value) -> Result<Element> {
        let kind = value["element_type"].as_str().unwrap_or_default();
        let rigid = value["projection"].as_str() != Some("terrain_matching");
        Ok(match plain(kind) {
            kind @ ("single_pool_element" | "legacy_single_pool_element") => Element::Single {
                location: text(&value["location"])?,
                processors: self.processors(&value["processors"])?,
                rigid,
                legacy: kind.starts_with("legacy"),
                waterlog: value["override_liquid_settings"]
                    .as_str()
                    .map(|mode| plain(mode) == "apply_waterlogging"),
            },
            "list_pool_element" => Element::List(
                value["elements"]
                    .as_array()
                    .into_iter()
                    .flatten()
                    .map(|value| self.element(value))
                    .collect::<Result<_>>()?,
                rigid,
            ),
            "feature_pool_element" => Element::Feature(text(&value["feature"])?, rigid),
            _ => Element::Empty,
        })
    }

    fn pool(&self, value: &Value) -> Result<Pool> {
        let mut elements = Vec::new();
        for entry in value["elements"].as_array().into_iter().flatten() {
            // The official files name one template that they do not have.
            if let Some(name) = entry["element"]["location"].as_str()
                && !self.templates.contains(plain(name))
            {
                continue;
            }
            let element = Arc::new(self.element(&entry["element"])?);
            let weight = entry["weight"].as_u64().unwrap_or(1).min(150);
            elements.extend((0..weight).map(|_| Arc::clone(&element)));
        }
        Ok(Pool {
            elements,
            fallback: text(&value["fallback"])?,
            height: OnceLock::new(),
        })
    }
}

fn anchor(value: &Value) -> i32 {
    let above = |key: &str, base: i64| value[key].as_i64().map(|offset| (base + offset) as i32);
    above("absolute", 0)
        .or_else(|| above("above_bottom", -64))
        .or_else(|| value["below_top"].as_i64().map(|down| (319 - down) as i32))
        .unwrap_or(0)
}

pub(super) fn height(value: &Value) -> Height {
    match (value.get("min_inclusive"), value.get("max_inclusive")) {
        (Some(low), Some(high)) => Height::Between(anchor(low), anchor(high)),
        _ => Height::Constant(anchor(value.get("value").unwrap_or(value))),
    }
}

/// One biome, one tag or a list of biomes.
fn biomes(value: &Value) -> Vec<(bool, String)> {
    let list = match value {
        Value::Array(list) => list.as_slice(),
        one => std::slice::from_ref(one),
    };
    list.iter()
        .filter_map(Value::as_str)
        .map(|biome| match biome.strip_prefix('#') {
            Some(tag) => (true, tag.to_owned()),
            None => (false, biome.to_owned()),
        })
        .collect()
}

fn structure(name: &str, value: &Value) -> Result<Structure> {
    let kind = text(&value["type"])?;
    let adaptation = match value["terrain_adaptation"].as_str() {
        Some("beard_thin" | "beard_box") => Adaptation::Beard,
        Some("bury" | "encapsulate") => Adaptation::Buried,
        _ => Adaptation::None,
    };
    let plan = if kind == "jigsaw" {
        let reach = &value["max_distance_from_center"];
        let padding = &value["dimension_padding"];
        Plan::Jigsaw(Box::new(Jigsaw {
            pool: text(&value["start_pool"])?,
            start: value["start_jigsaw_name"].as_str().map(str::to_owned),
            size: value["size"].as_u64().unwrap_or(0).min(20) as u32,
            height: height(&value["start_height"]),
            projected: value.get("project_start_to_heightmap").is_some(),
            expansion: value["use_expansion_hack"].as_bool().unwrap_or(false),
            reach: reach
                .as_i64()
                .or(reach["horizontal"].as_i64())
                .unwrap_or(80)
                .clamp(1, 128) as i32,
            padding: padding.as_i64().or(padding["bottom"].as_i64()).unwrap_or(0) as i32,
            waterlog: value["liquid_settings"].as_str() != Some("ignore_waterlogging"),
            aliases: value["pool_aliases"]
                .as_array()
                .cloned()
                .unwrap_or_default(),
        }))
    } else {
        Plan::Own(kind, value.clone())
    };
    Ok(Structure {
        name: name.to_owned(),
        biomes: biomes(&value["biomes"]),
        adaptation,
        plan,
    })
}

fn set(name: &str, value: &Value) -> Result<Option<Set>> {
    let placement = &value["placement"];
    let number = |key: &str| placement[key].as_i64().unwrap_or(0) as i32;
    let rings = match plain(placement["type"].as_str().unwrap_or_default()) {
        "random_spread" => None,
        "concentric_rings" => Some(Rings {
            distance: number("distance"),
            spread: number("spread"),
            count: number("count").clamp(0, 4095),
            preferred: biomes(&placement["preferred_biomes"]),
        }),
        _ => return Ok(None),
    };
    let zone = &placement["exclusion_zone"];
    let structures = value["structures"].as_array().into_iter().flatten();
    Ok(Some(Set {
        name: name.to_owned(),
        placement: Placement {
            spacing: number("spacing").max(1),
            separation: number("separation").max(0),
            triangular: placement["spread_type"] == "triangular",
            salt: number("salt"),
            frequency: placement["frequency"].as_f64().unwrap_or(1.0) as f32,
            method: placement["frequency_reduction_method"]
                .as_str()
                .unwrap_or("default")
                .to_owned(),
            away: zone["other_set"].as_str().map(|other| {
                let chunks = zone["chunk_count"].as_i64().unwrap_or(1) as i32;
                (plain(other).to_owned(), chunks)
            }),
            rings,
        },
        structures: structures
            .map(|entry| {
                let weight = entry["weight"].as_u64().unwrap_or(1) as u32;
                Ok((text(&entry["structure"])?, weight))
            })
            .collect::<Result<_>>()?,
    }))
}

impl Library {
    pub(crate) fn open(directory: &Path, blocks: Arc<Catalog>, data: &GameData) -> Result<Self> {
        let mut archive = zip::ZipArchive::new(Cursor::new(pack(directory)?))?;
        let mut files = BTreeMap::<&str, BTreeMap<String, Value>>::new();
        let mut names = Vec::new();
        for index in 0..archive.len() {
            names.push(archive.by_index_raw(index)?.name()?.into_owned());
        }
        let templates = names.iter().filter_map(|name| {
            let name = name.strip_prefix("data/minecraft/structure/")?;
            Some(name.strip_suffix(".nbt")?.to_owned())
        });
        let templates = templates.collect();
        for name in names {
            let Some(rest) = name
                .strip_prefix("data/minecraft/")
                .and_then(|rest| rest.strip_suffix(".json"))
            else {
                continue;
            };
            let folders = FOLDERS[1..].iter().chain(&["tags/worldgen/structure/"]);
            for folder in folders {
                if let Some(key) = rest.strip_prefix(folder) {
                    let value = serde_json::from_slice(&read(&mut archive, &name)?)?;
                    files
                        .entry(folder)
                        .or_default()
                        .insert(key.to_owned(), value);
                    break;
                }
            }
        }
        let mut take = |folder: &str| files.remove(folder).unwrap_or_default();
        let mut reader = Reader {
            blocks: &blocks,
            data,
            lists: HashMap::new(),
            templates,
        };
        for (name, value) in take(FOLDERS[4]) {
            let list = reader.processors(&value)?;
            reader.lists.insert(name, list);
        }
        let mut pools = HashMap::new();
        for (name, value) in take(FOLDERS[3]) {
            pools.insert(name, reader.pool(&value)?);
        }
        let mut structures = BTreeMap::new();
        for (name, value) in take(FOLDERS[1]) {
            let read = structure(&name, &value)?;
            structures.insert(name, read);
        }
        let mut sets = Vec::new();
        for (name, value) in take(FOLDERS[2]) {
            sets.extend(set(&name, &value)?);
        }
        let tags = take("tags/worldgen/structure/")
            .into_iter()
            .map(|(name, value)| {
                let values = value["values"].as_array().into_iter().flatten();
                let values = values.filter_map(Value::as_str).map(str::to_owned);
                (name, values.collect())
            })
            .collect();
        Ok(Self {
            rooms: rooms::read(&blocks)?,
            blocks,
            archive: Mutex::new(archive),
            templates: Mutex::default(),
            pools,
            structures,
            sets,
            tags,
        })
    }

    pub(super) fn pool(&self, name: &str) -> Option<&Pool> {
        self.pools.get(plain(name))
    }

    pub(super) fn template(&self, name: &str) -> Result<Arc<Template>> {
        let name = plain(name);
        let mut known = self
            .templates
            .lock()
            .map_err(|_| "template lock poisoned")?;
        if let Some(template) = known.get(name) {
            return Ok(Arc::clone(template));
        }
        let packed = {
            let mut archive = self.archive.lock().map_err(|_| "template lock poisoned")?;
            read(
                &mut archive,
                &format!("data/minecraft/structure/{name}.nbt"),
            )?
        };
        let mut raw = Vec::new();
        flate2::read::GzDecoder::new(&packed[..])
            .take(64 * 1024 * 1024)
            .read_to_end(&mut raw)?;
        // A file has a name in front of its fields, which is empty here.
        let length = raw.get(1..3).ok_or("a structure file is empty")?;
        let start = 3 + usize::from(u16::from_be_bytes([length[0], length[1]]));
        let fields = Nbt::decode_fields(&mut raw.get(start..).ok_or("a structure file is cut")?)?;
        let template = Arc::new(
            Template::read(&fields, &self.blocks).map_err(|error| format!("{name}: {error}"))?,
        );
        known.insert(name.to_owned(), Arc::clone(&template));
        Ok(template)
    }

    pub(crate) fn has_template(&self, name: &str) -> bool {
        self.archive.lock().is_ok_and(|archive| {
            archive
                .index_for_name(&format!("data/minecraft/structure/{}.nbt", plain(name)))
                .is_some()
        })
    }

    pub(crate) fn template_names(&self, folder: &str) -> Vec<String> {
        let start = format!("data/minecraft/structure/{folder}");
        let Ok(archive) = self.archive.lock() else {
            return Vec::new();
        };
        archive
            .file_names()
            .filter_map(|name| {
                let name = name.ok()?;
                let rest = name.strip_prefix(&*start)?.strip_suffix(".nbt")?;
                Some(format!("{folder}{rest}"))
            })
            .collect()
    }

    /// The height of the tallest element.
    pub(super) fn tallest(&self, pool: &Pool) -> Result<i32> {
        if let Some(height) = pool.height.get() {
            return Ok(*height);
        }
        let mut tallest = 0;
        for element in &pool.elements {
            if !matches!(**element, Element::Empty) {
                tallest = tallest.max(self.size(element)?[1]);
            }
        }
        Ok(*pool.height.get_or_init(|| tallest))
    }

    pub(super) fn size(&self, element: &Element) -> Result<[i32; 3]> {
        Ok(match element {
            Element::Empty
            | Element::Feature(..)
            | Element::Drawn(..)
            | Element::Shaft(_)
            | Element::Treasure => [1, 1, 1],
            Element::Single { location, .. } => self.template(location)?.size,
            Element::List(elements, _) => {
                let mut size = [0; 3];
                for element in elements {
                    let one = self.size(element)?;
                    size = std::array::from_fn(|axis| size[axis].max(one[axis]));
                }
                size
            }
        })
    }

    /// The structures that a name or, after `#`, a tag stands for.
    pub(crate) fn named(&self, name: &str) -> Vec<&str> {
        let Some(tag) = name.strip_prefix('#') else {
            let known = self.structures.get_key_value(plain(name));
            return known.map(|(name, _)| name.as_str()).into_iter().collect();
        };
        let mut open = vec![plain(tag)];
        let mut seen = HashSet::new();
        let mut found = Vec::new();
        while let Some(tag) = open.pop() {
            for value in self.tags.get(tag).into_iter().flatten() {
                match value.strip_prefix('#') {
                    Some(inner) if seen.insert(inner) => open.push(plain(inner)),
                    Some(_) => {}
                    None => found.push(plain(value)),
                }
            }
        }
        found
    }

    pub(crate) fn names(&self) -> impl Iterator<Item = &str> {
        self.structures.keys().map(String::as_str)
    }

    pub(crate) fn tags(&self) -> impl Iterator<Item = &str> {
        self.tags.keys().map(String::as_str)
    }

    pub(crate) fn pools(&self) -> impl Iterator<Item = &str> {
        self.pools.keys().map(String::as_str)
    }

    pub(crate) fn has_pool(&self, name: &str) -> bool {
        self.pool(name).is_some()
    }
}
