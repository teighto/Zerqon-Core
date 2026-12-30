//! Key-value data that Rust plugins keep between restarts.
//!
//! Every plugin owns one JSON file. Reads and writes use memory, and changed
//! files are replaced atomically once every few seconds and at shutdown.
use crate::Result;
use std::{
    collections::BTreeMap,
    io::{Read, Write},
    path::{Path, PathBuf},
    sync::{Arc, Mutex, MutexGuard},
};
use zerqon_plugin_api::{MAX_STORAGE_BYTES, MAX_STORAGE_VALUE_BYTES, storage_key};

const MAX_KEYS: usize = 1024;
// JSON may escape one byte as six, and every entry needs quotes and a separator.
const MAX_FILE_BYTES: u64 = 8 * 1024 * 1024;

#[derive(Default)]
struct Entry {
    values: BTreeMap<String, String>,
    bytes: usize,
    changed: bool,
    // A file that could not be read is never overwritten.
    damaged: bool,
}

impl Entry {
    fn new(values: BTreeMap<String, String>) -> Option<Self> {
        let bytes = values
            .iter()
            .map(|(key, value)| key.len() + value.len())
            .sum();
        let valid = values.len() <= MAX_KEYS
            && bytes <= MAX_STORAGE_BYTES
            && values
                .iter()
                .all(|(key, value)| storage_key(key) && value.len() <= MAX_STORAGE_VALUE_BYTES);
        valid.then_some(Self {
            values,
            bytes,
            ..Self::default()
        })
    }
}

#[derive(Default)]
pub struct PluginStorage {
    directory: PathBuf,
    plugins: Mutex<BTreeMap<String, Entry>>,
    // Two writers must not replace a newer file with an older snapshot.
    writer: Mutex<()>,
}

impl PluginStorage {
    /// Blocking. Loads every stored file, so that later reads never touch the disk.
    pub fn open(directory: PathBuf) -> Result<Self> {
        let mut plugins = BTreeMap::new();
        let entries = match std::fs::read_dir(&directory) {
            Ok(entries) => Some(entries),
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => None,
            Err(error) => return Err(error.into()),
        };
        for file in entries.into_iter().flatten() {
            let path = file?.path();
            if path.extension().is_none_or(|extension| extension != "json") {
                continue;
            }
            let Some(name) = path.file_stem().and_then(|name| name.to_str()) else {
                continue;
            };
            let entry = load(&path).unwrap_or_else(|error| {
                tracing::error!(plugin = name, %error, "Plugin storage is damaged; the file is kept and new values are refused");
                Entry {
                    damaged: true,
                    ..Entry::default()
                }
            });
            plugins.insert(name.to_owned(), entry);
        }
        Ok(Self {
            directory,
            plugins: Mutex::new(plugins),
            writer: Mutex::new(()),
        })
    }

    fn plugins(&self) -> MutexGuard<'_, BTreeMap<String, Entry>> {
        self.plugins
            .lock()
            .unwrap_or_else(|error| error.into_inner())
    }

    /// `Err` means that the plugin's file is damaged.
    pub fn get(&self, plugin: &str, key: &str) -> Result<Option<String>> {
        match self.plugins().get(plugin) {
            Some(entry) if entry.damaged => Err("Plugin storage file is damaged".into()),
            Some(entry) => Ok(entry.values.get(key).cloned()),
            None => Ok(None),
        }
    }

    pub fn set(&self, plugin: &str, key: String, value: String) -> Result<()> {
        if !storage_key(&key) || value.len() > MAX_STORAGE_VALUE_BYTES {
            return Err("Invalid plugin storage key or value".into());
        }
        let mut plugins = self.plugins();
        let entry = plugins.entry(plugin.to_owned()).or_default();
        if entry.damaged {
            return Err("Plugin storage file is damaged".into());
        }
        let previous = entry.values.get(&key);
        if previous == Some(&value) {
            return Ok(());
        }
        let bytes = entry.bytes - previous.map_or(0, |value| key.len() + value.len())
            + key.len()
            + value.len();
        if bytes > MAX_STORAGE_BYTES || previous.is_none() && entry.values.len() >= MAX_KEYS {
            return Err("Plugin storage is full".into());
        }
        entry.bytes = bytes;
        entry.values.insert(key, value);
        entry.changed = true;
        Ok(())
    }

    pub fn delete(&self, plugin: &str, key: &str) {
        if let Some(entry) = self.plugins().get_mut(plugin)
            && let Some(value) = entry.values.remove(key)
        {
            entry.bytes -= key.len() + value.len();
            entry.changed = true;
        }
    }

    pub async fn flush(self: &Arc<Self>) -> Result<()> {
        if !self.plugins().values().any(|entry| entry.changed) {
            return Ok(());
        }
        let storage = Arc::clone(self);
        tokio::task::spawn_blocking(move || storage.write_changed()).await?
    }

    fn write_changed(&self) -> Result<()> {
        let _writer = self
            .writer
            .lock()
            .unwrap_or_else(|error| error.into_inner());
        let changed: Vec<_> = self
            .plugins()
            .iter_mut()
            .filter(|(_, entry)| entry.changed)
            .map(|(name, entry)| {
                entry.changed = false;
                (name.clone(), entry.values.clone())
            })
            .collect();
        let mut failure = None;
        for (name, values) in changed {
            if let Err(error) = self.write(&name, &values) {
                if let Some(entry) = self.plugins().get_mut(&name) {
                    entry.changed = true;
                }
                failure = Some(format!("plugin storage {name}: {error}"));
            }
        }
        failure.map_or(Ok(()), |error| Err(error.into()))
    }

    fn write(&self, name: &str, values: &BTreeMap<String, String>) -> Result<()> {
        std::fs::create_dir_all(&self.directory)?;
        let path = self.directory.join(format!("{name}.json"));
        crate::player_store::reject_inventory_links(&path)?;
        let mut file = tempfile::NamedTempFile::new_in(&self.directory)?;
        serde_json::to_writer_pretty(std::io::BufWriter::new(file.as_file_mut()), values)?;
        file.write_all(b"\n")?;
        file.as_file().sync_all()?;
        file.persist(&path)?;
        Ok(())
    }
}

fn load(path: &Path) -> Result<Entry> {
    crate::player_store::reject_inventory_links(path)?;
    let mut text = String::new();
    std::fs::File::open(path)?
        .take(MAX_FILE_BYTES + 1)
        .read_to_string(&mut text)?;
    if text.len() as u64 > MAX_FILE_BYTES {
        return Err("file is too large".into());
    }
    Entry::new(serde_json::from_str(&text)?).ok_or_else(|| "values exceed the limits".into())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn values_survive_a_restart_and_stay_separate_per_plugin() {
        let directory = tempfile::tempdir().unwrap();
        let path = directory.path().join("rust-data");
        let storage = Arc::new(PluginStorage::open(path.clone()).unwrap());
        storage
            .set("homes", "alex".into(), "1 64 \"2\"\n".into())
            .unwrap();
        storage.set("homes", "gone".into(), "x".into()).unwrap();
        storage.delete("homes", "gone");
        storage
            .set("other", "alex".into(), "другое".into())
            .unwrap();
        storage.flush().await.unwrap();

        let storage = PluginStorage::open(path).unwrap();
        assert_eq!(
            storage.get("homes", "alex").unwrap().unwrap(),
            "1 64 \"2\"\n"
        );
        assert_eq!(storage.get("homes", "gone").unwrap(), None);
        assert_eq!(storage.get("other", "alex").unwrap().unwrap(), "другое");
        assert_eq!(storage.get("absent", "alex").unwrap(), None);
    }

    #[test]
    fn limits_are_exact_and_replacing_a_value_frees_its_old_size() {
        let storage = PluginStorage::default();
        let value = "v".repeat(MAX_STORAGE_VALUE_BYTES);
        let mut stored = 0;
        while storage
            .set("a", format!("{stored:04}"), value.clone())
            .is_ok()
        {
            stored += 1;
        }
        assert_eq!(stored, MAX_STORAGE_BYTES / (MAX_STORAGE_VALUE_BYTES + 4));
        storage.set("a", "0000".into(), "short".into()).unwrap();
        storage.set("a", "next".into(), value.clone()).unwrap();
        assert!(storage.set("a", "more".into(), value).is_err());
        for index in 0..MAX_KEYS {
            storage.set("b", index.to_string(), String::new()).unwrap();
        }
        assert!(storage.set("b", "extra".into(), String::new()).is_err());
        storage
            .set("b", "5".into(), "still writable".into())
            .unwrap();
    }

    #[tokio::test]
    async fn a_damaged_file_is_reported_and_never_overwritten() {
        let directory = tempfile::tempdir().unwrap();
        let path = directory.path().join("broken.json");
        std::fs::write(&path, "{\"a\": ").unwrap();
        let storage = Arc::new(PluginStorage::open(directory.path().to_owned()).unwrap());
        assert!(storage.get("broken", "a").is_err());
        assert!(storage.set("broken", "a".into(), "b".into()).is_err());
        storage.delete("broken", "a");
        storage.flush().await.unwrap();
        assert_eq!(std::fs::read_to_string(&path).unwrap(), "{\"a\": ");
    }
}
