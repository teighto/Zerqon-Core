use serde::{Deserialize, Serialize, de::DeserializeOwned};
use std::{
    collections::{BTreeMap, HashMap},
    fs,
    io::Write,
    net::IpAddr,
    path::{Path, PathBuf},
    time::{Duration, Instant, SystemTime, UNIX_EPOCH},
};
use uuid::Uuid;

const MAX_FILE_BYTES: u64 = 8 * 1024 * 1024;
const USER_CACHE_LIMIT: usize = 1000;
const FOREVER: &str = "forever";

#[derive(Debug, thiserror::Error)]
pub enum AccessError {
    #[error("{0} is not a valid access list: {1}")]
    Parse(String, serde_json::Error),
    #[error("{0} exceeds 8 MiB")]
    TooLarge(String),
    #[error(transparent)]
    Io(#[from] std::io::Error),
    #[error(transparent)]
    Json(#[from] serde_json::Error),
}

#[derive(Clone, Debug, Deserialize, Serialize, PartialEq, Eq)]
pub struct PlayerBan {
    pub uuid: Uuid,
    pub name: String,
    #[serde(default = "now_text")]
    pub created: String,
    #[serde(default = "server_source")]
    pub source: String,
    #[serde(default = "forever")]
    pub expires: String,
    #[serde(default = "default_reason")]
    pub reason: String,
}

#[derive(Clone, Debug, Deserialize, Serialize, PartialEq, Eq)]
pub struct IpBan {
    pub ip: String,
    #[serde(default = "now_text")]
    pub created: String,
    #[serde(default = "server_source")]
    pub source: String,
    #[serde(default = "forever")]
    pub expires: String,
    #[serde(default = "default_reason")]
    pub reason: String,
}

#[derive(Clone, Debug, Deserialize, Serialize, PartialEq, Eq)]
pub struct Listed {
    pub uuid: Uuid,
    pub name: String,
}

#[derive(Clone, Debug, Deserialize, Serialize, PartialEq, Eq)]
struct CachedUser {
    uuid: Uuid,
    name: String,
    #[serde(rename = "expiresOn", default = "now_text")]
    expires_on: String,
}

pub enum Denial {
    Banned(String),
    IpBanned(String),
    NotWhitelisted,
}

impl Denial {
    pub fn message(&self) -> String {
        match self {
            Self::Banned(reason) => {
                format!("You are banned from this server.\nReason: {reason}")
            }
            Self::IpBanned(reason) => {
                format!("Your IP address is banned from this server.\nReason: {reason}")
            }
            Self::NotWhitelisted => "You are not whitelisted on this server!".into(),
        }
    }
}

pub struct AccessLists {
    directory: PathBuf,
    players: BTreeMap<Uuid, PlayerBan>,
    ips: BTreeMap<String, IpBan>,
    whitelist: BTreeMap<Uuid, Listed>,
    users: BTreeMap<Uuid, CachedUser>,
    whitelist_enabled: bool,
}

impl AccessLists {
    pub fn load(directory: &Path, whitelist_enabled: bool) -> Result<Self, AccessError> {
        let players: Vec<PlayerBan> = read_list(&directory.join("banned-players.json"))?;
        let ips: Vec<IpBan> = read_list(&directory.join("banned-ips.json"))?;
        let whitelist: Vec<Listed> = read_list(&directory.join("whitelist.json"))?;
        let users: Vec<CachedUser> = read_list(&directory.join("usercache.json"))?;
        Ok(Self {
            directory: directory.to_owned(),
            players: players.into_iter().map(|ban| (ban.uuid, ban)).collect(),
            ips: ips.into_iter().map(|ban| (ban.ip.clone(), ban)).collect(),
            whitelist: whitelist
                .into_iter()
                .map(|entry| (entry.uuid, entry))
                .collect(),
            users: users.into_iter().map(|user| (user.uuid, user)).collect(),
            whitelist_enabled,
        })
    }

    pub fn reload(&mut self) -> Result<(), AccessError> {
        *self = Self::load(&self.directory, self.whitelist_enabled)?;
        Ok(())
    }

    pub fn check(&self, uuid: Uuid, ip: Option<IpAddr>, operator: bool) -> Result<(), Denial> {
        if let Some(ban) = self.players.get(&uuid).filter(|ban| active(&ban.expires)) {
            return Err(Denial::Banned(ban.reason.clone()));
        }
        if let Some(ip) = ip
            && let Some(ban) = self
                .ips
                .get(&ip.to_string())
                .filter(|ban| active(&ban.expires))
        {
            return Err(Denial::IpBanned(ban.reason.clone()));
        }
        if self.whitelist_enabled && !operator && !self.whitelist.contains_key(&uuid) {
            return Err(Denial::NotWhitelisted);
        }
        Ok(())
    }

    pub fn directory(&self) -> &Path {
        &self.directory
    }

    pub fn whitelist_enabled(&self) -> bool {
        self.whitelist_enabled
    }

    pub fn is_whitelisted(&self, uuid: Uuid) -> bool {
        self.whitelist.contains_key(&uuid)
    }

    pub fn set_whitelist_enabled(&mut self, enabled: bool) {
        self.whitelist_enabled = enabled;
    }

    pub fn remember(&mut self, uuid: Uuid, name: &str) -> Result<(), AccessError> {
        if self.users.get(&uuid).is_some_and(|user| user.name == name) {
            return Ok(());
        }
        // Keep only displaced records for rollback. The caller holds the
        // access lock until remember returns, including on persistence errors.
        let mut displaced: Vec<_> = self
            .users
            .extract_if(.., |id, user| {
                *id == uuid || user.name.eq_ignore_ascii_case(name)
            })
            .collect();
        self.users.insert(
            uuid,
            CachedUser {
                uuid,
                name: name.into(),
                expires_on: format_time(SystemTime::now() + Duration::from_secs(30 * 86_400)),
            },
        );
        while self.users.len() > USER_CACHE_LIMIT {
            let oldest = self
                .users
                .values()
                .min_by(|left, right| left.expires_on.cmp(&right.expires_on))
                .map(|user| user.uuid);
            let Some(entry) = oldest.and_then(|id| self.users.remove_entry(&id)) else {
                break;
            };
            if entry.0 != uuid {
                displaced.push(entry);
            }
        }
        if let Err(error) = write_list(&self.directory.join("usercache.json"), self.users.values())
        {
            self.users.remove(&uuid);
            self.users.extend(displaced);
            return Err(error);
        }
        Ok(())
    }

    pub fn known(&self, name: &str) -> Option<(Uuid, String)> {
        self.users
            .values()
            .map(|user| (user.uuid, &user.name))
            .chain(self.players.values().map(|ban| (ban.uuid, &ban.name)))
            .chain(
                self.whitelist
                    .values()
                    .map(|entry| (entry.uuid, &entry.name)),
            )
            .find(|(_, known)| known.eq_ignore_ascii_case(name))
            .map(|(uuid, name)| (uuid, name.clone()))
    }

    pub fn ban(
        &mut self,
        uuid: Uuid,
        name: &str,
        source: &str,
        reason: Option<&str>,
    ) -> Result<bool, AccessError> {
        self.ban_until(uuid, name, source, reason, None)
    }

    /// `expires` is in seconds since 1970; without it the ban lasts forever.
    pub fn ban_until(
        &mut self,
        uuid: Uuid,
        name: &str,
        source: &str,
        reason: Option<&str>,
        expires: Option<i64>,
    ) -> Result<bool, AccessError> {
        let previous = persist_entry(
            &self.directory.join("banned-players.json"),
            &mut self.players,
            uuid,
            Some(PlayerBan {
                uuid,
                name: name.into(),
                created: now_text(),
                source: source.into(),
                expires: expires.map_or_else(forever, |seconds| {
                    let seconds = u64::try_from(seconds).unwrap_or(0);
                    format_time(UNIX_EPOCH + std::time::Duration::from_secs(seconds))
                }),
                reason: reason.map_or_else(default_reason, str::to_owned),
            }),
        )?;
        Ok(previous.is_none())
    }

    pub fn pardon(&mut self, name: &str) -> Result<Option<String>, AccessError> {
        let Some(uuid) = self
            .players
            .values()
            .find(|ban| ban.name.eq_ignore_ascii_case(name) || ban.uuid.to_string() == name)
            .map(|ban| ban.uuid)
        else {
            return Ok(None);
        };
        let removed = persist_entry(
            &self.directory.join("banned-players.json"),
            &mut self.players,
            uuid,
            None,
        )?;
        Ok(removed.map(|ban| ban.name))
    }

    pub fn ban_ip(
        &mut self,
        ip: IpAddr,
        source: &str,
        reason: Option<&str>,
    ) -> Result<bool, AccessError> {
        let key = ip.to_string();
        let previous = persist_entry(
            &self.directory.join("banned-ips.json"),
            &mut self.ips,
            key.clone(),
            Some(IpBan {
                ip: key,
                created: now_text(),
                source: source.into(),
                expires: forever(),
                reason: reason.map_or_else(default_reason, str::to_owned),
            }),
        )?;
        Ok(previous.is_none())
    }

    pub fn pardon_ip(&mut self, ip: IpAddr) -> Result<bool, AccessError> {
        let removed = persist_entry(
            &self.directory.join("banned-ips.json"),
            &mut self.ips,
            ip.to_string(),
            None,
        )?;
        Ok(removed.is_some())
    }

    pub fn whitelist_add(&mut self, uuid: Uuid, name: &str) -> Result<bool, AccessError> {
        let previous = persist_entry(
            &self.directory.join("whitelist.json"),
            &mut self.whitelist,
            uuid,
            Some(Listed {
                uuid,
                name: name.into(),
            }),
        )?;
        Ok(previous.is_none())
    }

    pub fn whitelist_remove(&mut self, name: &str) -> Result<Option<String>, AccessError> {
        let Some(uuid) = self
            .whitelist
            .values()
            .find(|entry| entry.name.eq_ignore_ascii_case(name))
            .map(|entry| entry.uuid)
        else {
            return Ok(None);
        };
        let removed = persist_entry(
            &self.directory.join("whitelist.json"),
            &mut self.whitelist,
            uuid,
            None,
        )?;
        Ok(removed.map(|entry| entry.name))
    }

    pub fn banned_players(&self) -> Vec<&PlayerBan> {
        self.players
            .values()
            .filter(|ban| active(&ban.expires))
            .collect()
    }

    pub fn banned_ips(&self) -> Vec<&IpBan> {
        self.ips
            .values()
            .filter(|ban| active(&ban.expires))
            .collect()
    }

    pub fn whitelisted(&self) -> Vec<&Listed> {
        self.whitelist.values().collect()
    }
}

/// Serialize in the original key order without cloning the whole map.
/// Readers must only see a change once its file has been published.
fn persist_entry<K: Ord, V: Serialize>(
    path: &Path,
    entries: &mut BTreeMap<K, V>,
    key: K,
    next: Option<V>,
) -> Result<Option<V>, AccessError> {
    use std::ops::Bound::{Excluded, Unbounded};
    if next.is_none() && !entries.contains_key(&key) {
        return Ok(None);
    }
    let before = entries
        .range::<K, _>((Unbounded, Excluded(&key)))
        .map(|(_, v)| v);
    let after = entries
        .range::<K, _>((Excluded(&key), Unbounded))
        .map(|(_, v)| v);
    write_list(path, before.chain(next.iter()).chain(after))?;
    Ok(match next {
        Some(entry) => entries.insert(key, entry),
        None => entries.remove(&key),
    })
}

pub struct ConnectionThrottle {
    window: Duration,
    recent: HashMap<IpAddr, Instant>,
}

impl ConnectionThrottle {
    pub fn new(window: Duration) -> Self {
        Self {
            window,
            recent: HashMap::new(),
        }
    }

    pub fn admit(&mut self, ip: IpAddr, now: Instant) -> bool {
        if self.window.is_zero() || ip.is_loopback() {
            return true;
        }
        if self.recent.len() > 4096 {
            let window = self.window;
            self.recent
                .retain(|_, last| now.saturating_duration_since(*last) < window);
        }
        let admitted = self
            .recent
            .get(&ip)
            .is_none_or(|last| now.saturating_duration_since(*last) >= self.window);
        self.recent.insert(ip, now);
        admitted
    }
}

fn read_list<T: DeserializeOwned>(path: &Path) -> Result<Vec<T>, AccessError> {
    let name = path.display().to_string();
    let bytes = match fs::metadata(path) {
        Ok(metadata) if metadata.len() > MAX_FILE_BYTES => return Err(AccessError::TooLarge(name)),
        Ok(_) => fs::read(path)?,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(Vec::new()),
        Err(error) => return Err(error.into()),
    };
    if bytes.iter().all(u8::is_ascii_whitespace) {
        return Ok(Vec::new());
    }
    serde_json::from_slice(&bytes).map_err(|error| AccessError::Parse(name, error))
}

fn write_list<'a, T: Serialize + 'a>(
    path: &Path,
    entries: impl Iterator<Item = &'a T>,
) -> Result<(), AccessError> {
    let entries: Vec<&T> = entries.collect();
    let mut bytes = serde_json::to_vec_pretty(&entries)?;
    bytes.push(b'\n');
    if bytes.len() as u64 > MAX_FILE_BYTES {
        return Err(AccessError::TooLarge(path.display().to_string()));
    }
    let parent = path.parent().unwrap_or(Path::new("."));
    let mut temporary = tempfile::NamedTempFile::new_in(parent)?;
    temporary.write_all(&bytes)?;
    temporary.as_file().sync_all()?;
    temporary
        .persist(path)
        .map_err(|error| AccessError::Io(error.error))?;
    Ok(())
}

fn active(expires: &str) -> bool {
    expires.eq_ignore_ascii_case(FOREVER)
        || parse_time(expires).is_none_or(|expiry| expiry > unix_now())
}

fn forever() -> String {
    FOREVER.into()
}

fn server_source() -> String {
    "Server".into()
}

fn default_reason() -> String {
    "Banned by an operator.".into()
}

fn now_text() -> String {
    format_time(SystemTime::now())
}

fn unix_now() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |elapsed| elapsed.as_secs() as i64)
}

pub fn format_time(time: SystemTime) -> String {
    let seconds = time
        .duration_since(UNIX_EPOCH)
        .map_or(0, |elapsed| elapsed.as_secs() as i64);
    let (year, month, day) = civil_from_days(seconds.div_euclid(86_400));
    let rest = seconds.rem_euclid(86_400);
    format!(
        "{year:04}-{month:02}-{day:02} {:02}:{:02}:{:02} +0000",
        rest / 3600,
        rest % 3600 / 60,
        rest % 60
    )
}

pub fn parse_time(text: &str) -> Option<i64> {
    let mut parts = text.split_whitespace();
    let date = parts.next()?;
    let time = parts.next()?;
    let zone = parts.next().unwrap_or("+0000");
    let mut date = date.split('-').map(str::parse::<i64>);
    let (year, month, day) = (date.next()?.ok()?, date.next()?.ok()?, date.next()?.ok()?);
    let mut time = time.split(':').map(str::parse::<i64>);
    let (hour, minute, second) = (time.next()?.ok()?, time.next()?.ok()?, time.next()?.ok()?);
    if !(1..=12).contains(&month) || !(1..=31).contains(&day) || zone.len() != 5 {
        return None;
    }
    let sign = match zone.as_bytes()[0] {
        b'+' => 1,
        b'-' => -1,
        _ => return None,
    };
    let offset_hours = zone[1..3].parse::<i64>().ok()?;
    let offset_minutes = zone[3..5].parse::<i64>().ok()?;
    let offset = sign * (offset_hours * 3600 + offset_minutes * 60);
    Some(days_from_civil(year, month, day) * 86_400 + hour * 3600 + minute * 60 + second - offset)
}

fn days_from_civil(year: i64, month: i64, day: i64) -> i64 {
    let year = if month <= 2 { year - 1 } else { year };
    let era = year.div_euclid(400);
    let yoe = year - era * 400;
    let mp = (month + 9) % 12;
    let doy = (153 * mp + 2) / 5 + day - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    era * 146_097 + doe - 719_468
}

fn civil_from_days(days: i64) -> (i64, i64, i64) {
    let z = days + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z - era * 146_097;
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let day = doy - (153 * mp + 2) / 5 + 1;
    let month = if mp < 10 { mp + 3 } else { mp - 9 };
    (yoe + era * 400 + i64::from(month <= 2), month, day)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn vanilla_timestamps_round_trip() {
        let time = UNIX_EPOCH + Duration::from_secs(1_798_675_200 + 3661);
        let text = format_time(time);
        assert_eq!(text, "2026-12-31 01:01:01 +0000");
        assert_eq!(parse_time(&text), Some(1_798_675_200 + 3661));
        assert_eq!(
            parse_time("2026-12-31 03:01:01 +0200"),
            Some(1_798_675_200 + 3661)
        );
        assert_eq!(parse_time("garbage"), None);
    }

    #[test]
    fn bans_whitelist_and_cache_persist_in_vanilla_files() {
        let directory = tempfile::tempdir().unwrap();
        let alice = Uuid::from_u128(1);
        let bob = Uuid::from_u128(2);
        let mut lists = AccessLists::load(directory.path(), false).unwrap();
        assert!(lists.check(alice, None, false).is_ok());
        assert!(
            lists
                .ban(alice, "Alice", "Console", Some("griefing"))
                .unwrap()
        );
        let ip: IpAddr = "203.0.113.7".parse().unwrap();
        lists.ban_ip(ip, "Console", None).unwrap();
        lists.whitelist_add(bob, "Bob").unwrap();
        lists.remember(bob, "Bob").unwrap();

        let mut lists = AccessLists::load(directory.path(), true).unwrap();
        match lists.check(alice, None, false) {
            Err(Denial::Banned(reason)) => assert_eq!(reason, "griefing"),
            _ => panic!("ban was not persisted"),
        }
        assert!(matches!(
            lists.check(bob, Some(ip), false),
            Err(Denial::IpBanned(_))
        ));
        assert!(lists.check(bob, None, false).is_ok());
        assert!(matches!(
            lists.check(Uuid::from_u128(3), None, false),
            Err(Denial::NotWhitelisted)
        ));
        assert!(lists.check(Uuid::from_u128(3), None, true).is_ok());
        assert_eq!(lists.known("bob"), Some((bob, "Bob".into())));
        assert_eq!(lists.known("ALICE"), Some((alice, "Alice".into())));
        assert_eq!(lists.pardon("alice").unwrap(), Some("Alice".into()));
        assert!(lists.pardon_ip(ip).unwrap());
        assert_eq!(lists.whitelist_remove("BOB").unwrap(), Some("Bob".into()));
        lists.reload().unwrap();
        assert!(lists.banned_players().is_empty() && lists.banned_ips().is_empty());
        assert!(lists.whitelisted().is_empty());
    }

    #[test]
    fn failed_whitelist_edit_keeps_the_last_durable_membership() {
        let directory = tempfile::tempdir().unwrap();
        let mut lists = AccessLists::load(directory.path(), true).unwrap();
        let alice = Uuid::from_u128(1);
        let bob = Uuid::from_u128(2);
        lists.whitelist_add(alice, "Alice").unwrap();
        let path = directory.path().join("whitelist.json");
        let previous = directory.path().join("previous.json");
        fs::rename(&path, &previous).unwrap();
        fs::create_dir(&path).unwrap();
        assert!(lists.whitelist_add(bob, "Bob").is_err());
        assert!(lists.whitelist_add(alice, "Renamed").is_err());
        assert!(lists.whitelist_remove("Alice").is_err());
        assert!(lists.check(alice, None, false).is_ok());
        assert!(matches!(
            lists.check(bob, None, false),
            Err(Denial::NotWhitelisted)
        ));
        assert_eq!(lists.whitelisted().len(), 1);
        assert_eq!(lists.whitelisted()[0].name, "Alice");
        fs::remove_dir(&path).unwrap();
        fs::rename(previous, path).unwrap();
        assert!(lists.whitelist_add(bob, "Bob").unwrap());
        lists.reload().unwrap();
        assert!(lists.check(alice, None, false).is_ok());
        assert!(lists.check(bob, None, false).is_ok());
    }

    #[test]
    fn failed_player_bans_and_pardons_do_not_change_login_decisions() {
        let directory = tempfile::tempdir().unwrap();
        let mut lists = AccessLists::load(directory.path(), false).unwrap();
        let alice = Uuid::from_u128(1);
        let bob = Uuid::from_u128(2);
        lists.ban(alice, "Alice", "Console", Some("prior")).unwrap();
        let path = directory.path().join("banned-players.json");
        fs::rename(&path, directory.path().join("previous.json")).unwrap();
        fs::create_dir(&path).unwrap();
        assert!(lists.ban(alice, "Alice", "Console", Some("later")).is_err());
        assert!(lists.ban(bob, "Bob", "Console", None).is_err());
        assert!(lists.pardon("Alice").is_err());
        assert!(
            matches!(lists.check(alice, None, true), Err(Denial::Banned(reason)) if reason == "prior")
        );
        assert!(lists.check(bob, None, false).is_ok());
    }

    #[test]
    fn failed_ip_bans_and_pardons_do_not_change_login_decisions() {
        let directory = tempfile::tempdir().unwrap();
        let mut lists = AccessLists::load(directory.path(), false).unwrap();
        let user = Uuid::from_u128(3);
        let blocked = "203.0.113.1".parse().unwrap();
        let open = "203.0.113.2".parse().unwrap();
        lists.ban_ip(blocked, "Console", Some("prior")).unwrap();
        let path = directory.path().join("banned-ips.json");
        fs::rename(&path, directory.path().join("previous.json")).unwrap();
        fs::create_dir(&path).unwrap();
        assert!(lists.ban_ip(blocked, "Console", Some("later")).is_err());
        assert!(lists.ban_ip(open, "Console", None).is_err());
        assert!(lists.pardon_ip(blocked).is_err());
        assert!(
            matches!(lists.check(user, Some(blocked), false), Err(Denial::IpBanned(reason)) if reason == "prior")
        );
        assert!(lists.check(user, Some(open), false).is_ok());
    }

    #[test]
    fn failed_user_cache_write_restores_displaced_profiles_and_allows_retry() {
        let directory = tempfile::tempdir().unwrap();
        let mut lists = AccessLists::load(directory.path(), false).unwrap();
        for index in 1..=USER_CACHE_LIMIT {
            let uuid = Uuid::from_u128(index as u128);
            lists.users.insert(
                uuid,
                CachedUser {
                    uuid,
                    name: format!("Player{index}"),
                    expires_on: "2000-01-01 00:00:00 +0000".into(),
                },
            );
        }
        let prior = lists.users.clone();
        let path = directory.path().join("usercache.json");
        fs::create_dir(&path).unwrap();
        let newcomer = Uuid::from_u128(42_000);
        assert!(lists.remember(newcomer, "NewPlayer").is_err());
        assert!(lists.users == prior, "evicted cached identities changed");
        assert!(lists.remember(Uuid::from_u128(1), "Player2").is_err());
        assert!(lists.users == prior, "renamed cached identities changed");
        fs::remove_dir(&path).unwrap();
        lists.remember(newcomer, "NewPlayer").unwrap();
        lists.reload().unwrap();
        assert_eq!(lists.users.len(), USER_CACHE_LIMIT);
        assert_eq!(
            lists.known("NewPlayer"),
            Some((newcomer, "NewPlayer".into()))
        );
    }

    #[test]
    fn oversized_ban_cannot_publish_an_unreadable_list() {
        let directory = tempfile::tempdir().unwrap();
        let mut lists = AccessLists::load(directory.path(), false).unwrap();
        let user = Uuid::from_u128(42);
        lists.ban(user, "Alice", "Console", Some("prior")).unwrap();
        let path = directory.path().join("banned-players.json");
        let committed = fs::read(&path).unwrap();
        let reason = "x".repeat(MAX_FILE_BYTES as usize);
        assert!(matches!(
            lists.ban(user, "Alice", "Console", Some(&reason)),
            Err(AccessError::TooLarge(_))
        ));
        assert_eq!(fs::read(path).unwrap(), committed);
        lists.reload().unwrap();
        assert!(
            matches!(lists.check(user, None, false), Err(Denial::Banned(reason)) if reason == "prior")
        );
    }

    #[test]
    fn access_updates_preserve_order_and_replace_an_existing_reason_once() {
        let directory = tempfile::tempdir().unwrap();
        let mut lists = AccessLists::load(directory.path(), false).unwrap();
        for id in [3, 1, 2] {
            assert!(
                lists
                    .ban(Uuid::from_u128(id), &format!("User{id}"), "Console", None)
                    .unwrap()
            );
        }
        assert!(
            !lists
                .ban(Uuid::from_u128(2), "User2", "Console", Some("updated"))
                .unwrap()
        );
        let path = directory.path().join("banned-players.json");
        let bans = read_list::<PlayerBan>(&path).unwrap();
        assert_eq!(
            bans.iter()
                .map(|ban| ban.uuid.as_u128())
                .collect::<Vec<_>>(),
            [1, 2, 3]
        );
        assert_eq!(bans[1].reason, "updated");
        assert_eq!(lists.pardon("User2").unwrap().as_deref(), Some("User2"));
        lists.reload().unwrap();
        assert_eq!(lists.banned_players().len(), 2);
        assert!(lists.check(Uuid::from_u128(2), None, false).is_ok());
    }

    #[test]
    fn expired_and_vanilla_entries_are_understood() {
        let directory = tempfile::tempdir().unwrap();
        fs::write(
            directory.path().join("banned-players.json"),
            r#"[{"uuid":"00000000-0000-0000-0000-000000000001","name":"Old","created":"2020-01-01 00:00:00 +0000","source":"Server","expires":"2021-01-01 00:00:00 +0000","reason":"temp"},
                {"uuid":"00000000-0000-0000-0000-000000000002","name":"Perm"}]"#,
        )
        .unwrap();
        let lists = AccessLists::load(directory.path(), false).unwrap();
        assert!(lists.check(Uuid::from_u128(1), None, false).is_ok());
        assert!(lists.check(Uuid::from_u128(2), None, false).is_err());
        fs::write(directory.path().join("whitelist.json"), "not json").unwrap();
        assert!(AccessLists::load(directory.path(), false).is_err());
    }

    #[test]
    fn throttle_limits_repeated_remote_logins() {
        let mut throttle = ConnectionThrottle::new(Duration::from_secs(4));
        let remote: IpAddr = "198.51.100.1".parse().unwrap();
        let now = Instant::now();
        assert!(throttle.admit(remote, now));
        assert!(!throttle.admit(remote, now + Duration::from_secs(1)));
        assert!(throttle.admit(remote, now + Duration::from_secs(6)));
        assert!(throttle.admit("127.0.0.1".parse().unwrap(), now));
        assert!(throttle.admit("127.0.0.1".parse().unwrap(), now));
    }
}
