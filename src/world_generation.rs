use crate::Result;
use serde::{Deserialize, Serialize};
use std::{
    fs::{self, File},
    io::{Read, Write},
    path::Path,
    sync::Arc,
};
use zerqon_world::{
    EndGenerator, EndLand, EndPalette, EndWorld, NORMAL_GENERATION_GUARD,
    NORMAL_GENERATION_GUARD_V2, NORMAL_GENERATION_GUARD_V3, NormalVersion, WorldStore,
};

const BINDING: &str = "normal-generator.json";
/// It says that the End is the one of the official server. Ends that are older
/// than this file keep their first land.
const END_BINDING: &str = "end-generator.json";
const GUARD: &str = "IMPORT_INCOMPLETE";

#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
struct Binding {
    version: u32,
    minecraft: String,
    protocol: u32,
    seed: u64,
}

#[derive(Debug, PartialEq, Eq)]
pub struct PreparedWorld {
    pub seed: u64,
    pub normal_version: Option<NormalVersion>,
}

/// The land of the End, which stays the same as long as the world exists.
pub fn end(store: &WorldStore, seed: u64, palette: EndPalette) -> Result<EndWorld> {
    let path = store.root().join(END_BINDING);
    let mut seed = seed;
    if let Some(binding) = read_optional(&path)? {
        let binding: Binding = serde_json::from_slice(&binding)?;
        if binding.version != 2 {
            return Err("the End was made by a newer generator".into());
        }
        // A flat world may have got another seed since then.
        seed = binding.seed;
    } else {
        if store.has_chunks()? {
            return Ok(EndWorld::Simple(Box::new(EndGenerator::new(seed, palette))));
        }
        let binding = Binding {
            version: 2,
            minecraft: "26.3".into(),
            protocol: 777,
            seed,
        };
        let temporary = path.with_extension("json.tmp");
        let mut file = File::create(&temporary)?;
        file.write_all(&serde_json::to_vec(&binding)?)?;
        file.sync_all()?;
        fs::rename(&temporary, &path)?;
    }
    Ok(EndWorld::Land(Arc::new(EndLand::new(seed, palette))))
}

pub fn prepare(path: &Path, normal: bool, configured: Option<u64>) -> Result<PreparedWorld> {
    let exists = match fs::symlink_metadata(path) {
        Ok(metadata) if metadata.is_dir() && !metadata.file_type().is_symlink() => true,
        Ok(_) => return Err("world path must be a regular directory".into()),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => false,
        Err(error) => return Err(error.into()),
    };
    if exists {
        let binding_path = path.join(BINDING);
        let binding = read_optional(&binding_path)?;
        let guard = read_optional(&path.join(GUARD))?;
        if !normal {
            if binding.is_some()
                || matches!(
                    guard.as_deref(),
                    Some(
                        NORMAL_GENERATION_GUARD
                            | NORMAL_GENERATION_GUARD_V2
                            | NORMAL_GENERATION_GUARD_V3
                    )
                )
            {
                return Err("this world requires level-type=normal".into());
            }
            return Ok(PreparedWorld {
                seed: configured.unwrap_or(0),
                normal_version: None,
            });
        }
        let Some(binding) = binding else {
            return Err(
                "normal generation requires a new level-name; existing worlds are preserved".into(),
            );
        };
        let binding: Binding = serde_json::from_slice(&binding)?;
        if binding.minecraft != "26.3" || binding.protocol != 777 {
            return Err("normal generator version differs from this world".into());
        }
        let version = match (binding.version, guard.as_deref()) {
            (1, Some(NORMAL_GENERATION_GUARD)) => NormalVersion::V1,
            (2, Some(NORMAL_GENERATION_GUARD_V2)) => NormalVersion::V2,
            (3, Some(NORMAL_GENERATION_GUARD_V3)) => NormalVersion::V3,
            _ => {
                return Err("normal world generator version and downgrade guard must match".into());
            }
        };
        if configured.is_some_and(|seed| seed != binding.seed) {
            tracing::warn!(
                seed = binding.seed as i64,
                "level-seed differs from the existing world; keeping the world's own seed"
            );
        }
        return Ok(PreparedWorld {
            seed: binding.seed,
            normal_version: Some(version),
        });
    }
    let seed = configured.unwrap_or_else(|| uuid::Uuid::new_v4().as_u64_pair().0);
    if !normal {
        return Ok(PreparedWorld {
            seed,
            normal_version: None,
        });
    }
    let parent = path
        .parent()
        .filter(|parent| !parent.as_os_str().is_empty())
        .unwrap_or(Path::new("."));
    fs::create_dir_all(parent)?;
    let stage = tempfile::Builder::new()
        .prefix(".zerqon-normal-")
        .tempdir_in(parent)?;
    let store = WorldStore::open(stage.path())?;
    let binding = Binding {
        version: 3,
        minecraft: "26.3".into(),
        protocol: 777,
        seed,
    };
    write_synced(&stage.path().join(BINDING), &serde_json::to_vec(&binding)?)?;
    write_synced(&stage.path().join(GUARD), NORMAL_GENERATION_GUARD_V3)?;
    drop(store);
    #[cfg(unix)]
    File::open(stage.path())?.sync_all()?;
    publish(stage.path(), path)?;
    #[cfg(unix)]
    File::open(parent)?.sync_all()?;
    Ok(PreparedWorld {
        seed,
        normal_version: Some(NormalVersion::V3),
    })
}

fn publish(stage: &Path, destination: &Path) -> Result<()> {
    // TempDir owns cleanup; persist_noclobber also fences a concurrently created destination.
    tempfile::TempPath::try_from_path(stage)?
        .persist_noclobber(destination)
        .map_err(|error| error.error)?;
    Ok(())
}

fn read_optional(path: &Path) -> Result<Option<Vec<u8>>> {
    let metadata = match fs::symlink_metadata(path) {
        Ok(metadata) => metadata,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Err(error) => return Err(error.into()),
    };
    if !metadata.is_file() || metadata.file_type().is_symlink() || metadata.len() > 4096 {
        return Err(format!("invalid world marker: {}", path.display()).into());
    }
    let mut bytes = Vec::new();
    File::open(path)?.take(4097).read_to_end(&mut bytes)?;
    if bytes.len() > 4096 {
        return Err("world marker exceeds its size limit".into());
    }
    Ok(Some(bytes))
}

fn write_synced(path: &Path, bytes: &[u8]) -> Result<()> {
    let mut file = File::create(path)?;
    file.write_all(bytes)?;
    file.sync_all()?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn normal_world_pins_seed_type_and_guard_across_reopen() {
        let root = tempfile::tempdir().unwrap();
        let path = root.path().join("world");
        let pinned = PreparedWorld {
            seed: 73,
            normal_version: Some(NormalVersion::V3),
        };
        assert_eq!(prepare(&path, true, Some(73)).unwrap(), pinned);
        let store = WorldStore::open(&path).unwrap();
        let id = store.uuid().unwrap();
        drop(store);
        assert_eq!(prepare(&path, true, Some(73)).unwrap(), pinned);
        assert_eq!(WorldStore::open(&path).unwrap().uuid().unwrap(), id);
        assert_eq!(prepare(&path, true, Some(74)).unwrap(), pinned);
        assert_eq!(prepare(&path, true, None).unwrap(), pinned);
        assert!(prepare(&path, false, Some(73)).is_err());
        assert_eq!(
            fs::read(path.join(GUARD)).unwrap(),
            NORMAL_GENERATION_GUARD_V3
        );
        fs::remove_file(path.join("chunks.redb")).unwrap();
        assert!(WorldStore::open(&path).is_err());
    }

    #[test]
    fn normal_guard_must_match_generator_and_does_not_authorize_another_version() {
        let root = tempfile::tempdir().unwrap();
        let path = root.path().join("world");
        prepare(&path, true, Some(12)).unwrap();
        let binding = fs::read(path.join(BINDING)).unwrap();
        fs::write(path.join(GUARD), NORMAL_GENERATION_GUARD).unwrap();
        assert!(prepare(&path, true, None).is_err());
        assert_eq!(fs::read(path.join(BINDING)).unwrap(), binding);
        for version in [1, 2, 4] {
            let invalid = Binding {
                version,
                minecraft: "26.3".into(),
                protocol: 777,
                seed: 12,
            };
            fs::write(path.join(BINDING), serde_json::to_vec(&invalid).unwrap()).unwrap();
            fs::write(path.join(GUARD), NORMAL_GENERATION_GUARD_V3).unwrap();
            assert!(prepare(&path, true, None).is_err());
        }
        fs::remove_file(path.join(BINDING)).unwrap();
        assert!(prepare(&path, false, None).is_err());
        assert!(prepare(&path, true, None).is_err());
    }

    #[test]
    fn older_worlds_keep_their_generator() {
        let root = tempfile::tempdir().unwrap();
        for (number, guard, version) in [
            (1, NORMAL_GENERATION_GUARD, NormalVersion::V1),
            (2, NORMAL_GENERATION_GUARD_V2, NormalVersion::V2),
        ] {
            let path = root.path().join(number.to_string());
            prepare(&path, true, Some(5)).unwrap();
            let binding = Binding {
                version: number,
                minecraft: "26.3".into(),
                protocol: 777,
                seed: 5,
            };
            fs::write(path.join(BINDING), serde_json::to_vec(&binding).unwrap()).unwrap();
            fs::write(path.join(GUARD), guard).unwrap();
            let prepared = prepare(&path, true, None).unwrap();
            assert_eq!(prepared.normal_version, Some(version));
            WorldStore::open(&path).unwrap();
        }
    }

    #[test]
    fn normal_initialization_preserves_existing_world_and_rejects_missing_guard() {
        let root = tempfile::tempdir().unwrap();
        let existing = root.path().join("existing");
        fs::create_dir(&existing).unwrap();
        let stage = tempfile::tempdir_in(root.path()).unwrap();
        fs::write(stage.path().join("sentinel"), b"preserved").unwrap();
        assert!(publish(stage.path(), &existing).is_err());
        assert_eq!(fs::read_dir(&existing).unwrap().count(), 0);
        assert_eq!(
            fs::read(stage.path().join("sentinel")).unwrap(),
            b"preserved"
        );
        let flat = root.path().join("flat");
        let store = WorldStore::open(&flat).unwrap();
        let id = store.uuid().unwrap();
        drop(store);
        assert!(prepare(&flat, true, Some(73)).is_err());
        prepare(&flat, false, Some(0)).unwrap();
        assert_eq!(WorldStore::open(&flat).unwrap().uuid().unwrap(), id);
        let normal = root.path().join("normal");
        prepare(&normal, true, Some(73)).unwrap();
        fs::remove_file(normal.join(GUARD)).unwrap();
        assert!(prepare(&normal, true, Some(73)).is_err());
    }
}
