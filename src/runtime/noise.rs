//! Sounds, particles and cracks that blocks make for the players around.
use super::*;
use bytes::Bytes;
use zerqon_protocol::codec::{put_string, put_varint};

/// How far block particles and cracks are seen.
const EVENT_RANGE: f64 = 64.0;
const CRACK_RANGE: f64 = 32.0;
pub(super) const BLOCK_SOUNDS: i32 = 4;
pub(super) const PLAYER_SOUNDS: i32 = 7;
/// Particles and the sound of a destroyed block.
const DESTROYED: i32 = 2001;

pub(crate) struct Noise {
    at: [i32; 3],
    range: f64,
    packet: Bytes,
    /// The player whose own client already played it.
    except: Option<Uuid>,
}

impl Noise {
    pub(super) fn destroyed(at: [i32; 3], block: u32, except: Option<Uuid>) -> Self {
        Self {
            at,
            range: EVENT_RANGE,
            packet: crate::players::throwables::level_event(
                at.map(f64::from),
                DESTROYED,
                block as i32,
            ),
            except,
        }
    }

    pub(crate) fn sound(
        name: &str,
        source: i32,
        at: [i32; 3],
        [volume, pitch]: [f32; 2],
        except: Option<Uuid>,
    ) -> Self {
        Self {
            at,
            range: 16.0 * f64::from(volume.max(1.0)),
            packet: sound_packet(name, source, at, [volume, pitch]),
            except,
        }
    }

    /// Splinters of a block that fly out of the middle of something.
    pub(crate) fn splinters(from: [f64; 3], spread: [f32; 3], kind: i32, block: u32) -> Self {
        let mut packet = vec![48, 0, 0];
        for axis in from {
            packet.extend_from_slice(&axis.to_be_bytes());
        }
        for value in spread.into_iter().chain([0.05]) {
            packet.extend_from_slice(&value.to_be_bytes());
        }
        packet.extend_from_slice(&10_i32.to_be_bytes());
        put_varint(kind, &mut packet);
        put_varint(block as i32, &mut packet);
        Self {
            at: from.map(|axis| axis.floor() as i32),
            range: 32.0,
            packet: packet.into(),
            except: None,
        }
    }

    /// An effect that the client knows by number.
    pub(crate) fn effect(at: [i32; 3], event: i32, data: i32, except: Option<Uuid>) -> Self {
        Self {
            at,
            range: EVENT_RANGE,
            packet: crate::players::throwables::level_event(at.map(f64::from), event, data),
            except,
        }
    }

    /// Something that a mob near this block does.
    pub(crate) fn entity(at: [i32; 3], id: i32, event: u8) -> Self {
        Self {
            at,
            range: EVENT_RANGE,
            packet: crate::entity_packets::entity_event(id, event).into(),
            except: None,
        }
    }

    /// Everybody in the dimension notices it, no matter how far away.
    pub(super) fn everywhere(mut self) -> Self {
        self.range = f64::INFINITY;
        self
    }

    /// A block of the registry id `kind` does something that only clients show.
    pub(crate) fn acted(at: [i32; 3], kind: i32, action: [u8; 2]) -> Self {
        let [x, y, z] = at.map(i64::from);
        let position = ((x & 0x3ff_ffff) << 38) | ((z & 0x3ff_ffff) << 12) | (y & 0xfff);
        let mut packet = vec![7];
        packet.extend_from_slice(&position.to_be_bytes());
        packet.extend_from_slice(&action);
        put_varint(kind, &mut packet);
        Self {
            at,
            range: EVENT_RANGE,
            packet: packet.into(),
            except: None,
        }
    }

    /// The click of a part that opens, closes or switches from one state to
    /// another, if these two make one.
    pub(super) fn switched(
        blocks: &zerqon_blocks::Catalog,
        at: [i32; 3],
        states: [u32; 2],
        by: Option<Uuid>,
    ) -> Option<Self> {
        let [old, new] = states.map(|id| blocks.state(zerqon_blocks::StateId(id)).ok());
        let (old, new) = (old?, new?);
        if old.key() != new.key() || old.id() == new.id() {
            return None;
        }
        let key = new.key().trim_start_matches("minecraft:");
        let turned = |property: &str| {
            let value = new.property(property)?;
            (old.property(property) != Some(value)).then_some(value)
        };
        let sound = |name: &str, loudness| Self::sound(name, BLOCK_SOUNDS, at, loudness, by);
        let wood = match key {
            _ if key.starts_with("bamboo_") => "bamboo_wood_",
            _ if key.starts_with("cherry_") => "cherry_wood_",
            _ if key.starts_with("crimson_") || key.starts_with("warped_") => "nether_wood_",
            _ => "wooden_",
        };
        let stone = key.starts_with("stone_") || key.starts_with("polished_blackstone_");
        for part in ["trapdoor", "fence_gate", "door"] {
            if !key.ends_with(part) {
                continue;
            }
            // Both halves of a door move, but it creaks only once.
            if part == "door" && new.property("half") == Some("upper") {
                return None;
            }
            let end = match turned("open")? {
                "true" => "open",
                _ => "close",
            };
            let material = match key {
                _ if part == "fence_gate" && wood == "wooden_" => "",
                _ if key.starts_with("iron_") => "iron_",
                _ if key.contains("copper_") => "copper_",
                _ => wood,
            };
            let pitch = 0.9 + crate::loot::Dice::random().unit() as f32 * 0.1;
            return Some(sound(
                &format!("block.{material}{part}.{end}"),
                [1.0, pitch],
            ));
        }
        for part in ["button", "pressure_plate"] {
            if !key.ends_with(part) {
                continue;
            }
            let end = match turned("powered")? {
                "true" => "click_on",
                _ => "click_off",
            };
            let material = match key {
                _ if stone => "stone_",
                _ if key.contains("_weighted_") => "metal_",
                _ => wood,
            };
            return Some(sound(&format!("block.{material}{part}.{end}"), [1.0; 2]));
        }
        match key {
            "lever" => {
                let pitch = if turned("powered")? == "true" {
                    0.6
                } else {
                    0.5
                };
                // The server also plays it for the player who pulled.
                Some(Self::sound(
                    "block.lever.click",
                    BLOCK_SOUNDS,
                    at,
                    [0.3, pitch],
                    None,
                ))
            }
            "comparator" => {
                let pitch = if turned("mode")? == "subtract" {
                    0.55
                } else {
                    0.5
                };
                Some(sound("block.comparator.click", [0.3, pitch]))
            }
            "composter" if turned("level") == Some("8") => {
                Some(sound("block.composter.ready", [1.0; 2]))
            }
            _ if key.ends_with("copper_bulb") => {
                let end = if turned("lit")? == "true" {
                    "on"
                } else {
                    "off"
                };
                Some(sound(&format!("block.copper_bulb.turn_{end}"), [1.0; 2]))
            }
            _ => None,
        }
    }

    /// Somebody hits the ground.
    pub(super) fn landing(block: zerqon_blocks::State<'_>, at: [i32; 3], by: Uuid) -> Self {
        let sound = block.place_sound();
        let name = match block.key() {
            "minecraft:lily_pad" => "minecraft:block.big_dripleaf.fall".to_owned(),
            _ => sound.name.replace(".place", ".fall"),
        };
        let loudness = [sound.volume * 0.5, sound.pitch * 0.75];
        Self::sound(&name, PLAYER_SOUNDS, at, loudness, Some(by))
    }

    pub(super) fn placed(block: zerqon_blocks::State<'_>, at: [i32; 3], by: Uuid) -> Self {
        let sound = block.place_sound();
        let loudness = [(sound.volume + 1.0) / 2.0, sound.pitch * 0.8];
        Self::sound(sound.name, BLOCK_SOUNDS, at, loudness, Some(by))
    }
}

/// The sound of an eye of ender that ends its flight.
pub(crate) fn eye_sound(at: [i32; 3]) -> Bytes {
    const NEUTRAL: i32 = 6;
    sound_packet("minecraft:entity.ender_eye.death", NEUTRAL, at, [1.0, 1.0])
}

/// A sound in the middle of a block.
pub(super) fn sound_packet(
    name: &str,
    source: i32,
    at: [i32; 3],
    [volume, pitch]: [f32; 2],
) -> Bytes {
    let mut packet = vec![119, 0];
    put_string(name, &mut packet);
    packet.push(0);
    put_varint(source, &mut packet);
    for axis in at {
        packet.extend_from_slice(&(axis * 8 + 4).to_be_bytes());
    }
    for value in [volume, pitch] {
        packet.extend_from_slice(&value.to_be_bytes());
    }
    packet.extend_from_slice(&(Uuid::new_v4().as_u128() as i64).to_be_bytes());
    packet.into()
}

impl World {
    pub(crate) fn make_noise(&self, noises: &[Noise]) -> Result<()> {
        if noises.is_empty() {
            return Ok(());
        }
        let batches = self
            .players
            .snapshots()?
            .into_iter()
            .filter_map(|player| {
                let packets: Vec<_> = noises
                    .iter()
                    .filter(|noise| {
                        noise.except != Some(player.uuid)
                            && distance(player.position.xyz, noise.at) < noise.range
                    })
                    .map(|noise| noise.packet.clone())
                    .collect();
                (!packets.is_empty()).then_some((player.uuid, player.id, packets))
            })
            .collect::<Vec<_>>();
        self.players.dispatch_batches(batches)?;
        Ok(())
    }
}

fn distance(from: [f64; 3], block: [i32; 3]) -> f64 {
    (0..3)
        .map(|axis| (from[axis] - f64::from(block[axis]) - 0.5).powi(2))
        .sum::<f64>()
        .sqrt()
}

/// A block that a player is mining right now.
struct Dig {
    entity: i32,
    dimension: Dimension,
    at: [i32; 3],
    started: u64,
    progress: f32,
    shown: Option<u8>,
}

/// Cracks on the blocks that players mine.
#[derive(Default)]
pub struct Digs(Mutex<HashMap<Uuid, Dig>>);

/// The packet that draws a crack; stages above nine remove it.
fn crack(entity: i32, at: [i32; 3], stage: u8) -> Bytes {
    let [x, y, z] = at.map(i64::from);
    let position = ((x & 0x3ff_ffff) << 38) | ((z & 0x3ff_ffff) << 12) | (y & 0xfff);
    let mut packet = vec![5];
    put_varint(entity, &mut packet);
    packet.extend_from_slice(&position.to_be_bytes());
    packet.push(stage);
    packet.into()
}

impl State {
    pub(crate) fn dig_started(
        &self,
        uuid: Uuid,
        entity: i32,
        at: [i32; 3],
        progress: f32,
    ) -> Result<()> {
        self.dig_stopped(uuid)?;
        let dig = Dig {
            entity,
            dimension: self.dimension_of(uuid),
            at,
            started: self.tick.load(Ordering::Acquire),
            progress,
            shown: None,
        };
        let mut digs = self.digs.0.lock().map_err(|_| "digging lock poisoned")?;
        digs.insert(uuid, dig);
        Ok(())
    }

    pub(crate) fn dig_stopped(&self, uuid: Uuid) -> Result<()> {
        let dig = {
            let mut digs = self.digs.0.lock().map_err(|_| "digging lock poisoned")?;
            digs.remove(&uuid)
        };
        match dig {
            Some(dig) if dig.shown.is_some() => self.show_crack(uuid, &dig, u8::MAX),
            _ => Ok(()),
        }
    }

    /// Ticks since the player began, counting the current one.
    pub(crate) fn dig_ticks(&self, started: u64) -> u32 {
        let now = self.tick.load(Ordering::Acquire);
        now.saturating_sub(started).min(u64::from(u32::MAX - 1)) as u32 + 1
    }

    pub(crate) fn tick_digging(&self) -> Result<()> {
        let mut shows = Vec::new();
        let mut gone = Vec::new();
        {
            let mut digs = self.digs.0.lock().map_err(|_| "digging lock poisoned")?;
            for (&uuid, dig) in digs.iter_mut() {
                let present = self
                    .players
                    .snapshot_of(uuid)?
                    .is_some_and(|p| p.id == dig.entity && p.dimension == dig.dimension);
                if !present {
                    gone.push(uuid);
                    continue;
                }
                let done = dig.progress * self.dig_ticks(dig.started) as f32;
                let stage = (done * 10.0).clamp(0.0, 10.0) as u8;
                if dig.shown != Some(stage) {
                    dig.shown = Some(stage);
                    shows.push((
                        uuid,
                        crack(dig.entity, dig.at, stage),
                        dig.dimension,
                        dig.at,
                    ));
                }
            }
        }
        for uuid in gone {
            self.dig_stopped(uuid)?;
        }
        for (uuid, packet, dimension, at) in shows {
            self.show_around(uuid, dimension, at, packet)?;
        }
        Ok(())
    }

    fn show_crack(&self, uuid: Uuid, dig: &Dig, stage: u8) -> Result<()> {
        self.show_around(
            uuid,
            dig.dimension,
            dig.at,
            crack(dig.entity, dig.at, stage),
        )
    }

    fn show_around(
        &self,
        digger: Uuid,
        dimension: Dimension,
        at: [i32; 3],
        packet: Bytes,
    ) -> Result<()> {
        let Some(world) = self.world_in(dimension) else {
            return Ok(());
        };
        world.make_noise(&[Noise {
            at,
            range: CRACK_RANGE,
            packet,
            except: Some(digger),
        }])
    }
}
