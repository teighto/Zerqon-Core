//! What mobs leave behind: items by the loot tables, and experience.
use super::Mobs;
use crate::{Result, item_drops::ItemDrops, runtime::State};
use std::sync::Arc;

impl State {
    pub(crate) async fn settle_mobs(&self, mobs: &Mobs, drops: &Arc<ItemDrops>) -> Result<()> {
        self.mobs_trample(mobs).await?;
        self.mob_tasks(mobs).await?;
        for ([x, y, z], amount) in mobs.take_rewards()? {
            self.throwables
                .drop_experience(mobs.world.dimension, [x, y, z], amount)?;
        }
        if let Some(inventories) = &self.inventories {
            mobs.deliver_loot(drops, inventories.crafting()).await?;
        }
        Ok(())
    }
}
