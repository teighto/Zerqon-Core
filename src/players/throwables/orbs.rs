use super::*;

struct Orb {
    id: i32,
    uuid: Uuid,
    dimension: Dimension,
    position: Point,
    velocity: Point,
    age: u16,
    amount: u32,
    viewers: HashSet<Session>,
}

/// Player.aiStep: the half-block orb touches the player's box, grown by one
/// block to the sides and by half a block up and down.
fn touches(orb: Point, feet: Point) -> bool {
    (orb[0] - feet[0]).abs() < 1.55
        && (orb[2] - feet[2]).abs() < 1.55
        && orb[1] + 0.5 > feet[1] - 0.5
        && orb[1] < feet[1] + 2.3
}

#[derive(Default)]
pub(super) struct Orbs(Mutex<Vec<Orb>>);

impl Orbs {
    pub(super) fn empty(&self) -> Result<bool> {
        Ok(self.0.lock().map_err(|_| "orb queue poisoned")?.is_empty())
    }

    pub(super) fn spawn(
        &self,
        ids: &EntityIds,
        dimension: Dimension,
        position: Point,
        mut amount: u32,
    ) -> Result<()> {
        let mut active = self.0.lock().map_err(|_| "orb queue poisoned")?;
        while amount > 0 {
            // The common case is a bottle, yielding just a few small orbs.
            let value = [2477, 1237, 617, 307, 149, 73, 37, 17, 7, 3, 1]
                .into_iter()
                .find(|&v| v <= amount)
                .unwrap_or(1);
            if active.len() >= 32768 {
                if let Some(target) = active
                    .iter_mut()
                    .rev()
                    .take(128)
                    .find(|o| o.dimension == dimension && distance2(o.position, position) < 4.0)
                {
                    target.amount = target.amount.saturating_add(amount);
                    target.age = 0;
                } else {
                    tracing::warn!("Experience orb limit reached");
                }
                break;
            }
            let uuid = Uuid::new_v4();
            let jitter = |i: usize| (f64::from(uuid.as_bytes()[i]) / 255. - 0.5) * 0.3;
            active.push(Orb {
                id: ids.next()?,
                uuid,
                dimension,
                position,
                velocity: [jitter(0), jitter(1) + 0.2, jitter(2)],
                age: 0,
                amount: value,
                viewers: HashSet::new(),
            });
            amount -= value;
        }
        Ok(())
    }

    pub(super) async fn tick(&self, state: &State, grid: &Nearby, width: f64) -> Result<()> {
        let mut orbs = {
            let mut active = self.0.lock().map_err(|_| "orb queue poisoned")?;
            if active.is_empty() {
                return Ok(());
            }
            std::mem::take(&mut *active)
        };
        let Some(inventories) = &state.inventories else {
            return Ok(());
        };
        let kind = state
            .data
            .as_ref()
            .and_then(|d| d.entity_type("minecraft:experience_orb"))
            .ok_or("missing XP type")?;
        let mut credits: HashMap<(Dimension, Session), Vec<usize>> = HashMap::new();
        let mut packets: HashMap<(Dimension, Session), Vec<Bytes>> = HashMap::new();
        let mut terrain = HashMap::new();
        for (index, orb) in orbs.iter_mut().enumerate() {
            let dim = orb.dimension;
            if let std::collections::hash_map::Entry::Vacant(slot) = terrain.entry(dim) {
                let Some(world) = state.world_in(dim) else {
                    continue;
                };
                slot.insert(Terrain {
                    dimension: dim,
                    columns: world.chunk_index()?,
                    blocks: state.blocks.as_deref().ok_or("blocks unavailable")?,
                });
            }
            let view = &terrain[&dim];
            let mut nearest = None;
            let mut best = 64.;
            let mut seen = HashSet::new();
            for (key, mut pos) in around(grid, dim, orb.position, width) {
                if (pos[0] - orb.position[0]).abs() > state.players.radius
                    || (pos[2] - orb.position[2]).abs() > state.players.radius
                {
                    continue;
                }
                seen.insert(key);
                pos[1] += 0.85;
                let d = distance2(pos, orb.position);
                if d < best {
                    best = d;
                    nearest = Some((key, pos));
                }
            }
            let remove = Bytes::from(entity_packets::remove_entities(&[orb.id]));
            for &key in orb.viewers.difference(&seen) {
                packets.entry((dim, key)).or_default().push(remove.clone());
            }
            if !seen.is_subset(&orb.viewers) {
                let spawn = Bytes::from(entity_packets::add_projectile(
                    orb.id,
                    orb.uuid,
                    kind,
                    orb.position,
                    orb.velocity,
                    0,
                )?);
                let mut value = vec![101];
                put_varint(orb.id, &mut value);
                value.extend_from_slice(&[8, 1]);
                put_varint(orb.amount.min(i32::MAX as u32) as i32, &mut value);
                value.push(255);
                let meta = Bytes::from(value);
                for &key in seen.difference(&orb.viewers) {
                    packets
                        .entry((dim, key))
                        .or_default()
                        .extend([spawn.clone(), meta.clone()]);
                }
            }
            orb.viewers = seen;
            orb.age += 1;
            if orb.age >= 6000 || orb.position[1] < f64::from(dim.min_y() - 16) {
                for &key in &orb.viewers {
                    packets.entry((dim, key)).or_default().push(remove.clone());
                }
                orb.amount = 0;
                continue;
            }
            orb.velocity[1] -= 0.03;
            if let Some((key, target)) = nearest {
                let feet = [target[0], target[1] - 0.85, target[2]];
                if orb.age >= 3 && touches(orb.position, feet) {
                    credits.entry((dim, key)).or_default().push(index);
                    continue;
                }
                let dist = best.sqrt().max(0.01);
                let pull = (1. - dist / 8.).powi(2) * 0.1 / dist;
                for (i, c) in target.iter().enumerate() {
                    orb.velocity[i] += (*c - orb.position[i]) * pull;
                }
            }
            // Friction of ordinary ground. Without it orbs slide for many blocks.
            let [x, y, z] = orb.position;
            let grounded = !view.clear(Aabb {
                min: [x - 0.01, y - 0.06, z - 0.01],
                max: [x + 0.01, y + 0.01, z + 0.01],
            });
            let drag = if grounded { 0.6 * 0.98 } else { 0.98 };
            for axis in [1, 0, 2] {
                let mut to = orb.position;
                to[axis] += orb.velocity[axis].clamp(-0.6, 0.6);
                if view.clear(Aabb {
                    min: to.map(|x| x - 0.01),
                    max: to.map(|x| x + 0.01),
                }) {
                    orb.position = to;
                    orb.velocity[axis] *= if axis == 1 { 0.98 } else { drag };
                } else {
                    orb.velocity[axis] *= if axis == 1 { -0.45 } else { 0. };
                }
            }
            if orb.age.is_multiple_of(3) {
                let movement = Bytes::from(entity_packets::position_sync(
                    orb.id,
                    orb.position,
                    0.,
                    0.,
                    false,
                ));
                for &key in &orb.viewers {
                    packets
                        .entry((dim, key))
                        .or_default()
                        .push(movement.clone());
                }
            }
        }
        drop(terrain);
        for ((dim, (uuid, player)), indices) in credits {
            let value = indices
                .iter()
                .fold(0u32, |n, i| n.saturating_add(orbs[*i].amount));
            match inventories.collect_orbs(uuid, player, value, dim).await {
                Ok(true) => {}
                Ok(false) => continue,
                Err(error) => {
                    if crate::managed_tasks::is_cleanup_failure(&error) {
                        return Err(error.into());
                    }
                    tracing::debug!(%error,"XP pickup deferred");
                    continue;
                }
            }
            for index in indices {
                let orb = &mut orbs[index];
                let take = Bytes::from(entity_packets::take_item_entity(orb.id, player, 1)?);
                let despawn = Bytes::from(entity_packets::remove_entities(&[orb.id]));
                for &key in &orb.viewers {
                    packets
                        .entry((dim, key))
                        .or_default()
                        .extend([take.clone(), despawn.clone()]);
                }
                orb.amount = 0;
            }
            if let Some(sound) = entity_packets::sound_entity(
                "minecraft:entity.experience_orb.pickup",
                7,
                player,
                0.2,
                1.0,
                Uuid::new_v4().as_u128() as i64,
            ) {
                packets
                    .entry((dim, (uuid, player)))
                    .or_default()
                    .push(sound.into());
            }
        }
        orbs.retain(|orb| orb.amount > 0);
        self.0
            .lock()
            .map_err(|_| "orb queue poisoned")?
            .extend(orbs);
        let mut batches = HashMap::<Dimension, Vec<_>>::new();
        for ((dim, (u, id)), packets) in packets {
            batches.entry(dim).or_default().push((u, id, packets));
        }
        for (dim, batch) in batches {
            state.players.dispatch_batches_in(Some(dim), batch)?;
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::touches;

    #[test]
    fn orbs_are_taken_within_the_reach_of_the_original_game() {
        let feet = [0.5, 64.0, 0.5];
        assert!(touches([2.0, 64.0, 2.0], feet));
        assert!(!touches([2.1, 64.0, 0.5], feet));
        assert!(touches([0.5, 63.1, 0.5], feet));
        assert!(!touches([0.5, 63.0, 0.5], feet));
        assert!(touches([0.5, 66.2, 0.5], feet));
        assert!(!touches([0.5, 66.3, 0.5], feet));
    }
}
