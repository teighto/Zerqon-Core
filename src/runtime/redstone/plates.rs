//! Pressure plates and detector rails under players, mobs, items and carts.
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

/// Whether a cart rests on the rail in this cell.
fn rests(cart: &Aabb, pos: Pos) -> bool {
    let low = pos.map(f64::from);
    let high = [low[0] + 0.8, low[1] + 0.8, low[2] + 0.8];
    let low = [low[0] + 0.2, low[1], low[2] + 0.2];
    (0..3).all(|axis| cart.min[axis] < high[axis] && cart.max[axis] > low[axis])
}

/// What an entity on a plate is.
#[derive(Clone, Copy, PartialEq)]
enum Weight {
    Living,
    Dead,
    /// With the strength that comparators read from its cargo.
    Cart(Option<u8>),
}

fn stone(plate: &str) -> bool {
    matches!(
        plate,
        "minecraft:stone_pressure_plate" | "minecraft:polished_blackstone_pressure_plate"
    )
}

impl World {
    pub(super) async fn press_plates(&self, state: &State, blocks: &Catalog) -> Result<()> {
        let mut bodies: Vec<(Aabb, Weight)> = self
            .players
            .living_positions()?
            .into_iter()
            .map(|[x, y, z]| Aabb {
                min: [x - 0.3, y, z - 0.3],
                max: [x + 0.3, y + 1.8, z + 0.3],
            })
            .map(|body| (body, Weight::Living))
            .collect();
        if let Some(mobs) = state.mobs_in(self.dimension) {
            let mobs = mobs.living_bounds()?.into_iter();
            bodies.extend(mobs.map(|body| (body, Weight::Living)));
        }
        if let Some(drops) = state.drops_in(self.dimension) {
            let (vehicles, items) = drops.weights().await;
            bodies.extend(vehicles.into_iter().map(|(body, cart, load)| {
                let weight = if cart {
                    Weight::Cart(load)
                } else {
                    Weight::Dead
                };
                (body, weight)
            }));
            bodies.extend(items.into_iter().map(|body| (body, Weight::Dead)));
        }
        let mut plates = BTreeMap::new();
        let mut loads = HashMap::new();
        {
            let mut cache = self.cache.lock().map_err(|_| "chunk cache poisoned")?;
            for (body, weight) in &bodies {
                let y = body.min[1].floor() as i32;
                let [west, north] = [0, 2].map(|axis| body.min[axis].floor() as i32);
                let [east, south] = [0, 2].map(|axis| body.max[axis].floor() as i32);
                for x in west..=east {
                    for z in north..=south {
                        let pos = [x, y, z];
                        let (cx, cz) = column(pos);
                        let Some(plate) = cache
                            .get(cx, cz)
                            .and_then(|chunk| block(&chunk, pos))
                            .and_then(|id| blocks.state(StateId(id)).ok())
                        else {
                            continue;
                        };
                        let pressed = match (plate.redstone_part(), weight) {
                            (Some(Part::Detector), Weight::Cart(load)) => {
                                let rests = rests(body, pos);
                                if let Some(load) = load.filter(|_| rests) {
                                    loads.insert(pos, load);
                                }
                                rests
                            }
                            (Some(Part::Plate), weight) => {
                                (*weight == Weight::Living || !stone(plate.key()))
                                    && presses(body, pos)
                            }
                            (Some(Part::Weighted), _) => presses(body, pos),
                            _ => false,
                        };
                        if pressed {
                            plates.entry(pos).or_insert((plate, 0_u32)).1 += 1;
                        }
                    }
                }
            }
        }
        self.weigh_carts(loads)?;
        let mut pressed = Vec::new();
        {
            let mut queue = self
                .redstone
                .pending
                .lock()
                .map_err(|_| "redstone queue poisoned")?;
            for (pos, (plate, count)) in plates {
                let down = if plate.redstone_part() == Some(Part::Weighted) {
                    let most = if plate.key().contains("heavy") {
                        150
                    } else {
                        15
                    };
                    let power = (count.min(most) * 15).div_ceil(most).to_string();
                    blocks.with_properties(plate.id(), [("power", power.as_str())])?
                } else {
                    blocks.with_properties(plate.id(), [("powered", "true")])?
                };
                if down == plate.id() {
                    queue.cancel(pos);
                    queue.schedule(pos, plate.id().0, HOLD);
                } else {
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

    /// Remembers how full the carts on detector rails are, and wakes the
    /// comparators beside those that changed.
    fn weigh_carts(&self, loads: HashMap<Pos, u8>) -> Result<()> {
        let mut carts = self.redstone.carts.lock().map_err(|_| "carts poisoned")?;
        if *carts == loads {
            return Ok(());
        }
        let changed: BTreeSet<_> = carts
            .keys()
            .chain(loads.keys())
            .filter(|pos| carts.get(*pos) != loads.get(*pos))
            .copied()
            .collect();
        *carts = loads;
        drop(carts);
        let mut queue = self
            .redstone
            .pending
            .lock()
            .map_err(|_| "redstone queue poisoned")?;
        for pos in changed {
            for side in Direction::HORIZONTAL {
                let near = step(pos, side);
                queue.push(near);
                queue.push(step(near, side));
            }
        }
        Ok(())
    }
}
