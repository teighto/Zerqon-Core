use super::*;
use zerqon_inventory::{ComponentValue, Hand, Slot};

const EMPTY: &str = "minecraft:bucket";
const FILLED: &str = "minecraft:sulfur_cube_bucket";
const DATA: &str = "minecraft:bucket_entity_data";

pub(crate) struct MobTrade {
    revision: InventoryRevision,
    slots: Vec<(i16, Slot, Slot)>,
}

fn cube_tag(health: f32, age: i32) -> Vec<u8> {
    // Unnamed compound. The generic Bucketable and sulfur cube fields differ
    // in capitalization in the 26.3 save format.
    let mut tag = b"\x0a\x05\x00\x06Health".to_vec();
    tag.extend_from_slice(&health.to_be_bytes());
    tag.extend_from_slice(b"\x03\x00\x03age");
    tag.extend_from_slice(&age.to_be_bytes());
    tag.extend_from_slice(b"\x01\x00\x0aage_locked\x00\x00");
    tag
}

fn read_cube_tag(tag: &[u8]) -> Result<(f32, i32), InventoryServiceError> {
    const INVALID: InventoryServiceError =
        InventoryServiceError::Unavailable("invalid or unsupported sulfur cube data");
    let mut data = tag.strip_prefix(&[10]).ok_or(INVALID)?;
    let (mut health, mut age, mut locked) = (None, None, false);
    while data != [0] {
        if let Some(fields) = data.strip_prefix(b"\x05\x00\x06Health") {
            let (value, tail) = fields.split_first_chunk().ok_or(INVALID)?;
            if health.replace(f32::from_be_bytes(*value)).is_some() {
                return Err(INVALID);
            }
            data = tail;
        } else if let Some(fields) = data.strip_prefix(b"\x03\x00\x03age") {
            let (value, tail) = fields.split_first_chunk().ok_or(INVALID)?;
            if age.replace(i32::from_be_bytes(*value)).is_some() {
                return Err(INVALID);
            }
            data = tail;
        } else if let Some(tail) = data.strip_prefix(b"\x01\x00\x0aage_locked\x00")
            && !locked
        {
            locked = true;
            data = tail;
        } else {
            // Never silently erase unknown tags or copy arbitrary entity data into a mob.
            return Err(INVALID);
        }
    }
    let age = age.unwrap_or_default();
    Ok((health.unwrap_or(if age < 0 { 4.0 } else { 8.0 }), age))
}

#[cfg(test)]
#[test]
fn sulfur_cube_bucket_tags_preserve_baby_age_and_reject_unknown_fields() {
    let tag = cube_tag(3.75, -121);
    assert_eq!(read_cube_tag(&tag).unwrap(), (3.75, -121));
    for size in 0..tag.len() {
        assert!(read_cube_tag(&tag[..size]).is_err());
    }
    assert!(read_cube_tag(&[10, 1, 0, 1, b'X', 1, 0]).is_err());
}

impl InventoryHandle {
    pub(crate) fn sulfur_cube_data(
        &self,
        stack: &ItemStack,
    ) -> Result<(f32, i32), InventoryServiceError> {
        let catalog = &self.service.catalog;
        if catalog.item(stack.item())?.key != FILLED {
            return Err(InventoryServiceError::Unavailable(
                "sulfur cube bucket required",
            ));
        }
        let id = catalog
            .component_id(DATA)
            .ok_or(InventoryServiceError::Unavailable("missing bucket data"))?;
        match stack.patch().added().get(&id) {
            Some(ComponentValue::BucketEntityData(tag)) => read_cube_tag(tag),
            None if !stack.patch().removed().contains(&id) => Ok((8., 0)),
            _ => Err(InventoryServiceError::Unavailable(
                "missing bucket contents",
            )),
        }
    }

    pub(crate) async fn exchange_mob_bucket(
        &self,
        hand: Hand,
        expected: ItemStack,
        capture: Option<(f32, i32)>,
    ) -> Result<MobTrade, InventoryServiceError> {
        self.trade_bucket(hand, expected, capture, None).await
    }

    pub(crate) async fn milk_cow(
        &self,
        hand: Hand,
        expected: ItemStack,
    ) -> Result<MobTrade, InventoryServiceError> {
        let milk = Some((EMPTY, "minecraft:milk_bucket"));
        self.trade_bucket(hand, expected, None, milk).await
    }

    pub(crate) async fn milk_mooshroom(
        &self,
        hand: Hand,
        expected: ItemStack,
    ) -> Result<MobTrade, InventoryServiceError> {
        let stew = Some(("minecraft:bowl", "minecraft:mushroom_stew"));
        self.trade_bucket(hand, expected, None, stew).await
    }

    async fn trade_bucket(
        &self,
        hand: Hand,
        expected: ItemStack,
        capture: Option<(f32, i32)>,
        milk: Option<(&'static str, &'static str)>,
    ) -> Result<MobTrade, InventoryServiceError> {
        self.mob_trade(
            hand,
            expected,
            move |inventory, catalog, creative, index, held| {
                let (required, produced, patch) = if let Some((empty, full)) = milk {
                    (empty, full, ValidatedPatch::default())
                } else if let Some((health, age)) = capture {
                    let id = catalog
                        .component_id(DATA)
                        .ok_or(InventoryServiceError::Unavailable("missing bucket data"))?;
                    let patch = ValidatedPatch::new(
                        [(id, ComponentValue::BucketEntityData(cube_tag(health, age)))].into(),
                        Default::default(),
                        catalog,
                    )?;
                    (EMPTY, FILLED, patch)
                } else {
                    (FILLED, EMPTY, ValidatedPatch::default())
                };
                if catalog.item(held.item())?.key != required {
                    return Err(InventoryServiceError::Unavailable("wrong bucket"));
                }
                let result = ItemStack::new(
                    catalog
                        .item_id(produced)
                        .ok_or(InventoryServiceError::Unavailable("missing bucket item"))?,
                    1,
                    patch,
                )?;
                if !creative && held.count() == 1 {
                    inventory.set_slot(catalog, index, Some(result))?;
                } else if !creative
                    || ((capture.is_some() || milk.is_some())
                        && !inventory.slots()[9..]
                            .iter()
                            .flatten()
                            .any(|slot| slot.same_kind(&result)))
                {
                    if !creative {
                        inventory.set_slot(
                            catalog,
                            index,
                            Some(held.with_count(held.count() - 1)?),
                        )?;
                    }
                    let policy = InventoryPolicy {
                        creative,
                        can_interact: true,
                        allow_drops: false,
                    };
                    if inventory.insert_pickup(catalog, &result, policy)?.inserted != 1 {
                        return Err(InventoryServiceError::Unavailable(
                            "no space for a filled bucket",
                        ));
                    }
                }
                Ok(())
            },
        )
        .await
    }

    pub(crate) async fn use_shears(
        &self,
        hand: Hand,
        expected: ItemStack,
    ) -> Result<MobTrade, InventoryServiceError> {
        self.mob_trade(
            hand,
            expected,
            |inventory, catalog, creative, index, held| {
                if catalog.item(held.item())?.key != "minecraft:shears" {
                    return Err(InventoryServiceError::Unavailable("shears required"));
                }
                if !creative {
                    inventory.set_slot(
                        catalog,
                        index,
                        crate::ignition_item::wear_tool(catalog, held)?,
                    )?;
                }
                Ok(())
            },
        )
        .await
    }

    pub(crate) async fn consume_ignition(
        &self,
        hand: Hand,
        expected: ItemStack,
    ) -> Result<MobTrade, InventoryServiceError> {
        self.mob_trade(
            hand,
            expected,
            |inventory, catalog, creative, index, held| {
                let after = crate::ignition_item::after_ignition(catalog, held, creative)?;
                if !creative {
                    inventory.set_slot(catalog, index, after)?;
                }
                Ok(())
            },
        )
        .await
    }

    pub(crate) async fn consume_hand(
        &self,
        hand: Hand,
        expected: ItemStack,
    ) -> Result<MobTrade, InventoryServiceError> {
        self.mob_trade(
            hand,
            expected,
            |inventory, catalog, creative, index, held| {
                if !creative {
                    let rest = (held.count() > 1)
                        .then(|| held.with_count(held.count() - 1))
                        .transpose()?;
                    inventory.set_slot(catalog, index, rest)?;
                }
                Ok(())
            },
        )
        .await
    }

    async fn mob_trade(
        &self,
        hand: Hand,
        expected: ItemStack,
        apply: impl FnOnce(
            &mut PlayerInventory,
            &ItemCatalog,
            bool,
            i16,
            &ItemStack,
        ) -> Result<(), InventoryServiceError>
        + Send
        + 'static,
    ) -> Result<MobTrade, InventoryServiceError> {
        let (batch, slots) = self
            .service
            .change_with_result(Arc::clone(&self.session), None, move |current, catalog| {
                let index = match hand {
                    Hand::Main => 36 + usize::from(current.selected()),
                    Hand::Off => 45,
                };
                if current.slots()[index].as_ref() != Some(&expected) {
                    return Err(InventoryServiceError::Unavailable("held item changed"));
                }
                let before = current.slots().to_vec();
                let creative = current.0.record.game_mode == GameMode::Creative;
                apply(current, catalog, creative, index as i16, &expected)?;
                Ok(before
                    .into_iter()
                    .zip(current.slots())
                    .enumerate()
                    .filter_map(|(slot, (old, new))| {
                        (old != *new).then(|| (slot as i16, old, new.clone()))
                    })
                    .collect())
            })
            .await?;
        let revision = batch
            .inventory_revision()
            .ok_or(InventoryServiceError::Unavailable(
                "missing inventory revision",
            ))?;
        self.publish_trade(batch);
        Ok(MobTrade { revision, slots })
    }

    pub(crate) async fn restore_mob_trade(
        &self,
        trade: MobTrade,
    ) -> Result<(), InventoryServiceError> {
        if trade.slots.is_empty() {
            return Ok(());
        }
        let (batch, ()) = self
            .service
            .change_with_result(
                Arc::clone(&self.session),
                Some(trade.revision),
                move |current, catalog| {
                    for (slot, old, expected) in trade.slots {
                        if current.slots()[slot as usize] != expected {
                            return Err(InventoryServiceError::Unavailable(
                                "mob interaction slot changed",
                            ));
                        }
                        current.set_slot(catalog, slot, old)?;
                    }
                    Ok(())
                },
            )
            .await?;
        self.publish_trade(batch);
        Ok(())
    }

    fn publish_trade(&self, batch: PacketBatch) {
        if let Err(error) =
            self.service
                .players
                .dispatch_batches(vec![(self.session.uuid, self.session.id, batch)])
        {
            tracing::warn!(%error, "Mob interaction inventory committed but delivery failed");
        }
    }
}
