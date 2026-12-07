use crate::{Aabb, BlockKind, Catalog, Direction, Error, Position, State, StateId};
use std::collections::{BTreeMap, BTreeSet, VecDeque};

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
        if !rotation.iter().all(|f| f.is_finite()) || !interaction.eye.iter().all(|f| f.is_finite())
        {
            return Err(BuildError::Invalid);
        }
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
        let mut reads = Reads::new(self, view, interaction.bounds);
        let range = if interaction.creative { 5.0 } else { 4.5 };
        loop {
            let position = Position::new(cell[0], cell[1], cell[2]);
            let state = reads.get(position)?;
            let source = matches!(state.key(), "minecraft:water" | "minecraft:lava")
                && state.property("level") == Some("0");
            let waterlogged = state.property("waterlogged") == Some("true");
            if empty && (source || waterlogged) {
                let filled = if state.key() == "minecraft:lava" {
                    "minecraft:lava_bucket"
                } else {
                    "minecraft:water_bucket"
                };
                let replacement = if waterlogged {
                    self.with_properties(state.id(), [("waterlogged", "false")])?
                } else {
                    self.air()
                };
                reads.set(position, replacement)?;
                return Ok(Some((reads.finish(), filled)));
            }
            let solid = !state.is_air()
                && !matches!(state.key(), "minecraft:water" | "minecraft:lava")
                && !state.replaceable();
            if solid {
                if empty {
                    return Ok(None);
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
                    if !target.is_air()
                        && !matches!(target.key(), "minecraft:water" | "minecraft:lava")
                    {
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
                return Ok(Some((reads.finish(), "minecraft:bucket")));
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
        let seed = crate::Crop::from_seed(item);
        if !hoe && seed.is_none() && item != "minecraft:bone_meal" {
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
        } else if let Some(crop) = seed {
            let plant = if hit.replaceable() {
                target
            } else {
                target.relative(face).ok_or(BuildError::OutOfBounds)?
            };
            if !interaction.bounds.contains(plant) {
                return Err(BuildError::OutOfBounds);
            }
            let soil = plant
                .relative(Direction::Down)
                .ok_or(BuildError::OutOfBounds)?;
            if !reads.get(plant)?.is_air() || reads.get(soil)?.key() != "minecraft:farmland" {
                return Ok(None);
            }
            reads.set(plant, self.resolve(crop.block(), &BTreeMap::new())?)?;
        } else if let Some(crop) = crate::Crop::from_block(hit.key()) {
            let age = hit
                .property("age")
                .and_then(|value| value.parse::<u8>().ok())
                .ok_or(BuildError::Invalid)?;
            if age >= crop.mature_age() {
                return Ok(None);
            }
            let increase = if crop == crate::Crop::Beetroot {
                1
            } else {
                2 + (roll % 4) as u8
            };
            let age = (age + increase).min(crop.mature_age()).to_string();
            reads.set(
                target,
                self.with_properties(hit.id(), [("age", age.as_str())])?,
            )?;
        } else {
            return Ok(None);
        }
        Ok(Some(reads.finish()))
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

    /// Flint and steel on a block face: lights an obsidian portal frame, or sets
    /// eternal fire on nether blocks. Anything else is left unchanged.
    pub fn plan_ignite(
        &self,
        view: &impl BlockView,
        interaction: &Interaction<'_>,
        clicked: Position,
        face: Direction,
    ) -> Result<EditPlan, BuildError> {
        interaction.validate_target(clicked)?;
        let target = clicked.relative(face).ok_or(BuildError::OutOfBounds)?;
        let mut reads = Reads::new(self, view, interaction.bounds);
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
        let below = reads.get(
            target
                .relative(Direction::Down)
                .ok_or(BuildError::OutOfBounds)?,
        )?;
        if face == Direction::Up
            && matches!(
                below.key(),
                "minecraft:netherrack"
                    | "minecraft:magma_block"
                    | "minecraft:soul_sand"
                    | "minecraft:soul_soil"
            )
        {
            let fire = if below.key().starts_with("minecraft:soul") {
                "minecraft:soul_fire"
            } else {
                "minecraft:fire"
            };
            if let Ok(fire) = self.resolve(fire, &BTreeMap::new()) {
                reads.set(target, fire)?;
                return Ok(reads.finish());
            }
        }
        Ok(EditPlan::unchanged())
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
        let default = self
            .item_block(request.item)?
            .filter(|state| {
                item.ordinary_block_item
                    || self.state(*state).is_ok_and(|state| {
                        door(state.key()) || torch(state.key()) || state.key().ends_with("_bed")
                    })
            })
            .ok_or(BuildError::UnsupportedItem)?;
        let kind = self.state(default)?.kind();
        if kind == BlockKind::Unsupported {
            placing_supported(self.state(default)?, request.clicked)?;
        }
        let mut reads = Reads::new(self, view, interaction.bounds);
        let clicked = reads.get(request.clicked)?;
        if !matches!(clicked.key(), "minecraft:water" | "minecraft:lava") {
            dry(clicked, request.clicked)?;
        }
        if clicked.interactive()
            && !request.secondary_use
            && !hand_openable(clicked.key())
            && !matches!(
                clicked.key(),
                "minecraft:iron_door" | "minecraft:iron_trapdoor"
            )
        {
            return Err(BuildError::Interactive(request.clicked));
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
        if !matches!(previous.key(), "minecraft:water" | "minecraft:lava") {
            dry(previous, target)?;
        }
        if !can_replace(previous, request, target == request.clicked)? {
            return Err(BuildError::Occupied(target));
        }
        if !previous.has_fluid() {
            mutation_supported(previous, target)?;
        }
        let block_key = self.state(default)?.key();
        if block_key.ends_with("_bed") {
            let head = target
                .relative(request.facing)
                .ok_or(BuildError::OutOfBounds)?;
            if !reads.get(head)?.replaceable() {
                return Err(BuildError::Occupied(head));
            }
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
            let facing = if let Some(value) = request.properties.get("facing") {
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
                        (
                            "waterlogged",
                            if previous.key() == "minecraft:water" {
                                "true"
                            } else {
                                "false"
                            },
                        ),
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
            if !above.replaceable() {
                return Err(BuildError::Occupied(upper));
            }
            let support = reads.get(
                target
                    .relative(Direction::Down)
                    .ok_or(BuildError::OutOfBounds)?,
            )?;
            if !full_cube(support) {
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
        if torch(self.state(default)?.key()) {
            let support = if request.face.horizontal() {
                request.face.opposite()
            } else if request.face == Direction::Up {
                Direction::Down
            } else {
                return Err(BuildError::Invalid);
            };
            let support_at = target.relative(support).ok_or(BuildError::OutOfBounds)?;
            if !full_cube(reads.get(support_at)?) {
                return Err(BuildError::UnsupportedBlock(support_at));
            }
            let replacement = if request.face.horizontal() {
                self.resolve(
                    &self.state(default)?.key().replace("torch", "wall_torch"),
                    &BTreeMap::from([("facing".into(), request.face.name().into())]),
                )?
            } else {
                default
            };
            reads.set(target, replacement)?;
            return Ok(reads.finish());
        }
        let top = request.face == Direction::Down
            || (request.face.horizontal()
                && f64::from(request.clicked.y) + f64::from(request.local_hit[1])
                    - f64::from(target.y)
                    > 0.5);
        let mut replacement = match kind {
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
        if key.ends_with("_trapdoor") {
            let facing = if request.face.horizontal() && target != request.clicked {
                request.face
            } else {
                request.facing.opposite()
            };
            replacement = self.with_properties(
                default,
                [
                    ("facing", facing.name()),
                    ("half", if top { "top" } else { "bottom" }),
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
        if self.state(replacement)?.property("waterlogged").is_some()
            && previous.key() == "minecraft:water"
        {
            replacement = self.with_properties(replacement, [("waterlogged", "true")])?;
        }
        reads.set(target, replacement)?;
        if self.state(replacement)?.key().ends_with("_fence") {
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
        if previous.key() == "minecraft:farmland" {
            let above = position
                .relative(Direction::Up)
                .ok_or(BuildError::OutOfBounds)?;
            if crate::Crop::from_block(reads.get(above)?.key()).is_some() {
                reads.set(above, self.air())?;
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
            if self.state(change.expected)?.collision()? == replacement {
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
        && (state.kind() == BlockKind::Unsupported
            || state.has_block_entity()
            || state.game_master())
    {
        return Err(BuildError::UnsupportedBlock(position));
    }
    Ok(())
}

fn breaking_supported(state: State<'_>, position: Position) -> Result<(), BuildError> {
    if state.key().ends_with("_bed") {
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
                | "minecraft:furnace"
                | "minecraft:blast_furnace"
                | "minecraft:smoker"
        )
}
fn torch(key: &str) -> bool {
    matches!(key, "minecraft:torch" | "minecraft:soul_torch")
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

fn can_replace(
    state: State<'_>,
    request: &Placement<'_>,
    replacing_clicked: bool,
) -> Result<bool, BuildError> {
    if matches!(state.key(), "minecraft:water" | "minecraft:lava") {
        return Ok(true);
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
    if state.specialized_replacement() {
        return Err(BuildError::UnsupportedBlock(request.clicked));
    }
    Ok(state.replaceable() && state.item() != request.item)
}

const PORTAL_MAX: i32 = 21;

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
            if direction.horizontal() && state.key().ends_with("_fence") {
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
        let same = neighbor.key().ends_with("_fence")
            && (neighbor.key() == "minecraft:nether_brick_fence")
                == (state.key() == "minecraft:nether_brick_fence");
        let gate = neighbor.key().ends_with("_fence_gate")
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
    let axis = if direction.axis() == "x" { 0 } else { 2 };
    let side = if matches!(direction, Direction::West | Direction::North) {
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
                && shape.min[1] <= vertical
                && shape.max[1] >= vertical
                && shape.min[2 - axis] <= horizontal
                && shape.max[2 - axis] >= horizontal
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
            "minecraft:redstone_wire",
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
