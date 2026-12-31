//! Filling a glass bottle: with water, or with the breath of a dragon.
use super::{noise::Noise, *};
use zerqon_inventory::{ComponentValue, Hand, ItemStack, PotionContents};

const NEUTRAL: i32 = 6;

impl State {
    /// Fills the bottle in this hand. Returns whether there was something.
    pub(crate) async fn fill_bottle(
        &self,
        (uuid, session): (Uuid, i32),
        inventory: &InventoryHandle,
        hand: Hand,
        angles: [f32; 2],
    ) -> Result<bool> {
        let Some(stack) = inventory.held_stack(hand)? else {
            return Ok(false);
        };
        let Some((mode, eye, _)) = self.players.combat_pose(uuid, session)? else {
            return Ok(false);
        };
        let dimension = self.dimension_of(uuid);
        let world = self.world_in(dimension).ok_or("World unavailable")?;
        let items = self.items.as_ref().ok_or("Items are unavailable")?;
        let blocks = self.blocks.as_ref().ok_or("Blocks are unavailable")?;
        let feet = self.players.saved_location(uuid, session)?.xyz;
        let at = feet.map(|axis| axis.floor() as i32);
        let item = |name: &str| -> Result<ItemStack> {
            let id = items.item_id(name).ok_or("Unknown item")?;
            Ok(ItemStack::new(id, 1, Default::default())?)
        };
        let breath = self.throwables.breath_at(dimension, feet)?;
        let (result, sound, except) = if breath {
            let result = item("minecraft:dragon_breath")?;
            (result, "minecraft:item.bottle.fill_dragonbreath", None)
        } else {
            let chunks = world.nearby_chunks(eye[0], eye[2])?;
            let view = crate::mobs::ChunkView::new(chunks, Arc::clone(blocks));
            let Some(water) = view.water_ahead(dimension, mode, eye, angles)? else {
                return Ok(false);
            };
            if self.forbidden(uuid, world).covers(water) {
                return Ok(false);
            }
            let contents = ComponentValue::PotionContents(PotionContents {
                potion: Some(0),
                color: None,
                effects: Vec::new(),
                custom_name: None,
            });
            let result = items.with_component(&item("minecraft:potion")?, contents)?;
            (result, "minecraft:item.bottle.fill", Some(uuid))
        };
        let action = mixed::ItemAction::Bottle {
            hand,
            expected: stack,
            result,
        };
        mixed::edit_item(self, uuid, session, Some(inventory), action).await?;
        if breath {
            self.throwables.drain_breath(dimension, feet)?;
        }
        world.make_noise(&[Noise::sound(sound, NEUTRAL, at, [1.0, 1.0], except)])?;
        Ok(true)
    }
}
