//! Dense overlapping views. The full-scan oracle in the tests exercises
//! both the visibility edges and the ordering of global/player packets.
use super::*;

/// One bit per directed pair. Restrict the two temporary matrices to at most
/// 16 MiB combined. Sparse populations and roster changes use the cell index.
pub(super) struct Sweep {
    before: Vec<u64>,
    after: Vec<u64>,
    changed: Vec<u64>,
    respawn: Vec<u64>,
    updates: Vec<Update>,
    frames: Arc<[Bytes]>,
    latency_end: u32,
}

struct Update {
    id: i32,
    changed: std::ops::Range<u32>,
    spawn: std::ops::Range<u32>,
}

impl Sweep {
    #[cfg(test)]
    pub(super) fn new(plan: &Plan<'_>, players: &Players) -> Option<Self> {
        Self::with_previous(plan, players, None)
    }

    pub(super) fn into_matrix(self) -> Vec<u64> {
        self.after
    }

    pub(super) fn with_previous(
        plan: &Plan<'_>,
        players: &Players,
        previous: Option<Vec<u64>>,
    ) -> Option<Self> {
        let count = plan.rows.len();
        let radius = players.radius;
        if !(512..=8192).contains(&count)
            || plan.cells.len() * 6 > count
            || plan.changes.len() * 16 < count
            || !radius.is_finite()
            || radius < 0.
            || !plan.rows.iter().all(|(_, row)| row.same_session())
        {
            return None;
        }
        let words = count.div_ceil(64);
        // Same sessions imply identical UUID order. The radius is fixed
        // for the lifetime of Players, so last tick's after is exactly before.
        let before = previous.unwrap_or_else(|| {
            matrix(
                plan.rows.iter().filter_map(|(_, r)| r.before),
                count,
                radius,
            )
        });
        debug_assert_eq!(before.len(), count * words);
        let after = matrix(plan.rows.iter().filter_map(|(_, r)| r.after), count, radius);
        let mut changed = vec![0; words];
        let mut respawn = vec![0; words];
        let mut updates = Vec::with_capacity(count);
        let mut frames = plan.latency_packets();
        let latency_end = frames.len() as u32;
        // Keep a single immutable set of packets per tick. The queue of a
        // viewer owns only a visibility mask and one reference to the set.
        // At most 8192 targets and a small fixed number of frames per target.
        for (i, (uuid, row)) in plan.rows.iter().enumerate() {
            let (old, new) = row.before.zip(row.after)?;
            let start = frames.len() as u32;
            if old.position != new.position {
                frames.extend_from_slice(row.movement(old, new));
            }
            if old.equipment != new.equipment
                && let Some(equipment) = &new.equipment
            {
                frames.push(equipment.clone());
            }
            let middle = frames.len() as u32;
            if start != middle {
                changed[i / 64] |= 1 << (i % 64);
            }
            let reset = old.spawn_revision != new.spawn_revision;
            if reset {
                respawn[i / 64] |= 1 << (i % 64);
            }
            // Visibility is symmetric. If this row gained no viewer and did
            // not respawn, no other row can need this player's spawn frames.
            if reset || (i * words..(i + 1) * words).any(|w| after[w] & !before[w] != 0) {
                frames.extend(spawn_packets(*uuid, new, players.player_type));
            }
            updates.push(Update {
                id: new.id,
                changed: start..middle,
                spawn: middle..frames.len() as u32,
            });
        }
        Some(Self {
            before,
            after,
            changed,
            respawn,
            updates,
            frames: frames.into(),
            latency_end,
        })
    }

    pub(super) fn batch(&self, viewer: usize) -> Option<PacketBatch> {
        // A near-total crowd (one distant observer) must not retain a full
        // list of indices per observer on the bounded queues. Frames are in
        // wire order, so one bit per frame is sufficient, including latency.
        let mut mask = vec![0_u64; self.frames.len().div_ceil(64)];
        let mut select = |range: std::ops::Range<u32>| {
            for index in range {
                mask[index as usize / 64] |= 1 << (index % 64);
            }
        };
        select(0..self.latency_end);
        let mut removed = Vec::new();
        let offset = viewer * self.changed.len();
        for word in 0..self.changed.len() {
            let old = self.before[offset + word];
            let now = self.after[offset + word];
            let reset = self.respawn[word];
            let lost = old & (!now | reset);
            let gained = now & (!old | reset);
            let mut bits = lost | gained | (now & self.changed[word]);
            if word == viewer / 64 {
                bits &= !(1 << (viewer % 64));
            }
            while bits != 0 {
                let bit = bits.trailing_zeros();
                let target = &self.updates[word * 64 + bit as usize];
                let flag = 1 << bit;
                if lost & flag != 0 {
                    removed.push(target.id);
                }
                if gained & flag != 0 {
                    select(target.spawn.clone());
                } else if now & flag != 0 {
                    select(target.changed.clone());
                }
                bits &= bits - 1;
            }
        }
        if removed.is_empty() && mask.iter().all(|word| *word == 0) {
            return None;
        }
        let mut prefix = Vec::new();
        if !removed.is_empty() {
            prefix.push(entity_packets::remove_entities(&removed).into());
        }
        Some(PacketBatch::selected(
            prefix,
            &self.frames,
            Selection::Include(mask),
        ))
    }
}

/// Sweep a closed interval along each horizontal axis. A pair is visible
/// only when it belongs to both intervals in the same dimension. Compare
/// differences as in Players::visible to preserve rounding at the boundary.
fn matrix<'a>(
    players: impl Iterator<Item = &'a ReplicatedPlayer> + Clone,
    count: usize,
    radius: f64,
) -> Vec<u64> {
    let words = count.div_ceil(64);
    let mut result = vec![0; count * words];
    let mut window = vec![0_u64; words];
    for axis in [0, 2] {
        let mut points: Vec<_> = players
            .clone()
            .enumerate()
            .map(|(i, p)| (p.dimension, p.position.xyz[axis], i))
            .collect();
        points.sort_unstable_by(|a, b| a.0.cmp(&b.0).then_with(|| a.1.total_cmp(&b.1)));
        for group in points.chunk_by(|a, b| a.0 == b.0) {
            window.fill(0);
            let (mut left, mut right) = (0, 0);
            for &(.., center, viewer) in group {
                while right < group.len() && group[right].1 - center <= radius {
                    let index = group[right].2;
                    window[index / 64] |= 1 << (index % 64);
                    right += 1;
                }
                while left < right && center - group[left].1 > radius {
                    let index = group[left].2;
                    window[index / 64] &= !(1 << (index % 64));
                    left += 1;
                }
                let row = &mut result[viewer * words..(viewer + 1) * words];
                if axis == 0 {
                    row.copy_from_slice(&window);
                } else {
                    for (bits, mask) in row.iter_mut().zip(&window) {
                        *bits &= mask;
                    }
                }
            }
        }
    }
    result
}

#[cfg(test)]
fn layout(count: usize, moved: usize) -> BTreeMap<Uuid, ReplicatedPlayer> {
    (0..count)
        .map(|index| {
            let group = index / 20;
            let position = Position {
                xyz: [
                    8.5 + (group % 16) as f64 * 64.0
                        + if index < moved {
                            (index % 5) as f64 - 2.0
                        } else {
                            0.0
                        },
                    64.0,
                    8.5 + (group / 16) as f64 * 64.0,
                ],
                ..Default::default()
            };
            let player = ReplicatedPlayer {
                dimension: Dimension::Overworld,
                sleep: None,
                id: index as i32 + 1,
                position,
                equipment: None,
                profile: Bytes::from_static(&[71]),
                latency: 1,
                health: 20.,
                shared_flags: 0,
                use_flags: 0,
                spawn_revision: 0,
            };
            // Session UUID order is unrelated to the spatial grid.
            (
                Uuid::from_u128((index as u128).wrapping_mul(0x9e3779b97f4a7c150000000000000001)),
                player,
            )
        })
        .collect()
}

#[test]
fn rounding_across_two_grid_cells_does_not_hide_a_visible_entity() {
    let players = Players::new(300, 128., 159, Arc::new(EntityIds::default()));
    let mut before = layout(255, 0);
    for (i, p) in before.values_mut().enumerate() {
        p.position.xyz = [
            match i {
                0 => -1e-16,
                1 | 2 => 128.,
                _ => i as f64 * 512.,
            },
            64.,
            0.,
        ];
    }
    let mut after = before.clone();
    for p in after.values_mut() {
        p.position.yaw = 90.;
    }
    let plan = Plan::new(&before, &after, players.radius);
    assert!(!plan.isolated_cells(&players));
    for (id, p) in &after {
        let expected = plan.batch_for(&players, *id, p, before.get(id), &plan.all);
        assert_eq!(
            plan.batch(&players, *id, p, before.get(id), &mut Vec::new()),
            expected
        );
    }
}

#[test]
fn one_outlier_does_not_expand_dense_delivery_into_per_packet_indices() {
    let players = Players::new(5000, 128., 159, Arc::new(EntityIds::default()));
    let mut before = layout(5000, 0);
    for p in before.values_mut() {
        p.position.xyz = [0., 64., 0.];
    }
    before.values_mut().last().unwrap().position.xyz[0] = 129.;
    let mut after = before.clone();
    for p in after.values_mut().take(4999) {
        p.position.yaw = 90.;
    }
    let plan = Plan::new(&before, &after, players.radius);
    let sweep = Sweep::new(&plan, &players).unwrap();
    let batch = sweep.batch(0).unwrap();
    assert_eq!(batch.wire_packets().count(), 4998 * 2);
    let Selection::Include(words) = &batch.shared.as_ref().unwrap().selection else {
        panic!("expected shared mask")
    };
    assert_eq!(words.len(), 9998usize.div_ceil(64));
    assert!(sweep.batch(4999).is_none());
}

#[test]
fn joined_tab_list_keeps_order_signatures_and_actual_latency() {
    let players = Players::new(2048, 128., 159, Arc::new(EntityIds::default()));
    let mut now = layout(191, 0);
    for (uuid, p) in &mut now {
        p.latency = (p.id - 1) * 128;
        p.profile = entity_packets::player_info_add_properties(
            *uuid,
            &format!("P{}", p.id),
            true,
            &[("textures", "value", Some("signed"))],
            GameMode::Creative,
        )
        .into();
    }
    let empty = BTreeMap::new();
    let plan = Plan::new(&empty, &now, players.radius);
    let (&viewer, player) = now.first_key_value().unwrap();
    let mut scratch = Vec::new();
    let packets = plan.batch(&players, viewer, player, None, &mut scratch);
    let mut profiles = now.values();
    for (packet, expected_count) in packets.iter().zip([64, 64, 63]) {
        assert_eq!(packet[..3], [71, 0x9d, expected_count]);
        let mut data = &packet[3..];
        for _ in 0..expected_count {
            let p = profiles.next().unwrap();
            let prefix = &p.profile[3..p.profile.len() - 2];
            assert!(data.starts_with(prefix));
            data = &data[prefix.len()..];
            assert_eq!(
                zerqon_protocol::codec::get_varint(&mut data).unwrap(),
                p.latency
            );
            assert_eq!(data[0], 1);
            data = &data[1..];
        }
        assert!(data.is_empty());
    }
    assert!(profiles.next().is_none());
    assert!(packets.len() > 3 && packets[3..].iter().all(|p| p[0] != 71));
    now.values_mut().next().unwrap().profile = Bytes::from_static(&[71]);
    assert!(
        Plan::new(&empty, &now, players.radius)
            .initial_profiles()
            .is_none()
    );
}

#[test]
fn shared_latency_reaches_subject_and_other_dimensions_exactly_once() {
    let players = Players::new(2048, 128., 159, Arc::new(EntityIds::default()));
    let mut before = layout(512, 0);
    before.values_mut().next().unwrap().dimension = Dimension::Nether;
    let mut after = before.clone();
    for player in after.values_mut().take(23) {
        player.latency = player.id * 128;
    }
    let plan = Plan::new(&before, &after, players.radius);
    for (&id, p) in &after {
        let packets = plan.batch(&players, id, p, before.get(&id), &mut Vec::new());
        assert_eq!(packets.len(), 3);
        let mut expected = after.iter().take(23);
        for packet in packets {
            assert_eq!(packet[..2], [71, 0x10]);
            let mut view = &packet[3..];
            for _ in 0..packet[2] {
                let (uuid, target) = expected.next().unwrap();
                assert_eq!(&view[..16], uuid.as_bytes());
                view = &view[16..];
                assert_eq!(
                    zerqon_protocol::codec::get_varint(&mut view).unwrap(),
                    target.latency
                );
            }
            assert!(view.is_empty());
        }
        assert!(expected.next().is_none());
    }
}

#[test]
fn cached_sweep_matches_fresh_visibility_and_is_discarded_on_reconnect() {
    let players = Players::new(2048, 128., 159, Arc::default());
    let mut frame = Frame {
        members: layout(1031, 0),
        ..Default::default()
    };
    let destinations = Vec::new();
    for step in [615, 271, 777, 0] {
        let current = layout(1031, step);
        let plan = Plan::new(&frame.members, &current, players.radius);
        let reference = Sweep::new(&plan, &players).unwrap();
        let cached = Sweep::with_previous(&plan, &players, frame.matrix.clone()).unwrap();
        for i in 0..1031 {
            assert_eq!(reference.batch(i), cached.batch(i));
        }
        publish(
            &players,
            &mut frame,
            &current,
            Default::default(),
            &destinations,
        );
        assert_eq!(frame.matrix.as_deref(), Some(reference.after.as_slice()));
        frame.members = current;
    }
    let mut changed = layout(1031, 615);
    changed.values_mut().next().unwrap().id += 5000;
    let receivers: Vec<_> = (0..1031)
        .map(|_| (mpsc::channel(2).0, watch::channel(false).0))
        .collect();
    publish(
        &players,
        &mut frame,
        &changed,
        Default::default(),
        &receivers,
    );
    assert!(frame.matrix.is_none());
}

#[test]
fn sweep_matches_every_packet_of_full_scan() {
    let players = Players::new(2048, 128., 159, Arc::new(EntityIds::default()));
    let before = layout(1031, 0);
    let mut after = layout(1031, 600);
    for p in after.values_mut() {
        match p.id % 17 {
            0 => p.position.xyz[2] -= 1024.,
            1 => p.position.xyz[0] += 128.0000000001,
            2 => p.dimension = Dimension::End,
            3 => p.spawn_revision += 1,
            4 => p.position.yaw += 50.,
            5 => p.equipment = Some(Bytes::from_static(&[12])),
            6 => p.latency = 100,
            _ => {}
        }
    }
    let plan = Plan::new(&before, &after, players.radius);
    let sweep = Sweep::new(&plan, &players).expect("dense layout");
    for (i, (&uuid, player)) in after.iter().enumerate() {
        let old = before.get(&uuid);
        let selected = sweep.batch(i).unwrap_or_default();
        let expected = plan.batch_for(&players, uuid, player, old, &plan.all);
        assert!(selected.wire_packets().eq(expected.iter()), "observer {i}");
        assert_eq!(&*selected, &expected, "observer {i}");
    }
    let first = *after.keys().next().unwrap();
    after.get_mut(&first).unwrap().id = 9999;
    assert!(Sweep::new(&Plan::new(&before, &after, players.radius), &players).is_none());
    after.remove(&first);
    assert!(Sweep::new(&Plan::new(&before, &after, players.radius), &players).is_none());
}

#[test]
#[ignore = "release profile of overlapping visibility at view distance eight"]
fn measure_overlap() {
    let players = Players::new(5000, 128., 159, Arc::new(EntityIds::default()));
    let before = layout(5000, 0);
    let after = layout(5000, 1563);
    let mut baseline = None;
    for optimized in [false, true] {
        let mut times = Vec::new();
        for _ in 0..15 {
            let start = std::time::Instant::now();
            let plan = Plan::new(&before, &after, players.radius);
            let sweep = optimized.then(|| Sweep::new(&plan, &players).unwrap());
            let mut scratch = Vec::new();
            let mut packets = 0;
            for (i, (uuid, row)) in plan.rows.iter().enumerate() {
                let current = row.after.unwrap();
                if let Some(ref sweep) = sweep {
                    if let Some(batch) = sweep.batch(i) {
                        packets += batch.wire_packets().count();
                    }
                    continue;
                }
                let candidates = plan.candidates(row.before, current, &mut scratch);
                packets += plan
                    .batch_for(&players, *uuid, current, row.before, candidates)
                    .len();
            }
            times.push(start.elapsed());
            assert_eq!(packets, *baseline.get_or_insert(packets));
        }
        times.sort_unstable();
        println!(
            "sweep={optimized} packets={baseline:?} p50={:?} max={:?}",
            times[7], times[14]
        );
    }
}
