//! Spectators look through the eyes of others and jump to them.
use super::{State, commands::select::Entity};
use crate::{Result, players::Position};
use uuid::Uuid;

/// The client follows its camera by itself. The body only stays close enough
/// for the chunks around it.
const LEASH: f64 = 4.0;

impl State {
    /// A click on an entity, or `/spectate`. Without a target the camera returns.
    pub(super) fn watch(&self, uuid: Uuid, target: Option<&Entity>) -> Result<bool> {
        let Some(target) = target else {
            return Ok(self.players.set_camera(uuid, None)?);
        };
        let place = Position {
            xyz: target.xyz,
            yaw: target.yaw,
            pitch: target.pitch,
            on_ground: false,
        };
        self.players
            .teleport_in(uuid, Some(target.dimension), place)?;
        Ok(self.players.set_camera(uuid, Some(target.id))?)
    }

    /// A spectator clicked an entity.
    pub(crate) fn watch_id(&self, uuid: Uuid, id: i32) -> Result<()> {
        if self.players.game_mode_of(uuid) != Some(crate::game_mode::GameMode::Spectator) {
            return Ok(());
        }
        let dimension = self.dimension_of(uuid);
        if self.place_of(dimension, id)?.is_some() {
            self.players.set_camera(uuid, Some(id))?;
        }
        Ok(())
    }

    fn place_of(&self, dimension: zerqon_world::Dimension, id: i32) -> Result<Option<Position>> {
        if let Some(player) = self
            .players
            .snapshots_in(dimension)?
            .into_iter()
            .find(|player| player.id == id)
        {
            return Ok(Some(player.position));
        }
        match self.mobs_in(dimension) {
            Some(mobs) => mobs.place_of(id),
            None => Ok(None),
        }
    }

    /// Keeps the spectators near what they watch.
    pub(crate) fn tick_cameras(&self) -> Result<()> {
        for (uuid, dimension, xyz, camera) in self.players.cameras()? {
            let Some(place) = self.place_of(dimension, camera)? else {
                self.players.set_camera(uuid, None)?;
                continue;
            };
            let far = (0..3).any(|axis| (place.xyz[axis] - xyz[axis]).abs() > LEASH);
            if far {
                self.players.teleport_in(uuid, None, place)?;
            }
        }
        Ok(())
    }

    /// The menu of a spectator names another player by the identifier.
    pub(crate) fn jump_to(&self, uuid: Uuid, target: Uuid) -> Result<()> {
        if self.players.game_mode_of(uuid) != Some(crate::game_mode::GameMode::Spectator)
            || uuid == target
        {
            return Ok(());
        }
        if let Some(target) = self.players.snapshot_of(target)? {
            self.players.set_camera(uuid, None)?;
            self.players
                .teleport_in(uuid, Some(target.dimension), target.position)?;
        }
        Ok(())
    }
}
