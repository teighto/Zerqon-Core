//! What a player who lands does to the ground and to itself.
use super::{BulkEditConflict, State, World, noise::Noise, paper::Clicked};
use crate::{Result, deeds::Deed, landing};
use std::sync::Arc;
use uuid::Uuid;
use zerqon_blocks::StateId;

/// Above this a fall counts as one from a high place.
const HIGH: f64 = 5.0;

impl State {
    pub(crate) async fn landed(
        &self,
        world: &Arc<World>,
        (uuid, name): (Uuid, &str),
        at: [i32; 3],
        block: StateId,
        height: f64,
    ) -> Result<()> {
        let blocks = self.blocks.as_ref().ok_or("Blocks are unavailable")?;
        let ground = blocks.state(block)?;
        if height >= 2.0 {
            let fallen = (height * 100.0).round() as i32;
            self.players.deeds.count(uuid, "fall_one_cm", fallen);
            let [x, y, z] = at.map(|axis| f64::from(axis) + 0.5);
            let (from, to) = ([x, y + 0.5 + height, z], [x, y + 0.5, z]);
            self.players.deeds.tell(uuid, Deed::Landed { from, to });
        }
        if let Some(broken) = landing::broken(blocks, ground, height) {
            self.trample(world, uuid, at, block, broken).await?;
        }
        let damage = self.players.fall_damage(uuid, ground, height)?;
        if damage <= 0.0 {
            return Ok(());
        }
        let cause = landing::Landing::on(ground, false).cause;
        let message = match cause {
            "minecraft:stalagmite" => format!("{name} was impaled on a stalagmite"),
            _ if height > HIGH => format!("{name} fell from a high place"),
            _ => format!("{name} hit the ground too hard"),
        };
        // The game of the player makes these sounds itself.
        let size = if damage > 4.0 { "big" } else { "small" };
        let fall = format!("minecraft:entity.player.{size}_fall");
        world.make_noise(&[
            Noise::sound(&fall, super::noise::PLAYER_SOUNDS, at, [1.0; 2], Some(uuid)),
            Noise::landing(ground, at, uuid),
        ])?;
        if self.players.damage(uuid, damage, &message, cause, false)? {
            self.players.announce_death(&message)?;
        }
        Ok(())
    }

    async fn trample(
        &self,
        world: &Arc<World>,
        uuid: Uuid,
        at: [i32; 3],
        old: StateId,
        new: StateId,
    ) -> Result<()> {
        let Some(player) = self.players.snapshot_of(uuid)? else {
            return Ok(());
        };
        let click = self.paper_click(uuid, player.id, Clicked::step(at)).await?;
        if click == super::paper::Click::Refused {
            return Ok(());
        }
        self.give_way(world, vec![(at, old, new)]).await
    }

    /// Heavy mobs trample too, if the rules let them change the world.
    pub(crate) async fn mobs_trample(&self, mobs: &crate::mobs::Mobs) -> Result<()> {
        let landings = mobs.take_landings()?;
        if landings.is_empty() || !self.players.rules.enabled(super::rules::Rule::MobGriefing) {
            return Ok(());
        }
        let blocks = self.blocks.as_ref().ok_or("Blocks are unavailable")?;
        let mut places = Vec::new();
        for (at, height) in landings {
            let [x, y, z] = at;
            let world = mobs.world();
            let chunk = world.chunk(x.div_euclid(16), z.div_euclid(16)).await?;
            let id = chunk.get_block(x.rem_euclid(16) as u8, y, z.rem_euclid(16) as u8);
            if let Some(old) = id.map(StateId)
                && let Some(new) = landing::broken(blocks, blocks.state(old)?, height)
            {
                places.push((at, old, new));
            }
        }
        self.give_way(mobs.world(), places).await
    }

    /// Changes ground under somebody who came down on it.
    pub(super) async fn give_way(
        &self,
        world: &Arc<World>,
        places: Vec<([i32; 3], StateId, StateId)>,
    ) -> Result<()> {
        for (at, old, new) in places {
            match world.edit_blocks_if(vec![(at, old.0, new.0)]).await {
                Err(error) if error.is::<BulkEditConflict>() => continue,
                result => result?,
            };
            let blocks = self.blocks.as_ref().ok_or("Blocks are unavailable")?;
            if blocks.state(old)?.key() == "minecraft:turtle_egg" {
                let pitch = 0.9 + 0.2 * (Uuid::new_v4().as_u128() % 100) as f32 / 100.0;
                world.make_noise(&[Noise::sound(
                    "minecraft:entity.turtle.egg_break",
                    super::noise::BLOCK_SOUNDS,
                    at,
                    [0.7, pitch],
                    None,
                )])?;
            }
            self.settle(world, vec![at], false).await?;
        }
        Ok(())
    }
}
