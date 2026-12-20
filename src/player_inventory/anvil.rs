use super::*;
use crate::{
    java_plugins::JavaPlugins,
    menus::{self, OpenMenu},
};
use zerqon_inventory::{
    AnvilOffer, AnvilSettings, ComponentValue, InventoryError, MenuLayout, MenuSlots, Slot,
    prepare_anvil,
};

/// Optimistic change tied to one published inventory generation. Only a
/// mixed world job with the corresponding lease can commit it.
pub(crate) struct AnvilChange {
    generation: u64,
    menu: OpenMenu,
    inventory: PlayerInventory,
    inputs: [Slot; 2],
    experience: u32,
    drops: Vec<ItemStack>,
}

impl InventoryHandle {
    pub(crate) async fn prepare_anvil_change(
        &self,
        id: i32,
        body: &[u8],
        can_interact: bool,
        settings: &AnvilSettings,
        host: Option<Arc<JavaPlugins>>,
    ) -> crate::Result<Option<Box<AnvilChange>>> {
        let (mut change, creative) = {
            let guard = self
                .session
                .inventory
                .lock()
                .map_err(|_| InventoryServiceError::Unavailable("inventory lock poisoned"))?;
            let record = &guard
                .as_ref()
                .ok_or(InventoryServiceError::Unavailable("inventory is loading"))?
                .0
                .record;
            let Some(menu) = record
                .menu
                .as_ref()
                .filter(|menu| menu.layout() == MenuLayout::Anvil)
            else {
                if id == 49 {
                    return Err(InventoryError::WrongContainer.into());
                }
                return Ok(None);
            };
            if !can_interact || body.len() > 65_536 {
                return Err(InventoryError::InteractionDenied.into());
            }
            (
                Box::new(AnvilChange {
                    generation: self.session.generation.load(Ordering::Acquire),
                    menu: menu.clone(),
                    inventory: record.inventory.clone(),
                    inputs: [record.table[0].clone(), record.table[1].clone()],
                    experience: record.experience,
                    drops: Vec::new(),
                }),
                record.game_mode == GameMode::Creative,
            )
        };
        let catalog = &self.service.catalog;
        let uuid = self.session.uuid;
        let host_id = host.as_ref().map(|java| java.generation());
        let menu = &mut change.menu;
        if id == 49 {
            let mut input = body;
            let name = zerqon_protocol::codec::get_string(&mut input, 50)?;
            if !input.is_empty() || name.chars().any(|c| c.is_control() || c == '§') {
                return Err("Invalid anvil name".into());
            }
            if menu.rename.as_deref() == Some(name) || change.inputs[0].is_none() {
                return Ok(None);
            }
            menu.rename = Some(name.to_owned());
            change.inventory.advance_state_id();
        } else {
            let request = decode_click(body, catalog, DecodeLimits::default())?;
            if request.container_id != menu.id {
                return Err(InventoryError::WrongContainer.into());
            }
            let original = change.inputs.clone();
            let (effects, spent) = change.inventory.click_anvil(
                MenuSlots {
                    contents: &mut change.inputs,
                    view: &mut menu.view,
                    layout: MenuLayout::Anvil,
                },
                catalog,
                &request,
                InventoryPolicy {
                    creative,
                    can_interact,
                    allow_drops: true,
                },
                menu.offer.as_ref(),
                menus::experience_level(change.experience),
            )?;
            change.drops = effects.drops;
            change.experience =
                menus::spend_levels(change.experience, spent).ok_or("Insufficient levels")?;
            if change.inputs == original {
                return Ok(Some(change));
            }
            if request.slot == 2 && original[0].is_some() && change.inputs[0].is_none() {
                let offer = menu.offer.as_ref().ok_or("Missing anvil offer")?;
                if menu.offer_host != host_id
                    || review(host.as_deref(), uuid, catalog, offer, creative, true).await?
                        != Some(offer.cost)
                {
                    return Err("Anvil transaction cancelled".into());
                }
            }
            if change.inputs[0] != original[0] {
                menu.rename = None;
            }
        }
        let mut offer = prepare_anvil(
            catalog,
            &change.inputs,
            menu.rename.as_deref(),
            settings,
            creative,
        )?;
        if let Some(proposal) = &mut offer {
            match review(host.as_deref(), uuid, catalog, proposal, creative, false).await? {
                Some(price)
                    if creative
                        || ((settings.remove_too_expensive_limit || price < 40)
                            && (settings.max_repair_cost < 0
                                || price <= settings.max_repair_cost as u32)) =>
                {
                    proposal.cost = price
                }
                _ => offer = None,
            }
        }
        menu.offer = offer;
        menu.offer_host = host_id;
        Ok(Some(change))
    }
}

async fn review(
    host: Option<&JavaPlugins>,
    uuid: Uuid,
    catalog: &ItemCatalog,
    offer: &AnvilOffer,
    creative: bool,
    take: bool,
) -> crate::Result<Option<u32>> {
    let Some(host) = host else {
        return Ok(Some(offer.cost));
    };
    let def = catalog.item(offer.output.item())?;
    let count = offer
        .output
        .patch()
        .added()
        .values()
        .filter_map(|value| match value {
            ComponentValue::Enchantments(map) | ComponentValue::StoredEnchantments(map) => {
                Some(map.len())
            }
            _ => None,
        })
        .sum();
    Ok(host
        .review_anvil(uuid, def.key.clone(), count, offer.cost, creative, take)
        .await?)
}

impl MixedInventoryLease {
    pub(crate) fn apply_anvil_change(
        &self,
        record: &mut PlayerRecord,
        change: &AnvilChange,
    ) -> Result<Vec<ItemStack>, InventoryServiceError> {
        if self.session().generation.load(Ordering::Acquire) != change.generation
            || !record
                .menu
                .as_ref()
                .is_some_and(|menu| menu.id == change.menu.id && menu.kind == change.menu.kind)
        {
            return Err(InventoryError::InvalidStateId.into());
        }
        record.inventory.clone_from(&change.inventory);
        record.experience = change.experience;
        record.table[..2].clone_from_slice(&change.inputs);
        record.menu = Some(change.menu.clone());
        Ok(change.drops.clone())
    }
}
