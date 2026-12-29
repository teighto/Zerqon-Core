use super::{BulkEditConflict, State, World};
use crate::Result;
use zerqon_blocks::StateId;

impl State {
    /// Return the state the mining attempt must observe after the hit.
    pub(crate) async fn hit_ore(&self, world: &World, pos: [i32; 3], expected: u32) -> Result<u32> {
        let Some(rules) = &self.blocks else {
            return Ok(expected);
        };
        let state = rules.state(StateId(expected))?;
        if !state.redstone_ore() || state.property("lit") != Some("false") {
            return Ok(expected);
        }
        let lit = rules.with_properties(state.id(), [("lit", "true")])?.0;
        world.edit_blocks_if(vec![(pos, expected, lit)]).await?;
        Ok(lit)
    }

    pub(crate) async fn step_on_ore(&self, world: &World, xyz: [f64; 3]) -> Result<()> {
        let [x, y, z] = xyz.map(|v| v.floor() as i32);
        if (xyz[1] - f64::from(y)).abs() > 1e-5 {
            return Ok(());
        }
        // Never load terrain for a step. The conditional edit below checks a
        // cached observation again under the world writer lock before writing.
        let chunk = world
            .cache
            .lock()
            .map_err(|_| "chunk cache lock poisoned")?
            .get(x.div_euclid(16), z.div_euclid(16));
        let Some(expected) = chunk.and_then(|chunk| {
            chunk.get_block(x.rem_euclid(16) as u8, y - 1, z.rem_euclid(16) as u8)
        }) else {
            return Ok(());
        };
        match self.hit_ore(world, [x, y - 1, z], expected).await {
            Err(error) if error.downcast_ref::<BulkEditConflict>().is_some() => Ok(()),
            result => result.map(|_| ()),
        }
    }
}
