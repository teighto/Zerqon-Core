use crate::game_mode::GameMode;
use serde::{Deserialize, Serialize};
use std::{
    collections::HashMap,
    fs::{self, OpenOptions},
    io::{self, Read, Write},
    net::IpAddr,
    path::Path,
};

/// A numeric transport peer, parsed once at configuration load.
#[derive(Clone, Copy, Debug, Serialize, Deserialize)]
#[serde(try_from = "String", into = "String")]
pub struct TrustedProxy(ipnet::IpNet);

impl TryFrom<String> for TrustedProxy {
    type Error = &'static str;

    fn try_from(value: String) -> Result<Self, Self::Error> {
        let network = value
            .parse::<IpAddr>()
            .map(|ip| ipnet::IpNet::from(ip.to_canonical()))
            .or_else(|_| value.parse::<ipnet::IpNet>())
            .map_err(|_| "trusted_proxies entries must be IP addresses or CIDR networks")?;
        if network.prefix_len() == 0 || network.addr() != network.network() {
            return Err("trusted_proxies requires a specific network with no host bits");
        }
        if network.addr() != network.addr().to_canonical() {
            return Err("use IPv4 CIDR notation for mapped IPv4 addresses");
        }
        Ok(Self(network))
    }
}

impl From<TrustedProxy> for String {
    fn from(proxy: TrustedProxy) -> Self {
        proxy.0.to_string()
    }
}

impl TrustedProxy {
    pub fn contains(&self, ip: IpAddr) -> bool {
        self.0.contains(&ip.to_canonical())
    }
}

pub fn parse_seed(text: &str) -> Option<u64> {
    let text = text.trim();
    if text.is_empty() {
        return None;
    }
    if let Ok(value) = text.parse::<i64>() {
        return Some(value as u64);
    }
    if let Ok(value) = text.parse::<u64>() {
        return Some(value);
    }
    let hash = text.encode_utf16().fold(0_i32, |hash, unit| {
        hash.wrapping_mul(31).wrapping_add(i32::from(unit))
    });
    Some(i64::from(hash) as u64)
}

pub const DEFAULT_PROPERTIES: &str = "server-ip=127.0.0.1\nserver-port=25565\nmotd=Zerqon 26.3\nmax-players=20\nonline-mode=true\ngamemode=creative\nview-distance=4\nnetwork-compression-threshold=256\nlevel-name=world\nlevel-type=normal\nlevel-seed=\nwhite-list=false\nenforce-whitelist=false\nop-permission-level=4\nallow-flight=false\nallow-nether=true\nplayer-idle-timeout=0\nspawn-protection=16\ndifficulty=easy\npvp=true\n";
const MAX_CONFIG_BYTES: usize = 1024 * 1024;
const PROPERTY_KEYS: &[&str] = &[
    "server-ip",
    "server-port",
    "motd",
    "max-players",
    "online-mode",
    "gamemode",
    "view-distance",
    "network-compression-threshold",
    "level-name",
    "level-type",
    "generate-structures",
    "level-seed",
    "white-list",
    "enforce-whitelist",
    "op-permission-level",
    "allow-flight",
    "allow-nether",
    "player-idle-timeout",
    "spawn-protection",
    "difficulty",
    "pvp",
];

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct Settings {
    pub network_threads: usize,
    pub world_threads: usize,
    pub max_connections: usize,
    pub max_packet_bytes: usize,
    pub packet_memory_mib: usize,
    pub connection_packet_memory_mib: usize,
    pub connection_timeout_seconds: u64,
    pub chunk_cache_capacity: usize,
    pub work_queue_capacity: usize,
    pub data_directory: String,
    pub world_container: String,
    pub server_brand: String,
    pub plugin_fuel: u64,
    pub plugin_memory_mib: usize,
    pub java_plugins: bool,
    pub paper_1_21_11_preview: bool,
    pub allow_java_clients: bool,
    pub allow_horizon_clients: bool,
    pub java_executable: String,
    pub java_heap_mib: usize,
    pub java_request_timeout_ms: u64,
    pub java_startup_timeout_seconds: u64,
    pub connection_throttle_ms: u64,
    pub proxy_protocol: bool,
    pub trusted_proxies: Vec<TrustedProxy>,
    pub world_sync_interval_ms: u64,
    pub moved_too_quickly_multiplier: u32,
    pub update_check: bool,
    pub update_check_interval_hours: u64,
    pub max_entities: usize,
    pub max_item_entities: usize,
    pub item_memory_mib: usize,
    pub spawn_mobs: bool,
    pub allow_end: bool,
    pub tnt_explosions_per_tick: usize,
    pub auto_download_runtime: bool,
    pub anvil: zerqon_inventory::AnvilSettings,
}

impl Default for Settings {
    fn default() -> Self {
        let cpus = std::thread::available_parallelism()
            .map(usize::from)
            .unwrap_or(2);
        Self {
            network_threads: cpus.clamp(2, 4),
            world_threads: cpus.saturating_sub(2).clamp(1, 8),
            max_connections: 128,
            max_packet_bytes: 2_097_151,
            packet_memory_mib: 64,
            connection_packet_memory_mib: 2,
            connection_timeout_seconds: 30,
            chunk_cache_capacity: 256,
            work_queue_capacity: 128,
            data_directory: ".cache/vanilla/26.3".into(),
            world_container: "worlds".into(),
            server_brand: "zerqon".into(),
            plugin_fuel: 1_000_000,
            plugin_memory_mib: 16,
            java_plugins: true,
            paper_1_21_11_preview: false,
            allow_java_clients: true,
            allow_horizon_clients: true,
            java_executable: "java".into(),
            java_heap_mib: 512,
            java_request_timeout_ms: 5000,
            java_startup_timeout_seconds: 30,
            connection_throttle_ms: 4000,
            proxy_protocol: false,
            trusted_proxies: Vec::new(),
            world_sync_interval_ms: 50,
            moved_too_quickly_multiplier: 10,
            update_check: true,
            update_check_interval_hours: 6,
            max_entities: 128,
            max_item_entities: 2048,
            item_memory_mib: 32,
            spawn_mobs: true,
            allow_end: true,
            tnt_explosions_per_tick: 32,
            auto_download_runtime: true,
            anvil: Default::default(),
        }
    }
}

impl Settings {
    pub fn load(path: &Path) -> Result<Self, ConfigError> {
        let value: Self = toml::from_str(&read_config(path)?)
            .map_err(|e| ConfigError::Invalid(format!("server.settings: {e}")))?;
        value.validate()?;
        Ok(value)
    }

    pub fn validate(&self) -> Result<(), ConfigError> {
        if self.proxy_protocol && self.trusted_proxies.is_empty() {
            return Err(ConfigError::Invalid(
                "proxy_protocol requires at least one trusted_proxies address or CIDR".into(),
            ));
        }
        self.anvil
            .validate()
            .map_err(|error| ConfigError::Invalid(format!("anvil: {error}")))?;
        if !(1..=168).contains(&self.update_check_interval_hours) {
            return Err(ConfigError::Invalid(
                "update_check_interval_hours must be 1..=168".into(),
            ));
        }
        for (name, value, min, max) in [
            ("network_threads", self.network_threads, 1, 128),
            ("world_threads", self.world_threads, 1, 128),
            ("max_connections", self.max_connections, 1, 65536),
            ("max_packet_bytes", self.max_packet_bytes, 1024, 2_097_151),
            ("packet_memory_mib", self.packet_memory_mib, 1, 4096),
            (
                "connection_packet_memory_mib",
                self.connection_packet_memory_mib,
                1,
                64,
            ),
            ("chunk_cache_capacity", self.chunk_cache_capacity, 1, 65536),
            ("work_queue_capacity", self.work_queue_capacity, 1, 65536),
            ("plugin_memory_mib", self.plugin_memory_mib, 1, 256),
            ("java_heap_mib", self.java_heap_mib, 64, 65536),
            ("max_entities", self.max_entities, 1, 10000),
            ("max_item_entities", self.max_item_entities, 1, 20000),
            ("item_memory_mib", self.item_memory_mib, 4, 256),
            (
                "tnt_explosions_per_tick",
                self.tnt_explosions_per_tick,
                1,
                4096,
            ),
        ] {
            if !(min..=max).contains(&value) {
                return Err(ConfigError::Invalid(format!(
                    "{name} must be {min}..={max}"
                )));
            }
        }
        if self.connection_packet_memory_mib > self.packet_memory_mib {
            return Err(ConfigError::Invalid(
                "connection_packet_memory_mib must not exceed packet_memory_mib".into(),
            ));
        }
        if !(100..=60_000).contains(&self.java_request_timeout_ms)
            || !(1..=600).contains(&self.java_startup_timeout_seconds)
            || self.connection_throttle_ms > 600_000
            || self.world_sync_interval_ms > 10_000
            || !(1..=1000).contains(&self.moved_too_quickly_multiplier)
        {
            return Err(ConfigError::Invalid(
                "java_request_timeout_ms must be 100..=60000, java_startup_timeout_seconds 1..=600 connection_throttle_ms at most 600000 and world_sync_interval_ms at most 10000, moved_too_quickly_multiplier 1..=1000"
                    .into(),
            ));
        }
        if !(1..=300).contains(&self.connection_timeout_seconds)
            || !(1000..=100_000_000).contains(&self.plugin_fuel)
        {
            return Err(ConfigError::Invalid(
                "timeout or plugin fuel outside allowed range".into(),
            ));
        }
        if !valid_directory_name(&self.world_container) {
            return Err(ConfigError::Invalid(
                "world_container must be a portable directory name".into(),
            ));
        }
        if self.server_brand.trim().is_empty()
            || self.server_brand.encode_utf16().take(129).count() > 128
            || self.server_brand.chars().any(|character| {
                character.is_control() || matches!(character, '\u{2028}' | '\u{2029}')
            })
        {
            return Err(ConfigError::Invalid(
                "server_brand must be nonempty text of at most 128 UTF-16 units without line breaks or control characters".into(),
            ));
        }
        for (name, value) in [
            ("data_directory", &self.data_directory),
            ("java_executable", &self.java_executable),
        ] {
            if value.trim().is_empty() || value.len() > 4096 || value.chars().any(char::is_control)
            {
                return Err(ConfigError::Invalid(format!(
                    "{name} must be a nonempty path of at most 4096 bytes without control characters"
                )));
            }
        }
        Ok(())
    }

    pub fn validate_with_properties(&self, properties: &Properties) -> Result<(), ConfigError> {
        self.validate()?;
        if self.max_connections < properties.max_players {
            return Err(ConfigError::Invalid(
                "max_connections must be at least max-players".into(),
            ));
        }
        Ok(())
    }
}

#[derive(Debug, thiserror::Error)]
pub enum ConfigError {
    #[error("{0}")]
    Invalid(String),
    #[error(transparent)]
    Io(#[from] io::Error),
}

#[derive(Debug, Clone)]
pub struct Properties {
    pub address: String,
    pub port: u16,
    pub motd: String,
    pub max_players: usize,
    pub online_mode: bool,
    pub game_mode: GameMode,
    pub view_distance: u8,
    pub compression_threshold: Option<usize>,
    pub level_name: String,
    pub level_type: LevelType,
    pub level_seed: Option<u64>,
    pub white_list: bool,
    pub enforce_whitelist: bool,
    pub op_permission_level: u8,
    pub allow_flight: bool,
    pub allow_nether: bool,
    pub generate_structures: bool,
    pub player_idle_timeout_minutes: u32,
    /// How far from the spawn point only operators build. Zero turns it off.
    pub spawn_protection: i32,
    pub difficulty: Difficulty,
    pub pvp: bool,
    pub unknown_keys: Vec<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Difficulty {
    Peaceful,
    #[default]
    Easy,
    Normal,
    Hard,
}

impl Difficulty {
    pub const ALL: [Self; 4] = [Self::Peaceful, Self::Easy, Self::Normal, Self::Hard];
    pub fn parse(text: &str) -> Option<Self> {
        match text.to_ascii_lowercase().as_str() {
            "peaceful" | "0" => Some(Self::Peaceful),
            "easy" | "1" => Some(Self::Easy),
            "normal" | "2" => Some(Self::Normal),
            "hard" | "3" => Some(Self::Hard),
            _ => None,
        }
    }
    pub const fn id(self) -> u8 {
        self as u8
    }
    pub fn from_id(id: u8) -> Self {
        Self::ALL[usize::from(id.min(3))]
    }
    pub const fn key(self) -> &'static str {
        match self {
            Self::Peaceful => "peaceful",
            Self::Easy => "easy",
            Self::Normal => "normal",
            Self::Hard => "hard",
        }
    }
    pub const fn title(self) -> &'static str {
        match self {
            Self::Peaceful => "Peaceful",
            Self::Easy => "Easy",
            Self::Normal => "Normal",
            Self::Hard => "Hard",
        }
    }
    pub fn scale_mob_damage(self, damage: f32) -> f32 {
        match self {
            Self::Peaceful => 0.0,
            Self::Easy => (damage / 2.0 + 1.0).min(damage),
            Self::Normal => damage,
            Self::Hard => damage * 1.5,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LevelType {
    Flat,
    Normal,
}

impl LevelType {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Flat => "flat",
            Self::Normal => "normal",
        }
    }
}

impl Properties {
    pub fn load(path: &Path) -> Result<Self, ConfigError> {
        Self::parse(&read_config(path)?)
    }

    pub fn parse(text: &str) -> Result<Self, ConfigError> {
        let (values, unknown_keys) = parse_properties_lenient(text, "server.properties")?;
        let get = |key, default| *values.get(key).unwrap_or(&default);
        let flag = |key: &'static str, default: &'static str| -> Result<bool, ConfigError> {
            match get(key, default) {
                "true" => Ok(true),
                "false" => Ok(false),
                _ => Err(ConfigError::Invalid(format!("{key} must be true or false"))),
            }
        };
        let number = |key, default, min, max| -> Result<usize, ConfigError> {
            let value = get(key, default)
                .parse::<usize>()
                .map_err(|_| ConfigError::Invalid(format!("invalid {key}")))?;
            if !(min..=max).contains(&value) {
                return Err(ConfigError::Invalid(format!("{key} must be {min}..={max}")));
            }
            Ok(value)
        };
        let level_name = get("level-name", "world").to_owned();
        // Missing keys preserve the terrain policy of pre-generator installations.
        let level_type = match get("level-type", "flat") {
            "flat" => LevelType::Flat,
            "normal" => LevelType::Normal,
            _ => {
                return Err(ConfigError::Invalid(
                    "level-type must be flat or normal".into(),
                ));
            }
        };
        let level_seed = parse_seed(get("level-seed", ""));
        if !valid_directory_name(&level_name) {
            return Err(ConfigError::Invalid(
                "level-name must be a portable directory name, not a Windows device name".into(),
            ));
        }
        let online_mode = match get("online-mode", "true") {
            "true" => true,
            "false" => false,
            _ => {
                return Err(ConfigError::Invalid(
                    "online-mode must be true or false".into(),
                ));
            }
        };
        let compression_threshold = match get("network-compression-threshold", "256") {
            "-1" => None,
            _ => Some(number(
                "network-compression-threshold",
                "256",
                0,
                2_097_151,
            )?),
        };
        let game_mode = GameMode::parse(get("gamemode", "creative")).ok_or_else(|| {
            ConfigError::Invalid(
                "gamemode must be survival, creative, adventure or spectator".into(),
            )
        })?;
        let difficulty = Difficulty::parse(get("difficulty", "easy")).ok_or_else(|| {
            ConfigError::Invalid("difficulty must be peaceful, easy, normal or hard".into())
        })?;
        let motd = get("motd", "Zerqon 26.3").to_owned();
        if motd.len() > 4096 {
            return Err(ConfigError::Invalid("motd exceeds 4096 bytes".into()));
        }
        let address = get("server-ip", "127.0.0.1").to_owned();
        if address.len() > 255 || address.chars().any(char::is_control) {
            return Err(ConfigError::Invalid(
                "server-ip exceeds 255 bytes or contains control characters".into(),
            ));
        }
        Ok(Self {
            address,
            port: number("server-port", "25565", 0, 65535)? as u16,
            motd,
            max_players: number("max-players", "20", 1, 65536)?,
            online_mode,
            game_mode,
            view_distance: number("view-distance", "4", 1, 32)? as u8,
            compression_threshold,
            level_name,
            level_type,
            level_seed,
            white_list: flag("white-list", "false")?,
            enforce_whitelist: flag("enforce-whitelist", "false")?,
            op_permission_level: number("op-permission-level", "4", 1, 4)? as u8,
            allow_flight: flag("allow-flight", "false")?,
            allow_nether: flag("allow-nether", "true")?,
            generate_structures: flag("generate-structures", "true")?,
            player_idle_timeout_minutes: number("player-idle-timeout", "0", 0, 1_000_000)? as u32,
            spawn_protection: number("spawn-protection", "16", 0, 30_000_000)? as i32,
            difficulty,
            pvp: flag("pvp", "true")?,
            unknown_keys,
        })
    }
}

pub fn accepted_eula(path: &Path) -> Result<bool, ConfigError> {
    let text = match read_config(path) {
        Ok(text) => text,
        Err(ConfigError::Io(error)) if error.kind() == io::ErrorKind::NotFound => return Ok(false),
        Err(error) => return Err(error),
    };
    let values = parse_properties(&text, "eula.txt", &["eula"])?;
    match values.get("eula").copied() {
        Some("true") => Ok(true),
        Some("false") | None => Ok(false),
        _ => Err(ConfigError::Invalid("eula must be true or false".into())),
    }
}

fn read_config(path: &Path) -> Result<String, ConfigError> {
    let metadata = fs::metadata(path)?;
    if !metadata.is_file() {
        return Err(ConfigError::Invalid(format!(
            "{} must be a regular file",
            path.display()
        )));
    }
    if metadata.len() > MAX_CONFIG_BYTES as u64 {
        return Err(ConfigError::Invalid(format!(
            "{} exceeds the 1 MiB configuration limit",
            path.display()
        )));
    }
    let mut bytes = Vec::new();
    fs::File::open(path)?
        .take(MAX_CONFIG_BYTES as u64 + 1)
        .read_to_end(&mut bytes)?;
    if bytes.len() > MAX_CONFIG_BYTES {
        return Err(ConfigError::Invalid(format!(
            "{} exceeds the 1 MiB configuration limit",
            path.display()
        )));
    }
    String::from_utf8(bytes)
        .map_err(|_| ConfigError::Invalid(format!("{} must be UTF-8", path.display())))
}

fn parse_properties_lenient<'a>(
    text: &'a str,
    source: &str,
) -> Result<(HashMap<&'a str, &'a str>, Vec<String>), ConfigError> {
    if text.len() > MAX_CONFIG_BYTES {
        return Err(ConfigError::Invalid(format!(
            "{source} exceeds the 1 MiB configuration limit"
        )));
    }
    let mut values = HashMap::new();
    let mut unknown = Vec::new();
    for (index, line) in text.lines().enumerate() {
        let line = line.trim();
        if line.is_empty() || line.starts_with('#') || line.starts_with('!') {
            continue;
        }
        let (key, value) = line.split_once('=').ok_or_else(|| {
            ConfigError::Invalid(format!("{source} line {} needs key=value", index + 1))
        })?;
        let key = key.trim();
        if key.is_empty() {
            return Err(ConfigError::Invalid(format!(
                "{source} line {} has an empty key",
                index + 1
            )));
        }
        if values.insert(key, value.trim()).is_some() {
            return Err(ConfigError::Invalid(format!(
                "duplicate property in {source}: {key}"
            )));
        }
        if !PROPERTY_KEYS.contains(&key) {
            unknown.push(key.to_owned());
        }
    }
    Ok((values, unknown))
}

fn parse_properties<'a>(
    text: &'a str,
    source: &str,
    allowed: &[&str],
) -> Result<HashMap<&'a str, &'a str>, ConfigError> {
    if text.len() > MAX_CONFIG_BYTES {
        return Err(ConfigError::Invalid(format!(
            "{source} exceeds the 1 MiB configuration limit"
        )));
    }
    let mut values = HashMap::new();
    for (index, line) in text.lines().enumerate() {
        let line = line.trim();
        if line.is_empty() || line.starts_with('#') || line.starts_with('!') {
            continue;
        }
        let (key, value) = line.split_once('=').ok_or_else(|| {
            ConfigError::Invalid(format!("{source} line {} needs key=value", index + 1))
        })?;
        let key = key.trim();
        if !allowed.contains(&key) {
            return Err(ConfigError::Invalid(format!(
                "{source} line {} has an unsupported property",
                index + 1
            )));
        }
        if values.insert(key, value.trim()).is_some() {
            return Err(ConfigError::Invalid(format!(
                "duplicate property in {source}: {key}"
            )));
        }
    }
    Ok(values)
}

fn valid_directory_name(name: &str) -> bool {
    if name.is_empty()
        || name.len() > 255
        || matches!(name, "." | "..")
        || name.ends_with(['.', ' '])
        || name.contains(['/', '\\', ':', '<', '>', '"', '|', '?', '*'])
        || name.chars().any(char::is_control)
    {
        return false;
    }
    let base = name
        .split('.')
        .next()
        .unwrap_or_default()
        .to_ascii_uppercase();
    if matches!(
        base.as_str(),
        "CON" | "PRN" | "AUX" | "NUL" | "CONIN$" | "CONOUT$"
    ) {
        return false;
    }
    if let Some(suffix) = base
        .strip_prefix("COM")
        .or_else(|| base.strip_prefix("LPT"))
        && matches!(
            suffix,
            "1" | "2" | "3" | "4" | "5" | "6" | "7" | "8" | "9" | "¹" | "²" | "³"
        )
    {
        return false;
    }
    true
}

pub fn initialize(directory: &Path) -> Result<(), ConfigError> {
    fs::create_dir_all(directory)?;
    write_defaults(directory, DEFAULT_PROPERTIES, &Settings::default())
}

/// Never repurpose an existing world or an offline operator list as a public server.
pub fn initialize_public_beta(directory: &Path) -> Result<(), ConfigError> {
    let settings = Settings {
        java_plugins: false,
        allow_horizon_clients: false,
        chunk_cache_capacity: 1024,
        ..Settings::default()
    };
    let mut text = String::new();
    for line in DEFAULT_PROPERTIES.lines() {
        text.push_str(match line.split_once('=').map(|(key, _)| key) {
            Some("server-ip") => "server-ip=0.0.0.0",
            Some("motd") => "motd=Zerqon 26.3 | Public beta",
            Some("gamemode") => "gamemode=survival",
            Some("max-players") => "max-players=10",
            Some("enforce-whitelist") => "enforce-whitelist=true",
            _ => line,
        });
        text.push('\n');
    }
    settings.validate_with_properties(&Properties::parse(&text)?)?;
    if let Some(parent) = directory.parent() {
        fs::create_dir_all(parent)?;
    }
    match fs::create_dir(directory) {
        Err(e) if e.kind() == io::ErrorKind::AlreadyExists => {
            return Err(ConfigError::Invalid(
                "--init-public-beta requires a new --directory, existing files were left untouched"
                    .into(),
            ));
        }
        result => result?,
    }
    write_defaults(directory, &text, &settings)
}

fn write_defaults(
    directory: &Path,
    properties: &str,
    settings: &Settings,
) -> Result<(), ConfigError> {
    for child in [
        "plugins/rust-plugins",
        "plugins/java-plugins",
        "config",
        "logs",
        ".cache",
        "libraries",
    ] {
        fs::create_dir_all(directory.join(child))?;
    }
    create_new(&directory.join("server.properties"), properties)?;
    create_new(
        &directory.join("eula.txt"),
        "# Read https://aka.ms/MinecraftEULA before accepting.\neula=false\n",
    )?;
    create_new(
        &directory.join("server.settings"),
        &toml::to_string_pretty(settings).map_err(|e| ConfigError::Invalid(e.to_string()))?,
    )?;
    Ok(())
}

impl Settings {
    pub fn world_path(&self, directory: &Path, level: &str) -> std::path::PathBuf {
        directory.join(&self.world_container).join(level)
    }
}

pub fn migrate_world_layout(
    directory: &Path,
    settings: &Settings,
    level: &str,
) -> io::Result<Option<std::path::PathBuf>> {
    let legacy = directory.join(level);
    let target = settings.world_path(directory, level);
    let is_world = ["chunks.redb", "storage-format.json", "world.lock"]
        .iter()
        .any(|marker| legacy.join(marker).is_file());
    if !is_world || target.exists() {
        return Ok(None);
    }
    if let Some(parent) = target.parent() {
        fs::create_dir_all(parent)?;
    }
    fs::rename(&legacy, &target)?;
    Ok(Some(target))
}

fn property_snapshot(path: &Path) -> Result<String, ConfigError> {
    let absolute = std::env::current_dir()?.join(path);
    for ancestor in absolute.ancestors() {
        let metadata = fs::symlink_metadata(ancestor)?;
        #[cfg(windows)]
        let linked = {
            use std::os::windows::fs::MetadataExt;
            metadata.file_attributes() & 0x400 != 0
        };
        #[cfg(not(windows))]
        let linked = metadata.file_type().is_symlink();
        if linked {
            return Err(ConfigError::Invalid(
                "server.properties path contains a link or reparse point".into(),
            ));
        }
    }
    read_config(path)
}

pub fn set_property(path: &Path, key: &str, value: &str) -> Result<(), ConfigError> {
    let text = property_snapshot(path)?;
    Properties::parse(&text)?;
    // Replace just the value. Preserve comments, unknown keys, spaces,
    // mixed line endings and the absence of a final newline in legacy files.
    let mut content = String::with_capacity(text.len());
    let mut found = false;
    for line in text.split_inclusive('\n') {
        if let Some((name, tail)) = line.split_once('=')
            && name.trim() == key
        {
            let raw = tail.trim_end_matches(['\r', '\n']);
            let start = raw.len() - raw.trim_start().len();
            let end = raw.trim_end().len().max(start);
            content.push_str(&line[..name.len() + 1 + start]);
            content.push_str(value);
            content.push_str(&tail[end..]);
            found = true;
        } else {
            content.push_str(line);
        }
    }
    if !found {
        let newline = if text.contains("\r\n") { "\r\n" } else { "\n" };
        if !text.is_empty() && !text.ends_with('\n') {
            content.push_str(newline);
        }
        content.push_str(key);
        content.push('=');
        content.push_str(value);
        if text.is_empty() || text.ends_with('\n') {
            content.push_str(newline);
        }
    }
    if content.len() > MAX_CONFIG_BYTES {
        return Err(ConfigError::Invalid(format!(
            "{} exceeds the 1 MiB configuration limit",
            path.display()
        )));
    }
    Properties::parse(&content)?;
    if text == content {
        return Ok(());
    }
    let parent = path.parent().unwrap_or(Path::new("."));
    let mut temporary = tempfile::NamedTempFile::new_in(parent)?;
    temporary.write_all(content.as_bytes())?;
    #[cfg(unix)]
    temporary
        .as_file()
        .set_permissions(fs::metadata(path)?.permissions())?;
    temporary.as_file().sync_all()?;
    if property_snapshot(path)? != text {
        return Err(ConfigError::Invalid(
            "server.properties changed during the update".into(),
        ));
    }
    temporary
        .persist(path)
        .map_err(|error| ConfigError::Io(error.error))?;
    Ok(())
}

fn create_new(path: &Path, content: &str) -> io::Result<()> {
    match fs::metadata(path) {
        Ok(metadata) if metadata.is_file() => return Ok(()),
        Ok(_) => {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                format!("{} must be a regular file", path.display()),
            ));
        }
        Err(error) if error.kind() == io::ErrorKind::NotFound => {}
        Err(error) => return Err(error),
    }
    match OpenOptions::new().create_new(true).write(true).open(path) {
        Ok(mut file) => {
            file.write_all(content.as_bytes())?;
            file.sync_all()
        }
        Err(error) if error.kind() == io::ErrorKind::AlreadyExists => {
            if fs::metadata(path)?.is_file() {
                Ok(())
            } else {
                Err(io::Error::new(
                    io::ErrorKind::InvalidInput,
                    format!("{} must be a regular file", path.display()),
                ))
            }
        }
        Err(error) => Err(error),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn public_beta_is_explicit_and_never_reuses_existing_files() {
        let parent = tempfile::tempdir().unwrap();
        let beta = parent.path().join("fresh/beta");
        initialize_public_beta(&beta).unwrap();
        let props = beta.join("server.properties");
        let p = Properties::load(&props).unwrap();
        let s = Settings::load(&beta.join("server.settings")).unwrap();
        s.validate_with_properties(&p).unwrap();
        assert_eq!(p.address, "0.0.0.0");
        assert!(p.online_mode && !p.white_list && p.enforce_whitelist);
        assert_eq!((p.max_players, p.view_distance), (10, 4));
        assert_eq!(p.game_mode, GameMode::Survival);
        assert_eq!(p.level_type.as_str(), "normal");
        assert!(
            s.spawn_mobs && !s.java_plugins && s.allow_java_clients && !s.allow_horizon_clients
        );
        assert!(!s.proxy_protocol && s.trusted_proxies.is_empty());
        assert!(!accepted_eula(&beta.join("eula.txt")).unwrap());
        fs::write(&props, "server-ip=127.0.0.1\n").unwrap();
        assert!(initialize_public_beta(&beta).is_err());
        assert_eq!(fs::read_to_string(props).unwrap(), "server-ip=127.0.0.1\n");
        assert!(initialize_public_beta(parent.path()).is_err());
        assert!(!parent.path().join("server.properties").exists());
    }

    #[test]
    fn proxy_protocol_requires_explicit_socket_peers() {
        let directory = tempfile::tempdir().unwrap();
        let config = directory.path().join("server.settings");
        for (text, valid) in [
            ("", true),
            ("proxy_protocol=true", false),
            (
                "proxy_protocol=true\ntrusted_proxies=['127.0.0.1','2001:db8::/32']",
                true,
            ),
            ("proxy_protocol=true\ntrusted_proxies=['0.0.0.0/0']", false),
            ("proxy_protocol=true\ntrusted_proxies=['::/0']", false),
            (
                "proxy_protocol=true\ntrusted_proxies=['192.0.2.123/24']",
                false,
            ),
            ("proxy_protocol=true\ntrusted_proxies=['localhost']", false),
            (
                "proxy_protocol=true\ntrusted_proxies=['10.0.0.0/33']",
                false,
            ),
        ] {
            fs::write(&config, text).unwrap();
            assert_eq!(Settings::load(&config).is_ok(), valid, "{text}");
        }
    }

    #[test]
    fn property_updates_keep_legacy_layout_and_the_other_admin_setting() {
        let directory = tempfile::tempdir().unwrap();
        let path = directory.path().join("server.properties");
        let old = "# gamemode=creative\r\nmotd=X=Y\r\n! ignored=true\n  white-list = false  \r\ncustom-key=ok";
        fs::write(&path, old).unwrap();
        set_property(&path, "gamemode", "survival").unwrap();
        set_property(&path, "white-list", "true").unwrap();
        let expected = format!(
            "{}\r\ngamemode=survival",
            old.replace("= false  ", "= true  ")
        );
        assert_eq!(fs::read_to_string(&path).unwrap(), expected);
        let parsed = Properties::load(&path).unwrap();
        assert!(parsed.white_list);
        assert_eq!(parsed.game_mode, crate::game_mode::GameMode::Survival);
        assert_eq!(parsed.motd, "X=Y");
        assert!(set_property(&path, "gamemode", "bogus").is_err());
        assert_eq!(fs::read_to_string(&path).unwrap(), expected);
    }

    #[cfg(unix)]
    #[test]
    fn command_writes_refuse_linked_property_files_and_parent_directories() {
        use std::os::unix::fs::symlink;
        let root = tempfile::tempdir().unwrap();
        let actual = root.path().join("original");
        fs::create_dir(&actual).unwrap();
        let original = actual.join("server.properties");
        fs::write(&original, "gamemode=survival\n").unwrap();
        let file_link = root.path().join("server.properties");
        symlink(&original, &file_link).unwrap();
        let dir_link = root.path().join("linked");
        symlink(&actual, &dir_link).unwrap();
        assert!(set_property(&file_link, "gamemode", "creative").is_err());
        assert!(set_property(&dir_link.join("server.properties"), "white-list", "true").is_err());
        assert_eq!(fs::read_to_string(original).unwrap(), "gamemode=survival\n");
        assert!(file_link.is_symlink());
    }

    #[test]
    fn set_property_does_not_replace_a_loadable_file_with_an_oversized_one() {
        let directory = tempfile::tempdir().unwrap();
        let path = directory.path().join("server.properties");
        let mut original = String::from("white-list=true\n#");
        original.push_str(&"x".repeat(MAX_CONFIG_BYTES - original.len() - 1));
        original.push('\n');
        fs::write(&path, &original).unwrap();
        assert!(Properties::load(&path).unwrap().white_list);
        assert!(matches!(
            set_property(&path, "white-list", "false"),
            Err(ConfigError::Invalid(_))
        ));
        assert_eq!(fs::read_to_string(&path).unwrap(), original);
    }

    #[test]
    fn server_brand_defaults_to_lowercase_zerqon_in_existing_settings() {
        let settings: Settings = toml::from_str("network_threads=2\n").unwrap();
        let saved: toml::Value = toml::from_str(&toml::to_string(&settings).unwrap()).unwrap();
        assert_eq!(
            saved.get("server_brand").and_then(toml::Value::as_str),
            Some("zerqon")
        );
    }

    #[test]
    fn server_brand_accepts_custom_unicode_text_and_rejects_invalid_labels() {
        let directory = tempfile::tempdir().unwrap();
        let path = directory.path().join("server.settings");
        for (brand, accepted) in [
            ("teighto • тест 🚀".to_owned(), true),
            ("a".repeat(128), true),
            ("🚀".repeat(64), true),
            ("".to_owned(), false),
            ("   ".to_owned(), false),
            ("a".repeat(129), false),
            ("🚀".repeat(65), false),
            ("one\ntwo".to_owned(), false),
            ("one\u{1b}two".to_owned(), false),
            ("one\u{2028}two".to_owned(), false),
        ] {
            let value = toml::Table::from_iter([(
                "server_brand".into(),
                toml::Value::String(brand.clone()),
            )]);
            fs::write(&path, toml::to_string(&value).unwrap()).unwrap();
            assert_eq!(Settings::load(&path).is_ok(), accepted, "brand {brand:?}");
        }
    }

    #[test]
    fn packet_memory_limits_have_defaults_for_existing_settings() {
        let settings: Settings = toml::from_str("network_threads=2\n").unwrap();
        settings.validate().unwrap();
        let saved: toml::Value = toml::from_str(&toml::to_string(&settings).unwrap()).unwrap();
        assert_eq!(
            saved
                .get("packet_memory_mib")
                .and_then(toml::Value::as_integer),
            Some(64)
        );
        assert_eq!(
            saved
                .get("connection_packet_memory_mib")
                .and_then(toml::Value::as_integer),
            Some(2)
        );
    }

    #[test]
    fn packet_memory_limits_accept_consistent_budgets_and_reject_zero_or_excessive_values() {
        let directory = tempfile::tempdir().unwrap();
        let path = directory.path().join("server.settings");
        for (global, connection) in [(1, 1), (64, 2), (4096, 64)] {
            fs::write(
                &path,
                format!("packet_memory_mib={global}\nconnection_packet_memory_mib={connection}\n"),
            )
            .unwrap();
            assert!(Settings::load(&path).is_ok(), "{global}/{connection}");
        }
        for (global, connection) in [(0, 1), (4097, 1), (64, 0), (64, 65), (1, 2)] {
            fs::write(
                &path,
                format!("packet_memory_mib={global}\nconnection_packet_memory_mib={connection}\n"),
            )
            .unwrap();
            assert!(Settings::load(&path).is_err(), "{global}/{connection}");
        }
    }

    #[test]
    fn client_profile_flags_roundtrip_independently_including_closed_admission() {
        let directory = tempfile::tempdir().unwrap();
        let path = directory.path().join("server.settings");
        for (java, horizon) in [(true, true), (true, false), (false, true), (false, false)] {
            fs::write(
                &path,
                format!("allow_java_clients={java}\nallow_horizon_clients={horizon}\n"),
            )
            .unwrap();
            let settings = Settings::load(&path).unwrap();
            settings
                .validate_with_properties(&Properties::parse("").unwrap())
                .unwrap();
            let saved: toml::Value = toml::from_str(&toml::to_string(&settings).unwrap()).unwrap();
            assert_eq!(saved["allow_java_clients"].as_bool(), Some(java));
            assert_eq!(saved["allow_horizon_clients"].as_bool(), Some(horizon));
        }
    }

    #[test]
    fn old_settings_keep_both_client_profiles_enabled() {
        let settings: Settings = toml::from_str("network_threads=2\n").unwrap();
        let saved: toml::Value = toml::from_str(&toml::to_string(&settings).unwrap()).unwrap();
        assert_eq!(
            saved
                .get("allow_java_clients")
                .and_then(toml::Value::as_bool),
            Some(true)
        );
        assert_eq!(
            saved
                .get("allow_horizon_clients")
                .and_then(toml::Value::as_bool),
            Some(true)
        );
    }

    #[test]
    fn tnt_work_limit_defaults_and_rejects_unbounded_values() {
        let defaults: Settings = toml::from_str("").unwrap();
        assert_eq!(defaults.tnt_explosions_per_tick, 32);
        for (limit, valid) in [(0, false), (1, true), (4096, true), (4097, false)] {
            let settings = Settings {
                tnt_explosions_per_tick: limit,
                ..Settings::default()
            };
            assert_eq!(settings.validate().is_ok(), valid);
        }
    }

    #[test]
    fn update_checker_can_be_disabled_and_interval_is_bounded() {
        let settings: Settings =
            toml::from_str("update_check=false\nupdate_check_interval_hours=1\n").unwrap();
        assert!(settings.validate().is_ok());
        for interval in [0, 169] {
            let settings: Settings =
                toml::from_str(&format!("update_check_interval_hours={interval}\n")).unwrap();
            assert!(settings.validate().is_err());
        }
    }

    #[test]
    fn normal_generation_defaults_preserve_legacy_properties_and_validate_seed() {
        let legacy = Properties::parse("").unwrap();
        assert_eq!(
            (legacy.level_type, legacy.level_seed),
            (LevelType::Flat, None)
        );
        let fresh = Properties::parse(DEFAULT_PROPERTIES).unwrap();
        assert_eq!(
            (fresh.level_type, fresh.level_seed),
            (LevelType::Normal, None)
        );
        let explicit =
            Properties::parse("level-type=normal\nlevel-seed=18446744073709551615").unwrap();
        assert_eq!(explicit.level_seed, Some(u64::MAX));
        assert_eq!(explicit.level_type.as_str(), "normal");
        assert_eq!(parse_seed("-1"), Some(u64::MAX));
        assert_eq!(parse_seed(" 42 "), Some(42));
        assert_eq!(parse_seed("seed"), Some(3_526_257));
        assert_eq!(
            parse_seed("Minecraft"),
            Some(i64::from(-1_595_926_131_i32) as u64)
        );
        for invalid in ["level-type=amplified", "level-type="] {
            assert!(Properties::parse(invalid).is_err(), "{invalid}");
        }
    }

    #[test]
    fn initial_game_mode_is_explicit_and_old_properties_keep_creative() {
        use crate::game_mode::GameMode;
        assert_eq!(Properties::parse("").unwrap().game_mode, GameMode::Creative);
        for (name, expected) in [
            ("creative", GameMode::Creative),
            ("survival", GameMode::Survival),
            ("adventure", GameMode::Adventure),
            ("spectator", GameMode::Spectator),
        ] {
            assert_eq!(
                Properties::parse(&format!("gamemode={name}\n"))
                    .unwrap()
                    .game_mode,
                expected
            );
        }
        for invalid in ["builder", "unknown", "CREATIVE", ""] {
            assert!(
                Properties::parse(&format!("gamemode={invalid}\n")).is_err(),
                "{invalid}"
            );
        }
    }

    #[test]
    fn parses_properties_without_losing_motd_equals() {
        let config = Properties::parse("server-ip=127.0.0.1\nserver-port=25566\nmotd=Zerqon = Привет\nonline-mode=false\nview-distance=4\n").unwrap();
        assert_eq!(config.port, 25566);
        assert_eq!(config.motd, "Zerqon = Привет");
        assert!(!config.online_mode);
    }

    #[test]
    fn rejects_invalid_and_unsafe_properties() {
        for value in [
            "server-port=65536",
            "max-players=0",
            "online-mode=fales",
            "view-distance=0",
            "view-distance=65",
            "level-name=../lost",
            "level-name=C:\\outside",
            "network-compression-threshold=-2",
        ] {
            assert!(Properties::parse(value).is_err(), "{value}");
        }
    }

    #[test]
    fn initialization_preserves_user_files_and_creates_plugin_directories() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(dir.path().join("server.properties"), "motd=existing").unwrap();
        initialize(dir.path()).unwrap();
        assert!(dir.path().join("plugins/rust-plugins").is_dir());
        assert!(dir.path().join("plugins/java-plugins").is_dir());
        assert_eq!(
            std::fs::read_to_string(dir.path().join("server.properties")).unwrap(),
            "motd=existing"
        );
        assert!(
            std::fs::read_to_string(dir.path().join("eula.txt"))
                .unwrap()
                .contains("eula=false")
        );
    }

    #[test]
    fn unsupported_and_duplicate_properties_are_not_silently_ignored() {
        for text in ["server-port=1\nserver-port=2", "=value", "white-list=maybe"] {
            assert!(Properties::parse(text).is_err(), "{text}");
        }
        let parsed =
            Properties::parse("online-mode=true\nunknown=value\ndifficulty=hard\n").unwrap();
        assert_eq!(parsed.unknown_keys, ["unknown"]);
        assert_eq!(parsed.difficulty, Difficulty::Hard);
        assert_eq!(Properties::parse("").unwrap().difficulty, Difficulty::Easy);
        assert_eq!(Difficulty::parse("2"), Some(Difficulty::Normal));
        assert!(Properties::parse("difficulty=impossible\n").is_err());
        assert_eq!(Difficulty::Easy.scale_mob_damage(3.0), 2.5);
        assert_eq!(Difficulty::Easy.scale_mob_damage(1.0), 1.0);
        assert_eq!(Difficulty::Hard.scale_mob_damage(3.0), 4.5);
        assert_eq!(Difficulty::Peaceful.scale_mob_damage(3.0), 0.0);
        assert!(Properties::parse("").unwrap().unknown_keys.is_empty());
    }

    #[test]
    fn legacy_world_moves_into_the_world_container_once() {
        let directory = tempfile::tempdir().unwrap();
        let settings = Settings::default();
        assert!(
            migrate_world_layout(directory.path(), &settings, "world")
                .unwrap()
                .is_none()
        );
        std::fs::create_dir(directory.path().join("world")).unwrap();
        std::fs::write(directory.path().join("world/chunks.redb"), b"data").unwrap();
        let moved = migrate_world_layout(directory.path(), &settings, "world")
            .unwrap()
            .unwrap();
        assert_eq!(moved, directory.path().join("worlds/world"));
        assert!(moved.join("chunks.redb").is_file());
        assert!(!directory.path().join("world").exists());
        assert!(
            migrate_world_layout(directory.path(), &settings, "world")
                .unwrap()
                .is_none()
        );
        let invalid = Settings {
            world_container: "../escape".into(),
            ..Settings::default()
        };
        assert!(invalid.validate().is_err());
    }

    #[test]
    fn vanilla_access_keys_have_vanilla_defaults() {
        let parsed = Properties::parse("").unwrap();
        assert!(!parsed.white_list && !parsed.enforce_whitelist && !parsed.allow_flight);
        assert_eq!(parsed.op_permission_level, 4);
        assert_eq!(parsed.player_idle_timeout_minutes, 0);
        let parsed = Properties::parse(
            "white-list=true\nenforce-whitelist=true\nop-permission-level=2\nallow-flight=true\nplayer-idle-timeout=15\n",
        )
        .unwrap();
        assert!(parsed.white_list && parsed.enforce_whitelist && parsed.allow_flight);
        assert_eq!(parsed.op_permission_level, 2);
        assert_eq!(parsed.player_idle_timeout_minutes, 15);
        assert!(Properties::parse("op-permission-level=5").is_err());
    }

    #[test]
    fn world_names_are_portable_and_cannot_reference_windows_devices() {
        for name in [
            "CON",
            "nul.txt",
            "COM1",
            "lpt9.backup",
            "AUX",
            "PRN",
            "CONIN$",
            "CONOUT$",
            "COM¹",
            "LPT²",
            "world.",
            "bad?name",
            "name|pipe",
            "a<b",
            "quote\"",
            "bad\0name",
            "bad\tname",
            "../world",
            "a/b",
        ] {
            assert!(
                Properties::parse(&format!("level-name={name}")).is_err(),
                "accepted {name:?}"
            );
        }
        for name in ["world", "мир", "dimension-1", "COM10", "my.world"] {
            assert!(
                Properties::parse(&format!("level-name={name}")).is_ok(),
                "rejected {name:?}"
            );
        }
    }

    #[test]
    fn eula_acceptance_requires_one_unambiguous_boolean_key() {
        let directory = tempfile::tempdir().unwrap();
        let path = directory.path().join("eula.txt");
        for text in [
            "eula=true\neula=false",
            "eula=false\neula=true",
            "eula=true\neula=true",
            "eula=TRUE",
            "eula=yes",
            "eula=true # accepted",
            "eula=true\nunknown=true",
            "eula true",
        ] {
            fs::write(&path, text).unwrap();
            assert!(accepted_eula(&path).is_err(), "accepted {text:?}");
        }
        for (text, expected) in [
            ("# eula=true\n", false),
            ("eula=false", false),
            ("# agreement\n eula = true \n", true),
        ] {
            fs::write(&path, text).unwrap();
            assert_eq!(accepted_eula(&path).unwrap(), expected, "{text}");
        }
        assert!(!accepted_eula(&directory.path().join("missing.txt")).unwrap());
    }

    #[test]
    fn all_configuration_files_have_a_bounded_read() {
        let directory = tempfile::tempdir().unwrap();
        let path = directory.path().join("large.txt");
        fs::write(&path, format!("#{}", "x".repeat(1024 * 1024))).unwrap();
        assert!(Settings::load(&path).is_err());
        assert!(Properties::load(&path).is_err());
        assert!(accepted_eula(&path).is_err());
        assert!(Properties::parse(&format!("#{}", "x".repeat(1024 * 1024))).is_err());
    }

    #[test]
    fn existing_directories_cannot_masquerade_as_configuration_files() {
        for name in ["server.properties", "server.settings", "eula.txt"] {
            let directory = tempfile::tempdir().unwrap();
            fs::create_dir(directory.path().join(name)).unwrap();
            assert!(initialize(directory.path()).is_err(), "{name}");
            assert!(directory.path().join(name).is_dir());
        }
    }

    #[test]
    fn initialization_preserves_settings_and_existing_runtime_directories() {
        let directory = tempfile::tempdir().unwrap();
        let settings = "java_plugins=false\njava_executable='custom-java'\n";
        fs::write(directory.path().join("server.settings"), settings).unwrap();
        for name in [".cache", "libraries"] {
            fs::create_dir(directory.path().join(name)).unwrap();
            fs::write(directory.path().join(name).join("keep.txt"), "preserved").unwrap();
        }
        initialize(directory.path()).unwrap();
        initialize(directory.path()).unwrap();
        assert_eq!(
            fs::read_to_string(directory.path().join("server.settings")).unwrap(),
            settings
        );
        for name in [".cache", "libraries"] {
            assert_eq!(
                fs::read_to_string(directory.path().join(name).join("keep.txt")).unwrap(),
                "preserved"
            );
        }
    }

    #[test]
    fn connection_capacity_cannot_be_lower_than_advertised_player_capacity() {
        let properties = Properties::parse("max-players=200").unwrap();
        assert!(
            Settings::default()
                .validate_with_properties(&properties)
                .is_err()
        );
        let settings = Settings {
            max_connections: 200,
            ..Settings::default()
        };
        assert!(settings.validate_with_properties(&properties).is_ok());
    }

    #[test]
    fn anvil_config_accepts_unlimited_and_rejects_invalid_limits() {
        let directory = tempfile::tempdir().unwrap();
        let path = directory.path().join("server.settings");
        fs::write(
            &path,
            "[anvil]\nmax-repair-cost = -1\nprior-work-penalty = false\n",
        )
        .unwrap();
        let settings = Settings::load(&path).unwrap();
        assert!(
            toml::to_string(&settings)
                .unwrap()
                .contains("max-repair-cost = -1")
        );
        for key in [
            "max-repair-cost",
            "max-enchantment-level",
            "max-enchantments-per-item",
        ] {
            fs::write(&path, format!("[anvil]\n{key} = -2\n")).unwrap();
            assert!(Settings::load(&path).is_err());
        }
    }

    #[test]
    fn settings_reject_unknown_keys_and_empty_required_paths() {
        let directory = tempfile::tempdir().unwrap();
        let path = directory.path().join("server.settings");
        for text in [
            "netwrok_threads=2",
            "java_executable=''",
            "data_directory=''",
            "data_directory='x\u{0000}y'",
        ] {
            fs::write(&path, text).unwrap();
            assert!(Settings::load(&path).is_err(), "{text}");
        }
    }

    #[test]
    fn invalid_utf8_and_directory_inputs_report_the_configuration_path() {
        let directory = tempfile::tempdir().unwrap();
        let path = directory.path().join("broken.properties");
        fs::write(&path, [0xff, 0xfe, 0x00]).unwrap();
        for error in [
            Properties::load(&path).unwrap_err(),
            Settings::load(&path).unwrap_err(),
            accepted_eula(&path).unwrap_err(),
        ] {
            assert!(error.to_string().contains("broken.properties"));
        }
        let error = Properties::load(directory.path()).unwrap_err();
        assert!(error.to_string().contains("regular file"));
    }

    #[test]
    fn files_in_place_of_runtime_directories_are_preserved_and_rejected() {
        for name in [".cache", "libraries"] {
            let directory = tempfile::tempdir().unwrap();
            let path = directory.path().join(name);
            fs::write(&path, "user data").unwrap();
            assert!(initialize(directory.path()).is_err());
            assert_eq!(fs::read_to_string(&path).unwrap(), "user data");
        }
    }
}
