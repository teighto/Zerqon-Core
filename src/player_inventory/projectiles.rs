use super::*;
use zerqon_inventory::Hand;

impl InventoryService {
    /// One durable credit per collector per tick, including any Mending repairs.
    pub(crate) async fn collect_orbs(
        self: &Arc<Self>,
        uuid: Uuid,
        id: i32,
        amount: u32,
        dim: zerqon_world::Dimension,
    ) -> Result<bool, InventoryServiceError> {
        let session = self.session_of(uuid, id)?;
        let players = self.players.clone();
        let (batch, granted) = self
            .change_with_result(session, None, move |inv, catalog| {
                if !players.is_alive(uuid, id)? || players.dimension_of(uuid)? != Some(dim) {
                    return Ok(false);
                }
                let mut remaining = amount;
                let equipment = [36 + usize::from(inv.selected()), 45, 5, 6, 7, 8];
                for i in equipment {
                    if remaining == 0 {
                        break;
                    }
                    let Some(stack) = inv.slots()[i].as_ref() else {
                        continue;
                    };
                    let Some(zerqon_inventory::ComponentValue::Enchantments(levels)) = catalog
                        .component_id("minecraft:enchantments")
                        .and_then(|id| stack.patch().added().get(&id))
                    else {
                        continue;
                    };
                    if !levels.contains_key("minecraft:mending") {
                        continue;
                    }
                    let Some(component) = catalog.component_id("minecraft:damage") else {
                        continue;
                    };
                    let Some(zerqon_inventory::ComponentValue::Damage(damage)) =
                        stack.patch().added().get(&component)
                    else {
                        continue;
                    };
                    let repair = remaining.saturating_mul(2).min(*damage);
                    if repair == 0 {
                        continue;
                    }
                    let mut patch = stack.patch().added().clone();
                    if repair == *damage {
                        patch.remove(&component);
                    } else {
                        patch.insert(
                            component,
                            zerqon_inventory::ComponentValue::Damage(*damage - repair),
                        );
                    }
                    let replacement = ItemStack::new(
                        stack.item(),
                        stack.count(),
                        ValidatedPatch::new(patch, stack.patch().removed().clone(), catalog)?,
                    )?;
                    inv.set_slot(catalog, i as i16, Some(replacement))?;
                    remaining -= repair / 2;
                }
                inv.0.record.experience = inv
                    .0
                    .record
                    .experience
                    .saturating_add(remaining)
                    .min(i32::MAX as u32);
                Ok(true)
            })
            .await?;
        if granted {
            self.players.dispatch_batches(vec![(uuid, id, batch)])?;
        }
        Ok(granted)
    }
}

impl InventoryHandle {
    pub(crate) async fn consume_throwable(
        &self,
        hand: Hand,
        expected: ItemStack,
        revision: u64,
    ) -> Result<bool, InventoryServiceError> {
        let (uuid, id) = (self.session.uuid, self.session.id);
        let players = Arc::clone(&self.service.players);
        let (batch, launched) = self
            .service
            .change_with_result(Arc::clone(&self.session), None, move |inv, catalog| {
                let slot = match hand {
                    Hand::Main => 36 + usize::from(inv.selected()),
                    Hand::Off => 45,
                };
                if inv.0.record.menu.is_some()
                    || inv.slots()[slot].as_ref() != Some(&expected)
                    || crate::players::throwables::Kind::from_key(
                        &catalog.item(expected.item())?.key,
                    )
                    .is_none()
                    || !players
                        .throw_source(uuid, id)?
                        .is_some_and(|s| s.revision == revision)
                {
                    return Ok(false);
                }
                if inv.0.record.game_mode == GameMode::Survival {
                    let remaining = if expected.count() > 1 {
                        Some(expected.with_count(expected.count() - 1)?)
                    } else {
                        None
                    };
                    inv.set_slot(catalog, slot as i16, remaining)?;
                }
                Ok(true)
            })
            .await?;
        self.service
            .players
            .dispatch_batches(vec![(uuid, id, batch)])?;
        Ok(launched)
    }
}
