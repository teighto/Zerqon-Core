//! Spawner blocks, and the buildings that have mobs of their own.
use super::*;
use crate::{
    decor::Decor,
    player_inventory::InventoryHandle,
    runtime::{Noise, rules::Rule},
};
use std::collections::HashSet;
use zerqon_blocks::{Direction, StateId};
use zerqon_inventory::UseOnRequest;

type Pos = [i32; 3];

pub(super) const SPAWNER: &str = "minecraft:spawner";
/// Spawners count their time in steps of this many ticks.
const STEP: u64 = 5;
/// How close a player must be.
const NEAR: f64 = 16.0;
/// The first wait of a spawner.
const FIRST: i32 = 20;
const MAX_NESTS: usize = 4096;

/// The ticks that every spawner still waits.
#[derive(Default)]
pub(super) struct Nests(HashMap<Pos, i32>);

/// What has just come out of one spawner.
pub(super) struct Brood {
    at: Pos,
    born: Vec<i32>,
}

impl Mobs {
    /// The spawners that have a player nearby.
    pub(super) fn nests(
        &self,
        tick: u64,
        observers: &[crate::players::PlayerSnapshot],
    ) -> Result<Vec<(Pos, MobKind)>> {
        let mut found = Vec::new();
        if !tick.is_multiple_of(STEP) || !self.players.rules().enabled(Rule::Spawners) {
            return Ok(found);
        }
        let chunks = self.world.chunk_index()?;
        let mut seen = HashSet::new();
        for player in observers.iter().filter(|player| !player.spectator) {
            let [x, y, z] = player.position.xyz;
            let column = |axis: f64| (axis.floor() as i32).div_euclid(16);
            for cx in column(x - NEAR)..=column(x + NEAR) {
                for cz in column(z - NEAR)..=column(z + NEAR) {
                    let Some(chunk) = chunks.get(&(cx, cz)) else {
                        continue;
                    };
                    for (bx, by, bz, record) in chunk.block_entities() {
                        let at = [cx * 16 + i32::from(bx), by, cz * 16 + i32::from(bz)];
                        let middle = at.map(|axis| f64::from(axis) + 0.5);
                        let away = (middle[0] - x).powi(2)
                            + (middle[1] - y).powi(2)
                            + (middle[2] - z).powi(2);
                        if away >= NEAR * NEAR {
                            continue;
                        }
                        let state = chunk.get_block(bx, by, bz).map(StateId);
                        let block = state.and_then(|id| self.blocks.state(id).ok());
                        if block.is_none_or(|block| block.key() != SPAWNER) {
                            continue;
                        }
                        if let Some(Decor::Spawner { mob: Some(mob) }) = Decor::read(record)
                            && let Some(kind) = MobKind::from_name(&mob)
                            && seen.insert(at)
                        {
                            found.push((at, kind));
                        }
                    }
                }
            }
        }
        Ok(found)
    }

    /// Shows what the spawners have done.
    pub(super) fn show_broods(&self, broods: Vec<Brood>) -> Result<()> {
        let mut noises = Vec::new();
        for brood in broods {
            for id in brood.born {
                noises.push(Noise::effect(brood.at, 2004, 0, None));
                // A cloud around the mob.
                noises.push(Noise::entity(brood.at, id, 20));
            }
            // The mob inside of the block turns more slowly again.
            if let Some(block) = self.data.block_type(SPAWNER) {
                noises.push(Noise::acted(brood.at, block, [1, 0]));
            }
        }
        self.world.make_noise(&noises)
    }

    /// Uses a spawn egg on a block.
    pub(crate) async fn use_egg_on(
        &self,
        actor: (Uuid, i32),
        inventory: &InventoryHandle,
        request: &UseOnRequest,
    ) -> Result<bool> {
        if self.fill_spawner(actor, inventory, request).await? {
            return Ok(true);
        }
        let target = EggTarget::Block(request.clone());
        self.use_spawn_egg(actor, request.hand, inventory, target)
            .await
    }

    /// Lets a spawner hatch the mob of an egg. The answer is false for other blocks.
    async fn fill_spawner(
        &self,
        actor: (Uuid, i32),
        inventory: &InventoryHandle,
        request: &UseOnRequest,
    ) -> Result<bool> {
        let _serial = self.serial.lock().await;
        let at = [request.block.x, request.block.y, request.block.z];
        let Some(stack) = inventory.held_stack(request.hand)? else {
            return Ok(false);
        };
        let Some(kind) = MobKind::from_spawn_egg(&inventory.item_key(&stack)?) else {
            return Ok(false);
        };
        let Some(state) = self.spawner_at(at)? else {
            return Ok(false);
        };
        let Some((mode, eye, _)) = self.players.combat_pose(actor.0, actor.1)? else {
            return Ok(false);
        };
        let reach = if mode == crate::game_mode::GameMode::Creative {
            5.0
        } else {
            4.5
        };
        let away = (0..3).map(|axis| {
            let (low, high) = (f64::from(at[axis]), f64::from(at[axis] + 1));
            (eye[axis] - eye[axis].clamp(low, high)).powi(2)
        });
        if self.players.dimension_of(actor.0)? != Some(self.world.dimension)
            || Direction::from_id(request.face as u8).is_none()
            || away.sum::<f64>() > (reach + 1.0) * (reach + 1.0)
        {
            return Ok(false);
        }
        let trade = inventory.consume_hand(request.hand, stack).await?;
        let mob = kind.identifier().to_owned();
        let changed = self.world.change_record(at, state, move |_| {
            Decor::Spawner { mob: Some(mob) }.encode()
        });
        match changed.await {
            Ok(true) => {}
            failed => {
                inventory.restore_mob_trade(trade).await?;
                return failed;
            }
        }
        let mut live = self.live.lock().map_err(|_| "mob state lock poisoned")?;
        live.nests.0.remove(&at);
        Ok(true)
    }

    fn spawner_at(&self, [x, y, z]: Pos) -> Result<Option<u32>> {
        let chunks = self.world.chunk_index()?;
        let state = chunks
            .get(&(x.div_euclid(16), z.div_euclid(16)))
            .and_then(|chunk| chunk.get_block(x.rem_euclid(16) as u8, y, z.rem_euclid(16) as u8));
        Ok(state.filter(|id| {
            let block = self.blocks.state(StateId(*id));
            block.is_ok_and(|block| block.key() == SPAWNER)
        }))
    }
}

impl LiveMobs {
    /// Lets the time of these spawners go on and hatches what is due.
    pub(super) fn hatch(
        &mut self,
        nests: Vec<(Pos, MobKind)>,
        view: &ChunkView,
        capacity: usize,
        habitat: impl Fn(i32, i32) -> zerqon_entities::SpawnHabitat,
        mut identity: impl FnMut() -> Option<(i32, Uuid)>,
    ) -> Result<(Vec<EntityChange>, Vec<Brood>)> {
        let (mut changes, mut broods) = (Vec::new(), Vec::new());
        if self.nests.0.len() + nests.len() > MAX_NESTS {
            self.nests.0.clear();
        }
        for (at, kind) in nests {
            let wait = self.nests.0.entry(at).or_insert(FIRST);
            *wait -= STEP as i32;
            if *wait > 0 || self.engine.len() + 4 > capacity {
                continue;
            }
            let place = habitat(at[0], at[2]);
            let (born, done) = self
                .engine
                .spawn_from(at, kind, view, place, &mut identity)?;
            if !done {
                // It tries again very soon.
                self.nests.0.insert(at, 0);
                continue;
            }
            let wait = 200 + (Uuid::new_v4().as_u128() % 600) as i32;
            self.nests.0.insert(at, wait);
            let ids = born.iter().filter_map(|change| match change {
                EntityChange::Spawned(mob) => Some(mob.id),
                _ => None,
            });
            broods.push(Brood {
                at,
                born: ids.collect(),
            });
            changes.extend(born);
        }
        Ok((changes, broods))
    }
}

impl ChunkView {
    fn state_at(&self, [x, y, z]: Pos) -> Option<u32> {
        let chunk = self.chunks.get(&(x.div_euclid(16), z.div_euclid(16)))?;
        chunk.get_block(x.rem_euclid(16) as u8, y, z.rem_euclid(16) as u8)
    }

    /// The building whose own mobs appear above this ground.
    pub(super) fn building(&self, world: &World, [x, y, z]: Pos) -> Option<&'static str> {
        let below = self.state_at([x, y - 1, z]).map(StateId);
        let below = below.and_then(|id| self.blocks.state(id).ok());
        let bricks = below.is_some_and(|block| block.key() == "minecraft:nether_bricks");
        world.building_at([x, y, z], bricks)
    }
}
