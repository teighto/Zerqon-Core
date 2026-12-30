//! /give and /item, and the tests of items that other commands use.
use super::{
    data::Target,
    select::{Entity, namespaced},
    *,
};
use crate::{
    item_drops, item_text, nbt::Nbt, nbt_path::like, player_inventory::PluginChange, snbt,
};
use std::collections::BTreeMap;
use zerqon_inventory::{ComponentId, ComponentValue, ItemId, ItemStack, Slot};

/// `stick`, `#minecraft:logs[damage=3]` or `*`.
#[derive(Clone, Default)]
pub(super) struct ItemTest {
    items: Option<HashSet<ItemId>>,
    count: Option<u8>,
    exact: Vec<(ComponentId, ComponentValue)>,
    present: Vec<ComponentId>,
    /// Fields that the custom data has to hold.
    data: Option<Nbt>,
}

impl ItemTest {
    pub(super) fn holds(&self, stack: &ItemStack) -> bool {
        let added = stack.patch().added();
        self.items
            .as_ref()
            .is_none_or(|items| items.contains(&stack.item()))
            && self.count.is_none_or(|count| count == stack.count())
            && self.present.iter().all(|id| added.contains_key(id))
            && self
                .exact
                .iter()
                .all(|(id, value)| added.get(id) == Some(value))
            && self.data.as_ref().is_none_or(|wanted| {
                added.values().any(|value| match value {
                    ComponentValue::CustomData(bytes) => {
                        Nbt::decode(&mut &**bytes).is_ok_and(|data| like(wanted, &data))
                    }
                    _ => false,
                })
            })
    }
}

/// The places that a name such as `armor.*` stands for, in the order of Bukkit.
pub(super) fn slots(name: &str, selected: usize) -> Result<Vec<usize>> {
    let unknown = || format!("Unknown slot '{name}'");
    let place = |first: usize, size: usize, word: &str| -> Result<Vec<usize>> {
        if word == "*" {
            return Ok((first..first + size).collect());
        }
        let index = word.parse::<usize>().ok().filter(|index| *index < size);
        Ok(vec![first + index.ok_or_else(unknown)?])
    };
    Ok(match name.split_once('.') {
        None if name == "weapon" => vec![selected],
        Some(("container", index)) => place(0, 54, index)?,
        Some(("hotbar", index)) => place(0, 9, index)?,
        Some(("inventory", index)) => place(9, 27, index)?,
        Some(("weapon", "mainhand")) => vec![selected],
        Some(("weapon", "offhand")) => vec![40],
        Some(("weapon", "*")) => vec![selected, 40],
        Some(("armor", part)) => match part {
            "feet" => vec![36],
            "legs" => vec![37],
            "chest" => vec![38],
            "head" => vec![39],
            "*" => vec![39, 38, 37, 36],
            _ => return Err(unknown().into()),
        },
        _ => return Err(unknown().into()),
    })
}

impl State {
    pub(super) fn item_test(&self, text: &str) -> Result<ItemTest> {
        let catalog = self.items.as_ref().ok_or("Items are unavailable")?;
        let (name, parts) = item_text::split(text)?;
        let mut test = ItemTest::default();
        match (name, name.strip_prefix('#')) {
            ("*", _) => {}
            (_, Some(tag)) => {
                let tag = namespaced(tag);
                let data = self.data.as_ref().ok_or("Tags are unavailable")?;
                let names = data
                    .item_tag(&tag)
                    .ok_or_else(|| format!("Unknown item tag '{tag}'"))?;
                let names = names.iter().filter_map(|name| catalog.item_id(name));
                test.items = Some(names.collect());
            }
            _ => {
                let name = namespaced(name);
                let id = catalog
                    .item_id(&name)
                    .ok_or_else(|| format!("Unknown item '{name}'"))?;
                test.items = Some([id].into());
            }
        }
        for part in parts {
            if let Some((key, value)) = part.split_once('~') {
                if namespaced(key.trim()) != "minecraft:custom_data" {
                    return Err(format!("This server cannot test {key} with '~' yet").into());
                }
                test.data = Some(snbt::parse(value)?);
            } else if let Some((key, value)) = part.split_once('=') {
                if namespaced(key.trim()) == "minecraft:count" {
                    test.count = Some(value.trim().parse()?);
                    continue;
                }
                let sample = item_text::parse(&format!("stone[{part}]"), catalog)?;
                let values = sample.patch().added().iter();
                test.exact
                    .extend(values.map(|(id, value)| (*id, value.clone())));
            } else {
                let name = namespaced(part);
                let id = catalog
                    .component_id(&name)
                    .ok_or_else(|| format!("Unknown item component '{name}'"))?;
                test.present.push(id);
            }
        }
        Ok(test)
    }

    pub(super) async fn give_command(
        &self,
        source: CommandSource<'_>,
        command: &Builtin,
        args: &[String],
    ) -> Result<Vec<String>> {
        let (target, item, count) = match args {
            [target, item] => (target, item, 1),
            [target, item, count] => (target, item, count.parse::<u32>()?),
            _ => return usage(command),
        };
        let catalog = self.items.as_ref().ok_or("Items are unavailable")?;
        let stack = item_text::parse(item, catalog)?;
        if count == 0 {
            return Err("Integer must not be less than 1, found 0".into());
        }
        let most = u32::from(catalog.effective_max_stack(&stack)?);
        if count > most * 100 {
            return Err(format!("Can't give more than {} of {item}", most * 100).into());
        }
        let players = self.select_players(source, target).await?;
        let inventories = self
            .inventories
            .as_ref()
            .ok_or("Inventory service unavailable")?;
        for player in &players {
            let left = inventories
                .give_stack(player.uuid, player.id, stack.clone(), count)
                .await?;
            // What does not fit lies at the feet, as in the original.
            let mut records = Vec::new();
            let mut rest = left;
            while rest > 0 {
                let part = rest.min(most);
                rest -= part;
                let key = zerqon_world::DropKey::new(uuid::Uuid::new_v4());
                let stack = stack.with_count(part as u8)?;
                let mut record = item_drops::death_record(key, stack, player.position);
                record.position = player.position.xyz;
                record.velocity = [0.0, 0.2, 0.0];
                records.push(record);
            }
            if !records.is_empty() {
                self.paper_items_drop(player.dimension, records).await?;
            }
        }
        outcome(players.len());
        let whom = match players.as_slice() {
            [player] => player.name.clone(),
            _ => format!("{} players", players.len()),
        };
        let name = item_text::split(item)?.0;
        Ok(vec![format!("Gave {count} {name} to {whom}")])
    }

    /// The stacks in the named places. A block without them has none.
    pub(super) async fn stacks_at(
        &self,
        target: &Target,
        name: &str,
    ) -> Result<BTreeMap<usize, Slot>> {
        match target {
            Target::Entity(entity) if entity.is_player() => {
                let inventories = self.inventories.as_ref().ok_or("Inventory unavailable")?;
                let (all, selected) = inventories.plugin_slots(entity.uuid)?;
                let mut found = BTreeMap::new();
                for slot in slots(name, usize::from(selected))? {
                    if let Some(stack) = all.get(slot) {
                        found.insert(slot, stack.clone());
                    }
                }
                Ok(found)
            }
            Target::Entity(entity) => {
                Err(format!("This server cannot reach the items of {} yet", entity.name).into())
            }
            Target::Block(dimension, at) => {
                let world = self.world_in(*dimension).ok_or("World unavailable")?;
                let (block, record) = world.block_record(*at).await?;
                let items = self.items.as_ref().ok_or("Items are unavailable")?;
                let kind = world
                    .data
                    .container_key(block)
                    .ok_or("The target block is not a container")?;
                let size = crate::menus::container_slots(kind);
                let all = match record {
                    Some(record) => {
                        let id = world.storage().uuid()?;
                        crate::menus::decode_container_state(&record, id, *at, kind, items)?.0
                    }
                    None => vec![None; size],
                };
                if !name.starts_with("container.") {
                    return Err(format!("The target does not have slot {name}").into());
                }
                Ok(slots(name, 0)?
                    .into_iter()
                    .filter_map(|slot| Some((slot, all.get(slot)?.clone())))
                    .collect())
            }
            Target::Storage(_) => Err("Expected block or entity".into()),
        }
    }

    pub(super) async fn put_stack(&self, target: &Target, name: &str, stack: Slot) -> Result<bool> {
        let places = self.stacks_at(target, name).await?;
        let Some((slot, old)) = places.first_key_value().filter(|_| places.len() == 1) else {
            return Err(format!("The target does not have slot {name}").into());
        };
        if *old == stack {
            return Ok(true); // accepted, though nothing changes
        }
        let slots = BTreeMap::from([(*slot, stack)]);
        match target {
            Target::Entity(entity) => {
                let inventories = self.inventories.as_ref().ok_or("Inventory unavailable")?;
                let change = PluginChange {
                    slots,
                    ..PluginChange::default()
                };
                inventories
                    .plugin_change(entity.uuid, entity.id, change)
                    .await?;
                Ok(true)
            }
            Target::Block(dimension, at) => {
                let world = self.world_in(*dimension).ok_or("World unavailable")?;
                world.set_container_slots(self, *at, slots).await
            }
            Target::Storage(_) => Ok(false),
        }
    }

    /// `block x y z` or `entity name`, taken from the start of the words.
    async fn item_targets(
        &self,
        source: CommandSource<'_>,
        args: &mut &[String],
    ) -> Result<Vec<Target>> {
        let kind = args.first().ok_or("Unknown or incomplete command")?;
        let Some((words, rest)) = args.split_at_checked(super::data::width(kind)?) else {
            return Err("Unknown or incomplete command".into());
        };
        *args = rest;
        if kind == "entity" {
            let found: Vec<Entity> = self.select_entities(source, &words[1]).await?;
            return Ok(found
                .into_iter()
                .map(|entity| Target::Entity(Box::new(entity)))
                .collect());
        }
        if kind == "storage" {
            return Err("Expected block or entity".into());
        }
        let frame = self.frame(source)?;
        Ok(vec![self.target_at(source, &frame, words).await?])
    }

    /// `/execute if items`: how many items pass the test.
    pub(super) async fn item_count(
        &self,
        source: CommandSource<'_>,
        words: &[String],
    ) -> Result<i32> {
        let mut args = words;
        let targets = self.item_targets(source, &mut args).await?;
        let [name, test] = args else {
            return Err("Unknown or incomplete command".into());
        };
        let test = self.item_test(test)?;
        let mut count = 0_i32;
        for target in &targets {
            let found = self.stacks_at(target, name).await?;
            for stack in found.values().flatten().filter(|stack| test.holds(stack)) {
                count = count.saturating_add(i32::from(stack.count()));
            }
        }
        Ok(count)
    }

    pub(super) async fn item_command(
        &self,
        source: CommandSource<'_>,
        command: &Builtin,
        args: &[String],
    ) -> Result<Vec<String>> {
        let Some((action, mut rest)) = args.split_first() else {
            return usage(command);
        };
        if action != "replace" {
            return Err("This server supports only /item replace yet".into());
        }
        let targets = self.item_targets(source, &mut rest).await?;
        let [name, how, tail @ ..] = rest else {
            return usage(command);
        };
        let mut rest = tail;
        let stack = match how.as_str() {
            "with" => {
                let (item, count) = match rest {
                    [item] => (item, 1),
                    [item, count] => (item, count.parse::<u8>()?),
                    _ => return usage(command),
                };
                let catalog = self.items.as_ref().ok_or("Items are unavailable")?;
                if matches!(item.as_str(), "air" | "minecraft:air") {
                    None
                } else {
                    let stack = item_text::parse(item, catalog)?;
                    if !(1..=catalog.effective_max_stack(&stack)?).contains(&count) {
                        return Err(format!("{item} cannot be stacked to {count}").into());
                    }
                    Some(stack.with_count(count)?)
                }
            }
            "from" => {
                let from = self.item_targets(source, &mut rest).await?;
                let ([from], [slot]) = (from.as_slice(), rest) else {
                    return usage(command);
                };
                let found = self.stacks_at(from, slot).await?;
                match <[Slot; 1]>::try_from(found.into_values().collect::<Vec<_>>()) {
                    Ok([stack]) => stack,
                    Err(_) => return Err(format!("The source does not have slot {slot}").into()),
                }
            }
            _ => return usage(command),
        };
        let mut count = 0;
        for target in &targets {
            count += usize::from(self.put_stack(target, name, stack.clone()).await?);
        }
        if count == 0 {
            return Err(format!("No targets accepted item into slot {name}").into());
        }
        outcome(count);
        Ok(vec![format!(
            "Replaced a slot on {count} {}",
            if count == 1 { "target" } else { "targets" }
        )])
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn slots_have_the_places_of_the_inventory() {
        for (name, wanted) in [
            ("weapon", vec![3]),
            ("weapon.offhand", vec![40]),
            ("hotbar.8", vec![8]),
            ("inventory.0", vec![9]),
            ("container.35", vec![35]),
            ("armor.*", vec![39, 38, 37, 36]),
        ] {
            assert_eq!(slots(name, 3).unwrap(), wanted, "{name}");
        }
        assert_eq!(slots("hotbar.*", 0).unwrap().len(), 9);
        for wrong in ["hotbar.9", "head", "armor", "armor.tail", "container.-1"] {
            assert!(slots(wrong, 0).is_err(), "{wrong}");
        }
    }
}
