//! Pressure plates under players and mobs.
use super::*;
use zerqon_blocks::Aabb;

/// A plate that is still held down is checked again this many ticks later.
const HOLD: u64 = 10;

/// The part of a cell above a plate that an entity must enter.
fn presses(body: &Aabb, [x, y, z]: Pos) -> bool {
    let low = [f64::from(x) + 0.0625, f64::from(y), f64::from(z) + 0.0625];
    let high = [low[0] + 0.875, low[1] + 0.25, low[2] + 0.875];
    (0..3).all(|axis| body.min[axis] < high[axis] && body.max[axis] > low[axis])
}

impl World {
    pub(super) async fn press_plates(&self, state: &State, blocks: &Catalog) -> Result<()> {
        let mut bodies: Vec<Aabb> = self
            .players
            .living_positions()?
            .into_iter()
            .map(|[x, y, z]| Aabb {
                min: [x - 0.3, y, z - 0.3],
                max: [x + 0.3, y + 1.8, z + 0.3],
            })
            .collect();
        if let Some(mobs) = state.mobs_in(self.dimension) {
            bodies.extend(mobs.living_bounds()?);
        }
        let mut plates = BTreeMap::new();
        {
            let mut cache = self.cache.lock().map_err(|_| "chunk cache poisoned")?;
            for body in &bodies {
                let y = body.min[1].floor() as i32;
                let [west, north] = [0, 2].map(|axis| body.min[axis].floor() as i32);
                let [east, south] = [0, 2].map(|axis| body.max[axis].floor() as i32);
                for x in west..=east {
                    for z in north..=south {
                        let pos = [x, y, z];
                        let (cx, cz) = column(pos);
                        if let Some(id) = cache.get(cx, cz).and_then(|chunk| block(&chunk, pos))
                            && let Ok(plate) = blocks.state(StateId(id))
                            && plate.redstone_part() == Some(Part::Plate)
                            && presses(body, pos)
                        {
                            plates.insert(pos, plate);
                        }
                    }
                }
            }
        }
        let mut pressed = Vec::new();
        {
            let mut queue = self
                .redstone
                .pending
                .lock()
                .map_err(|_| "redstone queue poisoned")?;
            for (pos, plate) in plates {
                if plate.property("powered") == Some("true") {
                    queue.cancel(pos);
                    queue.schedule(pos, plate.id().0, HOLD);
                } else {
                    let down = blocks.with_properties(plate.id(), [("powered", "true")])?;
                    pressed.push((pos, plate.id().0, down.0));
                }
            }
        }
        if pressed.is_empty() {
            return Ok(());
        }
        let noises: Vec<_> = pressed
            .iter()
            .filter_map(|&(at, old, new)| Noise::switched(blocks, at, [old, new], None))
            .collect();
        match self.edit_blocks_if(pressed).await {
            // Somebody changed the block meanwhile. The next check decides.
            Err(error) if error.is::<BulkEditConflict>() => Ok(()),
            result => {
                result?;
                self.make_noise(&noises)
            }
        }
    }
}
