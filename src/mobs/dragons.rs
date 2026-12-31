//! What the fight in the End asks of the dragon.
use super::*;
use zerqon_entities::dragon::{Den, Phase};

/// A dragon as its fight sees it.
pub(crate) struct Wyrm {
    pub uuid: Uuid,
    pub name: Option<String>,
    /// Between nothing and one.
    pub health: f32,
    pub being: Being,
}

impl Mobs {
    /// The dragons that died since the last call.
    pub(crate) fn take_slain(&self) -> Result<Vec<Uuid>> {
        let mut live = self.live.lock().map_err(|_| "mob state lock poisoned")?;
        Ok(live.engine.take_slain())
    }

    pub(crate) fn wyrms(&self) -> Result<Vec<Wyrm>> {
        let live = self.live.lock().map_err(|_| "mob state lock poisoned")?;
        let mobs = live.engine.entities();
        Ok(mobs
            .filter(|mob| mob.kind == MobKind::EnderDragon)
            .map(|mob| Wyrm {
                uuid: mob.uuid,
                name: mob.extra.name.clone(),
                health: mob.health / mob.maximum_health(),
                being: Being::mob(mob),
            })
            .collect())
    }

    pub(crate) fn set_den(&self, den: Den) -> Result<()> {
        let mut live = self.live.lock().map_err(|_| "mob state lock poisoned")?;
        live.engine.set_den(den);
        Ok(())
    }

    /// A new dragon that circles around the towers.
    pub(crate) async fn call_dragon(&self, at: [f64; 3]) -> Result<Uuid> {
        let id = self.spawn_mob(MobKind::EnderDragon, at, false).await?;
        let _serial = self.serial.lock().await;
        let batches = self
            .persist_interaction(move |engine| {
                Ok(engine
                    .set_dragon_phase(id, Phase::Holding)
                    .into_iter()
                    .collect())
            })
            .await??;
        self.players.dispatch_batches(batches)?;
        let live = self.live.lock().map_err(|_| "mob state lock poisoned")?;
        let dragon = live.engine.get(id).ok_or("The dragon is gone")?;
        Ok(dragon.uuid)
    }

    /// Crystals went out, and who did it.
    pub(crate) async fn crystals_lost(&self, lost: Vec<(i32, Option<Uuid>)>) -> Result<()> {
        let _serial = self.serial.lock().await;
        let view = ChunkView {
            chunks: self.world.chunk_index()?,
            blocks: Arc::clone(&self.blocks),
            daytime: false,
        };
        let players = self.players.snapshots()?;
        let targets = self.players.combat_targets()?;
        let batches = self
            .persist_interaction(move |engine| {
                let mut changes = Vec::new();
                for (crystal, by) in lost {
                    let by = players.iter().find(|player| Some(player.uuid) == by);
                    let by = by.and_then(|by| targets.iter().find(|one| one.id == by.id));
                    changes.extend(engine.crystal_lost(crystal, by.copied(), &view)?);
                }
                Ok(changes)
            })
            .await??;
        self.players.dispatch_batches(batches)?;
        Ok(())
    }
}
