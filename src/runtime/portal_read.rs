use super::{World, stripe};
use crate::Result;
use std::sync::TryLockError;
use zerqon_world::{MIN_Y, WORLD_HEIGHT, WorldError};

impl World {
    /// Read feet and head from one published chunk. Follow the lock order of
    /// read_blocks, but never block a network thread on a worker or a writer.
    /// A miss or contention delegates to the ordinary world read.
    pub(crate) fn cached_portal_states(&self, [x, y, z]: [i32; 3]) -> Result<Option<[u32; 2]>> {
        self.check_available()?;
        if x.unsigned_abs() > 30_000_000
            || z.unsigned_abs() > 30_000_000
            || !(MIN_Y..MIN_Y + WORLD_HEIGHT as i32 - 1).contains(&y)
        {
            return Err(WorldError::OutOfBounds.into());
        }
        let Ok(_gameplay) = self.gameplay.try_read() else {
            return Ok(None);
        };
        let (cx, cz) = (x.div_euclid(16), z.div_euclid(16));
        let _stripe = match self.stripes[stripe(cx, cz)].try_lock() {
            Ok(guard) => guard,
            Err(TryLockError::WouldBlock) => return Ok(None),
            Err(TryLockError::Poisoned(_)) => return Err("chunk lock poisoned".into()),
        };
        let chunk = match self.cache.try_lock() {
            Ok(mut cache) => cache.get(cx, cz),
            Err(TryLockError::WouldBlock) => return Ok(None),
            Err(TryLockError::Poisoned(_)) => return Err("chunk cache lock poisoned".into()),
        };
        let Some(chunk) = chunk else { return Ok(None) };
        self.check_available()?;
        // The cache admits validated snapshots. Validate the two actual
        // block states again rather than scanning unrelated chunk sections.
        let at = |height| {
            let state = chunk
                .get_block(x.rem_euclid(16) as u8, height, z.rem_euclid(16) as u8)
                .ok_or(WorldError::OutOfBounds)?;
            if !self.data.is_valid_state(state) {
                return Err(WorldError::Corrupt("unknown block state"));
            }
            Ok(state)
        };
        Ok(Some([at(y)?, at(y + 1)?]))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        config::Settings,
        game_data::GameData,
        lifecycle::Lifecycle,
        players::{EntityIds, Players, WorldPlayers},
        runtime::Generator,
    };
    use std::{path::Path, sync::Arc};
    use tokio::sync::{RwLock, watch};
    use zerqon_world::{Dimension, WorldStore};

    #[tokio::test]
    #[ignore = "requires prepared official Minecraft 26.3 data"]
    async fn cached_portal_states_use_one_valid_snapshot_or_yield_to_worker() {
        let directory = tempfile::tempdir().unwrap();
        let data = Arc::new(
            GameData::load(&Path::new(env!("CARGO_MANIFEST_DIR")).join(".cache/vanilla/26.3"))
                .unwrap(),
        );
        let palette = data.flat;
        let (shutdown, _) = watch::channel(false);
        let world = World::new(
            0,
            Dimension::Overworld,
            WorldStore::open(directory.path().join("world")).unwrap(),
            &Settings {
                world_threads: 1,
                ..Settings::default()
            },
            data,
            Arc::new(RwLock::new(())),
            WorldPlayers::new(
                Players::new(1, 128., 0, Arc::new(EntityIds::default())),
                Dimension::Overworld,
            ),
            shutdown.clone(),
            Lifecycle::new(),
            Generator::Flat,
        )
        .unwrap();
        let feet = [-1, 63, -17];
        assert_eq!(world.cached_portal_states(feet).unwrap(), None);
        world.chunk(-1, -2).await.unwrap();
        assert_eq!(
            world.cached_portal_states(feet).unwrap(),
            Some([palette.grass, palette.air])
        );
        {
            let _cache = world.cache.lock().unwrap();
            assert_eq!(world.cached_portal_states(feet).unwrap(), None);
        }
        {
            let _stripe = world.stripes[stripe(-1, -2)].lock().unwrap();
            assert_eq!(world.cached_portal_states(feet).unwrap(), None);
        }
        {
            let _edit = world.gameplay.write().await;
            assert_eq!(world.cached_portal_states(feet).unwrap(), None);
        }
        world.set_block(-1, 64, -17, palette.stone).await.unwrap();
        assert_eq!(
            world.cached_portal_states(feet).unwrap(),
            Some([palette.grass, palette.stone])
        );
        for invalid in [[0, 319, 0], [0, -65, 0], [30_000_001, 64, 0]] {
            assert!(world.cached_portal_states(invalid).is_err());
        }
        shutdown.send_replace(true);
        assert!(world.cached_portal_states(feet).is_err());
    }
}
