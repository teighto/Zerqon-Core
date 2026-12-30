//! Clicking and writing on signs.
use super::*;
use crate::{
    decor::{self, Decor, Sign},
    players::PlayerSnapshot,
};
use bytes::Bytes;
use zerqon_inventory::{Hand, ItemStack};
use zerqon_protocol::codec::{get_varint, take};
use zerqon_world::Dimension;

/// How far a writer may go from the sign.
const WRITING_RANGE: f64 = 9.0;
const MAX_LINE: usize = 384;

/// A sound at a block, for everybody who sees it.
pub(super) fn block_sound(
    name: &str,
    source: i32,
    at: [i32; 3],
) -> crate::edit_packets::ChunkUpdate {
    let packet = super::noise::sound_packet(name, source, at, [1.0, 1.0]);
    ((at[0].div_euclid(16), at[2].div_euclid(16)), packet)
}

/// Whether the player stands before the front of a sign.
fn faces_front(block: zerqon_blocks::State<'_>, at: [i32; 3], player: [f64; 3]) -> bool {
    let wall = match block.property("facing") {
        Some("south") => Some((0.0, [0.0, -0.4375])),
        Some("west") => Some((90.0, [0.4375, 0.0])),
        Some("north") => Some((180.0, [0.0, 0.4375])),
        Some("east") => Some((270.0, [-0.4375, 0.0])),
        _ => None,
    };
    let hanging = block.key().ends_with("_hanging_sign");
    let (turn, [dx, dz]) = wall.unwrap_or_else(|| {
        let step = block
            .property("rotation")
            .and_then(|step| step.parse::<f64>().ok())
            .unwrap_or(0.0);
        (step * 22.5, [0.0, 0.0])
    });
    let [dx, dz] = if hanging { [0.0, 0.0] } else { [dx, dz] };
    let x = player[0] - (f64::from(at[0]) + 0.5 + dx);
    let z = player[2] - (f64::from(at[2]) + 0.5 + dz);
    let angle = z.atan2(x).to_degrees() - 90.0;
    let apart = (angle - turn).rem_euclid(360.0);
    apart.min(360.0 - apart) <= 90.0
}

impl World {
    /// The block and its record.
    pub(super) async fn block_record(&self, [x, y, z]: [i32; 3]) -> Result<(u32, Option<Vec<u8>>)> {
        let chunk = self.chunk(x.div_euclid(16), z.div_euclid(16)).await?;
        let (x, z) = (x.rem_euclid(16) as u8, z.rem_euclid(16) as u8);
        let block = chunk
            .get_block(x, y, z)
            .ok_or(zerqon_world::WorldError::OutOfBounds)?;
        Ok((block, chunk.block_entity(x, y, z).map(<[u8]>::to_vec)))
    }

    /// Changes what a block remembers, if it is still the same block, and shows it.
    pub(super) async fn change_record(
        self: &Arc<Self>,
        position: [i32; 3],
        expected: u32,
        change: impl FnOnce(Option<&[u8]>) -> Result<Vec<u8>> + Send + 'static,
    ) -> Result<bool> {
        let change = |record: Option<&[u8]>| Ok((change(record)?, Vec::new()));
        self.change_record_with(position, expected, None, change)
            .await
    }

    /// The same, but the block also gives items away.
    pub(super) async fn change_record_dropping(
        self: &Arc<Self>,
        position: [i32; 3],
        expected: u32,
        drops: crate::item_drops::DropLease,
        change: impl FnOnce(Option<&[u8]>) -> Result<(Vec<u8>, Vec<ItemStack>)> + Send + 'static,
    ) -> Result<bool> {
        self.change_record_with(position, expected, Some(drops), change)
            .await
    }

    async fn change_record_with(
        self: &Arc<Self>,
        position: [i32; 3],
        expected: u32,
        mut drops: Option<crate::item_drops::DropLease>,
        change: impl FnOnce(Option<&[u8]>) -> Result<(Vec<u8>, Vec<ItemStack>)> + Send + 'static,
    ) -> Result<bool> {
        let gameplay = Arc::clone(&self.gameplay).write_owned().await;
        let world = Arc::clone(self);
        self.execute(move || {
            let _gameplay = gameplay;
            world.check_available()?;
            let [x, y, z] = position;
            let key = crate::menus::chunk_key(position);
            let _lock = world.stripes[stripe(key.x, key.z)]
                .lock()
                .map_err(|_| "chunk lock poisoned")?;
            let mut reads = world.store.snapshot_domain(&[key], &[], &[])?;
            let Some(chunk) = reads.chunks.first().and_then(|found| found.chunk()) else {
                return Ok(false);
            };
            let mut chunk = (**chunk).clone();
            let (local_x, local_z) = (x.rem_euclid(16) as u8, z.rem_euclid(16) as u8);
            if chunk.get_block(local_x, y, local_z) != Some(expected) {
                return Ok(false);
            }
            let (record, items) = change(chunk.block_entity(local_x, y, local_z))?;
            let mut drop_writes = Vec::new();
            for stack in items {
                let key = zerqon_world::DropKey::new(Uuid::new_v4());
                let item = crate::item_drops::mined_record(key, stack, position);
                let drops = drops.as_mut().ok_or("Item reservation missing")?;
                drop_writes.push(drops.stage(key, item)?);
            }
            if !drop_writes.is_empty() {
                let keys: Vec<_> = drop_writes.iter().map(|write| write.key).collect();
                reads = world.store.snapshot_domain(&[key], &[], &keys)?;
                if reads.drops.iter().any(|read| read.revision() != 0) {
                    return Err("New item identity already exists".into());
                }
            }
            let kind = world
                .data
                .block_entity_type(expected)
                .ok_or("This block remembers nothing")?;
            let packet = decor::update_packet(position, kind, Some(&record));
            chunk.set_block_entity(local_x, y, local_z, Some(record))?;
            let write = zerqon_world::ChunkWrite {
                key,
                replacement: Arc::new(chunk),
            };
            let receipt = match world.store.commit_domain(
                Uuid::new_v4(),
                &reads,
                std::slice::from_ref(&write),
                &[],
                &drop_writes,
            ) {
                Ok(receipt) => receipt,
                Err(error) => {
                    if world.store.check_available().is_err() {
                        fail_world(&world.failed, &world.shutdown);
                    }
                    return Err(error.into());
                }
            };
            world
                .cache
                .lock()
                .map_err(|_| "sign committed but cache publication failed")?
                .insert(write.replacement);
            world
                .players
                .send_chunk_updates(&[((key.x, key.z), packet.into())])?;
            if let Some(drops) = drops.as_mut().filter(|_| !drop_writes.is_empty()) {
                drops.publish_new(receipt.revision)?;
            }
            Ok(true)
        })
        .await
    }
}

impl State {
    /// Handles a click on a sign. The answer is false when it is no sign.
    pub(super) async fn use_sign(
        &self,
        player: &PlayerSnapshot,
        inventory: &crate::player_inventory::InventoryHandle,
        at: [i32; 3],
        hand: Hand,
    ) -> Result<bool> {
        let (Some(world), Some(rules), Some(items)) =
            (self.world_in(player.dimension), &self.blocks, &self.items)
        else {
            return Ok(false);
        };
        // Damaged terrain stops the world in the edit that follows.
        let Ok((block, record)) = world.block_record(at).await else {
            return Ok(false);
        };
        let state = rules.state(zerqon_blocks::StateId(block))?;
        if !decor::is_sign(state.key()) {
            return Ok(false);
        }
        if !crate::menus::in_range(at, player.position.xyz) {
            return Err("Block is outside interaction range".into());
        }
        let front = faces_front(state, at, player.position.xyz);
        let mut sign = Decor::sign(record.as_deref());
        let busy = self.sign_is_edited(player, at)?;
        if let Some(stack) = inventory.held_stack(hand)?
            && !sign.waxed
            && !busy
            && let Some((next, sound)) = apply(&sign, front, &items.item(stack.item())?.key)
        {
            let waxed = next.waxed;
            let record = Decor::Sign(next).encode()?;
            if world.change_record(at, block, move |_| Ok(record)).await? {
                let mut updates = vec![block_sound(sound, 4, at)];
                if waxed {
                    let mut packet = vec![47];
                    packet.extend_from_slice(&3003_i32.to_be_bytes());
                    packet.extend_from_slice(&packed_position(at).to_be_bytes());
                    packet.extend_from_slice(&[0; 5]);
                    updates.push(((at[0].div_euclid(16), at[2].div_euclid(16)), packet.into()));
                }
                world.players.send_chunk_updates(&updates)?;
                if self
                    .players
                    .game_mode_of(player.uuid)
                    .is_some_and(|mode| mode.mortal())
                    && let Some(inventories) = &self.inventories
                {
                    inventories
                        .spend_held(player.uuid, player.id, hand, stack)
                        .await?;
                }
            }
            return Ok(true);
        }
        if hand == Hand::Off {
            return Ok(true);
        }
        let commands = sign.side(front).commands();
        for command in &commands {
            if let Err(error) = Box::pin(self.sign_command(player, command)).await {
                self.players.send_to(
                    player.uuid,
                    crate::packets::system_chat(&error.to_string()).into(),
                )?;
            }
        }
        if sign.waxed {
            if commands.is_empty() {
                let sound = if state.key().ends_with("_hanging_sign") {
                    "minecraft:block.hanging_sign.waxed_interact_fail"
                } else {
                    "minecraft:block.sign.waxed_interact_fail"
                };
                world
                    .players
                    .send_chunk_updates(&[block_sound(sound, 4, at)])?;
            }
        } else if commands.is_empty() && !busy && sign.side(front).editable() {
            self.open_sign(player, at, block, record.as_deref(), front)?;
        }
        Ok(true)
    }

    fn sign_is_edited(&self, player: &PlayerSnapshot, at: [i32; 3]) -> Result<bool> {
        for (writer, (dimension, place, _)) in self.players.sign_writers() {
            if writer != player.uuid
                && (dimension, place) == (player.dimension, at)
                && let Some(writer) = self.players.snapshot_of(writer)?
                && writer.dimension == dimension
                && near(at, writer.position.xyz)
            {
                return Ok(true);
            }
        }
        Ok(false)
    }

    /// Shows the editor and lets this player write once.
    pub(super) fn open_sign(
        &self,
        player: &PlayerSnapshot,
        at: [i32; 3],
        block: u32,
        record: Option<&[u8]>,
        front: bool,
    ) -> Result<()> {
        let kind = self
            .data
            .as_ref()
            .and_then(|data| data.block_entity_type(block))
            .ok_or("This is not a sign")?;
        self.players
            .write_sign(player.uuid, Some((player.dimension, at, front)));
        let mut open = vec![61];
        open.extend_from_slice(&packed_position(at).to_be_bytes());
        open.push(u8::from(front));
        let packets: Vec<Bytes> = vec![
            block_update(at[0], at[1], at[2], block).into(),
            decor::update_packet(at, kind, record).into(),
            open.into(),
        ];
        self.players
            .dispatch_batches(vec![(player.uuid, player.id, packets)])?;
        Ok(())
    }

    /// Opens the editor of a sign that the player has just placed.
    pub(super) async fn write_placed_sign(
        &self,
        uuid: Uuid,
        candidates: [[i32; 3]; 2],
        before: &[u32],
    ) -> Result<()> {
        let (Some(player), Some(rules)) = (self.players.snapshot_of(uuid)?, &self.blocks) else {
            return Ok(());
        };
        let Some(world) = self.world_in(player.dimension) else {
            return Ok(());
        };
        for (at, old) in candidates.into_iter().zip(before) {
            let (block, record) = world.block_record(at).await?;
            if block != *old && decor::is_sign(rules.state(zerqon_blocks::StateId(block))?.key()) {
                return self.open_sign(&player, at, block, record.as_deref(), true);
            }
        }
        Ok(())
    }

    /// The text that a player wrote.
    pub(crate) async fn sign_written(&self, uuid: Uuid, id: i32, mut data: &[u8]) -> Result<()> {
        let packed = i64::from_be_bytes(take(&mut data, 8)?.try_into()?);
        let at = [
            (packed >> 38) as i32,
            (packed << 52 >> 52) as i32,
            (packed << 26 >> 38) as i32,
        ];
        let mut lines: [String; 4] = Default::default();
        for line in &mut lines {
            *line = plain_line(zerqon_protocol::codec::get_string(&mut data, MAX_LINE)?);
        }
        let front = get_varint(&mut data)? == 1;
        if !data.is_empty() {
            return Err("invalid sign packet".into());
        }
        let Some((dimension, place, side)) = self.players.write_sign(uuid, None) else {
            return Ok(());
        };
        let (Some(player), Some(world), Some(rules)) = (
            self.players.snapshot_of(uuid)?,
            self.world_in(dimension),
            &self.blocks,
        ) else {
            return Ok(());
        };
        if place != at
            || side != front
            || player.dimension != dimension
            || !near(at, player.position.xyz)
        {
            return Ok(());
        }
        let (block, record) = world.block_record(at).await?;
        let mut sign = Decor::sign(record.as_deref());
        if !decor::is_sign(rules.state(zerqon_blocks::StateId(block))?.key()) || sign.waxed {
            return Ok(());
        }
        sign.side(front).write(lines);
        let event = serde_json::json!({
            "dimension": dimension.key(), "x": at[0], "y": at[1], "z": at[2],
            "front": front, "lines": sign.side(front).lines,
        });
        let verdict = self.paper_decides(uuid, id, "sign_change", event).await;
        if verdict.cancelled {
            let kind = world.data.block_entity_type(block).unwrap_or_default();
            let packet = decor::update_packet(at, kind, record.as_deref());
            self.players.send_to(uuid, packet.into())?;
            return Ok(());
        }
        if let Some(lines) = verdict.lines {
            sign.side(front).lines = serde_json::from_value(lines)?;
        }
        self.store_sign(world, at, block, sign).await?;
        Ok(())
    }

    /// Shows one player a text that the sign does not have.
    pub(super) async fn show_sign(
        &self,
        player: &PlayerSnapshot,
        world: &Arc<World>,
        at: [i32; 3],
        front: decor::Side,
    ) -> Result<()> {
        let (block, _) = world.block_record(at).await?;
        // Plugins also send this for a sign that only the client sees.
        let imagined = self.block_state("minecraft:oak_sign")?;
        let kind = world
            .data
            .block_entity_type(block)
            .or_else(|| world.data.block_entity_type(imagined))
            .ok_or("Signs are unavailable")?;
        let sign = Sign {
            front,
            ..Sign::default()
        };
        if !sign.valid() {
            return Err("This text does not fit on a sign".into());
        }
        let record = Decor::Sign(sign).encode()?;
        let packet = decor::update_packet(at, kind, Some(&record));
        self.players.send_to(player.uuid, packet.into())?;
        Ok(())
    }

    async fn store_sign(
        &self,
        world: &Arc<World>,
        at: [i32; 3],
        block: u32,
        sign: Sign,
    ) -> Result<bool> {
        if !sign.valid() {
            return Err("This text does not fit on a sign".into());
        }
        let record = Decor::Sign(sign).encode()?;
        world.change_record(at, block, move |_| Ok(record)).await
    }

    /// Both sides of a sign, as plugins see them.
    pub(super) async fn sign_view(
        &self,
        dimension: Dimension,
        at: [i32; 3],
    ) -> Result<serde_json::Value> {
        let world = self.world_in(dimension).ok_or("Unknown world")?;
        let (_, record) = world.block_record(at).await?;
        Ok(serde_json::to_value(Decor::sign(record.as_deref()))?)
    }

    pub(super) async fn plugin_sign(
        &self,
        dimension: Dimension,
        at: [i32; 3],
        action: &serde_json::Value,
    ) -> Result<()> {
        let world = self.world_in(dimension).ok_or("Unknown world")?;
        let rules = self.blocks.as_ref().ok_or("Block rules unavailable")?;
        let (block, _) = world.block_record(at).await?;
        if !decor::is_sign(rules.state(zerqon_blocks::StateId(block))?.key()) {
            return Ok(());
        }
        let sign: Sign = serde_json::from_value(serde_json::json!({
            "front": action["front"], "back": action["back"], "waxed": action["waxed"],
        }))?;
        self.store_sign(world, at, block, sign).await?;
        Ok(())
    }
}

fn near(at: [i32; 3], player: [f64; 3]) -> bool {
    (0..3)
        .map(|axis| (f64::from(at[axis]) + 0.5 - player[axis]).powi(2))
        .sum::<f64>()
        <= WRITING_RANGE * WRITING_RANGE
}

/// Drops the color codes that only plugins may use.
fn plain_line(text: &str) -> String {
    let mut plain = String::with_capacity(text.len());
    let mut letters = text.chars().peekable();
    while let Some(letter) = letters.next() {
        if letter == '§'
            && letters.peek().is_some_and(
                |code| matches!(code.to_ascii_lowercase(), '0'..='9' | 'a'..='f' | 'k'..='o' | 'r'),
            )
        {
            letters.next();
        } else {
            plain.push(letter);
        }
    }
    plain
}

/// The sign after an item was used on it, and the sound of that.
fn apply(sign: &Sign, front: bool, item: &str) -> Option<(Sign, &'static str)> {
    let mut next = sign.clone();
    let side = next.side(front);
    let sound = match item {
        "minecraft:honeycomb" => {
            next.waxed = true;
            "minecraft:item.honeycomb.wax_on"
        }
        _ if !side.written() => return None,
        "minecraft:glow_ink_sac" => {
            side.glowing = true;
            "minecraft:item.glow_ink_sac.use"
        }
        "minecraft:ink_sac" => {
            side.glowing = false;
            "minecraft:item.ink_sac.use"
        }
        _ => {
            let color = item.strip_prefix("minecraft:")?.strip_suffix("_dye")?;
            side.color = color.to_owned();
            "minecraft:item.dye.use"
        }
    };
    (next != *sign).then_some((next, sound))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn items_change_only_what_they_can() {
        let mut sign = Sign::default();
        assert!(apply(&sign, true, "minecraft:red_dye").is_none());
        assert!(apply(&sign, true, "minecraft:honeycomb").unwrap().0.waxed);
        sign.front.lines[0] = "Hi".into();
        let (red, sound) = apply(&sign, true, "minecraft:red_dye").unwrap();
        assert_eq!(
            (red.front.color.as_str(), sound),
            ("red", "minecraft:item.dye.use")
        );
        assert!(apply(&red, true, "minecraft:red_dye").is_none());
        assert!(apply(&sign, false, "minecraft:red_dye").is_none());
        assert!(
            apply(&sign, true, "minecraft:glow_ink_sac")
                .unwrap()
                .0
                .front
                .glowing
        );
        assert!(apply(&sign, true, "minecraft:ink_sac").is_none());
        assert!(apply(&sign, true, "minecraft:stone").is_none());
    }

    #[test]
    fn players_cannot_write_color_codes() {
        assert_eq!(plain_line("§cRed §lbold § 5§z"), "Red bold § 5§z");
    }
}
