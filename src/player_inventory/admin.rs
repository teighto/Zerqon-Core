use super::*;

impl InventoryService {
    pub(crate) fn default_mode(&self) -> GameMode {
        self.store.default_mode()
    }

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

    /// Takes away up to `limit` items that match. Looking and taking are one
    /// step, so nothing can move in between.
    pub(crate) async fn take_matching(
        self: &Arc<Self>,
        uuid: Uuid,
        id: i32,
        limit: Option<u32>,
        matches: impl Fn(&zerqon_inventory::ItemStack) -> bool + Send + 'static,
    ) -> Result<usize, InventoryServiceError> {
        let session = self.session_of(uuid, id)?;
        let (batch, count) = self
            .change_with_result(session, None, move |inventory, catalog| {
                take_owned(&mut inventory.0.record, catalog, limit, matches)
            })
            .await?;
        self.players.dispatch_batches(vec![(uuid, id, batch)])?;
        Ok(count)
    }
}

/// The hotbar, the backpack, the other hand, the armor and the crafting grid.
fn owned_slots() -> impl Iterator<Item = usize> {
    (36..=44)
        .chain(9..=35)
        .chain([45])
        .chain(5..=8)
        .chain(1..=4)
}

fn take_owned(
    record: &mut PlayerRecord,
    catalog: &ItemCatalog,
    limit: Option<u32>,
    matches: impl Fn(&zerqon_inventory::ItemStack) -> bool,
) -> Result<usize, InventoryServiceError> {
    // A limit of zero only counts.
    let dry = limit == Some(0);
    let mut left = limit.filter(|limit| *limit > 0).unwrap_or(u32::MAX);
    let mut taken = 0;
    let mut take = |slot: &zerqon_inventory::Slot| -> Result<Option<zerqon_inventory::Slot>, InventoryServiceError> {
        let Some(stack) = slot.as_ref().filter(|stack| left > 0 && matches(stack)) else {
            return Ok(None);
        };
        let part = u32::from(stack.count()).min(left);
        left -= part;
        taken += part as usize;
        Ok(match stack.count() - part as u8 {
            _ if dry => None,
            0 => Some(None),
            rest => Some(Some(stack.with_count(rest)?)),
        })
    };
    let inventory = &mut record.inventory;
    for slot in owned_slots() {
        if let Some(rest) = take(&inventory.slots()[slot])? {
            inventory.set_slot(catalog, slot as i16, rest)?;
            if slot < 5 {
                inventory.set_slot(catalog, 0, None)?;
            }
        }
    }
    if let Some(rest) = take(inventory.cursor())? {
        inventory.set_cursor(catalog, rest)?;
    }
    let mut table = false;
    for slot in &mut record.table {
        if let Some(rest) = take(slot)? {
            *slot = rest;
            table = true;
        }
    }
    inventory.advance_state_id();
    if table {
        forget_preview(record);
    }
    Ok(taken)
}

/// What the open menu offered no longer has its ingredients.
fn forget_preview(record: &mut PlayerRecord) {
    if let Some(menu) = &mut record.menu {
        if let crate::menus::MenuKind::Stonecutter { selected, .. } = &mut menu.kind {
            *selected = None;
        }
        menu.view = Default::default();
        menu.offer = None;
        menu.offer_host = None;
        menu.rename = None;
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
    forget_preview(record);
    Ok(count)
}
