use std::{
    collections::{BTreeMap, HashSet},
    fs,
    path::Path,
};

use serde::Deserialize;
use zerqon_protocol::codec::{put_string, put_varint};

use zerqon_world::{EndPalette, FlatPalette, LandPalette, NetherPalette, NormalPalette};

#[derive(Debug, thiserror::Error)]
pub enum DataError {
    #[error("invalid game data: {0}")]
    Invalid(String),
    #[error(transparent)]
    Io(#[from] std::io::Error),
    #[error(transparent)]
    Json(#[from] serde_json::Error),
}

pub struct BlockResolver {
    blocks: BTreeMap<String, Block>,
}
impl BlockResolver {
    pub fn load(path: &Path) -> Result<Self, DataError> {
        let identity: Identity = read_json(&path.join("prepared.json"))?;
        identity.validate()?;
        let blocks: BTreeMap<String, Block> =
            read_json(&path.join("generated/reports/blocks.json"))?;
        let mut ids = HashSet::new();
        for (name, block) in &blocks {
            identifier(name)?;
            if block.states.is_empty() {
                return Err(invalid("block has no states"));
            }
            if block.states.iter().filter(|state| state.default).count() != 1 {
                return Err(invalid("block requires exactly one default state"));
            }
            let mut properties = HashSet::new();
            for state in &block.states {
                if state.id >= 1_048_576
                    || !ids.insert(state.id)
                    || !properties.insert(&state.properties)
                {
                    return Err(invalid("duplicate or invalid block state"));
                }
            }
        }
        if blocks.is_empty() {
            return Err(invalid("empty block registry"));
        }
        Ok(Self { blocks })
    }
    pub fn resolve(&self, name: &str, properties: &BTreeMap<String, String>) -> Option<u32> {
        let block = self.blocks.get(name)?;
        let default = block.states.iter().find(|state| state.default)?;
        if properties.is_empty() {
            return Some(default.id);
        }
        if properties
            .keys()
            .any(|name| !default.properties.contains_key(name))
        {
            return None;
        }
        block
            .states
            .iter()
            .find(|state| {
                default.properties.iter().all(|(name, value)| {
                    state.properties.get(name) == Some(properties.get(name).unwrap_or(value))
                })
            })
            .map(|state| state.id)
    }
}

pub struct GameData {
    pub flat: FlatPalette,
    pub normal: Option<NormalPalette>,
    /// Everything that the land of new worlds is made of.
    pub land: Option<std::sync::Arc<LandPalette>>,
    pub nether: Option<NetherPalette>,
    pub end: Option<EndPalette>,
    pub plains_biome: i32,
    pub dimension_types: [i32; 3],
    pub overworld_clock: Option<i32>,
    pub block_bits: u8,
    pub max_block_state: u32,
    configuration: Vec<Vec<u8>>,
    full_configuration: Option<Vec<Vec<u8>>>,
    block_flags: Vec<u8>,
    /// In the order of their network identifiers.
    biomes: Vec<String>,
    entity_types: BTreeMap<String, i32>,
    block_defaults: BTreeMap<String, u32>,
    menu_types: BTreeMap<String, i32>,
    particle_types: BTreeMap<String, i32>,
    block_types: BTreeMap<String, i32>,
    block_entity_states: BTreeMap<u32, i32>,
    block_tags: NamedTags,
    biome_tags: NamedTags,
    dialogs: BTreeMap<String, i32>,
    /// The numbers of the looks that some mobs have.
    looks: BTreeMap<String, BTreeMap<String, i32>>,
    item_tags: NamedTags,
    container_types: [Option<i32>; 12],
    songs: BTreeMap<String, Song>,
    /// Width and height of every painting in blocks.
    paintings: BTreeMap<String, [i32; 2]>,
}

/// A song that a jukebox plays.
#[derive(Clone, Copy, Debug)]
pub struct Song {
    /// The number that clients know it by.
    pub id: i32,
    /// How long the jukebox counts as playing.
    pub ticks: u64,
    /// The reading of a comparator.
    pub signal: u8,
}

/// Every kind of block with slots that a player can look into.
pub const STORAGE_KINDS: [&str; 12] = [
    "minecraft:chest",
    "minecraft:trapped_chest",
    "minecraft:barrel",
    "minecraft:furnace",
    "minecraft:blast_furnace",
    "minecraft:smoker",
    "minecraft:brewing_stand",
    "minecraft:hopper",
    "minecraft:dispenser",
    "minecraft:dropper",
    "minecraft:shulker_box",
    "minecraft:crafter",
];

/// The block entity type of a block, if it has one at all.
fn block_entity_name(block: &str) -> &str {
    let name = block.trim_start_matches("minecraft:");
    match name {
        "spawner" => "minecraft:mob_spawner",
        "moving_piston" => "minecraft:piston",
        "soul_campfire" => "minecraft:campfire",
        "bee_nest" => "minecraft:beehive",
        "suspicious_sand" | "suspicious_gravel" => "minecraft:brushable_block",
        "repeating_command_block" | "chain_command_block" => "minecraft:command_block",
        // This one is no wooden shelf and has a type of its own.
        "piston" => "",
        "chiseled_bookshelf" | "piston_head" => block,
        _ if name.ends_with("_hanging_sign") => "minecraft:hanging_sign",
        _ if name.ends_with("_sign") => "minecraft:sign",
        _ if name.ends_with("_head") || name.ends_with("_skull") => "minecraft:skull",
        _ if name.ends_with("_banner") => "minecraft:banner",
        _ if name.ends_with("_shulker_box") => "minecraft:shulker_box",
        _ if name.ends_with("_shelf") => "minecraft:shelf",
        _ if name.ends_with("copper_chest") => "minecraft:chest",
        _ if name.ends_with("copper_golem_statue") => "minecraft:copper_golem_statue",
        _ => block,
    }
}

impl GameData {
    pub fn container_key(&self, state: u32) -> Option<&'static str> {
        let kind = self.block_entity_type(state)?;
        STORAGE_KINDS
            .into_iter()
            .zip(self.container_types)
            .find_map(|(key, id)| (id == Some(kind)).then_some(key))
    }
    pub fn song(&self, name: &str) -> Option<Song> {
        self.songs.get(name).copied()
    }
    pub fn menu_type(&self, name: &str) -> Option<i32> {
        self.menu_types.get(name).copied()
    }
    pub fn particle_type(&self, name: &str) -> Option<i32> {
        self.particle_types.get(name).copied()
    }
    pub fn block_type(&self, name: &str) -> Option<i32> {
        self.block_types.get(name).copied()
    }
    pub fn block_entity_type(&self, state: u32) -> Option<i32> {
        self.block_entity_states.get(&state).copied()
    }
    pub(crate) fn item_tag(&self, tag: &str) -> Option<&HashSet<String>> {
        self.item_tags.get(tag)
    }
    /// The names of all blocks that a tag such as `minecraft:logs` holds.
    pub(crate) fn block_tag(&self, tag: &str) -> Option<&HashSet<String>> {
        self.block_tags.get(tag)
    }
    pub(crate) fn biome_tag(&self, tag: &str) -> Option<&HashSet<String>> {
        self.biome_tags.get(tag)
    }
    /// Whether a biome has this name or stands in the tag of this name.
    pub(crate) fn is_biome(&self, biome: &str, name: &str, tag: bool) -> bool {
        if tag {
            let biomes = self.biome_tags.get(name);
            biomes.is_some_and(|biomes| biomes.contains(biome))
        } else {
            biome == name
        }
    }
    pub(crate) fn dialog(&self, name: &str) -> Option<i32> {
        self.dialogs.get(name).copied()
    }
    pub(crate) fn look(&self, registry: &str, name: &str) -> Option<i32> {
        let entries = self.looks.get(registry)?;
        entries.get(&format!("minecraft:{name}")).copied()
    }
    pub(crate) fn has_painting(&self, name: &str) -> bool {
        self.paintings.contains_key(name)
    }
    /// Width and height of a painting in blocks.
    pub(crate) fn painting(&self, name: &str) -> [i32; 2] {
        self.paintings.get(name).copied().unwrap_or([1, 1])
    }
    /// The paintings that appear when somebody hangs one up.
    pub(crate) fn paintings(&self) -> impl Iterator<Item = (&str, [i32; 2])> {
        // These four exist only for commands.
        let hidden = |name: &str| {
            let name = name.trim_start_matches("minecraft:");
            matches!(name, "earth" | "fire" | "water" | "wind")
        };
        let all = self.paintings.iter();
        all.map(|(name, size)| (name.as_str(), *size))
            .filter(move |(name, _)| !hidden(name))
    }
    pub fn entity_type(&self, name: &str) -> Option<i32> {
        self.entity_types.get(name).copied()
    }

    pub fn biome_names(&self) -> impl Iterator<Item = &str> {
        self.biomes.iter().map(String::as_str)
    }

    /// How many bits hold the number of any biome.
    pub fn biome_bits(&self) -> u8 {
        let last = self.biomes.len().saturating_sub(1).max(1);
        (usize::BITS - last.leading_zeros()) as u8
    }

    pub fn biome_name(&self, id: i32) -> Option<&str> {
        let name = self.biomes.get(usize::try_from(id).ok()?)?;
        Some(name)
    }

    pub fn biome_number(&self, name: &str) -> Option<i32> {
        let number = self.biomes.iter().position(|biome| biome == name)?;
        i32::try_from(number).ok()
    }

    pub fn default_block_state(&self, name: &str) -> Option<u32> {
        self.block_defaults.get(name).copied()
    }

    pub fn load(path: &Path) -> Result<Self, DataError> {
        Self::load_with_custom(path, &[])
    }

    pub fn load_with_custom(
        path: &Path,
        custom: &[zerqon_inventory::CustomEnchantment],
    ) -> Result<Self, DataError> {
        let prepared: Identity = read_json(&path.join("prepared.json"))?;
        prepared.validate()?;
        let registry_data: RegistryFile = read_json(&path.join("registries-sync.json"))?;
        registry_data.identity.validate()?;
        let tags: TagsFile = read_json(&path.join("tags-sync.json"))?;
        let blocks: BTreeMap<String, Block> =
            read_json(&path.join("generated/reports/blocks.json"))?;
        let builtins: BTreeMap<String, BuiltinRegistry> =
            read_json(&path.join("generated/reports/registries.json"))?;
        let entity_registry = builtins
            .get("minecraft:entity_type")
            .ok_or_else(|| invalid("missing entity type registry"))?;
        let ids = |key: &str| -> Result<BTreeMap<String, i32>, DataError> {
            let mut result = BTreeMap::new();
            let mut seen = HashSet::new();
            if let Some(registry) = builtins.get(key) {
                for (name, entry) in &registry.entries {
                    identifier(name)?;
                    if !(0..1_048_576).contains(&entry.protocol_id)
                        || !seen.insert(entry.protocol_id)
                    {
                        return Err(invalid("invalid builtin registry ID"));
                    }
                    result.insert(name.clone(), entry.protocol_id);
                }
            }
            Ok(result)
        };
        let menu_types = ids("minecraft:menu")?;
        let particle_types = ids("minecraft:particle_type")?;
        crate::entity_packets::install(crate::entity_packets::Registries {
            damage_types: registry_data
                .registries
                .iter()
                .find(|registry| registry.name == "minecraft:damage_type")
                .map(|registry| {
                    registry
                        .entries
                        .iter()
                        .enumerate()
                        .map(|(index, entry)| (entry.id.clone(), index as i32))
                        .collect()
                })
                .unwrap_or_default(),
            sounds: ids("minecraft:sound_event")?,
            items: ids("minecraft:item")?,
            entity_types: ids("minecraft:entity_type")?,
        });
        let paintings = registry_data
            .registries
            .iter()
            .filter(|registry| registry.name == "minecraft:painting_variant")
            .flat_map(|registry| &registry.entries)
            .map(|entry| {
                let side = |key: &str| {
                    let side = entry.data.get(key).and_then(serde_json::Value::as_i64);
                    side.map_or(1, |side| side.clamp(1, 16) as i32)
                };
                (entry.id.clone(), [side("width"), side("height")])
            })
            .collect();
        let mut songs = BTreeMap::new();
        for (id, entry) in registry_data
            .registries
            .iter()
            .filter(|registry| registry.name == "minecraft:jukebox_song")
            .flat_map(|registry| (0..).zip(&registry.entries))
        {
            let number = |key: &str| entry.data.get(key).and_then(serde_json::Value::as_f64);
            let (Some(seconds), Some(signal)) =
                (number("length_in_seconds"), number("comparator_output"))
            else {
                continue;
            };
            let song = Song {
                id,
                // It ends one second after the last sound.
                ticks: (seconds * 20.0).ceil() as u64 + 20,
                signal: signal.clamp(0.0, 15.0) as u8,
            };
            songs.insert(entry.id.clone(), song);
        }
        let block_types = ids("minecraft:block")?;
        let named_tags = |registry: &str, ids: &BTreeMap<String, i32>| -> NamedTags {
            let names: BTreeMap<i32, &String> = ids.iter().map(|(name, id)| (*id, name)).collect();
            tags.registries
                .iter()
                .filter(|tags| tags.name == registry)
                .flat_map(|registry| &registry.tags)
                .map(|tag| {
                    let names = tag.ids.iter().filter_map(|id| names.get(id));
                    (
                        tag.name.clone(),
                        names.map(|name| (*name).clone()).collect(),
                    )
                })
                .collect()
        };
        let block_tags = named_tags("minecraft:block", &block_types);
        let item_tags = named_tags("minecraft:item", &ids("minecraft:item")?);
        let synced = |name: &str| -> BTreeMap<String, i32> {
            let registries = registry_data.registries.iter();
            registries
                .filter(|registry| registry.name == name)
                .flat_map(|registry| {
                    registry
                        .entries
                        .iter()
                        .map(|entry| entry.id.clone())
                        .zip(0..)
                })
                .collect()
        };
        let biome_tags = named_tags(
            "minecraft:worldgen/biome",
            &synced("minecraft:worldgen/biome"),
        );
        let dialogs = synced("minecraft:dialog");
        let block_entities = ids("minecraft:block_entity_type")?;
        let container_types = STORAGE_KINDS.map(|key| block_entities.get(key).copied());
        let block_entity_states = blocks
            .iter()
            .filter_map(|(name, block)| {
                let id = block_entities.get(block_entity_name(name))?;
                Some((block, *id))
            })
            .flat_map(|(block, id)| block.states.iter().map(move |state| (state.id, id)))
            .collect::<BTreeMap<_, _>>();
        let mut entity_types = BTreeMap::new();
        let mut entity_ids = HashSet::new();
        for (name, entry) in &entity_registry.entries {
            identifier(name)?;
            if !(0..1_048_576).contains(&entry.protocol_id) || !entity_ids.insert(entry.protocol_id)
            {
                return Err(invalid("invalid or duplicate entity type ID"));
            }
            entity_types.insert(name.clone(), entry.protocol_id);
        }
        if !entity_types.contains_key("minecraft:player") {
            return Err(invalid("missing player entity type"));
        }
        let default = |name: &str| -> Result<u32, DataError> {
            let states = &blocks
                .get(name)
                .ok_or_else(|| invalid(format!("missing {name}")))?
                .states;
            let mut defaults = states.iter().filter(|state| state.default);
            let value = defaults
                .next()
                .ok_or_else(|| invalid(format!("missing default for {name}")))?;
            if defaults.next().is_some() {
                return Err(invalid(format!("duplicate default for {name}")));
            }
            Ok(value.id)
        };
        let flat = FlatPalette {
            air: default("minecraft:air")?,
            bedrock: default("minecraft:bedrock")?,
            stone: default("minecraft:stone")?,
            dirt: default("minecraft:dirt")?,
            grass: default("minecraft:grass_block")?,
        };
        let max_block_state = blocks
            .values()
            .flat_map(|block| &block.states)
            .map(|state| state.id)
            .max()
            .ok_or_else(|| invalid("empty block registry"))?;
        if max_block_state >= 1_048_576 {
            return Err(invalid("block state ID exceeds supported bound"));
        }
        let mut block_flags = vec![0; max_block_state as usize + 1];
        for (name, block) in &blocks {
            let air = matches!(
                name.as_str(),
                "minecraft:air" | "minecraft:cave_air" | "minecraft:void_air"
            );
            let fluid = matches!(
                name.as_str(),
                "minecraft:water"
                    | "minecraft:lava"
                    | "minecraft:bubble_column"
                    | "minecraft:kelp"
                    | "minecraft:kelp_plant"
                    | "minecraft:seagrass"
                    | "minecraft:tall_seagrass"
            );
            for state in &block.states {
                let flags = &mut block_flags[state.id as usize];
                if *flags != 0 {
                    return Err(invalid(format!("duplicate block state ID {}", state.id)));
                }
                *flags = 1
                    | (u8::from(air) << 1)
                    | (u8::from(
                        fluid
                            || state
                                .properties
                                .get("waterlogged")
                                .is_some_and(|value| value == "true"),
                    ) << 2);
            }
        }
        for state in block_entity_states.keys() {
            block_flags[*state as usize] |= 8;
        }
        let plains_biome = registry_id(
            &registry_data.registries,
            "minecraft:worldgen/biome",
            "minecraft:plains",
        )?;
        let overworld_dimension = registry_id(
            &registry_data.registries,
            "minecraft:dimension_type",
            "minecraft:overworld",
        )?;
        let dimension_types = [
            "minecraft:overworld",
            "minecraft:the_nether",
            "minecraft:the_end",
        ]
        .map(|name| {
            registry_id(&registry_data.registries, "minecraft:dimension_type", name)
                .unwrap_or(overworld_dimension)
        });
        let packets = |network| {
            configuration_packets(&registry_data.registries, &tags.registries, custom, network)
        };
        let configuration = packets(None)?;
        let network_file = path.join("registries-network.json");
        let full_configuration = if network_file.try_exists()? {
            let network: NetworkRegistryFile = read_json(&network_file)?;
            network.identity.validate()?;
            Some(packets(Some(&network.registries))?)
        } else {
            None
        };
        let normal = normal_palette(&blocks, &registry_data.registries, flat)?;
        let land = land_palette(&blocks, &registry_data.registries).ok();
        let (nether, end) = dimension_palettes(&blocks, &registry_data.registries, flat);
        let block_defaults = blocks
            .keys()
            .map(|name| Ok((name.clone(), default(name)?)))
            .collect::<Result<_, DataError>>()?;
        Ok(Self {
            menu_types,
            particle_types,
            block_types,
            block_tags,
            biome_tags,
            dialogs,
            looks: registry_data
                .registries
                .iter()
                .filter(|registry| registry.name.ends_with("_variant"))
                .map(|registry| (registry.name.clone(), synced(&registry.name)))
                .collect(),
            item_tags,
            block_entity_states,
            paintings,
            songs,
            container_types,
            flat,
            normal,
            land: land.map(std::sync::Arc::new),
            nether,
            end,
            plains_biome,
            dimension_types,
            overworld_clock: registry_data
                .registries
                .iter()
                .find(|r| r.name == "minecraft:world_clock")
                .and_then(|r| r.entries.iter().position(|e| e.id == "minecraft:overworld"))
                .map(|i| i as i32),
            block_bits: (u32::BITS - max_block_state.leading_zeros()).max(1) as u8,
            max_block_state,
            configuration,
            full_configuration,
            block_flags,
            biomes: registry_data
                .registries
                .iter()
                .find(|registry| registry.name == "minecraft:worldgen/biome")
                .map(|registry| {
                    registry
                        .entries
                        .iter()
                        .map(|entry| entry.id.clone())
                        .collect()
                })
                .unwrap_or_default(),
            entity_types,
            block_defaults,
        })
    }

    pub fn configuration_packets(&self) -> &[Vec<u8>] {
        &self.configuration
    }

    pub fn full_configuration_packets(&self) -> Option<&[Vec<u8>]> {
        self.full_configuration.as_deref()
    }

    pub fn is_valid_state(&self, state: u32) -> bool {
        state <= self.max_block_state
            && self
                .block_flags
                .get(state as usize)
                .is_some_and(|flags| flags & 1 != 0)
    }

    pub fn is_air(&self, state: u32) -> bool {
        self.block_flags
            .get(state as usize)
            .is_some_and(|flags| flags & 2 != 0)
    }

    /// Whether clients draw this block from more than its state.
    pub fn has_block_entity(&self, state: u32) -> bool {
        self.block_flags
            .get(state as usize)
            .is_some_and(|flags| flags & 8 != 0)
    }
    pub fn has_fluid(&self, state: u32) -> bool {
        self.block_flags
            .get(state as usize)
            .is_some_and(|flags| flags & 4 != 0)
    }
}

fn normal_palette(
    blocks: &BTreeMap<String, Block>,
    registries: &[Registry],
    flat: FlatPalette,
) -> Result<Option<NormalPalette>, DataError> {
    const BLOCKS: &[&str] = &[
        "minecraft:short_grass",
        "minecraft:deepslate",
        "minecraft:sand",
        "minecraft:sandstone",
        "minecraft:gravel",
        "minecraft:water",
        "minecraft:lava",
        "minecraft:snow_block",
        "minecraft:oak_log",
        "minecraft:oak_leaves",
        "minecraft:spruce_log",
        "minecraft:spruce_leaves",
        "minecraft:coal_ore",
        "minecraft:iron_ore",
        "minecraft:copper_ore",
        "minecraft:gold_ore",
        "minecraft:redstone_ore",
        "minecraft:diamond_ore",
    ];
    const BIOMES: &[&str] = &[
        "minecraft:plains",
        "minecraft:forest",
        "minecraft:desert",
        "minecraft:snowy_plains",
        "minecraft:ocean",
        "minecraft:river",
        "minecraft:jagged_peaks",
    ];
    let biome_registry = registries
        .iter()
        .find(|registry| registry.name == "minecraft:worldgen/biome");
    // Small flat-only test/embedded catalogs remain valid. Normal startup explicitly
    // requires this optional palette instead of inventing IDs for absent entries.
    if BLOCKS.iter().any(|name| !blocks.contains_key(*name))
        || BIOMES.iter().any(|name| {
            !biome_registry
                .is_some_and(|registry| registry.entries.iter().any(|entry| entry.id == *name))
        })
    {
        return Ok(None);
    }
    let state = |name: &str, leaves: bool| -> Result<u32, DataError> {
        let block = &blocks[name];
        let defaults: Vec<_> = block.states.iter().filter(|state| state.default).collect();
        let [default] = defaults.as_slice() else {
            return Err(invalid(format!(
                "{name} requires exactly one default state"
            )));
        };
        if !leaves {
            return Ok(default.id);
        }
        // Leaves fall when their log is gone, as those of the original do.
        let matching: Vec<_> = block
            .states
            .iter()
            .filter(|candidate| {
                default.properties.iter().all(|(key, value)| {
                    let expected = match key.as_str() {
                        "persistent" => "false",
                        "distance" => "1",
                        _ => value.as_str(),
                    };
                    candidate
                        .properties
                        .get(key)
                        .is_some_and(|value| value == expected)
                })
            })
            .collect();
        let [leaf] = matching.as_slice() else {
            return Err(invalid(format!("missing unique leaf state for {name}")));
        };
        Ok(leaf.id)
    };
    let biome = |name| registry_id(registries, "minecraft:worldgen/biome", name);
    Ok(Some(NormalPalette {
        air: flat.air,
        bedrock: flat.bedrock,
        stone: flat.stone,
        dirt: flat.dirt,
        grass: flat.grass,
        short_grass: state("minecraft:short_grass", false)?,
        deepslate: state("minecraft:deepslate", false)?,
        sand: state("minecraft:sand", false)?,
        sandstone: state("minecraft:sandstone", false)?,
        gravel: state("minecraft:gravel", false)?,
        water: state("minecraft:water", false)?,
        lava: state("minecraft:lava", false)?,
        snow: state("minecraft:snow_block", false)?,
        oak_log: state("minecraft:oak_log", false)?,
        oak_leaves: state("minecraft:oak_leaves", true)?,
        spruce_log: state("minecraft:spruce_log", false)?,
        spruce_leaves: state("minecraft:spruce_leaves", true)?,
        coal_ore: state("minecraft:coal_ore", false)?,
        iron_ore: state("minecraft:iron_ore", false)?,
        copper_ore: state("minecraft:copper_ore", false)?,
        gold_ore: state("minecraft:gold_ore", false)?,
        redstone_ore: state("minecraft:redstone_ore", false)?,
        diamond_ore: state("minecraft:diamond_ore", false)?,
        plains: biome("minecraft:plains")?,
        forest: biome("minecraft:forest")?,
        desert: biome("minecraft:desert")?,
        snowy_plains: biome("minecraft:snowy_plains")?,
        ocean: biome("minecraft:ocean")?,
        river: biome("minecraft:river")?,
        mountains: biome("minecraft:jagged_peaks")?,
    }))
}

fn land_palette(
    blocks: &BTreeMap<String, Block>,
    registries: &[Registry],
) -> Result<LandPalette, DataError> {
    let state = |name: &str, wanted: &[(&str, &str)]| {
        let missing = || invalid(format!("missing {name} with {wanted:?}"));
        let block = blocks.get(name).ok_or_else(missing)?;
        let usual = block.states.iter().find(|state| state.default);
        let usual = usual.ok_or_else(missing)?;
        let fits = |candidate: &&State| {
            usual.properties.iter().all(|(key, value)| {
                let own = wanted.iter().find(|(name, _)| name == key);
                let value = own.map_or(value.as_str(), |(_, value)| value);
                candidate.properties.get(key).is_some_and(|it| it == value)
            })
        };
        let known = wanted
            .iter()
            .all(|(name, _)| usual.properties.contains_key(*name));
        let found = block.states.iter().find(fits).filter(|_| known);
        found.map(|state| state.id).ok_or_else(missing)
    };
    let biome = |name: &str| registry_id(registries, "minecraft:worldgen/biome", name);
    LandPalette::resolve(state, biome)
}

fn dimension_palettes(
    blocks: &BTreeMap<String, Block>,
    registries: &[Registry],
    flat: FlatPalette,
) -> (Option<NetherPalette>, Option<EndPalette>) {
    let state = |name: &str| {
        blocks
            .get(&format!("minecraft:{name}"))
            .and_then(|block| block.states.iter().find(|state| state.default))
            .map(|state| state.id)
    };
    let biome = |name: &str| {
        registry_id(
            registries,
            "minecraft:worldgen/biome",
            &format!("minecraft:{name}"),
        )
        .ok()
    };
    let nether = (|| {
        Some(NetherPalette {
            air: flat.air,
            bedrock: flat.bedrock,
            netherrack: state("netherrack")?,
            lava: state("lava")?,
            soul_sand: state("soul_sand")?,
            soul_soil: state("soul_soil")?,
            gravel: state("gravel")?,
            glowstone: state("glowstone")?,
            magma: state("magma_block")?,
            quartz_ore: state("nether_quartz_ore")?,
            gold_ore: state("nether_gold_ore")?,
            ancient_debris: state("ancient_debris")?,
            basalt: state("basalt")?,
            blackstone: state("blackstone")?,
            crimson_nylium: state("crimson_nylium")?,
            warped_nylium: state("warped_nylium")?,
            crimson_stem: state("crimson_stem")?,
            warped_stem: state("warped_stem")?,
            nether_wart_block: state("nether_wart_block")?,
            warped_wart_block: state("warped_wart_block")?,
            shroomlight: state("shroomlight")?,
            crimson_roots: state("crimson_roots")?,
            warped_roots: state("warped_roots")?,
            crimson_fungus: state("crimson_fungus")?,
            warped_fungus: state("warped_fungus")?,
            nether_wastes: biome("nether_wastes")?,
            soul_sand_valley: biome("soul_sand_valley")?,
            crimson_forest: biome("crimson_forest")?,
            warped_forest: biome("warped_forest")?,
            basalt_deltas: biome("basalt_deltas")?,
        })
    })();
    let end = (|| {
        Some(EndPalette {
            air: flat.air,
            bedrock: flat.bedrock,
            end_stone: state("end_stone")?,
            obsidian: state("obsidian")?,
            end_portal: state("end_portal")?,
            end_gateway: state("end_gateway")?,
            chorus_plant: {
                let sides = ["down", "east", "north", "south", "up", "west"];
                let mut plants = [0; 64];
                for plant in &blocks.get("minecraft:chorus_plant")?.states {
                    let bits = sides.iter().enumerate();
                    let bits = bits.filter(|(_, side)| {
                        plant.properties.get(**side).is_some_and(|on| on == "true")
                    });
                    plants[bits.fold(0, |sum, (bit, _)| sum | 1 << bit)] = plant.id;
                }
                plants
            },
            dead_flower: {
                let flowers = &blocks.get("minecraft:chorus_flower")?.states;
                let dead = flowers
                    .iter()
                    .find(|state| state.properties.get("age").is_some_and(|age| age == "5"));
                dead?.id
            },
            the_end: biome("the_end")?,
            end_highlands: biome("end_highlands")?,
            end_midlands: biome("end_midlands")?,
            end_barrens: biome("end_barrens")?,
            small_end_islands: biome("small_end_islands")?,
        })
    })();
    (nether, end)
}

#[derive(Deserialize)]
struct Identity {
    version: String,
    protocol: i32,
}

#[derive(Deserialize)]
struct BuiltinRegistry {
    entries: BTreeMap<String, BuiltinEntry>,
}
#[derive(Deserialize)]
struct BuiltinEntry {
    protocol_id: i32,
}

impl Identity {
    fn validate(&self) -> Result<(), DataError> {
        if self.version != "26.3" || self.protocol != 777 {
            return Err(invalid(
                "expected Minecraft 26.3 protocol 777; rerun scripts/prepare-data.py",
            ));
        }
        Ok(())
    }
}

#[derive(Deserialize)]
struct RegistryFile {
    #[serde(flatten)]
    identity: Identity,
    registries: Vec<Registry>,
}
type NetworkRegistries = BTreeMap<String, BTreeMap<String, Vec<u8>>>;

#[derive(Deserialize)]
struct NetworkRegistryFile {
    #[serde(flatten)]
    identity: Identity,
    registries: NetworkRegistries,
}
#[derive(Deserialize)]
struct Registry {
    name: String,
    entries: Vec<Entry>,
}
#[derive(Deserialize)]
struct Entry {
    id: String,
    #[serde(default)]
    data: serde_json::Value,
}
/// What each tag holds, by name.
type NamedTags = BTreeMap<String, HashSet<String>>;
#[derive(Deserialize)]
struct TagsFile {
    registries: Vec<RegistryTags>,
}
#[derive(Deserialize)]
struct RegistryTags {
    name: String,
    tags: Vec<Tag>,
}
#[derive(Deserialize)]
struct Tag {
    name: String,
    ids: Vec<i32>,
}
#[derive(Deserialize)]
struct Block {
    states: Vec<State>,
}
#[derive(Deserialize)]
struct State {
    id: u32,
    #[serde(default)]
    default: bool,
    #[serde(default)]
    properties: BTreeMap<String, String>,
}

fn invalid(message: impl Into<String>) -> DataError {
    DataError::Invalid(message.into())
}

fn read_json<T: serde::de::DeserializeOwned>(path: &Path) -> Result<T, DataError> {
    if fs::metadata(path)?.len() > 32 * 1024 * 1024 {
        return Err(invalid(format!("{} exceeds 32 MiB", path.display())));
    }
    Ok(serde_json::from_slice(&fs::read(path)?)?)
}

fn identifier(value: &str) -> Result<(), DataError> {
    let Some((namespace, path)) = value.split_once(':') else {
        return Err(invalid("identifier requires a namespace"));
    };
    if value.len() > 256
        || namespace.is_empty()
        || path.is_empty()
        || !namespace.bytes().all(|byte| {
            byte.is_ascii_lowercase() || byte.is_ascii_digit() || b"_-.".contains(&byte)
        })
        || !path.bytes().all(|byte| {
            byte.is_ascii_lowercase() || byte.is_ascii_digit() || b"_-./".contains(&byte)
        })
    {
        return Err(invalid(format!("invalid registry identifier {value}")));
    }
    Ok(())
}

fn registry_id(registries: &[Registry], registry: &str, name: &str) -> Result<i32, DataError> {
    let value = registries
        .iter()
        .find(|value| value.name == registry)
        .ok_or_else(|| invalid(format!("missing registry {registry}")))?;
    value
        .entries
        .iter()
        .position(|entry| entry.id == name)
        .map(|index| index as i32)
        .ok_or_else(|| invalid(format!("missing {name} in {registry}")))
}

fn configuration_packets(
    registries: &[Registry],
    tag_registries: &[RegistryTags],
    custom: &[zerqon_inventory::CustomEnchantment],
    network: Option<&NetworkRegistries>,
) -> Result<Vec<Vec<u8>>, DataError> {
    if network.is_some_and(|snapshot| snapshot.len() != registries.len()) {
        return Err(invalid("network registry count mismatch"));
    }
    if registries.len() > 1024 || tag_registries.len() > 1024 {
        return Err(invalid("too many registries"));
    }
    let mut features = vec![13, 1];
    put_string("minecraft:vanilla", &mut features);
    let mut packets = vec![features];
    let mut names = HashSet::new();
    for registry in registries {
        identifier(&registry.name)?;
        if !names.insert(&registry.name) || registry.entries.len() > 65536 {
            return Err(invalid("duplicate or oversized registry"));
        }
        let mut packet = vec![7];
        let network_entries = match network {
            Some(snapshot) => Some(
                snapshot
                    .get(&registry.name)
                    .filter(|entries| entries.len() == registry.entries.len())
                    .ok_or_else(|| {
                        invalid(format!("network registry mismatch: {}", registry.name))
                    })?,
            ),
            None => None,
        };
        put_string(&registry.name, &mut packet);
        let extra = if registry.name == "minecraft:enchantment" {
            custom
        } else {
            &[]
        };
        if extra.len() > 65536 - registry.entries.len() {
            return Err(invalid("enchantment registry exceeds entry limit"));
        }
        put_varint((registry.entries.len() + extra.len()) as i32, &mut packet);
        let mut entries = HashSet::new();
        for entry in &registry.entries {
            identifier(&entry.id)?;
            if !entries.insert(&entry.id) {
                return Err(invalid("duplicate registry entry"));
            }
            put_string(&entry.id, &mut packet);
            if let Some(network_entries) = network_entries {
                let nbt = network_entries.get(&entry.id).ok_or_else(|| {
                    invalid(format!("missing network registry entry {}", entry.id))
                })?;
                if packet.len() + 1 + nbt.len() > 2_097_151 {
                    return Err(invalid("network registry exceeds frame limit"));
                }
                zerqon_world::anvil::validate_network_nbt(nbt).map_err(|error| {
                    invalid(format!("invalid registry NBT for {}: {error}", entry.id))
                })?;
                packet.push(1);
                packet.extend_from_slice(nbt);
            } else {
                packet.push(0);
            }
        }
        for entry in extra {
            identifier(&entry.id)?;
            if !entries.insert(&entry.id) {
                return Err(invalid("duplicate custom enchantment"));
            }
            put_string(&entry.id, &mut packet);
            packet.push(1);
            entry
                .write_network_nbt(&mut packet)
                .map_err(|e| invalid(e.to_string()))?;
            if packet.len() > 2_097_151 {
                return Err(invalid("custom enchantments exceed registry frame limit"));
            }
        }
        if packet.len() > 2_097_151 {
            return Err(invalid("registry packet exceeds frame limit"));
        }
        packets.push(packet);
    }
    if !custom.is_empty()
        && !names
            .iter()
            .any(|name| name.as_str() == "minecraft:enchantment")
    {
        return Err(invalid("missing enchantment registry"));
    }
    let mut tags_packet = vec![14];
    put_varint(tag_registries.len() as i32, &mut tags_packet);
    let mut names = HashSet::new();
    for registry in tag_registries {
        identifier(&registry.name)?;
        if !names.insert(&registry.name) || registry.tags.len() > 65536 {
            return Err(invalid("duplicate or oversized tag registry"));
        }
        put_string(&registry.name, &mut tags_packet);
        put_varint(registry.tags.len() as i32, &mut tags_packet);
        let mut tags = HashSet::new();
        for tag in &registry.tags {
            identifier(&tag.name)?;
            if !tags.insert(&tag.name)
                || tag.ids.len() > 1_048_576
                || tag.ids.iter().any(|id| *id < 0)
            {
                return Err(invalid("invalid tag members"));
            }
            put_string(&tag.name, &mut tags_packet);
            put_varint(tag.ids.len() as i32, &mut tags_packet);
            for &id in &tag.ids {
                put_varint(id, &mut tags_packet);
            }
        }
    }
    if tags_packet.len() > 2_097_151 {
        return Err(invalid("tag packet exceeds frame limit"));
    }
    packets.push(tags_packet);
    packets.push(vec![3]);
    Ok(packets)
}
