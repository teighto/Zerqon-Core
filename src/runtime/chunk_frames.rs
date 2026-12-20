//! Bounded, per-world cache of framed chunk data before transport encryption.
//! The cache holds no world or player references. Publication still observes
//! the connection's snapshot fence, lifetime registration and byte budget.
use super::{ChunkSnapshotFence, PreparedChunk, PreparedChunkCompletion, World};
use crate::{Result, lifecycle::StopToken};
use bytes::Bytes;
use std::{
    collections::{HashMap, VecDeque},
    sync::Arc,
};
use tokio::time::Instant;
use zerqon_world::NeighborhoodVersion;

const MAX_BYTES: usize = 32 * 1024 * 1024;
const MAX_ENTRIES: usize = 8192;
type Column = (i32, i32);

struct Frame {
    threshold: usize,
    version: NeighborhoodVersion,
    bytes: Bytes,
}

#[derive(Default)]
pub(super) struct Frames {
    entries: HashMap<Column, Frame>,
    order: VecDeque<Column>,
    used: usize,
    hits: u64,
    misses: u64,
}

impl Frames {
    pub(super) fn status(&self) -> String {
        format!(
            "{}/{} hits/misses {} bytes",
            self.hits, self.misses, self.used
        )
    }

    fn insert(&mut self, pos: Column, frame: Frame) {
        if !frame.version.is_current() || frame.bytes.len() > MAX_BYTES {
            return;
        }
        if let Some(old) = self.entries.remove(&pos) {
            // Retain the FIFO position on refresh.
            self.used -= old.bytes.len();
        } else {
            self.order.push_back(pos);
        }
        self.used += frame.bytes.len();
        self.entries.insert(pos, frame);
        while self.used > MAX_BYTES || self.entries.len() > MAX_ENTRIES {
            let Some(first) = self.order.pop_front() else {
                break;
            };
            if let Some(old) = self.entries.remove(&first) {
                self.used -= old.bytes.len();
            }
        }
    }
}

impl World {
    pub(crate) async fn prepare_transfer(
        self: &Arc<Self>,
        x: i32,
        z: i32,
        parent: &StopToken,
        deadline: Instant,
        snapshot: ChunkSnapshotFence,
        compression: Option<usize>,
    ) -> Result<PreparedChunk> {
        let Some(threshold) = compression else {
            return self
                .prepare_packet_with_fence(x, z, parent, deadline, snapshot)
                .await;
        };
        self.check_available()?;
        parent.check()?;
        if Instant::now() >= deadline {
            return Err(zerqon_world::WorldError::Timeout.into());
        }
        let pos = (x, z);
        // Never treat a busy output budget as a cache miss. During a wave
        // of joins that would queue a 4 MiB reconstruction for each cached
        // frame, keeping the smaller requests from ever catching up.
        let wanted = {
            let frames = self
                .frames
                .lock()
                .map_err(|_| "chunk frame cache poisoned")?;
            frames
                .entries
                .get(&pos)
                .filter(|frame| frame.threshold == threshold && frame.version.is_current())
                .map(|frame| frame.bytes.len())
        };
        if let Some(size) = wanted {
            let output = tokio::select! {
                biased;
                _ = parent.cancelled() => return Err(crate::lifecycle::Stopped.into()),
                _ = tokio::time::sleep_until(deadline) => return Err(zerqon_world::WorldError::Timeout.into()),
                permit = self.packet_output.clone().acquire_many_owned(size as u32) => permit?,
            };
            self.check_available()?;
            parent.check()?;
            // While waiting no snapshot or bytes were pinned. The current
            // entry may have changed size, been invalidated or been evicted.
            let mut frames = self
                .frames
                .lock()
                .map_err(|_| "chunk frame cache poisoned")?;
            if let Some(frame) = frames.entries.get(&pos)
                && frame.threshold == threshold
                && frame.bytes.len() <= size
                && frame.version.is_current()
            {
                // Check the version again AFTER the fence. A later write
                // must be queued after this snapshot, never ahead of it.
                snapshot.mark();
                if frame.version.is_current() {
                    let bytes = frame.bytes.clone();
                    frames.hits = frames.hits.saturating_add(1);
                    return Ok(PreparedChunk {
                        bytes,
                        framed: true,
                        version: None,
                        _output: output,
                        _completion: PreparedChunkCompletion(Some(
                            self.lifecycle.register_cleanup("prepared chunk packet")?,
                        )),
                    });
                }
            }
        }
        let mut packet = self
            .prepare_packet_with_fence(x, z, parent, deadline, snapshot)
            .await?;
        let mut wire = Vec::new();
        zerqon_protocol::codec::encode_frame(&packet.bytes, compression, &mut wire)?;
        packet.bytes = wire.into();
        packet.framed = true;
        let mut frames = self
            .frames
            .lock()
            .map_err(|_| "chunk frame cache poisoned")?;
        frames.misses = frames.misses.saturating_add(1);
        if let Some(version) = packet.version.take() {
            frames.insert(
                pos,
                Frame {
                    threshold,
                    version,
                    bytes: packet.bytes.clone(),
                },
            );
        }
        Ok(packet)
    }
}
