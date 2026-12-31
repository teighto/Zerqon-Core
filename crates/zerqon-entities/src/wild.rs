//! Habits beyond walking after players: flight, swimming, hunting other mobs
//! and what some kinds do from time to time.
use super::{
    DamageCause, EntityChange, EntityError, EntityWorld, Extra, Leash, Mob, MobKind, Motion,
    NavigationState as Brain, PlayerTarget, Shot, WorldQuery, distance_squared, random,
    valid_position,
};
use std::collections::BTreeMap;
use uuid::Uuid;

/// A player as an owner of pets.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Person {
    pub uuid: Uuid,
    pub id: i32,
    pub position: [f64; 3],
    /// Alive and able to hold something.
    pub present: bool,
}

/// A mob that the simulation wants to exist. Only the owner of the world can
/// give out identities.
#[derive(Clone, Debug, PartialEq)]
pub struct Wanted {
    pub kind: MobKind,
    pub position: [f64; 3],
    pub yaw: f32,
    pub age: i32,
    pub extra: Extra,
    /// The mob that turns into this one.
    pub replaces: Option<i32>,
}

/// Something that a mob leaves behind while it lives.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Gift {
    pub position: [f64; 3],
    pub item: &'static str,
    pub count: u8,
}

/// A living body as the others see it.
#[derive(Clone, Copy, Debug)]
pub(crate) struct Body {
    pub id: i32,
    pub kind: MobKind,
    pub position: [f64; 3],
    pub eye: f64,
    pub small: bool,
    pub owner: Option<Uuid>,
}

/// All living mobs by the square of the world that they stand in.
#[derive(Default)]
pub(crate) struct Census {
    cells: BTreeMap<(i32, i32), Vec<Body>>,
    places: BTreeMap<i32, Body>,
}

const CELL: f64 = 16.0;

impl Census {
    fn cell(position: [f64; 3]) -> (i32, i32) {
        (
            (position[0] / CELL).floor() as i32,
            (position[2] / CELL).floor() as i32,
        )
    }
    pub(crate) fn take<'a>(mobs: impl Iterator<Item = &'a Mob>) -> Self {
        let mut census = Self::default();
        for mob in mobs {
            let body = Body {
                id: mob.id,
                kind: mob.kind,
                position: mob.position,
                eye: mob.kind.eye_height() * mob.scale(),
                small: mob.is_baby() || mob.kind.sized() && mob.extra.size <= 1,
                owner: mob.extra.owner,
            };
            census
                .cells
                .entry(Self::cell(mob.position))
                .or_default()
                .push(body);
            census.places.insert(mob.id, body);
        }
        census
    }
    pub(crate) fn get(&self, id: i32) -> Option<&Body> {
        self.places.get(&id)
    }
    /// The nearest body within reach that `wanted` accepts.
    pub(crate) fn nearest(
        &self,
        from: [f64; 3],
        reach: f64,
        mut wanted: impl FnMut(&Body) -> bool,
    ) -> Option<&Body> {
        let reach = reach.min(32.0);
        let (x, z) = Self::cell(from);
        let span = (reach / CELL).ceil() as i32;
        let mut near: Vec<(f64, &Body)> = Vec::new();
        for cx in x - span..=x + span {
            for cz in z - span..=z + span {
                for body in self.cells.get(&(cx, cz)).into_iter().flatten() {
                    let distance = distance_squared(from, body.position);
                    if distance <= reach * reach {
                        near.push((distance, body));
                    }
                }
            }
        }
        near.sort_by(|a, b| a.0.total_cmp(&b.0).then(a.1.id.cmp(&b.1.id)));
        near.into_iter()
            .map(|(_, body)| body)
            .take(24)
            .find(|body| wanted(body))
    }
}

impl MobKind {
    /// Runs away from another kind.
    pub(crate) fn fears(self, other: Self) -> bool {
        match self {
            Self::Creeper | Self::Phantom => matches!(other, Self::Cat | Self::Ocelot),
            Self::Skeleton | Self::Stray | Self::Bogged | Self::Parched => other == Self::Wolf,
            Self::Rabbit | Self::Fox => other == Self::Wolf,
            Self::Villager | Self::WanderingTrader => {
                other.illager()
                    || matches!(
                        other,
                        Self::Zombie
                            | Self::Husk
                            | Self::Drowned
                            | Self::ZombieVillager
                            | Self::Ravager
                            | Self::Vex
                            | Self::Zoglin
                    )
            }
            Self::Piglin => matches!(other, Self::ZombifiedPiglin | Self::Zoglin),
            _ => false,
        }
    }
    /// Whether any hunt or fear needs a look around.
    pub(crate) fn watches(self) -> bool {
        Self::ALL
            .into_iter()
            .any(|other| self.hunts(other, true) || self.fears(other))
    }
}

/// What a mob in the air or in water steers to.
pub(crate) struct Course {
    pub goal: Option<[f64; 3]>,
    pub speed: f64,
}

impl Mob {
    /// Whether its body moves freely in all directions now.
    pub(crate) fn afloat(&self, in_water: bool) -> bool {
        match self.kind.motion() {
            Motion::Fly => true,
            Motion::Swim | Motion::Amphibious => in_water,
            _ => false,
        }
    }

    /// Picks the next place to float to when there is nothing better to do.
    pub(crate) fn wander_afloat(
        &self,
        brain: &mut Brain,
        world: &impl WorldQuery,
        rng: &mut u64,
        now: u64,
    ) -> Option<[f64; 3]> {
        if let Some(spot) = brain.hover
            && now < brain.hover_until
            && distance_squared(self.position, spot) > 1.0
        {
            return Some(spot);
        }
        brain.hover = None;
        if self.extra.sitting
            || !random(rng).is_multiple_of(if self.kind == MobKind::Bat { 3 } else { 20 })
        {
            return None;
        }
        let swims = self.kind.motion() != Motion::Fly;
        let (wide, tall) = match self.kind {
            MobKind::Ghast => (33, 17),
            MobKind::Phantom | MobKind::EnderDragon | MobKind::Wither => (41, 13),
            _ if swims => (17, 9),
            _ => (17, 7),
        };
        for _ in 0..6 {
            let mut offset = |span: i32| (random(rng) % span as u64) as i32 - span / 2;
            let cell = [
                self.position[0].floor() as i32 + offset(wide),
                self.position[1].floor() as i32 + offset(tall),
                self.position[2].floor() as i32 + offset(wide),
            ];
            let [x, y, z] = cell;
            if !world.loaded_at(x, z)
                || world.block_solid(x, y, z)
                || world.water_at(x, y, z) != swims
            {
                continue;
            }
            // Those who fly keep near the ground, except for a few.
            if !swims
                && !matches!(
                    self.kind,
                    MobKind::Ghast | MobKind::Phantom | MobKind::EnderDragon | MobKind::Wither
                )
                && world.floor_below(x, y, z, 12).is_none()
            {
                continue;
            }
            let spot = [f64::from(x) + 0.5, f64::from(y) + 0.3, f64::from(z) + 0.5];
            if valid_position(spot) && super::physics::line_clear(self.eye(), spot, world) {
                brain.hover = Some(spot);
                brain.hover_until = now + 200;
                return Some(spot);
            }
        }
        None
    }

    pub(crate) fn eye(&self) -> [f64; 3] {
        [
            self.position[0],
            self.position[1] + self.kind.eye_height() * self.scale(),
            self.position[2],
        ]
    }

    /// Bends the flight towards the goal and turns the body along it.
    pub(crate) fn steer(&mut self, course: &Course) {
        let mut wish = [0.0; 3];
        if let Some(goal) = course.goal {
            let to: [f64; 3] = std::array::from_fn(|axis| goal[axis] - self.position[axis]);
            let length = to.iter().map(|v| v * v).sum::<f64>().sqrt();
            if length > 0.2 {
                let speed = course.speed.min(length);
                wish = to.map(|v| v / length * speed);
            }
        }
        let bend = match self.kind {
            MobKind::Phantom | MobKind::EnderDragon | MobKind::HappyGhast | MobKind::Ghast => 0.08,
            _ => 0.2,
        };
        for (velocity, wish) in self.velocity.iter_mut().zip(wish) {
            *velocity += (wish - *velocity) * bend;
        }
        let level = self.velocity[0].hypot(self.velocity[2]);
        if level > 0.01 {
            let wanted = (-self.velocity[0]).atan2(self.velocity[2]).to_degrees() as f32;
            self.yaw = super::approach(self.yaw, wanted, 15.0);
        }
    }

    /// The harm of one bite, before armor.
    pub(crate) fn bite(&self) -> f32 {
        match self.kind {
            MobKind::Slime => f32::from(self.extra.size.max(1)),
            MobKind::MagmaCube => f32::from(self.extra.size.max(1)) + 2.0,
            MobKind::Drowned if self.extra.held.as_deref() == Some("minecraft:trident") => 9.0,
            MobKind::Piglin if self.extra.held.as_deref() == Some("minecraft:golden_sword") => 8.0,
            MobKind::Wolf if !self.extra.tame => 4.0,
            kind => kind.attack_damage(),
        }
    }

    /// Whether it can shoot with what it holds.
    pub(crate) fn armed(&self) -> Option<(Shot, f64, u16)> {
        let shot = self.kind.shot()?;
        let held = self.extra.held.as_deref();
        match self.kind {
            MobKind::Drowned => held == Some("minecraft:trident"),
            MobKind::Piglin => held == Some("minecraft:crossbow"),
            _ => true,
        }
        .then_some(shot)
    }

    pub fn owned_by(&self, player: Uuid) -> bool {
        self.extra.tame && self.extra.owner == Some(player)
    }
}

/// What a mob does with its lungs.
pub(crate) const BREATH: u16 = 300;

impl EntityWorld {
    /// Players that pets may follow.
    pub fn set_people(&mut self, people: Vec<Person>) {
        self.people = people;
    }
    pub fn take_wanted(&mut self) -> Vec<Wanted> {
        std::mem::take(&mut self.wanted)
    }
    pub fn take_gifts(&mut self) -> Vec<Gift> {
        std::mem::take(&mut self.gifts)
    }

    /// Sends the pets of a player at somebody.
    pub fn rally(&mut self, owner: Uuid, foe: i32) {
        let until = self.tick + 400;
        if self.get(foe).is_some_and(|mob| mob.owned_by(owner)) {
            return;
        }
        for mob in self.entities.values() {
            if mob.kind == MobKind::Wolf
                && mob.id != foe
                && mob.owned_by(owner)
                && !mob.extra.sitting
            {
                let brain = self.brains.entry(mob.id).or_default();
                brain.grudge = Some(foe);
                brain.grudge_until = until;
            }
        }
    }

    /// Carries out a birth or a change of shape that `take_wanted` told.
    pub fn fulfil(
        &mut self,
        id: i32,
        uuid: Uuid,
        wanted: Wanted,
    ) -> Result<Vec<EntityChange>, EntityError> {
        if id <= 0 || !valid_position(wanted.position) {
            return Err(EntityError::Invalid("identity or position"));
        }
        if self.entities.contains_key(&id) || self.identities.contains(&uuid) {
            return Err(EntityError::Duplicate);
        }
        let mut changes = Vec::new();
        if let Some(old) = wanted.replaces {
            if self.get(old).is_none() {
                return Ok(changes);
            }
            changes.push(self.remove(old)?);
        }
        if self.len() >= self.capacity {
            return Ok(changes);
        }
        let mut mob = Mob::blank(id, uuid, wanted.kind, wanted.position, wanted.yaw);
        mob.age = wanted.age;
        mob.extra = wanted.extra;
        mob.health = mob.maximum_health();
        self.insert(mob.clone());
        changes.push(EntityChange::Spawned(mob));
        Ok(changes)
    }

    /// What follows from a death besides its loot.
    pub(crate) fn aftermath(&mut self, mob: &Mob) {
        if matches!(mob.kind, MobKind::Slime | MobKind::MagmaCube) && mob.extra.size > 1 {
            let count = 2 + random(&mut self.random_state) % 3;
            for index in 0..count {
                let shift = f64::from(mob.extra.size) / 8.0;
                let side = |bit: u64| if index >> bit & 1 == 0 { -shift } else { shift };
                self.wanted.push(Wanted {
                    kind: mob.kind,
                    position: [
                        mob.position[0] + side(0),
                        mob.position[1] + 0.5,
                        mob.position[2] + side(1),
                    ],
                    yaw: mob.yaw,
                    age: 0,
                    extra: Extra {
                        size: mob.extra.size / 2,
                        persistent: mob.extra.persistent,
                        ..Extra::default()
                    },
                    replaces: None,
                });
            }
        }
    }

    /// A zombie that kills a villager makes one of its own.
    pub(crate) fn infected(&mut self, victim: &Mob, killer: MobKind) {
        let turns = matches!(
            killer,
            MobKind::Zombie | MobKind::Husk | MobKind::Drowned | MobKind::ZombieVillager
        ) && victim.kind == MobKind::Villager;
        if turns && (self.hard || random(&mut self.random_state).is_multiple_of(2)) {
            self.wanted.push(Wanted {
                kind: MobKind::ZombieVillager,
                position: victim.position,
                yaw: victim.yaw,
                age: if victim.is_baby() { -1 } else { 0 },
                extra: Extra {
                    persistent: true,
                    name: victim.extra.name.clone(),
                    trade: victim.extra.trade.clone(),
                    ..Extra::default()
                },
                replaces: Some(victim.id),
            });
        }
    }
}

/// Lungs, eggs and slow changes of one mob in one tick.
pub(crate) fn live(
    mob: &mut Mob,
    brain: &mut Brain,
    world: &impl WorldQuery,
    rng: &mut u64,
    out: &mut Living<'_>,
) {
    let [x, y, z] = mob.eye().map(|axis| axis.floor() as i32);
    let under = world.water_at(x, y, z);
    let kind = mob.kind;
    let suffers = if kind.motion() == Motion::Swim || kind == MobKind::Axolotl {
        !under && !world.water_at(x, mob.position[1].floor() as i32, z)
    } else {
        under && !kind.breathes_water() && mob.effect_level(12) == 0.0
    };
    if suffers {
        brain.breath = brain.breath.saturating_add(1);
        let limit = match kind {
            MobKind::Axolotl => 6000,
            MobKind::Dolphin => 2400,
            _ => BREATH,
        };
        if brain.breath >= limit + 20 {
            brain.breath = limit;
            out.periodic.push((mob.id, DamageCause::Drown));
        }
    } else {
        brain.breath = brain.breath.saturating_sub(4);
    }
    // A zombie that stays under water long enough changes.
    if matches!(kind, MobKind::Zombie | MobKind::Husk) {
        if under {
            mob.extra.timer += 1;
            if mob.extra.timer >= 900 {
                let into = if kind == MobKind::Husk {
                    MobKind::Zombie
                } else {
                    MobKind::Drowned
                };
                out.wanted.push(Wanted {
                    kind: into,
                    position: mob.position,
                    yaw: mob.yaw,
                    age: mob.age,
                    extra: Extra {
                        timer: 0,
                        ..mob.extra.clone()
                    },
                    replaces: Some(mob.id),
                });
                mob.extra.timer = 0;
            }
        } else if mob.extra.timer != 0 {
            mob.extra.timer = 0;
        }
    }
    match kind {
        MobKind::Chicken if !mob.is_baby() => {
            mob.extra.timer -= 1;
            if mob.extra.timer <= 0 {
                mob.extra.timer = 6000 + (random(rng) % 6000) as i32;
                let item = match mob.extra.variant {
                    1 => "minecraft:brown_egg",
                    2 => "minecraft:blue_egg",
                    _ => "minecraft:egg",
                };
                out.gifts.push(Gift {
                    position: mob.position,
                    item,
                    count: 1,
                });
                out.changes.push(EntityChange::Laid { id: mob.id });
            }
        }
        MobKind::WanderingTrader if mob.extra.timer > 0 => {
            mob.extra.timer -= 1;
            if mob.extra.timer == 0 {
                out.gone.push(mob.id);
            }
        }
        // Those that nobody took leave with their trader.
        MobKind::TraderLlama
            if mob.extra.timer > 0
                && !mob.extra.tame
                && !matches!(mob.extra.leash, Some(Leash::Player(_) | Leash::Post(_))) =>
        {
            mob.extra.timer -= 1;
            if mob.extra.timer == 0 {
                out.gone.push(mob.id);
            }
        }
        MobKind::ZombieVillager if mob.extra.timer > 0 => {
            mob.extra.timer -= 1;
            if mob.extra.timer == 0 {
                out.wanted.push(Wanted {
                    kind: MobKind::Villager,
                    position: mob.position,
                    yaw: mob.yaw,
                    age: if mob.is_baby() { -24_000 } else { 0 },
                    extra: Extra {
                        name: mob.extra.name.clone(),
                        trade: mob.extra.trade.clone(),
                        ..Extra::default()
                    },
                    replaces: Some(mob.id),
                });
            }
        }
        MobKind::Tadpole => {
            mob.extra.timer += 1;
            if mob.extra.timer >= 24_000 {
                out.wanted.push(Wanted {
                    kind: MobKind::Frog,
                    position: mob.position,
                    yaw: mob.yaw,
                    age: 0,
                    extra: Extra {
                        name: mob.extra.name.clone(),
                        variant: mob.extra.variant,
                        ..Extra::default()
                    },
                    replaces: Some(mob.id),
                });
                mob.extra.timer = 0;
            }
        }
        _ => {}
    }
}

pub(crate) struct Living<'a> {
    pub periodic: &'a mut Vec<(i32, DamageCause)>,
    pub wanted: &'a mut Vec<Wanted>,
    pub gifts: &'a mut Vec<Gift>,
    pub gone: &'a mut Vec<i32>,
    pub changes: &'a mut Vec<EntityChange>,
}

/// Somebody to fight, player or mob.
#[derive(Clone, Copy, Debug)]
pub(crate) struct Foe {
    pub target: PlayerTarget,
    pub eye: [f64; 3],
    pub mob: bool,
}

impl Foe {
    pub(crate) fn player(player: &PlayerTarget) -> Self {
        Self {
            target: *player,
            eye: super::player_eye(player),
            mob: false,
        }
    }
    pub(crate) fn body(body: &Body) -> Self {
        let [x, y, z] = body.position;
        Self {
            target: PlayerTarget {
                id: body.id,
                position: body.position,
                attackable: true,
            },
            eye: [x, y + body.eye, z],
            mob: true,
        }
    }
}
