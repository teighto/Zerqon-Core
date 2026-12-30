use super::*;
use crate::{Market, Workstation, WorkstationBook};

impl PlayerInventory {
    /// Brewing slots are owned by the world, not the player. Keep only the
    /// projected five slots and transfer them back after a validated click.
    pub fn click_brewing(
        &mut self,
        menu: MenuSlots<'_>,
        catalog: &ItemCatalog,
        request: &ClickRequest,
        policy: InventoryPolicy,
        book: &crate::BrewingBook,
    ) -> Result<InventoryEffects, InventoryError> {
        if menu.layout != MenuLayout::Brewing {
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
        if request.mode == ClickMode::QuickMove && next.drag.is_none() {
            let source = interactive_index(request.slot, next.access)?;
            if let Some(stack) = next.slots[source].clone() {
                if source >= 5 && book.accepts(catalog, 0, &stack) {
                    if let Some(index) = next.slots[..3].iter().position(Option::is_none) {
                        next.slots[index] = Some(stack.with_count(1)?);
                        next.slots[source] = quantity(&stack, stack.count() - 1)?;
                    }
                } else {
                    let destinations: Vec<_> = if source < 5 {
                        (next.access.main()..next.access.end()).rev().collect()
                    } else if book.accepts(catalog, 4, &stack)
                        && next.slots[4].as_ref().is_none_or(|fuel| fuel.count() < 64)
                    {
                        vec![4]
                    } else if book.accepts(catalog, 3, &stack) {
                        vec![3]
                    } else if source < next.access.hotbar() {
                        (next.access.hotbar()..next.access.end()).collect()
                    } else {
                        (next.access.main()..next.access.hotbar()).collect()
                    };
                    let remaining =
                        next.insert_stack(catalog, &stack, &destinations, &destinations)?;
                    next.slots[source] = quantity(&stack, remaining)?;
                }
            }
        } else {
            let mut local = request.clone();
            local.container_id = 0;
            drops = next.click(catalog, &local, policy)?.drops;
        }
        for (index, slot) in next.slots[..5].iter().enumerate() {
            if let Some(stack) = slot
                && (index < 3 && stack.count() != 1
                    || !book.accepts(catalog, index, stack) && *slot != menu.contents[index])
            {
                return Err(InventoryError::InteractionDenied);
            }
        }
        let mut candidate = self.clone();
        candidate.accept_menu(&next);
        menu.contents.clone_from_slice(&next.slots[..5]);
        menu.view.drag = next.drag;
        Ok(self.commit(candidate, drops))
    }

    /// Validate every proposed input after applying the click to a private
    /// projection. Result clicks never see a client-supplied stack.
    #[allow(clippy::too_many_arguments)]
    pub fn click_workstation(
        &mut self,
        menu: MenuSlots<'_>,
        catalog: &ItemCatalog,
        request: &ClickRequest,
        policy: InventoryPolicy,
        recipes: &WorkstationBook,
        selected: &mut Option<usize>,
        market: Option<&mut Market>,
    ) -> Result<(InventoryEffects, u32), InventoryError> {
        let MenuLayout::Workstation(kind) = menu.layout else {
            return Err(InventoryError::WrongContainer);
        };
        if !policy.can_interact {
            return Err(InventoryError::InteractionDenied);
        }
        if request.state_id != i32::from(self.state_id) {
            return Err(InventoryError::InvalidStateId);
        }
        // The goods change only together with the inventory.
        let mut trading = match (kind, &market) {
            (Workstation::Merchant, Some(market)) => Some(Market::clone(market)),
            (Workstation::Merchant, None) => return Err(InventoryError::WrongContainer),
            _ => None,
        };
        let mut next = self.project_menu(menu.contents, menu.layout, menu.view)?;
        next.validate_real_contents(catalog)?;
        validate_request(request, next.access)?;
        let input_count = kind.inputs();
        let mut drops = Vec::new();
        let mut reward = 0_u32;
        let mut made: Option<Made> = None;
        if kind.has_result() && request.slot == input_count as i16 {
            if next.drag.is_some() {
                return Err(InventoryError::InvalidDragSequence);
            }
            // Shift-click can repeat only whole recipes and must stop as soon
            // as any ingredient runs out or the output no longer fits.
            for attempt in 0..99 {
                let laid = &next.slots[..input_count];
                let result = match &trading {
                    Some(market) => market.result(catalog, laid)?.map(|item| (item, 0)),
                    None => recipes.result(catalog, kind, laid, *selected)?,
                };
                let Some((output, xp)) = result else {
                    if attempt == 0 {
                        return Err(InventoryError::InteractionDenied);
                    }
                    break;
                };
                let recipe = recipes.smithing_recipe(&next.slots[..input_count]);
                let proof = recipe
                    .filter(|_| kind == Workstation::Smithing)
                    .map(|name| Made {
                        recipe: name.to_owned(),
                        special: false,
                        output: output.clone(),
                        times: 1,
                        used: next.slots[..input_count]
                            .iter()
                            .flatten()
                            .cloned()
                            .collect(),
                    });
                match request.mode {
                    ClickMode::Pickup => {
                        let count = if let Some(cursor) = &next.cursor {
                            if !catalog.same_kind(cursor, &output)? {
                                return Err(InventoryError::InteractionDenied);
                            }
                            cursor
                                .count()
                                .checked_add(output.count())
                                .ok_or(InventoryError::InteractionDenied)?
                        } else {
                            output.count()
                        };
                        if count > catalog.effective_max_stack(&output)? {
                            return Err(InventoryError::InteractionDenied);
                        }
                        next.cursor = Some(output.with_count(count)?);
                    }
                    ClickMode::QuickMove => {
                        let destinations: [usize; 36] =
                            std::array::from_fn(|i| next.access.end() - 1 - i);
                        let mut trial = next.clone();
                        if trial.insert_stack(catalog, &output, &destinations, &destinations)? != 0
                        {
                            if attempt == 0 {
                                return Err(InventoryError::InteractionDenied);
                            }
                            break;
                        }
                        next = trial;
                    }
                    ClickMode::Swap => {
                        let target = if request.button == 40 {
                            next.access.offhand()
                        } else {
                            next.access.hotbar() + request.button as usize
                        };
                        if next.slots[target].is_some() {
                            return Err(InventoryError::InteractionDenied);
                        }
                        next.slots[target] = Some(output);
                    }
                    ClickMode::Throw if next.cursor.is_none() => {
                        drop_stack(output, policy, &mut drops)?
                    }
                    _ => return Err(InventoryError::InvalidButton),
                }
                if let Some(market) = &mut trading {
                    market.pay(catalog, &mut next.slots[..input_count])?;
                }
                for (index, slot) in next.slots[..input_count].iter_mut().enumerate() {
                    if trading.is_some() {
                        break;
                    }
                    // Banner patterns are tools. Smithing templates are consumed.
                    if kind == Workstation::Loom && index == 2 {
                        continue;
                    }
                    if let Some(item) = slot.take() {
                        *slot = quantity(&item, item.count() - 1)?;
                    }
                }
                match (&mut made, proof) {
                    (Some(made), Some(_)) => made.times += 1,
                    (_, proof) => made = proof,
                }
                reward = reward.saturating_add(xp);
                if request.mode != ClickMode::QuickMove {
                    break;
                }
            }
        } else if request.mode == ClickMode::QuickMove && next.drag.is_none() {
            let source = interactive_index(request.slot, next.access)?;
            if let Some(stack) = next.slots[source].clone() {
                let mut destinations = Vec::new();
                if source < input_count {
                    destinations.extend((next.access.main()..next.access.end()).rev());
                } else {
                    // Only a single item goes to the beacon by itself.
                    // Payment goes to a trader by choosing a line.
                    let stays = kind == Workstation::Merchant
                        || kind == Workstation::Beacon
                            && (stack.count() != 1 || next.slots[0].is_some());
                    for index in (0..input_count).filter(|_| !stays) {
                        if recipes.accepts(catalog, kind, index, &stack)? {
                            destinations.push(index);
                        }
                    }
                    if destinations.is_empty() {
                        if source < next.access.hotbar() {
                            destinations.extend(next.access.hotbar()..next.access.end());
                        } else {
                            destinations.extend(next.access.main()..next.access.hotbar());
                        }
                    }
                }
                let remaining = if kind == Workstation::Enchanting && destinations.as_slice() == [0]
                {
                    if next.slots[0].is_none() {
                        next.slots[0] = Some(stack.with_count(1)?);
                        stack.count() - 1
                    } else {
                        stack.count()
                    }
                } else {
                    next.insert_stack(catalog, &stack, &destinations, &destinations)?
                };
                next.slots[source] = quantity(&stack, remaining)?;
            }
        } else {
            let mut local = request.clone();
            local.container_id = 0;
            drops = next.click(catalog, &local, policy)?.drops;
        }
        for (index, slot) in next.slots[..input_count].iter().enumerate() {
            if let Some(stack) = slot
                && (!recipes.accepts(catalog, kind, index, stack)?
                    || stack.count() > slot_limit(catalog, next.access, index, stack)?)
            {
                return Err(InventoryError::InteractionDenied);
            }
        }
        if kind == Workstation::Loom {
            let options = recipes.loom_options(catalog, &next.slots[..input_count])?;
            if options == 1 {
                *selected = Some(0);
            } else if menu.contents[2] != next.slots[2]
                || selected.is_some_and(|index| index >= options)
            {
                *selected = None;
            }
        }
        let mut candidate = self.clone();
        candidate.accept_menu(&next);
        candidate.made.extend(made);
        menu.contents.clone_from_slice(&next.slots[..input_count]);
        menu.view.drag = next.drag;
        if let (Some(market), Some(trading)) = (market, trading) {
            *market = trading;
        }
        Ok((self.commit(candidate, drops), reward))
    }

    /// Chooses a line of a trade window and lays down what it asks for.
    pub fn choose_deal(
        &mut self,
        menu: MenuSlots<'_>,
        catalog: &ItemCatalog,
        policy: InventoryPolicy,
        market: &mut Market,
        index: usize,
    ) -> Result<InventoryEffects, InventoryError> {
        if menu.layout != MenuLayout::Workstation(Workstation::Merchant) {
            return Err(InventoryError::WrongContainer);
        }
        if !policy.can_interact {
            return Err(InventoryError::InteractionDenied);
        }
        let mut next = self.project_menu(menu.contents, menu.layout, menu.view)?;
        next.validate_real_contents(catalog)?;
        let wishes = market.wishes(index).ok_or(InventoryError::InvalidButton)?;
        let own = next.access.main()..next.access.end();
        let mut cleared = true;
        for slot in 0..2 {
            if let Some(stack) = next.slots[slot].clone() {
                let back: Vec<_> = own.clone().rev().collect();
                let left = next.insert_stack(catalog, &stack, &back, &back)?;
                next.slots[slot] = quantity(&stack, left)?;
                cleared &= left == 0;
                if left != 0 {
                    break;
                }
            }
        }
        for (slot, wish) in wishes.into_iter().enumerate().filter(|_| cleared) {
            let Some(wish) = wish else {
                continue;
            };
            for source in own.clone() {
                let Some(stack) = next.slots[source].clone().filter(|stack| {
                    crate::market::fits(wish, stack)
                        && next.slots[slot]
                            .as_ref()
                            .is_none_or(|laid| laid.same_kind(stack))
                }) else {
                    continue;
                };
                let laid = next.slots[slot].as_ref().map_or(0, ItemStack::count);
                let most = catalog.effective_max_stack(&stack)?;
                let moved = stack.count().min(most.saturating_sub(laid));
                next.slots[slot] = quantity(&stack, laid + moved)?;
                next.slots[source] = quantity(&stack, stack.count() - moved)?;
                if laid + moved >= most {
                    break;
                }
            }
        }
        market.hint = index;
        let mut candidate = self.clone();
        candidate.accept_menu(&next);
        menu.contents.clone_from_slice(&next.slots[..2]);
        menu.view.drag = next.drag;
        Ok(self.commit(candidate, Vec::new()))
    }
}
