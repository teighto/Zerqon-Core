//! Eyes of ender, which show the way to a stronghold.
use super::*;

/// An eye does not live longer.
const LIFE: u16 = 80;

/// Where an eye flies when it knows where the stronghold is.
pub(super) fn signal(from: Point, to: Point) -> Point {
    let way = [to[0] - from[0], to[2] - from[2]];
    let far = way[0].hypot(way[1]);
    if far > 12.0 {
        [
            from[0] + way[0] / far * 12.0,
            from[1] + 8.0,
            from[2] + way[1] / far * 12.0,
        ]
    } else {
        to
    }
}

/// The next motion of an eye that is already at `at`.
fn steer(velocity: Point, at: Point, target: Point) -> Point {
    let way = [target[0] - at[0], target[2] - at[2]];
    let far = way[0].hypot(way[1]);
    let flat = velocity[0].hypot(velocity[2]);
    let (mut speed, mut up) = (flat + 0.0025 * (far - flat), velocity[1]);
    if far < 1.0 {
        speed *= 0.8;
        up *= 0.8;
    }
    let wish = if at[1] - velocity[1] < target[1] {
        1.0
    } else {
        -1.0
    };
    let share = if far > 1.0e-9 { speed / far } else { 0.0 };
    [way[0] * share, up + (wish - up) * 0.015, way[1] * share]
}

impl Flight {
    pub(super) fn seek(&mut self, state: &State, hits: &mut Vec<Impact>) -> Result<bool> {
        let next = std::array::from_fn(|axis| self.position[axis] + self.velocity[axis]);
        self.velocity = steer(self.velocity, next, self.target);
        self.position = next;
        if self.age > LIFE {
            hits.push(Impact::new(self));
            return Ok(false);
        }
        // Clients do not know where it flies.
        let motion = Bytes::from(entity_packets::entity_motion(self.id, self.velocity)?);
        let mut packets = vec![motion];
        if self.age.is_multiple_of(4) {
            let place = entity_packets::try_position_sync(self.id, next, 0.0, 0.0, false)?;
            packets.push(place.into());
        }
        let batches = self.viewers.iter();
        let batches = batches.map(|&(uuid, id)| (uuid, id, packets.clone()));
        let dimension = Some(self.origin.dimension);
        state
            .players
            .dispatch_batches_in(dimension, batches.collect())?;
        Ok(true)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_eye_rises_towards_a_far_stronghold() {
        let start = [0.5, 64.9, 0.5];
        let target = signal(start, [1600.0, 0.0, -1200.0]);
        assert!((target[0] - 10.1).abs() < 0.01 && (target[2] + 6.7).abs() < 0.01);
        let (mut at, mut velocity) = (start, [0.0; 3]);
        for _ in 0..LIFE {
            at = std::array::from_fn(|axis| at[axis] + velocity[axis]);
            velocity = steer(velocity, at, target);
        }
        assert!((at[0] - target[0]).hypot(at[2] - target[2]) < 4.0, "{at:?}");
        assert!((70.0..80.0).contains(&at[1]), "{at:?}");
        // Above the stronghold it goes down.
        assert_eq!(signal(start, [4.0, 0.0, 4.0]), [4.0, 0.0, 4.0]);
    }
}
