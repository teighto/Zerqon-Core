use super::*;
use redb::StorageBackend;
use std::{
    io,
    sync::{Mutex, atomic::AtomicUsize, mpsc},
    time::Duration,
};

#[test]
fn receipt_decoder_accepts_512_drops_at_maximum_revision_and_rejects_larger_limits() {
    let mut receipt = DomainReceipt {
        operation: Uuid::from_u128(u128::MAX),
        revision: u64::MAX,
        chunks: Vec::new(),
        players: Vec::new(),
        drops: (1..=512)
            .map(|id| CommittedDrop {
                key: DropKey::new(Uuid::from_u128(id)),
                revision: u64::MAX,
                deleted: false,
            })
            .collect(),
    };
    let encode = |receipt: &DomainReceipt| {
        serde_json::to_vec(&SavedReceipt {
            digest: [255; 32],
            receipt: receipt.clone(),
        })
        .unwrap()
    };
    let bytes = encode(&receipt);
    assert!(bytes.len() > 8192 && bytes.len() <= 64 * 1024);
    assert_eq!(decode_receipt(&bytes).unwrap().receipt, receipt);
    let mut padded = bytes.clone();
    padded.resize(64 * 1024, b' ');
    assert_eq!(decode_receipt(&padded).unwrap().receipt, receipt);
    padded.push(b' ');
    assert!(decode_receipt(&padded).is_err());
    receipt.drops.push(CommittedDrop {
        key: DropKey::new(Uuid::from_u128(513)),
        revision: u64::MAX,
        deleted: true,
    });
    assert!(decode_receipt(&encode(&receipt)).is_err());
    receipt.drops.clear();
    receipt.chunks = (0..17)
        .map(|x| CommittedChunk {
            key: ChunkKey::new(x, 0),
            revision: u64::MAX,
        })
        .collect();
    assert!(decode_receipt(&encode(&receipt)).is_err());
}

thread_local! {
    static BEFORE_DOMAIN_WRITER: std::cell::RefCell<Option<Box<dyn FnOnce()>>> = std::cell::RefCell::new(None);
}

pub(super) fn before_domain_writer() {
    let hook = BEFORE_DOMAIN_WRITER.with(|hook| hook.borrow_mut().take());
    if let Some(hook) = hook {
        hook();
    }
}

#[derive(Debug, Default)]
struct Disk {
    live: Mutex<Vec<u8>>,
    durable: Mutex<Vec<u8>>,
    events: Mutex<Vec<&'static str>>,
    count: AtomicUsize,
    fail: AtomicUsize,
    fail_after_sync: AtomicUsize,
    syncs: AtomicUsize,
    pause_next_sync: Mutex<Option<(mpsc::Sender<()>, mpsc::Receiver<()>)>>,
}

#[derive(Debug, Clone)]
struct Backend(Arc<Disk>);

impl Backend {
    fn event(&self, event: &'static str) -> io::Result<()> {
        self.0.events.lock().unwrap().push(event);
        let count = self.0.count.fetch_add(1, Ordering::SeqCst) + 1;
        if count == self.0.fail.load(Ordering::SeqCst) {
            Err(io::Error::other("injected storage failure"))
        } else {
            Ok(())
        }
    }
}

impl StorageBackend for Backend {
    fn len(&self) -> io::Result<u64> {
        Ok(self.0.live.lock().unwrap().len() as u64)
    }
    fn read(&self, offset: u64, out: &mut [u8]) -> io::Result<()> {
        let offset = usize::try_from(offset).map_err(io::Error::other)?;
        let data = self.0.live.lock().unwrap();
        let end = offset
            .checked_add(out.len())
            .ok_or_else(|| io::Error::other("overflow"))?;
        out.copy_from_slice(
            data.get(offset..end)
                .ok_or_else(|| io::Error::new(io::ErrorKind::UnexpectedEof, "read"))?,
        );
        Ok(())
    }
    fn set_len(&self, len: u64) -> io::Result<()> {
        self.event("set_len")?;
        if len > 64 * 1024 * 1024 {
            return Err(io::Error::other("test disk capacity"));
        }
        self.0.live.lock().unwrap().resize(len as usize, 0);
        Ok(())
    }
    fn sync_data(&self) -> io::Result<()> {
        self.event("sync")?;
        if let Some((entered, resume)) = self.0.pause_next_sync.lock().unwrap().take() {
            entered.send(()).map_err(io::Error::other)?;
            resume
                .recv_timeout(Duration::from_secs(5))
                .map_err(io::Error::other)?;
        }
        *self.0.durable.lock().unwrap() = self.0.live.lock().unwrap().clone();
        let sync = self.0.syncs.fetch_add(1, Ordering::SeqCst) + 1;
        if sync == self.0.fail_after_sync.load(Ordering::SeqCst) {
            Err(io::Error::other(
                "sync persisted data then reported failure",
            ))
        } else {
            Ok(())
        }
    }
    fn write(&self, offset: u64, bytes: &[u8]) -> io::Result<()> {
        self.event("write")?;
        let offset = usize::try_from(offset).map_err(io::Error::other)?;
        let end = offset
            .checked_add(bytes.len())
            .ok_or_else(|| io::Error::other("overflow"))?;
        let mut data = self.0.live.lock().unwrap();
        data.get_mut(offset..end)
            .ok_or_else(|| io::Error::new(io::ErrorKind::UnexpectedEof, "write"))?
            .copy_from_slice(bytes);
        Ok(())
    }
}

fn database(disk: Arc<Disk>) -> Database {
    Database::builder()
        .set_cache_size(1024 * 1024)
        .create_with_backend(Backend(disk))
        .unwrap()
}
fn reset(disk: &Disk) {
    disk.count.store(0, Ordering::SeqCst);
    disk.syncs.store(0, Ordering::SeqCst);
    disk.events.lock().unwrap().clear();
}
fn store(db: Database) -> Transactions {
    Transactions {
        db: Arc::new(db),
        world_uuid: Uuid::new_v4(),
        token_owner: Uuid::new_v4(),
        policy: GenerationPolicy::NativeFlat,
        failed: Arc::new(AtomicBool::new(false)),
        deferred: Arc::new(AtomicBool::new(false)),
        autosave: Arc::new(AtomicBool::new(true)),
        dirty: Arc::new(AtomicBool::new(false)),
        sync_lock: Arc::new(Mutex::new(())),
        tables: Tables::of(crate::Dimension::Overworld),
    }
}
fn chunk(x: i32, value: u32) -> Chunk {
    let mut chunk = Chunk::flat(
        x,
        0,
        crate::FlatPalette {
            air: 0,
            bedrock: 1,
            stone: 2,
            dirt: 3,
            grass: 4,
        },
    );
    chunk.set_block(0, 64, 0, value).unwrap();
    chunk
}
fn baseline() -> Vec<u8> {
    let disk = Arc::new(Disk::default());
    let db = database(Arc::clone(&disk));
    let mut transaction = db.begin_write().unwrap();
    transaction.set_two_phase_commit(true);
    {
        let mut meta = transaction.open_table(META).unwrap();
        meta.insert("revision", 1u64.to_le_bytes().as_slice())
            .unwrap();
        transaction.open_table(RECEIPTS).unwrap();
        transaction.open_table(RECEIPT_ORDER).unwrap();
        transaction.open_table(CHUNKS).unwrap();
        create_domain_tables(&transaction).unwrap();
    }
    transaction.commit().unwrap();
    migration_batch(
        &db,
        &[
            (ChunkKey::new(0, 0), chunk(0, 0).to_bytes()),
            (ChunkKey::new(1, 0), chunk(1, 0).to_bytes()),
        ],
    )
    .unwrap();
    drop(db);
    disk.durable.lock().unwrap().clone()
}
fn restore(bytes: &[u8]) -> Arc<Disk> {
    Arc::new(Disk {
        live: Mutex::new(bytes.to_vec()),
        durable: Mutex::new(bytes.to_vec()),
        ..Disk::default()
    })
}
fn update(store: &Transactions, op: Uuid) -> Result<CommitReceipt, CommitError> {
    let keys = [ChunkKey::new(0, 0), ChunkKey::new(1, 0)];
    let reads = store.snapshot(&keys).unwrap();
    store.commit(
        op,
        &reads,
        &[
            ChunkWrite {
                key: keys[0],
                replacement: Arc::new(chunk(0, 99)),
            },
            ChunkWrite {
                key: keys[1],
                replacement: Arc::new(chunk(1, 99)),
            },
        ],
    )
}
fn values(store: &Transactions) -> (u32, u32) {
    let chunks = store
        .snapshot(&[ChunkKey::new(0, 0), ChunkKey::new(1, 0)])
        .unwrap();
    (
        chunks[0].chunk().unwrap().get_block(0, 64, 0).unwrap(),
        chunks[1].chunk().unwrap().get_block(0, 64, 0).unwrap(),
    )
}

#[test]
fn into_chunk_preserves_section_allocations_for_unique_snapshot() {
    let chunk = Arc::new(chunk(0, 23));
    let expected_bytes = chunk.to_bytes();
    let before_buffers: Vec<_> = chunk
        .sections()
        .iter()
        .filter_map(|section| {
            let (palette, _, words) = section.palette_data();
            (!words.is_empty()).then_some((palette.as_ptr(), words.as_ptr()))
        })
        .collect();
    assert!(!before_buffers.is_empty());
    let snapshot = ChunkSnapshot {
        key: ChunkKey::new(0, 0),
        chunk: Some(chunk),
        revision: 1,
        world: Uuid::new_v4(),
    };
    assert_eq!(Arc::strong_count(snapshot.chunk().unwrap()), 1);

    let extracted = snapshot.into_chunk().unwrap();

    let after_buffers: Vec<_> = extracted
        .sections()
        .iter()
        .filter_map(|section| {
            let (palette, _, words) = section.palette_data();
            (!words.is_empty()).then_some((palette.as_ptr(), words.as_ptr()))
        })
        .collect();
    assert_eq!(extracted.to_bytes(), expected_bytes);
    assert_eq!(before_buffers, after_buffers);
}

#[test]
fn into_chunk_keeps_shared_snapshot_isolated() {
    let snapshot = ChunkSnapshot {
        key: ChunkKey::new(0, 0),
        chunk: Some(Arc::new(chunk(0, 23))),
        revision: 1,
        world: Uuid::new_v4(),
    };
    let shared = snapshot.clone();
    let expected_bytes = shared.chunk().unwrap().to_bytes();
    assert_eq!(Arc::strong_count(shared.chunk().unwrap()), 2);

    let mut extracted = snapshot.into_chunk().unwrap();
    assert_eq!(extracted.to_bytes(), expected_bytes);
    extracted.set_block(0, 64, 0, 99).unwrap();

    assert_eq!(extracted.get_block(0, 64, 0), Some(99));
    assert_eq!(shared.chunk().unwrap().get_block(0, 64, 0), Some(23));
    assert_eq!(shared.chunk().unwrap().to_bytes(), expected_bytes);
    assert_eq!(Arc::strong_count(shared.chunk().unwrap()), 1);
}

#[test]
fn into_chunk_preserves_missing_chunk() {
    let snapshot = ChunkSnapshot {
        key: ChunkKey::new(-1, 1),
        chunk: None,
        revision: 0,
        world: Uuid::new_v4(),
    };

    assert!(snapshot.into_chunk().is_none());
}

#[test]
fn every_write_and_sync_failure_recovers_one_complete_transaction() {
    let original = baseline();
    let disk = restore(&original);
    let successful = store(database(Arc::clone(&disk)));
    reset(&disk);
    update(&successful, Uuid::new_v4()).unwrap();
    let boundaries = disk.events.lock().unwrap().len();
    assert!(boundaries >= 4);
    drop(successful);
    for boundary in 1..=boundaries {
        let disk = restore(&original);
        let current = store(database(Arc::clone(&disk)));
        reset(&disk);
        disk.fail.store(boundary, Ordering::SeqCst);
        let operation = Uuid::new_v4();
        let result = update(&current, operation);
        assert!(
            result.is_err(),
            "injected boundary{boundary} did not fail the operation"
        );
        let persisted = disk.durable.lock().unwrap().clone();
        if result.is_err() {
            assert!(
                matches!(
                    current.snapshot(&[ChunkKey::new(0, 0)]),
                    Err(WorldError::StorageUnavailable)
                ),
                "boundary{boundary}"
            );
        }
        drop(current);
        let recovered_disk = restore(&persisted);
        let recovered = store(database(Arc::clone(&recovered_disk)));
        let pair = values(&recovered);
        assert!(
            pair == (0, 0) || pair == (99, 99),
            "boundary{boundary}:{pair:?}"
        );
        if result.is_ok() {
            assert_eq!(pair, (99, 99));
        }
        if matches!(result, Err(CommitError::Rejected(_))) {
            assert_eq!(
                pair,
                (0, 0),
                "rejected boundary{boundary} persisted a commit"
            );
        }
        assert_eq!(
            recovered.receipt(operation).unwrap().is_some(),
            pair == (99, 99)
        );
        drop(recovered);
        let twice = store(database(recovered_disk));
        assert_eq!(values(&twice), pair);
    }
}

#[test]
fn sync_failure_after_durable_commit_is_indeterminate_and_never_rollback() {
    let original = baseline();
    let disk = restore(&original);
    let current = store(database(Arc::clone(&disk)));
    reset(&disk);
    disk.fail_after_sync.store(2, Ordering::SeqCst);
    let operation = Uuid::new_v4();
    assert!(matches!(
        update(&current, operation),
        Err(CommitError::Indeterminate { .. })
    ));
    assert!(matches!(
        current.snapshot(&[ChunkKey::new(0, 0)]),
        Err(WorldError::StorageUnavailable)
    ));
    let persisted = disk.durable.lock().unwrap().clone();
    drop(current);
    let recovered = store(database(restore(&persisted)));
    assert_eq!(values(&recovered), (99, 99));
    assert!(recovered.receipt(operation).unwrap().is_some());
}

fn mixed_update(store: &Transactions, operation: Uuid) -> Result<DomainReceipt, CommitError> {
    let key = ChunkKey::new(0, 0);
    let player = PlayerKey::new(Uuid::from_u128(1));
    let drop_key = DropKey::new(Uuid::from_u128(2));
    let reads = store
        .snapshot_domain(&[key], &[player], &[drop_key])
        .unwrap();
    store.commit_domain(
        operation,
        &reads,
        &[ChunkWrite {
            key,
            replacement: Arc::new(chunk(0, 77)),
        }],
        &[PlayerWrite {
            key: player,
            replacement: Arc::from([77]),
        }],
        &[DropWrite {
            key: drop_key,
            replacement: Some(DropData {
                chunk: key,
                data: Arc::from([77]),
            }),
        }],
    )
}

fn mixed_state(store: &Transactions) -> bool {
    let key = ChunkKey::new(0, 0);
    let player = PlayerKey::new(Uuid::from_u128(1));
    let drop_key = DropKey::new(Uuid::from_u128(2));
    let state = store
        .snapshot_domain(&[key], &[player], &[drop_key])
        .unwrap();
    let value = state.chunks[0]
        .chunk()
        .unwrap()
        .get_block(0, 64, 0)
        .unwrap();
    let indexed = store.scan_drops(Some(key), None, 64).unwrap();
    match value {
        0 => {
            assert!(state.players[0].data().is_none());
            assert!(state.drops[0].data().is_none());
            assert!(indexed.is_empty());
            false
        }
        77 => {
            assert_eq!(state.players[0].data().unwrap().as_ref(), &[77]);
            assert_eq!(state.drops[0].data().unwrap().as_ref(), &[77]);
            assert_eq!(state.drops[0].chunk(), Some(key));
            assert_eq!(state.players[0].revision(), state.chunks[0].revision());
            assert_eq!(state.drops[0].revision(), state.chunks[0].revision());
            assert_eq!(indexed.len(), 1);
            assert_eq!(indexed[0].key(), drop_key);
            true
        }
        other => panic!("partial or unexpected block state {other}"),
    }
}

#[test]
fn mixed_domain_recovers_all_records_and_index_at_every_write_sync_failure() {
    let original = baseline();
    let disk = restore(&original);
    let successful = store(database(Arc::clone(&disk)));
    reset(&disk);
    mixed_update(&successful, Uuid::new_v4()).unwrap();
    let boundaries = disk.events.lock().unwrap().len();
    assert!(boundaries >= 4);
    drop(successful);
    for boundary in 1..=boundaries {
        let disk = restore(&original);
        let current = store(database(Arc::clone(&disk)));
        reset(&disk);
        disk.fail.store(boundary, Ordering::SeqCst);
        let operation = Uuid::new_v4();
        let outcome = mixed_update(&current, operation);
        assert!(
            outcome.is_err(),
            "failure boundary {boundary} was not exercised"
        );
        assert!(matches!(
            current.healthy(),
            Err(WorldError::StorageUnavailable)
        ));
        let persisted = disk.durable.lock().unwrap().clone();
        drop(current);
        let recovered = store(database(restore(&persisted)));
        let committed = mixed_state(&recovered);
        assert_eq!(
            recovered.domain_receipt(operation).unwrap().is_some(),
            committed,
            "boundary {boundary}"
        );
        if matches!(outcome, Err(CommitError::Rejected(_))) {
            assert!(
                !committed,
                "rejected boundary {boundary} persisted its domain"
            );
        }
        drop(recovered);
        let twice = store(database(restore(&persisted)));
        assert_eq!(mixed_state(&twice), committed);
    }
}

#[test]
fn mixed_domain_durable_sync_failure_recovers_receipt_without_duplicate_drop() {
    let original = baseline();
    let disk = restore(&original);
    let current = store(database(Arc::clone(&disk)));
    reset(&disk);
    disk.fail_after_sync.store(2, Ordering::SeqCst);
    let operation = Uuid::new_v4();
    assert!(matches!(
        mixed_update(&current, operation),
        Err(CommitError::Indeterminate { .. })
    ));
    assert!(matches!(
        current.domain_receipt(operation),
        Err(WorldError::StorageUnavailable)
    ));
    let persisted = disk.durable.lock().unwrap().clone();
    drop(current);
    let recovered = store(database(restore(&persisted)));
    assert!(mixed_state(&recovered));
    let receipt = recovered.domain_receipt(operation).unwrap().unwrap();
    assert_eq!(receipt.players.len(), 1);
    assert_eq!(receipt.drops.len(), 1);
    assert_eq!(recovered.scan_drops(None, None, 64).unwrap().len(), 1);
}

#[test]
fn existing_only_world_accepts_player_and_drop_records_without_creating_chunks() {
    let disk = restore(&baseline());
    let mut current = store(database(disk));
    current.policy = GenerationPolicy::ExistingOnly;
    let player = PlayerKey::new(Uuid::from_u128(1));
    let drop_key = DropKey::new(Uuid::from_u128(2));
    let reads = current
        .snapshot_domain(&[], &[player], &[drop_key])
        .unwrap();
    current
        .commit_domain(
            Uuid::new_v4(),
            &reads,
            &[],
            &[PlayerWrite {
                key: player,
                replacement: Arc::from([3]),
            }],
            &[DropWrite {
                key: drop_key,
                replacement: Some(DropData {
                    chunk: ChunkKey::new(0, 0),
                    data: Arc::from([4]),
                }),
            }],
        )
        .unwrap();
    let missing = ChunkKey::new(99, 0);
    let reads = current.snapshot_domain(&[missing], &[player], &[]).unwrap();
    current
        .commit_domain(
            Uuid::new_v4(),
            &reads,
            &[],
            &[PlayerWrite {
                key: player,
                replacement: Arc::from([6]),
            }],
            &[],
        )
        .unwrap();
    let reads = current.snapshot_domain(&[missing], &[player], &[]).unwrap();
    assert!(matches!(
        current.commit_domain(
            Uuid::new_v4(),
            &reads,
            &[ChunkWrite {
                key: missing,
                replacement: Arc::new(chunk(99, 8))
            }],
            &[PlayerWrite {
                key: player,
                replacement: Arc::from([8])
            }],
            &[]
        ),
        Err(CommitError::Rejected(WorldError::MissingImportedChunk {
            x: 99,
            z: 0
        }))
    ));
    assert_eq!(
        current
            .snapshot_domain(&[], &[player], &[])
            .unwrap()
            .players[0]
            .data()
            .unwrap()
            .as_ref(),
        &[6]
    );
}

#[test]
fn waiting_domain_writer_cannot_commit_after_a_corrupt_read_latches_failure() {
    let disk = restore(&baseline());
    let current = store(database(disk));
    let good = PlayerKey::new(Uuid::from_u128(1));
    let corrupt = PlayerKey::new(Uuid::from_u128(2));
    let reads = current.snapshot_domain(&[], &[good], &[]).unwrap();
    {
        let write = current.db.begin_write().unwrap();
        {
            let mut created = write.open_table(PLAYER_CREATED).unwrap();
            created
                .insert(corrupt.uuid.as_bytes().as_slice(), 1)
                .unwrap();
        }
        write.commit().unwrap();
    }
    let held_writer = current.db.begin_write().unwrap();
    let (reached, waiting) = std::sync::mpsc::channel();
    let (release, released) = std::sync::mpsc::channel();
    let operation = Uuid::new_v4();
    let outcome = std::thread::scope(|scope| {
        let current = &current;
        let worker = scope.spawn(move || {
            BEFORE_DOMAIN_WRITER.with(|hook| {
                *hook.borrow_mut() = Some(Box::new(move || {
                    reached.send(()).unwrap();
                    released
                        .recv_timeout(std::time::Duration::from_secs(5))
                        .unwrap();
                }))
            });
            current.commit_domain(
                operation,
                &reads,
                &[],
                &[PlayerWrite {
                    key: good,
                    replacement: Arc::from([9]),
                }],
                &[],
            )
        });
        waiting
            .recv_timeout(std::time::Duration::from_secs(5))
            .unwrap();
        assert!(current.snapshot_domain(&[], &[corrupt], &[]).is_err());
        release.send(()).unwrap();
        drop(held_writer);
        worker.join().unwrap()
    });
    assert!(
        matches!(
            outcome,
            Err(CommitError::Rejected(WorldError::StorageUnavailable))
        ),
        "queued writer committed after semantic failure: {outcome:?}"
    );
    let read = current.db.begin_read().unwrap();
    assert!(
        read.open_table(PLAYERS)
            .unwrap()
            .get(good.uuid.as_bytes().as_slice())
            .unwrap()
            .is_none()
    );
    assert!(
        read.open_table(RECEIPTS)
            .unwrap()
            .get(operation.as_bytes().as_slice())
            .unwrap()
            .is_none()
    );
}

#[test]
fn deferred_commits_share_one_sync_and_survive_after_it() {
    let original = baseline();
    let disk = restore(&original);
    let current = store(database(Arc::clone(&disk)));
    current.set_deferred(true);
    reset(&disk);
    for _ in 0..8 {
        update(&current, Uuid::new_v4()).unwrap();
    }
    assert_eq!(disk.syncs.load(Ordering::SeqCst), 0);
    assert_eq!(values(&current), (99, 99));
    let unsynced = disk.durable.lock().unwrap().clone();
    assert_eq!(values(&store(database(restore(&unsynced)))), (0, 0));
    assert!(current.sync().unwrap());
    assert!(disk.syncs.load(Ordering::SeqCst) > 0);
    assert!(!current.sync().unwrap());
    let synced = disk.durable.lock().unwrap().clone();
    assert_eq!(values(&store(database(restore(&synced)))), (99, 99));
    update(&current, Uuid::new_v4()).unwrap();
    drop(current);
    let closed = disk.durable.lock().unwrap().clone();
    assert_eq!(values(&store(database(restore(&closed)))), (99, 99));
}

fn concurrent_dimension_sync(fail: bool) {
    let disk = restore(&baseline());
    let world = store(database(Arc::clone(&disk)));
    let nether = world.view(crate::Dimension::Nether).unwrap();
    world.set_deferred(true);
    reset(&disk);
    update(&world, Uuid::new_v4()).unwrap();
    let (entered, waiting) = mpsc::channel();
    let (resume, paused) = mpsc::channel();
    *disk.pause_next_sync.lock().unwrap() = Some((entered, paused));
    if fail {
        disk.fail_after_sync.store(1, Ordering::SeqCst);
    }

    std::thread::scope(|scope| {
        let background = scope.spawn(|| nether.sync());
        waiting.recv_timeout(Duration::from_secs(5)).unwrap();
        let (attempt, started) = mpsc::channel();
        let (done, completed) = mpsc::channel();
        let save_all = scope.spawn(move || {
            attempt.send(()).unwrap();
            let result = world.sync();
            done.send(()).unwrap();
            result
        });
        started.recv_timeout(Duration::from_secs(5)).unwrap();
        let early = completed.recv_timeout(Duration::from_millis(100));
        resume.send(()).unwrap();
        let first = background.join().unwrap();
        let second = save_all.join().unwrap();
        assert_eq!(
            early,
            Err(mpsc::RecvTimeoutError::Timeout),
            "save-all returned while the other dimension was still inside sync_data: {second:?}"
        );
        if fail {
            assert!(first.is_err());
            assert!(matches!(second, Err(WorldError::StorageUnavailable)));
            assert!(matches!(nether.sync(), Err(WorldError::StorageUnavailable)));
        } else {
            assert!(first.unwrap());
            assert!(!second.unwrap());
            let durable = disk.durable.lock().unwrap().clone();
            assert_eq!(values(&store(database(restore(&durable)))), (99, 99));
        }
    });
}

#[test]
fn save_all_waits_for_the_other_dimensions_physical_sync() {
    concurrent_dimension_sync(false);
}

#[test]
fn save_all_reports_an_inflight_sync_failure_even_with_a_cleared_dirty_bit() {
    concurrent_dimension_sync(true);
}

#[test]
fn autosave_off_keeps_the_disk_unchanged_until_a_sync() {
    let disk = restore(&baseline());
    let current = store(database(Arc::clone(&disk)));
    assert!(current.set_autosave(false));
    let before = disk.durable.lock().unwrap().clone();
    update(&current, Uuid::new_v4()).unwrap();
    assert_eq!(values(&store(database(restore(&before)))), (0, 0));
    let copied = disk.durable.lock().unwrap().clone();
    assert_eq!(values(&store(database(restore(&copied)))), (0, 0));
    assert!(current.sync().unwrap());
    let saved = disk.durable.lock().unwrap().clone();
    assert_eq!(values(&store(database(restore(&saved)))), values(&current));
    assert_ne!(values(&current), (0, 0));
    assert!(!current.set_autosave(true));
}
