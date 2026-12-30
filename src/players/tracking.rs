//! Plan one tick of entity replication. A viewer with a stationary view only
//! needs changes. A moving viewer needs both old and new neighborhoods. Player
//! list updates remain global, including for different dimensions.
use super::*;
use std::{cell::OnceCell, collections::HashMap};
mod relative;
mod visibility;

type Cell = (Dimension, i32, i32);

/// The immutable player snapshot and its visibility bits share the same
/// publication lock. A bit index is the UUID order of this exact snapshot.
#[derive(Default)]
pub(super) struct Frame {
    pub(super) members: BTreeMap<Uuid, ReplicatedPlayer>,
    hidden: personal::Hidden,
    matrix: Option<Vec<u64>>,
}

#[derive(Default)]
struct Row<'a> {
    before: Option<&'a ReplicatedPlayer>,
    after: Option<&'a ReplicatedPlayer>,
    spawn: OnceCell<PacketBatch>,
    movement: OnceCell<Vec<Bytes>>,
    latency: OnceCell<Bytes>,
    compact_motion: bool,
}

impl Row<'_> {
    fn same_session(&self) -> bool {
        matches!((self.before, self.after), (Some(a), Some(b)) if a.id == b.id)
    }

    fn global_change(&self) -> bool {
        !matches!((self.before, self.after), (Some(a), Some(b)) if a.id == b.id && a.latency == b.latency)
    }

    fn changed(&self) -> bool {
        self.global_change()
            || self.before.zip(self.after).is_some_and(|(a, b)| {
                a.position != b.position
                    || a.dimension != b.dimension
                    || a.spawn_revision != b.spawn_revision
                    || a.equipment != b.equipment
            })
    }

    fn movement(&self, before: &ReplicatedPlayer, player: &ReplicatedPlayer) -> &[Bytes] {
        self.movement.get_or_init(|| {
            let mut packets = Vec::with_capacity(2);
            let relative = self
                .compact_motion
                .then(|| relative::movement(player.id, before.position, player.position))
                .flatten();
            packets.push(
                relative
                    .unwrap_or_else(|| {
                        entity_packets::position_sync(
                            player.id,
                            player.position.xyz,
                            player.position.yaw,
                            player.position.pitch,
                            player.position.on_ground,
                        )
                    })
                    .into(),
            );
            // Spawn includes head yaw. A retained observer needs another
            // angle packet only when the quantized network value changes.
            if entity_packets::angle(before.position.yaw)
                != entity_packets::angle(player.position.yaw)
            {
                packets.push(entity_packets::head_rotation(player.id, player.position.yaw).into());
            }
            packets
        })
    }

    fn latency(&self, uuid: Uuid, player: &ReplicatedPlayer) -> Bytes {
        self.latency
            .get_or_init(|| {
                let mut packet = vec![71, 0x10, 1];
                packet.extend_from_slice(uuid.as_bytes());
                zerqon_protocol::codec::put_varint(player.latency, &mut packet);
                packet.into()
            })
            .clone()
    }
}

fn same_view(a: &ReplicatedPlayer, b: &ReplicatedPlayer) -> bool {
    a.dimension == b.dimension
        && a.position.xyz[0] == b.position.xyz[0]
        && a.position.xyz[2] == b.position.xyz[2]
}

fn cell(player: &ReplicatedPlayer, width: f64) -> Cell {
    let [x, _, z] = player.position.xyz;
    (
        player.dimension,
        (x / width).floor() as i32,
        (z / width).floor() as i32,
    )
}

// Subtraction in the exact visibility predicate can round to the radius
// even if floor() put the endpoints two cells apart (-1e-16 and 128).
// Include just the affected rows in every neighborhood.
fn at_rounded_edge(player: &ReplicatedPlayer, width: f64) -> bool {
    let (_, cx, cz) = cell(player, width);
    let on_edge = |v: f64, c: i32| {
        let lower = f64::from(c) * width;
        v < lower || lower + width - v <= width * (2. * f64::EPSILON)
    };
    on_edge(player.position.xyz[0], cx) || on_edge(player.position.xyz[2], cz)
}

struct Plan<'a> {
    rows: Vec<(Uuid, Row<'a>)>,
    initial_profiles: OnceCell<Option<Vec<Bytes>>>,
    grouped_latency: OnceCell<Option<Vec<Bytes>>>,
    all: Vec<usize>,
    changes: Vec<usize>,
    global: Vec<usize>,
    edges: Vec<usize>,
    cells: HashMap<Cell, Members>,
    width: f64,
    /// Whom plugins hid from whom, in the last tick and in this one.
    hidden: Option<(&'a personal::Hidden, &'a personal::Hidden)>,
}

#[derive(Default)]
struct Members {
    indices: Vec<usize>,
    nearby: OnceCell<Vec<usize>>,
    changed: OnceCell<Vec<usize>>,
}

struct Crowd {
    packets: Arc<[Bytes]>,
    omit: Vec<std::ops::Range<usize>>,
}

type Destination = (mpsc::Sender<PacketBatch>, watch::Sender<bool>);

impl<'a> Plan<'a> {
    /// Independent clusters can share one packet list per occupied cell.
    /// Boundary crossings, churn, respawns and adjacent occupied cells use
    /// the general visibility algorithm, including old neighborhoods.
    fn isolated_cells(&self, players: &Players) -> bool {
        if self.cells.len() < 2
            || self.width != players.radius
            || self.changes.len() < 8
            || !self.edges.is_empty()
        {
            return false;
        }
        self.rows.iter().all(|(_, row)| {
            row.before.zip(row.after).is_some_and(|(a, b)| {
                a.id == b.id
                    && a.spawn_revision == b.spawn_revision
                    && cell(a, self.width) == cell(b, self.width)
            })
        }) && self.cells.keys().all(|&(world, x, z)| {
            // Each pair only needs to be examined once.
            [(0, 1), (1, -1), (1, 0), (1, 1)]
                .into_iter()
                .all(|(dx, dz)| {
                    !self
                        .cells
                        .contains_key(&(world, x.saturating_add(dx), z.saturating_add(dz)))
                })
        })
    }

    fn latency_packets(&self) -> Vec<Bytes> {
        // Membership is stable. Latency updates belong to every tab list,
        // including the local player's entry. Send small groups to avoid
        // repeatedly compressing the same update at the default threshold.
        self.global
            .chunks(11)
            .map(|indices| {
                let mut packet = vec![71, 0x10, indices.len() as u8];
                for &i in indices {
                    let (uuid, row) = &self.rows[i];
                    packet.extend_from_slice(uuid.as_bytes());
                    zerqon_protocol::codec::put_varint(
                        row.after.expect("stable session").latency,
                        &mut packet,
                    );
                }
                packet.into()
            })
            .collect()
    }

    fn publish_cells(&self, destinations: &[Destination]) {
        let latency = self.latency_packets();
        for members in self.cells.values() {
            let indices = &members.indices;
            let mut packets = latency.clone();
            let mut omit = Vec::with_capacity(indices.len());
            for &index in indices {
                let row = &self.rows[index].1;
                let (before, current) = row.before.zip(row.after).expect("stable session");
                let start = packets.len();
                if before.position != current.position {
                    packets.extend_from_slice(row.movement(before, current));
                }
                if before.equipment != current.equipment
                    && let Some(equipment) = &current.equipment
                {
                    packets.push(equipment.clone());
                }
                omit.push(start..packets.len());
            }
            if packets.is_empty() {
                continue;
            }
            let packets: Arc<[Bytes]> = packets.into();
            for (&index, skip) in indices.iter().zip(omit) {
                if skip.len() < packets.len() {
                    let (outbound, disconnect) = &destinations[index];
                    send_or_disconnect(
                        outbound,
                        disconnect,
                        PacketBatch::shared(Vec::new(), &packets, skip),
                    );
                }
            }
        }
    }
    /// If everyone saw everyone else on both ticks and no session was
    /// replaced, the only viewer-specific difference is the local player.
    fn crowd(&self, players: &Players) -> Option<Crowd> {
        if self.rows.len() < 64
            || self.changes.len() < 8
            || !self.rows.iter().all(|(_, row)| {
                row.before.zip(row.after).is_some_and(|(a, b)| {
                    a.id == b.id
                        && a.spawn_revision == b.spawn_revision
                        && a.dimension == b.dimension
                })
            })
            || !players.mutually_visible(
                self.rows
                    .iter()
                    .filter_map(|(_, row)| row.before.map(|p| (p.dimension, p.position))),
            )
            || !players.mutually_visible(
                self.rows
                    .iter()
                    .filter_map(|(_, row)| row.after.map(|p| (p.dimension, p.position))),
            )
        {
            return None;
        }
        let mut packets = Vec::with_capacity(self.changes.len());
        let mut omit = Vec::with_capacity(self.rows.len());
        for (uuid, row) in &self.rows {
            let (before, current) = row.before.zip(row.after)?;
            // Tab-list latency is also visible to the subject.
            if before.latency != current.latency {
                packets.push(row.latency(*uuid, current));
            }
            let start = packets.len();
            if before.position != current.position {
                packets.extend_from_slice(row.movement(before, current));
            }
            if before.equipment != current.equipment
                && let Some(equipment) = &current.equipment
            {
                packets.push(equipment.clone());
            }
            omit.push(start..packets.len());
        }
        Some(Crowd {
            packets: packets.into(),
            omit,
        })
    }

    fn new(
        previous: &'a BTreeMap<Uuid, ReplicatedPlayer>,
        current: &'a BTreeMap<Uuid, ReplicatedPlayer>,
        radius: f64,
    ) -> Self {
        // Both views are ordered by UUID. Merge without building a third
        // tree or doing a pair of logarithmic lookups for every session.
        let mut rows = Vec::with_capacity(previous.len().max(current.len()));
        let mut old = previous.iter().peekable();
        for (&uuid, player) in current {
            while let Some((&left, before)) = old.next_if(|(key, _)| **key < uuid) {
                rows.push((
                    left,
                    Row {
                        before: Some(before),
                        ..Row::default()
                    },
                ));
            }
            let before = old.next_if(|(key, _)| **key == uuid).map(|(_, p)| p);
            rows.push((
                uuid,
                Row {
                    before,
                    after: Some(player),
                    // Bound bandwidth once a world needs spatial indexing.
                    compact_motion: current.len() >= 128,
                    ..Row::default()
                },
            ));
        }
        rows.extend(old.map(|(&uuid, p)| {
            (
                uuid,
                Row {
                    before: Some(p),
                    ..Row::default()
                },
            )
        }));
        let mut cells = HashMap::<Cell, Members>::new();
        let mut changes = Vec::new();
        let mut global = Vec::new();
        let mut edges = Vec::new();
        let width = radius.max(16.0);
        for (i, (_, row)) in rows.iter().enumerate() {
            if row.changed() {
                changes.push(i);
            }
            if row.global_change() {
                global.push(i);
            }
            if rows.len() >= 128 {
                if row
                    .before
                    .into_iter()
                    .chain(row.after)
                    .any(|p| at_rounded_edge(p, width))
                {
                    edges.push(i);
                }
                let old = row.before.map(|p| cell(p, width));
                let new = row.after.map(|p| cell(p, width));
                if let Some(key) = old {
                    cells.entry(key).or_default().indices.push(i);
                }
                if let Some(key) = new
                    && new != old
                {
                    cells.entry(key).or_default().indices.push(i);
                }
            }
        }
        Self {
            initial_profiles: OnceCell::new(),
            grouped_latency: OnceCell::new(),
            all: (0..rows.len()).collect(),
            rows,
            changes,
            global,
            edges,
            cells,
            width,
            hidden: None,
        }
    }

    /// Whether a viewer could not see a player before, and cannot now.
    fn hidden(&self, viewer: Uuid, uuid: Uuid) -> [bool; 2] {
        let [before, now] = self.hidden_from(viewer);
        [before, now].map(|others| others.is_some_and(|others| others.contains(&uuid)))
    }

    fn hidden_from(&self, viewer: Uuid) -> [Option<&BTreeSet<Uuid>>; 2] {
        self.hidden.map_or([None, None], |(before, now)| {
            [before.get(&viewer), now.get(&viewer)]
        })
    }

    fn candidates<'b>(
        &'b self,
        old: Option<&ReplicatedPlayer>,
        now: &ReplicatedPlayer,
        scratch: &'b mut Vec<usize>,
    ) -> &'b [usize] {
        let Some(old) = old else { return &self.all };
        let stationary = same_view(old, now);
        let direct = if stationary { &self.changes } else { &self.all };
        // Dense crowds and rare changes are cheaper to scan contiguously.
        if self.cells.len() <= 9
            || direct.len() < 64
            || self.global.len() + self.edges.len() >= direct.len() / 2
            || (!self.edges.is_empty()
                && (at_rounded_edge(old, self.width) || at_rounded_edge(now, self.width)))
        {
            return direct;
        }
        let first = cell(old, self.width);
        let last = cell(now, self.width);
        // Selection is shared only within this tick. Exact old/new distance
        // checks below still belong to each observer. Limit the duplication
        // of global profile changes when there are many sparse cells.
        if first == last
            && (self.global.len() + self.edges.len()).saturating_mul(self.cells.len())
                <= self.rows.len() * 8
            && let Some(local) = self.cells.get(&first)
            && local.indices.len() >= 2
        {
            let nearby = local.nearby.get_or_init(|| {
                let mut ids = self.global.clone();
                ids.extend_from_slice(&self.edges);
                let (dimension, x, z) = first;
                for dx in -1..=1 {
                    for dz in -1..=1 {
                        if let Some(members) =
                            self.cells
                                .get(&(dimension, x.saturating_add(dx), z.saturating_add(dz)))
                        {
                            ids.extend_from_slice(&members.indices);
                        }
                    }
                }
                ids.sort_unstable();
                ids.dedup();
                ids
            });
            return if stationary {
                local.changed.get_or_init(|| {
                    nearby
                        .iter()
                        .copied()
                        .filter(|&i| self.rows[i].1.changed())
                        .collect()
                })
            } else {
                nearby
            };
        }
        scratch.clear();
        scratch.extend_from_slice(&self.global);
        scratch.extend_from_slice(&self.edges);
        for (dimension, x, z) in std::iter::once(first).chain((first != last).then_some(last)) {
            for dx in -1..=1 {
                for dz in -1..=1 {
                    if let Some(members) =
                        self.cells
                            .get(&(dimension, x.saturating_add(dx), z.saturating_add(dz)))
                    {
                        let indices = &members.indices;
                        if scratch.len() + indices.len() > direct.len() / 2 {
                            return direct;
                        }
                        scratch.extend_from_slice(indices);
                    }
                }
            }
        }
        scratch.sort_unstable();
        scratch.dedup();
        scratch
    }

    fn publish_each(&self, players: &Players, destinations: &[Destination]) {
        let mut scratch = Vec::new();
        for ((uuid, row, observer), (outbound, disconnect)) in self
            .rows
            .iter()
            .filter_map(|(id, r)| r.after.map(|p| (*id, r, p)))
            .zip(destinations)
        {
            if *disconnect.borrow() {
                continue;
            }
            let old = row.before.filter(|p| p.id == observer.id);
            let batch = self.batch(players, uuid, observer, old, &mut scratch);
            if !batch.is_empty() {
                send_or_disconnect(outbound, disconnect, batch);
            }
        }
    }

    fn batch(
        &self,
        players: &Players,
        viewer: Uuid,
        observer: &ReplicatedPlayer,
        old_observer: Option<&ReplicatedPlayer>,
        scratch: &mut Vec<usize>,
    ) -> Vec<Bytes> {
        let [hidden_before, hidden_now] = self.hidden_from(viewer);
        let targets = if hidden_before == hidden_now {
            self.candidates(old_observer, observer, scratch)
        } else {
            &self.all
        };
        self.batch_for(players, viewer, observer, old_observer, targets)
    }

    // At login a new viewer needs the entire tab list before spawning the
    // corresponding entities. Include current ping in the ADD packet instead
    // of sending a second frame per player. Existing viewers stay incremental.
    fn initial_profiles(&self) -> Option<&[Bytes]> {
        self.initial_profiles
            .get_or_init(|| {
                let mut profiles = Vec::new();
                let mut packet = vec![71, 0x9d, 0];
                for (_, row) in &self.rows {
                    let Some(player) = row.after else { continue };
                    // player_info_add_properties produces one entry, ending in
                    // latency=0 and show_hat=true. Fall back on any format change
                    // or an unusually large signed profile.
                    let entry = player
                        .profile
                        .strip_prefix(&[71, 0x9d, 1])?
                        .strip_suffix(&[0, 1])?;
                    if entry.len() > 16_000 || entry.len() < 20 {
                        return None;
                    }
                    if packet[2] == 64 || packet.len() + entry.len() + 6 > 16_384 {
                        profiles.push(Bytes::from(packet));
                        packet = vec![71, 0x9d, 0];
                    }
                    packet[2] += 1;
                    packet.extend_from_slice(entry);
                    zerqon_protocol::codec::put_varint(player.latency, &mut packet);
                    packet.push(1);
                }
                if packet[2] != 0 {
                    profiles.push(packet.into());
                }
                Some(profiles)
            })
            .as_deref()
    }

    fn batch_for(
        &self,
        players: &Players,
        viewer: Uuid,
        observer: &ReplicatedPlayer,
        old_observer: Option<&ReplicatedPlayer>,
        targets: &[usize],
    ) -> Vec<Bytes> {
        let mut removed_entities = Vec::new();
        let mut removed_profiles = Vec::new();
        let initial = if old_observer.is_none() && self.rows.len() >= 128 && self.hidden.is_none() {
            self.initial_profiles()
        } else {
            None
        };
        let latency = self.grouped_latency.get_or_init(|| {
            (self.rows.len() >= 512
                && self.hidden.is_none()
                && !self.global.is_empty()
                && self.rows.iter().all(|(_, row)| row.same_session()))
            .then(|| self.latency_packets())
        });
        let mut batch = initial.or(latency.as_deref()).unwrap_or_default().to_vec();
        for &i in targets {
            let (uuid, row) = &self.rows[i];
            let [was_hidden, is_hidden] = self.hidden(viewer, *uuid);
            let old = row.before.filter(|_| old_observer.is_some() && !was_hidden);
            let after = row.after.filter(|_| !is_hidden);
            let prior_view = old
                .zip(old_observer)
                .is_some_and(|(p, viewer_state)| *uuid != viewer && players.sees(p, viewer_state));
            let same_session = old.is_some() && after.is_some() && row.same_session();
            let visible = after.is_some_and(|p| *uuid != viewer && players.sees(p, observer));
            let retained = same_session
                && old
                    .zip(row.after)
                    .is_some_and(|(a, b)| a.spawn_revision == b.spawn_revision);
            if prior_view
                && !(visible && retained)
                && let Some(old) = old
            {
                removed_entities.push(old.id);
            }
            if old.is_some() && !same_session {
                removed_profiles.push(*uuid);
            }
            let Some(player) = after else { continue };
            let baseline = old.filter(|_| same_session);
            if initial.is_none() && baseline.is_none() {
                batch.push(player.profile.clone());
            }
            if initial.is_none()
                && latency.is_none()
                && player.latency != baseline.map_or(0, |p| p.latency)
            {
                batch.push(row.latency(*uuid, player));
            }
            if !visible {
                continue;
            }
            if !prior_view || !retained {
                batch.extend(
                    row.spawn
                        .get_or_init(|| spawn_packets(*uuid, player, players.player_type))
                        .iter()
                        .cloned(),
                );
            } else if let Some(before) = baseline {
                if player.position != before.position {
                    batch.extend_from_slice(row.movement(before, player));
                }
                if player.equipment != before.equipment
                    && let Some(equipment) = &player.equipment
                {
                    batch.push(equipment.clone());
                }
            }
        }
        if !removed_profiles.is_empty() {
            batch.insert(
                0,
                entity_packets::player_info_remove(&removed_profiles).into(),
            );
        }
        if !removed_entities.is_empty() {
            batch.insert(0, entity_packets::remove_entities(&removed_entities).into());
        }
        batch
    }
}

#[test]
fn shared_crowd_matches_per_observer_packets_and_falls_back_on_visibility_changes() {
    let players = Players::new(100, 64., 159, Arc::new(EntityIds::default()));
    let old: BTreeMap<_, _> = (1..=100)
        .map(|id| {
            let p = ReplicatedPlayer {
                id,
                dimension: Dimension::Overworld,
                sleep: None,
                spawn_revision: 0,
                position: Position::default(),
                equipment: None,
                profile: Bytes::from_static(&[71]),
                latency: 1,
                health: 20.,
                shared_flags: 0,
                use_flags: 0,
            };
            (Uuid::from_u128(id as u128), p)
        })
        .collect();
    let mut now = old.clone();
    for p in now.values_mut() {
        p.position.xyz[0] += f64::from(p.id % 17);
        if p.id % 2 == 0 {
            p.position.yaw = 116.;
        }
        if p.id % 3 == 0 {
            p.latency = 15;
        }
        if p.id % 5 == 0 {
            p.equipment = Some(Bytes::from_static(&[104]));
        }
    }
    let plan = Plan::new(&old, &now, players.radius);
    let crowd = plan.crowd(&players).unwrap();
    let mut scratch = Vec::new();
    for ((uuid, p), omit) in now.iter().zip(crowd.omit) {
        let actual = PacketBatch::shared(Vec::new(), &crowd.packets, omit);
        let expected = plan.batch(&players, *uuid, p, old.get(uuid), &mut scratch);
        assert!(actual.wire_packets().eq(expected.iter()));
        assert!(actual.shared.as_ref().unwrap().contiguous.get().is_none());
    }
    now.get_mut(&Uuid::from_u128(1)).unwrap().position.xyz[0] = 1000.;
    assert!(
        Plan::new(&old, &now, players.radius)
            .crowd(&players)
            .is_none()
    );
    assert!(
        Plan::new(&now, &old, players.radius)
            .crowd(&players)
            .is_none()
    );
    let mut after = old.clone();
    after.get_mut(&Uuid::from_u128(4)).unwrap().id = 501;
    for p in after.values_mut() {
        p.latency = 100;
    }
    assert!(
        Plan::new(&old, &after, players.radius)
            .crowd(&players)
            .is_none()
    );
}

#[test]
fn overlapping_views_reuse_candidates_without_sharing_exact_visibility() {
    let players = Players::new(500, 128., 159, Arc::new(EntityIds::default()));
    let before: BTreeMap<_, _> = (0..400)
        .map(|id| {
            let c = id / 5;
            let p = ReplicatedPlayer {
                id: id + 1,
                dimension: Dimension::Overworld,
                sleep: None,
                spawn_revision: 0,
                position: Position {
                    xyz: [
                        f64::from(c % 10) * 64. + 8.5,
                        64.,
                        f64::from(c / 10) * 64. + 8.5,
                    ],
                    ..Default::default()
                },
                equipment: None,
                profile: Bytes::from_static(&[71]),
                latency: 1,
                health: 20.,
                shared_flags: 0,
                use_flags: 0,
            };
            (Uuid::from_u128(p.id as u128), p)
        })
        .collect();
    let mut after = before.clone();
    for player in after.values_mut() {
        player.position.xyz[0] += f64::from(player.id % 3 - 1);
        if player.id % 43 == 0 {
            player.latency += 7;
        }
    }
    let plan = Plan::new(&before, &after, players.radius);
    let mut full = Plan::new(&before, &after, players.radius);
    full.cells.clear();
    full.changes.clone_from(&full.all);
    let mut scratch = Vec::new();
    assert!(!plan.isolated_cells(&players));
    for (&uuid, player) in &after {
        let old = before.get(&uuid);
        assert_eq!(
            plan.batch(&players, uuid, player, old, &mut scratch),
            full.batch(&players, uuid, player, old, &mut scratch)
        );
    }
    assert!(
        plan.cells
            .values()
            .all(|cell| cell.nearby.get().is_some() && cell.changed.get().is_some())
    );
}

#[test]
fn indexed_visibility_matches_full_scan_after_moves_quits_and_reconnections() {
    let players = Players::new(300, 64., 159, Arc::new(EntityIds::default()));
    let old: BTreeMap<_, _> = (1..=256)
        .map(|id| {
            let player = ReplicatedPlayer {
                id,
                dimension: Dimension::Overworld,
                sleep: None,
                spawn_revision: 0,
                position: Position {
                    xyz: [
                        f64::from(id % 16 - 8) * 64.,
                        64.,
                        f64::from(id / 16 - 8) * 64.,
                    ],
                    ..Position::default()
                },
                equipment: None,
                profile: Bytes::from_static(&[71]),
                latency: 1,
                health: 20.,
                shared_flags: 0,
                use_flags: 0,
            };
            (Uuid::from_u128(id as u128), player)
        })
        .collect();
    let mut now = old.clone();
    now.remove(&Uuid::from_u128(77));
    for (uuid, p) in &mut now {
        match uuid.as_u128() % 9 {
            0 => p.position.xyz[0] += 129.,
            1 => p.position.xyz[2] -= 1024.,
            2 => p.dimension = Dimension::Nether,
            3 => p.spawn_revision += 1,
            4 => p.position.yaw += 45.,
            _ => {}
        }
        if p.id == 95 {
            p.id = 1500;
        }
        if p.id == 122 {
            p.latency = 80;
        }
    }
    let indexed = Plan::new(&old, &now, players.radius);
    let mut full = Plan::new(&old, &now, players.radius);
    full.cells.clear();
    full.changes.clone_from(&full.all);
    let mut scratch = Vec::new();
    let mut comparisons = 0;
    for (&uuid, player) in &now {
        let before = old.get(&uuid).filter(|p| p.id == player.id);
        comparisons += indexed.candidates(before, player, &mut scratch).len();
        assert_eq!(
            indexed.batch(&players, uuid, player, before, &mut scratch),
            full.batch(&players, uuid, player, before, &mut scratch)
        );
    }
    assert!(comparisons < now.len() * old.len() / 4);
}

pub(super) fn publish(
    players: &Players,
    previous: &mut Frame,
    current: &BTreeMap<Uuid, ReplicatedPlayer>,
    hidden: personal::Hidden,
    destinations: &[Destination],
) {
    // Drop the old matrix on every fallback, including session changes.
    let matrix = previous.matrix.take();
    let hidden_before = std::mem::replace(&mut previous.hidden, hidden);
    let mut plan = Plan::new(&previous.members, current, players.radius);
    // Shared packet lists cannot leave out different players for each viewer.
    if !hidden_before.is_empty() || !previous.hidden.is_empty() {
        plan.hidden = Some((&hidden_before, &previous.hidden));
        plan.publish_each(players, destinations);
        return;
    }
    if plan.isolated_cells(players) {
        plan.publish_cells(destinations);
        return;
    }
    if let Some(crowd) = plan.crowd(players) {
        for ((outbound, disconnect), omit) in destinations.iter().zip(crowd.omit) {
            if omit.len() < crowd.packets.len() {
                send_or_disconnect(
                    outbound,
                    disconnect,
                    PacketBatch::shared(Vec::new(), &crowd.packets, omit),
                );
            }
        }
        return;
    }
    if let Some(sweep) = visibility::Sweep::with_previous(&plan, players, matrix) {
        for (index, (outbound, disconnect)) in destinations.iter().enumerate() {
            if *disconnect.borrow() {
                continue;
            }
            if let Some(batch) = sweep.batch(index) {
                send_or_disconnect(outbound, disconnect, batch);
            }
        }
        previous.matrix = Some(sweep.into_matrix());
        return;
    }
    plan.publish_each(players, destinations);
}
