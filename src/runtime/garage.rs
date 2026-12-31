//! What players and the rest of the world do with minecarts and boats.
use super::*;
use crate::{
    item_drops::REACH,
    tnt::{Blast, Source},
    vehicles::{Body, Ground, Kind, Vehicle},
};
use zerqon_inventory::Hand;
use zerqon_world::Dimension;

impl State {
    /// Moves the vehicles of one world with everybody in them.
    pub(crate) async fn tick_vehicles(&self, dimension: Dimension, tick: u64) -> Result<()> {
        let Some(drops) = self.drops_in(dimension) else {
            return Ok(());
        };
        if let Some(world) = self.world_in(dimension) {
            for wagon in world.take_wagons(4)? {
                let items = self.items.as_ref().ok_or("Items are unavailable")?;
                // A full world has no room for one more.
                if let Err(error) = drops.launch(wagon.build(items)?).await {
                    tracing::debug!(%error, at = ?wagon.at, "A minecart of a structure is missing");
                }
            }
        }
        if let Some(world) = self.world_in(dimension) {
            for hung in world.take_frames(4)? {
                let items = self.items.as_ref().ok_or("Items are unavailable")?;
                let item = items.item_id(hung.item).ok_or("an unknown framed item")?;
                let mut frame =
                    crate::props::Prop::hung(crate::props::Body::Frame, hung.at, hung.facing);
                frame.slots[0] = Some(zerqon_inventory::ItemStack::new(
                    item,
                    1,
                    Default::default(),
                )?);
                if let Err(error) = drops.exhibit_new(frame).await {
                    tracing::debug!(%error, at = ?hung.at, "A frame of a structure is missing");
                }
            }
        }
        if !drops.fleet_awake() {
            return Ok(());
        }
        let mobs = self.mobs_in(dimension);
        let present = match mobs {
            Some(mobs) => mobs.presences()?,
            None => Vec::new(),
        };
        let voyage = drops.tick_vehicles(tick, present).await?;
        if let Some(mobs) = mobs {
            mobs.set_seats(&voyage.seats)?;
            for (id, position) in voyage.landed {
                let edit = zerqon_entities::MobEdit {
                    position: Some(position),
                    ..Default::default()
                };
                mobs.edit_all(vec![id], edit).await?;
            }
        }
        if let Some(tnt) = self.tnt_in(dimension) {
            for (at, power, primed) in voyage.blasts {
                let blast = Blast {
                    power,
                    breaks: true,
                    fire: false,
                    source: if primed { Source::Cart } else { Source::Tnt },
                };
                let [x, y, z] = at;
                let cart = serde_json::json!({
                    "type": "minecraft:tnt_minecart", "uuid": Uuid::new_v4(), "id": 0,
                    "x": x, "y": y, "z": z, "yaw": 0.0, "pitch": 0.0,
                    "motion_x": 0.0, "motion_y": 0.0, "motion_z": 0.0,
                    "on_ground": true, "width": 0.98, "height": 0.7,
                });
                if let Err(error) = tnt.explode(at, blast, &cart).await {
                    tracing::warn!(%error, "Explosion of a minecart failed");
                }
            }
        }
        Ok(())
    }

    /// A click on a vehicle. Returns nothing if the entity is something else,
    /// otherwise whether the hand moves.
    pub(crate) async fn use_vehicle(
        &self,
        (uuid, session): (Uuid, i32),
        target: i32,
        hand: Hand,
        inventory: &InventoryHandle,
    ) -> Result<Option<bool>> {
        let Some(drops) = self.drops_in(self.dimension_of(uuid)) else {
            return Ok(None);
        };
        let Some(sight) = drops.sight(target).await else {
            return Ok(None);
        };
        let Some((_, eye, reach)) = self.players.combat_pose(uuid, session)? else {
            return Ok(Some(false));
        };
        if distance(eye, &sight.bounds) > reach + 3.0 {
            return Ok(Some(false));
        }
        let sneaking = self.players.is_sneaking(uuid, session)?;
        let body = sight.kind.body();
        let holds = sight.kind.hold().is_some();
        if body == Body::FurnaceCart {
            let action = mixed::ItemAction::Stoke {
                vehicle: sight.key,
                hand,
            };
            mixed::edit_item(self, uuid, session, Some(inventory), action).await?;
            return Ok(Some(true));
        }
        if holds && (!sight.kind.boat() || sneaking || sight.riders >= sight.kind.seats()) {
            let action = mixed::ItemAction::OpenCargo { vehicle: sight.key };
            mixed::edit_item(self, uuid, session, Some(inventory), action).await?;
            return Ok(Some(true));
        }
        if sneaking || sight.kind.seats() == 0 {
            return Ok(Some(false));
        }
        drops.embark(target, uuid, session).await.map(Some)
    }

    /// Hits a vehicle. Returns nothing if the entity is something else.
    pub(crate) async fn hit_vehicle(
        &self,
        (uuid, session): (Uuid, i32),
        target: i32,
        world: &impl zerqon_entities::WorldQuery,
    ) -> Result<Option<bool>> {
        let Some(drops) = self.drops_in(self.dimension_of(uuid)) else {
            return Ok(None);
        };
        let Some(sight) = drops.sight(target).await else {
            return Ok(None);
        };
        let Some((mode, eye, reach)) = self.players.combat_pose(uuid, session)? else {
            return Ok(Some(false));
        };
        if distance(eye, &sight.bounds) > reach + 3.0 {
            return Ok(Some(false));
        }
        let strike = self.players.begin_mob_attack(uuid, session, None, world)?;
        if strike.amount <= 0.0 {
            return Ok(Some(false));
        }
        let creative = mode == crate::game_mode::GameMode::Creative;
        drops.strike(target, strike.amount, creative, false).await?;
        Ok(Some(!creative))
    }

    fn held_vehicle(
        &self,
        inventory: &InventoryHandle,
        hand: Hand,
    ) -> Result<Option<(Kind, zerqon_inventory::ItemStack)>> {
        let Some(stack) = inventory.held_stack(hand)? else {
            return Ok(None);
        };
        let kind = Kind::named(&inventory.item_key(&stack)?);
        Ok(kind.map(|kind| (kind, stack)))
    }

    /// Whether the player holds a minecart, or with `boat` a boat.
    pub(crate) fn holds_vehicle(
        &self,
        inventory: &InventoryHandle,
        hand: Hand,
        boat: bool,
    ) -> Result<bool> {
        let held = self.held_vehicle(inventory, hand)?;
        Ok(held.is_some_and(|(kind, _)| kind.boat() == boat))
    }

    pub(super) fn terrain_of(&self, dimension: Dimension) -> Result<Ground> {
        let world = self.world_in(dimension).ok_or("World unavailable")?;
        Ok(Ground {
            chunks: world.chunk_index()?,
            blocks: Arc::clone(self.blocks.as_ref().ok_or("block catalog unavailable")?),
            dimension,
        })
    }

    /// Puts the minecart in the hand on a rail.
    pub(crate) async fn place_cart(
        &self,
        (uuid, session): (Uuid, i32),
        inventory: &InventoryHandle,
        hand: Hand,
        at: [i32; 3],
    ) -> Result<bool> {
        let Some((kind, stack)) = self
            .held_vehicle(inventory, hand)?
            .filter(|(k, _)| !k.boat())
        else {
            return Ok(false);
        };
        let Some((_, eye, _)) = self.players.combat_pose(uuid, session)? else {
            return Ok(false);
        };
        let ground = self.terrain_of(self.dimension_of(uuid))?;
        let Some(rail) = ground.rail(at) else {
            return Ok(false);
        };
        let [x, y, z] = at.map(f64::from);
        let cell = zerqon_blocks::Aabb {
            min: [x, y, z],
            max: [x + 1.0, y + 1.0, z + 1.0],
        };
        if distance(eye, &cell) > 6.0 {
            return Ok(false);
        }
        let slope = rail
            .property("shape")
            .is_some_and(|shape| shape.starts_with("ascending"));
        let height = 0.0625 + if slope { 0.5 } else { 0.0 };
        let cart = Vehicle::new(kind, [x + 0.5, y + height, z + 0.5], 0.0);
        self.launch_from_hand(uuid, session, inventory, (hand, stack), cart)
            .await?;
        Ok(true)
    }

    /// Puts the boat in the hand where the player looks.
    pub(crate) async fn place_boat(
        &self,
        (uuid, session): (Uuid, i32),
        inventory: &InventoryHandle,
        hand: Hand,
        [yaw, pitch]: [f32; 2],
    ) -> Result<bool> {
        let Some((kind, stack)) = self
            .held_vehicle(inventory, hand)?
            .filter(|(k, _)| k.boat())
        else {
            return Ok(false);
        };
        let Some((mode, eye, _)) = self.players.combat_pose(uuid, session)? else {
            return Ok(false);
        };
        let ground = self.terrain_of(self.dimension_of(uuid))?;
        let creative = mode == crate::game_mode::GameMode::Creative;
        let reach = if creative { 5.0 } else { 4.5 };
        let Some(at) = ground.look(eye, [yaw, pitch], reach) else {
            return Ok(false);
        };
        let boat = Vehicle::new(kind, at, yaw);
        if !ground.free(boat.bounds(), &mut Vec::new()) {
            return Ok(false);
        }
        self.launch_from_hand(uuid, session, inventory, (hand, stack), boat)
            .await?;
        Ok(true)
    }

    async fn launch_from_hand(
        &self,
        uuid: Uuid,
        session: i32,
        inventory: &InventoryHandle,
        (hand, stack): (Hand, zerqon_inventory::ItemStack),
        mut vehicle: Vehicle,
    ) -> Result<()> {
        vehicle.name = crate::carried::title(&stack);
        let action = mixed::ItemAction::Launch {
            vehicle: Box::new(vehicle),
            hand,
            expected: stack,
        };
        mixed::edit_item(self, uuid, session, Some(inventory), action).await
    }
}

/// How far a point is from a body.
pub(super) fn distance(from: [f64; 3], body: &zerqon_blocks::Aabb) -> f64 {
    (0..3)
        .map(|axis| (from[axis] - from[axis].clamp(body.min[axis], body.max[axis])).powi(2))
        .sum::<f64>()
        .sqrt()
}

/// Where a vehicle that is being used may be seen from.
pub(super) fn within_reach(from: [f64; 3], vehicle: &Vehicle) -> bool {
    (0..3)
        .map(|axis| (from[axis] - vehicle.position[axis]).powi(2))
        .sum::<f64>()
        <= REACH * REACH
}
