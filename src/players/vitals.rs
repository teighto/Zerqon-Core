//! Collect a phase's private updates, nearby entity changes and global death
//! messages in wire order. Each active recipient uses at most one queue entry.
use super::{BTreeMap, Bytes, Dimension, PacketBatch, Player, Players, Position, Uuid, enqueue};
use std::collections::HashMap;

struct Change {
    id: i32,
    dimension: Dimension,
    position: Position,
    packets: Vec<Bytes>,
}

#[derive(Default)]
pub(super) struct Updates {
    personal: HashMap<i32, Vec<Bytes>>,
    changes: Vec<Change>,
}

impl Updates {
    pub(super) fn record(&mut self, player: &Player, own: Vec<Bytes>, others: Vec<Bytes>) {
        if !own.is_empty() {
            match self.personal.entry(player.id) {
                std::collections::hash_map::Entry::Vacant(slot) => {
                    slot.insert(own);
                }
                std::collections::hash_map::Entry::Occupied(mut slot) => slot.get_mut().extend(own),
            }
        }
        if !others.is_empty() {
            self.changes.push(Change {
                id: player.id,
                dimension: player.dimension,
                position: player.position,
                packets: others,
            });
        }
    }

    pub(super) fn publish(
        mut self,
        players: &Players,
        active: &BTreeMap<Uuid, Player>,
        deaths: &[String],
    ) {
        if self.personal.is_empty() && self.changes.is_empty() && deaths.is_empty() {
            return;
        }
        let chat: Vec<Bytes> = deaths
            .iter()
            .map(|message| crate::packets::system_chat(message).into())
            .collect();
        if self.changes.len() >= 64
            && players.mutually_visible(
                active
                    .values()
                    .filter(|p| p.active)
                    .map(|p| (p.dimension, p.position))
                    .chain(
                        self.changes
                            .iter()
                            .map(|change| (change.dimension, change.position)),
                    ),
            )
        {
            let mut ranges = HashMap::with_capacity(self.changes.len());
            let mut common = Vec::new();
            for change in &self.changes {
                let start = common.len();
                common.extend_from_slice(&change.packets);
                if ranges.insert(change.id, start..common.len()).is_some() {
                    // A non-contiguous set of updates for one player cannot
                    // use the single-range representation.
                    break;
                }
            }
            if ranges.len() == self.changes.len() {
                common.extend(chat);
                let shared = common.into();
                for p in active
                    .values()
                    .filter(|p| p.active && !*p.disconnect.borrow())
                {
                    let personal = self.personal.remove(&p.id).unwrap_or_default();
                    let omit = ranges.remove(&p.id).unwrap_or_default();
                    enqueue(p, PacketBatch::shared(personal, &shared, omit));
                }
                return;
            }
        }
        let width = players.radius.max(16.0);
        let cell = |p: Position| {
            (
                (p.xyz[0] / width).floor() as i32,
                (p.xyz[2] / width).floor() as i32,
            )
        };
        // Index a change in each potential viewer cell. Insertion order
        // preserves sample order without sorting the results per viewer.
        let mut cells = HashMap::<_, Vec<&Change>>::new();
        let mut direct = Vec::new();
        if self.changes.len() >= 64 {
            for change in &self.changes {
                let (x, z) = cell(change.position);
                for dx in -1..=1 {
                    for dz in -1..=1 {
                        cells
                            .entry((change.dimension, x + dx, z + dz))
                            .or_default()
                            .push(change);
                    }
                }
            }
        } else {
            direct.extend(&self.changes);
        }
        for observer in active
            .values()
            .filter(|p| p.active && !*p.disconnect.borrow())
        {
            let mut batch = self.personal.remove(&observer.id).unwrap_or_default();
            let candidates = if cells.is_empty() {
                direct.as_slice()
            } else {
                let (x, z) = cell(observer.position);
                cells
                    .get(&(observer.dimension, x, z))
                    .map_or(&[][..], Vec::as_slice)
            };
            for change in candidates {
                if change.id != observer.id
                    && change.dimension == observer.dimension
                    && players.visible(observer.position, change.position)
                {
                    batch.extend_from_slice(&change.packets);
                }
            }
            batch.extend_from_slice(&chat);
            if !batch.is_empty() {
                enqueue(observer, batch);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::super::*;
    use zerqon_protocol::codec::get_varint;

    struct Peer {
        player: PlayerHandle,
        receiver: mpsc::Receiver<PacketBatch>,
        disconnected: watch::Receiver<bool>,
    }

    impl Peer {
        fn join(players: &Arc<Players>, number: u128, health: f32, dimension: Dimension) -> Self {
            let (outbound, receiver) = mpsc::channel(32);
            let (disconnect, disconnected) = watch::channel(false);
            let player = players
                .reserve(
                    Identity {
                        uuid: Uuid::from_u128(number),
                        name: format!("P{number}"),
                        properties: vec![],
                    },
                    outbound,
                    disconnect,
                )
                .unwrap();
            player.initialize_game_mode(GameMode::Survival).unwrap();
            player.restore_health(health, Default::default()).unwrap();
            player.set_dimension(dimension).unwrap();
            player.activate().unwrap();
            Self {
                player,
                receiver,
                disconnected,
            }
        }

        fn read_batch(&mut self) -> PacketBatch {
            assert!(!*self.disconnected.borrow(), "observer queue overflow");
            let batch = self.receiver.try_recv().unwrap();
            assert!(self.receiver.is_empty(), "more than one batch in a phase");
            batch
        }

        fn lava(&self) -> (Uuid, i32, Surroundings) {
            (
                self.player.uuid,
                self.player.id,
                Surroundings {
                    in_lava: true,
                    ..Default::default()
                },
            )
        }
    }

    fn entity(packet: &[u8]) -> i32 {
        get_varint(&mut &packet[1..]).unwrap()
    }

    #[test]
    fn dense_damage_shares_buffers_and_omits_only_the_recipients_metadata() {
        let players = Players::new(80, 32.0, 159, Arc::default());
        let mut group: Vec<_> = (1..=80)
            .map(|id| Peer::join(&players, id, 20., Dimension::Overworld))
            .collect();
        let samples: Vec<_> = group.iter().rev().map(Peer::lava).collect();
        players.environment_tick(&samples).unwrap();
        let mut first = None;
        for peer in &mut group {
            let batch = peer.read_batch();
            let common = &batch.shared.as_ref().unwrap().packets;
            assert!(Arc::ptr_eq(
                first.get_or_insert_with(|| Arc::clone(common)),
                common
            ));
            let others = batch.wire_packets().skip(3).map(|p| entity(p));
            let expected = samples
                .iter()
                .map(|(_, id, _)| *id)
                .filter(|id| *id != peer.player.id)
                .flat_map(|id| [id; 4]);
            assert!(others.eq(expected));
        }
    }

    #[test]
    fn simultaneous_lava_hits_keep_personal_then_observer_order_and_scope() {
        let players = Players::new(72, 32.0, 159, Arc::default());
        let mut group: Vec<_> = (1..=70)
            .map(|id| Peer::join(&players, id, 20.0, Dimension::Overworld))
            .collect();
        let nether = Peer::join(&players, 71, 20.0, Dimension::Nether);
        let far = Peer::join(&players, 72, 20.0, Dimension::Overworld);
        far.player
            .move_to(Position {
                xyz: [32.51, 64.0, 0.5],
                ..Default::default()
            })
            .unwrap();
        let samples: Vec<_> = group.iter().rev().map(Peer::lava).collect();
        players.environment_tick(&samples).unwrap();
        for peer in &mut group {
            let batch = peer.read_batch();
            assert_eq!(peer.player.health().unwrap(), 16.0);
            assert_eq!(batch[0][0], 101);
            assert_eq!(entity(&batch[0]), peer.player.id);
            assert_eq!(batch[1][0], 106);
            assert!(matches!(batch[2][0], 25 | 43));
            assert_eq!(entity(&batch[2]), peer.player.id);
            assert_eq!(batch.len(), 3 + 4 * (samples.len() - 1));
            let expected = samples
                .iter()
                .map(|(_, id, _)| *id)
                .filter(|id| *id != peer.player.id);
            for (packets, id) in batch[3..].chunks_exact(4).zip(expected) {
                assert!(packets[..3].iter().all(|p| p[0] == 101));
                assert!(matches!(packets[3][0], 25 | 43));
                assert!(packets.iter().all(|p| entity(p) == id));
            }
        }
        assert!(nether.receiver.is_empty() && far.receiver.is_empty());
    }

    #[test]
    fn simultaneous_regeneration_stays_in_dimension_and_excludes_self_metadata() {
        let players = Players::new(72, 32.0, 159, Arc::default());
        let mut group: Vec<_> = (1..=70)
            .map(|id| Peer::join(&players, id, 10.0, Dimension::Overworld))
            .collect();
        let nether = Peer::join(&players, 71, 20.0, Dimension::Nether);
        for _ in 0..10 {
            players.hunger_tick().unwrap();
        }
        for peer in &mut group {
            assert!(peer.player.health().unwrap() > 10.0);
            let batch = peer.read_batch();
            assert_eq!(batch[0][0], 106);
            assert_eq!(batch.len(), 70);
            let expected = (1..=70).filter(|id| *id != peer.player.id);
            assert!(batch[1..].iter().map(|p| entity(p)).eq(expected));
        }
        assert!(nether.receiver.is_empty());
    }

    #[test]
    fn simultaneous_deaths_send_global_chat_after_local_damage() {
        let players = Players::new(41, 32.0, 159, Arc::default());
        let mut group: Vec<_> = (1..=40)
            .map(|id| Peer::join(&players, id, 4.0, Dimension::Overworld))
            .collect();
        let mut nether = Peer::join(&players, 41, 20.0, Dimension::Nether);
        let samples: Vec<_> = group.iter().map(Peer::lava).collect();
        players.environment_tick(&samples).unwrap();
        let chat = nether.read_batch();
        assert_eq!(chat.len(), 40);
        assert!(chat.iter().all(|packet| packet[0] == 124));
        for peer in &mut group {
            let batch = peer.read_batch();
            assert_eq!(batch[3][0], 69);
            assert_eq!(&batch[160..], &chat[..]);
        }
    }

    #[test]
    fn starvation_keeps_kill_health_hurt_order_and_global_chat() {
        let players = Players::new(3, 32.0, 159, Arc::default());
        players
            .set_difficulty(crate::config::Difficulty::Hard)
            .unwrap();
        let mut victim = Peer::join(&players, 1, 1.0, Dimension::Overworld);
        let mut nearby = Peer::join(&players, 2, 20.0, Dimension::Overworld);
        let mut nether = Peer::join(&players, 3, 20.0, Dimension::Nether);
        let mut hunger = crate::hunger::Hunger::default();
        hunger.level = 0;
        hunger.saturation = 0.0;
        players
            .publish_meal(victim.player.uuid, victim.player.id, hunger)
            .unwrap();
        victim.read_batch();
        for _ in 0..80 {
            players.hunger_tick().unwrap();
        }
        let own = victim.read_batch();
        assert_eq!(own.len(), 4);
        assert_eq!(own[0][0], 69);
        assert_eq!(own[1][0], 106);
        assert!(matches!(own[2][0], 25 | 43));
        assert_eq!(own[3][0], 124);
        let observed = nearby.read_batch();
        assert_eq!(observed[0][0], 101);
        assert_eq!(&observed[1..], &own[2..]);
        assert_eq!(&nether.read_batch()[..], &own[3..]);
    }

    #[test]
    #[ignore = "manual 1000-player damage and regeneration delivery measurement"]
    fn measure_thousand_player_vitals() {
        for spacing in [128.0, 0.0] {
            let players = Players::new(1000, 32.0, 159, Arc::default());
            let mut group: Vec<_> = (1..=1000)
                .map(|id| Peer::join(&players, id, 20.0, Dimension::Overworld))
                .collect();
            for (index, peer) in group.iter().enumerate() {
                peer.player
                    .move_to(Position {
                        xyz: [index as f64 * spacing, 64.0, 0.0],
                        ..Default::default()
                    })
                    .unwrap();
            }
            let samples: Vec<_> = group.iter().map(Peer::lava).collect();
            let start = std::time::Instant::now();
            players.environment_tick(&samples).unwrap();
            let damage = start.elapsed();
            let others = if spacing == 0.0 { 999 } else { 0 };
            let disconnected = group
                .iter()
                .filter(|peer| *peer.disconnected.borrow())
                .count();
            eprintln!(
                "players=1000 spacing={spacing} damage={damage:?} disconnected={disconnected}"
            );
            for peer in &mut group {
                assert_eq!(peer.read_batch().len(), 3 + others * 4);
            }
            for _ in 0..9 {
                players.hunger_tick().unwrap();
            }
            let start = std::time::Instant::now();
            players.hunger_tick().unwrap();
            let healing = start.elapsed();
            for peer in &mut group {
                assert_eq!(peer.read_batch().len(), 1 + others);
            }
            eprintln!("players=1000 spacing={spacing} healing={healing:?}");
        }
    }
}
