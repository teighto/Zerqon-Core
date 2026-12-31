//! Frames, paintings, armor stands and other standing entities of one world.
//! They share the lock and the table of lying items, so that an item moves
//! between a hand and a frame in one commit.
use super::*;
use crate::{
    props::{Body, Guide, Lexicon, Prop, way},
    runtime::{Noise, rules::Rule},
    vehicles::Ground,
};
use std::sync::atomic::AtomicBool;
use zerqon_blocks::{Aabb, Direction};
use zerqon_inventory::ItemStack;

/// How far away players see them.
const SIGHT: f64 = 128.0;
/// How often each of them looks whether it still has its support.
const CHECK: u64 = 100;
/// Two hits within this many ticks break a stand.
const TWICE: u64 = 5;
/// Fire and lava need this many looks to burn a stand.
const ASHES: u8 = 5;
const NEUTRAL: i32 = 6;

pub(super) struct Piece {
    id: i32,
    prop: Prop,
    revision: u64,
    pub(super) cost: usize,
}

#[derive(Default)]
pub(super) struct Gallery {
    pieces: BTreeMap<DropKey, Piece>,
    visible: HashMap<(Uuid, i32), Seen>,
    /// Grows when something appears, vanishes or moves.
    turn: u64,
    /// A comparator may read something else now.
    signals: bool,
    /// Stands in the air.
    loose: BTreeSet<DropKey>,
    /// Crystals that went out since somebody last asked.
    lost: Vec<i32>,
}

/// What one player sees, and where that player was then.
#[derive(Default)]
struct Seen {
    at: Option<([i32; 2], u64)>,
    pieces: BTreeMap<DropKey, i32>,
}

/// Numbers that tell without the lock whether there is anything to do.
#[derive(Default)]
pub(super) struct Tally {
    pieces: AtomicUsize,
    shown: AtomicBool,
}

impl Tally {
    pub(super) fn of(live: &Live) -> Self {
        Self {
            pieces: live.gallery.len().into(),
            shown: false.into(),
        }
    }
}

impl Gallery {
    pub(super) fn len(&self) -> usize {
        self.pieces.len()
    }

    fn by_id(&self, id: i32) -> Option<(DropKey, &Piece)> {
        let mut pieces = self.pieces.iter();
        let found = pieces.find(|(_, piece)| piece.id == id);
        found.map(|(key, piece)| (*key, piece))
    }

    pub(super) fn load(&mut self, id: i32, key: DropKey, prop: Prop, stored: (u64, usize)) {
        let (revision, cost) = stored;
        self.insert(
            key,
            Piece {
                id,
                prop,
                revision,
                cost,
            },
        );
    }

    fn insert(&mut self, key: DropKey, piece: Piece) {
        if piece.prop.body == Body::Stand {
            self.loose.insert(key);
        }
        self.pieces.insert(key, piece);
        self.turn += 1;
        self.signals = true;
    }

    pub(super) fn revision(&self, key: DropKey) -> Option<u64> {
        self.pieces.get(&key).map(|piece| piece.revision)
    }
}

/// An entity as a player who clicks it finds it.
#[derive(Clone, Debug)]
pub(crate) struct Exhibit {
    pub key: DropKey,
    pub prop: Prop,
    pub bounds: Aabb,
}

/// What hits a standing entity.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) enum Blow {
    Hand {
        creative: bool,
    },
    Shot {
        creative: bool,
    },
    Blast,
    /// Its support is gone or it burned.
    Loss,
}

/// An end crystal and where it stands.
pub(crate) struct Gem {
    pub id: i32,
    pub uuid: Uuid,
    pub at: [f64; 3],
}

/// What came of a blow.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub(crate) struct Toll {
    /// It felt the blow.
    pub hurt: bool,
    /// A crystal bursts here.
    pub burst: Option<[f64; 3]>,
    /// The number of that crystal.
    pub crystal: Option<i32>,
}

fn overlap(a: &Aabb, b: &Aabb) -> bool {
    (0..3).all(|axis| a.min[axis] < b.max[axis] - 1e-7 && a.max[axis] > b.min[axis] + 1e-7)
}

/// Whether a block holds something that hangs on this side of it.
fn supports(block: zerqon_blocks::State<'_>, side: Direction) -> bool {
    let diode = matches!(block.key(), "minecraft:repeater" | "minecraft:comparator");
    block.solid() || diode && side.horizontal()
}

/// Whether the support and the free room of something hanging are there.
/// Nothing means that the land is not loaded.
pub(crate) fn hangs(
    prop: &Prop,
    ground: &Ground,
    data: &GameData,
    scratch: &mut Vec<Aabb>,
) -> Option<bool> {
    if prop.flag("Fixed") {
        return Some(true);
    }
    let bounds = prop.bounds(data);
    if !ground.collect(bounds, [0.0; 3], scratch) {
        return None;
    }
    if scratch.iter().any(|shape| overlap(&bounds, shape)) {
        return Some(false);
    }
    let ahead = way(prop.facing);
    let mut whole = true;
    if prop.body == Body::Painting {
        let back = Aabb {
            min: std::array::from_fn(|i| bounds.min[i] - 0.5 * f64::from(ahead[i]) + 1e-7),
            max: std::array::from_fn(|i| bounds.max[i] - 0.5 * f64::from(ahead[i]) - 1e-7),
        };
        for at in Ground::cells(back) {
            whole &= supports(ground.block(at)?, prop.facing);
        }
    } else {
        let at = std::array::from_fn(|axis| prop.cell[axis] - ahead[axis]);
        whole = supports(ground.block(at)?, prop.facing);
    }
    Some(whole)
}

impl ItemDrops {
    pub(super) fn count_gallery(&self, live: &Live) {
        let count = live.gallery.len();
        self.props.pieces.store(count, Ordering::Relaxed);
    }

    /// Whether the world has anything that only stands or hangs.
    pub(crate) fn has_props(&self) -> bool {
        self.props.pieces.load(Ordering::Relaxed) > 0
    }

    pub(crate) fn gallery_awake(&self) -> bool {
        self.has_props() || self.props.shown.load(Ordering::Relaxed)
    }

    fn guide(&self) -> Guide<'_> {
        Guide {
            items: &self.catalog,
            blocks: &self.blocks,
            data: &self.data,
        }
    }

    fn ground(&self) -> Result<Ground> {
        Ok(Ground {
            chunks: self.world.chunk_index()?,
            blocks: Arc::clone(&self.blocks),
            dimension: self.world.dimension,
        })
    }

    /// Lets things fall that lost their support and shows the rest to players.
    pub(crate) async fn tick_props(self: &Arc<Self>, tick: u64) -> Result<()> {
        let mut lease = self.reserve().await?;
        let gameplay = self.world.gameplay_read().await;
        let service = Arc::clone(self);
        self.world
            .execute(move || {
                let _gameplay = gameplay;
                service.world.check_available()?;
                let observers = service.players.snapshots()?;
                if observers.is_empty() && service.world.forced().is_empty() {
                    lease.live.gallery.visible.clear();
                } else {
                    service.mind_props(&mut lease, tick)?;
                    service.show_props(&mut lease.live.gallery, &observers)?;
                }
                let shown = !lease.live.gallery.visible.is_empty();
                service.props.shown.store(shown, Ordering::Relaxed);
                if std::mem::take(&mut lease.live.gallery.signals) {
                    let frames = lease.live.gallery.pieces.values();
                    let frames = frames.filter_map(|piece| {
                        let place = (piece.prop.cell, piece.prop.facing.id());
                        Some((place, piece.prop.signal()?))
                    });
                    service.world.read_frames(frames.collect())?;
                }
                Ok(())
            })
            .await
    }

    fn mind_props(&self, lease: &mut DropLease, tick: u64) -> Result<()> {
        let ground = self.ground()?;
        let mut scratch = Vec::new();
        let mut lost = Vec::new();
        let mut moved = Vec::new();
        let gallery = &mut lease.live.gallery;
        for (&key, piece) in &mut gallery.pieces {
            if !(tick + piece.id as u64).is_multiple_of(CHECK) {
                continue;
            }
            let prop = &piece.prop;
            if prop.body.hangs() {
                if hangs(prop, &ground, &self.data, &mut scratch) == Some(false) {
                    lost.push(key);
                }
            } else if prop.body == Body::Stand {
                gallery.loose.insert(key);
            }
        }
        for key in gallery.loose.clone() {
            let Some(piece) = gallery.pieces.get_mut(&key) else {
                gallery.loose.remove(&key);
                continue;
            };
            let before = piece.prop.position;
            let rests = fall(&mut piece.prop, &ground, &self.data, &mut scratch);
            if piece.prop.position[1] < f64::from(ground.floor() - 64) || piece.prop.burning > ASHES
            {
                lost.push(key);
            }
            if rests {
                gallery.loose.remove(&key);
            }
            if before != piece.prop.position {
                moved.push((key, rests));
            }
        }
        for (key, rests) in moved {
            let (id, prop) = {
                let piece = &lease.live.gallery.pieces[&key];
                (piece.id, piece.prop.clone())
            };
            let sync =
                entity_packets::try_position_sync(id, prop.position, prop.yaw, prop.pitch, rests)?;
            self.tell_seers(&lease.live.gallery, key, &[sync.into()])?;
            if rests {
                lease.change_prop(key, Some(prop), Vec::new())?;
            }
        }
        for key in lost {
            lease.knock(key, Blow::Loss, tick)?;
        }
        Ok(())
    }

    fn tell_seers(&self, gallery: &Gallery, key: DropKey, packets: &[Bytes]) -> Result<()> {
        let batches = gallery
            .visible
            .iter()
            .filter(|(_, seen)| seen.pieces.contains_key(&key))
            .map(|(&(uuid, id), _)| (uuid, id, packets.to_vec()))
            .collect();
        self.players.dispatch_batches(batches)?;
        Ok(())
    }

    fn show_props(
        &self,
        gallery: &mut Gallery,
        observers: &[crate::players::PlayerSnapshot],
    ) -> Result<()> {
        let active: BTreeSet<_> = observers.iter().map(|p| (p.uuid, p.id)).collect();
        gallery.visible.retain(|viewer, _| active.contains(viewer));
        let mut dispatch = Vec::new();
        for player in observers {
            let cell = [0, 2].map(|axis| (player.position.xyz[axis] / 16.0).floor() as i32);
            let seen = gallery.visible.entry((player.uuid, player.id)).or_default();
            if seen.at == Some((cell, gallery.turn)) {
                continue;
            }
            seen.at = Some((cell, gallery.turn));
            let middle = cell.map(|axis| f64::from(axis) * 16.0 + 8.0);
            let near = |piece: &Piece| {
                let [x, _, z] = piece.prop.position;
                (x - middle[0]).abs() <= SIGHT && (z - middle[1]).abs() <= SIGHT
            };
            let current: BTreeMap<_, _> = gallery
                .pieces
                .iter()
                .filter(|(_, piece)| near(piece))
                .map(|(&key, piece)| (key, piece.id))
                .collect();
            let mut packets: Vec<Bytes> = Vec::new();
            let removed: Vec<_> = seen
                .pieces
                .iter()
                .filter(|(key, _)| !current.contains_key(key))
                .map(|(_, id)| *id)
                .collect();
            if !removed.is_empty() {
                packets.push(entity_packets::remove_entities(&removed).into());
            }
            for (key, &id) in &current {
                if !seen.pieces.contains_key(key) {
                    let prop = &gallery.pieces[key].prop;
                    match prop.appear(id, key.uuid, &self.guide()) {
                        Ok(born) => packets.extend(born),
                        // One broken entity must not hide all the others.
                        Err(error) => tracing::warn!(id, %error, "An entity cannot be shown"),
                    }
                }
            }
            seen.pieces = current;
            if !packets.is_empty() {
                dispatch.push((player.uuid, player.id, packets));
            }
        }
        self.players.dispatch_batches(dispatch)?;
        Ok(())
    }

    pub(crate) async fn exhibit(&self, id: i32) -> Option<Exhibit> {
        if !self.has_props() {
            return None;
        }
        let live = self.live.lock().await;
        let (key, piece) = live.gallery.by_id(id)?;
        Some(Exhibit {
            key,
            prop: piece.prop.clone(),
            bounds: piece.prop.bounds(&self.data),
        })
    }

    /// Whether another frame or painting is in the way of this one.
    pub(crate) async fn crowded(&self, prop: &Prop) -> bool {
        let live = self.live.lock().await;
        let bounds = prop.bounds(&self.data);
        live.gallery.pieces.values().any(|piece| {
            let other = &piece.prop;
            let same = prop.body == Body::Painting && other.body == Body::Painting;
            let rivals = other.body.hangs() && (same || other.facing == prop.facing);
            rivals && overlap(&bounds, &other.bounds(&self.data))
        })
    }

    /// Everything that a shot may hit besides players and mobs, by number.
    pub(crate) async fn targets(&self) -> Vec<(i32, Aabb)> {
        if !self.has_props() && !self.has_vehicles() {
            return Vec::new();
        }
        let live = self.live.lock().await;
        let pieces = live.gallery.pieces.values();
        pieces
            .filter(|piece| !piece.prop.untouchable() && piece.prop.body != Body::Interaction)
            .map(|piece| (piece.id, piece.prop.bounds(&self.data)))
            .chain(live.fleet.bodies())
            .collect()
    }

    /// Hits a standing entity. Returns nothing if there is none.
    pub(crate) async fn knock(self: &Arc<Self>, id: i32, blow: Blow) -> Result<Option<Toll>> {
        let mut lease = self.reserve().await?;
        let Some((key, _)) = lease.live.gallery.by_id(id) else {
            return Ok(None);
        };
        let now = self.world.game_time()?;
        lease.knock(key, blow, now).map(Some)
    }

    /// Hits everything that a blast reaches.
    pub(crate) async fn blast_props(
        self: &Arc<Self>,
        hits: impl Fn(&Aabb) -> f32 + Send,
    ) -> Result<()> {
        if !self.has_props() {
            return Ok(());
        }
        let mut lease = self.reserve().await?;
        let struck: Vec<_> = lease
            .live
            .gallery
            .pieces
            .iter()
            .filter(|(_, piece)| hits(&piece.prop.bounds(&self.data)) > 0.0)
            .map(|(key, _)| *key)
            .collect();
        for key in struck {
            lease.knock(key, Blow::Blast, 0)?;
        }
        Ok(())
    }

    pub(super) fn gallery_view(&self, live: &Live) -> Vec<serde_json::Value> {
        let pieces = live.gallery.pieces.iter();
        pieces
            .map(|(key, piece)| {
                let prop = &piece.prop;
                let [x, y, z] = prop.position;
                let [width, height] = prop.size();
                serde_json::json!({
                    "uuid": key.uuid, "id": piece.id, "type": prop.body.key(),
                    "x": x, "y": y, "z": z, "motion_x": 0.0, "motion_y": 0.0, "motion_z": 0.0,
                    "yaw": prop.yaw, "pitch": prop.pitch, "on_ground": true,
                    "width": width, "height": height,
                    "custom_name": prop.extra.get("CustomName").map(crate::nbt::Nbt::json),
                    "invisible": prop.flag("Invisible"), "glowing": prop.flag("Glowing"),
                    "invulnerable": prop.flag("Invulnerable"), "silent": prop.flag("Silent"),
                    "gravity": !prop.flag("NoGravity"),
                })
            })
            .collect()
    }

    /// Every standing entity by its number.
    pub(crate) async fn props(&self) -> HashMap<i32, Prop> {
        let live = self.live.lock().await;
        let pieces = live.gallery.pieces.values();
        pieces.map(|piece| (piece.id, piece.prop.clone())).collect()
    }

    /// Every end crystal.
    pub(crate) async fn gems(&self) -> Vec<Gem> {
        if !self.has_props() {
            return Vec::new();
        }
        let live = self.live.lock().await;
        let pieces = live.gallery.pieces.iter();
        pieces
            .filter(|(_, piece)| piece.prop.body == Body::Crystal)
            .map(|(key, piece)| Gem {
                id: piece.id,
                uuid: key.uuid,
                at: piece.prop.position,
            })
            .collect()
    }

    /// The crystals that went out since the last call.
    pub(crate) async fn take_lost_gems(&self) -> Vec<i32> {
        std::mem::take(&mut self.live.lock().await.gallery.lost)
    }

    /// Takes entities out of the world without a trace.
    pub(crate) async fn discard_props(self: &Arc<Self>, ids: &BTreeSet<i32>) -> Result<usize> {
        self.reserve().await?.vanish_props(ids)
    }

    /// Puts a new entity into the world, outside of any inventory.
    pub(crate) async fn exhibit_new(self: &Arc<Self>, prop: Prop) -> Result<(i32, Uuid)> {
        let mut lease = self.reserve().await?;
        let key = DropKey::new(Uuid::new_v4());
        let service = Arc::clone(self);
        self.world
            .execute(move || {
                let write = lease.stage_prop(key, prop)?;
                let revision = service.commit_records(&lease.live, &[write])?;
                lease.publish_new(revision)?;
                Ok((lease.live.gallery.pieces[&key].id, key.uuid))
            })
            .await
    }

    /// Changes an entity as commands and plugins do.
    pub(crate) async fn rewrite_prop(
        self: &Arc<Self>,
        id: i32,
        change: impl FnOnce(&mut Prop, &Lexicon<'_>) -> Result<()>,
    ) -> Result<bool> {
        let mut lease = self.reserve().await?;
        let Some((key, piece)) = lease.live.gallery.by_id(id) else {
            return Ok(false);
        };
        let mut prop = piece.prop.clone();
        let words = Lexicon {
            items: &self.catalog,
            blocks: &self.blocks,
            data: &self.data,
        };
        change(&mut prop, &words)?;
        // A look that clients cannot read must never be stored.
        prop.appear(id, key.uuid, &self.guide())?;
        lease.furnish_prop(key, &prop)?;
        lease.change_prop(key, Some(prop), Vec::new())?;
        Ok(true)
    }
}

/// One tick in the air. Returns whether it stands.
fn fall(prop: &mut Prop, ground: &Ground, data: &GameData, scratch: &mut Vec<Aabb>) -> bool {
    if prop.untouchable() || prop.flag("NoGravity") {
        return true;
    }
    let bounds = prop.bounds(data);
    if ground.lava(bounds) && !prop.flag("Invulnerable") {
        prop.burning += 1;
    }
    let way = (prop.falling - 0.08) * 0.98;
    if !ground.collect(bounds, [0.0, way, 0.0], scratch) {
        return true;
    }
    let below = scratch.iter().filter(|shape| {
        [0, 2].into_iter().all(|axis| {
            shape.min[axis] < bounds.max[axis] - 1e-7 && shape.max[axis] > bounds.min[axis] + 1e-7
        }) && shape.max[1] <= bounds.min[1] + 1e-7
    });
    let floor = below.map(|shape| shape.max[1]).reduce(f64::max);
    let next = prop.position[1] + way;
    match floor.filter(|floor| next <= *floor) {
        Some(floor) => {
            prop.position[1] = floor;
            prop.falling = 0.0;
            prop.burning == 0
        }
        None => {
            prop.position[1] = next;
            prop.falling = way;
            false
        }
    }
}

impl DropLease {
    pub(crate) fn prop(&self, key: DropKey) -> Option<(&Prop, u64)> {
        let piece = self.live.gallery.pieces.get(&key)?;
        Some((&piece.prop, piece.revision))
    }

    fn write_prop(&self, key: DropKey, prop: &Prop) -> Result<DropWrite> {
        let service = &self.service;
        Ok(DropWrite {
            key,
            replacement: Some(prop.encode(service.world_id, key, &service.catalog)?),
        })
    }

    /// The write that puts something into a frame or onto a stand. Until the
    /// commit its weight counts for everything else that this lease adds.
    pub(crate) fn furnish_prop(&mut self, key: DropKey, prop: &Prop) -> Result<DropWrite> {
        let write = self.write_prop(key, prop)?;
        let old = self.live.gallery.pieces.get(&key).map_or(0, |it| it.cost);
        self.grow(key, old, &write)?;
        Ok(write)
    }

    pub(crate) fn stage_prop(&mut self, key: DropKey, prop: Prop) -> Result<DropWrite> {
        let write = self.write_prop(key, &prop)?;
        let cost = write.replacement.as_ref().map_or(0, fleet::cost);
        if self.full(cost) {
            return Err(ItemsFull.into());
        }
        let piece = Piece {
            id: self.service.ids.next()?,
            prop,
            revision: 0,
            cost,
        };
        self.hung.push((key, piece));
        Ok(write)
    }

    pub(super) fn publish_hung(&mut self, revision: u64) -> Result<()> {
        if self.hung.is_empty() {
            return Ok(());
        }
        for (key, mut piece) in self.hung.drain(..) {
            piece.revision = revision;
            self.live.bytes += piece.cost;
            self.live.gallery.insert(key, piece);
        }
        self.service.count_gallery(&self.live);
        let observers = self.service.players.snapshots()?;
        self.service.show_props(&mut self.live.gallery, &observers)
    }

    /// After the commit of `write_prop`: tells everybody how it looks now.
    pub(crate) fn publish_prop(&mut self, key: DropKey, prop: Prop, revision: u64) -> Result<()> {
        let service = Arc::clone(&self.service);
        self.growing.remove(&key);
        let cost = self.write_prop(key, &prop)?.replacement;
        let cost = cost.as_ref().map_or(0, fleet::cost);
        let live = &mut *self.live;
        let piece = live.gallery.pieces.get_mut(&key).ok_or("entity missing")?;
        live.bytes = live.bytes.saturating_sub(piece.cost).saturating_add(cost);
        let old = std::mem::replace(&mut piece.prop, prop);
        (piece.cost, piece.revision) = (cost, revision);
        let (id, prop) = (piece.id, &piece.prop);
        let mut packets = Vec::new();
        if (old.position, old.yaw, old.pitch) != (prop.position, prop.yaw, prop.pitch) {
            if prop.body.hangs() {
                // Clients cannot move it, so it has to appear anew.
                packets.push(entity_packets::remove_entities(&[id]).into());
                packets.extend(prop.appear(id, key.uuid, &service.guide())?);
            } else {
                let sync = entity_packets::try_position_sync(
                    id,
                    prop.position,
                    prop.yaw,
                    prop.pitch,
                    false,
                )?;
                packets.push(sync.into());
                packets.push(entity_packets::head_rotation(id, prop.yaw).into());
            }
            live.gallery.turn += 1;
        }
        if old.extra != prop.extra || old.slots != prop.slots || old.turn != prop.turn {
            packets.push(prop.metadata(id, &service.guide())?);
            packets.extend(prop.equipment(id, &service.catalog)?);
        }
        if prop.body == Body::Stand && old.falling == prop.falling {
            live.gallery.loose.insert(key);
        }
        live.gallery.signals |= prop.body.frame();
        if !packets.is_empty() {
            service.tell_seers(&live.gallery, key, &packets)?;
        }
        Ok(())
    }

    /// Stores a change that no inventory takes part in. Without a new state it
    /// disappears. The items land where they belong.
    fn change_prop(
        &mut self,
        key: DropKey,
        prop: Option<Prop>,
        items: Vec<(ItemStack, [f64; 3])>,
    ) -> Result<()> {
        let service = Arc::clone(&self.service);
        let mut writes = vec![match &prop {
            Some(prop) => self.write_prop(key, prop)?,
            None => DropWrite {
                key,
                replacement: None,
            },
        }];
        for (stack, position) in items {
            let drop = DropKey::new(Uuid::new_v4());
            let mut record = mined_record(drop, stack, position.map(|v| v.floor() as i32));
            record.position = position;
            match self.stage(drop, record) {
                Ok(write) => writes.push(write),
                // A world full of items loses the rest, as with blocks.
                Err(error) if error.is::<ItemsFull>() => break,
                Err(error) => return Err(error),
            }
        }
        let revision = service.commit_records(&self.live, &writes)?;
        match prop {
            Some(prop) => self.publish_prop(key, prop, revision)?,
            None => {
                let live = &mut *self.live;
                if let Some(piece) = live.gallery.pieces.remove(&key) {
                    live.bytes = live.bytes.saturating_sub(piece.cost);
                    live.gallery.signals |= piece.prop.body.frame();
                    if piece.prop.body == Body::Crystal && live.gallery.lost.len() < 1024 {
                        live.gallery.lost.push(piece.id);
                    }
                }
                live.gallery.loose.remove(&key);
                live.gallery.turn += 1;
                service.count_gallery(live);
                let observers = service.players.snapshots()?;
                service.show_props(&mut live.gallery, &observers)?;
            }
        }
        self.publish_new(revision)
    }

    pub(super) fn vanish_props(&mut self, ids: &BTreeSet<i32>) -> Result<usize> {
        let pieces = self.live.gallery.pieces.iter();
        let gone: Vec<_> = pieces
            .filter(|(_, piece)| ids.contains(&piece.id))
            .map(|(key, _)| *key)
            .collect();
        for key in &gone {
            self.change_prop(*key, None, Vec::new())?;
        }
        Ok(gone.len())
    }

    fn knock(&mut self, key: DropKey, blow: Blow, now: u64) -> Result<Toll> {
        let service = Arc::clone(&self.service);
        let piece = &self.live.gallery.pieces[&key];
        let (id, mut prop) = (piece.id, piece.prop.clone());
        let creative = matches!(
            blow,
            Blow::Hand { creative: true } | Blow::Shot { creative: true }
        );
        let lost = blow == Blow::Loss;
        let mut toll = Toll::default();
        if prop.untouchable()
            || prop.body == Body::Interaction
            || !lost && !creative && (prop.flag("Invulnerable") || prop.flag("Fixed"))
        {
            return Ok(toll);
        }
        let leaves = service.players.rules().enabled(Rule::EntityDrops);
        let cell = prop.position.map(|v| v.floor() as i32);
        let sound = |name: &str| Noise::sound(name, NEUTRAL, cell, [1.0, 1.0], None);
        let whole = |prop: &Prop| -> Result<ItemStack> {
            let item = service.catalog.item_id(prop.body.key());
            let item = ItemStack::new(item.ok_or("item missing")?, 1, Default::default())?;
            let name = prop.extra.get("CustomName").map(crate::nbt::Nbt::json);
            crate::carried::titled(item, name, &service.catalog)
        };
        toll.hurt = true;
        match prop.body {
            Body::Frame | Body::GlowFrame => {
                let ahead = way(prop.facing).map(f64::from);
                let at = std::array::from_fn(|axis| prop.position[axis] + 0.15 * ahead[axis]);
                let glow = if prop.body == Body::GlowFrame {
                    "glow_"
                } else {
                    ""
                };
                let held = prop.slots[0].take();
                let mut items = Vec::new();
                if leaves && !creative {
                    let chance = prop.extra.get("ItemDropChance");
                    let chance = chance.and_then(crate::nbt::Nbt::number).unwrap_or(1.0);
                    let lucky = crate::loot::Dice::random().unit() < chance;
                    items.extend(held.clone().filter(|_| lucky).map(|stack| (stack, at)));
                }
                if held.is_some() && !matches!(blow, Blow::Blast | Blow::Loss) {
                    prop.turn = 0;
                    self.change_prop(key, Some(prop), items)?;
                    let sound = sound(&format!("minecraft:entity.{glow}item_frame.remove_item"));
                    service.world.make_noise(&[sound])?;
                    return Ok(toll);
                }
                if leaves && !creative {
                    items.push((whole(&prop)?, at));
                }
                self.change_prop(key, None, items)?;
                let sound = sound(&format!("minecraft:entity.{glow}item_frame.break"));
                service.world.make_noise(&[sound])?;
            }
            Body::Painting => {
                let mut items = Vec::new();
                if leaves && !creative {
                    let ahead = way(prop.facing).map(f64::from);
                    let at = std::array::from_fn(|axis| prop.position[axis] + 0.15 * ahead[axis]);
                    items.push((whole(&prop)?, at));
                }
                self.change_prop(key, None, items)?;
                service
                    .world
                    .make_noise(&[sound("minecraft:entity.painting.break")])?;
            }
            Body::Stand => {
                if prop.flag("Invisible") && !lost {
                    return Ok(Toll::default());
                }
                let first = now.saturating_sub(prop.struck) > TWICE || prop.struck == 0;
                if blow == (Blow::Hand { creative: false }) && first {
                    let piece = self.live.gallery.pieces.get_mut(&key);
                    piece.ok_or("entity missing")?.prop.struck = now;
                    service.world.make_noise(&[Noise::entity(cell, id, 32)])?;
                    return Ok(toll);
                }
                let mut items = Vec::new();
                if !creative {
                    let [x, y, z] = cell.map(f64::from);
                    if leaves && !matches!(blow, Blow::Blast | Blow::Loss) {
                        items.push((whole(&prop)?, [x + 0.5, y + 0.5, z + 0.5]));
                    }
                    let worn = prop.slots.iter().flatten().cloned();
                    items.extend(worn.map(|stack| (stack, [x + 0.5, y + 1.5, z + 0.5])));
                }
                self.change_prop(key, None, items)?;
                let mut noises = vec![sound("minecraft:entity.armor_stand.break")];
                let kind = service.data.particle_type("minecraft:block");
                let planks = service
                    .blocks
                    .resolve("minecraft:oak_planks", &Default::default());
                if let (Some(kind), Ok(planks)) = (kind, planks) {
                    let ([width, height], [x, y, z]) = (prop.size(), prop.position);
                    let middle = [x, y + height / 1.5, z];
                    let spread = [width / 4.0, height / 4.0, width / 4.0].map(|v| v as f32);
                    noises.push(Noise::splinters(middle, spread, kind, planks.0));
                }
                service.world.make_noise(&noises)?;
            }
            Body::Crystal => {
                toll.crystal = Some(id);
                self.change_prop(key, None, Vec::new())?;
                if blow != Blow::Blast && !lost {
                    toll.burst = Some(prop.position);
                }
            }
            _ => {}
        }
        Ok(toll)
    }
}
