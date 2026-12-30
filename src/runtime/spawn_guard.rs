//! The area around the spawn point where only operators build.

use super::*;

/// Where a player may not change blocks.
#[derive(Clone, Copy)]
pub(super) struct Forbidden {
    border: border::Border,
    spawn: Option<Area>,
}

#[derive(Clone, Copy)]
struct Area {
    center: [i32; 2],
    radius: i32,
}

impl Area {
    fn covers(self, [x, _, z]: [i32; 3]) -> bool {
        let far = |a: i32, b: i32| a.abs_diff(b);
        far(x, self.center[0]).max(far(z, self.center[1])) <= self.radius.unsigned_abs()
    }
}

impl Forbidden {
    pub(super) fn covers(&self, at: [i32; 3]) -> bool {
        !self.border.contains(at) || self.spawn.is_some_and(|area| area.covers(at))
    }
}

impl State {
    /// As in the original, nothing is protected until the server has operators.
    fn spawn_area(&self, uuid: Uuid, dimension: Dimension) -> Option<Area> {
        let radius = self.memory.spawn_area.load(Ordering::Relaxed);
        if radius == 0 || dimension != Dimension::Overworld {
            return None;
        }
        {
            let operators = self.operators.lock().ok()?;
            if operators.entries().len() == 0 || operators.is_operator(uuid) {
                return None;
            }
        }
        let [x, _, z] = self.world.as_ref()?.spawn().position;
        Some(Area {
            center: [x, z],
            radius,
        })
    }

    /// Changes the size of the area now and for the next start.
    pub(super) fn set_spawn_area(&self, radius: i32) -> Result<()> {
        if !(0..=30_000_000).contains(&radius) {
            return Err("The spawn radius must be from 0 to 30000000".into());
        }
        {
            let access = self.access.lock().map_err(|_| "Access lock poisoned")?;
            let path = access.directory().join("server.properties");
            crate::config::set_property(&path, "spawn-protection", &radius.to_string())?;
        }
        self.memory.spawn_area.store(radius, Ordering::Relaxed);
        Ok(())
    }

    pub(super) fn forbidden(&self, uuid: Uuid, world: &World) -> Forbidden {
        Forbidden {
            border: world.border(),
            spawn: self.spawn_area(uuid, world.dimension),
        }
    }

    /// Whether the player may not touch what stands or hangs in this box.
    pub(super) fn guards(
        &self,
        uuid: Uuid,
        dimension: Dimension,
        room: &zerqon_blocks::Aabb,
    ) -> Result<bool> {
        let world = self.world_in(dimension).ok_or("World unavailable")?;
        let forbidden = self.forbidden(uuid, world);
        let [low, high] = [room.min.map(|v| v + 1e-7), room.max.map(|v| v - 1e-7)]
            .map(|corner| corner.map(|axis| axis.floor() as i32));
        Ok(
            (low[0]..=high[0])
                .any(|x| (low[2]..=high[2]).any(|z| forbidden.covers([x, low[1], z]))),
        )
    }

    /// Whether the spawn protects this block from the player, who is told so.
    pub(crate) fn spawn_protects(
        &self,
        uuid: Uuid,
        dimension: Dimension,
        block: zerqon_inventory::BlockPosition,
    ) -> Result<bool> {
        let at = [block.x, block.y, block.z];
        let area = self.spawn_area(uuid, dimension);
        if !area.is_some_and(|area| area.covers(at)) {
            return Ok(false);
        }
        let text = serde_json::json!({
            "translate": "build.spawn_protection",
            "with": [format!("{}, {}, {}", block.x, block.y, block.z)],
            "color": "red",
        });
        let packet = crate::rich_text::system_chat(&text, true)?;
        self.players.send_to(uuid, packet.into())?;
        Ok(true)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_area_is_a_square_that_includes_its_edge() {
        let area = Area {
            center: [100, -20],
            radius: 16,
        };
        assert!(area.covers([116, 0, -36]) && area.covers([84, 300, -4]));
        assert!(!area.covers([117, 64, -20]) && !area.covers([100, 64, -37]));
        assert!(!area.covers([i32::MIN, 0, i32::MAX]));
    }
}
