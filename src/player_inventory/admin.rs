use super::*;

impl InventoryService {
    pub(crate) fn set_default_mode(&self, mode: GameMode) {
        self.store.set_default_mode(mode);
    }

    pub(crate) async fn clear_player(
        self: &Arc<Self>,
        uuid: Uuid,
        id: i32,
    ) -> Result<usize, InventoryServiceError> {
        let session = self.session_of(uuid, id)?;
        let (batch, count) = self
            .change_with_result(session, None, |inventory, catalog| {
                clear_owned(&mut inventory.0.record, catalog)
            })
            .await?;
        self.players.dispatch_batches(vec![(uuid, id, batch)])?;
        Ok(count)
    }
}

fn clear_owned(
    record: &mut PlayerRecord,
    catalog: &ItemCatalog,
) -> Result<usize, InventoryServiceError> {
    // Slot 0 and the anvil preview are virtual. The table inputs and cursor
    // belong to the player. Storage menu contents belong to the world.
    let inventory = &mut record.inventory;
    let count = inventory.slots()[1..]
        .iter()
        .chain(&record.table)
        .chain(std::iter::once(inventory.cursor()))
        .flatten()
        .map(|stack| usize::from(stack.count()))
        .sum();
    if count == 0 {
        return Ok(0);
    }
    for slot in 0..inventory.slots().len() {
        inventory.set_slot(catalog, slot as i16, None)?;
    }
    inventory.set_cursor(catalog, None)?;
    inventory.advance_state_id();
    record.table.fill(None);
    if let Some(menu) = &mut record.menu {
        if let crate::menus::MenuKind::Stonecutter { selected, .. } = &mut menu.kind {
            *selected = None;
        }
        menu.view = Default::default();
        menu.offer = None;
        menu.offer_host = None;
        menu.rename = None;
    }
    Ok(count)
}
