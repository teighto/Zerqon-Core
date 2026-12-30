//! Players in minecarts and boats. The vehicle owns the seat; here is only who
//! sits, what the client asks for and where that puts the player.
use super::*;

/// Where the client of a player at the oars has the boat.
pub(crate) type Course = ([f64; 3], [f32; 2]);

#[derive(Clone, Copy, Debug, PartialEq)]
pub(super) struct Ride {
    vehicle: i32,
    course: Option<Course>,
    paddles: [bool; 2],
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) enum Riding {
    Here {
        /// The keys, as the client sends them.
        keys: u8,
        yaw: f32,
        course: Option<Course>,
        paddles: [bool; 2],
    },
    /// The player died, was moved elsewhere or got up in some other way.
    Left,
    /// The player left the server.
    Gone,
}

/// The key that lets a passenger get off.
pub(crate) const SNEAK: u8 = 32;

/// The way that the keys push, in the plane of the world.
pub(crate) fn push(keys: u8, yaw: f32) -> [f64; 2] {
    let axis = |more: u8, less: u8| {
        f64::from(i8::from(keys & more != 0)) - f64::from(i8::from(keys & less != 0))
    };
    let (left, ahead) = (axis(4, 8), axis(1, 2));
    let size = left.hypot(ahead);
    if size < 1e-3 {
        return [0.0; 2];
    }
    let (left, ahead) = (left / size, ahead / size);
    let (sin, cos) = f64::from(yaw).to_radians().sin_cos();
    [left * cos - ahead * sin, ahead * cos + left * sin]
}

impl WorldPlayers {
    /// Seats a player. Returns false if the player cannot sit down.
    pub(crate) fn mount(
        &self,
        uuid: Uuid,
        id: i32,
        vehicle: i32,
        at: [f64; 3],
    ) -> Result<bool, PlayerError> {
        let mut inner = self
            .players
            .inner
            .lock()
            .map_err(|_| PlayerError::Unavailable)?;
        let Some(player) = inner.get_mut(&uuid).filter(|player| {
            player.id == id
                && player.present_in(self.dimension)
                && player.sleep.is_none()
                && player.ride.is_none()
                && player.travel.is_none()
        }) else {
            return Ok(false);
        };
        player.ride = Some(Ride {
            vehicle,
            course: None,
            paddles: [false; 2],
        });
        player.position.xyz = at;
        player.falling = false;
        player.gliding = false;
        self.players.tracking_dirty.store(true, Ordering::Relaxed);
        Ok(true)
    }

    pub(crate) fn riding(&self, uuid: Uuid, id: i32, vehicle: i32) -> Result<Riding, PlayerError> {
        let mut inner = self
            .players
            .inner
            .lock()
            .map_err(|_| PlayerError::Unavailable)?;
        let Some(player) = inner
            .get_mut(&uuid)
            .filter(|player| player.id == id && player.active)
        else {
            return Ok(Riding::Gone);
        };
        let present = player.present_in(self.dimension);
        let Some(ride) = player
            .ride
            .as_mut()
            .filter(|ride| present && ride.vehicle == vehicle)
        else {
            if player.ride.is_some_and(|ride| ride.vehicle == vehicle) {
                player.ride = None;
            }
            return Ok(Riding::Left);
        };
        Ok(Riding::Here {
            keys: player.keys,
            yaw: player.position.yaw,
            course: ride.course.take(),
            paddles: ride.paddles,
        })
    }

    /// Moves passengers along with their vehicles.
    pub(crate) fn carry(&self, places: &[(Uuid, i32, [f64; 3], bool)]) -> Result<(), PlayerError> {
        let mut inner = self
            .players
            .inner
            .lock()
            .map_err(|_| PlayerError::Unavailable)?;
        for &(uuid, id, at, boat) in places {
            let Some(player) = inner
                .get_mut(&uuid)
                .filter(|player| player.id == id && player.ride.is_some())
            else {
                continue;
            };
            if player.position.xyz != at {
                player.count_ride(at, boat);
                player.position.xyz = at;
                self.players.tracking_dirty.store(true, Ordering::Relaxed);
            }
        }
        Ok(())
    }

    /// The player gets off and stays in place until the next teleport.
    pub(crate) fn alight(&self, uuid: Uuid, id: i32) -> Result<(), PlayerError> {
        let mut inner = self
            .players
            .inner
            .lock()
            .map_err(|_| PlayerError::Unavailable)?;
        if let Some(player) = inner.get_mut(&uuid).filter(|player| player.id == id) {
            player.ride = None;
        }
        Ok(())
    }

    /// Puts a player beside the vehicle, unless the player is gone or already
    /// sits in the next one.
    pub(crate) fn land(&self, uuid: Uuid, id: i32, at: [f64; 3]) -> Result<(), PlayerError> {
        let position = {
            let inner = self
                .players
                .inner
                .lock()
                .map_err(|_| PlayerError::Unavailable)?;
            inner
                .get(&uuid)
                .filter(|player| {
                    player.id == id && player.present_in(self.dimension) && player.ride.is_none()
                })
                .map(|player| player.position)
        };
        if let Some(position) = position {
            let position = Position {
                xyz: at,
                on_ground: false,
                ..position
            };
            self.players.teleport_in(uuid, None, position)?;
        }
        Ok(())
    }
}

impl PlayerHandle {
    /// While the player rides, the position is the server's.
    pub(crate) fn seat(&self) -> Result<Option<Position>, PlayerError> {
        let inner = self
            .players
            .inner
            .lock()
            .map_err(|_| PlayerError::Unavailable)?;
        Ok(inner
            .get(&self.uuid)
            .filter(|player| player.id == self.id && player.ride.is_some())
            .map(|player| player.position))
    }

    fn with_ride(&self, change: impl FnOnce(&mut Ride)) -> Result<(), PlayerError> {
        let mut inner = self
            .players
            .inner
            .lock()
            .map_err(|_| PlayerError::Unavailable)?;
        if let Some(ride) = inner
            .get_mut(&self.uuid)
            .filter(|player| player.id == self.id)
            .and_then(|player| player.ride.as_mut())
        {
            change(ride);
        }
        Ok(())
    }

    pub(crate) fn steer(&self, course: Course) -> Result<(), PlayerError> {
        self.with_ride(|ride| ride.course = Some(course))
    }

    pub(crate) fn paddle(&self, paddles: [bool; 2]) -> Result<(), PlayerError> {
        self.with_ride(|ride| ride.paddles = paddles)
    }
}

#[cfg(test)]
#[test]
fn keys_push_the_way_the_player_looks() {
    let near = |keys, yaw, expected: [f64; 2]| {
        let found = push(keys, yaw);
        assert!(
            (0..2).all(|axis| (found[axis] - expected[axis]).abs() < 1e-6),
            "{keys} {yaw}: {found:?}"
        );
    };
    near(1, 0.0, [0.0, 1.0]);
    near(1, 90.0, [-1.0, 0.0]);
    near(2, 180.0, [0.0, 1.0]);
    near(4, 0.0, [1.0, 0.0]);
    near(1 | 2 | 32, 0.0, [0.0, 0.0]);
    let half = std::f64::consts::FRAC_1_SQRT_2;
    near(1 | 8, 0.0, [-half, half]);
}
