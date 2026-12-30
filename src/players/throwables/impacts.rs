use super::*;
use zerqon_inventory::ComponentValue;

pub(super) struct Impact {
    at: Point,
    owner: Session,
    kind: Kind,
    dim: Dimension,
    item: ItemStack,
    viewers: HashSet<Session>,
}
type EffectsList = Vec<(u8, u8, i32)>;

pub(crate) fn event(at: Point, id: i32, value: i32) -> Bytes {
    let [x, y, z] = at.map(|v| v.floor() as i64);
    let pos = ((x & 0x3ff_ffff) << 38) | ((z & 0x3ff_ffff) << 12) | (y & 0xfff);
    let mut packet = vec![47];
    packet.extend_from_slice(&id.to_be_bytes());
    packet.extend_from_slice(&pos.to_be_bytes());
    packet.extend_from_slice(&value.to_be_bytes());
    packet.push(0);
    packet.into()
}

fn mist(at: Point, radius: f32) -> Bytes {
    let mut packet = vec![48, 0, 0];
    for x in at {
        packet.extend_from_slice(&x.to_be_bytes());
    }
    for size in [radius * 0.5, 0.12, radius * 0.5, 0.02] {
        packet.extend_from_slice(&size.to_be_bytes());
    }
    packet.extend_from_slice(&12_i32.to_be_bytes());
    put_varint(69, &mut packet); // minecraft:poof
    packet.into()
}

pub(super) enum Action {
    Hatch(Dimension, Point, u8),
    Potion(Dimension, Point, EffectsList, bool),
    Extinguish(Dimension, Point),
    /// An item that falls down.
    Drop(Dimension, Point, ItemStack),
}
impl Action {
    pub(super) async fn run(self, state: &State) -> Result<()> {
        match self {
            Self::Drop(dim, at, stack) => {
                let key = zerqon_world::DropKey::new(Uuid::new_v4());
                let cell = at.map(|axis| axis.floor() as i32);
                let mut record = crate::item_drops::mined_record(key, stack, cell);
                record.position = at;
                state.paper_items_drop(dim, vec![record]).await?;
            }
            Self::Hatch(dim, at, count) => {
                if let Some(mobs) = state.mobs_in(dim) {
                    for _ in 0..count {
                        mobs.hatch_chicken(at).await?;
                    }
                }
            }
            Self::Potion(dim, at, effects, lingering) => {
                if let Some(mobs) = state.mobs_in(dim) {
                    mobs.splash(at, &effects, lingering).await?;
                }
            }
            Self::Extinguish(dim, at) => {
                let (Some(world), Some(blocks)) = (state.world_in(dim), state.blocks.as_ref())
                else {
                    return Ok(());
                };
                let index = world.chunk_index()?;
                let [x, y, z] = at.map(|n| n.floor() as i32);
                let mut edits = Vec::new();
                for [x, y, z] in [
                    [x, y, z],
                    [x, y - 1, z],
                    [x + 1, y, z],
                    [x - 1, y, z],
                    [x, y, z + 1],
                    [x, y, z - 1],
                ] {
                    let Some(id) = index
                        .get(&(x.div_euclid(16), z.div_euclid(16)))
                        .and_then(|c| {
                            c.get_block(x.rem_euclid(16) as u8, y, z.rem_euclid(16) as u8)
                        })
                    else {
                        continue;
                    };
                    let block = blocks.state(StateId(id))?;
                    let next = if matches!(block.key(), "minecraft:fire" | "minecraft:soul_fire") {
                        0
                    } else if block.property("lit") == Some("true")
                        && (block.key().ends_with("campfire") || block.key().ends_with("candle"))
                    {
                        blocks.with_properties(StateId(id), [("lit", "false")])?.0
                    } else {
                        continue;
                    };
                    edits.push(([x, y, z], id, next));
                }
                if !edits.is_empty() {
                    world.edit_blocks_if(edits).await?;
                }
            }
        }
        Ok(())
    }
}

impl Impact {
    pub(super) fn new(f: &Flight) -> Self {
        Self {
            at: f.position,
            dim: f.origin.dimension,
            owner: f.owner,
            kind: f.object,
            item: f.item.clone(),
            viewers: f.viewers.clone(),
        }
    }
    fn send(&self, state: &State, packet: Bytes) -> Result<()> {
        state.players.dispatch_batches_in(
            Some(self.dim),
            self.viewers
                .iter()
                .map(|&(u, i)| (u, i, vec![packet.clone()]))
                .collect(),
        )?;
        Ok(())
    }

    pub(super) fn resolve(
        &self,
        service: &Throwables,
        state: &State,
        grid: &Nearby,
        width: f64,
        actions: &mut Vec<Action>,
    ) -> Result<()> {
        match self.kind {
            Kind::Eye => {
                let at = self.at.map(|axis| axis.floor() as i32);
                self.send(state, crate::runtime::eye_sound(at))?;
                // One in five breaks.
                if Uuid::new_v4().as_u128().is_multiple_of(5) {
                    self.send(state, event(self.at, 2003, 0))?;
                } else {
                    actions.push(Action::Drop(self.dim, self.at, self.item.clone()));
                }
            }
            Kind::Experience => {
                self.send(state, event(self.at, 2002, 0x385dc6))?;
                let seed = Uuid::new_v4().as_u128();
                let xp = 3 + (seed % 5) as u32 + ((seed >> 32) % 5) as u32;
                service.orbs.spawn(&service.ids, self.dim, self.at, xp)?;
            }
            Kind::Egg => {
                let seed = Uuid::new_v4().as_bytes()[0];
                if seed.is_multiple_of(8) {
                    actions.push(Action::Hatch(
                        self.dim,
                        self.at,
                        if seed == 0 { 4 } else { 1 },
                    ));
                }
            }
            Kind::Splash | Kind::Lingering => {
                let contents = state
                    .items
                    .as_ref()
                    .and_then(|c| c.component_id("minecraft:potion_contents"))
                    .and_then(|id| self.item.patch().added().get(&id));
                let mut effects = vec![];
                let mut color = 0x385dc6;
                let mut water = false;
                if let Some(ComponentValue::PotionContents(data)) = contents {
                    if let Some(base) = data.potion {
                        effects.extend_from_slice(crate::potion_data::effects(base));
                        water = base == 0 && data.effects.is_empty();
                    }
                    effects.extend(
                        data.effects
                            .iter()
                            .map(|e| (e.id, e.details.amplifier, e.details.duration)),
                    );
                    color = data
                        .color
                        .unwrap_or_else(|| match effects.first().map(|e| e.0) {
                            Some(5 | 6) => 0xf82423,
                            Some(9) => 0xcd5cab,
                            Some(18) => 0x4e9331,
                            Some(11) => 0xe49a3a,
                            Some(0) => 0x7cafc6,
                            Some(4) => 0x932423,
                            Some(15) => 0x1f1fa1,
                            _ => 0x385dc6,
                        });
                }
                let instant = effects.iter().any(|e| matches!(e.0, 5 | 6));
                self.send(
                    state,
                    event(self.at, if instant { 2007 } else { 2002 }, color),
                )?;
                if water {
                    actions.push(Action::Extinguish(self.dim, self.at));
                }
                let lingering = self.kind == Kind::Lingering && !effects.is_empty();
                if lingering {
                    service.clouds.add(Cloud {
                        at: self.at,
                        dim: self.dim,
                        owner: self.owner,
                        age: 0,
                        radius: 3.,
                        effects: effects.clone(),
                        affected: HashMap::new(),
                    })?;
                } else {
                    for (player, pos) in around(grid, self.dim, self.at, width) {
                        let strength = 1. - distance2(self.at, pos).sqrt() / 4.;
                        if strength <= 0.0 {
                            continue;
                        }
                        if water {
                            state.players.change_effects(
                                player.0,
                                player.1,
                                EffectChange::Extinguish,
                            )?;
                        } else {
                            apply(state, self.owner, player, &effects, strength as f32, false)?;
                        }
                    }
                }
                if !effects.is_empty() {
                    actions.push(Action::Potion(self.dim, self.at, effects, lingering));
                }
            }
            Kind::Wind => {
                self.send(state, mist(self.at, 1.2))?;
                if let Some(sound) = entity_packets::sound_entity(
                    "minecraft:entity.wind_charge.wind_burst",
                    5,
                    self.owner.1,
                    1.,
                    1.,
                    self.owner.1.into(),
                ) {
                    self.send(state, sound.into())?;
                }
                for ((u, id), pos) in around(grid, self.dim, self.at, width) {
                    let distance = distance2(self.at, pos).sqrt();
                    if distance > 3.0 {
                        continue;
                    }
                    let force = (1. - distance / 3.0) * 1.5;
                    let mut motion =
                        std::array::from_fn(|i| (pos[i] - self.at[i]) / distance.max(0.5) * force);
                    motion[1] = motion[1].max(force * 0.75);
                    state.players.dispatch_batches_in(
                        Some(self.dim),
                        vec![(
                            u,
                            id,
                            vec![Bytes::from(entity_packets::entity_motion(id, motion)?)],
                        )],
                    )?;
                }
            }
            Kind::Snowball | Kind::Pearl => {}
        }
        Ok(())
    }
}

fn apply(
    state: &State,
    owner: Session,
    player: Session,
    effects: &[(u8, u8, i32)],
    strength: f32,
    cloud: bool,
) -> Result<()> {
    let mut applied = vec![];
    for &(id, level, ticks) in effects {
        if player != owner
            && (!state.properties.pvp
                || !state
                    .players
                    .rules
                    .enabled(crate::runtime::rules::Rule::Pvp))
            && matches!(id,1|3|6|8|14|16..=19|24|26|30|32..=34|38)
        {
            continue;
        }
        let instant = matches!(id, 5 | 6 | 22);
        let duration = if instant || ticks < 0 {
            ticks
        } else if cloud {
            ticks / 4
        } else {
            (ticks as f32 * strength).round() as i32
        };
        if instant || duration < 0 || duration > if cloud { 0 } else { 20 } {
            applied.push((id, level, duration));
        }
    }
    if !applied.is_empty() {
        state.players.change_effects(
            player.0,
            player.1,
            EffectChange::Apply {
                effects: &applied,
                strength,
                flags: 6,
            },
        )?;
    }
    Ok(())
}

#[derive(Default)]
pub(super) struct Clouds(Mutex<Vec<Cloud>>);
struct Cloud {
    at: Point,
    dim: Dimension,
    owner: Session,
    age: u16,
    radius: f64,
    effects: EffectsList,
    affected: HashMap<Session, u16>,
}
impl Clouds {
    pub(super) fn empty(&self) -> Result<bool> {
        Ok(self
            .0
            .lock()
            .map_err(|_| "cloud queue poisoned")?
            .is_empty())
    }
    fn add(&self, cloud: Cloud) -> Result<()> {
        let mut active = self.0.lock().map_err(|_| "cloud queue poisoned")?;
        if active.len() < 4096 {
            active.push(cloud);
        }
        Ok(())
    }
    pub(super) fn tick(&self, state: &State, grid: &Nearby, width: f64) -> Result<()> {
        let mut active = self.0.lock().map_err(|_| "cloud queue poisoned")?;
        for c in active.iter_mut() {
            c.age += 1;
            if c.age < 10 {
                continue;
            }
            c.radius -= 3. / 600.;
            if !c.age.is_multiple_of(5) {
                continue;
            }
            let mist = mist(c.at, c.radius as f32);
            let mut packets = Vec::new();
            c.affected.retain(|_, when| *when > c.age);
            for (key, pos) in around(grid, c.dim, c.at, width) {
                if (pos[0] - c.at[0]).abs() <= state.players.radius
                    && (pos[2] - c.at[2]).abs() <= state.players.radius
                {
                    packets.push((key.0, key.1, vec![mist.clone()]));
                }
                if c.radius < 0.5
                    || c.affected.contains_key(&key)
                    || (pos[1] - c.at[1]).abs() > 1.8
                    || (pos[0] - c.at[0]).hypot(pos[2] - c.at[2]) > c.radius
                {
                    continue;
                }
                apply(state, c.owner, key, &c.effects, 0.5, true)?;
                c.affected.insert(key, c.age + 20);
                c.radius -= 0.5;
            }
            state.players.dispatch_batches_in(Some(c.dim), packets)?;
        }
        active.retain(|c| c.radius >= 0.5 && c.age < 610);
        Ok(())
    }
}
