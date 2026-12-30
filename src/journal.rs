//! What a player reached, unlocked and counted, in the files of the original.
use crate::{Result, advancements::Progress, advancements::progress::DATA_VERSION};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::{
    collections::{BTreeMap, BTreeSet, HashMap},
    io::Write,
    path::{Path, PathBuf},
    sync::{Arc, Mutex, MutexGuard, RwLock},
};
use uuid::Uuid;
use zerqon_inventory::{ItemStack, Slot};
use zerqon_protocol::codec::put_varint;
use zerqon_world::Dimension;

/// The statistic of a kind, such as `minecraft:custom`, and its amounts.
pub(crate) type Counts = BTreeMap<String, BTreeMap<String, i32>>;

#[derive(Clone, Debug, Default, Deserialize, PartialEq, Serialize)]
#[serde(default)]
pub(crate) struct Recipes {
    pub known: BTreeSet<String>,
    /// Not looked at yet.
    pub fresh: BTreeSet<String>,
    /// Open and filtered: the table, the furnace, the blast furnace, the smoker.
    pub settings: [bool; 8],
}

impl Recipes {
    pub(crate) fn settings_packet(&self) -> Vec<u8> {
        let mut packet = vec![77];
        packet.extend(self.settings.map(u8::from));
        packet
    }
}

#[derive(Default)]
pub(crate) struct Journal {
    /// Recipes and experience that wait for the end of the tick.
    pub taught: Vec<String>,
    pub points: i32,
    pub session: i32,
    pub name: String,
    pub progress: Progress,
    pub recipes: Recipes,
    pub counts: Counts,
    /// Counts that the client has not seen.
    pub untold: BTreeSet<(String, String)>,
    /// Nothing was sent yet, so the first packet starts afresh.
    pub greeted: bool,
    /// What the client can see of every tab.
    pub visible: BTreeMap<usize, BTreeSet<usize>>,
    /// Advancements with new progress and tabs with another view.
    pub changed: BTreeSet<usize>,
    pub roots: BTreeSet<usize>,
    pub dirty: bool,
    pub seen: Seen,
}

/// What the last look at a player found.
#[derive(Default)]
pub(crate) struct Seen {
    pub stock: Option<Vec<Slot>>,
    pub gear: BTreeMap<&'static str, ItemStack>,
    pub dimension: Option<Dimension>,
    /// Where the player left for the Nether.
    pub left_at: Option<[f64; 3]>,
    pub floating: Option<([f64; 3], u64)>,
    pub effects: BTreeMap<String, (u8, i32)>,
    pub wet: bool,
}

/// The content of the three files.
pub(crate) struct Pages {
    advancements: Vec<u8>,
    counts: Vec<u8>,
    recipes: Vec<u8>,
}

fn file(root: &Path, kind: &str, player: Uuid) -> PathBuf {
    let folder = root.join("players").join(kind);
    folder.join(format!("{player}.json"))
}

fn read(path: &Path) -> Result<Option<Vec<u8>>> {
    match std::fs::read(path) {
        Ok(bytes) => Ok(Some(bytes)),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(None),
        Err(error) => Err(error.into()),
    }
}

/// A broken file is put aside, so that nothing in it is lost for good.
fn load<T: Default>(path: &Path, parse: impl FnOnce(&[u8]) -> Result<T>) -> Result<T> {
    let Some(bytes) = read(path)? else {
        return Ok(T::default());
    };
    parse(&bytes).or_else(|error| {
        let aside = path.with_extension("json.broken");
        tracing::warn!(path = %path.display(), %error, "Broken player file was put aside");
        std::fs::rename(path, aside)?;
        Ok(T::default())
    })
}

impl Journal {
    pub(crate) fn open(root: &Path, player: Uuid) -> Result<Self> {
        let counts = |bytes: &[u8]| -> Result<Counts> {
            let mut file: Value = serde_json::from_slice(bytes)?;
            Ok(serde_json::from_value(file["stats"].take())?)
        };
        Ok(Self {
            progress: load(&file(root, "advancements", player), Progress::read)?,
            counts: load(&file(root, "stats", player), counts)?,
            recipes: load(&file(root, "recipes", player), |bytes| {
                Ok(serde_json::from_slice(bytes)?)
            })?,
            ..Self::default()
        })
    }

    pub(crate) fn pages(&self, done: impl Fn(&str) -> bool) -> Result<Pages> {
        let counts = json!({"stats": self.counts, "DataVersion": DATA_VERSION});
        Ok(Pages {
            advancements: self.progress.write(done)?,
            counts: serde_json::to_vec(&counts)?,
            recipes: serde_json::to_vec(&self.recipes)?,
        })
    }

    pub(crate) fn count(&mut self, kind: &str, name: &str, amount: i32) -> i32 {
        let counts = self.counts.entry(kind.to_owned()).or_default();
        let value = counts.entry(name.to_owned()).or_default();
        *value = value.saturating_add(amount).max(0);
        let value = *value;
        self.untold.insert((kind.to_owned(), name.to_owned()));
        self.dirty = true;
        value
    }

    pub(crate) fn amount(&self, kind: &str, name: &str) -> i32 {
        let counts = self.counts.get(kind);
        counts
            .and_then(|counts| counts.get(name))
            .copied()
            .unwrap_or(0)
    }

    /// The counts that changed since the client asked for the last time.
    pub(crate) fn counts_packet(
        &mut self,
        number: impl Fn(&str, &str) -> Option<(i32, i32)>,
    ) -> Vec<u8> {
        let untold = std::mem::take(&mut self.untold);
        let known: Vec<_> = untold
            .iter()
            .filter_map(|(kind, name)| {
                let (kind_id, id) = number(kind, name)?;
                Some([kind_id, id, self.amount(kind, name)])
            })
            .collect();
        let mut packet = vec![3];
        put_varint(known.len() as i32, &mut packet);
        known
            .iter()
            .flatten()
            .for_each(|value| put_varint(*value, &mut packet));
        packet
    }

    /// Every count, for a client that has just joined.
    pub(crate) fn tell_everything(&mut self) {
        let all = self
            .counts
            .iter()
            .flat_map(|(kind, counts)| counts.keys().map(|name| (kind.clone(), name.clone())));
        self.untold = all.collect();
    }
}

impl Pages {
    pub(crate) fn store(&self, root: &Path, player: Uuid) -> Result<()> {
        for (kind, bytes) in [
            ("advancements", &self.advancements),
            ("stats", &self.counts),
            ("recipes", &self.recipes),
        ] {
            let path = file(root, kind, player);
            let folder = path.parent().ok_or("A player file has no folder")?;
            std::fs::create_dir_all(folder)?;
            let mut file = tempfile::NamedTempFile::new_in(folder)?;
            file.write_all(bytes)?;
            file.flush()?;
            file.persist(&path)?;
        }
        Ok(())
    }
}

/// The journals of everybody who is connected.
#[derive(Default)]
pub(crate) struct Journals {
    pub tree: RwLock<Arc<crate::advancements::Tree>>,
    open: Mutex<HashMap<Uuid, Journal>>,
    /// Lines about advancements that wait for the end of the tick.
    pub news: Mutex<Vec<bytes::Bytes>>,
    /// Advancements of plugins, over those of data packs.
    pub plugins: Mutex<BTreeMap<String, Value>>,
    /// Grows when other advancements are loaded.
    pub version: std::sync::atomic::AtomicU32,
}

impl Journals {
    pub(crate) fn tree(&self) -> Arc<crate::advancements::Tree> {
        let tree = self.tree.read().unwrap_or_else(|error| error.into_inner());
        Arc::clone(&tree)
    }

    pub(crate) fn all(&self) -> MutexGuard<'_, HashMap<Uuid, Journal>> {
        self.open.lock().unwrap_or_else(|error| error.into_inner())
    }

    pub(crate) fn with<T>(&self, player: Uuid, work: impl FnOnce(&mut Journal) -> T) -> Option<T> {
        self.all().get_mut(&player).map(work)
    }
}

/// The names of `minecraft:custom` in the order of their numbers.
pub(crate) const CUSTOM: [&str; 78] = [
    "leave_game",
    "play_time",
    "total_world_time",
    "time_since_death",
    "time_since_rest",
    "sneak_time",
    "walk_one_cm",
    "crouch_one_cm",
    "sprint_one_cm",
    "walk_on_water_one_cm",
    "fall_one_cm",
    "climb_one_cm",
    "fly_one_cm",
    "walk_under_water_one_cm",
    "minecart_one_cm",
    "boat_one_cm",
    "pig_one_cm",
    "happy_ghast_one_cm",
    "horse_one_cm",
    "aviate_one_cm",
    "swim_one_cm",
    "strider_one_cm",
    "nautilus_one_cm",
    "jump",
    "drop",
    "damage_dealt",
    "damage_dealt_absorbed",
    "damage_dealt_resisted",
    "damage_taken",
    "damage_blocked_by_shield",
    "damage_absorbed",
    "damage_resisted",
    "deaths",
    "mob_kills",
    "animals_bred",
    "player_kills",
    "fish_caught",
    "talked_to_villager",
    "traded_with_villager",
    "eat_cake_slice",
    "fill_cauldron",
    "use_cauldron",
    "clean_armor",
    "clean_banner",
    "clean_shulker_box",
    "interact_with_brewingstand",
    "interact_with_beacon",
    "inspect_dropper",
    "inspect_hopper",
    "inspect_dispenser",
    "play_noteblock",
    "tune_noteblock",
    "pot_flower",
    "trigger_trapped_chest",
    "open_enderchest",
    "enchant_item",
    "play_record",
    "interact_with_furnace",
    "interact_with_crafting_table",
    "open_chest",
    "sleep_in_bed",
    "sleep_in_straw_bed",
    "open_shulker_box",
    "open_barrel",
    "interact_with_blast_furnace",
    "interact_with_smoker",
    "interact_with_lectern",
    "interact_with_campfire",
    "interact_with_cartography_table",
    "interact_with_loom",
    "interact_with_stonecutter",
    "bell_ring",
    "raid_trigger",
    "raid_win",
    "interact_with_anvil",
    "interact_with_grindstone",
    "target_hit",
    "interact_with_smithing_table",
];

/// The kinds of statistics in the order of their numbers.
pub(crate) const KINDS: [&str; 9] = [
    "mined",
    "crafted",
    "used",
    "broken",
    "picked_up",
    "dropped",
    "killed",
    "killed_by",
    "custom",
];

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn journals_survive_their_files() {
        let folder = tempfile::tempdir().unwrap();
        let player = Uuid::from_u128(7);
        let mut journal = Journal::open(folder.path(), player).unwrap();
        assert_eq!(journal.count("minecraft:custom", "minecraft:jump", 2), 2);
        assert_eq!(journal.count("minecraft:custom", "minecraft:jump", 3), 5);
        journal
            .progress
            .reach("minecraft:story/root", "crafting_table", 1000);
        journal.recipes.known.insert("minecraft:stick".into());
        journal.recipes.settings[2] = true;
        let pages = journal.pages(|_| true).unwrap();
        pages.store(folder.path(), player).unwrap();
        let again = Journal::open(folder.path(), player).unwrap();
        assert_eq!(again.counts, journal.counts);
        assert_eq!(again.progress, journal.progress);
        assert_eq!(again.recipes, journal.recipes);
        assert_eq!(again.recipes.settings_packet()[3], 1);
    }

    #[test]
    fn broken_files_are_put_aside() {
        let folder = tempfile::tempdir().unwrap();
        let player = Uuid::from_u128(8);
        let path = file(folder.path(), "stats", player);
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(&path, "{").unwrap();
        assert!(
            Journal::open(folder.path(), player)
                .unwrap()
                .counts
                .is_empty()
        );
        assert!(!path.exists() && path.with_extension("json.broken").exists());
    }

    #[test]
    fn only_new_counts_are_told() {
        let mut journal = Journal::default();
        journal.count("minecraft:custom", "minecraft:jump", 300);
        journal.count("minecraft:custom", "minecraft:unknown", 1);
        let number = |_: &str, name: &str| (name == "minecraft:jump").then_some((8, 23));
        assert_eq!(journal.counts_packet(number), [3, 1, 8, 23, 0xac, 2]);
        assert_eq!(journal.counts_packet(number), [3, 0]);
        journal.tell_everything();
        assert_eq!(journal.untold.len(), 2);
    }
}
