use crate::{
    ClickMode, ClickRequest, CraftingMatch, CraftingRecipes, CraftingRemainders,
    CreativeSlotRequest, ItemCatalog, ItemError, ItemStack, Slot,
};
use std::{
    collections::{BTreeMap, BTreeSet},
    sync::Arc,
};

mod bundle;
mod placing;
mod stonecutter;
mod workstation;
pub use bundle::Rustle;
pub use placing::Placing;

pub const MENU_SLOT_COUNT: usize = 46;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct InventoryPolicy {
    pub creative: bool,
    pub can_interact: bool,
    pub allow_drops: bool,
}

impl Default for InventoryPolicy {
    fn default() -> Self {
        Self {
            creative: false,
            can_interact: true,
            allow_drops: false,
        }
    }
}

#[derive(Debug, thiserror::Error)]
pub enum InventoryError {
    #[error("inventory interaction is denied")]
    InteractionDenied,
    #[error("creative inventory action requires creative mode")]
    CreativeRequired,
    #[error("wrong inventory container")]
    WrongContainer,
    #[error("invalid inventory state ID")]
    InvalidStateId,
    #[error("invalid inventory slot: {0}")]
    InvalidSlot(i16),
    #[error("slot behavior is not supported by this menu: {0}")]
    UnsupportedSlot(i16),
    #[error("invalid button for inventory action")]
    InvalidButton,
    #[error("invalid quick-craft sequence")]
    InvalidDragSequence,
    #[error("item dropping is unavailable")]
    DroppingUnavailable,
    #[error("invalid changed-slot prediction")]
    InvalidPrediction,
    #[error("crafting repetition exceeded its bounded input budget")]
    CraftingLimit,
    #[error(transparent)]
    Item(#[from] ItemError),
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct InventoryEffects {
    pub changed_slots: Vec<(i16, Slot)>,
    pub cursor: Slot,
    pub state_id: u16,
    pub drops: Vec<ItemStack>,
    pub force_full_sync: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PickupResult {
    pub inserted: u8,
    pub discarded: u8,
    pub remainder: Slot,
    pub effects: Option<InventoryEffects>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct DragState {
    kind: u8,
    slots: BTreeSet<usize>,
}

const BOX_SLOTS: usize = 27;
const CRAFTER_SLOTS: usize = 9;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum SlotAccess {
    Brewing,
    Workstation(crate::Workstation),
    Anvil,
    Stonecutter,
    Generic,
    PersonalCrafting,
    Container { top: usize, crafting: bool },
    ShulkerBox,
    Crafter(u16),
    Cooking,
}

impl SlotAccess {
    fn crafting(self) -> bool {
        matches!(
            self,
            Self::PersonalCrafting | Self::Container { crafting: true, .. }
        )
    }
    fn result(self, index: usize) -> bool {
        (index == 0 && self.crafting())
            || matches!(self, Self::Workstation(kind) if kind.has_result() && index == kind.inputs())
            || (self == Self::Stonecutter && index == 1)
            || (matches!(self, Self::Cooking | Self::Anvil) && index == 2)
    }
    fn end(self) -> usize {
        match self {
            Self::Workstation(kind) => kind.top() + 36,
            Self::Brewing => 41,
            Self::Container { top, .. } => top + 36,
            Self::ShulkerBox => BOX_SLOTS + 36,
            Self::Crafter(_) => CRAFTER_SLOTS + 36,
            Self::Stonecutter => 38,
            Self::Cooking | Self::Anvil => 39,
            _ => MENU_SLOT_COUNT,
        }
    }
    fn main(self) -> usize {
        match self {
            Self::Workstation(kind) => kind.top(),
            Self::Brewing => 5,
            Self::Container { top, .. } => top,
            Self::ShulkerBox => BOX_SLOTS,
            Self::Crafter(_) => CRAFTER_SLOTS,
            Self::Stonecutter => 2,
            Self::Cooking | Self::Anvil => 3,
            _ => 9,
        }
    }
    fn hotbar(self) -> usize {
        self.main() + 27
    }
    fn offhand(self) -> usize {
        match self {
            Self::Workstation(_) | Self::Brewing => self.end(),
            Self::Container { .. }
            | Self::ShulkerBox
            | Self::Crafter(_)
            | Self::Cooking
            | Self::Anvil
            | Self::Stonecutter => self.end(),
            _ => 45,
        }
    }
    fn grid(self) -> usize {
        if matches!(self, Self::Container { crafting: true, .. }) {
            3
        } else {
            2
        }
    }
    fn writable(self, index: usize) -> bool {
        index < self.end()
            && match self {
                Self::Workstation(kind) => !kind.has_result() || index != kind.inputs(),
                Self::Brewing => true,
                Self::Generic => index >= 9,
                Self::PersonalCrafting => index >= 1,
                Self::Container { crafting, .. } => !crafting || index != 0,
                Self::Cooking | Self::ShulkerBox | Self::Crafter(_) => true,
                Self::Anvil => index != 2,
                Self::Stonecutter => index != 1,
            }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum MenuLayout {
    Brewing,
    Workstation(crate::Workstation),
    Anvil,
    Stonecutter,
    Storage,
    /// Takes everything but other shulker boxes.
    ShulkerBox,
    /// The bits of closed slots, which take nothing.
    Crafter(u16),
    Crafting,
    Cooking,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct MenuViewState {
    drag: Option<DragState>,
}

pub struct MenuSlots<'a> {
    pub contents: &'a mut [Slot],
    pub view: &'a mut MenuViewState,
    pub layout: MenuLayout,
}

#[derive(Clone, Copy)]
enum ReturnSource {
    Remainder,
    Closing,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PlayerInventory {
    slots: Vec<Slot>,
    cursor: Slot,
    selected: u8,
    state_id: u16,
    drag: Option<DragState>,
    /// The menu slot of a bundle and the item chosen in it.
    chosen: Option<(usize, usize)>,
    rustle: Option<Rustle>,
    /// Without it every recipe can be used.
    unlocked: Option<Arc<BTreeSet<String>>>,
    made: Vec<Made>,
    access: SlotAccess,
}

/// What a player took from a crafting grid or a working station.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Made {
    pub recipe: String,
    /// Whether the recipe has no page in the recipe book.
    pub special: bool,
    pub output: ItemStack,
    /// How often it was made.
    pub times: u32,
    pub used: Vec<ItemStack>,
}

impl Default for PlayerInventory {
    fn default() -> Self {
        Self {
            slots: vec![None; MENU_SLOT_COUNT],
            cursor: None,
            selected: 0,
            state_id: 0,
            drag: None,
            chosen: None,
            rustle: None,
            unlocked: None,
            made: Vec::new(),
            access: SlotAccess::Generic,
        }
    }
}

impl PlayerInventory {
    fn project_menu(
        &self,
        contents: &[Slot],
        layout: MenuLayout,
        view: &MenuViewState,
    ) -> Result<Self, InventoryError> {
        if self.slots.len() != MENU_SLOT_COUNT || self.access != SlotAccess::Generic {
            return Err(InventoryError::WrongContainer);
        }
        let crafting = layout == MenuLayout::Crafting;
        let anvil = layout == MenuLayout::Anvil;
        let stonecutter = layout == MenuLayout::Stonecutter;
        let workstation = matches!(layout, MenuLayout::Workstation(kind) if kind.has_result());
        if (crafting && contents.len() != 9)
            || matches!(layout, MenuLayout::Workstation(kind) if contents.len() != kind.inputs())
            || (anvil && contents.len() != 2)
            || (stonecutter && contents.len() != 1)
            || (layout == MenuLayout::Cooking && contents.len() != 3)
            || (layout == MenuLayout::Brewing && contents.len() != 5)
            || (layout == MenuLayout::ShulkerBox && contents.len() != BOX_SLOTS)
            || (matches!(layout, MenuLayout::Crafter(_)) && contents.len() != CRAFTER_SLOTS)
            || (layout == MenuLayout::Storage
                && contents.len() != 5
                && (!(9..=54).contains(&contents.len()) || !contents.len().is_multiple_of(9)))
        {
            return Err(InventoryError::WrongContainer);
        }
        let top = contents.len() + usize::from(crafting || anvil || stonecutter || workstation);
        let mut slots = Vec::with_capacity(top + 37);
        if crafting {
            slots.push(None);
        }
        slots.extend_from_slice(contents);
        if anvil || stonecutter || workstation {
            slots.push(None);
        }
        slots.extend_from_slice(&self.slots[9..45]);
        slots.push(self.slots[45].clone());
        Ok(Self {
            slots,
            cursor: self.cursor.clone(),
            selected: self.selected,
            state_id: self.state_id,
            drag: view.drag.clone(),
            chosen: self.chosen,
            rustle: None,
            unlocked: self.unlocked.clone(),
            made: Vec::new(),
            access: if let MenuLayout::Workstation(kind) = layout {
                SlotAccess::Workstation(kind)
            } else if layout == MenuLayout::Brewing {
                SlotAccess::Brewing
            } else if anvil {
                SlotAccess::Anvil
            } else if stonecutter {
                SlotAccess::Stonecutter
            } else if layout == MenuLayout::Cooking {
                SlotAccess::Cooking
            } else if layout == MenuLayout::ShulkerBox {
                SlotAccess::ShulkerBox
            } else if let MenuLayout::Crafter(closed) = layout {
                SlotAccess::Crafter(closed)
            } else {
                SlotAccess::Container { top, crafting }
            },
        })
    }

    fn accept_menu(&mut self, projected: &Self) {
        let start = projected.access.main();
        self.slots[9..45].clone_from_slice(&projected.slots[start..start + 36]);
        self.slots[45] = projected.slots[projected.access.offhand()].clone();
        self.cursor = projected.cursor.clone();
        self.drag = None;
        self.chosen = projected.chosen;
        self.rustle = projected.rustle;
        self.made.extend(projected.made.iter().cloned());
    }

    pub fn menu_contents(
        &self,
        contents: &[Slot],
        layout: MenuLayout,
        catalog: &ItemCatalog,
        recipes: &CraftingRecipes,
    ) -> Result<Vec<Slot>, InventoryError> {
        let mut projected = self.project_menu(contents, layout, &MenuViewState::default())?;
        projected.validate_real_contents(catalog)?;
        if layout == MenuLayout::Crafting {
            projected.update_crafting(catalog, recipes)?;
        }
        let mut slots = projected.slots[..projected.access.end()].to_vec();
        if matches!(layout, MenuLayout::Crafter(_)) {
            let found = recipes.find_match_grid(contents, 3, catalog)?;
            slots.push(found.map(|found| found.output));
        }
        Ok(slots)
    }

    pub fn click_menu(
        &mut self,
        menu: MenuSlots<'_>,
        catalog: &ItemCatalog,
        request: &ClickRequest,
        policy: InventoryPolicy,
        recipes: &CraftingRecipes,
        remainders: &CraftingRemainders,
    ) -> Result<InventoryEffects, InventoryError> {
        if matches!(
            menu.layout,
            MenuLayout::Anvil
                | MenuLayout::Stonecutter
                | MenuLayout::Workstation(_)
                | MenuLayout::Brewing
        ) {
            return Err(InventoryError::WrongContainer);
        }
        let MenuSlots {
            contents,
            view,
            layout,
        } = menu;
        let mut projected = self.project_menu(contents, layout, view)?;
        let mut request = request.clone();
        request.container_id = 0;
        let effects = if layout == MenuLayout::Crafting {
            projected.click_with_crafting(catalog, &request, policy, recipes, remainders)?
        } else if layout == MenuLayout::Cooking && request.mode == ClickMode::QuickMove {
            if !policy.can_interact {
                return Err(InventoryError::InteractionDenied);
            }
            validate_request(&request, SlotAccess::Cooking)?;
            if !(0..=32767).contains(&request.state_id) {
                return Err(InventoryError::InvalidStateId);
            }
            let mut next = projected.clone();
            if next.drag.take().is_none() {
                next.quick_move_cooking(catalog, request.slot, recipes)?;
            }
            projected.commit(next, Vec::new())
        } else {
            projected.click(catalog, &request, policy)?
        };
        let mut candidate = self.clone();
        candidate.accept_menu(&projected);
        let first = usize::from(layout == MenuLayout::Crafting);
        contents.clone_from_slice(&projected.slots[first..first + contents.len()]);
        view.drag = projected.drag.clone();
        self.commit(candidate, Vec::new());
        Ok(effects)
    }

    pub fn close_menu(
        &mut self,
        contents: &mut [Slot],
        view: &mut MenuViewState,
        layout: MenuLayout,
        catalog: &ItemCatalog,
        policy: InventoryPolicy,
    ) -> Result<InventoryEffects, InventoryError> {
        let mut projected = self.project_menu(contents, layout, view)?;
        let mut drops = if layout == MenuLayout::Crafting {
            projected.close_crafting(catalog, policy)?.drops
        } else {
            let mut drops = Vec::new();
            if matches!(
                layout,
                MenuLayout::Anvil | MenuLayout::Stonecutter | MenuLayout::Workstation(_)
            ) {
                for index in 0..contents.len() {
                    if let Some(input) = projected.slots[index].take() {
                        projected.return_to_inventory(
                            catalog,
                            input,
                            policy,
                            &mut drops,
                            ReturnSource::Closing,
                        )?;
                    }
                }
            }
            if let Some(cursor) = projected.cursor.take() {
                projected.return_to_inventory(
                    catalog,
                    cursor,
                    policy,
                    &mut drops,
                    ReturnSource::Closing,
                )?;
            }
            projected.drag = None;
            drops
        };
        let mut candidate = self.clone();
        candidate.accept_menu(&projected);
        drops.extend(candidate.close_crafting(catalog, policy)?.drops);
        let first = usize::from(layout == MenuLayout::Crafting);
        contents.clone_from_slice(&projected.slots[first..first + contents.len()]);
        view.drag = None;
        Ok(self.commit(candidate, drops))
    }

    /// Insert an existing world stack. The caller commits this inventory and
    /// the returned remainder together; Creative overflow is counted explicitly.
    pub fn insert_pickup(
        &mut self,
        catalog: &ItemCatalog,
        incoming: &ItemStack,
        policy: InventoryPolicy,
    ) -> Result<PickupResult, InventoryError> {
        if !policy.can_interact {
            return Err(InventoryError::InteractionDenied);
        }
        self.validate_real_contents(catalog)?;
        catalog.validate_stack(incoming)?;
        let mut next = self.clone();
        let remaining = next.insert_player_stack(catalog, incoming)?;
        let inserted = incoming.count() - remaining;
        let discarded = if policy.creative { remaining } else { 0 };
        let remainder = quantity(incoming, remaining - discarded)?;
        let effects = (inserted != 0).then(|| self.commit(next, Vec::new()));
        Ok(PickupResult {
            inserted,
            discarded,
            remainder,
            effects,
        })
    }

    /// Remove one or all items from the selected hand for a server-owned drop.
    /// The cursor and any active menu drag are independent of this action.
    pub fn drop_selected(
        &mut self,
        catalog: &ItemCatalog,
        all: bool,
        policy: InventoryPolicy,
    ) -> Result<Option<InventoryEffects>, InventoryError> {
        if !policy.can_interact {
            return Err(InventoryError::InteractionDenied);
        }
        self.validate_real_contents(catalog)?;
        let Some(selected) = self.selected_stack() else {
            return Ok(None);
        };
        if !policy.allow_drops {
            return Err(InventoryError::DroppingUnavailable);
        }
        let amount = if all { selected.count() } else { 1 };
        let dropped = selected.with_count(amount)?;
        let mut next = self.clone();
        next.slots[36 + usize::from(self.selected)] =
            quantity(selected, selected.count() - amount)?;
        Ok(Some(self.commit(next, vec![dropped])))
    }

    /// Apply a personal-menu action atomically, deriving slot zero from real
    /// inputs before and after the action. Predictions never supply item value.
    /// A denied drop rolls back the entire action, including earlier batches.
    pub fn click_with_crafting(
        &mut self,
        catalog: &ItemCatalog,
        request: &ClickRequest,
        policy: InventoryPolicy,
        recipes: &CraftingRecipes,
        remainders: &CraftingRemainders,
    ) -> Result<InventoryEffects, InventoryError> {
        if !policy.can_interact {
            return Err(InventoryError::InteractionDenied);
        }
        if request.container_id != 0 {
            return Err(InventoryError::WrongContainer);
        }
        if !(0..=32767).contains(&request.state_id) {
            return Err(InventoryError::InvalidStateId);
        }
        let access = if matches!(
            self.access,
            SlotAccess::Container { .. } | SlotAccess::ShulkerBox | SlotAccess::Crafter(_)
        ) {
            self.access
        } else {
            SlotAccess::PersonalCrafting
        };
        validate_request(request, access)?;
        let mut next = self.clone();
        next.update_crafting(catalog, recipes)?;
        let mut drops = Vec::new();
        if request.mode != ClickMode::QuickCraft && next.drag.take().is_some() {
            return Ok(self.commit(next, drops));
        }
        match request.mode {
            ClickMode::QuickCraft => next.quick_craft(
                catalog,
                request.slot,
                request.button,
                policy,
                &mut drops,
                access,
            )?,
            ClickMode::PickupAll => {
                next.pickup_all(catalog, request.slot, request.button, access)?
            }
            ClickMode::Clone if !policy.creative => {}
            _ if request.slot == 0 => {
                next.craft_result_action(catalog, request, policy, recipes, remainders, &mut drops)?
            }
            ClickMode::Pickup => next.pickup(
                catalog,
                request.slot,
                request.button,
                policy,
                &mut drops,
                access,
            )?,
            ClickMode::QuickMove => next.quick_move(catalog, request.slot, access)?,
            ClickMode::Swap => next.swap(
                catalog,
                request.slot,
                request.button,
                access,
                policy,
                &mut drops,
            )?,
            ClickMode::Clone => next.clone_stack(catalog, request.slot, policy, access)?,
            ClickMode::Throw => {
                next.throw(request.slot, request.button, policy, &mut drops, access)?
            }
        }
        next.update_crafting(catalog, recipes)?;
        Ok(self.commit(next, drops))
    }

    /// Creative writes may target real menu slots, never the derived result.
    pub fn creative_set_with_crafting(
        &mut self,
        catalog: &ItemCatalog,
        request: &CreativeSlotRequest,
        policy: InventoryPolicy,
        recipes: &CraftingRecipes,
    ) -> Result<InventoryEffects, InventoryError> {
        let mut next = self.clone();
        let effects = next.creative_set(catalog, request, policy)?;
        next.update_crafting(catalog, recipes)?;
        Ok(self.commit(next, effects.drops))
    }

    /// Recompute the derived preview after trusted loading or input updates.
    pub fn refresh_crafting(
        &mut self,
        catalog: &ItemCatalog,
        recipes: &CraftingRecipes,
    ) -> Result<InventoryEffects, InventoryError> {
        let mut next = self.clone();
        next.update_crafting(catalog, recipes)?;
        Ok(self.commit(next, Vec::new()))
    }

    /// Return the cursor, then real crafting inputs, clearing the virtual result.
    /// Cleanup is allowed when ordinary interaction is denied. When a needed
    /// drop is forbidden, the original cursor, grid, preview and drag survive.
    pub fn close_crafting(
        &mut self,
        catalog: &ItemCatalog,
        policy: InventoryPolicy,
    ) -> Result<InventoryEffects, InventoryError> {
        let mut next = self.clone();
        next.validate_real_contents(catalog)?;
        let mut drops = Vec::new();
        if let Some(cursor) = next.cursor.take() {
            next.return_to_inventory(catalog, cursor, policy, &mut drops, ReturnSource::Closing)?;
        }
        for slot in 1..=self.access.grid().pow(2) {
            if let Some(input) = next.slots[slot].take() {
                next.return_to_inventory(
                    catalog,
                    input,
                    policy,
                    &mut drops,
                    ReturnSource::Closing,
                )?;
            }
        }
        next.slots[0] = None;
        next.drag = None;
        next.chosen = None;
        Ok(self.commit(next, drops))
    }

    fn validate_real_contents(&self, catalog: &ItemCatalog) -> Result<(), InventoryError> {
        for slot in self
            .slots
            .iter()
            .skip(usize::from(
                self.access.crafting() || self.access == SlotAccess::Generic,
            ))
            .chain(std::iter::once(&self.cursor))
        {
            validate_slot(catalog, slot)?;
        }
        Ok(())
    }

    fn crafting_grid(&self) -> Vec<Slot> {
        self.slots[1..=self.access.grid().pow(2)].to_vec()
    }

    fn update_crafting(
        &mut self,
        catalog: &ItemCatalog,
        recipes: &CraftingRecipes,
    ) -> Result<(), InventoryError> {
        self.validate_real_contents(catalog)?;
        self.slots[0] = self
            .craftable(catalog, recipes)?
            .map(|matched| matched.output);
        Ok(())
    }

    fn craftable(
        &self,
        catalog: &ItemCatalog,
        recipes: &CraftingRecipes,
    ) -> Result<Option<CraftingMatch>, InventoryError> {
        let found = recipes.find_match_grid(&self.crafting_grid(), self.access.grid(), catalog)?;
        Ok(found.filter(|found| {
            let known = self.unlocked.as_ref();
            found.special || known.is_none_or(|known| known.contains(&found.recipe_id))
        }))
    }

    /// Limits crafting to the recipes that a player has unlocked.
    pub fn limit_crafting(&mut self, unlocked: Option<Arc<BTreeSet<String>>>) {
        self.unlocked = unlocked;
    }

    /// Everything that was made since the last call.
    pub fn take_made(&mut self) -> Vec<Made> {
        std::mem::take(&mut self.made)
    }

    fn craft_result_action(
        &mut self,
        catalog: &ItemCatalog,
        request: &ClickRequest,
        policy: InventoryPolicy,
        recipes: &CraftingRecipes,
        remainders: &CraftingRemainders,
        drops: &mut Vec<ItemStack>,
    ) -> Result<(), InventoryError> {
        let Some(first) = self.craftable(catalog, recipes)? else {
            return Ok(());
        };
        if request.mode == ClickMode::Clone {
            if policy.creative && self.cursor.is_none() {
                self.cursor = Some(
                    first
                        .output
                        .with_count(catalog.effective_max_stack(&first.output)?)?,
                );
            }
            return Ok(());
        }
        let budget: usize = self.slots[1..=self.access.grid().pow(2)]
            .iter()
            .flatten()
            .map(|stack| usize::from(stack.count()))
            .sum();
        let repeating = request.mode == ClickMode::QuickMove
            || (request.mode == ClickMode::Throw && request.button == 1);
        let mut crafted = 0;
        let used: Vec<_> = self.crafting_grid().into_iter().flatten().collect();
        while let Some(matched) = self.craftable(catalog, recipes)? {
            if !catalog.same_kind(&first.output, &matched.output)? {
                break;
            }
            let mut leftover = None;
            match request.mode {
                ClickMode::Pickup => {
                    let count = if let Some(cursor) = &self.cursor {
                        if !catalog.same_kind(cursor, &matched.output)? {
                            break;
                        }
                        u16::from(cursor.count()) + u16::from(matched.output.count())
                    } else {
                        u16::from(matched.output.count())
                    };
                    if count > u16::from(catalog.effective_max_stack(&matched.output)?) {
                        break;
                    }
                    self.cursor = Some(matched.output.with_count(count as u8)?);
                }
                ClickMode::QuickMove => {
                    let indexes: Vec<_> = (self.access.main()..self.access.hotbar() + 9)
                        .rev()
                        .collect();
                    let remaining =
                        self.insert_stack(catalog, &matched.output, &indexes, &indexes)?;
                    if remaining == matched.output.count() {
                        break;
                    }
                    leftover = quantity(&matched.output, remaining)?;
                }
                ClickMode::Swap => {
                    let target = if request.button == 40 {
                        self.access.offhand()
                    } else {
                        self.access.hotbar() + request.button as usize
                    };
                    if self.slots[target].is_some() {
                        break;
                    }
                    self.slots[target] = Some(matched.output.clone());
                }
                ClickMode::Throw => {
                    if self.cursor.is_some() {
                        break;
                    }
                    leftover = Some(matched.output.clone());
                }
                _ => return Err(InventoryError::InvalidButton),
            }
            if crafted >= budget {
                return Err(InventoryError::CraftingLimit);
            }
            self.consume_recipe(catalog, &matched, remainders, policy, drops)?;
            if let Some(stack) = leftover {
                drop_stack(stack, policy, drops)?;
            }
            crafted += 1;
            if !repeating {
                break;
            }
        }
        if crafted > 0 {
            self.made.push(Made {
                recipe: first.recipe_id,
                special: first.special,
                output: first.output,
                times: crafted as u32,
                used,
            });
        }
        Ok(())
    }

    fn consume_recipe(
        &mut self,
        catalog: &ItemCatalog,
        matched: &CraftingMatch,
        remainders: &CraftingRemainders,
        policy: InventoryPolicy,
        drops: &mut Vec<ItemStack>,
    ) -> Result<(), InventoryError> {
        for &index in &matched.consumed_slots {
            let slot = index + 1;
            let input = self.slots[slot]
                .take()
                .ok_or(ItemError::Invalid("missing consumed crafting input"))?;
            self.slots[slot] = quantity(&input, input.count() - 1)?;
            let kept = matched.kept.get(&index);
            let Some(remainder) = kept.or_else(|| remainders.get(input.item())) else {
                continue;
            };
            catalog.validate_stack(remainder)?;
            match &self.slots[slot] {
                None => self.slots[slot] = Some(remainder.clone()),
                Some(left) if catalog.same_kind(left, remainder)? => {
                    let count = u16::from(left.count()) + u16::from(remainder.count());
                    if count > u16::from(catalog.effective_max_stack(left)?) {
                        return Err(ItemError::Invalid(
                            "crafting remainder exceeds input stack limit",
                        )
                        .into());
                    }
                    self.slots[slot] = Some(left.with_count(count as u8)?);
                }
                Some(_) => self.return_to_inventory(
                    catalog,
                    remainder.clone(),
                    policy,
                    drops,
                    ReturnSource::Remainder,
                )?,
            }
        }
        Ok(())
    }

    fn insert_stack(
        &mut self,
        catalog: &ItemCatalog,
        stack: &ItemStack,
        merge_indexes: &[usize],
        empty_indexes: &[usize],
    ) -> Result<u8, InventoryError> {
        catalog.validate_stack(stack)?;
        let maximum = catalog.effective_max_stack(stack)?;
        let mut remaining = stack.count();
        for &index in merge_indexes {
            if let Some(target) = &self.slots[index]
                && catalog.same_kind(target, stack)?
            {
                let amount = remaining.min(maximum.saturating_sub(target.count()));
                self.slots[index] = quantity(target, target.count() + amount)?;
                remaining -= amount;
                if remaining == 0 {
                    return Ok(0);
                }
            }
        }
        for &index in empty_indexes {
            if self.slots[index].is_none() {
                let amount = remaining.min(maximum);
                self.slots[index] = quantity(stack, amount)?;
                remaining -= amount;
                if remaining == 0 {
                    return Ok(0);
                }
            }
        }
        Ok(remaining)
    }

    fn return_to_inventory(
        &mut self,
        catalog: &ItemCatalog,
        stack: ItemStack,
        policy: InventoryPolicy,
        drops: &mut Vec<ItemStack>,
        source: ReturnSource,
    ) -> Result<(), InventoryError> {
        let remaining = self.insert_player_stack(catalog, &stack)?;
        if remaining != 0 {
            // Original Inventory.add discards unplaceable crafting remainders
            // in Creative. Menu removal uses placeItemBackInInventory instead,
            // which still drops its overflow even for Creative players.
            if policy.creative && matches!(source, ReturnSource::Remainder) {
                return Ok(());
            }
            drop_stack(stack.with_count(remaining)?, policy, drops)?;
        }
        Ok(())
    }

    fn insert_player_stack(
        &mut self,
        catalog: &ItemCatalog,
        stack: &ItemStack,
    ) -> Result<u8, InventoryError> {
        let selected = self.access.hotbar() + usize::from(self.selected);
        let main: [usize; 36] = std::array::from_fn(|index| {
            if index < 9 {
                self.access.hotbar() + index
            } else {
                self.access.main() + index - 9
            }
        });
        let mut merge = [0; 37];
        merge[0] = selected;
        merge[1] = self.access.offhand();
        for (destination, index) in merge[2..]
            .iter_mut()
            .zip(main.into_iter().filter(|index| *index != selected))
        {
            *destination = index;
        }
        self.insert_stack(catalog, stack, &merge, &main)
    }

    pub fn new() -> Self {
        Self::default()
    }
    pub fn slots(&self) -> &[Slot] {
        &self.slots
    }
    pub fn cursor(&self) -> &Slot {
        &self.cursor
    }
    pub fn selected(&self) -> u8 {
        self.selected
    }
    pub fn state_id(&self) -> u16 {
        self.state_id
    }
    /// Invalidate a published preview when its underlying data changes without a click.
    pub fn advance_state_id(&mut self) -> u16 {
        self.state_id = (self.state_id + 1) & 32767;
        self.state_id
    }
    pub fn selected_stack(&self) -> &Slot {
        &self.slots[36 + usize::from(self.selected)]
    }

    pub fn set_slot(
        &mut self,
        catalog: &ItemCatalog,
        index: i16,
        stack: Slot,
    ) -> Result<(), InventoryError> {
        let index = menu_index(index)?;
        validate_slot(catalog, &stack)?;
        self.slots[index] = stack;
        self.drag = None;
        Ok(())
    }

    pub fn set_cursor(&mut self, catalog: &ItemCatalog, stack: Slot) -> Result<(), InventoryError> {
        validate_slot(catalog, &stack)?;
        self.cursor = stack;
        self.drag = None;
        Ok(())
    }

    pub fn select_hotbar(&mut self, slot: i16) -> Result<(), InventoryError> {
        if !(0..=8).contains(&slot) {
            return Err(InventoryError::InvalidSlot(slot));
        }
        self.selected = slot as u8;
        Ok(())
    }

    pub fn creative_set(
        &mut self,
        catalog: &ItemCatalog,
        request: &CreativeSlotRequest,
        policy: InventoryPolicy,
    ) -> Result<InventoryEffects, InventoryError> {
        if !policy.can_interact {
            return Err(InventoryError::InteractionDenied);
        }
        if !policy.creative {
            return Err(InventoryError::CreativeRequired);
        }
        validate_slot(catalog, &request.stack)?;
        let mut next = self.clone();
        let mut drops = Vec::new();
        if request.slot < 0 {
            if !policy.allow_drops {
                return Err(InventoryError::DroppingUnavailable);
            }
            if let Some(stack) = &request.stack {
                drops.push(stack.clone());
            }
        } else {
            if !(1..=45).contains(&request.slot) {
                return Err(InventoryError::InvalidSlot(request.slot));
            }
            next.slots[request.slot as usize] = request.stack.clone();
        }
        next.drag = None;
        Ok(self.commit(next, drops))
    }

    pub fn click(
        &mut self,
        catalog: &ItemCatalog,
        request: &ClickRequest,
        policy: InventoryPolicy,
    ) -> Result<InventoryEffects, InventoryError> {
        if !policy.can_interact {
            return Err(InventoryError::InteractionDenied);
        }
        if request.container_id != 0 {
            return Err(InventoryError::WrongContainer);
        }
        if !(0..=32767).contains(&request.state_id) {
            return Err(InventoryError::InvalidStateId);
        }
        let access = self.access;
        validate_request(request, access)?;
        if request.mode == ClickMode::Clone && !policy.creative {
            return Err(InventoryError::CreativeRequired);
        }
        let mut next = self.clone();
        let mut drops = Vec::new();
        if request.mode != ClickMode::QuickCraft && next.drag.take().is_some() {
            return Ok(self.commit(next, drops));
        }
        match request.mode {
            ClickMode::Pickup => next.pickup(
                catalog,
                request.slot,
                request.button,
                policy,
                &mut drops,
                access,
            )?,
            ClickMode::QuickMove => next.quick_move(catalog, request.slot, access)?,
            ClickMode::Swap => next.swap(
                catalog,
                request.slot,
                request.button,
                access,
                policy,
                &mut drops,
            )?,
            ClickMode::Clone => next.clone_stack(catalog, request.slot, policy, access)?,
            ClickMode::Throw => {
                next.throw(request.slot, request.button, policy, &mut drops, access)?
            }
            ClickMode::QuickCraft => next.quick_craft(
                catalog,
                request.slot,
                request.button,
                policy,
                &mut drops,
                access,
            )?,
            ClickMode::PickupAll => {
                next.pickup_all(catalog, request.slot, request.button, access)?
            }
        }
        Ok(self.commit(next, drops))
    }

    fn commit(&mut self, mut next: Self, drops: Vec<ItemStack>) -> InventoryEffects {
        next.state_id = (self.state_id + 1) & 32767;
        let changed_slots = self
            .slots
            .iter()
            .zip(&next.slots)
            .enumerate()
            .filter(|(_, (before, after))| before != after)
            .map(|(index, (_, after))| (index as i16, after.clone()))
            .collect();
        let effects = InventoryEffects {
            changed_slots,
            cursor: next.cursor.clone(),
            state_id: next.state_id,
            drops,
            force_full_sync: true,
        };
        *self = next;
        effects
    }

    fn pickup(
        &mut self,
        catalog: &ItemCatalog,
        slot: i16,
        button: i8,
        policy: InventoryPolicy,
        drops: &mut Vec<ItemStack>,
        access: SlotAccess,
    ) -> Result<(), InventoryError> {
        if slot == -999 {
            if self.cursor.is_some() && !policy.allow_drops {
                return Err(InventoryError::DroppingUnavailable);
            }
            if let Some(stack) = self.cursor.take() {
                let amount = if button == 0 { stack.count() } else { 1 };
                drops.push(stack.with_count(amount)?);
                self.cursor = quantity(&stack, stack.count() - amount)?;
            }
            return Ok(());
        }
        let index = interactive_index(slot, access)?;
        if self.bundle_click(catalog, index, button, access)? {
            return Ok(());
        }
        if access == SlotAccess::Cooking
            && index == 2
            && let (Some(target), Some(cursor)) = (&self.slots[index], &self.cursor)
        {
            if catalog.same_kind(target, cursor)? {
                let amount = target
                    .count()
                    .min(
                        catalog
                            .effective_max_stack(cursor)?
                            .saturating_sub(cursor.count()),
                    )
                    .min(if button == 0 { u8::MAX } else { 1 });
                let held = cursor.with_count(cursor.count() + amount)?;
                self.slots[index] = quantity(target, target.count() - amount)?;
                self.cursor = Some(held);
            }
            return Ok(());
        }
        match (self.slots[index].clone(), self.cursor.clone()) {
            (None, None) => {}
            (Some(target), None) => {
                let take = if button == 0 {
                    target.count()
                } else {
                    target.count().div_ceil(2)
                };
                self.slots[index] = quantity(&target, target.count() - take)?;
                self.cursor = quantity(&target, take)?;
            }
            (None, Some(cursor)) => {
                let put = (if button == 0 { cursor.count() } else { 1 })
                    .min(slot_limit(catalog, access, index, &cursor)?);
                self.slots[index] = quantity(&cursor, put)?;
                self.cursor = quantity(&cursor, cursor.count() - put)?;
            }
            (Some(target), Some(cursor)) if catalog.same_kind(&target, &cursor)? => {
                let maximum = slot_limit(catalog, access, index, &cursor)?;
                let room = maximum.saturating_sub(target.count());
                let put = cursor
                    .count()
                    .min(room)
                    .min(if button == 0 { u8::MAX } else { 1 });
                self.slots[index] = quantity(&target, target.count() + put)?;
                self.cursor = quantity(&cursor, cursor.count() - put)?;
            }
            (Some(target), Some(cursor)) => {
                if cursor.count() <= slot_limit(catalog, access, index, &cursor)? {
                    self.slots[index] = Some(cursor);
                    self.cursor = Some(target);
                }
            }
        }
        Ok(())
    }

    fn quick_move(
        &mut self,
        catalog: &ItemCatalog,
        slot: i16,
        access: SlotAccess,
    ) -> Result<(), InventoryError> {
        let source = interactive_index(slot, access)?;
        let Some(stack) = self.slots[source].clone() else {
            return Ok(());
        };
        if access == SlotAccess::PersonalCrafting
            && source >= 9
            && let Some(armor) = catalog.armor(stack.item())
            && self.slots[armor.slot.index()].is_none()
        {
            self.slots[armor.slot.index()] = Some(stack.with_count(1)?);
            self.slots[source] = quantity(&stack, stack.count() - 1)?;
            return Ok(());
        }
        // Shields go to the other hand.
        if matches!(access, SlotAccess::PersonalCrafting | SlotAccess::Generic)
            && (9..45).contains(&source)
            && self.slots[45].is_none()
            && catalog.item(stack.item())?.key == "minecraft:shield"
        {
            self.slots.swap(source, 45);
            return Ok(());
        }
        let destinations: Vec<_> = match access {
            SlotAccess::Stonecutter if source == 0 => (2..38).rev().collect(),
            SlotAccess::Anvil => {
                if source < 2 {
                    (3..39).rev().collect()
                } else {
                    vec![0, 1]
                }
            }
            SlotAccess::ShulkerBox if source < BOX_SLOTS => {
                (BOX_SLOTS..BOX_SLOTS + 36).rev().collect()
            }
            SlotAccess::ShulkerBox if catalog.fits_inside(&stack) => (0..BOX_SLOTS).collect(),
            SlotAccess::ShulkerBox => return Ok(()),
            SlotAccess::Crafter(_) if source < CRAFTER_SLOTS => {
                (CRAFTER_SLOTS..CRAFTER_SLOTS + 36).rev().collect()
            }
            SlotAccess::Crafter(closed) => (0..CRAFTER_SLOTS)
                .filter(|slot| closed & 1 << slot == 0)
                .collect(),
            SlotAccess::Container {
                top,
                crafting: false,
            } => {
                if source < top {
                    (top..top + 36).rev().collect()
                } else {
                    (0..top).collect()
                }
            }
            _ => {
                if source >= access.main() && source < access.hotbar() {
                    (access.hotbar()..access.hotbar() + 9).collect()
                } else if source >= access.hotbar() && source < access.hotbar() + 9 {
                    (access.main()..access.hotbar()).collect()
                } else {
                    (access.main()..access.hotbar() + 9).collect()
                }
            }
        };
        let maximum = catalog.effective_max_stack(&stack)?;
        let mut remaining = stack.count();
        for index in destinations.clone() {
            let Some(target) = self.slots[index].as_ref() else {
                continue;
            };
            if !catalog.same_kind(target, &stack)? {
                continue;
            }
            let amount = remaining.min(maximum.saturating_sub(target.count()));
            if amount != 0 {
                self.slots[index] = quantity(target, target.count() + amount)?;
                remaining -= amount;
            }
            if remaining == 0 {
                break;
            }
        }
        if remaining != 0 {
            for index in destinations {
                if self.slots[index].is_none() {
                    self.slots[index] = quantity(&stack, remaining)?;
                    remaining = 0;
                    break;
                }
            }
        }
        self.slots[source] = quantity(&stack, remaining)?;
        Ok(())
    }

    fn swap(
        &mut self,
        catalog: &ItemCatalog,
        slot: i16,
        button: i8,
        access: SlotAccess,
        policy: InventoryPolicy,
        drops: &mut Vec<ItemStack>,
    ) -> Result<(), InventoryError> {
        let source = interactive_index(slot, access)?;
        let target = if button == 40 {
            access.offhand()
        } else {
            access.hotbar() + button as usize
        };
        if access == SlotAccess::PersonalCrafting
            && (5..=8).contains(&source)
            && let Some(held) = &self.slots[target]
            && slot_limit(catalog, access, source, held)? < held.count()
        {
            return Ok(());
        }
        if matches!(access, SlotAccess::ShulkerBox | SlotAccess::Crafter(_))
            && let Some(held) = &self.slots[target]
            && slot_limit(catalog, access, source, held)? == 0
        {
            return Ok(());
        }
        if access == SlotAccess::Cooking && source < 3 {
            let held = self.slots[target].clone();
            let current = self.slots[source].clone();
            if let Some(held) = held {
                let limit = slot_limit(catalog, access, source, &held)?;
                if limit == 0 {
                    return Ok(());
                }
                if held.count() > limit {
                    self.slots[source] = Some(held.with_count(limit)?);
                    self.slots[target] = quantity(&held, held.count() - limit)?;
                    if let Some(current) = current {
                        self.return_to_inventory(
                            catalog,
                            current,
                            policy,
                            drops,
                            ReturnSource::Closing,
                        )?;
                    }
                    return Ok(());
                }
            }
        }
        self.slots.swap(source, target);
        Ok(())
    }

    fn quick_move_cooking(
        &mut self,
        catalog: &ItemCatalog,
        slot: i16,
        recipes: &CraftingRecipes,
    ) -> Result<(), InventoryError> {
        let source = interactive_index(slot, SlotAccess::Cooking)?;
        let Some(stack) = self.slots[source].clone() else {
            return Ok(());
        };
        let destinations: Vec<usize> = if source < 3 {
            if source == 2 {
                (3..39).rev().collect()
            } else {
                (3..39).collect()
            }
        } else if recipes
            .find_match(&[Some(stack.clone()), None, None, None], catalog)?
            .is_some()
        {
            vec![0]
        } else if catalog.is_cooking_fuel(stack.item()) {
            vec![1]
        } else if source < 30 {
            (30..39).collect()
        } else {
            (3..30).collect()
        };
        let mut remaining = stack.count();
        for index in destinations.iter().copied() {
            if let Some(target) = &self.slots[index]
                && catalog.same_kind(target, &stack)?
            {
                let amount = remaining.min(
                    slot_limit(catalog, SlotAccess::Cooking, index, &stack)?
                        .saturating_sub(target.count()),
                );
                self.slots[index] = Some(target.with_count(target.count() + amount)?);
                remaining -= amount;
            }
        }
        for index in destinations {
            if remaining == 0 {
                break;
            }
            if self.slots[index].is_none() {
                let amount =
                    remaining.min(slot_limit(catalog, SlotAccess::Cooking, index, &stack)?);
                self.slots[index] = quantity(&stack, amount)?;
                remaining -= amount;
            }
        }
        self.slots[source] = quantity(&stack, remaining)?;
        Ok(())
    }

    fn clone_stack(
        &mut self,
        catalog: &ItemCatalog,
        slot: i16,
        policy: InventoryPolicy,
        access: SlotAccess,
    ) -> Result<(), InventoryError> {
        if !policy.creative {
            return Err(InventoryError::CreativeRequired);
        }
        let source = interactive_index(slot, access)?;
        if self.cursor.is_none()
            && let Some(stack) = &self.slots[source]
        {
            self.cursor = quantity(stack, catalog.effective_max_stack(stack)?)?;
        }
        Ok(())
    }

    fn throw(
        &mut self,
        slot: i16,
        button: i8,
        policy: InventoryPolicy,
        drops: &mut Vec<ItemStack>,
        access: SlotAccess,
    ) -> Result<(), InventoryError> {
        let index = interactive_index(slot, access)?;
        if self.cursor.is_some() {
            return Ok(());
        }
        if let Some(stack) = self.slots[index].clone() {
            if !policy.allow_drops {
                return Err(InventoryError::DroppingUnavailable);
            }
            let amount = if button == 0 { 1 } else { stack.count() };
            self.slots[index] = quantity(&stack, stack.count() - amount)?;
            drops.push(stack.with_count(amount)?);
        }
        Ok(())
    }

    fn quick_craft(
        &mut self,
        catalog: &ItemCatalog,
        slot: i16,
        button: i8,
        policy: InventoryPolicy,
        drops: &mut Vec<ItemStack>,
        access: SlotAccess,
    ) -> Result<(), InventoryError> {
        let stage = (button as u8) & 3;
        let kind = (button as u8) >> 2;
        if kind == 2 && !policy.creative {
            return Err(InventoryError::CreativeRequired);
        }
        let cursor = self
            .cursor
            .clone()
            .ok_or(InventoryError::InvalidDragSequence)?;
        match stage {
            0 => {
                if self.drag.is_some() {
                    return Err(InventoryError::InvalidDragSequence);
                }
                self.drag = Some(DragState {
                    kind,
                    slots: BTreeSet::new(),
                });
            }
            1 => {
                let index = if slot == 0 && access.crafting() {
                    0
                } else {
                    interactive_index(slot, access)?
                };
                let maximum = slot_limit(catalog, access, index, &cursor)?;
                let eligible = !access.result(index)
                    && maximum > 0
                    && match &self.slots[index] {
                        None => true,
                        Some(target) => {
                            catalog.same_kind(target, &cursor)? && target.count() <= maximum
                        }
                    };
                let drag = self
                    .drag
                    .as_mut()
                    .filter(|drag| drag.kind == kind)
                    .ok_or(InventoryError::InvalidDragSequence)?;
                if eligible && (kind == 2 || usize::from(cursor.count()) > drag.slots.len()) {
                    drag.slots.insert(index);
                }
            }
            2 => {
                let drag = self
                    .drag
                    .take()
                    .filter(|drag| drag.kind == kind)
                    .ok_or(InventoryError::InvalidDragSequence)?;
                if drag.slots.len() == 1 {
                    if kind <= 1
                        && let Some(&index) = drag.slots.first()
                    {
                        self.pickup(catalog, index as i16, kind as i8, policy, drops, access)?;
                    }
                    return Ok(());
                }
                if drag.slots.is_empty() {
                    return Ok(());
                }
                let maximum = catalog.effective_max_stack(&cursor)?;
                let each = match kind {
                    0 => usize::from(cursor.count()) / drag.slots.len(),
                    1 => 1,
                    _ => usize::from(maximum),
                };
                let mut remaining = usize::from(cursor.count());
                for index in drag.slots {
                    let maximum = slot_limit(catalog, access, index, &cursor)?;
                    let target = &self.slots[index];
                    if let Some(target) = target
                        && !catalog.same_kind(target, &cursor)?
                    {
                        continue;
                    }
                    let previous = target.as_ref().map_or(0, ItemStack::count);
                    let amount = each.min(usize::from(maximum.saturating_sub(previous)));
                    self.slots[index] = quantity(&cursor, previous + amount as u8)?;
                    remaining = remaining.saturating_sub(amount);
                }
                self.cursor = quantity(&cursor, remaining as u8)?;
            }
            _ => return Err(InventoryError::InvalidButton),
        }
        Ok(())
    }

    fn pickup_all(
        &mut self,
        catalog: &ItemCatalog,
        slot: i16,
        button: i8,
        access: SlotAccess,
    ) -> Result<(), InventoryError> {
        let index = if slot == 0 && access.crafting() {
            0
        } else {
            interactive_index(slot, access)?
        };
        let Some(cursor) = self.cursor.clone() else {
            return Ok(());
        };
        if self.slots[index].is_some() {
            return Ok(());
        }
        let maximum = catalog.effective_max_stack(&cursor)?;
        if cursor.count() < maximum
            && !matches!(
                access,
                SlotAccess::Container { .. }
                    | SlotAccess::ShulkerBox
                    | SlotAccess::Crafter(_)
                    | SlotAccess::Cooking
                    | SlotAccess::Anvil
                    | SlotAccess::Stonecutter
                    | SlotAccess::Workstation(_)
                    | SlotAccess::Brewing
            )
        {
            let first_unsupported = if access == SlotAccess::PersonalCrafting {
                9
            } else {
                1
            };
            for (index, slot) in self
                .slots
                .iter()
                .enumerate()
                .take(9)
                .skip(first_unsupported)
            {
                if let Some(stack) = slot
                    && catalog.same_kind(stack, &cursor)?
                {
                    return Err(InventoryError::UnsupportedSlot(index as i16));
                }
            }
        }
        let mut carried = cursor.count();
        let mut indexes: Vec<_> = (0..access.end())
            .filter(|index| access.writable(*index))
            .collect();
        if button == 1 {
            indexes.reverse();
        }
        for pass in 0..2 {
            for &index in &indexes {
                let Some(target) = self.slots[index].clone() else {
                    continue;
                };
                if !catalog.same_kind(&target, &cursor)? || (pass == 0 && target.count() == maximum)
                {
                    continue;
                }
                let amount = target.count().min(maximum - carried);
                self.slots[index] = quantity(&target, target.count() - amount)?;
                carried += amount;
                if carried == maximum {
                    break;
                }
            }
            if carried == maximum {
                break;
            }
        }
        self.cursor = quantity(&cursor, carried)?;
        Ok(())
    }
}

fn slot_limit(
    catalog: &ItemCatalog,
    access: SlotAccess,
    index: usize,
    stack: &ItemStack,
) -> Result<u8, InventoryError> {
    let maximum = catalog.effective_max_stack(stack)?;
    if access == SlotAccess::Brewing && index < 3 {
        return Ok(1);
    }
    if access == SlotAccess::ShulkerBox && index < BOX_SLOTS && !catalog.fits_inside(stack) {
        return Ok(0);
    }
    if let SlotAccess::Crafter(closed) = access
        && index < CRAFTER_SLOTS
        && closed & 1 << index != 0
    {
        return Ok(0);
    }
    if matches!(
        access,
        SlotAccess::Workstation(crate::Workstation::Enchanting | crate::Workstation::Beacon)
    ) && index == 0
    {
        return Ok(1);
    }
    if access == SlotAccess::PersonalCrafting
        && let Some(slot) = crate::EquipSlot::from_index(index)
    {
        return Ok(u8::from(
            catalog
                .armor(stack.item())
                .is_some_and(|armor| armor.slot == slot),
        ));
    }
    if access != SlotAccess::Cooking || index >= 3 {
        return Ok(maximum);
    }
    Ok(match index {
        0 => maximum.min(64),
        1 if catalog.is_cooking_fuel(stack.item()) => maximum.min(64),
        1 if catalog.item(stack.item())?.key == "minecraft:bucket" => 1,
        _ => 0,
    })
}

fn menu_index(slot: i16) -> Result<usize, InventoryError> {
    if !(0..MENU_SLOT_COUNT as i16).contains(&slot) {
        return Err(InventoryError::InvalidSlot(slot));
    }
    Ok(slot as usize)
}

fn interactive_index(slot: i16, access: SlotAccess) -> Result<usize, InventoryError> {
    if slot < 0 || slot as usize >= access.end() {
        return Err(InventoryError::InvalidSlot(slot));
    }
    let index = slot as usize;
    if !access.writable(index) {
        return Err(InventoryError::UnsupportedSlot(slot));
    }
    Ok(index)
}

fn validate_slot(catalog: &ItemCatalog, slot: &Slot) -> Result<(), InventoryError> {
    if let Some(stack) = slot {
        catalog.validate_stack(stack)?;
    }
    Ok(())
}

fn quantity(stack: &ItemStack, count: u8) -> Result<Slot, InventoryError> {
    if count == 0 {
        Ok(None)
    } else {
        Ok(Some(stack.with_count(count)?))
    }
}

fn drop_stack(
    stack: ItemStack,
    policy: InventoryPolicy,
    drops: &mut Vec<ItemStack>,
) -> Result<(), InventoryError> {
    if !policy.allow_drops {
        return Err(InventoryError::DroppingUnavailable);
    }
    drops.push(stack);
    Ok(())
}

fn validate_request(request: &ClickRequest, access: SlotAccess) -> Result<(), InventoryError> {
    let valid_button = match request.mode {
        ClickMode::Pickup | ClickMode::QuickMove | ClickMode::Throw | ClickMode::PickupAll => {
            (0..=1).contains(&request.button)
        }
        ClickMode::Swap => (0..=8).contains(&request.button) || request.button == 40,
        ClickMode::Clone => request.button == 2,
        ClickMode::QuickCraft => matches!(request.button, 0..=2 | 4..=6 | 8..=10),
    };
    if !valid_button {
        return Err(InventoryError::InvalidButton);
    }
    let outside_allowed = request.mode == ClickMode::Pickup
        || (request.mode == ClickMode::QuickCraft && request.button & 3 != 1);
    if (request.slot != -999 || !outside_allowed) && !access.result(request.slot as usize) {
        interactive_index(request.slot, access)?;
    }
    if request.changed_slots.len() > 128 {
        return Err(InventoryError::InvalidPrediction);
    }
    let mut seen = BTreeSet::new();
    for (slot, _) in &request.changed_slots {
        if *slot < 0 || *slot as usize >= access.end() || !seen.insert(*slot) {
            return Err(InventoryError::InvalidPrediction);
        }
    }
    Ok(())
}

impl PlayerInventory {
    /// Apply a click against a server-derived preview and return the level debit.
    /// The caller commits inventory, real inputs, drops and XP in one transaction.
    pub fn click_anvil(
        &mut self,
        menu: MenuSlots<'_>,
        catalog: &ItemCatalog,
        request: &ClickRequest,
        policy: InventoryPolicy,
        offer: Option<&crate::AnvilOffer>,
        levels: u32,
    ) -> Result<(InventoryEffects, u32), InventoryError> {
        if menu.layout != MenuLayout::Anvil {
            return Err(InventoryError::WrongContainer);
        }
        if !policy.can_interact {
            return Err(InventoryError::InteractionDenied);
        }
        if request.state_id != i32::from(self.state_id) {
            return Err(InventoryError::InvalidStateId);
        }
        let MenuSlots {
            contents,
            view,
            layout,
        } = menu;
        let mut projected = self.project_menu(contents, layout, view)?;
        projected.validate_real_contents(catalog)?;
        let (effects, debit) = if request.slot == 2 {
            validate_request(request, SlotAccess::Anvil)?;
            let offer = offer.ok_or(InventoryError::InteractionDenied)?;
            if projected.drag.is_some()
                || offer.inputs != contents
                || offer.creative != policy.creative
                || (!policy.creative && levels < offer.cost)
            {
                return Err(InventoryError::InteractionDenied);
            }
            let mut next = projected.clone();
            let mut drops = Vec::new();
            catalog.validate_stack(&offer.output)?;
            match request.mode {
                ClickMode::Pickup => {
                    let output = &offer.output;
                    let count = if let Some(cursor) = &next.cursor {
                        if !catalog.same_kind(cursor, output)? {
                            return Err(InventoryError::InteractionDenied);
                        }
                        cursor.count() + output.count()
                    } else {
                        output.count()
                    };
                    if count > catalog.effective_max_stack(output)? {
                        return Err(InventoryError::InteractionDenied);
                    }
                    next.cursor = Some(output.with_count(count)?);
                }
                ClickMode::QuickMove => {
                    let indexes: [usize; 36] = std::array::from_fn(|i| 38 - i);
                    if next.insert_stack(catalog, &offer.output, &indexes, &indexes)? != 0 {
                        return Err(InventoryError::InteractionDenied);
                    }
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
                    next.slots[target] = Some(offer.output.clone());
                }
                ClickMode::Throw if next.cursor.is_none() => {
                    drop_stack(offer.output.clone(), policy, &mut drops)?;
                }
                _ => return Err(InventoryError::InvalidButton),
            }
            next.slots[0] = None;
            if let Some(right) = next.slots[1].take() {
                let left = right
                    .count()
                    .checked_sub(offer.consumed)
                    .ok_or(InventoryError::InteractionDenied)?;
                next.slots[1] = quantity(&right, left)?;
            }
            (
                projected.commit(next, drops),
                if policy.creative { 0 } else { offer.cost },
            )
        } else {
            let mut local = request.clone();
            local.container_id = 0;
            (projected.click(catalog, &local, policy)?, 0)
        };
        let mut candidate = self.clone();
        candidate.accept_menu(&projected);
        contents.clone_from_slice(&projected.slots[..2]);
        view.drag = projected.drag;
        self.commit(candidate, Vec::new());
        Ok((effects, debit))
    }
}
