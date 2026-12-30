//! What plugins do to mobs, and what they show to clients around a place.
use super::{
    effects::{name, number, point},
    queries::{integer, position as block_position, text},
    *,
};
use crate::{entity_packets, players::Position};
use bytes::Bytes;
use zerqon_blocks::trees::Tree;
use zerqon_entities::MobEdit;
use zerqon_protocol::codec::put_varint;
use zerqon_world::Dimension;

pub(in crate::runtime) fn particle(state: &State, action: &Value) -> Result<Vec<u8>> {
    let kind = text(action, "particle")?;
    let mut packet = vec![48, u8::from(action["force"] == true), 0];
    for axis in point(action)? {
        packet.extend_from_slice(&axis.to_be_bytes());
    }
    for field in ["dx", "dy", "dz", "speed"] {
        packet.extend_from_slice(&(number(action, field)? as f32).to_be_bytes());
    }
    packet.extend_from_slice(&integer(action, "count")?.clamp(0, 16_384).to_be_bytes());
    let id = state
        .data
        .as_ref()
        .and_then(|data| data.particle_type(kind))
        .ok_or("Unknown particle")?;
    put_varint(id, &mut packet);
    let data = &action["data"];
    let color = |field: &str| data[field].as_i64().unwrap_or(0xff_ffff) as i32;
    let scale = data["scale"].as_f64().unwrap_or(1.0) as f32;
    match kind {
        "minecraft:block"
        | "minecraft:block_marker"
        | "minecraft:falling_dust"
        | "minecraft:dust_pillar"
        | "minecraft:block_crumble" => {
            let block = data["block"].as_str().unwrap_or("minecraft:stone");
            put_varint(state.block_state(block)? as i32, &mut packet);
        }
        "minecraft:dust" => {
            packet.extend_from_slice(&color("color").to_be_bytes());
            packet.extend_from_slice(&scale.to_be_bytes());
        }
        "minecraft:dust_color_transition" => {
            packet.extend_from_slice(&color("color").to_be_bytes());
            packet.extend_from_slice(&color("to_color").to_be_bytes());
            packet.extend_from_slice(&scale.to_be_bytes());
        }
        "minecraft:entity_effect" | "minecraft:tinted_leaves" | "minecraft:flash" => {
            packet.extend_from_slice(&color("color").to_be_bytes());
        }
        "minecraft:item" => {
            let item = state.paper_item(&data["item"])?;
            let catalog = state.items.as_ref().ok_or("Items are unavailable")?;
            zerqon_inventory::encode_server_stack(&item, catalog, &mut packet)?;
        }
        "minecraft:sculk_charge" => {
            let roll = data["value"].as_f64().unwrap_or(0.0) as f32;
            packet.extend_from_slice(&roll.to_be_bytes());
        }
        "minecraft:shriek" => put_varint(data["value"].as_i64().unwrap_or(0) as i32, &mut packet),
        "minecraft:dragon_breath" => {
            let power = data["value"].as_f64().unwrap_or(1.0) as f32;
            packet.extend_from_slice(&power.to_be_bytes());
        }
        "minecraft:effect" | "minecraft:instant_effect" => {
            packet.extend_from_slice(&color("color").to_be_bytes());
            packet.extend_from_slice(&1.0_f32.to_be_bytes());
        }
        "minecraft:vibration" | "minecraft:trail" => {
            return Err("This particle needs a target the server cannot send yet".into());
        }
        _ => {}
    }
    Ok(packet)
}

pub(super) fn world_event(state: &State, action: &Value) -> Result<Vec<u8>> {
    let data = match action["block"].as_str() {
        Some(block) => state.block_state(block)? as i32,
        None => action["data"].as_i64().unwrap_or(0) as i32,
    };
    let mut packet = vec![47];
    packet.extend_from_slice(&integer(action, "event")?.to_be_bytes());
    packet
        .extend_from_slice(&crate::runtime::packed_position(block_position(action)?).to_be_bytes());
    packet.extend_from_slice(&data.to_be_bytes());
    packet.push(0);
    Ok(packet)
}

impl State {
    /// Finds the dimension in which a mob lives.
    fn paper_mob(&self, id: i32) -> Option<&Arc<crate::mobs::Mobs>> {
        [Dimension::Overworld, Dimension::Nether, Dimension::End]
            .into_iter()
            .filter_map(|dimension| self.mobs_in(dimension))
            .find(|mobs| mobs.contains(id))
    }

    pub(super) async fn paper_entity_change(&self, kind: &str, action: &Value) -> Result<()> {
        let id = integer(action, "entity")?;
        if let Some(player) = self.player_by_entity(id)? {
            let packet = match kind {
                "set_velocity" => entity_packets::entity_motion(id, point(action)?)?,
                "teleport_entity" => {
                    let world = self.paper_world(action)?;
                    let to = Position {
                        xyz: point(action)?,
                        yaw: number(action, "yaw")? as f32,
                        pitch: number(action, "pitch")? as f32,
                        on_ground: false,
                    };
                    self.players
                        .teleport_in(player.uuid, Some(world.dimension), to)?;
                    return Ok(());
                }
                "entity_effect" => {
                    let event = entity_event(name(action, "effect").unwrap_or_default());
                    entity_packets::entity_event(id, event.ok_or("Unknown entity effect")?)
                }
                _ => return Err("A player cannot be changed this way".into()),
            };
            self.players.dispatch_batches(vec![(
                player.uuid,
                player.id,
                vec![Bytes::from(packet)],
            )])?;
            return Ok(());
        }
        let mobs = self.paper_mob(id).ok_or("This entity is gone")?;
        let mut edit = MobEdit::default();
        match kind {
            "remove_entity" => edit.remove = true,
            "set_velocity" => edit.velocity = Some(point(action)?),
            "teleport_entity" => {
                if !Arc::ptr_eq(
                    mobs,
                    self.mobs_in(self.paper_world(action)?.dimension)
                        .ok_or("Mobs are disabled")?,
                ) {
                    return Err("Mobs cannot change their world yet".into());
                }
                edit.position = Some(point(action)?);
                let turn = [
                    number(action, "yaw")? as f32,
                    number(action, "pitch")? as f32,
                ];
                edit.rotation = Some(turn);
            }
            "entity_effect" => {
                let event = entity_event(name(action, "effect").unwrap_or_default());
                let packet =
                    entity_packets::entity_event(id, event.ok_or("Unknown entity effect")?);
                self.players.broadcast(packet.into())?;
                return Ok(());
            }
            "update_entity" => {
                let fields = action["fields"].as_object().ok_or("Missing fields")?;
                for (field, value) in fields {
                    let number = value.as_f64().filter(|number| number.is_finite());
                    match (field.as_str(), number) {
                        ("health", Some(health)) => edit.health = Some(health as f32),
                        ("age", Some(age)) => edit.age = Some(age as i32),
                        ("fire", Some(ticks)) => edit.fire = Some(ticks as i32),
                        ("sheared", _) => edit.sheared = value.as_bool(),
                        ("color", _) => {
                            edit.coat = crate::mobs::dye_id(value.as_str().unwrap_or_default());
                        }
                        _ => tracing::debug!(field, "The server does not keep this mob value"),
                    }
                }
            }
            "damage" => edit.damage = Some(number(action, "amount")? as f32),
            _ => return Err("The server does not support this action yet".into()),
        }
        mobs.plugin_edit(id, edit).await
    }
}

impl State {
    pub(super) async fn paper_tree(&self, action: &Value) -> Result<()> {
        let tree = match text(action, "tree")? {
            "tree" => Tree::Oak,
            "big_tree" => Tree::FancyOak,
            "swamp" => Tree::SwampOak,
            "redwood" => Tree::Spruce,
            "tall_redwood" => Tree::Pine,
            "mega_redwood" => Tree::MegaSpruce,
            "mega_pine" => Tree::MegaPine,
            "birch" => Tree::Birch,
            "tall_birch" => Tree::TallBirch,
            "jungle" => Tree::MegaJungle,
            "small_jungle" => Tree::PlainJungle,
            "cocoa_tree" => Tree::Jungle,
            "jungle_bush" => Tree::JungleBush,
            "red_mushroom" => Tree::RedMushroom,
            "brown_mushroom" => Tree::BrownMushroom,
            "acacia" => Tree::Acacia,
            "dark_oak" => Tree::DarkOak,
            "pale_oak" | "pale_oak_creaking" => Tree::PaleOak,
            "mangrove" | "tall_mangrove" => Tree::Mangrove,
            "cherry" => Tree::Cherry,
            "azalea" => Tree::Azalea,
            other => return Err(format!("The server cannot grow {other} yet").into()),
        };
        const REACH: i32 = Tree::REACH;
        let world = self.paper_world(action)?;
        let blocks = self.blocks.as_ref().ok_or("Blocks are unavailable")?;
        let [x, y, z] = block_position(action)?;
        let mut chunks = std::collections::BTreeMap::new();
        for cx in (x - REACH).div_euclid(16)..=(x + REACH + 1).div_euclid(16) {
            for cz in (z - REACH).div_euclid(16)..=(z + REACH + 1).div_euclid(16) {
                chunks.insert((cx, cz), world.chunk(cx, cz).await?);
            }
        }
        let view = |at: zerqon_blocks::Position| {
            chunks
                .get(&(at.x.div_euclid(16), at.z.div_euclid(16)))?
                .get_block(at.x.rem_euclid(16) as u8, at.y, at.z.rem_euclid(16) as u8)
                .map(zerqon_blocks::StateId)
        };
        let low = world.dimension.min_y();
        let high = low + world.dimension.height() as i32 - 1;
        let bounds = zerqon_blocks::Bounds {
            min: zerqon_blocks::Position::new(-30_000_000, low, -30_000_000),
            max: zerqon_blocks::Position::new(30_000_000, high, 30_000_000),
        };
        let roll = Uuid::new_v4().as_u128() as u32;
        let root = zerqon_blocks::Position::new(x, y, z);
        let plan = blocks.plan_tree(&view, bounds, root, tree, roll)?;
        let edits: Vec<_> = plan
            .changes()
            .iter()
            .map(|change| {
                let at = change.position;
                ([at.x, at.y, at.z], change.expected.0, change.replacement.0)
            })
            .collect();
        if !edits.is_empty() {
            world.edit_blocks_if(edits).await?;
        }
        Ok(())
    }
}

/// Bukkit's names of entity animations, by the number a client knows.
fn entity_event(name: &str) -> Option<u8> {
    Some(match name {
        "hurt" => 2,
        "death" | "entity_death" => 3,
        "wolf_smoke" | "taming_failed" => 6,
        "wolf_hearts" | "taming_succeeded" => 7,
        "wolf_shake" => 8,
        "sheep_eat" | "sheep_eat_grass" | "tnt_minecart_ignite" => 10,
        "iron_golem_rose" => 11,
        "villager_heart" => 12,
        "villager_angry" => 13,
        "villager_happy" => 14,
        "witch_magic" => 15,
        "zombie_transform" => 16,
        "firework_explode" => 17,
        "love_hearts" => 18,
        "entity_poof" | "spawner_spawn" => 20,
        "shield_block" => 29,
        "shield_break" => 30,
        "totem_resurrect" | "protected_from_death" => 35,
        "break_equipment_main_hand" => 47,
        "break_equipment_off_hand" => 48,
        "break_equipment_helmet" => 49,
        "break_equipment_chestplate" => 50,
        "break_equipment_leggings" => 51,
        "break_equipment_boots" => 52,
        "teleport_ender" | "entity_teleport" => 46,
        _ => return None,
    })
}
