//! Leads: who may be led, how the lead pulls and when it breaks.
use super::{EntityChange, EntityWorld, Mob, MobKind, Person, distance_squared};
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use uuid::Uuid;

/// What the other end of a lead is tied to.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Leash {
    Player(Uuid),
    Mob(Uuid),
    /// A knot on a fence.
    Post([i32; 3]),
}

/// What just happened to a lead.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum LeashEvent {
    Tied,
    /// Taken off by hand.
    Untied,
    /// It got too long.
    Broken,
    /// Whoever held it is gone.
    Lost,
    /// Taken off with shears.
    Cut,
    /// Nothing that makes a sound.
    Shown,
}

/// Where the middle of a knot is.
pub fn knot_position([x, y, z]: [i32; 3]) -> [f64; 3] {
    [f64::from(x) + 0.5, f64::from(y) + 0.375, f64::from(z) + 0.5]
}

/// The holder of a lead during one tick.
#[derive(Clone, Copy, Debug)]
pub(crate) struct Anchor {
    pub position: [f64; 3],
    pub size: [f64; 2],
}

impl Anchor {
    fn post(at: [i32; 3]) -> Self {
        Self {
            position: knot_position(at),
            size: [0.375, 0.5],
        }
    }
    fn body(mob: &Mob) -> Self {
        Self {
            position: mob.position,
            size: mob.dimensions(),
        }
    }
    fn middle(&self) -> [f64; 3] {
        let [x, y, z] = self.position;
        [x, y + self.size[1] / 2.0, z]
    }
}

/// What a lead does to a mob in one tick.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) enum Pull {
    /// The mob walks after its holder by itself.
    Slack,
    Taut,
    Broken,
}

impl MobKind {
    /// At which distance the lead pulls, and at which it breaks.
    fn lead_lengths(self) -> [f64; 2] {
        match self {
            Self::HappyGhast | Self::Ghast => [10.0, 16.0],
            _ => [6.0, 12.0],
        }
    }
    pub(crate) fn stays_close(self) -> bool {
        !matches!(self, Self::HappyGhast | Self::Allay)
    }
    pub(crate) fn lead_speed(self) -> f64 {
        match self {
            Self::Llama | Self::TraderLlama => 2.0,
            _ => 1.0,
        }
    }
}

impl Mob {
    pub fn can_be_leashed(&self) -> bool {
        match self.kind {
            MobKind::Hoglin | MobKind::Zoglin => true,
            MobKind::Villager
            | MobKind::WanderingTrader
            | MobKind::Bat
            | MobKind::Turtle
            | MobKind::Panda
            | MobKind::Tadpole
            | MobKind::Cod
            | MobKind::Salmon
            | MobKind::TropicalFish
            | MobKind::Pufferfish => false,
            MobKind::Wolf | MobKind::Nautilus | MobKind::ZombieNautilus => !self.aggressive,
            // Only those that wear a block.
            MobKind::SulfurCube => self.extra.held.is_some(),
            kind => !kind.hostile(),
        }
    }

    fn lead_distance(&self, anchor: &Anchor) -> f64 {
        distance_squared(Anchor::body(self).middle(), anchor.middle()).sqrt()
    }

    pub(crate) fn pull(&mut self, anchor: &Anchor, before: Option<[f64; 3]>) -> Pull {
        let [elastic, longest] = self.kind.lead_lengths();
        let distance = self.lead_distance(anchor);
        if distance > longest {
            return Pull::Broken;
        }
        let [width, height] = self.dimensions();
        if distance <= elastic - anchor.size[0] - width {
            return Pull::Slack;
        }
        // The lead is tied to the front of the mob and to the middle of the
        // holder.
        let (sin, cos) = f64::from(self.yaw).to_radians().sin_cos();
        let front = [
            self.position[0] - sin * width / 2.0,
            self.position[1] + height / 2.0,
            self.position[2] + cos * width / 2.0,
        ];
        let end = anchor.middle();
        let length = distance_squared(front, end).sqrt();
        if length < elastic {
            return Pull::Slack;
        }
        let mut force: [f64; 3] =
            std::array::from_fn(|axis| (end[axis] - front[axis]) / length * (length - elastic));
        let along: f64 = (0..3).map(|axis| self.velocity[axis] * force[axis]).sum();
        if along >= 0.0 {
            force = force.map(|axis| axis * 0.3);
        }
        for (axis, give) in [0.8, 0.2, 0.8].into_iter().enumerate() {
            let speed = before.map_or(0.0, |before| anchor.position[axis] - before[axis]);
            self.velocity[axis] += force[axis] * give + (speed - self.velocity[axis]) * 0.11;
        }
        // Those that hang on a lead do not fall.
        if self.velocity[1] > -0.5 {
            self.fall_distance = self.fall_distance.min(1.0);
        }
        Pull::Taut
    }
}

impl EntityWorld {
    /// The holders of all leads. A lead whose holder is gone has none.
    pub(crate) fn anchors(&self) -> BTreeMap<i32, Option<Anchor>> {
        let led = self.entities.values();
        led.filter_map(|mob| Some((mob.id, self.anchor(mob.extra.leash?))))
            .collect()
    }

    fn anchor(&self, leash: Leash) -> Option<Anchor> {
        match leash {
            Leash::Post(at) => Some(Anchor::post(at)),
            Leash::Player(uuid) => {
                let person = self.people.iter().find(|person| person.uuid == uuid)?;
                person.present.then_some(Anchor {
                    position: person.position,
                    size: [0.6, 1.8],
                })
            }
            Leash::Mob(uuid) => {
                let mob = self.entities.values().find(|mob| mob.uuid == uuid)?;
                mob.alive().then(|| Anchor::body(mob))
            }
        }
    }

    /// Notes where a player is now, not only where the last tick saw them.
    pub fn meet(&mut self, person: Person) {
        self.people.retain(|known| known.uuid != person.uuid);
        self.people.push(person);
    }

    /// The number by which clients know who holds a lead. Knots are not known
    /// here.
    pub fn holder(&self, leash: Leash) -> Option<i32> {
        match leash {
            Leash::Post(_) => None,
            Leash::Player(uuid) => {
                let person = self.people.iter().find(|person| person.uuid == uuid)?;
                Some(person.id)
            }
            Leash::Mob(uuid) => {
                let mob = self.entities.values().find(|mob| mob.uuid == uuid)?;
                Some(mob.id)
            }
        }
    }

    /// Whom somebody or something leads.
    pub fn led_by(&self, leash: Leash) -> Vec<i32> {
        let led = self.entities.values();
        led.filter(|mob| mob.extra.leash == Some(leash) && mob.alive())
            .map(|mob| mob.id)
            .collect()
    }

    /// Those that hang on `from` and could be tied to `to` as well.
    pub fn may_move(&self, from: Leash, to: Leash) -> Vec<i32> {
        let mut led = self.led_by(from);
        led.retain(|id| self.may_tie(*id, to));
        led
    }

    /// A trader that leaves takes the llamas along.
    pub(crate) fn with_caravan(&self, mut leaving: Vec<i32>) -> Vec<i32> {
        let traders = leaving.iter().filter_map(|id| self.entities.get(id));
        let traders = traders.filter(|mob| mob.kind == MobKind::WanderingTrader);
        let herds: Vec<_> = traders
            .flat_map(|trader| self.led_by(Leash::Mob(trader.uuid)))
            .filter(|id| {
                let llama = self.entities.get(id);
                llama.is_some_and(|mob| mob.kind == MobKind::TraderLlama && !mob.extra.tame)
            })
            .collect();
        leaving.extend(herds);
        leaving.sort_unstable();
        leaving.dedup();
        leaving
    }

    /// Whether a mob may be led and is not too far away for the lead.
    pub fn may_tie(&self, id: i32, to: Leash) -> bool {
        let Some(mob) = self.entities.get(&id) else {
            return false;
        };
        mob.alive()
            && mob.can_be_leashed()
            && to != Leash::Mob(mob.uuid)
            && self
                .anchor(to)
                .is_some_and(|anchor| mob.lead_distance(&anchor) <= mob.kind.lead_lengths()[1])
    }

    pub fn tie(&mut self, id: i32, to: Leash, event: LeashEvent) -> Option<EntityChange> {
        let mob = self.entities.get_mut(&id)?;
        mob.extra.leash = Some(to);
        if let Some(brain) = self.brains.get_mut(&id) {
            brain.tether = None;
        }
        Some(EntityChange::Leash {
            id,
            event,
            lead: false,
        })
    }

    /// Takes a lead off. The change tells whether the lead falls down.
    pub fn untie(&mut self, id: i32, event: LeashEvent, lead: bool) -> Option<EntityChange> {
        let mob = self.entities.get_mut(&id)?;
        mob.extra.leash.take()?;
        Some(EntityChange::Leash { id, event, lead })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn cow(position: [f64; 3]) -> Mob {
        Mob::blank(1, Uuid::from_u128(1), MobKind::Cow, position, 0.0)
    }

    #[test]
    fn a_lead_hangs_pulls_and_breaks() {
        let anchor = Anchor::post([0, 64, 0]);
        let mut near = cow([3.5, 64.0, 0.5]);
        assert_eq!(near.pull(&anchor, None), Pull::Slack);
        assert_eq!(near.velocity, [0.0; 3]);
        let mut far = cow([9.5, 64.0, 0.5]);
        assert_eq!(far.pull(&anchor, None), Pull::Taut);
        // Three blocks too far, which is 0.3 of the way at rest.
        assert!(
            (-0.8..-0.6).contains(&far.velocity[0]),
            "{:?}",
            far.velocity
        );
        let mut lost = cow([13.5, 64.0, 0.5]);
        assert_eq!(lost.pull(&anchor, None), Pull::Broken);
    }

    #[test]
    fn monsters_and_villagers_are_not_led() {
        let may = |kind| Mob::blank(1, Uuid::from_u128(1), kind, [0.0; 3], 0.0).can_be_leashed();
        for kind in [
            MobKind::Cow,
            MobKind::Wolf,
            MobKind::IronGolem,
            MobKind::Hoglin,
            MobKind::Squid,
            MobKind::Dolphin,
        ] {
            assert!(may(kind), "{kind:?}");
        }
        for kind in [
            MobKind::Zombie,
            MobKind::Creeper,
            MobKind::Villager,
            MobKind::Bat,
            MobKind::Cod,
            MobKind::Turtle,
            MobKind::EnderDragon,
        ] {
            assert!(!may(kind), "{kind:?}");
        }
    }

    struct Floor;
    impl crate::WorldQuery for Floor {
        fn block_solid(&self, _: i32, y: i32, _: i32) -> bool {
            y < 64
        }
        fn surface_y(&self, _: i32, _: i32) -> Option<i32> {
            Some(64)
        }
    }

    #[test]
    fn llamas_leave_with_their_trader_but_not_with_a_player() {
        let mut world = EntityWorld::new(1, 8).unwrap();
        for (id, kind, x) in [
            (1, MobKind::WanderingTrader, 0.5),
            (2, MobKind::TraderLlama, 2.5),
            (3, MobKind::TraderLlama, 5.5),
        ] {
            let uuid = Uuid::from_u128(id as u128);
            let place = [x, 64.0, 0.5];
            world.spawn(id, uuid, kind, place, &Floor).unwrap();
        }
        let trader = Leash::Mob(Uuid::from_u128(1));
        assert!(world.may_tie(2, trader));
        world.tie(2, trader, LeashEvent::Tied).unwrap();
        world
            .tie(3, Leash::Post([3, 64, 1]), LeashEvent::Tied)
            .unwrap();
        world.entities.get_mut(&1).unwrap().extra.timer = 1;
        let mut left = Vec::new();
        for _ in 0..2 {
            for change in world.tick(&Floor, &[]) {
                match change {
                    EntityChange::Removed { id, .. } => left.push(id),
                    EntityChange::Leash { id, .. } => panic!("a lead of {id} came off"),
                    _ => {}
                }
            }
        }
        assert_eq!(left, [1, 2]);
        assert!(world.get(3).is_some());
    }
}
