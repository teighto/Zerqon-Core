//! /tp, /kill, /summon and /spreadplayers.
use super::{
    select::{Entity, Frame, View, eye_height, look, place, rotation},
    *,
};
use crate::{players::Position, world_view};
use crate::{
    props::{Body, Prop},
    vehicles::{Kind, Vehicle},
};
use std::collections::BTreeSet;
use uuid::Uuid;
use zerqon_entities::{MobEdit, MobKind};

const OUTSIDE: &str = "Destination is outside the world";

fn is_place(word: &str) -> bool {
    word.starts_with(['~', '^']) || word.parse::<f64>().is_ok()
}

impl State {
    pub(super) async fn spectate_command(
        &self,
        source: CommandSource<'_>,
        command: &Builtin,
        args: &[String],
    ) -> Result<Vec<String>> {
        let (target, player) = match args {
            [] => (None, self.source_player(source)?),
            [target] => (
                Some(self.select_entity(source, target).await?),
                self.source_player(source)?,
            ),
            [target, player] => {
                let target = self.select_entity(source, target).await?;
                let mut players = self.select_players(source, player).await?;
                let (Some(player), true) = (players.pop(), players.is_empty()) else {
                    return Err("Only one player is allowed".into());
                };
                (Some(target), player)
            }
            _ => return usage(command),
        };
        if target.as_ref().is_some_and(|target| target.id == player.id) {
            return Err("Cannot spectate yourself".into());
        }
        if self.players.game_mode_of(player.uuid) != Some(GameMode::Spectator) {
            return Err(format!("{} is not in spectator mode", player.name).into());
        }
        self.watch(player.uuid, target.as_ref())?;
        Ok(vec![match target {
            Some(target) => format!("Now spectating {}", target.name),
            None => "No longer spectating an entity".into(),
        }])
    }

    pub(super) async fn teleport_command(
        &self,
        source: CommandSource<'_>,
        command: &Builtin,
        args: &[String],
    ) -> Result<Vec<String>> {
        let frame = self.frame(source)?;
        let own = || {
            frame
                .entity
                .clone()
                .map(|entity| vec![entity])
                .ok_or("An entity is required to run this command here")
        };
        let (subjects, rest) = match args {
            [_] => (own()?, args),
            [x, _, _] if is_place(x) => (own()?, args),
            [targets, rest @ ..] => (self.select_entities(source, targets).await?, rest),
            [] => return usage(command),
        };
        let mut to = Frame {
            entity: None,
            ..frame.clone()
        };
        let mut goal = None;
        let view = match rest {
            [target] => {
                let target = self.select_entity(source, target).await?;
                to.dimension = target.dimension;
                to.xyz = target.xyz;
                let turn = [target.yaw, target.pitch];
                goal = Some(target.name);
                View::Turn(turn)
            }
            [_, _, _, rest @ ..] => {
                // Relative places start at the entity itself when it is the sender.
                to.xyz = place(
                    &frame,
                    &args[args.len() - rest.len() - 3..args.len() - rest.len()],
                )?;
                match self.view(source, &frame, rest).await? {
                    Some(view) => view,
                    None => return usage(command),
                }
            }
            _ => return usage(command),
        };
        let mut moved = Vec::new();
        let mut refused = None;
        for subject in subjects {
            let [yaw, pitch] = match view {
                View::Keep => [subject.yaw, subject.pitch],
                View::Turn(turn) => turn,
                View::Face(point) => {
                    let mut from = to.xyz;
                    from[1] += eye_height(&subject);
                    look(from, point)
                }
            };
            match self
                .move_entity(&subject, to.dimension, to.xyz, [yaw, pitch])
                .await
            {
                Ok(()) => moved.push(subject.name),
                Err(error) => refused = Some(error),
            }
        }
        let whom = match (moved.as_slice(), refused) {
            ([], Some(error)) => return Err(error),
            ([name], _) => name.clone(),
            (names, _) => format!("{} entities", names.len()),
        };
        outcome(moved.len());
        let [x, y, z] = to.xyz;
        Ok(vec![match goal {
            Some(goal) => format!("Teleported {whom} to {goal}"),
            None => format!("Teleported {whom} to {x:.6}, {y:.6}, {z:.6}"),
        }])
    }

    /// Reads `<yaw> <pitch>`, `facing <x y z>` or `facing entity <target> [anchor]`.
    pub(super) async fn view(
        &self,
        source: CommandSource<'_>,
        frame: &Frame,
        words: &[String],
    ) -> Result<Option<View>> {
        Ok(Some(match words {
            [] => View::Keep,
            [_, _] if words[0] != "facing" => View::Turn(rotation(frame, words)?),
            [word, target @ ..]
                if word == "facing" && target.len() == 3 && is_place(&target[0]) =>
            {
                View::Face(place(frame, target)?)
            }
            [word, kind, target, anchor @ ..]
                if word == "facing" && kind == "entity" && anchor.len() < 2 =>
            {
                let target = self.select_entity(source, target).await?;
                let [x, y, z] = target.xyz;
                View::Face(match anchor.first().map(String::as_str) {
                    None | Some("feet") => [x, y, z],
                    Some("eyes") => [x, y + eye_height(&target), z],
                    _ => return Ok(None),
                })
            }
            _ => return Ok(None),
        }))
    }

    pub(super) async fn move_entity(
        &self,
        subject: &Entity,
        dimension: Dimension,
        xyz: [f64; 3],
        [yaw, pitch]: [f32; 2],
    ) -> Result<()> {
        let position = Position {
            xyz,
            yaw,
            pitch,
            on_ground: false,
        };
        if !world_view::valid_position(position)
            || !(-2048.0..=2048.0).contains(&xyz[1])
            || self.world_in(dimension).is_none()
        {
            return Err(OUTSIDE.into());
        }
        if subject.is_player() {
            if !self
                .players
                .teleport_in(subject.uuid, Some(dimension), position)?
            {
                return Err(format!("{} cannot be teleported right now", subject.name).into());
            }
            return Ok(());
        }
        let vehicle = Kind::named(&subject.kind).is_some();
        if dimension != subject.dimension {
            return Err("Only players can be moved to another dimension yet".into());
        }
        if let Some(drops) = self.drops_in(dimension) {
            if vehicle {
                let place = |vehicle: &mut Vehicle| {
                    vehicle.position = xyz;
                    (vehicle.yaw, vehicle.pitch) = (yaw, pitch);
                    Ok(())
                };
                if !drops.rewrite(subject.id, place).await? {
                    return Err(format!("{} is gone", subject.name).into());
                }
                return Ok(());
            }
            if Body::named(&subject.kind).is_some() {
                let place = |prop: &mut Prop, words: &crate::props::Lexicon<'_>| {
                    prop.place(xyz, [yaw, pitch], words.data);
                    Ok(())
                };
                if !drops.rewrite_prop(subject.id, place).await? {
                    return Err(format!("{} is gone", subject.name).into());
                }
                return Ok(());
            }
            if subject.kind == "minecraft:item" {
                if !drops.move_item(subject.id, xyz, [yaw, pitch]).await? {
                    return Err(format!("{} is gone", subject.name).into());
                }
                return Ok(());
            }
            drops.disembark(subject.uuid, None).await?;
        }
        let mobs = self
            .mobs_in(dimension)
            .filter(|mobs| mobs.contains(subject.id))
            .ok_or("This kind of entity cannot be moved yet")?;
        let edit = MobEdit {
            position: Some(xyz),
            rotation: Some([yaw, pitch]),
            ..MobEdit::default()
        };
        mobs.edit_all(vec![subject.id], edit).await?;
        Ok(())
    }

    pub(super) async fn kill_command(
        &self,
        source: CommandSource<'_>,
        command: &Builtin,
        args: &[String],
    ) -> Result<Vec<String>> {
        let found = match args {
            [] => vec![
                self.frame(source)?
                    .entity
                    .ok_or("An entity is required to run this command here")?,
            ],
            [target] => self.select_entities(source, target).await?,
            _ => return usage(command),
        };
        let single = (found.len() == 1).then(|| found[0].name.clone());
        let count = self.kill_entities(&found).await?;
        outcome(count);
        Ok(vec![match single {
            Some(name) if count == 0 => format!("{name} is already dead"),
            Some(name) => format!("Killed {name}"),
            None => format!("Killed {count} entities"),
        }])
    }

    /// Players and mobs die; everything else disappears.
    pub(super) async fn kill_entities(&self, found: &[Entity]) -> Result<usize> {
        let mut count = 0;
        for player in found.iter().filter(|entity| entity.is_player()) {
            let message = format!("{} was killed", player.name);
            if self
                .players
                .damage(player.uuid, 1.0e9, &message, "minecraft:generic_kill", true)?
            {
                self.players.announce_death(&message)?;
                count += 1;
            }
        }
        for dimension in Dimension::ALL {
            let ids: BTreeSet<i32> = found
                .iter()
                .filter(|entity| !entity.is_player() && entity.dimension == dimension)
                .map(|entity| entity.id)
                .collect();
            if ids.is_empty() {
                continue;
            }
            if let Some(mobs) = self.mobs_in(dimension) {
                let mobs_here = ids.iter().copied().filter(|id| mobs.contains(*id));
                let edit = MobEdit {
                    damage: Some(f32::MAX),
                    ..MobEdit::default()
                };
                count += mobs.edit_all(mobs_here.collect(), edit).await?;
            }
            if let Some(tnt) = self.tnt_in(dimension) {
                count += tnt.remove(&ids).await?;
            }
            if let Some(drops) = self.drops_in(dimension) {
                count += drops.remove(&ids).await?;
            }
        }
        Ok(count)
    }

    pub(super) async fn summon_command(
        &self,
        source: CommandSource<'_>,
        command: &Builtin,
        args: &[String],
    ) -> Result<Vec<String>> {
        let frame = self.frame(source)?;
        let (kind, at, nbt) = match args {
            [kind] => (kind, frame.xyz, None),
            [kind, x, y, z, nbt @ ..] if nbt.len() < 2 => {
                let at = place(&frame, &[x.clone(), y.clone(), z.clone()])?;
                let nbt = nbt.first().map(|nbt| crate::snbt::parse(nbt)).transpose()?;
                (kind, at, nbt)
            }
            _ => return usage(command),
        };
        let entity = match nbt {
            Some(nbt) => self.summon_with(kind, frame.dimension, at, &nbt).await?,
            None => self.summon_at(kind, frame.dimension, at).await?,
        };
        let name = match entity.kind.as_str() {
            "minecraft:tnt" => "Primed TNT".into(),
            "minecraft:item" => entity.name.clone(),
            kind => gameplay::title(kind),
        };
        Ok(vec![format!("Summoned new {name}")])
    }

    pub(super) async fn summon_at(
        &self,
        kind: &str,
        dimension: Dimension,
        xyz: [f64; 3],
    ) -> Result<Entity> {
        let name = kind.strip_prefix("minecraft:").unwrap_or(kind);
        let id = if name == "tnt" {
            let tnt = self.tnt_in(dimension).ok_or("TNT simulation unavailable")?;
            tnt.summon(xyz, 80).await?
        } else if name == "lightning_bolt" {
            self.strike_lightning(dimension, xyz, false).await?;
            return Ok(Entity {
                uuid: Uuid::new_v4(),
                id: 0,
                name: "Lightning Bolt".into(),
                kind: "minecraft:lightning_bolt".into(),
                dimension,
                xyz,
                yaw: 0.0,
                pitch: 0.0,
                size: [0.0; 2],
            });
        } else if let Some(kind) = Kind::named(&format!("minecraft:{name}")) {
            let drops = self.drops_in(dimension).ok_or("Vehicles unavailable")?;
            drops.launch(Vehicle::new(kind, xyz, 0.0)).await?.0
        } else if let Some(body) = Body::named(&format!("minecraft:{name}")) {
            let drops = self.drops_in(dimension).ok_or("Entities unavailable")?;
            drops.exhibit_new(Prop::new(body, xyz, 0.0)).await?.0
        } else {
            let kind = MobKind::from_name(name).ok_or_else(|| {
                let names = MobKind::ALL.map(|kind| &kind.identifier()["minecraft:".len()..]);
                format!(
                    "Supported entities: {}, tnt, lightning_bolt, {}, {}",
                    names.join(", "),
                    zerqon_entities::VEHICLES
                        .map(|name| &name["minecraft:".len()..])
                        .join(", "),
                    zerqon_entities::PROPS
                        .map(|name| &name["minecraft:".len()..])
                        .join(", ")
                )
            })?;
            let mobs = self
                .mobs_in(dimension)
                .ok_or("mob simulation unavailable")?;
            mobs.summon(kind, xyz).await?
        };
        let found = self.entities_in(dimension).await?;
        Ok(found
            .into_iter()
            .find(|entity| entity.id == id)
            .ok_or("Unable to summon entity")?)
    }

    pub(super) async fn ride_command(
        &self,
        source: CommandSource<'_>,
        command: &Builtin,
        args: &[String],
    ) -> Result<Vec<String>> {
        let (target, vehicle) = match args {
            [target, word] if word == "dismount" => (target, None),
            [target, word, vehicle] if word == "mount" => (target, Some(vehicle)),
            _ => return usage(command),
        };
        let target = self.select_entity(source, target).await?;
        let name = &target.name;
        let drops = self
            .drops_in(target.dimension)
            .ok_or("Vehicles unavailable")?;
        let current = drops.ridden_by(target.uuid).await;
        let Some(vehicle) = vehicle else {
            let mobs = self.mobs_in(target.dimension).map(|mobs| mobs.presences());
            let mobs = mobs.transpose()?.unwrap_or_default();
            if current.is_none() || !drops.disembark(target.uuid, Some(mobs)).await? {
                return Err(format!("{name} is not riding any vehicle").into());
            }
            outcome(1);
            return Ok(vec![format!("{name} stopped riding")]);
        };
        let vehicle = self.select_entity(source, vehicle).await?;
        if vehicle.is_player() {
            return Err("Players can't be ridden".into());
        }
        if vehicle.dimension != target.dimension {
            return Err("Can't mount entity in different dimension".into());
        }
        if let Some(id) = current {
            let found = self.entities_in(target.dimension).await?;
            let found = found.into_iter().find(|entity| entity.id == id);
            let vehicle = found.map_or_else(|| "a vehicle".to_owned(), |entity| entity.name);
            return Err(format!("{name} is already riding {vehicle}").into());
        }
        if Kind::named(&vehicle.kind).is_none() {
            return Err("Only minecarts and boats can be ridden yet".into());
        }
        let seated = if target.is_player() {
            drops.embark(vehicle.id, target.uuid, target.id).await?
        } else if Kind::named(&target.kind).is_some() {
            false
        } else {
            let mobs = self.mobs_in(target.dimension);
            mobs.is_some_and(|mobs| mobs.contains(target.id))
                && drops
                    .embark_mob(vehicle.id, (target.uuid, target.id))
                    .await?
        };
        if !seated {
            return Err(format!("{name} couldn't start riding {}", vehicle.name).into());
        }
        outcome(1);
        Ok(vec![format!("{name} started riding {}", vehicle.name)])
    }

    pub(super) async fn spread_command(
        &self,
        source: CommandSource<'_>,
        command: &Builtin,
        args: &[String],
    ) -> Result<Vec<String>> {
        let [x, z, apart, reach, rest @ ..] = args else {
            return usage(command);
        };
        let frame = self.frame(source)?;
        let center = place(&frame, &[x.clone(), "~".into(), z.clone()])?;
        let (apart, reach) = (apart.parse::<f64>()?, reach.parse::<f64>()?);
        if !(0.0..=30_000_000.0).contains(&apart) || !(1.0..=30_000_000.0).contains(&reach) {
            return Err("Distances are outside the allowed range".into());
        }
        let bottom = frame.dimension.min_y();
        let mut top = bottom + frame.dimension.height() as i32;
        let (teams, targets) = match rest {
            [teams, targets] => (teams.parse::<bool>()?, targets),
            [word, height, teams, targets] if word == "under" => {
                top = height.parse::<i32>()?.min(top);
                if top < bottom {
                    return Err("The maximum height is below the world".into());
                }
                (teams.parse::<bool>()?, targets)
            }
            _ => return usage(command),
        };
        let found = self.select_entities(source, targets).await?;
        let mut groups: Vec<Vec<&Entity>> = Vec::new();
        let mut known: HashMap<String, usize> = HashMap::new();
        for entity in &found {
            let team = self.board()?.team_of(&entity.owner()).map(str::to_owned);
            match team.filter(|_| teams) {
                Some(team) => {
                    let next = groups.len();
                    let index = *known.entry(team).or_insert(next);
                    if index == next {
                        groups.push(Vec::new());
                    }
                    groups[index].push(entity);
                }
                None => groups.push(vec![entity]),
            }
        }
        let world = self.world_in(frame.dimension).ok_or("World unavailable")?;
        let blocks = self.blocks.as_ref().ok_or("Blocks are unavailable")?;
        let mut places: Vec<[f64; 3]> = Vec::new();
        for _ in &groups {
            let mut chosen = None;
            for _ in 0..64 {
                let roll = Uuid::new_v4().as_u128();
                let share = |bits: u32| f64::from((roll >> bits) as u32) / f64::from(u32::MAX);
                let at = [
                    (center[0] - reach + 2.0 * reach * share(0)).floor(),
                    (center[2] - reach + 2.0 * reach * share(32)).floor(),
                ];
                let near =
                    |other: &[f64; 3]| (other[0] - at[0] - 0.5).hypot(other[2] - at[1] - 0.5);
                if places.iter().any(|other| near(other) < apart) {
                    continue;
                }
                let (x, z) = (at[0] as i32, at[1] as i32);
                let chunk = world.chunk(x.div_euclid(16), z.div_euclid(16)).await?;
                let block = |y| {
                    chunk
                        .get_block(x.rem_euclid(16) as u8, y, z.rem_euclid(16) as u8)
                        .and_then(|state| blocks.state(zerqon_blocks::StateId(state)).ok())
                };
                let solid = |y| {
                    block(y)
                        .is_some_and(|block| block.collision().is_ok_and(|boxes| !boxes.is_empty()))
                };
                let ground = (bottom + 1..=top)
                    .rev()
                    .find(|y| solid(y - 1) && !solid(*y) && !solid(y + 1));
                let Some(y) = ground else { continue };
                let below = block(y - 1).map_or("", |block| block.key());
                let inside = block(y).map_or("", |block| block.key());
                if matches!(
                    inside,
                    "minecraft:water" | "minecraft:lava" | "minecraft:fire"
                ) || matches!(below, "minecraft:cactus" | "minecraft:magma_block")
                {
                    continue;
                }
                chosen = Some([at[0] + 0.5, f64::from(y), at[1] + 0.5]);
                break;
            }
            places.push(chosen.ok_or_else(|| {
                format!(
                    "Could not spread {} around {:.1}, {:.1} (too many entities for space - try using spread of at most a smaller distance)",
                    if teams { "teams" } else { "entities" }, center[0], center[2]
                )
            })?);
        }
        for (group, at) in groups.iter().zip(&places) {
            for entity in group {
                self.move_entity(entity, frame.dimension, *at, [entity.yaw, entity.pitch])
                    .await?;
            }
        }
        outcome(places.len());
        Ok(vec![format!(
            "Spread {} {} around {:.1}, {:.1}",
            groups.len(),
            if teams { "team(s)" } else { "entity/entities" },
            center[0],
            center[2]
        )])
    }
}
