//! What blocks do when something that flies hits them.
use super::*;
use crate::runtime::rules::Rule;
use zerqon_blocks::StateId;

/// Who let something fly.
#[derive(Clone, Copy, Debug)]
pub(crate) enum Thrower {
    Player(Uuid),
    Mob,
    Nobody,
}

/// A projectile that ended at a block.
#[derive(Clone, Copy, Debug)]
pub(crate) struct Touch {
    pub cell: [i32; 3],
    pub burning: bool,
    /// Whether it is heavy enough to break something.
    pub breaks: bool,
    pub by: Thrower,
}

impl State {
    pub(crate) async fn touch_block(&self, dimension: Dimension, touch: Touch) -> Result<()> {
        let (Some(world), Some(blocks)) = (self.world_in(dimension), &self.blocks) else {
            return Ok(());
        };
        let at = touch.cell;
        let Some(&id) = world.read_blocks(vec![at]).await?.first() else {
            return Ok(());
        };
        let block = blocks.state(StateId(id))?;
        let key = block.key().trim_start_matches("minecraft:");
        let fragile = touch.breaks && matches!(key, "chorus_flower" | "decorated_pot");
        let flammable = key == "tnt" || key.ends_with("campfire") || key.ends_with("candle");
        if !fragile && !(touch.burning && flammable) {
            return Ok(());
        }
        let rules = &self.players.rules;
        let allowed = match touch.by {
            Thrower::Player(shooter) => {
                let mode = self.players.game_mode_of(shooter);
                mode.is_some_and(|mode| mode.builds()) && !self.forbidden(shooter, world).covers(at)
            }
            Thrower::Mob => rules.enabled(Rule::MobGriefing),
            Thrower::Nobody => true,
        };
        if !allowed {
            return Ok(());
        }
        if fragile {
            if !rules.enabled(Rule::ProjectilesBreak) {
                return Ok(());
            }
            let air = blocks.air().0;
            // A pot falls into its sherds.
            let broken = match key {
                "decorated_pot" => blocks.with_properties(block.id(), [("cracked", "true")])?.0,
                _ => id,
            };
            self.destroy_as(world, vec![(at, id, air)], broken).await?;
            return world.make_noise(&[Noise::destroyed(at, id, None)]);
        }
        if key == "tnt" {
            if !rules.enabled(Rule::TntExplodes) {
                return Ok(());
            }
            let Some(tnt) = self.tnt_in(dimension) else {
                return Ok(());
            };
            let mut tnt = tnt.reserve_ignition().await?;
            if !tnt.has_room(1) {
                return Ok(());
            }
            tnt.stage(at)?;
            let edit = vec![(at, id, blocks.air().0)];
            return match world.edit_blocks_if(edit).await {
                Ok(_) => tnt.publish(),
                Err(error) if error.is::<bulk::BulkEditConflict>() => Ok(()),
                Err(error) => Err(error),
            };
        }
        let dry = block.property("waterlogged") != Some("true");
        if dry && block.property("lit") == Some("false") {
            let lit = blocks.with_properties(block.id(), [("lit", "true")])?.0;
            match world.edit_blocks_if(vec![(at, id, lit)]).await {
                Err(error) if error.is::<bulk::BulkEditConflict>() => {}
                result => {
                    result?;
                }
            }
        }
        Ok(())
    }
}
