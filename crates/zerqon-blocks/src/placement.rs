use crate::{Aabb, BlockKind, Catalog, Direction, Error, Position, State, StateId};
use std::collections::{BTreeMap, BTreeSet, VecDeque};

mod growth;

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
    pub bounds: Bounds,
    pub blockers: &'a [Aabb],
}

pub struct Placement<'a> {
    pub clicked: Position,
    pub face: Direction,
    pub local_hit: [f32; 3],
    pub facing: Direction,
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
    reads: Vec<(Position, StateId)>,
    changes: Vec<BlockChange>,
}

impl EditPlan {
    pub fn unchanged() -> Self {
        Self {
            reads: Vec::new(),
            changes: Vec::new(),
        }
    }
    /// Every value must still match when the caller commits under world locks.
    pub fn reads(&self) -> &[(Position, StateId)] {
        &self.reads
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
        if !hoe && !Self::farm_item(item) {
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
        } else if item == "minecraft:bone_meal" {
            growth::grow(&mut reads, target, true, roll)?;
        } else {
            let plant = if hit.replaceable() {
                target
            } else {
                target.relative(face).ok_or(BuildError::OutOfBounds)?
            };
            if !interaction.bounds.contains(plant) {
                return Err(BuildError::OutOfBounds);
            }
            growth::plant(&mut reads, plant, item)?;
        }
        let plan = reads.finish();
        if plan.changes().is_empty() {
            return Ok(None);
        }
        self.validate_collision(&plan,interaction.blockers)?;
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
        update_neighbors_inner(&mut reads, position, true)?;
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
        if !request.facing.horizontal()
            || request
                .local_hit
                .iter()
                .any(|value| !value.is_finite() || (f64::from(*value) - 0.5).abs() >= 1.0000001)
            || request.properties.len() > 16
        {
            return Err(BuildError::Invalid);
        }
        let item = self.item(request.item)?;
        let powder_snow = item.key == "minecraft:powder_snow_bucket";
        let default = self
            .item_block(request.item)?
            .filter(|state| {
                item.ordinary_block_item
                    || powder_snow
                    || self.state(*state).is_ok_and(|state| {
                        door(state.key()) || torch(state.key()) || state.key().ends_with("_bed")
                    })
            })
            .ok_or(BuildError::UnsupportedItem)?;
        let kind = self.state(default)?.kind();
        if kind == BlockKind::Unsupported && !powder_snow {
            placing_supported(self.state(default)?, request.clicked)?;
        }
        let mut reads = Reads::new(self, view, interaction.bounds);
        let clicked = reads.get(request.clicked)?;
        if powder_snow && clicked.is_air() {
            return Err(BuildError::Invalid);
        }
        // The clicked block can be a dynamic shape or a fluid-bearing
        // support. Only the actual destination needs replacement checks.
        if clicked.interactive()
            && !request.secondary_use
            && !hand_openable(clicked.key())
            && !clicked.redstone_ore()
            && clicked.key() != "minecraft:redstone_wire"
            && !clicked.key().ends_with("_fence")
            && stack_property(clicked.key()).is_none()
            && !matches!(
                clicked.key(),
                "minecraft:iron_door"
                    | "minecraft:iron_trapdoor"
                    | "minecraft:tnt"
                    | "minecraft:pumpkin"
            )
        {
            return Err(BuildError::Interactive(request.clicked));
        }
        if clicked.redstone_ore() && !request.secondary_use {
            reads.set(
                request.clicked,
                self.with_properties(clicked.id(), [("lit", "true")])?,
            )?;
        }
        let target = if can_replace(clicked, request, true)? {
            request.clicked
        } else {
            request
                .clicked
                .relative(request.face)
                .ok_or(BuildError::OutOfBounds)?
        };
        if !interaction.bounds.contains(target) {
            return Err(BuildError::OutOfBounds);
        }
        let previous = reads.get(target)?;
        let water = previous.has_fluid() && previous.key() != "minecraft:lava";
        if previous.has_fluid()
            && (torch(self.state(default)?.key())
                || matches!(
                    self.state(default)?.redstone_part(),
                    Some(
                        crate::RedstonePart::Wire
                            | crate::RedstonePart::Repeater
                            | crate::RedstonePart::Lever
                            | crate::RedstonePart::Button
                    )
                ))
        {
            return Err(BuildError::Occupied(target));
        }
        if !can_replace(previous, request, target == request.clicked)? {
            return Err(BuildError::Occupied(target));
        }
        clear_other_half(&mut reads, previous, target)?;
        if powder_snow {
            if !request.properties.is_empty()
                || previous.has_block_entity()
                || previous.game_master()
            {
                return Err(BuildError::Invalid);
            }
            // Powder snow is a SolidBucketItem. Its collision depends on the
            // entity (e.g. leather boots), so placement has no solid hitbox.
            reads.set(target, default)?;
            update_neighbors_inner(&mut reads, target, false)?;
            return Ok(reads.finish());
        }
        // Replaceable grass, fire and similar states need no placement
        // implementation of their own. Never reject a valid target just
        // because its previous block has a special placement class.
        let block_key = self.state(default)?.key();
        if block_key.ends_with("_bed") {
            let head = target
                .relative(request.facing)
                .ok_or(BuildError::OutOfBounds)?;
            let other = reads.get(head)?;
            if !other.replaceable() || other.has_block_entity() || other.game_master() {
                return Err(BuildError::Occupied(head));
            }
            clear_other_half(&mut reads, other, head)?;
            let foot = self.with_properties(
                default,
                [
                    ("part", "foot"),
                    ("facing", request.facing.name()),
                    ("occupied", "false"),
                ],
            )?;
            reads.set(target, foot)?;
            reads.set(head, self.with_properties(foot, [("part", "head")])?)?;
            let plan = reads.finish();
            self.validate_collision(&plan, interaction.blockers)?;
            return Ok(plan);
        }
        if container(block_key) {
            let facing = if block_key == "minecraft:hopper" {
                if request.face.horizontal() {
                    request.face.opposite()
                } else {
                    Direction::Down
                }
            } else if let Some(value) = request.properties.get("facing") {
                Direction::ALL
                    .into_iter()
                    .find(|direction| direction.name() == value)
                    .ok_or(BuildError::UnsupportedProperty)?
            } else {
                request.facing.opposite()
            };
            let mut replacement = self.with_properties(default, [("facing", facing.name())])?;
            if chest(block_key) {
                replacement = self.with_properties(
                    replacement,
                    [
                        ("type", "single"),
                        ("waterlogged", if water { "true" } else { "false" }),
                    ],
                )?;
                if !request.secondary_use {
                    let ccw = facing.counter_clockwise().ok_or(BuildError::Invalid)?;
                    for (side, kind, other_kind) in
                        [(ccw.opposite(), "left", "right"), (ccw, "right", "left")]
                    {
                        let at = target.relative(side).ok_or(BuildError::OutOfBounds)?;
                        let neighbor = reads.get(at)?;
                        if neighbor.key() == block_key
                            && neighbor.property("type") == Some("single")
                            && neighbor.property("facing") == Some(facing.name())
                        {
                            replacement = self.with_properties(replacement, [("type", kind)])?;
                            reads.set(
                                at,
                                self.with_properties(neighbor.id(), [("type", other_kind)])?,
                            )?;
                            break;
                        }
                    }
                }
            }
            if request.properties.keys().any(|key| key != "facing") {
                return Err(BuildError::UnsupportedProperty);
            }
            reads.set(target, replacement)?;
            update_neighbors_inner(&mut reads, target, true)?;
            let plan = reads.finish();
            self.validate_collision(&plan, interaction.blockers)?;
            return Ok(plan);
        }
        if door(self.state(default)?.key()) {
            let upper = target
                .relative(Direction::Up)
                .ok_or(BuildError::OutOfBounds)?;
            if !interaction.bounds.contains(upper) {
                return Err(BuildError::OutOfBounds);
            }
            let above = reads.get(upper)?;
            if !above.replaceable() || above.has_block_entity() || above.game_master() {
                return Err(BuildError::Occupied(upper));
            }
            clear_other_half(&mut reads, above, upper)?;
            let support = reads.get(
                target
                    .relative(Direction::Down)
                    .ok_or(BuildError::OutOfBounds)?,
            )?;
            if fire_flags(support) & 1 == 0 {
                return Err(BuildError::UnsupportedBlock(target));
            }
            let left = request
                .facing
                .counter_clockwise()
                .ok_or(BuildError::Invalid)?;
            let right = left.opposite();
            let lp = target.relative(left).ok_or(BuildError::OutOfBounds)?;
            let rp = target.relative(right).ok_or(BuildError::OutOfBounds)?;
            let l = reads.get(lp)?;
            let r = reads.get(rp)?;
            let lu = reads.get(lp.relative(Direction::Up).ok_or(BuildError::OutOfBounds)?)?;
            let ru = reads.get(rp.relative(Direction::Up).ok_or(BuildError::OutOfBounds)?)?;
            let balance = i32::from(full_cube(r)) + i32::from(full_cube(ru))
                - i32::from(full_cube(l))
                - i32::from(full_cube(lu));
            let ld = door(l.key()) && l.property("half") == Some("lower");
            let rd = door(r.key()) && r.property("half") == Some("lower");
            let x = f64::from(request.clicked.x - target.x) + f64::from(request.local_hit[0]);
            let z = f64::from(request.clicked.z - target.z) + f64::from(request.local_hit[2]);
            let right_hinge = if (ld && !rd) || balance > 0 {
                true
            } else if (rd && !ld) || balance < 0 {
                false
            } else {
                match request.facing {
                    Direction::West => z < 0.5,
                    Direction::East => z > 0.5,
                    Direction::North => x > 0.5,
                    Direction::South => x < 0.5,
                    _ => false,
                }
            };
            let lower = self.with_properties(
                default,
                [
                    ("facing", request.facing.name()),
                    ("hinge", if right_hinge { "right" } else { "left" }),
                    ("half", "lower"),
                    ("open", "false"),
                    ("powered", "false"),
                ],
            )?;
            reads.set(target, lower)?;
            reads.set(upper, self.with_properties(lower, [("half", "upper")])?)?;
            let plan = reads.finish();
            self.validate_collision(&plan, interaction.blockers)?;
            return Ok(plan);
        }
        if torch(block_key) {
            let face =
                attachment_face(&mut reads, target, request, |face| face != Direction::Down)?;
            let replacement = if face.horizontal() {
                self.resolve(
                    &block_key.replace("torch", "wall_torch"),
                    &BTreeMap::from([("facing".into(), face.name().into())]),
                )?
            } else {
                default
            };
            reads.set(target, replacement)?;
            update_neighbors_inner(&mut reads, target, false)?;
            return Ok(reads.finish());
        }
        let top = request.face == Direction::Down
            || (request.face.horizontal()
                && f64::from(request.clicked.y) + f64::from(request.local_hit[1])
                    - f64::from(target.y)
                    > 0.5);
        let mut replacement = match kind {
            BlockKind::Unsupported if self.state(default)?.key() == "minecraft:snow" => {
                let below = target
                    .relative(Direction::Down)
                    .ok_or(BuildError::OutOfBounds)?;
                if !supports_snow(reads.get(below)?) {
                    return Err(BuildError::Occupied(target));
                }
                if !interaction.creative && request.properties.contains_key("layers") {
                    return Err(BuildError::UnsupportedProperty);
                }
                if previous.key() == "minecraft:snow" {
                    let layers = snow_layers(previous)? + 1;
                    self.with_properties(default, [("layers", layers.to_string().as_str())])?
                } else {
                    default
                }
            }
            BlockKind::Simple | BlockKind::Unsupported => default,
            BlockKind::Pillar => self.with_properties(default, [("axis", request.face.axis())])?,
            BlockKind::Slab => {
                let slab_type = if previous.key() == self.state(default)?.key() {
                    "double"
                } else if top {
                    "top"
                } else {
                    "bottom"
                };
                self.with_properties(default, [("type", slab_type), ("waterlogged", "false")])?
            }
            BlockKind::Stairs => self.with_properties(
                default,
                [
                    ("facing", request.facing.name()),
                    ("half", if top { "top" } else { "bottom" }),
                    ("waterlogged", "false"),
                ],
            )?,
            BlockKind::SnowyGround => {
                let above = reads.get(
                    target
                        .relative(Direction::Up)
                        .ok_or(BuildError::OutOfBounds)?,
                )?;
                self.snowy_neighbor_state(default, Direction::Up, above.id())?
            }
        };
        let key = self.state(default)?.key();
        if matches!(key, "minecraft:redstone_wire" | "minecraft:repeater") {
            let below = target
                .relative(Direction::Down)
                .ok_or(BuildError::OutOfBounds)?;
            if !reads
                .get(below)?
                .supports_circuit(Direction::Up, self.state(default)?)
            {
                return Err(BuildError::Occupied(target));
            }
            replacement = if key == "minecraft:repeater" {
                self.with_properties(default, [("facing", request.facing.opposite().name())])?
            } else {
                self.with_properties(default, Direction::HORIZONTAL.map(|d| (d.name(), "side")))?
            };
        } else if let Some(property) = stack_property(key) {
            if previous.key() == key {
                let count = stack_count(previous, property)? + 1;
                replacement =
                    self.with_properties(previous.id(), [(property, count.to_string().as_str())])?;
            } else {
                let below = target
                    .relative(Direction::Down)
                    .ok_or(BuildError::OutOfBounds)?;
                let support = reads.get(below)?;
                if property != "eggs"
                    && fire_flags(support) & 1 == 0
                    && !(property == "pickles"
                        && support.collision().is_ok_and(|boxes| !boxes.is_empty()))
                {
                    return Err(BuildError::Occupied(target));
                }
                if self.state(default)?.property("facing").is_some() {
                    replacement = self
                        .with_properties(default, [("facing", request.facing.opposite().name())])?;
                }
            }
        } else if matches!(
            key,
            "minecraft:anvil" | "minecraft:chipped_anvil" | "minecraft:damaged_anvil"
        ) {
            let facing = request
                .facing
                .counter_clockwise()
                .ok_or(BuildError::Invalid)?
                .opposite();
            replacement = self.with_properties(default, [("facing", facing.name())])?;
        } else if matches!(key, "minecraft:stonecutter" | "minecraft:loom")
            || key.ends_with("_glazed_terracotta")
            || matches!(key, "minecraft:carved_pumpkin" | "minecraft:jack_o_lantern")
        {
            replacement =
                self.with_properties(default, [("facing", request.facing.opposite().name())])?;
        } else if key.ends_with("_chain")
            || matches!(key, "minecraft:hay_block" | "minecraft:infested_deepslate")
        {
            replacement = self.with_properties(default, [("axis", request.face.axis())])?;
        } else if key == "minecraft:end_rod" || key.ends_with("lightning_rod") {
            let facing = if key == "minecraft:end_rod"
                && clicked.key() == key
                && clicked.property("facing") == Some(request.face.name())
            {
                request.face.opposite()
            } else {
                request.face
            };
            replacement = self.with_properties(default, [("facing", facing.name())])?;
        } else if key == "minecraft:ladder" {
            let face = attachment_face(&mut reads, target, request, Direction::horizontal)?;
            replacement = self.with_properties(default, [("facing", face.name())])?;
        } else if key.ends_with("lantern") && self.state(default)?.property("hanging").is_some() {
            let face = attachment_face(&mut reads, target, request, |face| !face.horizontal())?;
            let hanging = if face == Direction::Down {
                "true"
            } else {
                "false"
            };
            replacement = self.with_properties(default, [("hanging", hanging)])?;
        } else if key.ends_with("_button")
            || matches!(key, "minecraft:grindstone" | "minecraft:lever")
        {
            let contact = if key == "minecraft:grindstone" {
                request.face
            } else {
                attachment_face(&mut reads, target, request, |_| true)?
            };
            let (face, facing) = match contact {
                Direction::Down => ("ceiling", request.facing),
                Direction::Up => ("floor", request.facing),
                face => ("wall", face),
            };
            replacement =
                self.with_properties(default, [("face", face), ("facing", facing.name())])?;
        } else if key.ends_with("_trapdoor") {
            let facing = if request.face.horizontal() && target != request.clicked {
                request.face
            } else {
                request.facing.opposite()
            };
            replacement = self.with_properties(
                default,
                [
                    ("facing", facing.name()),
                    (
                        "half",
                        if top || (target == request.clicked && request.face.horizontal()) {
                            "top"
                        } else {
                            "bottom"
                        },
                    ),
                    ("open", "false"),
                    ("powered", "false"),
                ],
            )?;
        } else if key.ends_with("_fence_gate") {
            replacement = self.with_properties(
                default,
                [
                    ("facing", request.facing.name()),
                    ("open", "false"),
                    ("powered", "false"),
                ],
            )?;
        }
        if self.state(default)?.redstone_part().is_some()
            && request.properties.keys().any(|key| {
                matches!(
                    key.as_str(),
                    "power" | "powered" | "locked" | "lit" | "extended"
                )
            })
        {
            return Err(BuildError::UnsupportedProperty);
        }
        if request
            .properties
            .iter()
            .any(|(key, value)| key == "shape" || (key == "waterlogged" && value != "false"))
        {
            return Err(BuildError::UnsupportedProperty);
        }
        replacement = self.with_properties(
            replacement,
            request
                .properties
                .iter()
                .map(|(key, value)| (key.as_str(), value.as_str())),
        )?;
        if self.state(replacement)?.kind() == BlockKind::Unsupported {
            placing_supported(self.state(replacement)?, target)?;
        } else {
            mutation_supported(self.state(replacement)?, target)?;
        }
        let component = self.state(replacement)?;
        if let Some(side) = component.redstone_support() {
            let support = target.relative(side).ok_or(BuildError::OutOfBounds)?;
            if !reads
                .get(support)?
                .supports_circuit(side.opposite(), component)
            {
                return Err(BuildError::Occupied(target));
            }
        }
        if self.state(replacement)?.property("waterlogged").is_some() {
            let wet = water && self.state(replacement)?.property("type") != Some("double");
            replacement = self.with_properties(
                replacement,
                [("waterlogged", if wet { "true" } else { "false" })],
            )?;
        }
        reads.set(target, replacement)?;
        if key.ends_with("_fence") || pane(key) {
            replacement = fence_state(&mut reads, target, replacement)?;
            reads.set(target, replacement)?;
        }
        if kind == BlockKind::Stairs {
            replacement = stairs(&mut reads, target, replacement)?;
            reads.set(target, replacement)?;
        }
        update_neighbors_inner(&mut reads, target, true)?;
        let plan = reads.finish();
        self.validate_collision(&plan, interaction.blockers)?;
        Ok(plan)
    }

    pub fn plan_break(
        &self,
        view: &impl BlockView,
        interaction: &Interaction<'_>,
        position: Position,
        held_item: Option<u32>,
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
        breaking_supported(previous, position)?;
        if previous.is_air() {
            return Ok(reads.finish());
        }
        let replacement = if previous.property("waterlogged") == Some("true") {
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
                update_neighbors_inner(&mut reads, pos, true)?;
            }
        }
        if previous.key().ends_with("_bed") {
            let facing = previous
                .property("facing")
                .and_then(Direction::parse)
                .ok_or(BuildError::Invalid)?;
            let is_foot = previous.property("part") == Some("foot");
            let other = position
                .relative(if is_foot { facing } else { facing.opposite() })
                .ok_or(BuildError::OutOfBounds)?;
            let half = reads.get(other)?;
            if half.key() == previous.key()
                && half.property("facing") == previous.property("facing")
                && half.property("part") == Some(if is_foot { "head" } else { "foot" })
            {
                reads.set(other, self.air())?;
            }
        }
        if chest(previous.key()) && previous.property("type") != Some("single") {
            let facing = Direction::ALL
                .into_iter()
                .find(|direction| Some(direction.name()) == previous.property("facing"))
                .ok_or(BuildError::Invalid)?;
            let ccw = facing.counter_clockwise().ok_or(BuildError::Invalid)?;
            let side = if previous.property("type") == Some("left") {
                ccw.opposite()
            } else {
                ccw
            };
            let at = position.relative(side).ok_or(BuildError::OutOfBounds)?;
            let neighbor = reads.get(at)?;
            if neighbor.key() == previous.key()
                && neighbor.property("facing") == previous.property("facing")
            {
                reads.set(
                    at,
                    self.with_properties(neighbor.id(), [("type", "single")])?,
                )?;
            }
        }
        if door(previous.key()) {
            let other = position
                .relative(if previous.property("half") == Some("upper") {
                    Direction::Down
                } else {
                    Direction::Up
                })
                .ok_or(BuildError::OutOfBounds)?;
            if reads.get(other)?.key() == previous.key() {
                reads.set(other, self.air())?;
            }
        }
        update_neighbors_inner(&mut reads, position, true)?;
        let plan = reads.finish();
        self.validate_collision(&plan, interaction.blockers)?;
        Ok(plan)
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

struct Reads<'a, V> {
    catalog: &'a Catalog,
    view: &'a V,
    bounds: Bounds,
    original: BTreeMap<Position, StateId>,
    changes: BTreeMap<Position, StateId>,
}

impl<'a, V: BlockView> Reads<'a, V> {
    fn new(catalog: &'a Catalog, view: &'a V, bounds: Bounds) -> Self {
        Self {
            catalog,
            view,
            bounds,
            original: BTreeMap::new(),
            changes: BTreeMap::new(),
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
            if self.original.len() >= 512 {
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
            reads: self.original.into_iter().collect(),
            changes,
        }
    }
}

fn dry(state: State<'_>, position: Position) -> Result<(), BuildError> {
    if state.has_fluid() && state.property("waterlogged") != Some("true") {
        return Err(BuildError::Fluid(position));
    }
    if state.dynamic_collision() {
        return Err(BuildError::UnsupportedBlock(position));
    }
    Ok(())
}

fn mutation_supported(state: State<'_>, position: Position) -> Result<(), BuildError> {
    dry(state, position)?;
    if !state.is_air()
        && state.key() != "minecraft:snow"
        && (state.kind() == BlockKind::Unsupported
            || state.has_block_entity()
            || state.game_master())
    {
        return Err(BuildError::UnsupportedBlock(position));
    }
    Ok(())
}

fn breaking_supported(state: State<'_>, position: Position) -> Result<(), BuildError> {
    if state.key().ends_with("_bed")
        || state.key() == "minecraft:sweet_berry_bush"
        || state.snow_cover()
        || matches!(state.key(), "minecraft:enchanting_table" | "minecraft:brewing_stand")
    {
        return Ok(());
    }
    if state.property("waterlogged") != Some("true") {
        dry(state, position)?;
    }
    if !state.is_air()
        && ((state.has_block_entity() && !container(state.key()))
            || state.game_master()
            || (state.kind() == BlockKind::Unsupported
                && state.interactive()
                && state.key() != "minecraft:tnt"
                && state.key() != "minecraft:stonecutter"
                && !matches!(
                    state.key(),
                    "minecraft:redstone_wire" | "minecraft:repeater"
                )
                && !state.key().ends_with("_fence")
                && !state.key().ends_with("_button")
                && !matches!(
                    state.key(),
                    "minecraft:anvil"
                        | "minecraft:chipped_anvil"
                        | "minecraft:damaged_anvil"
                        | "minecraft:lever"
                        | "minecraft:grindstone"
                )
                && stack_property(state.key()).is_none()
                && !hand_openable(state.key())
                && !door(state.key())
                && !state.key().ends_with("_trapdoor")
                && !container(state.key())
                && !full_cube(state)))
    {
        return Err(BuildError::UnsupportedBlock(position));
    }
    Ok(())
}

fn door(key: &str) -> bool {
    key.ends_with("_door")
}
fn chest(key: &str) -> bool {
    matches!(key, "minecraft:chest" | "minecraft:trapped_chest")
}
fn container(key: &str) -> bool {
    chest(key)
        || matches!(
            key,
            "minecraft:barrel"
                | "minecraft:hopper"
                | "minecraft:furnace"
                | "minecraft:blast_furnace"
                | "minecraft:smoker"
        )
}
fn torch(key: &str) -> bool {
    matches!(
        key,
        "minecraft:torch"
            | "minecraft:soul_torch"
            | "minecraft:redstone_torch"
            | "minecraft:copper_torch"
    )
}
fn hand_openable(key: &str) -> bool {
    (door(key) || key.ends_with("_trapdoor") || key.ends_with("_fence_gate"))
        && !matches!(key, "minecraft:iron_door" | "minecraft:iron_trapdoor")
}
fn full_cube(state: State<'_>) -> bool {
    state.collision().is_ok_and(|shapes| {
        shapes
            == [Aabb {
                min: [0.0; 3],
                max: [1.0; 3],
            }]
    })
}
fn placing_supported(state: State<'_>, position: Position) -> Result<(), BuildError> {
    if door(state.key())
        || torch(state.key())
        || state.key().ends_with("_trapdoor")
        || state.key().ends_with("_fence_gate")
    {
        return Ok(());
    }
    breaking_supported(state, position)
}

fn snow_layers(state: State<'_>) -> Result<u8, BuildError> {
    state
        .property("layers")
        .and_then(|value| value.parse().ok())
        .filter(|n| (1..=8).contains(n))
        .ok_or(BuildError::Invalid)
}

fn supports_snow(state: State<'_>) -> bool {
    match state.key() {
        "minecraft:ice" | "minecraft:packed_ice" | "minecraft:barrier" => false,
        "minecraft:honey_block" | "minecraft:soul_sand" | "minecraft:mud" => true,
        "minecraft:snow" => state.property("layers") == Some("8"),
        _ => state.collision().is_ok_and(|boxes| {
            boxes.iter().any(|b| {
                b.min[0] <= 0.0
                    && b.min[2] <= 0.0
                    && b.max[0] >= 1.0
                    && b.max[2] >= 1.0
                    && b.max[1] == 1.0
            })
        }),
    }
}

impl State<'_> {
    pub fn supports_circuit(self, face: Direction, component: State<'_>) -> bool {
        match face {
            Direction::Up => {
                fire_flags(self) & 1 != 0
                    || (component.key() == "minecraft:redstone_wire"
                        && self.key() == "minecraft:hopper")
                    || (component.key() == "minecraft:redstone_torch"
                        && (self.key().ends_with("_fence") || self.key().ends_with("_wall")))
            }
            Direction::Down => self.collision().is_ok_and(|boxes| {
                boxes
                    .iter()
                    .any(|b| b.min == [0.0; 3] && b.max[0] == 1.0 && b.max[2] == 1.0)
            }),
            _ => full_cube(self) || solid_side(self, face),
        }
    }
}

fn attachment_face<V: BlockView>(
    reads: &mut Reads<'_, V>,
    target: Position,
    request: &Placement<'_>,
    allowed: impl Fn(Direction) -> bool,
) -> Result<Direction, BuildError> {
    // When replacing vegetation the clicked cell is not the support.
    // Fall back to the floor or an adjacent supporting wall at this target.
    for face in [request.face, request.facing.opposite(), Direction::Up]
        .into_iter()
        .chain(Direction::ALL)
    {
        if !allowed(face) {
            continue;
        }
        let support = target
            .relative(face.opposite())
            .ok_or(BuildError::OutOfBounds)?;
        let state = reads.get(support)?;
        let supported = match face {
            Direction::Up => {
                fire_flags(state) & 1 != 0
                    || state.key().ends_with("_fence")
                    || state.key().ends_with("_wall")
            }
            Direction::Down => {
                solid_side(state, face)
                    || (state.key().ends_with("_chain") && state.property("axis") == Some("y"))
            }
            _ => solid_side(state, face),
        };
        if supported {
            return Ok(face);
        }
    }
    Err(BuildError::Occupied(target))
}

fn stack_property(key: &str) -> Option<&'static str> {
    match key {
        "minecraft:sea_pickle" => Some("pickles"),
        "minecraft:turtle_egg" => Some("eggs"),
        "minecraft:pink_petals" | "minecraft:wildflowers" => Some("flower_amount"),
        "minecraft:leaf_litter" => Some("segment_amount"),
        "minecraft:candle" => Some("candles"),
        _ if key.ends_with("_candle") => Some("candles"),
        _ => None,
    }
}

fn stack_count(state: State<'_>, property: &str) -> Result<u8, BuildError> {
    state
        .property(property)
        .and_then(|value| value.parse().ok())
        .filter(|n| (1..=4).contains(n))
        .ok_or(BuildError::Invalid)
}

fn clear_other_half<V: BlockView>(
    reads: &mut Reads<'_, V>,
    state: State<'_>,
    position: Position,
) -> Result<(), BuildError> {
    if matches!(
        state.key(),
        "minecraft:tall_grass" | "minecraft:large_fern" | "minecraft:tall_seagrass"
    ) {
        let upper = state.property("half") == Some("upper");
        let at = position
            .relative(if upper {
                Direction::Down
            } else {
                Direction::Up
            })
            .ok_or(BuildError::OutOfBounds)?;
        let other = reads.get(at)?;
        if other.key() == state.key()
            && other.property("half") == Some(if upper { "lower" } else { "upper" })
        {
            let remaining = if other.has_fluid() {
                reads.catalog.resolve("minecraft:water", &BTreeMap::new())?
            } else {
                reads.catalog.air()
            };
            reads.set(at, remaining)?;
        }
    }
    Ok(())
}

fn can_replace(
    state: State<'_>,
    request: &Placement<'_>,
    replacing_clicked: bool,
) -> Result<bool, BuildError> {
    if state.game_master() || state.has_block_entity() || state.dynamic_collision() {
        return Ok(false);
    }
    if state.item() == request.item
        && let Some(property) = stack_property(state.key())
    {
        return Ok(!request.secondary_use && stack_count(state, property)? < 4);
    }
    if state.key() == "minecraft:snow" {
        let layers = snow_layers(state)?;
        return Ok(if state.item() == request.item {
            layers < 8 && (!replacing_clicked || request.face == Direction::Up)
        } else {
            layers == 1
        });
    }
    if state.kind() == BlockKind::Slab {
        if state.item() != request.item || state.property("type") == Some("double") {
            return Ok(false);
        }
        if !replacing_clicked {
            return Ok(true);
        }
        let above = request.local_hit[1] > 0.5;
        return Ok(if state.property("type") == Some("bottom") {
            request.face == Direction::Up || (request.face.horizontal() && above)
        } else {
            request.face == Direction::Down || (request.face.horizontal() && !above)
        });
    }
    // A special replacement method does not make the block an invalid
    // support. A non-mergeable hit places against the clicked face.
    Ok(state.replaceable() && state.item() != request.item)
}

const PORTAL_MAX: i32 = 21;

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

fn update_neighbors_inner<V: BlockView>(
    reads: &mut Reads<'_, V>,
    position: Position,
    _removal: bool,
) -> Result<(), BuildError> {
    let mut pending = VecDeque::from([position]);
    let mut visited = BTreeSet::new();
    while let Some(position) = pending.pop_front() {
        if !visited.insert(position) {
            continue;
        }
        for direction in Direction::ALL {
            let neighbor = position
                .relative(direction)
                .ok_or(BuildError::OutOfBounds)?;
            let state = reads.get(neighbor)?;
            if growth::update_support(reads,neighbor,state,direction)? {
                pending.push_back(neighbor);
                continue;
            }
            if direction == Direction::Up
                && state.key() == "minecraft:snow"
                && !supports_snow(reads.get(position)?)
            {
                reads.set(neighbor, reads.catalog.air())?;
                pending.push_back(neighbor);
                continue;
            }
            if matches!(state.key(), "minecraft:fire" | "minecraft:soul_fire") {
                let updated = fire_state(reads, neighbor)?.unwrap_or_else(|| reads.catalog.air());
                if updated != state.id() {
                    reads.set(neighbor, updated)?;
                }
            }
            if state.key() == "minecraft:nether_portal" {
                let changed = reads.get(position)?;
                let along = match state.property("axis") {
                    Some("x") => matches!(direction, Direction::East | Direction::West),
                    _ => matches!(direction, Direction::North | Direction::South),
                };
                if (along || !direction.horizontal())
                    && !matches!(
                        changed.key(),
                        "minecraft:nether_portal" | "minecraft:obsidian"
                    )
                {
                    reads.set(neighbor, reads.catalog.air())?;
                    pending.push_back(neighbor);
                }
            }
            if direction.horizontal() && (state.key().ends_with("_fence") || pane(state.key())) {
                let updated = fence_state(reads, neighbor, state.id())?;
                if updated != state.id() {
                    reads.set(neighbor, updated)?;
                }
            }
            if direction.horizontal() && state.kind() == BlockKind::Stairs {
                let updated = stairs(reads, neighbor, state.id())?;
                if updated != state.id() {
                    reads.set(neighbor, updated)?;
                    pending.push_back(neighbor);
                }
            }
            if state.kind() == BlockKind::SnowyGround {
                let changed = reads.get(position)?;
                let updated = reads.catalog.snowy_neighbor_state(
                    state.id(),
                    direction.opposite(),
                    changed.id(),
                )?;
                if updated != state.id() {
                    reads.set(neighbor, updated)?;
                    pending.push_back(neighbor);
                }
            }
        }
    }
    Ok(())
}

fn pane(key: &str) -> bool {
    key.ends_with("_pane") || key.ends_with("_bars")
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
        let same = if pane(state.key()) {
            pane(neighbor.key()) || neighbor.key().ends_with("_wall")
        } else {
            neighbor.key().ends_with("_fence")
                && (neighbor.key() == "minecraft:nether_brick_fence")
                    == (state.key() == "minecraft:nether_brick_fence")
        };
        let gate = !pane(state.key())
            && neighbor.key().ends_with("_fence_gate")
            && neighbor
                .property("facing")
                .and_then(Direction::parse)
                .is_some_and(|facing| facing.axis() != direction.axis());
        let excluded = neighbor.key().ends_with("_leaves")
            || neighbor.key().ends_with("shulker_box")
            || matches!(
                neighbor.key(),
                "minecraft:barrier"
                    | "minecraft:carved_pumpkin"
                    | "minecraft:jack_o_lantern"
                    | "minecraft:melon"
                    | "minecraft:pumpkin"
            );
        let connected = same || gate || (!excluded && solid_side(neighbor, direction.opposite()));
        properties.push((direction.name(), if connected { "true" } else { "false" }));
    }
    Ok(reads.catalog.with_properties(id, properties)?)
}

fn solid_side(state: State<'_>, direction: Direction) -> bool {
    let Ok(shapes) = state.collision() else {
        return false;
    };
    let (axis, horizontal_axis, vertical_axis) = match direction.axis() {
        "x" => (0, 2, 1),
        "y" => (1, 0, 2),
        _ => (2, 0, 1),
    };
    let side = if matches!(
        direction,
        Direction::West | Direction::North | Direction::Down
    ) {
        0.0
    } else {
        1.0
    };
    (0..256).all(|cell| {
        let horizontal = (f64::from(cell % 16) + 0.5) / 16.0;
        let vertical = (f64::from(cell / 16) + 0.5) / 16.0;
        shapes.iter().any(|shape| {
            shape.min[axis] <= side
                && shape.max[axis] >= side
                && shape.min[vertical_axis] <= vertical
                && shape.max[vertical_axis] >= vertical
                && shape.min[horizontal_axis] <= horizontal
                && shape.max[horizontal_axis] >= horizontal
        })
    })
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
        for key in [
            "minecraft:water",
            "minecraft:comparator",
            "minecraft:command_block",
        ] {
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
