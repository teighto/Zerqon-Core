use super::*;
use crate::StonecuttingBook;

impl PlayerInventory {
    /// Only the input belongs to the player. Derive the result on each take,
    /// including every repetition of a shift click, from that same input.
    pub fn click_stonecutter(
        &mut self,
        menu: MenuSlots<'_>,
        catalog: &ItemCatalog,
        request: &ClickRequest,
        policy: InventoryPolicy,
        recipes: &StonecuttingBook,
        selected: &mut Option<usize>,
    ) -> Result<InventoryEffects, InventoryError> {
        if menu.layout != MenuLayout::Stonecutter {
            return Err(InventoryError::WrongContainer);
        }
        if !policy.can_interact {
            return Err(InventoryError::InteractionDenied);
        }
        if request.state_id != i32::from(self.state_id) {
            return Err(InventoryError::InvalidStateId);
        }
        let mut next = self.project_menu(menu.contents, menu.layout, menu.view)?;
        next.validate_real_contents(catalog)?;
        validate_request(request, next.access)?;
        let mut drops = Vec::new();
        if request.slot == 1 {
            if next.drag.is_some() {
                return Err(InventoryError::InvalidDragSequence);
            }
            let output = recipes
                .output(&next.slots[0], *selected)
                .ok_or(InventoryError::InteractionDenied)?;
            let input = next.slots[0].clone();
            next.take_stonecut_result(catalog, output, request, policy, &mut drops)?;
            let count = |slot: &Slot| slot.as_ref().map_or(0, ItemStack::count);
            let times = count(&input) - count(&next.slots[0]);
            if let (Some(name), 1..) = (recipes.name(&input, *selected), times) {
                next.made.push(Made {
                    recipe: name.to_owned(),
                    special: false,
                    output: output.clone(),
                    times: u32::from(times),
                    used: input.into_iter().collect(),
                });
            }
        } else if request.mode == ClickMode::QuickMove
            && request.slot >= 2
            && next.drag.is_none()
            && recipes
                .output(&next.slots[request.slot as usize], Some(0))
                .is_some()
        {
            let source = request.slot as usize;
            let stack = next.slots[source]
                .clone()
                .ok_or(InventoryError::InteractionDenied)?;
            let remainder = next.insert_stack(catalog, &stack, &[0], &[0])?;
            next.slots[source] = quantity(&stack, remainder)?;
        } else {
            let mut local = request.clone();
            local.container_id = 0;
            drops = next.click(catalog, &local, policy)?.drops;
        }
        let mut candidate = self.clone();
        candidate.accept_menu(&next);
        if menu.contents[0].as_ref().map(ItemStack::item)
            != next.slots[0].as_ref().map(ItemStack::item)
        {
            *selected = None;
        }
        menu.contents[0] = next.slots[0].take();
        menu.view.drag = next.drag;
        Ok(self.commit(candidate, drops))
    }

    fn take_stonecut_result(
        &mut self,
        catalog: &ItemCatalog,
        output: &ItemStack,
        request: &ClickRequest,
        policy: InventoryPolicy,
        drops: &mut Vec<ItemStack>,
    ) -> Result<(), InventoryError> {
        catalog.validate_stack(output)?;
        let input = self.slots[0]
            .clone()
            .ok_or(InventoryError::InteractionDenied)?;
        let mut consumed = 1;
        match request.mode {
            ClickMode::Pickup => {
                let count = if let Some(cursor) = &self.cursor {
                    if !catalog.same_kind(cursor, output)? {
                        return Err(InventoryError::InteractionDenied);
                    }
                    cursor
                        .count()
                        .checked_add(output.count())
                        .ok_or(InventoryError::InteractionDenied)?
                } else {
                    output.count()
                };
                if count > catalog.effective_max_stack(output)? {
                    return Err(InventoryError::InteractionDenied);
                }
                self.cursor = Some(output.with_count(count)?);
            }
            ClickMode::QuickMove => {
                let destinations: [usize; 36] = std::array::from_fn(|i| self.access.end() - 1 - i);
                let maximum = catalog.effective_max_stack(output)?;
                let mut room = 0_u16;
                for index in destinations {
                    room += u16::from(match &self.slots[index] {
                        None => maximum,
                        Some(stack) if catalog.same_kind(stack, output)? => {
                            maximum.saturating_sub(stack.count())
                        }
                        Some(_) => 0,
                    });
                }
                // Reserve whole recipes. One free space cannot accept a pair of slabs.
                consumed = (room / u16::from(output.count())).min(u16::from(input.count())) as u8;
                for _ in 0..consumed {
                    if self.insert_stack(catalog, output, &destinations, &destinations)? != 0 {
                        return Err(InventoryError::InteractionDenied);
                    }
                }
            }
            ClickMode::Swap => {
                let destination = if request.button == 40 {
                    self.access.offhand()
                } else {
                    self.access.hotbar() + request.button as usize
                };
                if self.slots[destination].is_some() {
                    return Err(InventoryError::InteractionDenied);
                }
                self.slots[destination] = Some(output.clone());
            }
            ClickMode::Throw if self.cursor.is_none() => drop_stack(output.clone(), policy, drops)?,
            _ => return Err(InventoryError::InvalidButton),
        }
        self.slots[0] = quantity(&input, input.count() - consumed)?;
        Ok(())
    }
}
