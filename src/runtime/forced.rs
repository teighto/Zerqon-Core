//! Chunks that stay loaded and alive without a player beside them.
use super::{State, World};
use crate::Result;
use serde_json::{Value, json};
use std::{
    collections::{BTreeMap, BTreeSet},
    io::Write,
    sync::Arc,
};

const FILE: &str = "forced-chunks.json";
/// They all stay in memory, so a world cannot have any number of them.
const MOST: usize = 4096;
/// How many missing ones one look loads.
const LOADS: usize = 16;

pub(crate) type Column = (i32, i32);

#[derive(Default)]
pub(super) struct Forced {
    /// From /forceload; they survive a restart.
    saved: BTreeSet<Column>,
    /// Plugins hold these until they let go or stop.
    tickets: BTreeMap<Column, BTreeSet<String>>,
    all: Arc<BTreeSet<Column>>,
}

impl Forced {
    pub(super) fn open(root: &std::path::Path) -> Result<Self> {
        let saved = match std::fs::read(root.join(FILE)) {
            Ok(bytes) => serde_json::from_slice::<BTreeSet<Column>>(&bytes)?,
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => BTreeSet::new(),
            Err(error) => return Err(error.into()),
        };
        if saved.len() > MOST {
            return Err("Too many force loaded chunks".into());
        }
        Ok(Self {
            all: Arc::new(saved.clone()),
            saved,
            tickets: BTreeMap::new(),
        })
    }

    pub(super) fn all(&self) -> &Arc<BTreeSet<Column>> {
        &self.all
    }

    fn save(saved: &BTreeSet<Column>, root: &std::path::Path) -> Result<()> {
        let mut file = tempfile::NamedTempFile::new_in(root)?;
        serde_json::to_writer(&mut file, saved)?;
        file.flush()?;
        file.as_file().sync_all()?;
        file.persist(root.join(FILE))?;
        Ok(())
    }

    fn refresh(&mut self) {
        let tickets = self.tickets.keys().copied();
        self.all = Arc::new(self.saved.iter().copied().chain(tickets).collect());
    }
}

impl World {
    fn with_forced<T>(&self, work: impl FnOnce(&mut Forced) -> T) -> T {
        work(
            &mut self
                .forced
                .lock()
                .unwrap_or_else(|error| error.into_inner()),
        )
    }

    /// Everything that has to stay alive.
    pub(crate) fn forced(&self) -> Arc<BTreeSet<Column>> {
        self.with_forced(|forced| Arc::clone(&forced.all))
    }

    /// What /forceload marked.
    pub(super) fn marked(&self) -> BTreeSet<Column> {
        self.with_forced(|forced| forced.saved.clone())
    }

    /// Marks chunks or takes the marks off; says which of them changed.
    pub(super) async fn mark(
        self: &Arc<Self>,
        columns: Vec<Column>,
        add: bool,
    ) -> Result<Vec<Column>> {
        let world = Arc::clone(self);
        let changed = self
            .execute(move || {
                world.with_forced(|forced| {
                    let mut saved = forced.saved.clone();
                    let changed: Vec<_> = columns
                        .into_iter()
                        .filter(|&column| {
                            if add {
                                saved.insert(column)
                            } else {
                                saved.remove(&column)
                            }
                        })
                        .collect();
                    if changed.is_empty() {
                        return Ok(changed);
                    }
                    if saved.len() > MOST {
                        return Err(format!("A world can have {MOST} force loaded chunks").into());
                    }
                    Forced::save(&saved, world.store.root())?;
                    forced.saved = saved;
                    forced.refresh();
                    Ok(changed)
                })
            })
            .await?;
        if !changed.is_empty() {
            self.pin_forced()?;
        }
        Ok(changed)
    }

    /// Plugins hold a chunk, each on its own account.
    pub(super) fn ticket(&self, plugin: &str, columns: &[Column], add: bool) -> Result<()> {
        self.with_forced(|forced| {
            for column in columns {
                if add {
                    if forced.tickets.len() >= MOST && !forced.tickets.contains_key(column) {
                        return Err(format!("Plugins can hold {MOST} chunks of a world"));
                    }
                    let holders = forced.tickets.entry(*column).or_default();
                    holders.insert(plugin.to_owned());
                } else if let Some(holders) = forced.tickets.get_mut(column) {
                    holders.remove(plugin);
                    if holders.is_empty() {
                        forced.tickets.remove(column);
                    }
                }
            }
            forced.refresh();
            Ok(())
        })?;
        self.pin_forced()
    }

    /// The cache never drops a chunk that has to stay.
    fn pin_forced(&self) -> Result<()> {
        let mut cache = self.cache.lock().map_err(|_| "chunk cache lock poisoned")?;
        cache.pin(self.forced().iter().copied().collect());
        Ok(())
    }

    /// Loads what has to stay but is not there yet, as after a restart.
    pub(crate) async fn keep_forced(&self) -> Result<()> {
        let forced = self.forced();
        if forced.is_empty() {
            return Ok(());
        }
        let loaded = self.chunk_index()?;
        let missing: Vec<_> = forced
            .iter()
            .filter(|column| !loaded.contains_key(column))
            .take(LOADS)
            .copied()
            .collect();
        drop(loaded);
        for (x, z) in missing {
            match self.chunk(x, z).await {
                Err(error) if !World::missing_imported_chunk(error.as_ref()) => return Err(error),
                _ => {}
            }
        }
        Ok(())
    }

    pub(super) fn forced_view(&self) -> Value {
        self.with_forced(|forced| {
            let tickets: Vec<_> = forced
                .tickets
                .iter()
                .map(|((x, z), plugins)| json!([x, z, plugins]))
                .collect();
            json!({"saved": forced.saved, "tickets": tickets})
        })
    }
}

impl State {
    /// A Bukkit plugin marks a chunk, holds it or lets it go.
    pub(super) async fn paper_forced(&self, action: &Value) -> Result<()> {
        let dimension = action["dimension"].as_str().unwrap_or_default();
        let world = zerqon_world::Dimension::from_key(dimension)
            .and_then(|dimension| self.world_in(dimension))
            .ok_or("Unknown world")?;
        let columns: Vec<Column> = serde_json::from_value(action["chunks"].clone())?;
        let add = action["add"] == true;
        match action["plugin"].as_str() {
            Some(plugin) => world.ticket(plugin, &columns, add)?,
            None => {
                world.mark(columns, add).await?;
            }
        }
        world.keep_forced().await
    }
}
