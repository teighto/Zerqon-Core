//! /data: what blocks, entities and the storage hold, as NBT.
use super::{
    execute::collect,
    select::{Entity, Frame, block_place, namespaced},
    *,
};
use crate::{
    item_text,
    nbt::{Fields, Kind, Nbt},
    nbt_path::{NbtPath, merge},
    snbt,
};
use serde_json::Value;
use std::collections::{BTreeMap, HashMap};
use zerqon_entities::MobEdit;

/// What `/data` reads or changes.
#[derive(Clone)]
pub(super) enum Target {
    Block(Dimension, [i32; 3]),
    Entity(Box<Entity>),
    Storage(String),
}

impl Target {
    fn name(&self) -> String {
        match self {
            Self::Block(_, [x, y, z]) => format!("block {x}, {y}, {z}"),
            Self::Entity(entity) => entity.name.clone(),
            Self::Storage(id) => format!("storage {id}"),
        }
    }
}

/// How many words name a target.
pub(super) fn width(kind: &str) -> Result<usize> {
    match kind {
        "block" => Ok(4),
        "entity" | "storage" => Ok(2),
        _ => Err(format!("Expected block, entity or storage, not '{kind}'").into()),
    }
}

fn unique(id: uuid::Uuid) -> Nbt {
    let id = id.as_u128();
    Nbt::ints([96, 64, 32, 0].map(|shift| (id >> shift) as u32 as i32))
}

/// A field of a plugin view with the type that the original gives it.
fn typed(value: &Value, name: &str) -> Nbt {
    let number = value.as_f64().unwrap_or_default();
    match name {
        "Health" | "AbsorptionAmount" | "foodSaturationLevel" | "foodExhaustionLevel" => {
            Nbt::Float(number as f32)
        }
        "fall_distance" => Nbt::Double(number),
        "Air" | "Fire" => Nbt::Short(number as i16),
        "OnGround" | "Sheared" => Nbt::Byte(i8::from(value.as_bool().unwrap_or(number != 0.0))),
        _ => Nbt::from(value),
    }
}

fn doubles(values: [f64; 3]) -> Nbt {
    Nbt::list(values.map(Nbt::Double))
}

fn compound<const N: usize>(fields: [(&str, Nbt); N]) -> Fields {
    fields
        .into_iter()
        .map(|(name, value)| (name.to_owned(), value))
        .collect()
}

/// Facts about the mobs and lying items of one world, by entity number.
#[derive(Default)]
struct Details {
    mobs: HashMap<i32, serde_json::Value>,
    items: HashMap<i32, crate::drop_record::DropRecord>,
    vehicles: HashMap<i32, crate::vehicles::Vehicle>,
    props: HashMap<i32, crate::props::Prop>,
}

impl State {
    pub(super) async fn data_target(
        &self,
        source: CommandSource<'_>,
        args: &mut &[String],
    ) -> Result<(Target, Nbt)> {
        let kind = args.first().ok_or("Unknown or incomplete command")?;
        let Some((words, rest)) = args.split_at_checked(width(kind)?) else {
            return Err("Unknown or incomplete command".into());
        };
        *args = rest;
        let target = self.target_at(source, &self.frame(source)?, words).await?;
        let data = self.data_read(&target).await?;
        Ok((target, data))
    }

    pub(super) async fn target_at(
        &self,
        source: CommandSource<'_>,
        frame: &Frame,
        words: &[String],
    ) -> Result<Target> {
        Ok(match words {
            [kind, at @ ..] if kind == "block" => {
                Target::Block(frame.dimension, block_place(frame, at)?)
            }
            [kind, name] if kind == "entity" => {
                Target::Entity(Box::new(self.select_entity(source, name).await?))
            }
            [_, id] => Target::Storage(namespaced(id)),
            _ => return Err("Unknown or incomplete command".into()),
        })
    }

    pub(super) async fn data_read(&self, target: &Target) -> Result<Nbt> {
        match target {
            Target::Storage(id) => {
                let data = self.ledger()?.storage.get(id).cloned();
                Ok(data.unwrap_or_else(|| Nbt::Compound(Fields::new())))
            }
            Target::Block(dimension, at) => self.block_data(*dimension, *at).await,
            Target::Entity(entity) if entity.is_player() => self.player_data(entity),
            Target::Entity(entity) => {
                self.entity_data(entity, &self.details(entity.dimension).await?)
            }
        }
    }

    async fn block_data(&self, dimension: Dimension, at: [i32; 3]) -> Result<Nbt> {
        let world = self.world_in(dimension).ok_or("World unavailable")?;
        let missing = "The target block is not a block entity";
        if !dimension.contains_y(at[1]) {
            return Err(missing.into());
        }
        let (block, record) = world.block_record(at).await?;
        let items = self.items.as_ref().ok_or("Items are unavailable")?;
        let Some(kind) = world.data.container_key(block) else {
            return Err(if world.data.block_entity_type(block).is_some() {
                "This server can show only blocks that hold items yet".into()
            } else {
                missing.into()
            });
        };
        let slots = match record {
            Some(record) => {
                let id = world.storage().uuid()?;
                crate::menus::decode_container_state(&record, id, at, kind, items)?.0
            }
            None => Vec::new(),
        };
        let mut list = Vec::new();
        for (slot, stack) in slots.iter().enumerate() {
            if let Some(stack) = stack {
                list.push(slotted(item_text::to_nbt(stack, items)?, slot));
            }
        }
        let [x, y, z] = at;
        Ok(Nbt::Compound(compound([
            ("id", kind.into()),
            ("x", Nbt::Int(x)),
            ("y", Nbt::Int(y)),
            ("z", Nbt::Int(z)),
            ("Items", Nbt::list(list)),
        ])))
    }

    fn player_data(&self, entity: &Entity) -> Result<Nbt> {
        let view = self
            .players
            .plugin_view(entity.uuid)?
            .ok_or("No entity was found")?;
        let items = self.items.as_ref().ok_or("Items are unavailable")?;
        let mut data = self.common_data(entity)?;
        for (field, name) in [
            ("health", "Health"),
            ("absorption", "AbsorptionAmount"),
            ("food", "foodLevel"),
            ("saturation", "foodSaturationLevel"),
            ("exhaustion", "foodExhaustionLevel"),
            ("air", "Air"),
            ("fire", "Fire"),
            ("freeze", "TicksFrozen"),
            ("on_ground", "OnGround"),
        ] {
            data.insert(name.into(), typed(&view[field], name));
        }
        let mode = view["gamemode"].as_str().and_then(GameMode::parse);
        data.append(&mut compound([
            ("Dimension", entity.dimension.key().into()),
            ("playerGameType", Nbt::Int(mode.unwrap_or_default().into())),
        ]));
        if let Some(inventories) = &self.inventories {
            let (slots, selected) = inventories.plugin_slots(entity.uuid)?;
            let experience = inventories.plugin_experience(entity.uuid)?;
            let (mut list, mut worn) = (Vec::new(), Fields::new());
            for (slot, stack) in slots.iter().enumerate() {
                let Some(stack) = stack else { continue };
                let item = item_text::to_nbt(stack, items)?;
                if slot == usize::from(selected) {
                    data.insert("SelectedItem".into(), item.clone());
                }
                let place = match slot {
                    36 => "feet",
                    37 => "legs",
                    38 => "chest",
                    39 => "head",
                    40 => "offhand",
                    _ => {
                        list.push(slotted(item, slot));
                        continue;
                    }
                };
                worn.insert(place.into(), item);
            }
            let level = crate::menus::experience_level(experience);
            data.append(&mut compound([
                ("Inventory", Nbt::list(list)),
                ("equipment", Nbt::Compound(worn)),
                ("SelectedItemSlot", Nbt::Int(i32::from(selected))),
                ("XpTotal", Nbt::Int(i32::try_from(experience)?)),
                ("XpLevel", Nbt::from(&Value::from(level))),
            ]));
        }
        Ok(Nbt::Compound(data))
    }

    /// What players and all other entities have.
    fn common_data(&self, entity: &Entity) -> Result<Fields> {
        let board = self.board()?;
        let tags = board.tags(entity.uuid).into_iter().flatten();
        let tags = tags.map(|tag| Nbt::from(tag.as_str()));
        Ok(compound([
            ("UUID", unique(entity.uuid)),
            ("Pos", doubles(entity.xyz)),
            (
                "Rotation",
                Nbt::list([entity.yaw, entity.pitch].map(Nbt::Float)),
            ),
            ("Tags", Nbt::list(tags)),
        ]))
    }

    /// What the data of the entities in one world is made of.
    async fn details(&self, dimension: Dimension) -> Result<Details> {
        let mut details = Details::default();
        if let Some(mobs) = self.mobs_in(dimension) {
            for mob in mobs.plugin_view()? {
                let id = mob["id"].as_i64().unwrap_or_default() as i32;
                details.mobs.insert(id, mob);
            }
        }
        if let Some(drops) = self.drops_in(dimension) {
            details.items = drops.records().await;
            details.vehicles = drops.vehicles().await;
            details.props = drops.props().await;
        }
        Ok(details)
    }

    /// Keeps the entities whose data holds everything that is asked for.
    pub(super) async fn keep_by_data(
        &self,
        found: &mut Vec<Entity>,
        wanted: &Nbt,
        not: bool,
    ) -> Result<()> {
        let mut known = BTreeMap::new();
        let mut kept = Vec::new();
        for entity in found.drain(..) {
            let data = if entity.is_player() {
                self.player_data(&entity)?
            } else {
                let place = entity.dimension.key();
                if !known.contains_key(place) {
                    known.insert(place, self.details(entity.dimension).await?);
                }
                self.entity_data(&entity, &known[place])?
            };
            if crate::nbt_path::like(wanted, &data) != not {
                kept.push(entity);
            }
        }
        *found = kept;
        Ok(())
    }

    fn entity_data(&self, entity: &Entity, details: &Details) -> Result<Nbt> {
        let mut data = self.common_data(entity)?;
        data.insert("id".into(), entity.kind.as_str().into());
        if let Some(record) = details.items.get(&entity.id) {
            let items = self.items.as_ref().ok_or("Items are unavailable")?;
            data.append(&mut compound([
                ("Item", item_text::to_nbt(&record.stack, items)?),
                ("Age", Nbt::Short(record.age)),
                ("PickupDelay", Nbt::Short(record.pickup_delay)),
                ("Health", Nbt::Short(record.health)),
                ("Fire", Nbt::Short(record.fire_ticks)),
                ("OnGround", Nbt::Byte(i8::from(record.on_ground))),
                ("Motion", doubles(record.velocity)),
            ]));
        }
        if let Some(prop) = details.props.get(&entity.id) {
            let items = self.items.as_ref().ok_or("Items are unavailable")?;
            data.append(&mut prop.nbt(items)?);
        }
        if let Some(vehicle) = details.vehicles.get(&entity.id) {
            use crate::vehicles::Body;
            data.insert("Motion".into(), doubles(vehicle.velocity));
            data.insert("OnGround".into(), Nbt::Byte(i8::from(vehicle.on_ground)));
            match vehicle.kind.body() {
                Body::FurnaceCart => {
                    data.insert("Fuel".into(), Nbt::Short(vehicle.fuel as i16));
                    data.insert("PushX".into(), Nbt::Double(vehicle.push[0]));
                    data.insert("PushZ".into(), Nbt::Double(vehicle.push[1]));
                }
                Body::TntCart => {
                    data.insert("fuse".into(), Nbt::Int(vehicle.fuse));
                }
                Body::HopperCart => {
                    data.insert("Enabled".into(), Nbt::Byte(i8::from(vehicle.enabled)));
                }
                _ => {}
            }
            if vehicle.kind.hold().is_some() {
                let items = self.items.as_ref().ok_or("Items are unavailable")?;
                let held = vehicle.slots.iter().enumerate();
                let held = held.filter_map(|(slot, stack)| Some((slot, stack.as_ref()?)));
                let held = held
                    .map(|(slot, stack)| Ok(slotted(item_text::to_nbt(stack, items)?, slot)))
                    .collect::<Result<Vec<_>>>()?;
                data.insert("Items".into(), Nbt::list(held));
            }
        }
        if let Some(mob) = details.mobs.get(&entity.id) {
            for (field, name) in [
                ("health", "Health"),
                ("on_ground", "OnGround"),
                ("age", "Age"),
                ("fire", "Fire"),
                ("fall_distance", "fall_distance"),
                ("sheared", "Sheared"),
            ] {
                if name != "Sheared" || entity.kind == "minecraft:sheep" {
                    data.insert(name.into(), typed(&mob[field], name));
                }
            }
            let motion = ["motion_x", "motion_y", "motion_z"];
            let motion = motion.map(|axis| mob[axis].as_f64().unwrap_or_default());
            data.insert("Motion".into(), doubles(motion));
        }
        Ok(Nbt::Compound(data))
    }

    /// Stores changed data. What the server cannot change is refused as a whole.
    pub(super) async fn data_write(&self, target: &Target, old: &Nbt, new: Nbt) -> Result<()> {
        match target {
            Target::Storage(id) => {
                if new.fields().is_none() {
                    return Err("Expected a compound".into());
                }
                let mut ledger = self.ledger()?;
                ledger.storage.insert(id.clone(), new);
                ledger.mark();
                Ok(())
            }
            Target::Block(dimension, at) => {
                if changed(old, &new).iter().any(|field| field != "Items") {
                    return Err("This server can change only Items of blocks yet".into());
                }
                let items = self.items.as_ref().ok_or("Items are unavailable")?;
                // Everything that is not in the list any more is emptied.
                let mut slots = BTreeMap::new();
                for item in old.get("Items").map_or(&[][..], Nbt::items) {
                    slots.insert(slot(item)?, None);
                }
                for item in new.get("Items").map_or(&[][..], Nbt::items) {
                    slots.insert(slot(item)?, Some(item_text::from_nbt(item, items)?));
                }
                let world = self.world_in(*dimension).ok_or("World unavailable")?;
                if world.set_container_slots(self, *at, slots).await? {
                    Ok(())
                } else {
                    Err("The target block is not a block entity".into())
                }
            }
            Target::Entity(entity) if entity.is_player() => {
                Err("Unable to modify player data".into())
            }
            Target::Entity(entity) => self.entity_write(entity, old, &new).await,
        }
    }

    /// Everything but the tags of a minecart or boat.
    async fn vehicle_write(&self, entity: &Entity, fields: &[String], new: &Nbt) -> Result<()> {
        let items = self.items.as_ref().ok_or("Items are unavailable")?;
        let drops = self
            .drops_in(entity.dimension)
            .ok_or("Vehicles unavailable")?;
        let change = |vehicle: &mut crate::vehicles::Vehicle| {
            use crate::vehicles::Body;
            let body = vehicle.kind.body();
            for field in fields {
                let value = new
                    .get(field)
                    .ok_or_else(|| format!("This server cannot remove {field} from entities"))?;
                match field.as_str() {
                    "Pos" => vehicle.position = numbers(value)?,
                    "Motion" => vehicle.velocity = numbers(value)?,
                    "Rotation" => {
                        let [yaw, pitch] = numbers(value)?;
                        (vehicle.yaw, vehicle.pitch) = (yaw as f32, pitch as f32);
                    }
                    "Fuel" if body == Body::FurnaceCart => {
                        vehicle.fuel = number(value)?.clamp(0.0, 32767.0) as _;
                    }
                    "PushX" if body == Body::FurnaceCart => vehicle.push[0] = number(value)?,
                    "PushZ" if body == Body::FurnaceCart => vehicle.push[1] = number(value)?,
                    "fuse" if body == Body::TntCart => {
                        vehicle.fuse = number(value)?.clamp(-1.0, 32767.0) as _;
                    }
                    "Enabled" if body == Body::HopperCart => {
                        vehicle.enabled = number(value)? != 0.0;
                    }
                    "Items" if vehicle.kind.hold().is_some() => {
                        vehicle.slots.fill(None);
                        for item in value.items() {
                            if let Some(place) = vehicle.slots.get_mut(slot(item)?) {
                                *place = Some(item_text::from_nbt(item, items)?);
                            }
                        }
                    }
                    _ => {
                        return Err(
                            format!("This server cannot change {field} of entities yet").into()
                        );
                    }
                }
            }
            Ok(())
        };
        if !drops.rewrite(entity.id, change).await? {
            return Err(format!("{} is gone", entity.name).into());
        }
        Ok(())
    }

    /// Everything but the tags of a frame, painting, stand, crystal or display.
    async fn prop_write(&self, entity: &Entity, fields: &[String], new: &Nbt) -> Result<()> {
        let drops = self
            .drops_in(entity.dimension)
            .ok_or("Entities unavailable")?;
        let change = |prop: &mut crate::props::Prop, words: &crate::props::Lexicon<'_>| {
            for field in fields {
                let value = new.get(field);
                match (field.as_str(), value) {
                    ("UUID" | "id", _) | ("Pos" | "Rotation", None) => {
                        return Err(format!("This server cannot change {field} of entities").into());
                    }
                    ("Pos", Some(value)) => {
                        let turn = [prop.yaw, prop.pitch];
                        prop.place(numbers(value)?, turn, words.data);
                    }
                    ("Rotation", Some(value)) => {
                        let turn = numbers(value)?.map(|angle| angle as f32);
                        prop.place(prop.position, turn, words.data);
                    }
                    _ => prop.set(field, value, words)?,
                }
            }
            Ok(())
        };
        if !drops.rewrite_prop(entity.id, change).await? {
            return Err(format!("{} is gone", entity.name).into());
        }
        Ok(())
    }

    async fn entity_write(&self, entity: &Entity, old: &Nbt, new: &Nbt) -> Result<()> {
        let prop = crate::props::Body::named(&entity.kind).is_some();
        let vehicle = prop || crate::vehicles::Kind::named(&entity.kind).is_some();
        if vehicle {
            let mut fields = changed(old, new);
            fields.retain(|field| field != "Tags");
            if !fields.is_empty() {
                if prop {
                    self.prop_write(entity, &fields, new).await?;
                } else {
                    self.vehicle_write(entity, &fields, new).await?;
                }
            }
        }
        let mut edit = MobEdit::default();
        let mut tags = None;
        let mut any = false;
        let mut stack = None;
        for field in changed(old, new) {
            if vehicle && field != "Tags" {
                continue;
            }
            let Some(value) = new.get(&field) else {
                return Err(format!("This server cannot remove {field} from entities").into());
            };
            match field.as_str() {
                "Tags" => {
                    let names = value.items().iter();
                    let names =
                        names.map(|name| Ok(name.text().ok_or("Expected a string")?.to_owned()));
                    tags = Some(names.collect::<Result<Vec<_>>>()?);
                    continue;
                }
                "Item" if entity.kind == "minecraft:item" => {
                    let items = self.items.as_ref().ok_or("Items are unavailable")?;
                    stack = Some(item_text::from_nbt(value, items)?);
                    continue;
                }
                "Pos" => edit.position = Some(numbers(value)?),
                "Motion" => edit.velocity = Some(numbers(value)?),
                "Rotation" => edit.rotation = Some(numbers(value)?.map(|angle| angle as f32)),
                "Health" => edit.health = Some(number(value)? as f32),
                "Age" => edit.age = Some(number(value)? as i32),
                "Fire" => edit.fire = Some(number(value)? as i32),
                "Sheared" => edit.sheared = Some(number(value)? != 0.0),
                _ => {
                    return Err(format!("This server cannot change {field} of entities yet").into());
                }
            }
            any = true;
        }
        if any {
            let mobs = self
                .mobs_in(entity.dimension)
                .filter(|mobs| mobs.contains(entity.id))
                .ok_or("This server can change only mobs yet")?;
            mobs.edit_all(vec![entity.id], edit).await?;
        }
        if let Some(stack) = stack {
            let drops = self.drops_in(entity.dimension).ok_or("Items unavailable")?;
            drops.plugin_set_item(entity.id, stack).await?;
        }
        if let Some(tags) = tags {
            self.change_board(|board| {
                board.forget(entity.uuid);
                for tag in &tags {
                    board.add_tag(entity.uuid, false, tag);
                }
                Ok(())
            })?;
        }
        Ok(())
    }

    /// An entity that is born with some data.
    pub(super) async fn summon_with(
        &self,
        kind: &str,
        dimension: Dimension,
        at: [f64; 3],
        nbt: &Nbt,
    ) -> Result<Entity> {
        let mut fields = nbt.fields().ok_or("Expected a compound")?.clone();
        // The game takes the kind and the place from the words before.
        fields.remove("id");
        fields.remove("Pos");
        let kind = namespaced(kind);
        let entity = match kind.as_str() {
            "minecraft:item" => {
                let items = self.items.as_ref().ok_or("Items are unavailable")?;
                let item = fields.remove("Item").ok_or("Unable to summon entity")?;
                let stack = item_text::from_nbt(&item, items)?;
                let key = zerqon_world::DropKey::new(uuid::Uuid::new_v4());
                let place = crate::players::Position {
                    xyz: at,
                    yaw: 0.0,
                    pitch: 0.0,
                    on_ground: false,
                };
                let mut record = crate::item_drops::death_record(key, stack, place);
                record.position = at;
                record.velocity = match fields.remove("Motion") {
                    Some(motion) => numbers(&motion)?,
                    None => [0.0; 3],
                };
                for (name, target) in [
                    ("PickupDelay", &mut record.pickup_delay),
                    ("Age", &mut record.age),
                ] {
                    if let Some(value) = fields.remove(name) {
                        *target = number(&value)?.clamp(-32768.0, 32767.0) as i16;
                    } else {
                        *target = 0;
                    }
                }
                let before: Vec<_> = self.entities_in(dimension).await?;
                self.paper_items_drop(dimension, vec![record]).await?;
                let after = self.entities_in(dimension).await?;
                after
                    .into_iter()
                    .filter(|entity| entity.kind == kind && entity.xyz == at)
                    .find(|entity| before.iter().all(|old| old.id != entity.id))
                    .ok_or("Unable to summon entity")?
            }
            "minecraft:tnt" => {
                let fuse = fields
                    .remove("fuse")
                    .map_or(Ok(80.0), |fuse| number(&fuse))?;
                let tnt = self.tnt_in(dimension).ok_or("TNT simulation unavailable")?;
                let id = tnt.summon(at, fuse.clamp(0.0, 32767.0) as u16).await?;
                let found = self.entities_in(dimension).await?;
                let mut found = found.into_iter();
                found
                    .find(|entity| entity.id == id)
                    .ok_or("Unable to summon entity")?
            }
            _ => self.summon_at(&kind, dimension, at).await?,
        };
        let target = Target::Entity(Box::new(entity.clone()));
        let old = self.data_read(&target).await?;
        let mut new = old.clone();
        merge(new.fields_mut().ok_or("Expected a compound")?, &fields);
        if new != old
            && let Err(error) = self.data_write(&target, &old, new).await
        {
            // An entity that differs from what was asked for is worse than none.
            self.discard(&entity).await?;
            return Err(error);
        }
        Ok(entity)
    }

    async fn discard(&self, entity: &Entity) -> Result<()> {
        if let Some(mobs) = self
            .mobs_in(entity.dimension)
            .filter(|mobs| mobs.contains(entity.id))
        {
            let edit = MobEdit {
                remove: true,
                ..MobEdit::default()
            };
            mobs.edit_all(vec![entity.id], edit).await?;
        }
        let vehicle = crate::vehicles::Kind::named(&entity.kind).is_some();
        let prop = crate::props::Body::named(&entity.kind).is_some();
        if vehicle || prop || entity.kind == "minecraft:item" {
            let drops = self.drops_in(entity.dimension).ok_or("Items unavailable")?;
            drops.remove(&[entity.id].into()).await?;
        }
        Ok(())
    }

    pub(super) async fn data_command(
        &self,
        source: CommandSource<'_>,
        command: &Builtin,
        args: &[String],
    ) -> Result<Vec<String>> {
        let Some((action, mut args)) = args.split_first() else {
            return usage(command);
        };
        let (target, old) = self.data_target(source, &mut args).await?;
        let name = target.name();
        let mut new = old.clone();
        let count = match (action.as_str(), args) {
            ("get", []) => {
                outcome(1);
                return Ok(vec![format!(
                    "{name} has the following data: {}",
                    snbt::show(&old)
                )]);
            }
            ("get", [path, scale @ ..]) if scale.len() < 2 => {
                let found = NbtPath::parse(path)?;
                let found = found.get(&old);
                let [value] = found.as_slice() else {
                    return Err(match found.len() {
                        0 => format!("Found no elements matching {path}"),
                        _ => "This path leads to more than one value".into(),
                    }
                    .into());
                };
                if let Some(scale) = scale.first() {
                    let value = number(value)
                        .map_err(|_| format!("Can't get {path}; only numeric tags are allowed"))?;
                    let factor = scale.parse::<f64>()?;
                    let result = (value * factor).floor() as i32;
                    outcome(result);
                    return Ok(vec![format!(
                        "{path} on {name} after scale factor of {factor:.2} is {result}"
                    )]);
                }
                outcome(size(value));
                return Ok(vec![format!(
                    "{name} has the following contents: {}",
                    snbt::show(value)
                )]);
            }
            ("merge", [value]) => {
                let value = snbt::parse(value)?;
                let (Some(new), Some(value)) = (new.fields_mut(), value.fields()) else {
                    return Err("Expected a compound".into());
                };
                merge(new, value);
                1
            }
            ("remove", [path]) => NbtPath::parse(path)?.remove(&mut new),
            ("modify", [path, how, rest @ ..]) => {
                self.modify(source, &mut new, path, how, rest).await?
            }
            _ => return usage(command),
        };
        if count == 0 || new == old {
            return Err(
                "Nothing changed. The specified properties already have these values".into(),
            );
        }
        self.data_write(&target, &old, new).await?;
        outcome(count);
        Ok(vec![format!("Modified the data of {name}")])
    }

    async fn modify(
        &self,
        source: CommandSource<'_>,
        data: &mut Nbt,
        path: &str,
        how: &str,
        mut args: &[String],
    ) -> Result<usize> {
        let path = NbtPath::parse(path)?;
        let mut take = || -> Result<&String> {
            let (first, rest) = args.split_first().ok_or("Unknown or incomplete command")?;
            args = rest;
            Ok(first)
        };
        let index = match how {
            "append" => -1,
            "prepend" => 0,
            "insert" => take()?.parse::<i64>()?,
            "set" | "merge" => 0,
            _ => {
                return Err(
                    format!("Expected append, insert, merge, prepend or set, not {how}").into(),
                );
            }
        };
        let from = take()?.as_str();
        let values: Vec<Nbt> = match from {
            "value" => {
                let text = take()?;
                if !args.is_empty() {
                    return Err("Unexpected words after the value".into());
                }
                vec![snbt::parse(text)?]
            }
            "from" | "string" => {
                let (_, other) = self.data_target(source, &mut args).await?;
                let (found, rest) = match args {
                    [] => (vec![other], args),
                    [from, rest @ ..] => {
                        let found = NbtPath::parse(from)?;
                        let found: Vec<_> = found.get(&other).into_iter().cloned().collect();
                        if found.is_empty() {
                            return Err(format!("Found no elements matching {from}").into());
                        }
                        (found, rest)
                    }
                };
                match (from, rest) {
                    ("from", []) => found,
                    ("string", cut) if cut.len() < 3 => {
                        let mut out = Vec::new();
                        for value in found {
                            out.push(Nbt::Text(cut_text(&value, cut)?));
                        }
                        out
                    }
                    _ => return Err("Unexpected words after the path".into()),
                }
            }
            _ => return Err(format!("Expected from, string or value, not {from}").into()),
        };
        match how {
            "set" => {
                let last = values.last().ok_or("There is no value to set")?;
                path.set(data, last)
            }
            "merge" => path.change(data, &mut |place| {
                if *place == Nbt::End {
                    *place = Nbt::Compound(Fields::new());
                }
                let place = place.fields_mut().ok_or("Expected a compound")?;
                for value in &values {
                    merge(place, value.fields().ok_or("Expected a compound")?);
                }
                Ok(())
            }),
            _ => path.change(data, &mut |place| {
                if *place == Nbt::End {
                    *place = Nbt::List(Kind::List, Vec::new());
                }
                let Nbt::List(kind, list) = place else {
                    return Err("Expected a list".into());
                };
                // An array takes only its own kind of number.
                let fitted = values.iter().map(|value| value.fitted(*kind));
                let fitted: Option<Vec<_>> = fitted.collect();
                let fitted = fitted.ok_or("Expected a number")?;
                let length = list.len() as i64;
                let at = if index < 0 { length + index + 1 } else { index };
                let at = usize::try_from(at)
                    .ok()
                    .filter(|at| *at <= list.len())
                    .ok_or_else(|| format!("Invalid list index: {index}"))?;
                list.splice(at..at, fitted);
                Ok(())
            }),
        }
    }

    /// `/execute if data`: how many places the path leads to.
    pub(super) async fn data_count(
        &self,
        source: CommandSource<'_>,
        words: &[String],
    ) -> Result<i32> {
        let mut args = words;
        let read = self.data_target(source, &mut args);
        let (_, data) = match read.await {
            Ok(found) => found,
            Err(error) if crate::managed_tasks::is_cancelled(error.as_ref()) => return Err(error),
            // No such block or entity has no data either.
            Err(_) => return Ok(0),
        };
        let [path] = args else {
            return Err("Expected one path".into());
        };
        Ok(NbtPath::parse(path)?.get(&data).len() as i32)
    }

    /// `/execute store result storage ...`.
    pub(super) async fn data_store(
        &self,
        target: &Target,
        path: &NbtPath,
        value: Nbt,
    ) -> Result<()> {
        let old = self.data_read(target).await?;
        let mut new = old.clone();
        path.set(&mut new, &value)?;
        if new != old {
            self.data_write(target, &old, new).await?;
        }
        Ok(())
    }

    /// `/execute if function`: whether what it returned is not zero.
    pub(super) async fn function_holds(
        &self,
        source: CommandSource<'_>,
        name: &str,
    ) -> Result<bool> {
        let command = find("function").ok_or(UNKNOWN)?;
        let name = [name.to_owned()];
        let run = Box::pin(self.function_command(source, command, &name));
        let (answer, result, _) = collect(true, run).await;
        answer?;
        Ok(matches!(result, super::execute::Outcome::Done(value) if value != 0))
    }
}

fn slot(item: &Nbt) -> Result<usize> {
    let slot = item.get("Slot").and_then(Nbt::number);
    let slot = slot.filter(|slot| (0.0..256.0).contains(slot));
    Ok(slot.ok_or("An item needs a Slot")? as usize)
}

fn slotted(mut item: Nbt, slot: usize) -> Nbt {
    if let Some(fields) = item.fields_mut() {
        fields.insert("Slot".into(), Nbt::Byte(slot as i8));
    }
    item
}

/// The fields that differ.
fn changed(old: &Nbt, new: &Nbt) -> Vec<String> {
    let empty = Fields::new();
    let (old, new) = (
        old.fields().unwrap_or(&empty),
        new.fields().unwrap_or(&empty),
    );
    let mut fields: Vec<_> = old.keys().chain(new.keys()).cloned().collect();
    fields.sort();
    fields.dedup();
    fields.retain(|field| old.get(field) != new.get(field));
    fields
}

fn number(value: &Nbt) -> Result<f64> {
    let number = value.number().filter(|number| number.is_finite());
    Ok(number.ok_or_else(|| format!("Expected a number, not {}", snbt::show(value)))?)
}

fn numbers<const N: usize>(value: &Nbt) -> Result<[f64; N]> {
    let list: Vec<f64> = value.items().iter().map(number).collect::<Result<_>>()?;
    Ok(list
        .try_into()
        .map_err(|_| format!("Expected {N} numbers"))?)
}

/// What `/data get` answers to `/execute store result`.
fn size(value: &Nbt) -> i32 {
    let size = match value {
        Nbt::List(_, list) => list.len(),
        Nbt::Compound(fields) => fields.len(),
        Nbt::Text(text) => text.encode_utf16().count(),
        value => return value.number().unwrap_or_default().floor() as i32,
    };
    i32::try_from(size).unwrap_or(i32::MAX)
}

/// Letters `start` to `end`, counted from the end when negative.
fn cut_text(value: &Nbt, cut: &[String]) -> Result<String> {
    let text: Vec<char> = match value {
        Nbt::Text(text) => text.chars().collect(),
        Nbt::List(..) | Nbt::Compound(_) => {
            return Err("Expected a value, not a list or a compound".into());
        }
        // The type is not a part of the text.
        Nbt::Byte(value) => value.to_string().chars().collect(),
        value => value.json().to_string().chars().collect(),
    };
    let place = |word: Option<&String>, usual: usize| -> Result<usize> {
        let Some(word) = word else {
            return Ok(usual);
        };
        let at = word.parse::<i64>()?;
        let at = if at < 0 { text.len() as i64 + at } else { at };
        usize::try_from(at)
            .ok()
            .filter(|at| *at <= text.len())
            .ok_or_else(|| "Invalid substring indices".into())
    };
    let (start, end) = (place(cut.first(), 0)?, place(cut.get(1), text.len())?);
    if start > end {
        return Err("Invalid substring indices".into());
    }
    Ok(text[start..end].iter().collect())
}

#[cfg(test)]
mod tests {
    use super::*;

    macro_rules! json {
        ($($any:tt)*) => { Nbt::from(&serde_json::json!($($any)*)) };
    }

    #[test]
    fn strings_are_cut_and_sizes_counted() {
        let words =
            |text: &str| -> Vec<String> { text.split_whitespace().map(str::to_owned).collect() };
        let text = json!("hello");
        assert_eq!(cut_text(&text, &words("1 3")).unwrap(), "el");
        assert_eq!(cut_text(&text, &words("-2")).unwrap(), "lo");
        assert_eq!(cut_text(&json!(12), &[]).unwrap(), "12");
        assert!(cut_text(&text, &words("3 1")).is_err());
        assert!(cut_text(&text, &words("9")).is_err());
        assert_eq!(
            [
                json!([1, 2]),
                json!({"a": 1}),
                json!("abc"),
                json!(-1.5),
                json!(true)
            ]
            .map(|value| size(&value)),
            [2, 1, 3, -2, 1]
        );
        assert_eq!(
            changed(&json!({"a": 1, "b": [1]}), &json!({"a": 1, "c": 2})),
            ["b", "c"]
        );
    }
}
