use crate::{
    Chunk, ExclusiveFileLock, GenerationPolicy, SECTION_COUNT, SECTION_VOLUME, Section, WorldError,
    WorldMetadata,
};
use std::fs::{File, OpenOptions, TryLockError};
use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::sync::RwLock;

const MAGIC: &[u8; 8] = b"ZERQON\0\x01";
const FORMAT_VERSION: u16 = 1;
const HEADER_LENGTH: usize = 26;
const MAX_FILE_BYTES: usize = 1024 * 1024;

pub struct WorldStore {
    root: PathBuf,
    stripes: [RwLock<()>; 64],
    metadata: Option<WorldMetadata>,
    transactions: Option<crate::transaction::Transactions>,
    _lock: ExclusiveFileLock,
}

impl WorldStore {
    pub fn uuid(&self) -> Result<uuid::Uuid, WorldError> {
        self.transactions
            .as_ref()
            .map(crate::transaction::Transactions::uuid)
            .ok_or(WorldError::Corrupt(
                "world identity is unavailable during import",
            ))
    }

    /// Commits stop waiting for the disk; `sync` makes all of them durable at once.
    pub fn set_deferred_sync(&self, deferred: bool) {
        if let Some(transactions) = &self.transactions {
            transactions.set_deferred(deferred);
        }
    }

    /// Whether commits reach the disk without a call of `sync`.
    pub fn autosave(&self) -> bool {
        self.transactions
            .as_ref()
            .is_none_or(crate::transaction::Transactions::autosave)
    }

    /// While this is off, only `sync` changes the database on the disk, in every
    /// dimension, so its file can be copied. Returns the previous value.
    pub fn set_autosave(&self, on: bool) -> bool {
        self.transactions
            .as_ref()
            .is_none_or(|transactions| transactions.set_autosave(on))
    }

    /// Returns whether there were unsynced commits.
    pub fn sync(&self) -> Result<bool, WorldError> {
        self.transactions
            .as_ref()
            .map_or(Ok(false), crate::transaction::Transactions::sync)
    }

    pub fn open(root: impl AsRef<Path>) -> Result<Self, WorldError> {
        Self::open_inner(root.as_ref(), false)
    }

    /// Opens another dimension inside this store's database. Chunks and item entities
    /// get their own tables; player records stay shared so edits commit atomically.
    /// `root` only holds the dimension's lock and auxiliary files.
    pub fn open_dimension(
        &self,
        dimension: crate::Dimension,
        root: impl AsRef<Path>,
    ) -> Result<Self, WorldError> {
        let root = root.as_ref();
        crate::metadata::reject_links(root)?;
        let transactions = self
            .transactions
            .as_ref()
            .ok_or_else(|| WorldError::Storage("transactions unavailable during import".into()))?
            .view(dimension)?;
        std::fs::create_dir_all(root)?;
        crate::metadata::reject_links(&root.join("world.lock"))?;
        let lock = OpenOptions::new()
            .read(true)
            .write(true)
            .create(true)
            .truncate(false)
            .open(root.join("world.lock"))?;
        let mut lock = ExclusiveFileLock::new(lock);
        lock.try_lock().map_err(|error| match error {
            TryLockError::WouldBlock => WorldError::Locked,
            TryLockError::Error(error) => WorldError::Io(error),
        })?;
        Ok(Self {
            root: root.to_owned(),
            _lock: lock,
            stripes: std::array::from_fn(|_| RwLock::new(())),
            metadata: None,
            transactions: Some(transactions),
        })
    }

    /// Whether both handles commit into the same database.
    pub fn same_database(&self, other: &Self) -> bool {
        match (&self.transactions, &other.transactions) {
            (Some(left), Some(right)) => left.same_database(right),
            _ => std::ptr::eq(self, other),
        }
    }
    pub(crate) fn open_import(root: &Path) -> Result<Self, WorldError> {
        Self::open_inner(root, true)
    }
    fn open_inner(root: &Path, importing: bool) -> Result<Self, WorldError> {
        crate::metadata::reject_links(root)?;
        for marker in [
            "level.dat",
            "level.dat_old",
            "region",
            "dimensions/minecraft/overworld/region",
        ] {
            match std::fs::symlink_metadata(root.join(marker)) {
                Ok(_) => return Err(WorldError::ForeignWorld),
                Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
                Err(error) => return Err(error.into()),
            }
        }
        let incomplete = root.join("IMPORT_INCOMPLETE").try_exists()?;
        let storage_guard = incomplete
            && crate::transaction::is_storage_guard(&crate::metadata::read_regular(
                &root.join("IMPORT_INCOMPLETE"),
                4096,
            )?);
        if incomplete && !importing && !storage_guard {
            return Err(WorldError::Corrupt(
                "world import is incomplete; import again into a new destination",
            ));
        }
        if importing && (!incomplete || storage_guard) {
            return Err(WorldError::Corrupt(
                "import store requires an incomplete marker",
            ));
        }
        std::fs::create_dir_all(root)?;
        crate::metadata::reject_links(&root.join("world.lock"))?;
        let lock = OpenOptions::new()
            .read(true)
            .write(true)
            .create(true)
            .truncate(false)
            .open(root.join("world.lock"))?;
        let mut lock = ExclusiveFileLock::new(lock);
        lock.try_lock().map_err(|error| match error {
            TryLockError::WouldBlock => WorldError::Locked,
            TryLockError::Error(error) => WorldError::Io(error),
        })?;
        let metadata = if importing {
            None
        } else {
            WorldMetadata::load(root)?
        };
        if !importing
            && metadata.is_none()
            && (root.join("import-report.json").try_exists()?
                || root.join("source-data").try_exists()?)
        {
            return Err(WorldError::Metadata(
                "imported world metadata is missing; reimport the source into a new directory"
                    .into(),
            ));
        }
        if metadata
            .as_ref()
            .is_some_and(|metadata| metadata.retained_source.is_none())
        {
            return Err(WorldError::Metadata(
                "imported world has no retained source snapshot".into(),
            ));
        }
        let transactions = if importing {
            None
        } else {
            Some(crate::transaction::Transactions::open(
                root,
                metadata.as_ref(),
            )?)
        };
        Ok(Self {
            root: root.to_owned(),
            _lock: lock,
            stripes: std::array::from_fn(|_| RwLock::new(())),
            metadata,
            transactions,
        })
    }

    /// Whether anything of this dimension was ever stored.
    pub fn has_chunks(&self) -> Result<bool, WorldError> {
        self.transactions
            .as_ref()
            .map_or(Ok(true), |transactions| transactions.has_chunks())
    }

    pub fn load(&self, x: i32, z: i32) -> Result<Option<Chunk>, WorldError> {
        if let Some(transactions) = &self.transactions {
            let chunk = transactions
                .snapshot(&[crate::ChunkKey::new(x, z)])?
                .into_iter()
                .next()
                .and_then(crate::ChunkSnapshot::into_chunk);
            if chunk.is_none() && self.generation_policy() == GenerationPolicy::ExistingOnly {
                return Err(WorldError::MissingImportedChunk { x, z });
            }
            return Ok(chunk);
        }
        let _guard = self.stripes[stripe(x, z)]
            .read()
            .map_err(|_| std::io::Error::other("world storage lock poisoned"))?;
        self.load_unlocked(x, z)
    }

    fn load_unlocked(&self, x: i32, z: i32) -> Result<Option<Chunk>, WorldError> {
        crate::metadata::reject_links(&self.chunk_path(x, z))?;
        match std::fs::symlink_metadata(self.chunk_path(x, z)) {
            Ok(metadata) if !metadata.is_file() => {
                return Err(WorldError::Corrupt("chunk path must be a regular file"));
            }
            Ok(_) => {}
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
            Err(error) => return Err(error.into()),
        }
        let file = match File::open(self.chunk_path(x, z)) {
            Ok(file) => file,
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
                return if self.generation_policy() == GenerationPolicy::ExistingOnly {
                    Err(WorldError::MissingImportedChunk { x, z })
                } else {
                    Ok(None)
                };
            }
            Err(error) => return Err(error.into()),
        };
        if file.metadata()?.len() > MAX_FILE_BYTES as u64 {
            return Err(WorldError::Corrupt("chunk exceeds the size limit"));
        }
        let mut data = Vec::new();
        file.take(MAX_FILE_BYTES as u64 + 1)
            .read_to_end(&mut data)?;
        let chunk = Chunk::from_bytes(&data)?;
        if chunk.x != x || chunk.z != z {
            return Err(WorldError::Corrupt(
                "chunk coordinates differ from filename",
            ));
        }
        Ok(Some(chunk))
    }

    pub fn save(&self, chunk: &Chunk) -> Result<(), WorldError> {
        if let Some(transactions) = &self.transactions {
            let key = crate::ChunkKey::new(chunk.x, chunk.z);
            let snapshot = transactions.snapshot(&[key])?;
            return transactions
                .commit(
                    uuid::Uuid::new_v4(),
                    &snapshot,
                    &[crate::ChunkWrite {
                        key,
                        replacement: std::sync::Arc::new(chunk.clone()),
                    }],
                )
                .map(|_| ())
                .map_err(|error| match error {
                    crate::CommitError::Rejected(error) => error,
                    crate::CommitError::Conflict => {
                        WorldError::Storage("save conflicted with another writer".into())
                    }
                    crate::CommitError::Indeterminate { operation, cause } => {
                        WorldError::CommitIndeterminate { operation, cause }
                    }
                });
        }
        let _guard = self.stripes[stripe(chunk.x, chunk.z)]
            .write()
            .map_err(|_| std::io::Error::other("world storage lock poisoned"))?;
        self.load_unlocked(chunk.x, chunk.z)?;
        let mut temporary = tempfile::NamedTempFile::new_in(&self.root)?;
        temporary.write_all(&chunk.to_bytes())?;
        temporary.as_file().sync_all()?;
        temporary
            .persist(self.chunk_path(chunk.x, chunk.z))
            .map_err(|error| WorldError::Io(error.error))?;
        #[cfg(unix)]
        File::open(&self.root)?.sync_all()?;
        Ok(())
    }

    pub fn root(&self) -> &Path {
        &self.root
    }
    pub fn check_available(&self) -> Result<(), WorldError> {
        self.transactions
            .as_ref()
            .map_or(Ok(()), |transactions| transactions.healthy())
    }
    pub fn snapshot(
        &self,
        keys: &[crate::ChunkKey],
    ) -> Result<Vec<crate::ChunkSnapshot>, WorldError> {
        self.transactions
            .as_ref()
            .ok_or_else(|| WorldError::Storage("transactions unavailable during import".into()))?
            .snapshot(keys)
    }
    pub fn commit(
        &self,
        operation: uuid::Uuid,
        reads: &[crate::ChunkSnapshot],
        writes: &[crate::ChunkWrite],
    ) -> Result<crate::CommitReceipt, crate::CommitError> {
        self.transactions
            .as_ref()
            .ok_or_else(|| WorldError::Storage("transactions unavailable during import".into()))?
            .commit(operation, reads, writes)
    }
    pub fn receipt(
        &self,
        operation: uuid::Uuid,
    ) -> Result<Option<crate::CommitReceipt>, WorldError> {
        self.transactions
            .as_ref()
            .ok_or_else(|| WorldError::Storage("transactions unavailable during import".into()))?
            .receipt(operation)
    }
    pub fn metadata(&self) -> Option<&WorldMetadata> {
        self.metadata.as_ref()
    }

    /// Read up to 512 keys and 64 MiB of payload from one transaction.
    /// At most 64 keys may be chunks; drop pages retain their separate 64-row limit.
    /// Input limits do not make the store unavailable; stored corruption does.
    pub fn snapshot_domain(
        &self,
        chunks: &[crate::ChunkKey],
        players: &[crate::PlayerKey],
        drops: &[crate::DropKey],
    ) -> Result<crate::DomainSnapshot, WorldError> {
        self.transactions
            .as_ref()
            .ok_or_else(|| WorldError::Storage("transactions unavailable during import".into()))?
            .snapshot_domain(chunks, players, drops)
    }
    /// Atomically CAS up to 512 read revisions and publish up to 512 writes / 16 MiB.
    /// Chunk access remains bounded to 64 reads and 16 writes per operation.
    /// A queued writer rechecks availability after acquiring redb's writer;
    /// already admitted work may finish if a separate reader fails later.
    pub fn commit_domain(
        &self,
        operation: uuid::Uuid,
        reads: &crate::DomainSnapshot,
        chunks: &[crate::ChunkWrite],
        players: &[crate::PlayerWrite],
        drops: &[crate::DropWrite],
    ) -> Result<crate::DomainReceipt, crate::CommitError> {
        self.transactions
            .as_ref()
            .ok_or_else(|| WorldError::Storage("transactions unavailable during import".into()))?
            .commit_domain(operation, reads, chunks, players, drops)
    }
    /// Resolve a recent operation after reopening an unavailable store.
    /// Receipts are bounded: absence after eviction is not proof of rollback.
    pub fn domain_receipt(
        &self,
        operation: uuid::Uuid,
    ) -> Result<Option<crate::DomainReceipt>, WorldError> {
        self.transactions
            .as_ref()
            .ok_or_else(|| WorldError::Storage("transactions unavailable during import".into()))?
            .domain_receipt(operation)
    }
    /// Page 1..64 drop rows in UUID order, including tombstones, after an exclusive cursor.
    /// Pages also obey the 64 MiB read budget; retry a smaller page on TransactionLimit.
    pub fn scan_drops(
        &self,
        after: Option<crate::DropKey>,
        limit: usize,
    ) -> Result<Vec<crate::DropSnapshot>, WorldError> {
        self.transactions
            .as_ref()
            .ok_or_else(|| WorldError::Storage("transactions unavailable during import".into()))?
            .scan_drops(None, after, limit)
    }
    /// Read one bounded live-drop page through the chunk index and a single read transaction.
    pub fn drops_in_chunk(
        &self,
        chunk: crate::ChunkKey,
        after: Option<crate::DropKey>,
        limit: usize,
    ) -> Result<Vec<crate::DropSnapshot>, WorldError> {
        self.transactions
            .as_ref()
            .ok_or_else(|| WorldError::Storage("transactions unavailable during import".into()))?
            .scan_drops(Some(chunk), after, limit)
    }
    pub fn generation_policy(&self) -> GenerationPolicy {
        self.metadata
            .as_ref()
            .map_or(GenerationPolicy::NativeFlat, |metadata| {
                metadata.generation_policy
            })
    }
    fn chunk_path(&self, x: i32, z: i32) -> PathBuf {
        self.root.join(format!("c.{x}.{z}.zqc"))
    }
}

fn stripe(x: i32, z: i32) -> usize {
    ((x as u32).wrapping_mul(31) ^ z as u32) as usize % 64
}

impl Chunk {
    pub fn to_bytes(&self) -> Vec<u8> {
        let mut payload = Vec::new();
        for section in &self.sections {
            let (palette, bits, words) = section.palette_data();
            payload.extend_from_slice(&(palette.len() as u16).to_le_bytes());
            for state in palette {
                payload.extend_from_slice(&state.to_le_bytes());
            }
            payload.push(bits);
            payload.extend_from_slice(&(words.len() as u16).to_le_bytes());
            for word in words {
                payload.extend_from_slice(&word.to_le_bytes());
            }
        }
        let version = match (&self.painted, self.block_entities.is_empty()) {
            (Some(_), _) => 3,
            (None, false) => 2,
            (None, true) => FORMAT_VERSION,
        };
        if version >= 2 {
            payload.extend_from_slice(&(self.block_entities.len() as u16).to_le_bytes());
            for (&key, data) in &self.block_entities {
                payload.extend_from_slice(&key.to_le_bytes());
                payload.extend_from_slice(&(data.len() as u32).to_le_bytes());
                payload.extend_from_slice(data);
            }
        }
        if let Some(painted) = &self.painted {
            painted.write(&mut payload);
        }
        let mut encoded = Vec::with_capacity(HEADER_LENGTH + payload.len());
        encoded.extend_from_slice(MAGIC);
        encoded.extend_from_slice(&version.to_le_bytes());
        encoded.extend_from_slice(&self.x.to_le_bytes());
        encoded.extend_from_slice(&self.z.to_le_bytes());
        encoded.extend_from_slice(&(payload.len() as u32).to_le_bytes());
        let mut checksum = crc32fast::Hasher::new();
        checksum.update(&encoded);
        checksum.update(&payload);
        encoded.extend_from_slice(&checksum.finalize().to_le_bytes());
        encoded.extend_from_slice(&payload);
        encoded
    }

    pub fn from_bytes(data: &[u8]) -> Result<Self, WorldError> {
        if !(HEADER_LENGTH..=MAX_FILE_BYTES).contains(&data.len()) {
            return Err(WorldError::Corrupt("invalid chunk length"));
        }
        let mut header = Reader { data, position: 0 };
        if &header.array::<8>()? != MAGIC {
            return Err(WorldError::Corrupt("invalid chunk signature"));
        }
        let version = u16::from_le_bytes(header.array()?);
        if !matches!(version, 1..=3) {
            return Err(WorldError::Corrupt("unsupported chunk version"));
        }
        let x = i32::from_le_bytes(header.array()?);
        let z = i32::from_le_bytes(header.array()?);
        let payload_len = u32::from_le_bytes(header.array()?) as usize;
        let stored_crc = u32::from_le_bytes(header.array()?);
        if payload_len != data.len() - HEADER_LENGTH {
            return Err(WorldError::Corrupt("payload length mismatch"));
        }
        let mut checksum = crc32fast::Hasher::new();
        checksum.update(&data[..HEADER_LENGTH - 4]);
        checksum.update(&data[HEADER_LENGTH..]);
        if stored_crc != checksum.finalize() {
            return Err(WorldError::Corrupt("checksum mismatch"));
        }
        let mut sections = std::array::from_fn(|_| Section::uniform(0));
        for section in &mut sections {
            let count = u16::from_le_bytes(header.array()?) as usize;
            if !(1..=SECTION_VOLUME).contains(&count) {
                return Err(WorldError::Corrupt("invalid palette length"));
            }
            let mut palette = Vec::with_capacity(count);
            for _ in 0..count {
                palette.push(u32::from_le_bytes(header.array()?));
            }
            let bits = header.array::<1>()?[0];
            let count = u16::from_le_bytes(header.array()?) as usize;
            if count > 820 {
                return Err(WorldError::Corrupt("too many palette words"));
            }
            let mut words = Vec::with_capacity(count);
            for _ in 0..count {
                words.push(u64::from_le_bytes(header.array()?));
            }
            *section = Section::from_palette(palette, bits, words)?;
        }
        let mut block_entities = std::collections::BTreeMap::new();
        if version >= 2 {
            let count = u16::from_le_bytes(header.array()?) as usize;
            if count > 1024 {
                return Err(WorldError::Corrupt("too many block entities"));
            }
            let mut total = 0usize;
            for _ in 0..count {
                let key = u32::from_le_bytes(header.array()?);
                let length = u32::from_le_bytes(header.array()?) as usize;
                total = total
                    .checked_add(length)
                    .ok_or(WorldError::Corrupt("block entity length overflow"))?;
                if key >> 8 >= crate::WORLD_HEIGHT as u32
                    || length == 0
                    || length > 65536
                    || total > 384 * 1024
                {
                    return Err(WorldError::Corrupt("invalid block entity bounds"));
                }
                let end = header
                    .position
                    .checked_add(length)
                    .ok_or(WorldError::Corrupt("block entity length overflow"))?;
                let bytes = data
                    .get(header.position..end)
                    .ok_or(WorldError::Corrupt("truncated block entity"))?;
                header.position = end;
                if block_entities
                    .insert(key, std::sync::Arc::<[u8]>::from(bytes))
                    .is_some()
                {
                    return Err(WorldError::Corrupt("duplicate block entity position"));
                }
            }
        }
        let painted = if version == 3 {
            let read = |long: usize| {
                let from = header.position;
                let bytes = data.get(from..from + long);
                header.position += long;
                bytes
                    .map(<[u8]>::to_vec)
                    .ok_or(WorldError::Corrupt("truncated biomes"))
            };
            Some(std::sync::Arc::new(crate::PaintedBiomes::read(read)?))
        } else {
            None
        };
        if header.position != data.len() {
            return Err(WorldError::Corrupt("trailing chunk data"));
        }
        let sections: [Section; SECTION_COUNT] = sections;
        Ok(Self {
            x,
            z,
            sections,
            block_entities,
            painted,
        })
    }
}

struct Reader<'a> {
    data: &'a [u8],
    position: usize,
}

impl Reader<'_> {
    fn array<const N: usize>(&mut self) -> Result<[u8; N], WorldError> {
        let end = self
            .position
            .checked_add(N)
            .ok_or(WorldError::Corrupt("length overflow"))?;
        let source = self
            .data
            .get(self.position..end)
            .ok_or(WorldError::Corrupt("truncated chunk"))?;
        let mut result = [0; N];
        result.copy_from_slice(source);
        self.position = end;
        Ok(result)
    }
}

#[cfg(all(test, unix))]
mod tests {
    use super::*;
    use std::os::fd::AsFd;

    #[test]
    fn closing_world_releases_its_lock_while_an_inherited_descriptor_remains_open() {
        let directory = tempfile::tempdir().unwrap();
        let store = WorldStore::open(directory.path()).unwrap();
        let uuid = store.uuid().unwrap();
        let inherited = store._lock.as_fd().try_clone_to_owned().unwrap();
        assert!(matches!(
            WorldStore::open(directory.path()),
            Err(WorldError::Locked)
        ));
        drop(store);
        let reopened = WorldStore::open(directory.path())
            .expect("a closed world must release its lock before inherited descriptors close");
        assert_eq!(reopened.uuid().unwrap(), uuid);
        drop(reopened);
        drop(inherited);
    }
}
