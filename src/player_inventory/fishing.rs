use super::*;
use std::sync::{TryLockError, Weak};
use zerqon_inventory::Hand;

pub(crate) struct Rod {
    session: Weak<Session>,
    hand: Hand,
    slot: usize,
    stack: ItemStack,
}

fn index(inventory: &PlayerInventory, hand: Hand) -> usize {
    match hand {
        Hand::Main => 36 + usize::from(inventory.selected()),
        Hand::Off => 45,
    }
}

impl Rod {
    fn matches(&self, inventory: &SessionInventory) -> bool {
        inventory.0.record.menu.is_none()
            && self.slot == index(inventory, self.hand)
            && inventory.slots()[self.slot].as_ref() == Some(&self.stack)
    }

    pub fn same_as(&self, other: &Self) -> bool {
        self.session.ptr_eq(&other.session) && self.slot == other.slot && self.stack == other.stack
    }

    pub fn still_held(&self) -> bool {
        let Some(session) = self
            .session
            .upgrade()
            .filter(|s| !s.closed.load(Ordering::Acquire))
        else {
            return false;
        };
        // A running save must not stall the world tick. Recheck on the next
        // tick. Reeling always compares the exact hand and stack under lock.
        match session.inventory.try_lock() {
            Ok(current) => current.as_ref().is_some_and(|inv| self.matches(inv)),
            Err(TryLockError::WouldBlock) => true,
            Err(TryLockError::Poisoned(_)) => false,
        }
    }
}

impl InventoryHandle {
    pub(crate) fn fishing_rod(&self, hand: Hand) -> Result<Option<Rod>, InventoryServiceError> {
        ensure_open(&self.session)?;
        let current = self
            .session
            .inventory
            .lock()
            .map_err(|_| InventoryServiceError::Unavailable("inventory lock poisoned"))?;
        let Some(inv) = current.as_ref().filter(|inv| inv.0.record.menu.is_none()) else {
            return Ok(None);
        };
        let slot = index(inv, hand);
        Ok(inv.slots()[slot]
            .as_ref()
            .filter(|item| {
                Some(item.item()) == self.service.catalog.item_id("minecraft:fishing_rod")
            })
            .map(|stack| Rod {
                session: Arc::downgrade(&self.session),
                hand,
                slot,
                stack: stack.clone(),
            }))
    }

    /// Wear and the catch share one candidate and one durable player revision.
    pub(crate) async fn reel_in(
        &self,
        rod: Rod,
        revision: u64,
        fish: Option<&'static str>,
        wear: u32,
    ) -> Result<(), InventoryServiceError> {
        let (uuid, id) = (self.session.uuid, self.session.id);
        let players = Arc::clone(&self.service.players);
        let (batch, full) = self
            .service
            .change_with_result(
                Arc::clone(&self.session),
                None,
                move |inventory, catalog| {
                    if !rod.matches(inventory)
                        || !players
                            .fishing_view(uuid, id, false)?
                            .is_some_and(|owner| owner.revision == revision)
                    {
                        return Ok(false);
                    }
                    if let Some(key) = fish {
                        let item =
                            catalog
                                .item_id(key)
                                .ok_or(InventoryServiceError::Unavailable(
                                    "fish missing from registry",
                                ))?;
                        // This is a single item, so a failed insert changed no slots.
                        match grant(inventory, catalog, item, 1) {
                            Err(InventoryServiceError::Limit(_)) => return Ok(true),
                            outcome => outcome?,
                        }
                    }
                    if inventory.0.record.game_mode == GameMode::Survival {
                        let worn = crate::ignition_item::wear_item(catalog, &rod.stack, wear)?;
                        inventory.set_slot(catalog, rod.slot as i16, worn)?;
                    }
                    Ok(false)
                },
            )
            .await?;
        if full {
            let message = crate::packets::system_chat("Inventory full. The fish got away.");
            self.service
                .players
                .dispatch_batches(vec![(uuid, id, vec![message.into()])])?;
        }
        self.service
            .players
            .dispatch_batches(vec![(uuid, id, batch)])?;
        Ok(())
    }
}
