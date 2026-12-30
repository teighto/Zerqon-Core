//! Biomes that a command, a plugin or an imported world puts in place of those
//! of the generator.
use super::*;
use std::collections::BTreeMap;
use zerqon_world::{ChunkKey, ChunkWrite};

/// The cells of one chunk with their new biomes.
pub(super) type Cells = Vec<([i32; 3], Arc<str>)>;

fn local([x, y, z]: [i32; 3]) -> (u8, i32, u8) {
    (x.rem_euclid(16) as u8, y, z.rem_euclid(16) as u8)
}

impl NewChunks {
    /// From now on the biomes of chunks in memory count as well.
    pub(super) fn notice_biomes(&self, chunk: &Chunk) {
        if chunk.painted().is_some() {
            self.painted.store(true, Ordering::Release);
        }
    }
}

impl World {
    /// What somebody has set in this chunk, if it is in memory.
    fn painted_chunk(&self, x: i32, z: i32) -> Option<Arc<Chunk>> {
        if !self.new_chunks.painted.load(Ordering::Acquire) {
            return None;
        }
        let cache = self.cache.lock().ok()?;
        let chunk = cache.peek(x.div_euclid(16), z.div_euclid(16))?;
        chunk.painted().is_some().then_some(chunk)
    }

    /// The biome of a block in this chunk.
    pub(super) fn biome_of(&self, chunk: &Chunk, at: [i32; 3]) -> i32 {
        let (x, y, z) = local(at);
        let own = chunk.painted().and_then(|painted| painted.get(x, y, z));
        own.and_then(|name| self.data.biome_number(name))
            .unwrap_or_else(|| self.generator.biome_in(at, &self.data))
    }

    /// The biome of the surface.
    pub(crate) fn biome_at(&self, x: i32, z: i32) -> i32 {
        let natural = || self.generator.biome(x, z, &self.data);
        self.painted_chunk(x, z).map_or_else(natural, |chunk| {
            let (local_x, _, local_z) = local([x, 0, z]);
            let empty = |id: u32| self.data.is_air(id);
            let sections = chunk.sections().iter().enumerate().rev();
            let mut filled =
                sections.filter(|(_, section)| !section.uniform_state().is_some_and(empty));
            let top = filled.find_map(|(index, _)| {
                let bottom = zerqon_world::MIN_Y + index as i32 * 16;
                let block = |y: &i32| {
                    chunk
                        .get_block(local_x, *y, local_z)
                        .is_some_and(|id| !empty(id))
                };
                (bottom..bottom + 16).rev().find(block)
            });
            self.biome_of(&chunk, [x, top.unwrap_or(63), z])
        })
    }

    /// The biome of a block, which may lie in a cave.
    pub(crate) fn biome_in(&self, at: [i32; 3]) -> i32 {
        self.painted_chunk(at[0], at[2]).map_or_else(
            || self.generator.biome_in(at, &self.data),
            |chunk| self.biome_of(&chunk, at),
        )
    }

    /// Stores new biomes and shows them to everybody who sees the chunk.
    pub(super) async fn paint(self: &Arc<Self>, key: ChunkKey, cells: Cells) -> Result<()> {
        let gameplay = Arc::clone(&self.gameplay).write_owned().await;
        let world = Arc::clone(self);
        self.execute(move || {
            let _gameplay = gameplay;
            world.check_available()?;
            let _lock = world.stripes[stripe(key.x, key.z)]
                .lock()
                .map_err(|_| "chunk lock poisoned")?;
            let reads = world.store.snapshot_domain(&[key], &[], &[])?;
            let mut chunk = match reads.chunks.first().and_then(|found| found.chunk()) {
                Some(chunk) => (**chunk).clone(),
                None if world.store.generation_policy() == GenerationPolicy::ExistingOnly => {
                    return Err(zerqon_world::WorldError::MissingImportedChunk {
                        x: key.x,
                        z: key.z,
                    }
                    .into());
                }
                None => generate_chunk(key.x, key.z, &world.data, &world.generator),
            };
            for (at, biome) in cells {
                let (x, y, z) = local(at);
                chunk.paint(x, y, z, &biome)?;
            }
            world.new_chunks.notice_biomes(&chunk);
            let packet = world
                .generator
                .encode_biomes(&chunk, &world.data, world.dimension);
            let write = ChunkWrite {
                key,
                replacement: Arc::new(chunk),
            };
            let stored = world.store.commit_domain(
                Uuid::new_v4(),
                &reads,
                std::slice::from_ref(&write),
                &[],
                &[],
            );
            if let Err(error) = stored {
                if world.store.check_available().is_err() {
                    fail_world(&world.failed, &world.shutdown);
                }
                return Err(error.into());
            }
            world
                .cache
                .lock()
                .map_err(|_| "biomes committed but cache publication failed")?
                .insert(write.replacement);
            let updates = [((key.x, key.z), packet.into())];
            Ok(world.players.send_chunk_updates(&updates)?)
        })
        .await
    }
}

/// Cells by the chunk in which they lie.
pub(super) fn by_chunk(
    cells: impl IntoIterator<Item = [i32; 3]>,
) -> BTreeMap<(i32, i32), Vec<[i32; 3]>> {
    let mut chunks: BTreeMap<_, Vec<_>> = BTreeMap::new();
    for at in cells {
        let chunk = (at[0].div_euclid(16), at[2].div_euclid(16));
        chunks.entry(chunk).or_default().push(at);
    }
    chunks
}
