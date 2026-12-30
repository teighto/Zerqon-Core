use crate::{Aabb, BlockKind, Catalog, Direction, Error, Position, State, StateId};
use std::collections::{BTreeMap, VecDeque};

mod growth;
mod nature;
mod vanilla;
pub use nature::{Climate, Outcome, Surroundings, Weather};

pub trait BlockView {
    /// Read a stable snapshot; unavailable chunks must return `None`.
    fn state_at(&self, position: Position) -> Option<StateId>;
}

impl<F: Fn(Position) -> Option<StateId>> BlockView for F {
    fn state_at(&self, position: Position) -> Option<StateId> {
        self(position)
    }
}

#[derive(Debug, Clone, Copy)]
pub struct Bounds {
    pub min: Position,
    pub max: Position,
}

impl Default for Bounds {
    fn default() -> Self {
        Self {
            min: Position::new(-30_000_000, -64, -30_000_000),
            max: Position::new(30_000_000, 319, 30_000_000),
        }
    }
}

pub struct Interaction<'a> {
    pub eye: [f64; 3],
    pub block_range: f64,
    pub creative: bool,
    /// May use command blocks and the other tools of operators.
    pub operator: bool,
    pub bounds: Bounds,
    pub blockers: &'a [Aabb],
}

pub struct Placement<'a> {
    pub clicked: Position,
    pub face: Direction,
    pub local_hit: [f32; 3],
    /// Yaw and pitch of the player in degrees.
    pub look: [f32; 2],
    pub item: u32,
    pub secondary_use: bool,
    pub properties: &'a BTreeMap<String, String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct BlockChange {
    pub position: Position,
    pub expected: StateId,
    pub replacement: StateId,
}

#[derive(Debug)]
pub struct EditPlan {
    target: Option<Position>,
    reads: Vec<(Position, StateId)>,
    changes: Vec<BlockChange>,
}

impl EditPlan {
    pub fn unchanged() -> Self {
        Self {
            target: None,
            reads: Vec::new(),
            changes: Vec::new(),
        }
    }
    /// Every value must still match when the caller commits under world locks.
    pub fn reads(&self) -> &[(Position, StateId)] {
        &self.reads
    }
    /// The cell that takes the item of a placement; other changes follow from it.
    pub fn target(&self) -> Option<Position> {
        self.target
    }

    pub fn changes(&self) -> &[BlockChange] {
        &self.changes
    }
}

#[derive(Debug, thiserror::Error)]
pub enum BuildError {
    #[error("invalid block interaction")]
    Invalid,
    #[error("survival block interactions are not implemented")]
    Survival,
    #[error("block is outside interaction range")]
    OutOfReach,
    #[error("block is outside world bounds")]
    OutOfBounds,
    #[error("required block is not loaded: {0:?}")]
    Missing(Position),
    #[error("block placement is not implemented for this item")]
    UnsupportedItem,
    #[error("block behavior is not implemented at {0:?}")]
    UnsupportedBlock(Position),
    #[error("block interaction is not implemented at {0:?}")]
    Interactive(Position),
    #[error("fluid block updates are not implemented at {0:?}")]
    Fluid(Position),
    #[error("block cannot be replaced at {0:?}")]
    Occupied(Position),
    #[error("placement intersects an entity at {0:?}")]
    Obstructed(Position),
    #[error("held item cannot destroy blocks in creative mode")]
    ToolDenied,
    #[error("block-state component effect is not implemented")]
    UnsupportedProperty,
    #[error(transparent)]
    Data(#[from] Error),
}

impl Catalog {
    pub fn plan_bucket(
        &self,
        view: &impl BlockView,
        interaction: &Interaction<'_>,
        rotation: [f32; 2],
        item: &str,
    ) -> Result<Option<(EditPlan, &'static str)>, BuildError> {
        let empty = item == "minecraft:bucket";
        if !empty && !matches!(item, "minecraft:water_bucket" | "minecraft:lava_bucket") {
            return Ok(None);
        }
        let mut reads = Reads::new(self, view, interaction.bounds);
        let Some((position, previous)) =
            Self::bucket_hit(&mut reads, interaction, rotation, empty)?
        else {
            return Ok(None);
        };
        let state = reads.get(position)?;
        if empty {
            let waterlogged = state.property("waterlogged") == Some("true");
            let filled = match state.key() {
                "minecraft:powder_snow" => "minecraft:powder_snow_bucket",
                "minecraft:lava" => "minecraft:lava_bucket",
                "minecraft:water" => "minecraft:water_bucket",
                _ if waterlogged => "minecraft:water_bucket",
                _ => return Ok(None),
            };
            let replacement = if waterlogged {
                self.with_properties(state.id(), [("waterlogged", "false")])?
            } else {
                self.air()
            };
            reads.set(position, replacement)?;
            return Ok(Some((reads.finish(), filled)));
        }
        let water = item == "minecraft:water_bucket";
        if water && state.property("waterlogged") == Some("false") {
            reads.set(
                position,
                self.with_properties(state.id(), [("waterlogged", "true")])?,
            )?;
        } else {
            let Some(destination) = previous else {
                return Ok(None);
            };
            let target = reads.get(destination)?;
            if !target.is_air() && !matches!(target.key(), "minecraft:water" | "minecraft:lava") {
                return Ok(None);
            }
            let fluid = if water {
                "minecraft:water"
            } else {
                "minecraft:lava"
            };
            if target.key() == fluid && target.property("level") == Some("0") {
                return Ok(None);
            }
            reads.set(destination, self.resolve(fluid, &BTreeMap::new())?)?;
        }
        Ok(Some((reads.finish(), "minecraft:bucket")))
    }

    pub fn mob_bucket_target(
        &self,
        view: &impl BlockView,
        interaction: &Interaction<'_>,
        rotation: [f32; 2],
    ) -> Result<Option<Position>, BuildError> {
        let mut reads = Reads::new(self, view, interaction.bounds);
        let Some((_, Some(destination))) =
            Self::bucket_hit(&mut reads, interaction, rotation, false)?
        else {
            return Ok(None);
        };
        let target = reads.get(destination)?;
        Ok((interaction.bounds.contains(destination)
            && (target.is_air() || matches!(target.key(), "minecraft:water" | "minecraft:lava")))
        .then_some(destination))
    }

    fn bucket_hit<V: BlockView>(
        reads: &mut Reads<'_, V>,
        interaction: &Interaction<'_>,
        rotation: [f32; 2],
        empty: bool,
    ) -> Result<Option<(Position, Option<Position>)>, BuildError> {
        if !rotation.iter().all(|f| f.is_finite()) || !interaction.eye.iter().all(|f| f.is_finite())
        {
            return Err(BuildError::Invalid);
        }
        interaction.validate_target(Position::new(
            interaction.eye[0].floor() as i32,
            interaction.eye[1].floor() as i32,
            interaction.eye[2].floor() as i32,
        ))?;
        let [yaw, pitch] = rotation.map(|v| f64::from(v).to_radians());
        let direction = [
            -yaw.sin() * pitch.cos(),
            -pitch.sin(),
            yaw.cos() * pitch.cos(),
        ];
        let mut cell = interaction.eye.map(|v| v.floor() as i32);
        let step = direction.map(|d| if d > 0.0 { 1 } else { -1 });
        let delta = direction.map(|d| {
            if d.abs() < 1e-12 {
                f64::INFINITY
            } else {
                1.0 / d.abs()
            }
        });
        let mut boundary: [f64; 3] = std::array::from_fn(|axis| {
            if delta[axis].is_infinite() {
                return f64::INFINITY;
            }
            let edge = cell[axis] + i32::from(step[axis] > 0);
            (f64::from(edge) - interaction.eye[axis]) / direction[axis]
        });
        let mut previous = None;
        let range = if interaction.creative { 5.0 } else { 4.5 };
        loop {
            let position = Position::new(cell[0], cell[1], cell[2]);
            let state = reads.get(position)?;
            let source = matches!(state.key(), "minecraft:water" | "minecraft:lava")
                && state.property("level") == Some("0");
            let waterlogged = state.property("waterlogged") == Some("true");
            let solid = !state.is_air()
                && !matches!(state.key(), "minecraft:water" | "minecraft:lava")
                && !state.replaceable();
            if solid || (empty && (source || waterlogged)) {
                return Ok(Some((position, previous)));
            }
            let axis = (0..3)
                .min_by(|&a, &b| boundary[a].total_cmp(&boundary[b]))
                .expect("three axes");
            if boundary[axis] > range {
                return Ok(None);
            }
            boundary[axis] += delta[axis];
            previous = Some(position);
            cell[axis] += step[axis];
        }
    }

    /// How a junction of three rails lies when its power changes.
    pub fn turn_rail(
        &self,
        view: &impl BlockView,
        bounds: Bounds,
        at: Position,
        powered: bool,
    ) -> Result<EditPlan, BuildError> {
        let mut reads = Reads::new(self, view, bounds);
        vanilla::turn_rail(&mut reads, at, powered)?;
        Ok(reads.finish())
    }

    pub fn plan_farm(
        &self,
        view: &impl BlockView,
        interaction: &Interaction<'_>,
        target: Position,
        face: Direction,
        item: &str,
        roll: u32,
    ) -> Result<Option<EditPlan>, BuildError> {
        let hoe = item.ends_with("_hoe");
        if !hoe && item != "minecraft:bone_meal" {
            return Ok(None);
        }
        interaction.validate_target(target)?;
        let mut reads = Reads::new(self, view, interaction.bounds);
        let hit = reads.get(target)?;
        if hoe {
            if face == Direction::Down {
                return Ok(None);
            }
            let replacement = match hit.key() {
                "minecraft:coarse_dirt" => "minecraft:dirt",
                "minecraft:dirt" | "minecraft:grass_block" | "minecraft:dirt_path" => {
                    "minecraft:farmland"
                }
                _ => return Ok(None),
            };
            let above = target
                .relative(Direction::Up)
                .ok_or(BuildError::OutOfBounds)?;
            if !reads.get(above)?.is_air() {
                return Ok(None);
            }
            reads.set(target, self.resolve(replacement, &BTreeMap::new())?)?;
        } else {
            growth::grow(&mut reads, target, true, roll)?;
        }
        let plan = reads.finish();
        if plan.changes().is_empty() {
            return Ok(None);
        }
        self.validate_collision(&plan, interaction.blockers)?;
        Ok(Some(plan))
    }
    pub fn plan_use(
        &self,
        view: &impl BlockView,
        interaction: &Interaction<'_>,
        position: Position,
    ) -> Result<Option<EditPlan>, BuildError> {
        interaction.validate_target(position)?;
        let mut reads = Reads::new(self, view, interaction.bounds);
        let state = reads.get(position)?;
        if state.key() == "minecraft:lever" || state.key().ends_with("_button") {
            let powered = state.property("powered") == Some("true");
            if !powered || state.key() == "minecraft:lever" {
                let value = if powered { "false" } else { "true" };
                reads.set(
                    position,
                    self.with_properties(state.id(), [("powered", value)])?,
                )?;
            }
            return Ok(Some(reads.finish()));
        }
        if state.key() == "minecraft:repeater" {
            let delay = match state.property("delay") {
                Some("1") => "2",
                Some("2") => "3",
                Some("3") => "4",
                _ => "1",
            };
            reads.set(
                position,
                self.with_properties(state.id(), [("delay", delay)])?,
            )?;
            return Ok(Some(reads.finish()));
        }
        if state.key() == "minecraft:comparator" {
            let mode = if state.property("mode") == Some("compare") {
                "subtract"
            } else {
                "compare"
            };
            reads.set(
                position,
                self.with_properties(state.id(), [("mode", mode)])?,
            )?;
            return Ok(Some(reads.finish()));
        }
        if state.key() == "minecraft:redstone_wire" {
            let arms = Direction::HORIZONTAL.map(|d| state.property(d.name()));
            let next = if arms == [Some("none"); 4] {
                Some("side")
            } else if arms.iter().all(|side| *side != Some("none")) {
                Some("none")
            } else {
                None
            };
            if let Some(next) = next {
                let sides = Direction::HORIZONTAL.map(|d| (d.name(), next));
                reads.set(position, self.with_properties(state.id(), sides)?)?;
                return Ok(Some(reads.finish()));
            }
        }
        if state.redstone_ore() {
            reads.set(
                position,
                self.with_properties(state.id(), [("lit", "true")])?,
            )?;
            return Ok(Some(reads.finish()));
        }
        if !hand_openable(state.key()) {
            return Ok(None);
        }
        let open = if state.property("open") == Some("true") {
            "false"
        } else {
            "true"
        };
        reads.set(
            position,
            self.with_properties(state.id(), [("open", open)])?,
        )?;
        if door(state.key()) {
            let other = position
                .relative(if state.property("half") == Some("upper") {
                    Direction::Down
                } else {
                    Direction::Up
                })
                .ok_or(BuildError::OutOfBounds)?;
            let adjacent = reads.get(other)?;
            if adjacent.key() == state.key() {
                reads.set(
                    other,
                    self.with_properties(adjacent.id(), [("open", open)])?,
                )?;
            }
        }
        Ok(Some(reads.finish()))
    }
    pub fn plan_ignite_tnt(
        &self,
        view: &impl BlockView,
        interaction: &Interaction<'_>,
        position: Position,
    ) -> Result<EditPlan, BuildError> {
        interaction.validate_target(position)?;
        let mut reads = Reads::new(self, view, interaction.bounds);
        if reads.get(position)?.key() != "minecraft:tnt" {
            return Err(BuildError::UnsupportedBlock(position));
        }
        reads.set(position, self.air())?;
        vanilla::settle(&mut reads, position)?;
        Ok(reads.finish())
    }

    /// Ignite the clicked block itself or the air on its selected face.
    pub fn plan_ignite(
        &self,
        view: &impl BlockView,
        interaction: &Interaction<'_>,
        clicked: Position,
        face: Direction,
    ) -> Result<EditPlan, BuildError> {
        interaction.validate_target(clicked)?;
        let mut reads = Reads::new(self, view, interaction.bounds);
        let hit = reads.get(clicked)?;
        let key = hit.key();
        if hit.is_air()
            || matches!(
                key,
                "minecraft:water" | "minecraft:lava" | "minecraft:fire" | "minecraft:soul_fire"
            )
        {
            return Ok(EditPlan::unchanged());
        }
        if matches!(
            key,
            "minecraft:campfire"
                | "minecraft:soul_campfire"
                | "minecraft:candle"
                | "minecraft:candle_cake"
        ) || key.ends_with("_candle")
            || key.ends_with("_candle_cake")
        {
            if hit.property("lit") == Some("false") && !hit.has_fluid() {
                reads.set(clicked, self.with_properties(hit.id(), [("lit", "true")])?)?;
            }
            return Ok(reads.finish());
        }
        let target = clicked.relative(face).ok_or(BuildError::OutOfBounds)?;
        if !interaction.bounds.contains(target) {
            return Err(BuildError::OutOfBounds);
        }
        if !reads.get(target)?.is_air() {
            return Ok(EditPlan::unchanged());
        }
        for axis in ["x", "z"] {
            if let Some(interior) = portal_frame(&mut reads, target, axis)? {
                let portal = self
                    .resolve(
                        "minecraft:nether_portal",
                        &BTreeMap::from([("axis".to_owned(), axis.to_owned())]),
                    )
                    .map_err(|_| BuildError::Invalid)?;
                for position in interior {
                    reads.set(position, portal)?;
                }
                return Ok(reads.finish());
            }
        }
        if let Some(fire) = fire_state(&mut reads, target)? {
            reads.set(target, fire)?;
        }
        Ok(reads.finish())
    }

    /// Compute creative edits from server-owned inventory and interaction state.
    /// The caller must validate authorization, actor and inventory changes again before commit.
    pub fn plan_placement(
        &self,
        view: &impl BlockView,
        interaction: &Interaction<'_>,
        request: &Placement<'_>,
    ) -> Result<EditPlan, BuildError> {
        interaction.validate_target(request.clicked)?;
        if request.look.iter().any(|angle| !angle.is_finite())
            || request
                .local_hit
                .iter()
                .any(|value| !value.is_finite() || (f64::from(*value) - 0.5).abs() >= 1.0000001)
            || request.properties.len() > 16
        {
            return Err(BuildError::Invalid);
        }
        let default = self
            .item_block(request.item)?
            .filter(|state| *state != self.air())
            .ok_or(BuildError::UnsupportedItem)?;
        let block = self.state(default)?;
        if floats(block.key()) {
            return Err(BuildError::UnsupportedItem);
        }
        if block.game_master() && !interaction.operator {
            return Err(BuildError::UnsupportedItem);
        }
        let mut reads = Reads::new(self, view, interaction.bounds);
        let clicked = reads.get(request.clicked)?;
        if clicked.takes_click() && !request.secondary_use {
            return Err(BuildError::Interactive(request.clicked));
        }
        if clicked.redstone_ore() && !request.secondary_use {
            reads.set(
                request.clicked,
                self.with_properties(clicked.id(), [("lit", "true")])?,
            )?;
        }
        let hit = [0, 1, 2].map(|axis| f64::from(request.local_hit[axis]));
        let mut ctx = vanilla::Context {
            at: request.clicked,
            replacing: true,
            face: request.face,
            hit,
            look: request.look,
            secondary: request.secondary_use,
            item: request.item,
            roll: scatter(request.clicked),
        };
        if !vanilla::gives_way(clicked, &ctx) {
            ctx.replacing = false;
            ctx.at = request
                .clicked
                .relative(request.face)
                .ok_or(BuildError::OutOfBounds)?;
            let offset = [
                request.clicked.x - ctx.at.x,
                request.clicked.y - ctx.at.y,
                request.clicked.z - ctx.at.z,
            ];
            ctx.hit = [0, 1, 2].map(|axis| hit[axis] + f64::from(offset[axis]));
        }
        if block.key() == "minecraft:scaffolding" {
            let (at, face) =
                vanilla::scaffold_target(&mut reads, &ctx)?.ok_or(BuildError::Occupied(ctx.at))?;
            ctx.replacing |= at != ctx.at;
            ctx.at = at;
            ctx.face = face;
        }
        if !interaction.bounds.contains(ctx.at) {
            return Err(BuildError::OutOfBounds);
        }
        if !vanilla::gives_way(reads.get(ctx.at)?, &ctx) {
            return Err(BuildError::Occupied(ctx.at));
        }
        let placed =
            vanilla::place(&mut reads, &ctx, default)?.ok_or(BuildError::Occupied(ctx.at))?;
        let placed = self.state(placed)?;
        if placed.solid_at(ctx.at, interaction.blockers) {
            return Err(BuildError::Obstructed(ctx.at));
        }
        // The item can carry block properties; those of other blocks mean nothing.
        let mut id = placed.id();
        for (name, value) in request.properties {
            id = self
                .with_properties(id, [(name.as_str(), value.as_str())])
                .unwrap_or(id);
        }
        reads.set(ctx.at, id)?;
        vanilla::after_place(&mut reads, &ctx, id)?;
        vanilla::settle(&mut reads, ctx.at)?;
        Ok(EditPlan {
            target: Some(ctx.at),
            ..reads.finish()
        })
    }

    /// Put a lily pad or frogspawn on the water that the player looks at.
    pub fn plan_float(
        &self,
        view: &impl BlockView,
        interaction: &Interaction<'_>,
        rotation: [f32; 2],
        item: u32,
    ) -> Result<Option<EditPlan>, BuildError> {
        let Some(default) = self.item_block(item)? else {
            return Ok(None);
        };
        if !floats(self.state(default)?.key()) {
            return Ok(None);
        }
        let mut reads = Reads::new(self, view, interaction.bounds);
        let Some((water, _)) = Self::bucket_hit(&mut reads, interaction, rotation, true)? else {
            return Ok(None);
        };
        let at = water
            .relative(Direction::Up)
            .filter(|at| interaction.bounds.contains(*at))
            .ok_or(BuildError::OutOfBounds)?;
        let free = reads.get(at)?;
        if !free.replaceable()
            || !vanilla::survives(&mut reads, at, default)?
            || self.state(default)?.solid_at(at, interaction.blockers)
        {
            return Ok(None);
        }
        reads.set(at, default)?;
        vanilla::settle(&mut reads, at)?;
        Ok(Some(EditPlan {
            target: Some(at),
            ..reads.finish()
        }))
    }

    pub fn plan_break(
        &self,
        view: &impl BlockView,
        interaction: &Interaction<'_>,
        position: Position,
        held_item: Option<u32>,
    ) -> Result<EditPlan, BuildError> {
        self.plan_harvest(view, interaction, position, held_item, false)
    }

    /// Breaks a block. `melts` lets ice turn into water, as it does for a
    /// player without Silk Touch outside the Nether.
    pub fn plan_harvest(
        &self,
        view: &impl BlockView,
        interaction: &Interaction<'_>,
        position: Position,
        held_item: Option<u32>,
        melts: bool,
    ) -> Result<EditPlan, BuildError> {
        interaction.validate_target(position)?;
        if interaction.creative
            && let Some(item) = held_item
        {
            match self.item(item)?.can_destroy_in_creative {
                Some(true) => {}
                Some(false) => return Err(BuildError::ToolDenied),
                None => return Err(BuildError::UnsupportedItem),
            }
        }
        let mut reads = Reads::new(self, view, interaction.bounds);
        let previous = reads.get(position)?;
        if previous.is_air() {
            return Ok(reads.finish());
        }
        if matches!(
            previous.key(),
            "minecraft:water" | "minecraft:lava" | "minecraft:bubble_column"
        ) {
            return Err(BuildError::Fluid(position));
        }
        if previous.game_master() && !interaction.operator {
            return Err(BuildError::UnsupportedBlock(position));
        }
        let eggs = previous
            .property("eggs")
            .and_then(|eggs| eggs.parse::<u8>().ok())
            .filter(|eggs| *eggs > 1 && !interaction.creative);
        let replacement = if let Some(eggs) = eggs {
            // Only one egg of the nest breaks.
            self.with_properties(previous.id(), [("eggs", (eggs - 1).to_string().as_str())])?
        } else if previous.has_fluid()
            || melts
                && previous.key() == "minecraft:ice"
                && position
                    .relative(Direction::Down)
                    .map(|below| reads.get(below))
                    .transpose()?
                    .is_some_and(|below| below.solid() || below.has_fluid())
        {
            self.resolve("minecraft:water", &BTreeMap::new())?
        } else {
            self.air()
        };
        reads.set(position, replacement)?;
        if let Some(face) = previous.redstone_facing()
            && matches!(
                previous.redstone_part(),
                Some(crate::RedstonePart::Piston | crate::RedstonePart::Head)
            )
        {
            let part = if previous.key() == "minecraft:piston_head" {
                face.opposite()
            } else {
                face
            };
            let pos = position.relative(part).ok_or(BuildError::OutOfBounds)?;
            let other = reads.get(pos)?;
            if previous.matches_piston_head(other) || other.matches_piston_head(previous) {
                reads.set(pos, self.air())?;
                vanilla::settle(&mut reads, pos)?;
            }
        }
        vanilla::settle(&mut reads, position)?;
        Ok(reads.finish())
    }

    /// Sets the given blocks after a click on `target` and lets the neighbours
    /// react, as they do to any other edit.
    pub fn plan_set(
        &self,
        view: &impl BlockView,
        interaction: &Interaction<'_>,
        target: Position,
        changes: &[(Position, StateId)],
    ) -> Result<EditPlan, BuildError> {
        interaction.validate_target(target)?;
        let mut reads = Reads::new(self, view, interaction.bounds);
        reads.get(target)?;
        for &(position, state) in changes {
            reads.set(position, state)?;
        }
        for &(position, _) in changes {
            vanilla::settle(&mut reads, position)?;
        }
        Ok(reads.finish())
    }

    /// Whether a block has what it needs around it to stay where it is.
    pub fn stands(&self, view: &impl BlockView, at: Position) -> Result<bool, BuildError> {
        let mut reads = Reads::new(self, view, Bounds::default());
        let state = reads.get(at)?.id();
        vanilla::survives(&mut reads, at, state)
    }

    /// Everything that an explosion changes besides fire: the broken blocks
    /// themselves and the neighbours that lose their support or their shape.
    pub fn plan_blast(
        &self,
        view: &impl BlockView,
        broken: &std::collections::BTreeSet<Position>,
    ) -> Result<EditPlan, BuildError> {
        let mut reads = Reads::new(self, view, Bounds::default());
        reads.limit = MAX_BLAST_READS;
        for &position in broken {
            reads.set(position, self.air())?;
        }
        for &position in broken {
            vanilla::settle(&mut reads, position)?;
        }
        Ok(reads.finish())
    }

    /// What everything around changed blocks turns into. With `adapt` these
    /// blocks first take the shape that their own neighbours ask for.
    pub fn plan_settle(
        &self,
        view: &impl BlockView,
        bounds: Bounds,
        changed: &[Position],
        adapt: bool,
    ) -> Result<EditPlan, BuildError> {
        let mut reads = Reads::new(self, view, bounds);
        reads.limit = MAX_BLAST_READS;
        if adapt {
            for &position in changed {
                vanilla::adapt(&mut reads, position)?;
            }
        }
        for &position in changed {
            vanilla::settle(&mut reads, position)?;
        }
        Ok(reads.finish())
    }

    pub fn stair_state(
        &self,
        view: &impl BlockView,
        position: Position,
        state: StateId,
    ) -> Result<StateId, BuildError> {
        let bounds = Bounds {
            min: Position::new(-30_000_000, -2048, -30_000_000),
            max: Position::new(30_000_000, 2047, 30_000_000),
        };
        if !bounds.contains(position) {
            return Err(BuildError::OutOfBounds);
        }
        let mut reads = Reads::new(self, view, bounds);
        stairs(&mut reads, position, state)
    }

    pub fn snowy_neighbor_state(
        &self,
        state: StateId,
        direction: Direction,
        neighbor: StateId,
    ) -> Result<StateId, Error> {
        if self.state(state)?.kind() != BlockKind::SnowyGround {
            return Err(Error::Properties);
        }
        let neighbor = self.state(neighbor)?;
        if direction != Direction::Up {
            return Ok(state);
        }
        self.with_properties(
            state,
            [(
                "snowy",
                if neighbor.snow_cover() {
                    "true"
                } else {
                    "false"
                },
            )],
        )
    }

    fn validate_collision(&self, plan: &EditPlan, blockers: &[Aabb]) -> Result<(), BuildError> {
        for change in plan.changes() {
            let replacement = self.state(change.replacement)?.collision()?;
            // Removing powder snow never adds a collider. Its old shape is
            // entity-dependent and cannot be queried as a static box.
            if replacement.is_empty() || self.state(change.expected)?.collision()? == replacement {
                continue;
            }
            for shape in replacement {
                let bounds = shape.translated(change.position);
                if blockers.iter().any(|blocker| bounds.intersects(*blocker)) {
                    return Err(BuildError::Obstructed(change.position));
                }
            }
        }
        Ok(())
    }
}

impl Bounds {
    fn valid(self) -> bool {
        self.min.x >= -30_000_000
            && self.max.x <= 30_000_000
            && self.min.z >= -30_000_000
            && self.max.z <= 30_000_000
            && self.min.y >= -2048
            && self.max.y <= 2047
            && self.min.x <= self.max.x
            && self.min.y <= self.max.y
            && self.min.z <= self.max.z
    }

    fn contains(self, position: Position) -> bool {
        (self.min.x..=self.max.x).contains(&position.x)
            && (self.min.y..=self.max.y).contains(&position.y)
            && (self.min.z..=self.max.z).contains(&position.z)
    }
}

impl Interaction<'_> {
    fn validate_target(&self, target: Position) -> Result<(), BuildError> {
        if !self.bounds.valid()
            || !self.block_range.is_finite()
            || !(0.0..=64.0).contains(&self.block_range)
            || self
                .eye
                .iter()
                .any(|value| !value.is_finite() || value.abs() > 30_000_064.0)
            || self.blockers.len() > 1024
            || self.blockers.iter().any(|bounds| !bounds.valid())
        {
            return Err(BuildError::Invalid);
        }
        if !self.bounds.contains(target) {
            return Err(BuildError::OutOfBounds);
        }
        let min = [
            f64::from(target.x),
            f64::from(target.y),
            f64::from(target.z),
        ];
        let distance: f64 = (0..3)
            .map(|axis| {
                let delta = self.eye[axis] - self.eye[axis].clamp(min[axis], min[axis] + 1.0);
                delta * delta
            })
            .sum();
        if distance >= (self.block_range + 1.0).powi(2) {
            return Err(BuildError::OutOfReach);
        }
        Ok(())
    }
}

const MAX_READS: usize = 8192;
const MAX_BLAST_READS: usize = 262_144;

struct Reads<'a, V> {
    catalog: &'a Catalog,
    view: &'a V,
    bounds: Bounds,
    original: BTreeMap<Position, StateId>,
    changes: BTreeMap<Position, StateId>,
    /// How many blocks one plan may look at.
    limit: usize,
}

impl<'a, V: BlockView> Reads<'a, V> {
    fn new(catalog: &'a Catalog, view: &'a V, bounds: Bounds) -> Self {
        Self {
            catalog,
            view,
            bounds,
            original: BTreeMap::new(),
            changes: BTreeMap::new(),
            limit: MAX_READS,
        }
    }

    fn get(&mut self, position: Position) -> Result<State<'a>, BuildError> {
        if position.x.unsigned_abs() > 30_000_000 || position.z.unsigned_abs() > 30_000_000 {
            return Err(BuildError::OutOfBounds);
        }
        if position.y < self.bounds.min.y || position.y > self.bounds.max.y {
            return Ok(self.catalog.state(self.catalog.air())?);
        }
        let value = if let Some(state) = self
            .changes
            .get(&position)
            .or_else(|| self.original.get(&position))
        {
            *state
        } else {
            if self.original.len() >= self.limit {
                return Err(BuildError::Invalid);
            }
            let value = self
                .view
                .state_at(position)
                .ok_or(BuildError::Missing(position))?;
            self.original.insert(position, value);
            value
        };
        Ok(self.catalog.state(value)?)
    }

    fn set(&mut self, position: Position, state: StateId) -> Result<(), BuildError> {
        if !self.bounds.contains(position) {
            return Err(BuildError::OutOfBounds);
        }
        self.get(position)?;
        self.changes.insert(position, state);
        Ok(())
    }

    fn finish(self) -> EditPlan {
        let changes = self
            .changes
            .into_iter()
            .filter_map(|(position, replacement)| {
                let expected = *self.original.get(&position)?;
                (expected != replacement).then_some(BlockChange {
                    position,
                    expected,
                    replacement,
                })
            })
            .collect();
        EditPlan {
            target: None,
            reads: self.original.into_iter().collect(),
            changes,
        }
    }
}

/// Lily pads and frogspawn go to the water in sight, not to the clicked face.
fn floats(key: &str) -> bool {
    matches!(key, "minecraft:lily_pad" | "minecraft:frogspawn")
}

/// A steady number for a cell, for the choices that vanilla leaves to chance.
fn scatter(at: Position) -> u32 {
    let mixed = (at.x as u32)
        .wrapping_mul(0x9e37_79b1)
        .wrapping_add((at.y as u32).wrapping_mul(0x85eb_ca77))
        .wrapping_add((at.z as u32).wrapping_mul(0xc2b2_ae3d));
    mixed ^ (mixed >> 15)
}

fn door(key: &str) -> bool {
    key.ends_with("_door")
}
fn hand_openable(key: &str) -> bool {
    (door(key) || key.ends_with("_trapdoor") || key.ends_with("_fence_gate"))
        && !matches!(key, "minecraft:iron_door" | "minecraft:iron_trapdoor")
}
fn supports_snow(state: State<'_>) -> bool {
    !state.tagged("cannot_support_snow_layer")
        && (state.tagged("support_override_snow_layer")
            || (state.key() == "minecraft:snow" && state.property("layers") == Some("8"))
            || state.covers_top())
}

impl State<'_> {
    pub fn supports_circuit(self, face: Direction, component: State<'_>) -> bool {
        match component.key() {
            "minecraft:redstone_wire" => self.sturdy(face) || self.key() == "minecraft:hopper",
            "minecraft:redstone_torch" => self.sturdy_center(face),
            _ if matches!(
                component.redstone_part(),
                Some(crate::RedstonePart::Plate | crate::RedstonePart::Weighted)
            ) =>
            {
                self.sturdy(face) || self.sturdy_center(face)
            }
            _ => self.sturdy(face),
        }
    }

    /// Whether the block itself answers a click before an item is placed.
    fn takes_click(self) -> bool {
        self.interactive()
            && !hand_openable(self.key())
            && !self.redstone_ore()
            && !["_fence", "_candle", "_sign", "candle_cake"]
                .iter()
                .any(|end| self.key().ends_with(end))
            && !matches!(
                self.key(),
                "minecraft:redstone_wire"
                    | "minecraft:iron_door"
                    | "minecraft:iron_trapdoor"
                    | "minecraft:tnt"
                    | "minecraft:pumpkin"
                    | "minecraft:candle"
                    | "minecraft:cauldron"
                    | "minecraft:water_cauldron"
                    | "minecraft:lava_cauldron"
                    | "minecraft:powder_snow_cauldron"
                    | "minecraft:campfire"
                    | "minecraft:soul_campfire"
                    | "minecraft:composter"
                    | "minecraft:jukebox"
                    | "minecraft:lectern"
                    | "minecraft:bee_nest"
                    | "minecraft:beehive"
                    | "minecraft:vault"
                    | "minecraft:light"
                    | "minecraft:cave_vines"
                    | "minecraft:cave_vines_plant"
                    | "minecraft:sweet_berry_bush"
            )
    }

    /// Whether a body stands where this block would be solid.
    fn solid_at(self, at: Position, blockers: &[Aabb]) -> bool {
        let shapes = self.collision().unwrap_or(&[]);
        shapes.iter().any(|shape| {
            let bounds = shape.translated(at);
            blockers.iter().any(|blocker| bounds.intersects(*blocker))
        })
    }
}

const PORTAL_MAX: i32 = 21;

/// What a piston does to every state, two bits each, from `PushFacts.java`.
const PUSH_FACTS: &[u8] = include_bytes!("../assets/push-26.3.bin");
const _: () = assert!(PUSH_FACTS.len() == crate::LIGHT.len().div_ceil(4));

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PistonReaction {
    /// Moves both ways.
    Moves,
    /// Can be pushed but neither pulled nor glued.
    Pushed,
    /// Breaks when something is pushed into it.
    Breaks,
    /// Stops the piston.
    Stops,
}

impl State<'_> {
    pub fn piston_reaction(self) -> PistonReaction {
        let id = self.id().0 as usize;
        match (PUSH_FACTS[id / 4] >> (2 * (id % 4))) & 3 {
            0 => PistonReaction::Moves,
            1 => PistonReaction::Pushed,
            2 => PistonReaction::Breaks,
            _ => PistonReaction::Stops,
        }
    }
}

// Two bits per 26.3 state, exported by tools/block-data/generate-fire.py.
const FIRE_FACTS: &[u8] = include_bytes!("../assets/fire-26.3.bin");
const _: () = assert!(FIRE_FACTS.len() == crate::LIGHT.len().div_ceil(4));

fn fire_flags(state: State<'_>) -> u8 {
    let id = state.id().0 as usize;
    (FIRE_FACTS[id / 4] >> (2 * (id % 4))) & 3
}

fn fire_state<V: BlockView>(
    reads: &mut Reads<'_, V>,
    position: Position,
) -> Result<Option<StateId>, BuildError> {
    const STURDY_TOP: u8 = 1;
    const FLAMMABLE: u8 = 2;
    let below = reads.get(
        position
            .relative(Direction::Down)
            .ok_or(BuildError::OutOfBounds)?,
    )?;
    if matches!(below.key(), "minecraft:soul_sand" | "minecraft:soul_soil") {
        return Ok(Some(
            reads
                .catalog
                .resolve("minecraft:soul_fire", &BTreeMap::new())?,
        ));
    }
    let mut properties = BTreeMap::new();
    if fire_flags(below) & (STURDY_TOP | FLAMMABLE) == 0 {
        for direction in Direction::HORIZONTAL.into_iter().chain([Direction::Up]) {
            let neighbor = position
                .relative(direction)
                .ok_or(BuildError::OutOfBounds)?;
            if fire_flags(reads.get(neighbor)?) & FLAMMABLE != 0 {
                properties.insert(direction.name().into(), "true".into());
            }
        }
        if properties.is_empty() {
            return Ok(None);
        }
    }
    if let Some(age) = reads.get(position)?.property("age") {
        properties.insert("age".into(), age.into());
    }
    Ok(Some(reads.catalog.resolve("minecraft:fire", &properties)?))
}

/// Interior of a complete obsidian frame around `start`, or `None`.
fn portal_frame<V: BlockView>(
    reads: &mut Reads<'_, V>,
    start: Position,
    axis: &str,
) -> Result<Option<Vec<Position>>, BuildError> {
    let (back, forward) = if axis == "x" {
        (Direction::West, Direction::East)
    } else {
        (Direction::North, Direction::South)
    };
    let obsidian = |state: State<'_>| state.key() == "minecraft:obsidian";
    let open = |state: State<'_>| {
        state.is_air() || matches!(state.key(), "minecraft:fire" | "minecraft:soul_fire")
    };
    let mut bottom = start;
    for _ in 0..PORTAL_MAX {
        let below = bottom
            .relative(Direction::Down)
            .ok_or(BuildError::OutOfBounds)?;
        let state = reads.get(below)?;
        if obsidian(state) {
            break;
        }
        if !open(state) {
            return Ok(None);
        }
        bottom = below;
    }
    if !obsidian(
        reads.get(
            bottom
                .relative(Direction::Down)
                .ok_or(BuildError::OutOfBounds)?,
        )?,
    ) {
        return Ok(None);
    }
    let mut left = bottom;
    for _ in 0..PORTAL_MAX {
        let next = left.relative(back).ok_or(BuildError::OutOfBounds)?;
        let state = reads.get(next)?;
        if obsidian(state) {
            break;
        }
        if !open(state) {
            return Ok(None);
        }
        left = next;
    }
    if !obsidian(reads.get(left.relative(back).ok_or(BuildError::OutOfBounds)?)?) {
        return Ok(None);
    }
    let mut width = 0;
    let mut cursor = left;
    loop {
        let state = reads.get(cursor)?;
        if obsidian(state) {
            break;
        }
        if !open(state) || width >= PORTAL_MAX {
            return Ok(None);
        }
        if !obsidian(
            reads.get(
                cursor
                    .relative(Direction::Down)
                    .ok_or(BuildError::OutOfBounds)?,
            )?,
        ) {
            return Ok(None);
        }
        width += 1;
        cursor = cursor.relative(forward).ok_or(BuildError::OutOfBounds)?;
    }
    if width < 2 {
        return Ok(None);
    }
    let mut height = 0;
    let mut row = left;
    loop {
        let left_side = reads.get(row.relative(back).ok_or(BuildError::OutOfBounds)?)?;
        let first = reads.get(row)?;
        if obsidian(first) {
            break;
        }
        if !obsidian(left_side) || height >= PORTAL_MAX {
            return Ok(None);
        }
        let mut column = row;
        for _ in 0..width {
            if !open(reads.get(column)?) {
                return Ok(None);
            }
            column = column.relative(forward).ok_or(BuildError::OutOfBounds)?;
        }
        if !obsidian(reads.get(column)?) {
            return Ok(None);
        }
        height += 1;
        row = row.relative(Direction::Up).ok_or(BuildError::OutOfBounds)?;
    }
    if height < 3 {
        return Ok(None);
    }
    let mut column = row;
    for _ in 0..width {
        if !obsidian(reads.get(column)?) {
            return Ok(None);
        }
        column = column.relative(forward).ok_or(BuildError::OutOfBounds)?;
    }
    let mut interior = Vec::with_capacity((width * height) as usize);
    let mut row = left;
    for _ in 0..height {
        let mut column = row;
        for _ in 0..width {
            interior.push(column);
            column = column.relative(forward).ok_or(BuildError::OutOfBounds)?;
        }
        row = row.relative(Direction::Up).ok_or(BuildError::OutOfBounds)?;
    }
    if !interior.contains(&start) {
        return Ok(None);
    }
    Ok(Some(interior))
}

fn pane(key: &str) -> bool {
    key.ends_with("_pane") || key.ends_with("_bars")
}

impl State<'_> {
    /// Whether a fence or a pane reaches out to the block on this side.
    pub fn joins(self, neighbor: State<'_>, direction: Direction) -> bool {
        let same = if pane(self.key()) {
            pane(neighbor.key()) || neighbor.key().ends_with("_wall")
        } else {
            neighbor.key().ends_with("_fence")
                && (neighbor.key() == "minecraft:nether_brick_fence")
                    == (self.key() == "minecraft:nether_brick_fence")
        };
        let gate = !pane(self.key())
            && neighbor.key().ends_with("_fence_gate")
            && neighbor
                .property("facing")
                .and_then(Direction::parse)
                .is_some_and(|facing| facing.axis() != direction.axis());
        same || gate || (!vanilla::never_joins(neighbor) && neighbor.sturdy(direction.opposite()))
    }
}

fn fence_state<V: BlockView>(
    reads: &mut Reads<'_, V>,
    position: Position,
    id: StateId,
) -> Result<StateId, BuildError> {
    let state = reads.catalog.state(id)?;
    let mut properties = Vec::with_capacity(4);
    for direction in Direction::ALL
        .into_iter()
        .filter(|direction| direction.horizontal())
    {
        let neighbor = reads.get(
            position
                .relative(direction)
                .ok_or(BuildError::OutOfBounds)?,
        )?;
        let connected = state.joins(neighbor, direction);
        properties.push((direction.name(), if connected { "true" } else { "false" }));
    }
    Ok(reads.catalog.with_properties(id, properties)?)
}

fn stairs<V: BlockView>(
    reads: &mut Reads<'_, V>,
    position: Position,
    id: StateId,
) -> Result<StateId, BuildError> {
    let state = reads.catalog.state(id)?;
    if !state.stair_like() {
        return Err(BuildError::UnsupportedBlock(position));
    }
    let facing = state
        .property("facing")
        .and_then(Direction::parse)
        .filter(|direction| direction.horizontal())
        .ok_or(Error::Properties)?;
    let half = state.property("half").ok_or(Error::Properties)?;
    for (front, direction) in [(true, facing), (false, facing.opposite())] {
        let neighbor = reads.get(
            position
                .relative(direction)
                .ok_or(BuildError::OutOfBounds)?,
        )?;
        if !neighbor.stair_like() || neighbor.property("half") != Some(half) {
            continue;
        }
        let other = neighbor
            .property("facing")
            .and_then(Direction::parse)
            .ok_or(Error::Properties)?;
        if other.axis() == facing.axis() {
            continue;
        }
        let side = if front { other.opposite() } else { other };
        let blocker = reads.get(position.relative(side).ok_or(BuildError::OutOfBounds)?)?;
        if blocker.stair_like()
            && blocker.property("facing") == Some(facing.name())
            && blocker.property("half") == Some(half)
        {
            continue;
        }
        let left = Some(other) == facing.counter_clockwise();
        let shape = match (front, left) {
            (true, true) => "outer_left",
            (true, false) => "outer_right",
            (false, true) => "inner_left",
            (false, false) => "inner_right",
        };
        return Ok(reads.catalog.with_properties(id, [("shape", shape)])?);
    }
    Ok(reads.catalog.with_properties(id, [("shape", "straight")])?)
}

#[cfg(test)]
mod ignition_tests {
    use super::*;

    #[test]
    fn survival_ignition_preserves_adjacent_tnt_and_checks_reach_and_target() {
        let catalog = Catalog::embedded().unwrap();
        let target = Position::new(0, 64, 0);
        let tnt = catalog.resolve("minecraft:tnt", &BTreeMap::new()).unwrap();
        let neighbor = Position::new(1, 64, 0);
        let view = |position| {
            Some(if position == target || position == neighbor {
                tnt
            } else {
                catalog.air()
            })
        };
        let mut interaction = Interaction {
            eye: [0.5, 65.62, 2.5],
            block_range: 5.0,
            creative: false,
            operator: false,
            bounds: Bounds::default(),
            blockers: &[],
        };
        let plan = catalog
            .plan_ignite_tnt(&view, &interaction, target)
            .unwrap();
        assert_eq!(
            plan.changes(),
            &[BlockChange {
                position: target,
                expected: tnt,
                replacement: catalog.air()
            }]
        );
        assert!(plan.reads().contains(&(neighbor, tnt)));
        assert!(
            catalog
                .plan_break(&view, &interaction, target, None)
                .is_ok()
        );
        assert!(matches!(
            catalog.plan_ignite_tnt(&view, &interaction, Position::new(0, 65, 0)),
            Err(BuildError::UnsupportedBlock(_))
        ));
        interaction.eye[0] = 64.0;
        assert!(matches!(
            catalog.plan_ignite_tnt(&view, &interaction, target),
            Err(BuildError::OutOfReach)
        ));
        assert!(matches!(
            catalog.plan_ignite_tnt(&view, &interaction, Position::new(0, 320, 0)),
            Err(BuildError::OutOfBounds)
        ));
        interaction.eye[0] = 0.5;
        interaction.creative = true;
        for key in [
            "minecraft:sand",
            "minecraft:red_sand",
            "minecraft:gravel",
            "minecraft:redstone_wire",
            "minecraft:oak_leaves",
            "minecraft:spruce_leaves",
            "minecraft:chest",
            "minecraft:barrel",
        ] {
            let natural = catalog.resolve(key, &BTreeMap::new()).unwrap();
            let natural_view = |position| {
                Some(if position == target {
                    natural
                } else if position == neighbor {
                    tnt
                } else {
                    catalog.air()
                })
            };
            let plan = catalog
                .plan_break(&natural_view, &interaction, target, None)
                .unwrap();
            assert_eq!(
                plan.changes(),
                &[BlockChange {
                    position: target,
                    expected: natural,
                    replacement: catalog.air()
                }],
                "{key}"
            );
            let stone = catalog
                .resolve("minecraft:stone", &BTreeMap::new())
                .unwrap();
            let adjacent_view = |position| {
                Some(if position == target {
                    stone
                } else if position == neighbor {
                    natural
                } else {
                    catalog.air()
                })
            };
            assert!(
                catalog
                    .plan_break(&adjacent_view, &interaction, target, None)
                    .is_ok(),
                "stone adjacent to {key}"
            );
        }
        for key in ["minecraft:water", "minecraft:command_block"] {
            let protected = catalog.resolve(key, &BTreeMap::new()).unwrap();
            let protected_view = |position| {
                Some(if position == target {
                    protected
                } else {
                    catalog.air()
                })
            };
            assert!(
                catalog
                    .plan_break(&protected_view, &interaction, target, None)
                    .is_err(),
                "{key}"
            );
        }
    }
}
