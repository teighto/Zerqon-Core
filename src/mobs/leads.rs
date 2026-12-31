//! Leads and the knots that hold them on fences. A knot is there as long as a
//! mob hangs on it, so only the mobs are saved.
use super::*;
use crate::player_inventory::InventoryHandle;
use std::collections::BTreeSet;
use zerqon_entities::{Leash, LeashEvent, knot_position};
use zerqon_inventory::{Hand, Slot};

#[derive(Clone, Copy, Debug)]
pub(super) struct Knot {
    id: i32,
    uuid: Uuid,
}

#[derive(Default)]
pub(super) struct Knots {
    posts: BTreeMap<[i32; 3], Knot>,
    seen: HashMap<Observer, BTreeSet<i32>>,
}

impl Knots {
    pub(super) fn is_empty(&self) -> bool {
        self.posts.is_empty() && self.seen.is_empty()
    }

    fn post(&self, id: i32) -> Option<[i32; 3]> {
        let mut posts = self.posts.iter();
        posts.find(|(_, knot)| knot.id == id).map(|(at, _)| *at)
    }

    /// The number that clients know the holder of a lead by.
    pub(super) fn holder(&self, engine: &EntityWorld, leash: Leash) -> Option<i32> {
        match leash {
            Leash::Post(at) => self.posts.get(&at).map(|knot| knot.id),
            other => engine.holder(other),
        }
    }
}

pub(super) fn link(mob: i32, holder: i32) -> Vec<u8> {
    let mut packet = vec![102];
    packet.extend_from_slice(&mob.to_be_bytes());
    packet.extend_from_slice(&holder.to_be_bytes());
    packet
}

pub(super) fn sound(event: LeashEvent) -> Option<&'static str> {
    Some(match event {
        LeashEvent::Tied => "minecraft:item.lead.tied",
        LeashEvent::Untied => "minecraft:item.lead.untied",
        LeashEvent::Broken => "minecraft:item.lead.break",
        LeashEvent::Cut => "minecraft:item.shears.snip",
        LeashEvent::Lost | LeashEvent::Shown => return None,
    })
}

/// What a click does to leads.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) enum Tether {
    /// Ties mobs to something else.
    Tie(Vec<i32>, Leash),
    Cut(Vec<i32>),
    LetGo(i32),
    /// Puts a new lead on a mob.
    Lead(i32),
}

impl Tether {
    /// What this click on a mob does.
    pub(super) fn of(
        engine: &EntityWorld,
        mob: &Mob,
        player: Uuid,
        item: &str,
        sneaking: bool,
    ) -> Option<Self> {
        if !mob.alive() || item.ends_with("_spawn_egg") {
            return None;
        }
        let (me, own) = (Leash::Player(player), Leash::Mob(mob.uuid));
        if sneaking && mob.can_be_leashed() && !mob.is_baby() {
            let led = engine.may_move(me, own);
            if !led.is_empty() {
                return Some(Self::Tie(led, own));
            }
        }
        if item == "minecraft:shears" {
            let mut led = engine.led_by(own);
            led.extend(mob.extra.leash.map(|_| mob.id));
            if !led.is_empty() {
                return Some(Self::Cut(led));
            }
        }
        match mob.extra.leash {
            Some(leash) if leash == me => Some(Self::LetGo(mob.id)),
            Some(Leash::Player(_)) => None,
            _ => (item == "minecraft:lead" && engine.may_tie(mob.id, me))
                .then_some(Self::Lead(mob.id)),
        }
    }

    fn apply(&self, engine: &mut EntityWorld, player: Uuid, creative: bool) -> Vec<EntityChange> {
        let mut changes = Vec::new();
        match self {
            Self::Tie(led, to) => {
                for (index, id) in led.iter().enumerate() {
                    // Many knots make one sound.
                    let event = if index == 0 {
                        LeashEvent::Tied
                    } else {
                        LeashEvent::Shown
                    };
                    changes.extend(engine.tie(*id, *to, event));
                }
            }
            Self::Cut(led) => {
                for id in led {
                    changes.extend(engine.untie(*id, LeashEvent::Cut, true));
                }
            }
            Self::LetGo(id) => changes.extend(engine.untie(*id, LeashEvent::Untied, !creative)),
            Self::Lead(id) => {
                changes.extend(engine.untie(*id, LeashEvent::Shown, true));
                changes.extend(engine.tie(*id, Leash::Player(player), LeashEvent::Tied));
            }
        }
        changes
    }
}

impl LiveMobs {
    /// Puts knots where mobs hang and takes the others away. The packets have
    /// to arrive before those about the mobs.
    pub(super) fn tend_knots(
        &mut self,
        observers: &[PlayerSnapshot],
        view: &ChunkView,
        (data, ids, radius): (&GameData, &EntityIds, f64),
        changes: &mut Vec<EntityChange>,
    ) -> Result<Dispatch> {
        let mut wanted = BTreeSet::new();
        for mob in self.engine.entities() {
            if let Some(Leash::Post(at)) = mob.extra.leash {
                wanted.insert(at);
            }
        }
        if wanted.is_empty() && self.knots.is_empty() {
            return Ok(Dispatch::default());
        }
        wanted.retain(|&at| {
            let standing = view.fence_at(at).unwrap_or(true);
            if !standing {
                for id in self.engine.led_by(Leash::Post(at)) {
                    changes.extend(self.engine.untie(id, LeashEvent::Lost, true));
                }
            }
            standing
        });
        self.knots.posts.retain(|at, _| wanted.contains(at));
        for at in wanted {
            if let std::collections::btree_map::Entry::Vacant(free) = self.knots.posts.entry(at) {
                free.insert(Knot {
                    id: ids.next()?,
                    uuid: Uuid::new_v4(),
                });
                let led = self.engine.led_by(Leash::Post(at));
                changes.extend(led.into_iter().map(|id| EntityChange::Leash {
                    id,
                    event: LeashEvent::Shown,
                    lead: false,
                }));
            }
        }
        let kind = data
            .entity_type("minecraft:leash_knot")
            .ok_or("missing leash knot type")?;
        let mut dispatch = Dispatch::default();
        let mut seen = std::mem::take(&mut self.knots.seen);
        for player in observers {
            let [x, _, z] = player.position.xyz;
            let mut old = seen.remove(&(player.uuid, player.id)).unwrap_or_default();
            let mut now = BTreeSet::new();
            let mut batch: Vec<Bytes> = Vec::new();
            for (at, knot) in &self.knots.posts {
                let middle = knot_position(*at);
                if (middle[0] - x).abs() > radius || (middle[2] - z).abs() > radius {
                    continue;
                }
                now.insert(knot.id);
                if !old.remove(&knot.id) {
                    let place = at.map(f64::from);
                    batch.push(
                        entity_packets::add_entity(knot.id, knot.uuid, kind, place, 0.0, 0.0)
                            .into(),
                    );
                }
            }
            if !old.is_empty() {
                let gone: Vec<_> = old.into_iter().collect();
                batch.push(entity_packets::remove_entities(&gone).into());
            }
            if !batch.is_empty() {
                dispatch.push((player.uuid, player.id, batch.into()));
            }
            if !now.is_empty() {
                self.knots.seen.insert((player.uuid, player.id), now);
            }
        }
        Ok(dispatch)
    }
}

impl Mobs {
    /// Carries out a click that concerns leads. The caller holds the serial
    /// lock.
    pub(super) async fn tether(
        &self,
        player: Uuid,
        tether: Tether,
        (hand, stack): (Hand, Slot),
        inventory: &InventoryHandle,
    ) -> Result<Reply> {
        let mode = self.players.game_mode_of(player);
        let creative = mode == Some(crate::game_mode::GameMode::Creative);
        let trade = match (&tether, stack) {
            (Tether::Lead(_), Some(stack)) => Some(inventory.consume_hand(hand, stack).await?),
            (Tether::Cut(_), Some(stack)) => Some(inventory.use_shears(hand, stack).await?),
            _ => None,
        };
        let change = move |engine: &mut EntityWorld| Ok(tether.apply(engine, player, creative));
        match trade {
            Some(trade) => self.commit_interaction(inventory, trade, change).await?,
            None => self
                .players
                .dispatch_batches(self.persist_interaction(change).await??)?,
        }
        Ok(Reply::Done)
    }

    /// Ties the mobs that a player leads to a fence.
    pub(crate) async fn tie_to_post(
        &self,
        (uuid, session): (Uuid, i32),
        at: [i32; 3],
    ) -> Result<bool> {
        let _serial = self.serial.lock().await;
        if !self.reaches_knot(uuid, session, at)? {
            return Ok(false);
        }
        self.meet(uuid)?;
        let post = Leash::Post(at);
        let led = {
            let live = self.live.lock().map_err(|_| "mob lock poisoned")?;
            live.engine.may_move(Leash::Player(uuid), post)
        };
        if led.is_empty() {
            return Ok(false);
        }
        let tether = Tether::Tie(led, post);
        let batches = self
            .persist_interaction(move |engine| Ok(tether.apply(engine, uuid, false)))
            .await??;
        self.players.dispatch_batches(batches)?;
        Ok(true)
    }

    /// Tells the engine where the player who clicks is by now.
    pub(super) fn meet(&self, uuid: Uuid) -> Result<()> {
        let Some(player) = self.players.snapshot_of(uuid)? else {
            return Ok(());
        };
        let mut live = self.live.lock().map_err(|_| "mob lock poisoned")?;
        live.engine.meet(Person {
            uuid,
            id: player.id,
            position: player.position.xyz,
            present: !player.spectator,
        });
        Ok(())
    }

    fn reaches_knot(&self, uuid: Uuid, session: i32, at: [i32; 3]) -> Result<bool> {
        let pose = self.players.combat_pose(uuid, session)?;
        Ok(pose.is_some_and(|(_, eye, reach)| {
            let middle = knot_position(at);
            let far: f64 = (0..3).map(|axis| (eye[axis] - middle[axis]).powi(2)).sum();
            far.sqrt() <= reach.max(4.5) + 1.5
        }))
    }

    /// The fence behind the number of a knot.
    pub(crate) fn knot(&self, id: i32) -> Result<Option<[i32; 3]>> {
        let live = self.live.lock().map_err(|_| "mob lock poisoned")?;
        Ok(live.knots.post(id))
    }

    /// A click on a knot. The caller holds the serial lock.
    pub(super) async fn use_knot(
        &self,
        (uuid, session): (Uuid, i32),
        target: i32,
        (hand, stack): (Hand, Slot),
        inventory: &InventoryHandle,
    ) -> Result<Reply> {
        let Some(at) = self.knot(target)? else {
            return Ok(Reply::Nothing);
        };
        if !self.reaches_knot(uuid, session, at)? {
            return Ok(Reply::Nothing);
        }
        self.meet(uuid)?;
        let shears = match &stack {
            Some(stack) => inventory.item_key(stack)? == "minecraft:shears",
            None => false,
        };
        let sneaking = self.players.is_sneaking(uuid, session)?;
        let (me, post) = (Leash::Player(uuid), Leash::Post(at));
        let tether = {
            let live = self.live.lock().map_err(|_| "mob lock poisoned")?;
            let led = live.engine.may_move(me, post);
            if shears {
                Tether::Cut(live.engine.led_by(post))
            } else if !led.is_empty() {
                Tether::Tie(led, post)
            } else if sneaking {
                return Ok(Reply::Nothing);
            } else {
                Tether::Tie(live.engine.may_move(post, me), me)
            }
        };
        if matches!(&tether, Tether::Tie(led, _) | Tether::Cut(led) if led.is_empty()) {
            return Ok(Reply::Nothing);
        }
        self.tether(uuid, tether, (hand, stack), inventory).await
    }

    /// A player strikes a knot off its fence.
    pub(crate) async fn strike_knot(
        &self,
        (uuid, session): (Uuid, i32),
        at: [i32; 3],
    ) -> Result<()> {
        let _serial = self.serial.lock().await;
        if !self.reaches_knot(uuid, session, at)? {
            return Ok(());
        }
        let batches = self
            .persist_interaction(move |engine| {
                let mut changes = Vec::new();
                for (index, id) in engine.led_by(Leash::Post(at)).into_iter().enumerate() {
                    if index == 0 {
                        // Only for its sound, the lead falls below.
                        changes.push(EntityChange::Leash {
                            id,
                            event: LeashEvent::Untied,
                            lead: false,
                        });
                    }
                    changes.extend(engine.untie(id, LeashEvent::Lost, true));
                }
                Ok(changes)
            })
            .await??;
        self.players.dispatch_batches(batches)?;
        Ok(())
    }

    /// Whoever holds the lead of a mob.
    pub(crate) fn leasher(&self, mob: i32) -> Result<Option<Leash>> {
        let live = self.live.lock().map_err(|_| "mob lock poisoned")?;
        Ok(live.engine.get(mob).and_then(|mob| mob.extra.leash))
    }

    /// Ties mobs to another mob, as the llamas of a trader.
    pub(super) async fn tie_to_mob(&self, led: Vec<i32>, holder: i32) -> Result<()> {
        let _serial = self.serial.lock().await;
        let batches = self
            .persist_interaction(move |engine| {
                let Some(holder) = engine.get(holder).map(|mob| Leash::Mob(mob.uuid)) else {
                    return Ok(Vec::new());
                };
                let led = led.into_iter();
                Ok(led
                    .filter_map(|id| engine.tie(id, holder, LeashEvent::Shown))
                    .collect())
            })
            .await??;
        self.players.dispatch_batches(batches)?;
        Ok(())
    }
}
