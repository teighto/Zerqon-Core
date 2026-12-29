use super::*;
use crate::{players::ranged::Archer, runtime::State};
use zerqon_inventory::{ArrowAmmo, ComponentValue, Hand};

const CHARGED: &str = "minecraft:charged_projectiles";

pub(crate) fn firework_data(stack: &ItemStack) -> zerqon_inventory::Fireworks {
    stack
        .patch()
        .added()
        .values()
        .find_map(|value| match value {
            ComponentValue::Fireworks(data) => Some(data.clone()),
            _ => None,
        })
        .unwrap_or(zerqon_inventory::Fireworks {
            flight_duration: 1,
            explosions: Vec::new(),
        })
}

pub(crate) struct Recovery {
    service: std::sync::Weak<InventoryService>,
    stack: ItemStack,
}

impl Recovery {
    pub fn touches(feet: [f64; 3], point: [f64; 3]) -> bool {
        (feet[0] - point[0]).abs() <= 1.3
            && (feet[2] - point[2]).abs() <= 1.3
            && (feet[1] - 0.5..=feet[1] + 2.3).contains(&point[1])
    }

    pub async fn collect(
        &self,
        (uuid, id): (Uuid, i32),
        dimension: zerqon_world::Dimension,
        point: [f64; 3],
    ) -> Result<bool, InventoryServiceError> {
        let Some(service) = self.service.upgrade() else {
            return Ok(false);
        };
        let Ok(session) = service.session_of(uuid, id) else {
            return Ok(false);
        };
        let players = Arc::clone(&service.players);
        let stack = self.stack.clone();
        let (batch, inserted) = service
            .change_with_result(session, None, move |inv, catalog| {
                if inv.0.record.menu.is_some()
                    || inv.0.record.game_mode != GameMode::Survival
                    || !players.is_alive(uuid, id)?
                    || !players.snapshot_of(uuid)?.is_some_and(|p| {
                        p.id == id
                            && p.dimension == dimension
                            && Self::touches(p.position.xyz, point)
                    })
                {
                    return Ok(false);
                }
                let policy = InventoryPolicy {
                    creative: false,
                    can_interact: true,
                    allow_drops: false,
                };
                Ok(inv.insert_pickup(catalog, &stack, policy)?.inserted == 1)
            })
            .await?;
        if inserted && let Err(error) = service.players.dispatch_batches(vec![(uuid, id, batch)]) {
            tracing::warn!(%error,"Arrow pickup committed but delivery failed");
        }
        Ok(inserted)
    }
}

fn slot(inv: &PlayerInventory, hand: Hand) -> usize {
    match hand {
        Hand::Main => 36 + usize::from(inv.selected()),
        Hand::Off => 45,
    }
}

fn find_ammo(
    inv: &PlayerInventory,
    catalog: &ItemCatalog,
    crossbow: bool,
) -> Option<(usize, ArrowAmmo)> {
    // Either hand takes priority. The nine hotbar slots precede the backpack.
    [45, slot(inv, Hand::Main)]
        .into_iter()
        .chain(36..45)
        .chain(9..36)
        .find_map(|index| {
            let stack = inv.slots()[index].as_ref()?;
            let kind = match catalog.item(stack.item()).ok()?.key.as_str() {
                "minecraft:arrow" => ArrowAmmo::Normal,
                "minecraft:firework_rocket"
                    if crossbow && (index == 45 || index == slot(inv, Hand::Main)) =>
                {
                    ArrowAmmo::Rocket(firework_data(stack))
                }
                "minecraft:spectral_arrow" => ArrowAmmo::Spectral,
                "minecraft:tipped_arrow" => {
                    let id = catalog.component_id("minecraft:potion_contents")?;
                    let ComponentValue::PotionContents(potion) = stack.patch().added().get(&id)?
                    else {
                        return None;
                    };
                    ArrowAmmo::Tipped(potion.clone())
                }
                _ => return None,
            };
            Some((index, kind))
        })
}

fn charge(
    catalog: &ItemCatalog,
    bow: &ItemStack,
    ammo: Vec<ArrowAmmo>,
) -> Result<ItemStack, InventoryServiceError> {
    let id = catalog
        .component_id(CHARGED)
        .ok_or(InventoryServiceError::Unavailable(
            "missing projectile component",
        ))?;
    let mut added = bow.patch().added().clone();
    let mut removed = bow.patch().removed().clone();
    removed.remove(&id);
    if ammo.is_empty() {
        added.remove(&id);
    } else {
        added.insert(id, ComponentValue::ChargedProjectiles(ammo));
    }
    Ok(ItemStack::new(
        bow.item(),
        1,
        ValidatedPatch::new(added, removed, catalog)?,
    )?)
}

pub(crate) struct Draw {
    pub owner: (Uuid, i32),
    pub hand: Hand,
    pub source: Archer,
    pub angles: [f32; 2],
    pub crossbow: bool,
    pub power: u8,
    pub punch: u8,
    pub flame: bool,
    pub pierce: u8,
    slot: usize,
    stack: ItemStack,
    loaded: Vec<ArrowAmmo>,
    started: u64,
    duration: u64,
    sounds: u8,
    infinity: bool,
    multi: bool,
    unbreaking: u8,
}

impl Draw {
    pub fn loaded(&self) -> bool {
        !self.loaded.is_empty()
    }
    pub fn shots(&self) -> usize {
        self.loaded.len().max(1)
    }

    fn matches(&self, inv: &SessionInventory) -> bool {
        inv.0.record.menu.is_none()
            && self.source.mode == inv.0.record.game_mode
            && self.slot == slot(inv, self.hand)
            && inv.slots()[self.slot].as_ref() == Some(&self.stack)
    }

    pub fn status(
        &mut self,
        state: &State,
        inventory: &InventoryHandle,
    ) -> crate::Result<DrawState> {
        if !state.players.archer_matches(self.owner, &self.source)? {
            return Ok(DrawState::Cancel);
        }
        let held = match inventory.session.inventory.try_lock() {
            Ok(held) => held,
            Err(std::sync::TryLockError::WouldBlock) => return Ok(DrawState::Holding),
            Err(std::sync::TryLockError::Poisoned(_)) => {
                return Err("inventory lock poisoned".into());
            }
        };
        if !held.as_ref().is_some_and(|inv| self.matches(inv)) {
            return Ok(DrawState::Cancel);
        }
        drop(held);
        let ticks = state
            .tick
            .load(Ordering::Acquire)
            .saturating_sub(self.started);
        if ticks >= 72000 {
            return Ok(DrawState::Cancel);
        }
        if self.crossbow {
            if ticks >= self.duration {
                return Ok(DrawState::Ready);
            }
            if self.sounds == 0 && ticks * 5 >= self.duration {
                self.sounds = 1;
                let name = match self.duration {
                    20 => "minecraft:item.crossbow.quick_charge_1",
                    15 => "minecraft:item.crossbow.quick_charge_2",
                    10 => "minecraft:item.crossbow.quick_charge_3",
                    _ => "minecraft:item.crossbow.loading_start",
                };
                state.players.bow_sound(self.owner, name, 1.)?;
            }
            if self.sounds == 1 && self.duration == 25 && ticks * 10 >= self.duration * 5 {
                self.sounds = 2;
                state.players.bow_sound(
                    self.owner,
                    "minecraft:item.crossbow.loading_middle",
                    1.,
                )?;
            }
        }
        Ok(DrawState::Holding)
    }

    pub async fn finish(self, state: &State, inventory: &InventoryHandle) -> crate::Result<()> {
        let ticks = state
            .tick
            .load(Ordering::Acquire)
            .saturating_sub(self.started);
        if self.crossbow && !self.loaded() {
            if ticks >= self.duration {
                let owner = self.owner;
                if inventory.spend_draw(self).await?.is_some() {
                    state
                        .players
                        .bow_sound(owner, "minecraft:item.crossbow.loading_end", 1.)?;
                }
            }
            return Ok(());
        }
        let fraction = ticks.min(20) as f32 / 20.;
        let force = if self.crossbow {
            1.
        } else {
            (fraction * fraction + 2. * fraction) / 3.
        };
        if force >= 0.1
            && let Some(mobs) = state.mobs_in(self.source.dimension)
        {
            mobs.shoot(
                inventory,
                self,
                force,
                state.properties.pvp
                    && state
                        .players
                        .rules
                        .enabled(crate::runtime::rules::Rule::Pvp),
            )
            .await?;
        }
        Ok(())
    }
}

pub(crate) enum DrawState {
    Holding,
    Ready,
    Cancel,
}

impl InventoryHandle {
    pub(crate) fn rocket_metadata(
        &self,
        id: i32,
        data: &zerqon_inventory::Fireworks,
    ) -> crate::Result<Vec<u8>> {
        let catalog = &self.service.catalog;
        let item = catalog
            .item_id("minecraft:firework_rocket")
            .ok_or("missing rocket item")?;
        let key = catalog
            .component_id("minecraft:fireworks")
            .ok_or("missing fireworks component")?;
        let patch = ValidatedPatch::new(
            [(key, ComponentValue::Fireworks(data.clone()))].into(),
            Default::default(),
            catalog,
        )?;
        let rocket = ItemStack::new(item, 1, patch)?;
        Ok(crate::entity_packets::item_metadata(
            id,
            &Some(rocket),
            catalog,
        )?)
    }

    pub(crate) async fn spend_rocket(
        &self,
        hand: Hand,
        stack: ItemStack,
        source: Archer,
    ) -> Result<bool, InventoryServiceError> {
        let owner = (self.session.uuid, self.session.id);
        let players = Arc::clone(&self.service.players);
        let (batch, spent) = self
            .service
            .change_with_result(Arc::clone(&self.session), None, move |inv, catalog| {
                let index = slot(inv, hand);
                if inv.0.record.menu.is_some()
                    || inv.slots()[index].as_ref() != Some(&stack)
                    || catalog.item(stack.item())?.key != "minecraft:firework_rocket"
                    || !players.archer_matches(owner, &source)?
                    || players.gliding(owner.0)? != source.gliding
                {
                    return Ok(false);
                }
                if inv.0.record.game_mode == GameMode::Survival {
                    let rest = (stack.count() > 1)
                        .then(|| stack.with_count(stack.count() - 1))
                        .transpose()?;
                    inv.set_slot(catalog, index as i16, rest)?;
                }
                Ok(true)
            })
            .await?;
        if spent {
            self.service
                .players
                .dispatch_batches(vec![(owner.0, owner.1, batch)])?;
        }
        Ok(spent)
    }

    pub(crate) async fn wear_elytra(&self) -> Result<(), InventoryServiceError> {
        let players = Arc::clone(&self.service.players);
        let (uuid, id) = (self.session.uuid, self.session.id);
        let (batch, changed) = self
            .service
            .change_with_result(Arc::clone(&self.session), None, move |inv, catalog| {
                let Some(chest) = inv.slots()[6].as_ref() else {
                    return Ok(false);
                };
                if inv.0.record.game_mode != GameMode::Survival
                    || !players.gliding(uuid)?
                    || catalog.item(chest.item())?.key != "minecraft:elytra"
                {
                    return Ok(false);
                }
                let unbreaking = chest
                    .patch()
                    .added()
                    .values()
                    .find_map(|v| match v {
                        ComponentValue::Enchantments(map) => {
                            map.get("minecraft:unbreaking").copied()
                        }
                        _ => None,
                    })
                    .unwrap_or(0);
                if unbreaking > 0
                    && !Uuid::new_v4()
                        .as_u128()
                        .is_multiple_of(1 + u128::from(unbreaking))
                {
                    return Ok(false);
                }
                let next = crate::ignition_item::wear_item(catalog, chest, 1)?;
                if next.is_none() || next.as_ref() == Some(chest) {
                    return Ok(false);
                }
                inv.set_slot(catalog, 6, next)?;
                Ok(true)
            })
            .await?;
        if changed {
            self.service
                .players
                .dispatch_batches(vec![(uuid, id, batch)])?;
        }
        Ok(())
    }
    pub(crate) fn draw_weapon(
        &self,
        hand: Hand,
        tick: u64,
        angles: [f32; 2],
    ) -> Result<Option<Draw>, InventoryServiceError> {
        ensure_open(&self.session)?;
        let owner = (self.session.uuid, self.session.id);
        let catalog = &self.service.catalog;
        let current = self
            .session
            .inventory
            .lock()
            .map_err(|_| InventoryServiceError::Unavailable("inventory lock poisoned"))?;
        let Some(inv) = current.as_ref().filter(|x| x.0.record.menu.is_none()) else {
            return Ok(None);
        };
        let index = slot(inv, hand);
        let Some(stack) = inv.slots()[index].as_ref().filter(|s| s.count() == 1) else {
            return Ok(None);
        };
        let crossbow = match catalog.item(stack.item())?.key.as_str() {
            "minecraft:bow" => false,
            "minecraft:crossbow" => true,
            _ => return Ok(None),
        };
        let loaded = match catalog
            .component_id(CHARGED)
            .and_then(|id| stack.patch().added().get(&id))
        {
            Some(ComponentValue::ChargedProjectiles(items)) if crossbow => items.clone(),
            _ => Vec::new(),
        };
        if loaded.is_empty()
            && inv.0.record.game_mode == GameMode::Survival
            && find_ammo(inv, catalog, crossbow).is_none()
        {
            return Ok(None);
        }
        let Some(source) = self.service.players.archer(owner)? else {
            return Ok(None);
        };
        let level = |key: &str| {
            stack
                .patch()
                .added()
                .values()
                .find_map(|v| match v {
                    ComponentValue::Enchantments(map) => map.get(key).copied(),
                    _ => None,
                })
                .unwrap_or(0)
        };
        Ok(Some(Draw {
            owner,
            source,
            hand,
            slot: index,
            stack: stack.clone(),
            started: tick,
            angles,
            crossbow,
            loaded,
            sounds: 0,
            duration: 25 - 5 * u64::from(level("minecraft:quick_charge").min(3)),
            power: if crossbow {
                0
            } else {
                level("minecraft:power").min(5)
            },
            punch: if crossbow {
                0
            } else {
                level("minecraft:punch").min(2)
            },
            flame: !crossbow && level("minecraft:flame") > 0,
            infinity: !crossbow && level("minecraft:infinity") > 0,
            multi: crossbow && level("minecraft:multishot") > 0,
            unbreaking: level("minecraft:unbreaking").min(3),
            pierce: if crossbow {
                level("minecraft:piercing").min(4)
            } else {
                0
            },
        }))
    }

    // Ammo, crossbow contents and durability share a single player revision.
    pub(crate) async fn spend_draw(
        &self,
        draw: Draw,
    ) -> Result<Option<(Archer, Vec<ArrowAmmo>, Option<Recovery>)>, InventoryServiceError> {
        let players = Arc::clone(&self.service.players);
        let service = Arc::downgrade(&self.service);
        let (batch, result) = self
            .service
            .change_with_result(Arc::clone(&self.session), None, move |inv, catalog| {
                if !draw.matches(inv) {
                    return Ok(None);
                }
                let Some(source) = players
                    .archer(draw.owner)?
                    .filter(|s| s.same_life(&draw.source))
                else {
                    return Ok(None);
                };
                let survival = source.mode == GameMode::Survival;
                let mut bow = draw.stack.clone();
                let mut paid = None;
                let ammo = if draw.loaded() {
                    bow = charge(catalog, &bow, Vec::new())?;
                    if survival && !matches!(draw.loaded[0], ArrowAmmo::Rocket(_)) {
                        let first = &draw.loaded[0];
                        let item = catalog
                            .item_id(first.key())
                            .ok_or(InventoryServiceError::Unavailable("missing arrow"))?;
                        let patch = if let ArrowAmmo::Tipped(potion) = first {
                            let id = catalog.component_id("minecraft:potion_contents").ok_or(
                                InventoryServiceError::Unavailable("missing potion component"),
                            )?;
                            ValidatedPatch::new(
                                [(id, ComponentValue::PotionContents(potion.clone()))].into(),
                                Default::default(),
                                catalog,
                            )?
                        } else {
                            ValidatedPatch::default()
                        };
                        paid = Some(ItemStack::new(item, 1, patch)?);
                    }
                    draw.loaded
                } else {
                    let arrow = match find_ammo(inv, catalog, draw.crossbow) {
                        None if survival => return Ok(None),
                        None => ArrowAmmo::Normal,
                        Some((index, arrow)) => {
                            if survival && !(draw.infinity && arrow == ArrowAmmo::Normal) {
                                let old = inv.slots()[index]
                                    .as_ref()
                                    .ok_or(InventoryServiceError::Unavailable("arrow moved"))?;
                                paid = Some(old.with_count(1)?);
                                let next = (old.count() > 1)
                                    .then(|| old.with_count(old.count() - 1))
                                    .transpose()?;
                                inv.set_slot(catalog, index as i16, next)?;
                            }
                            arrow
                        }
                    };
                    if draw.crossbow {
                        let loaded =
                            charge(catalog, &bow, vec![arrow; if draw.multi { 3 } else { 1 }])?;
                        inv.set_slot(catalog, draw.slot as i16, Some(loaded))?;
                        return Ok(Some((source, Vec::new(), None)));
                    }
                    vec![arrow]
                };
                let replacement = if survival {
                    let wear = ammo
                        .iter()
                        .flat_map(|ammo| {
                            0..if matches!(ammo, ArrowAmmo::Rocket(_)) {
                                3
                            } else {
                                1
                            }
                        })
                        .filter(|_| {
                            draw.unbreaking == 0
                                || Uuid::new_v4()
                                    .as_u128()
                                    .is_multiple_of(1 + u128::from(draw.unbreaking))
                        })
                        .count() as u32;
                    if wear == 0 {
                        Some(bow)
                    } else {
                        crate::ignition_item::wear_item(catalog, &bow, wear)?
                    }
                } else {
                    Some(bow)
                };
                inv.set_slot(catalog, draw.slot as i16, replacement)?;
                Ok(Some((
                    source,
                    ammo,
                    paid.map(|stack| Recovery { service, stack }),
                )))
            })
            .await?;
        self.service
            .players
            .dispatch_batches(vec![(self.session.uuid, self.session.id, batch)])?;
        Ok(result)
    }
}
