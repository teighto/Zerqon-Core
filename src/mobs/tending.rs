//! What players do to animals and villagers by hand.
use super::*;
use crate::player_inventory::InventoryHandle;
use zerqon_inventory::{Hand, Slot};

/// What a click on a mob led to.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Reply {
    Nothing,
    Done,
    /// The trade window of this mob should open.
    Trade(i32),
}

fn sound(kind: MobKind, care: &Care) -> Option<&'static str> {
    Some(match care {
        Care::Milk if kind == MobKind::Goat => "minecraft:entity.goat.milk",
        Care::Milk => "minecraft:entity.cow.milk",
        Care::Stew => "minecraft:entity.mooshroom.milk",
        Care::Shear => match kind {
            MobKind::Mooshroom => "minecraft:entity.mooshroom.shear",
            MobKind::SnowGolem => "minecraft:entity.snow_golem.shear",
            _ => "minecraft:entity.bogged.shear",
        },
        Care::Saddle => match kind {
            MobKind::Pig => "minecraft:entity.pig.saddle",
            MobKind::Strider => "minecraft:entity.strider.saddle",
            MobKind::Camel => "minecraft:entity.camel.saddle",
            _ => "minecraft:entity.horse.saddle",
        },
        Care::Chest if matches!(kind, MobKind::Llama) => "minecraft:entity.llama.chest",
        Care::Chest => "minecraft:entity.donkey.chest",
        Care::Collar(_) => "minecraft:item.dye.use",
        Care::Cure => "minecraft:entity.zombie_villager.cure",
        Care::Heal(_) if kind == MobKind::IronGolem => "minecraft:entity.iron_golem.repair",
        _ => return None,
    })
}

impl Mobs {
    /// Carries out what `Mob::care` offered for the item in the hand.
    #[allow(clippy::too_many_arguments)]
    pub(super) async fn tend(
        &self,
        uuid: Uuid,
        (target, mob_id, with): (i32, Uuid, Being),
        care: Care,
        hand: Hand,
        stack: Slot,
        inventory: &InventoryHandle,
    ) -> Result<Reply> {
        match care {
            Care::Trade => return Ok(Reply::Trade(target)),
            Care::Mount => return Ok(Reply::Nothing),
            _ => {}
        }
        let trade = match (&care, stack.clone()) {
            (Care::Milk, Some(stack)) => Some(inventory.milk_cow(hand, stack).await?),
            (Care::Stew, Some(stack)) => Some(inventory.milk_mooshroom(hand, stack).await?),
            (Care::Shear, Some(stack)) => Some(inventory.use_shears(hand, stack).await?),
            (care, Some(stack)) if care.consumes() => {
                Some(inventory.consume_hand(hand, stack).await?)
            }
            _ => None,
        };
        let done = care.clone();
        let mutate = move |engine: &mut EntityWorld| {
            if !engine
                .get(target)
                .is_some_and(|mob| mob.uuid == mob_id && mob.alive())
            {
                return Err("Mob is no longer available".into());
            }
            Ok(engine.tend(target, uuid, &done)?)
        };
        match trade {
            Some(trade) => self.commit_interaction(inventory, trade, mutate).await?,
            None => self
                .players
                .dispatch_batches(self.persist_interaction(mutate).await??)?,
        }
        let tamed = {
            let live = self.live.lock().map_err(|_| "mob lock poisoned")?;
            let mob = live.engine.get(target);
            if let Some(mob) = mob
                && let Some(name) = sound(mob.kind, &care)
                && let Some(packet) = mob_sound(mob, name, 1.0, 1.0)
            {
                let packet = Bytes::from(packet);
                let batches = live
                    .visible
                    .iter()
                    .filter(|(_, visible)| visible.ids.binary_search(&target).is_ok())
                    .map(|((uuid, id), _)| (*uuid, *id, vec![packet.clone()]))
                    .collect();
                self.players.dispatch_batches(batches)?;
            }
            mob.is_some_and(|mob| mob.extra.tame)
        };
        if care == Care::Tame && tamed {
            self.players.tell(uuid, Deed::Tamed(with.clone()));
        }
        if let Some(stack) = stack {
            let item = inventory.item_key(&stack)?;
            self.players
                .tell(uuid, Deed::Count("minecraft:used", item, 1));
            self.tell_interaction(uuid, target, stack, with)?;
        }
        Ok(Reply::Done)
    }
}
