//! Lightning: what a bolt does, and where a thunderstorm throws one.
use super::*;
use crate::{entity_packets, players::PlayerSnapshot};
use bytes::Bytes;
use zerqon_entities::MobEdit;
use zerqon_world::Dimension;

/// A chunk near a player is hit about once in this many ticks of a storm.
const CHUNK_CHANCE: f64 = 1.0 / 100_000.0;
/// Chunks around a player in which the weather acts, in each direction.
const STORM_CHUNKS: i32 = 8;

fn random() -> f64 {
    (Uuid::new_v4().as_u128() >> 76) as f64 / (1_u64 << 52) as f64
}

/// A bolt hurts what stands within three blocks, and up to nine above.
fn struck(at: [f64; 3], feet: [f64; 3]) -> bool {
    (feet[0] - at[0]).abs() <= 3.3
        && (feet[2] - at[2]).abs() <= 3.3
        && (at[1] - 4.8..=at[1] + 9.0).contains(&feet[1])
}

impl State {
    /// Shows a bolt. Unless it is only an `effect`, it burns and hurts.
    pub(super) async fn strike_lightning(
        &self,
        dimension: Dimension,
        at: [f64; 3],
        effect: bool,
    ) -> Result<()> {
        let data = self.data.as_ref().ok_or("Game data is unavailable")?;
        let kind = data
            .entity_type("minecraft:lightning_bolt")
            .ok_or("Lightning is missing from the registry")?;
        // Clients take the bolt away by themselves.
        let bolt = entity_packets::add_entity(
            self.players.next_entity_id()?,
            Uuid::new_v4(),
            kind,
            at,
            0.0,
            0.0,
        );
        let packet = Bytes::from(bolt);
        let near = |player: &PlayerSnapshot| {
            [0, 2]
                .into_iter()
                .all(|axis| (player.position.xyz[axis] - at[axis]).abs() <= self.players.sight())
        };
        let players: Vec<_> = self
            .players
            .snapshots_in(dimension)?
            .into_iter()
            .filter(near)
            .collect();
        self.players.dispatch_batches(
            players
                .iter()
                .map(|player| (player.uuid, player.id, vec![packet.clone()]))
                .collect(),
        )?;
        if effect {
            return Ok(());
        }
        self.light_fire(dimension, at).await?;
        for player in players {
            if struck(at, player.position.xyz) {
                let message = format!("{} was struck by lightning", player.name);
                let kind = "minecraft:lightning_bolt";
                if self
                    .players
                    .damage(player.uuid, 5.0, &message, kind, true)?
                {
                    self.players.announce_death(&message)?;
                }
            }
        }
        if let Some(mobs) = self.mobs_in(dimension) {
            let hurt = MobEdit {
                damage: Some(5.0),
                fire: Some(160),
                ..MobEdit::default()
            };
            for id in mobs.standing(|feet| struck(at, feet))? {
                // It may have died or wandered off since.
                if let Err(error) = mobs.plugin_edit(id, hurt).await {
                    tracing::debug!(%error, "Lightning missed a mob");
                }
            }
        }
        Ok(())
    }

    async fn light_fire(&self, dimension: Dimension, at: [f64; 3]) -> Result<()> {
        let (Some(world), Some(blocks)) = (self.world_in(dimension), self.blocks.as_ref()) else {
            return Ok(());
        };
        let position = at.map(|axis| axis.floor() as i32);
        let below = [position[0], position[1] - 1, position[2]];
        if !dimension.contains_y(position[1]) || !dimension.contains_y(below[1]) {
            return Ok(());
        }
        let fire = self.block_state("minecraft:fire")?;
        let found = world.read_blocks(vec![position, below]).await?;
        let state = |id| blocks.state(zerqon_blocks::StateId(id));
        if state(found[0])?.is_air()
            && state(found[1])?.supports_circuit(zerqon_blocks::Direction::Up, state(fire)?)
        {
            match world.edit_blocks_if(vec![(position, found[0], fire)]).await {
                Err(error) if !error.is::<BulkEditConflict>() => return Err(error),
                _ => {}
            }
        }
        Ok(())
    }

    /// Throws the bolts of a thunderstorm in the Overworld.
    pub(super) async fn storm(&self, world: &World) -> Result<()> {
        let players = self.players.snapshots_in(Dimension::Overworld)?;
        // Players who stand together share the chunks around them.
        let mut areas: Vec<(i32, i32)> = Vec::new();
        for player in &players {
            let [x, _, z] = player.position.xyz;
            let center = crate::world_view::center(x, z);
            if areas.iter().all(|area| {
                (area.0 - center.0).abs() > STORM_CHUNKS || (area.1 - center.1).abs() > STORM_CHUNKS
            }) {
                areas.push(center);
            }
        }
        let side = 2 * STORM_CHUNKS + 1;
        for (cx, cz) in areas {
            if random() >= f64::from(side * side) * CHUNK_CHANCE {
                continue;
            }
            let near = |center: i32| {
                (center - STORM_CHUNKS) * 16 + (random() * f64::from(side * 16)) as i32
            };
            let (x, z) = (near(cx), near(cz));
            let chunk = world.chunk(x.div_euclid(16), z.div_euclid(16)).await?;
            let Some(top) = self.ground(&chunk, x, z) else {
                continue;
            };
            if !world.climate_at(x, z).rains(top + 1) {
                continue;
            }
            let mut at = [f64::from(x) + 0.5, f64::from(top + 1), f64::from(z) + 0.5];
            // Somebody in the open nearby attracts the bolt.
            if let Some(target) = players.iter().find(|player| {
                let feet = player.position.xyz;
                (feet[0] - at[0]).abs() <= 3.0 && (feet[2] - at[2]).abs() <= 3.0 && feet[1] >= at[1]
            }) {
                at = target.position.xyz;
            }
            self.strike_lightning(Dimension::Overworld, at, false)
                .await?;
        }
        Ok(())
    }

    /// The highest block of a column that is not air.
    fn ground(&self, chunk: &zerqon_world::Chunk, x: i32, z: i32) -> Option<i32> {
        let blocks = self.blocks.as_ref()?;
        let (x, z) = (x.rem_euclid(16) as u8, z.rem_euclid(16) as u8);
        let low = Dimension::Overworld.min_y();
        let high = low + Dimension::Overworld.height() as i32;
        (low..high).rev().find(|&y| {
            chunk
                .get_block(x, y, z)
                .and_then(|id| blocks.state(zerqon_blocks::StateId(id)).ok())
                .is_some_and(|state| !state.is_air())
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_bolt_reaches_three_blocks() {
        let at = [0.5, 64.0, 0.5];
        assert!(struck(at, [3.0, 64.0, -2.0]));
        assert!(!struck(at, [4.5, 64.0, 0.5]));
        assert!(!struck(at, [0.5, 80.0, 0.5]));
        assert!((0..100).all(|_| (0.0..1.0).contains(&random())));
    }
}
