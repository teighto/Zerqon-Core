//! Minecarts on rails and beside them.
use super::*;

/// The two ends of a rail, as steps from its cell.
type Ends = [[i32; 3]; 2];

fn ends(shape: &str) -> Option<Ends> {
    const NORTH: [i32; 3] = [0, 0, -1];
    const SOUTH: [i32; 3] = [0, 0, 1];
    const WEST: [i32; 3] = [-1, 0, 0];
    const EAST: [i32; 3] = [1, 0, 0];
    let low = |[x, _, z]: [i32; 3]| [x, -1, z];
    Some(match shape {
        "north_south" => [NORTH, SOUTH],
        "east_west" => [WEST, EAST],
        "ascending_east" => [low(WEST), EAST],
        "ascending_west" => [WEST, low(EAST)],
        "ascending_north" => [NORTH, low(SOUTH)],
        "ascending_south" => [low(NORTH), SOUTH],
        "south_east" => [SOUTH, EAST],
        "south_west" => [SOUTH, WEST],
        "north_west" => [NORTH, WEST],
        "north_east" => [NORTH, EAST],
        _ => return None,
    })
}

/// The place on the track that is nearest to a point.
fn on_track(ground: &Ground, position: [f64; 3]) -> Option<[f64; 3]> {
    let [x, _, z] = position;
    let cell = ground.rail_cell(position);
    let ends = ends(ground.rail(cell)?.property("shape")?)?;
    let start = [0, 1, 2].map(|axis| {
        let middle = if axis == 1 { 0.0625 } else { 0.5 };
        f64::from(cell[axis]) + middle + f64::from(ends[0][axis]) * 0.5
    });
    let along = [0, 1, 2].map(|axis| f64::from(ends[1][axis] - ends[0][axis]) * 0.5);
    let along = [along[0], along[1] * 2.0, along[2]];
    let part = if along[0] == 0.0 {
        z - f64::from(cell[2])
    } else if along[2] == 0.0 {
        x - f64::from(cell[0])
    } else {
        ((x - start[0]) * along[0] + (z - start[2]) * along[2]) * 2.0
    };
    let mut place = [0, 1, 2].map(|axis| start[axis] + along[axis] * part);
    if along[1] < 0.0 {
        place[1] += 1.0;
    } else if along[1] > 0.0 {
        place[1] += 0.5;
    }
    Some(place)
}

fn length([x, z]: [f64; 2]) -> f64 {
    (x * x + z * z).sqrt()
}

fn wrap(degrees: f32) -> f32 {
    (degrees + 180.0).rem_euclid(360.0) - 180.0
}

impl Vehicle {
    fn flat(&self) -> [f64; 2] {
        [self.velocity[0], self.velocity[2]]
    }

    fn add(&mut self, x: f64, z: f64) {
        self.velocity[0] += x;
        self.velocity[2] += z;
    }

    /// Moves as far as the blocks allow. Returns false where they are unknown.
    pub(super) fn shift(
        &mut self,
        ground: &Ground,
        by: [f64; 3],
        scratch: &mut Vec<Aabb>,
    ) -> Result<bool> {
        let bounds = self.bounds();
        // A long fall must not get faster and faster without end.
        let by = by.map(|step| step.clamp(-10.0, 10.0));
        self.velocity = self.velocity.map(|speed| speed.clamp(-FASTEST, FASTEST));
        if !ground.collect(bounds, by, scratch) {
            return Ok(false);
        }
        // A cart may stand partly in blocks, as it does on a slope beside a
        // wall. Those do not hold it.
        scratch.retain(|shape| {
            !(0..3).all(|axis| {
                bounds.min[axis] < shape.max[axis] - 1e-7
                    && bounds.max[axis] > shape.min[axis] + 1e-7
            })
        });
        let moved = zerqon_entities::clip_motion(bounds, by, scratch)?;
        for (place, step) in self.position.iter_mut().zip(moved) {
            *place += step;
        }
        for axis in [0, 2] {
            self.position[axis] = self.position[axis].clamp(-29_999_999.0, 29_999_999.0);
        }
        let stopped: [bool; 3] = std::array::from_fn(|axis| (moved[axis] - by[axis]).abs() > 1e-7);
        self.on_ground = stopped[1] && by[1] < 0.0;
        self.blocked = stopped[0] || stopped[2];
        for (speed, stopped) in self.velocity.iter_mut().zip(stopped) {
            if stopped {
                *speed = 0.0;
            }
        }
        let [x, y, z] = self.position.map(|v| v.floor() as i32);
        let slow = |at| {
            ground.block(at).is_some_and(|state| {
                matches!(state.key(), "minecraft:soul_sand" | "minecraft:honey_block")
            })
        };
        if ground.rail([x, y, z]).is_none() && (slow([x, y, z]) || slow([x, y - 1, z])) {
            self.velocity[0] *= f64::from(0.4_f32);
            self.velocity[2] *= f64::from(0.4_f32);
        }
        Ok(true)
    }

    fn top_speed(&self, wet: bool) -> f64 {
        let speed = if wet { 0.2 } else { 0.4 };
        match (self.kind.body(), wet) {
            (Body::FurnaceCart, true) => speed * 0.75,
            (Body::FurnaceCart, false) => speed * 0.5,
            _ => speed,
        }
    }

    pub(super) fn roll(
        &mut self,
        ground: &Ground,
        steering: Steering,
        ridden: bool,
        event: &mut Event,
        scratch: &mut Vec<Aabb>,
    ) -> Result<bool> {
        let before = self.clone();
        let wet = ground.wet(self.bounds());
        self.blocked = false;
        self.velocity[1] -= if wet { 0.005 } else { 0.04 };
        let cell = ground.rail_cell(self.position);
        let rail = ground.rail(cell);
        self.on_rail = rail.is_some();
        let moved = match rail.and_then(|rail| Some((rail, ends(rail.property("shape")?)?))) {
            Some((rail, ends)) => {
                let on = rail.property("powered") == Some("true");
                let powered = (rail.key() == "minecraft:powered_rail").then_some(on);
                let shape = rail.property("shape").unwrap_or_default();
                let track = Track {
                    cell,
                    ends,
                    shape,
                    powered,
                    wet,
                };
                let moved = self.follow(ground, &track, steering, ridden, scratch)?;
                if moved && rail.key() == "minecraft:activator_rail" {
                    self.activate(on, event);
                }
                moved
            }
            None => self.leave_track(ground, wet, scratch)?,
        };
        if !moved {
            *self = before;
            return Ok(false);
        }
        let drop = before.position[1] - self.position[1];
        self.fallen = if self.on_rail || self.on_ground {
            0.0
        } else {
            self.fallen + drop.max(0.0)
        };
        self.pitch = 0.0;
        let [dx, dz] = [0, 2].map(|axis| before.position[axis] - self.position[axis]);
        if dx * dx + dz * dz > 0.001 {
            self.yaw = dz.atan2(dx).to_degrees() as f32;
            if self.flipped {
                self.yaw += 180.0;
            }
        }
        if !(-170.0..170.0).contains(&wrap(self.yaw - before.yaw)) {
            self.yaw += 180.0;
            self.flipped = !self.flipped;
        }
        self.yaw %= 360.0;
        match self.kind.body() {
            Body::FurnaceCart => {
                self.fuel = (self.fuel - 1).max(0);
                if self.fuel == 0 {
                    self.push = [0.0; 2];
                }
            }
            Body::TntCart => {
                let speed = length(self.flat());
                if self.fuse > 0 {
                    self.fuse -= 1;
                } else if self.fuse == 0 {
                    event.explosion = Some(self.power(speed));
                }
                if self.blocked && self.rushing() {
                    event.explosion = Some(self.power(speed));
                }
                if self.on_ground && before.fallen >= 3.0 {
                    event.explosion = Some(self.power(before.fallen / 10.0));
                }
            }
            _ => {}
        }
        Ok(true)
    }

    fn activate(&mut self, on: bool, event: &mut Event) {
        match self.kind.body() {
            Body::Cart if on => {
                event.ejects = true;
                if self.hurt_time == 0 {
                    self.hurt_side = -self.hurt_side;
                    self.hurt_time = 10;
                    self.damage = 50.0;
                }
            }
            Body::HopperCart => self.enabled = !on,
            Body::TntCart if on => event.primed |= self.prime(),
            _ => {}
        }
    }

    fn leave_track(&mut self, ground: &Ground, wet: bool, scratch: &mut Vec<Aabb>) -> Result<bool> {
        let most = self.top_speed(wet);
        for axis in [0, 2] {
            self.velocity[axis] = self.velocity[axis].clamp(-most, most);
        }
        if self.on_ground {
            self.velocity = self.velocity.map(|speed| speed * 0.5);
        }
        if !self.shift(ground, self.velocity, scratch)? {
            return Ok(false);
        }
        if !self.on_ground {
            self.velocity = self.velocity.map(|speed| speed * f64::from(0.95_f32));
        }
        Ok(true)
    }

    fn slow_down(&mut self, wet: bool, ridden: bool) {
        let [mut x, mut z] = self.flat();
        if self.kind.body() == Body::FurnaceCart {
            let [push_x, push_z] = self.push;
            if push_x * push_x + push_z * push_z > 1e-7 {
                let speed = x * x + z * z;
                if push_x * push_x + push_z * push_z > 1e-4 && speed > 0.001 {
                    // The push follows the track, forwards or backwards.
                    let along = (push_x * x + push_z * z).signum() / speed.sqrt();
                    let strength = length(self.push);
                    self.push = [x * along * strength, z * along * strength];
                }
                let keep = if wet { 0.1 } else { 1.0 };
                x = (x * 0.8 + self.push[0]) * keep;
                z = (z * 0.8 + self.push[1]) * keep;
            } else {
                (x, z) = (x * 0.98, z * 0.98);
            }
        }
        let mut keep = if ridden { 0.997 } else { 0.96 };
        if self.kind.hold().is_some() {
            keep = 0.98 + f64::from(15 - self.load) * 0.001;
        }
        if wet {
            keep *= f64::from(0.95_f32);
        }
        self.velocity = [x * keep, 0.0, z * keep];
    }

    fn follow(
        &mut self,
        ground: &Ground,
        track: &Track<'_>,
        steering: Steering,
        ridden: bool,
        scratch: &mut Vec<Aabb>,
    ) -> Result<bool> {
        let &Track {
            cell,
            ends,
            shape,
            powered,
            wet,
        } = track;
        let start = on_track(ground, self.position);
        let slope = if wet { 0.0078125 * 0.2 } else { 0.0078125 };
        let mut height = f64::from(cell[1]);
        let downhill = match shape {
            "ascending_east" => Some([-slope, 0.0]),
            "ascending_west" => Some([slope, 0.0]),
            "ascending_north" => Some([0.0, slope]),
            "ascending_south" => Some([0.0, -slope]),
            _ => None,
        };
        if let Some([x, z]) = downhill {
            self.add(x, z);
            height += 1.0;
        }
        let mut along = [0, 2].map(|axis| f64::from(ends[1][axis] - ends[0][axis]));
        let span = length(along);
        if self.velocity[0] * along[0] + self.velocity[2] * along[1] < 0.0 {
            along = along.map(|step| -step);
        }
        let speed = length(self.flat()).min(2.0);
        self.velocity[0] = speed * along[0] / span;
        self.velocity[2] = speed * along[1] / span;
        let mut brakes = powered == Some(false);
        if steering.push != [0.0; 2] && speed * speed < 0.01 {
            self.add(steering.push[0] * 0.001, steering.push[1] * 0.001);
            brakes = false;
        }
        if brakes {
            let keep = if length(self.flat()) < 0.03 { 0.0 } else { 0.5 };
            self.velocity = [self.velocity[0] * keep, 0.0, self.velocity[2] * keep];
        }
        let edge =
            |end: [i32; 3], axis: usize| f64::from(cell[axis]) + 0.5 + f64::from(end[axis]) * 0.5;
        let from = [edge(ends[0], 0), edge(ends[0], 2)];
        let step = [edge(ends[1], 0) - from[0], edge(ends[1], 2) - from[1]];
        let part = if step[0] == 0.0 {
            self.position[2] - f64::from(cell[2])
        } else if step[1] == 0.0 {
            self.position[0] - f64::from(cell[0])
        } else {
            ((self.position[0] - from[0]) * step[0] + (self.position[2] - from[1]) * step[1]) * 2.0
        };
        self.position = [from[0] + step[0] * part, height, from[1] + step[1] * part];
        let ease = if ridden { 0.75 } else { 1.0 };
        let most = self.top_speed(wet);
        let by = [0, 2].map(|axis| (ease * self.velocity[axis]).clamp(-most, most));
        if !self.shift(ground, [by[0], 0.0, by[1]], scratch)? {
            return Ok(false);
        }
        let place = [0, 2].map(|axis| self.position[axis].floor() as i32 - cell[axis]);
        if let Some(end) = ends
            .iter()
            .find(|end| end[1] != 0 && place == [end[0], end[2]])
        {
            self.position[1] += f64::from(end[1]);
        }
        self.slow_down(wet, ridden);
        if let (Some(old), Some(new)) = (start, on_track(ground, self.position)) {
            let gain = (old[1] - new[1]) * 0.05;
            let speed = length(self.flat());
            if speed > 0.0 {
                let factor = (speed + gain) / speed;
                self.velocity[0] *= factor;
                self.velocity[2] *= factor;
            }
            self.position[1] = new[1];
        }
        let place = [0, 2].map(|axis| self.position[axis].floor() as i32 - cell[axis]);
        if place != [0, 0] {
            let speed = length(self.flat());
            self.velocity[0] = speed * f64::from(place[0]);
            self.velocity[2] = speed * f64::from(place[1]);
        }
        if powered == Some(true) {
            let speed = length(self.flat());
            if speed > 0.01 {
                let [x, z] = self.flat();
                self.add(x / speed * 0.06, z / speed * 0.06);
            } else {
                let wall = |x: i32, z: i32| {
                    ground
                        .block([cell[0] + x, cell[1], cell[2] + z])
                        .is_some_and(|state| state.conducts_redstone())
                };
                // A block at the end of the track pushes the cart away.
                match shape {
                    "east_west" if wall(-1, 0) => self.velocity[0] = 0.02,
                    "east_west" if wall(1, 0) => self.velocity[0] = -0.02,
                    "north_south" if wall(0, -1) => self.velocity[2] = 0.02,
                    "north_south" if wall(0, 1) => self.velocity[2] = -0.02,
                    _ => {}
                }
            }
        }
        Ok(true)
    }

    /// Two carts that touch share their speed, others are pushed apart. `apart`
    /// leads from this cart to the other one.
    pub(crate) fn bump(&mut self, other: &mut Self) {
        let Some([x, z]) = self.shove(other.position) else {
            return;
        };
        let way = [
            other.position[0] - self.position[0],
            other.position[2] - self.position[2],
        ];
        let far = length(way).max(1e-9);
        let (sin, cos) = f64::from(self.yaw).to_radians().sin_cos();
        if ((way[0] * cos + way[1] * sin) / far).abs() < f64::from(0.8_f32) {
            return;
        }
        let (mine, theirs) = (self.flat(), other.flat());
        let engine = |cart: &Self| cart.kind.body() == Body::FurnaceCart;
        let scale = |cart: &mut Self, by: f64| {
            cart.velocity[0] *= by;
            cart.velocity[2] *= by;
        };
        if engine(other) && !engine(self) {
            scale(self, 0.2);
            self.add(theirs[0] - x, theirs[1] - z);
            scale(other, 0.95);
        } else if engine(self) && !engine(other) {
            scale(other, 0.2);
            other.add(mine[0] + x, mine[1] + z);
            scale(self, 0.95);
        } else {
            let half = [0, 1].map(|axis| (mine[axis] + theirs[axis]) / 2.0);
            scale(self, 0.2);
            self.add(half[0] - x, half[1] - z);
            scale(other, 0.2);
            other.add(half[0] + x, half[1] + z);
        }
    }

    /// The push between this and something that touches it.
    fn shove(&self, other: [f64; 3]) -> Option<[f64; 2]> {
        let way = [other[0] - self.position[0], other[2] - self.position[2]];
        let square = way[0] * way[0] + way[1] * way[1];
        if square < f64::from(1.0e-4_f32) {
            return None;
        }
        let far = square.sqrt();
        let strength = (1.0 / far).min(1.0) * f64::from(0.1_f32) * 0.5;
        Some(way.map(|step| step / far * strength))
    }

    /// Somebody walks into it.
    pub(crate) fn nudge(&mut self, by: [f64; 3]) {
        if self.kind.boat() {
            return self.nudge_boat(by);
        }
        if let Some([x, z]) = self.shove(by) {
            self.add(-x, -z);
        }
    }
}

struct Track<'a> {
    cell: [i32; 3],
    ends: Ends,
    shape: &'a str,
    /// Only powered rails have this.
    powered: Option<bool>,
    wet: bool,
}
