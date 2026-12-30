//! What commands remember between restarts: stopwatches, planned functions, the
//! storage of `/data` and which data packs are off.
use crate::{Result, nbt::Nbt};
use serde::{Deserialize, Serialize};
use std::{
    collections::{BTreeMap, BTreeSet},
    io::{Read, Write},
    path::Path,
    time::Instant,
};
use uuid::Uuid;

const FILE: &str = "commands.json";
const MAX_FILE: u64 = 64 * 1024 * 1024;

#[derive(Debug, Deserialize, Serialize)]
pub(super) struct Watch {
    /// Milliseconds that passed before the server started or saved.
    before: u64,
    #[serde(skip, default = "Instant::now")]
    since: Instant,
}

impl Watch {
    pub(super) fn new() -> Self {
        Self {
            before: 0,
            since: Instant::now(),
        }
    }

    fn milliseconds(&self) -> u64 {
        let more = u64::try_from(self.since.elapsed().as_millis()).unwrap_or(u64::MAX);
        self.before.saturating_add(more)
    }

    pub(super) fn seconds(&self) -> f64 {
        self.milliseconds() as f64 / 1000.0
    }
}

/// A function that runs later.
#[derive(Clone, Debug, Deserialize, Serialize)]
pub(super) struct Planned {
    pub ticks: u64,
    pub function: String,
}

#[derive(Debug, Default, Deserialize, Serialize)]
pub(in crate::runtime) struct Ledger {
    world: Uuid,
    #[serde(default)]
    pub(super) watches: BTreeMap<String, Watch>,
    #[serde(default)]
    pub(super) planned: Vec<Planned>,
    #[serde(default)]
    pub(super) storage: BTreeMap<String, Nbt>,
    /// The state of each random sequence.
    #[serde(default)]
    pub(super) sequences: BTreeMap<String, u64>,
    /// Data packs that were switched off.
    #[serde(default)]
    pub(super) disabled: BTreeSet<String>,
    #[serde(skip)]
    dirty: bool,
}

impl Ledger {
    pub(in crate::runtime) fn open(store: &zerqon_world::WorldStore) -> Result<Self> {
        let path = store.root().join(FILE);
        let world = store.uuid()?;
        crate::player_store::reject_inventory_links(&path)?;
        let ledger: Self = match std::fs::File::open(&path) {
            Ok(file) => {
                if !file.metadata()?.is_file() || file.metadata()?.len() > MAX_FILE {
                    return Err("Invalid commands.json".into());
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
        if ledger.world != world {
            return Err("commands.json belongs to a different world".into());
        }
        Ok(ledger)
    }

    pub(super) fn mark(&mut self) {
        self.dirty = true;
    }

    /// Stopwatches always change, so they count only for a complete save.
    pub(super) fn unsaved(&mut self, complete: bool) -> Result<Option<Vec<u8>>> {
        if !(self.dirty || complete && !self.watches.is_empty()) {
            return Ok(None);
        }
        for watch in self.watches.values_mut() {
            watch.before = watch.milliseconds();
            watch.since = Instant::now();
        }
        let bytes = serde_json::to_vec(self)?;
        if bytes.len() as u64 > MAX_FILE {
            return Err("The data of commands is too large to save".into());
        }
        self.dirty = false;
        Ok(Some(bytes))
    }

    pub(super) fn store(root: &Path, bytes: &[u8]) -> Result<()> {
        let path = root.join(FILE);
        crate::player_store::reject_inventory_links(&path)?;
        let mut file = tempfile::NamedTempFile::new_in(root)?;
        file.write_all(bytes)?;
        file.as_file().sync_all()?;
        file.persist(path)?;
        Ok(())
    }

    /// Takes the functions whose time has come.
    pub(super) fn due(&mut self) -> Vec<String> {
        if self.planned.is_empty() {
            return Vec::new();
        }
        self.dirty = true;
        let mut due = Vec::new();
        self.planned.retain_mut(|plan| {
            plan.ticks = plan.ticks.saturating_sub(1);
            if plan.ticks == 0 {
                due.push(plan.function.clone());
            }
            plan.ticks > 0
        });
        due
    }
}
