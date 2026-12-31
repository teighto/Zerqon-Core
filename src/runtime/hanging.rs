//! What players and the rest of the world do with frames, paintings, armor
//! stands and end crystals.
use super::{garage::distance, *};
use crate::{
    item_drops::{Blow, Toll, hangs},
    props::{Body, Prop},
    tnt::{Blast, Source},
    vehicles::Ground,
};
use std::collections::BTreeMap;
use zerqon_blocks::{Aabb, Direction};
use zerqon_inventory::{Hand, ItemStack, UseOnRequest};
use zerqon_world::Dimension;

/// How strong a crystal bursts.
const BURST: f32 = 6.0;

impl State {
    pub(crate) async fn tick_props(&self, dimension: Dimension, tick: u64) -> Result<()> {
        match self.drops_in(dimension) {
            Some(drops) if drops.gallery_awake() => drops.tick_props(tick).await,
            _ => Ok(()),
        }
    }

    /// Blows up the crystal that somebody hit.
    pub(crate) async fn finish_toll(
        &self,
        dimension: Dimension,
        toll: Toll,
        by: Option<Uuid>,
    ) -> Result<()> {
        if let Some(crystal) = toll.crystal.filter(|_| dimension == Dimension::End) {
            self.crystal_struck(crystal, by);
        }
        let (Some(at), Some(tnt)) = (toll.burst, self.tnt_in(dimension)) else {
            return Ok(());
        };
        let blast = Blast {
            power: BURST,
            breaks: true,
            fire: false,
            source: Source::Block,
        };
        let [x, y, z] = at;
        let crystal = serde_json::json!({
            "type": "minecraft:end_crystal", "uuid": Uuid::new_v4(), "id": 0,
            "x": x, "y": y, "z": z, "yaw": 0.0, "pitch": 0.0,
            "motion_x": 0.0, "motion_y": 0.0, "motion_z": 0.0,
            "on_ground": true, "width": 2.0, "height": 2.0,
        });
        tnt.explode(at, blast, &crystal).await?;
        Ok(())
    }

    /// A click on something that stands or hangs, `height` above its feet.
    /// Returns nothing if the entity is something else, otherwise whether the
    /// hand moves.
    pub(crate) async fn use_prop(
        &self,
        (uuid, session): (Uuid, i32),
        target: i32,
        (hand, height): (Hand, f64),
        inventory: &InventoryHandle,
    ) -> Result<Option<bool>> {
        let Some(drops) = self.drops_in(self.dimension_of(uuid)) else {
            return Ok(None);
        };
        let Some(exhibit) = drops.exhibit(target).await else {
            return Ok(None);
        };
        let Some((mode, eye, reach)) = self.players.combat_pose(uuid, session)? else {
            return Ok(Some(false));
        };
        let prop = &exhibit.prop;
        if distance(eye, &exhibit.bounds) > reach + 3.0 {
            return Ok(Some(false));
        }
        if prop.body == Body::Interaction {
            return Ok(Some(prop.flag("response")));
        }
        let held = inventory.held_stack(hand)?;
        let changes = match prop.body {
            Body::Stand => {
                let tag = held.as_ref().map(|stack| inventory.item_key(stack));
                !prop.flag("Marker") && tag.transpose()?.as_deref() != Some("minecraft:name_tag")
            }
            body if body.frame() => {
                !prop.flag("Fixed") && (held.is_some() || prop.slots[0].is_some())
            }
            _ => false,
        };
        // Adventure players may dress a stand and turn an item, as in vanilla.
        if !changes || mode == crate::game_mode::GameMode::Spectator {
            return Ok(Some(false));
        }
        let action = mixed::ItemAction::Furnish {
            prop: exhibit.key,
            hand,
            height,
        };
        mixed::edit_item(self, uuid, session, Some(inventory), action).await?;
        Ok(Some(true))
    }

    /// Hits something that stands or hangs. Returns nothing if the entity is
    /// something else.
    pub(crate) async fn hit_prop(
        &self,
        (uuid, session): (Uuid, i32),
        target: i32,
        world: &impl zerqon_entities::WorldQuery,
    ) -> Result<Option<bool>> {
        let dimension = self.dimension_of(uuid);
        if let Some(mobs) = self.mobs_in(dimension)
            && let Some(at) = mobs.knot(target)?
        {
            let land = self.world_in(dimension).ok_or("World unavailable")?;
            if !self.forbidden(uuid, land).covers(at) {
                mobs.strike_knot((uuid, session), at).await?;
            }
            return Ok(Some(false));
        }
        let Some(drops) = self.drops_in(dimension) else {
            return Ok(None);
        };
        let Some(exhibit) = drops.exhibit(target).await else {
            return Ok(None);
        };
        let Some((mode, eye, reach)) = self.players.combat_pose(uuid, session)? else {
            return Ok(Some(false));
        };
        if distance(eye, &exhibit.bounds) > reach + 3.0 {
            return Ok(Some(false));
        }
        let builds = mode.builds() || exhibit.prop.body == Body::Crystal;
        let strike = self.players.begin_mob_attack(uuid, session, None, world)?;
        let guarded = self.guards(uuid, dimension, &exhibit.bounds)?;
        if !builds || guarded || strike.amount <= 0.0 {
            return Ok(Some(false));
        }
        let creative = mode == crate::game_mode::GameMode::Creative;
        let toll = drops.knock(target, Blow::Hand { creative }).await?;
        let toll = toll.unwrap_or_default();
        self.finish_toll(dimension, toll, Some(uuid)).await?;
        Ok(Some(toll.hurt && !creative))
    }

    /// Whether the player holds something that this module puts into the world.
    pub(crate) fn holds_prop(&self, inventory: &InventoryHandle, hand: Hand) -> Result<bool> {
        Ok(self.held_prop(inventory, hand)?.is_some())
    }

    fn held_prop(
        &self,
        inventory: &InventoryHandle,
        hand: Hand,
    ) -> Result<Option<(Body, ItemStack)>> {
        let Some(stack) = inventory.held_stack(hand)? else {
            return Ok(None);
        };
        let body = Body::named(&inventory.item_key(&stack)?);
        Ok(body
            .filter(|body| body.placeable())
            .map(|body| (body, stack)))
    }

    /// Puts what the hand holds onto a block. Returns whether it did; if not,
    /// the click belongs to the block.
    pub(crate) async fn place_prop(
        &self,
        (uuid, session): (Uuid, i32),
        inventory: &InventoryHandle,
        request: &UseOnRequest,
    ) -> Result<bool> {
        let Some((body, stack)) = self.held_prop(inventory, request.hand)? else {
            return Ok(false);
        };
        let Some((_, eye, _)) = self.players.combat_pose(uuid, session)? else {
            return Ok(false);
        };
        let dimension = self.dimension_of(uuid);
        let ground = self.terrain_of(dimension)?;
        let clicked = [request.block.x, request.block.y, request.block.z];
        let face = Direction::from_id(request.face as u8).ok_or("Unknown side of a block")?;
        let Some(block) = ground.block(clicked) else {
            return Ok(false);
        };
        let whole = |at: [i32; 3]| Aabb {
            min: at.map(f64::from),
            max: at.map(|axis| f64::from(axis) + 1.0),
        };
        if distance(eye, &whole(clicked)) > 6.0
            || block.interactive() && !self.players.is_sneaking(uuid, session)?
        {
            return Ok(false);
        }
        let ahead = crate::props::way(face);
        let beside = std::array::from_fn(|axis| clicked[axis] + ahead[axis]);
        let at = if body == Body::Stand && block.replaceable() {
            clicked
        } else {
            beside
        };
        let (Some(room), true) = (ground.block(at), dimension.contains_y(at[1])) else {
            return Ok(false);
        };
        let drops = self.drops_in(dimension).ok_or("Items are unavailable")?;
        let mut prop = match body {
            Body::Stand => {
                if face == Direction::Down {
                    return Ok(false);
                }
                let yaw = self.players.saved_location(uuid, session)?.yaw;
                // It looks at the player, in steps of an eighth.
                let away = yaw.rem_euclid(360.0) - 180.0;
                let yaw = ((away + 22.5) / 45.0).floor() * 45.0;
                let [x, y, z] = at.map(f64::from);
                let stand = Prop::new(body, [x + 0.5, y, z + 0.5], yaw);
                let bounds = stand.bounds(self.data.as_ref().ok_or("Data unavailable")?);
                if !ground.free(bounds, &mut Vec::new())
                    || self.occupied(dimension, &bounds).await?
                {
                    return Ok(false);
                }
                stand
            }
            Body::Crystal => {
                let base = matches!(block.key(), "minecraft:obsidian" | "minecraft:bedrock");
                let above = [clicked[0], clicked[1] + 1, clicked[2]];
                let free = ground.block(above).is_some_and(|block| block.is_air());
                let mut cell = whole(above);
                cell.max[1] += 1.0;
                if !base || !free || self.occupied(dimension, &cell).await? {
                    return Ok(false);
                }
                let [x, y, z] = above.map(f64::from);
                let mut crystal = Prop::new(body, [x + 0.5, y, z + 0.5], 0.0);
                let bottom = crate::nbt::Nbt::Byte(0);
                crystal.extra.insert("ShowBottom".into(), bottom);
                crystal
            }
            _ => {
                if body == Body::Painting && !face.horizontal()
                    || room.key() == "minecraft:void_air"
                {
                    return Ok(false);
                }
                let mut prop = Prop::hung(body, at, face);
                if body == Body::Painting
                    && !self.choose_painting(&mut prop, &ground, drops).await?
                {
                    return Ok(false);
                }
                prop
            }
        };
        if let Some(name) = crate::carried::title(&stack) {
            prop.extra
                .insert("CustomName".into(), crate::nbt::Nbt::from(&name));
        }
        if body.hangs() {
            let data = self.data.as_ref().ok_or("Data unavailable")?;
            let fits = hangs(&prop, &ground, data, &mut Vec::new()) == Some(true);
            if !fits || drops.crowded(&prop).await {
                return Ok(false);
            }
        }
        let data = self.data.as_ref().ok_or("Data unavailable")?;
        if self.guards(uuid, dimension, &whole(clicked))?
            || self.guards(uuid, dimension, &prop.bounds(data))?
        {
            return Ok(false);
        }
        let cell = prop.position.map(|axis| axis.floor() as i32);
        let action = mixed::ItemAction::Exhibit {
            prop: Box::new(prop),
            hand: request.hand,
            expected: stack,
        };
        mixed::edit_item(self, uuid, session, Some(inventory), action).await?;
        if body == Body::Crystal && dimension == Dimension::End {
            self.crystal_placed();
        }
        let (sound, how) = match body {
            Body::Frame => ("minecraft:entity.item_frame.place", [1.0, 1.0]),
            Body::GlowFrame => ("minecraft:entity.glow_item_frame.place", [1.0, 1.0]),
            Body::Painting => ("minecraft:entity.painting.place", [1.0, 1.0]),
            Body::Stand => ("minecraft:entity.armor_stand.place", [0.75, 0.8]),
            _ => return Ok(true),
        };
        if let Some(world) = self.world_in(dimension) {
            let blocks = super::noise::BLOCK_SOUNDS;
            world.make_noise(&[Noise::sound(sound, blocks, cell, how, None)])?;
        }
        Ok(true)
    }

    /// One of the largest paintings that fit here.
    async fn choose_painting(
        &self,
        prop: &mut Prop,
        ground: &Ground,
        drops: &Arc<crate::item_drops::ItemDrops>,
    ) -> Result<bool> {
        let data = self.data.as_ref().ok_or("Data unavailable")?;
        let mut fitting: Vec<([i32; 2], Prop)> = Vec::new();
        let mut known: BTreeMap<[i32; 2], bool> = BTreeMap::new();
        let mut scratch = Vec::new();
        for (name, size) in data.paintings() {
            let mut chosen = prop.clone();
            chosen.extra.insert("variant".into(), name.into());
            chosen.settle(data);
            let fits = match known.get(&size) {
                Some(fits) => *fits,
                None => {
                    let fits = hangs(&chosen, ground, data, &mut scratch) == Some(true)
                        && !drops.crowded(&chosen).await;
                    known.insert(size, fits);
                    fits
                }
            };
            if fits {
                fitting.push((size, chosen));
            }
        }
        let area = |size: &[i32; 2]| size[0] * size[1];
        let most = fitting.iter().map(|(size, _)| area(size)).max();
        fitting.retain(|(size, _)| Some(area(size)) == most);
        if fitting.is_empty() {
            return Ok(false);
        }
        let index = crate::loot::Dice::random().below(fitting.len() as u32) as usize;
        *prop = fitting.swap_remove(index).1;
        Ok(true)
    }

    /// Whether a player, a mob, a vehicle or something standing is in a box.
    async fn occupied(&self, dimension: Dimension, room: &Aabb) -> Result<bool> {
        let touches = |body: &Aabb| {
            (0..3).all(|axis| {
                body.min[axis] < room.max[axis] - 1e-7 && body.max[axis] > room.min[axis] + 1e-7
            })
        };
        let players = self.players.snapshots_in(dimension)?;
        if players.iter().any(|player| {
            let [x, y, z] = player.position.xyz;
            touches(&Aabb {
                min: [x - 0.3, y, z - 0.3],
                max: [x + 0.3, y + 1.8, z + 0.3],
            })
        }) {
            return Ok(true);
        }
        let middle = std::array::from_fn(|axis| (room.min[axis] + room.max[axis]) / 2.0);
        if let Some(mobs) = self.mobs_in(dimension)
            && mobs.blockers_near(middle)?.iter().any(touches)
        {
            return Ok(true);
        }
        let Some(drops) = self.drops_in(dimension) else {
            return Ok(false);
        };
        let standing = drops.targets().await;
        Ok(standing.iter().any(|(_, body)| touches(body)))
    }
}
