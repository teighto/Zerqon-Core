//! Advancements: what they ask for, how they hang together and how clients see them.
use crate::{Result, item_text, nbt::Nbt, rich_text};
use serde_json::{Value, json};
use std::{
    collections::{BTreeMap, BTreeSet, HashMap},
    io::Read,
    sync::LazyLock,
};
use zerqon_inventory::{ItemCatalog, ItemId};
use zerqon_protocol::codec::{put_string, put_varint};

pub(crate) mod judge;
mod layout;
pub(crate) mod progress;

pub(crate) use progress::Progress;

type Raw = BTreeMap<String, Value>;

/// The advancements of the game and the English words of their titles.
static VANILLA: LazyLock<(Raw, BTreeMap<String, String>)> = LazyLock::new(|| {
    let packed = include_bytes!("../crates/zerqon-blocks/assets/advancements-26.3.json.zlib");
    let mut text = String::new();
    let read = flate2::read::ZlibDecoder::new(&packed[..]).read_to_string(&mut text);
    let mut data: Value = read
        .ok()
        .and_then(|_| serde_json::from_str(&text).ok())
        .unwrap_or_default();
    (
        serde_json::from_value(data["advancements"].take()).unwrap_or_default(),
        serde_json::from_value(data["texts"].take()).unwrap_or_default(),
    )
});

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Frame {
    Task,
    Challenge,
    Goal,
}

#[derive(Debug)]
pub(crate) struct Display {
    pub title: Value,
    pub description: Value,
    pub icon: Value,
    pub frame: Frame,
    pub announces: bool,
    pub toast: bool,
    pub hidden: bool,
    pub background: Option<String>,
    pub place: (f32, f32),
}

impl Display {
    /// The icon. A few have parts that only change their look.
    pub(crate) fn item(&self, items: &ItemCatalog) -> Result<zerqon_inventory::ItemStack> {
        let mut icon = self.icon.clone();
        item_text::from_nbt(&Nbt::from(&icon), items).or_else(|_| {
            if let Some(fields) = icon.as_object_mut() {
                fields.remove("components");
            }
            item_text::from_nbt(&Nbt::from(&icon), items)
        })
    }
}

#[derive(Debug)]
pub(crate) struct Criterion {
    pub name: String,
    pub trigger: String,
    pub conditions: Value,
}

#[derive(Debug)]
pub(crate) struct Advancement {
    pub id: String,
    pub parent: Option<usize>,
    pub children: Vec<usize>,
    pub display: Option<Display>,
    pub criteria: Vec<Criterion>,
    /// One name of every group has to be reached.
    pub requirements: Vec<Vec<String>>,
    pub rewards: Value,
    /// The advancement as clients read it.
    body: Vec<u8>,
}

/// A criterion of an advancement.
pub(crate) type Goal = (usize, usize);

#[derive(Default)]
pub(crate) struct Tree {
    pub list: Vec<Advancement>,
    by_id: HashMap<String, usize>,
    by_trigger: HashMap<String, Vec<Goal>>,
    /// Goals that a single kind of item reaches when it is picked up.
    by_item: HashMap<ItemId, Vec<Goal>>,
    /// The other goals about the inventory.
    pub about_items: Vec<Goal>,
}

impl Tree {
    /// Puts the advancements of data packs over those of the game.
    pub(crate) fn load(
        items: &ItemCatalog,
        tag: &dyn Fn(&str) -> Vec<String>,
        packs: &Raw,
    ) -> Self {
        let mut raw = VANILLA.0.clone();
        raw.extend(packs.iter().map(|(id, value)| (id.clone(), value.clone())));
        let mut tree = Self::default();
        for (id, value) in &raw {
            match read(id, value) {
                Ok(advancement) => {
                    tree.by_id.insert(id.clone(), tree.list.len());
                    tree.list.push(advancement);
                }
                Err(error) => tracing::warn!(%id, %error, "Advancement was not loaded"),
            }
        }
        // Without its parent an advancement cannot be reached.
        loop {
            let lost: BTreeSet<_> = tree
                .list
                .iter()
                .filter(|one| {
                    let parent = raw[&one.id]["parent"].as_str().map(named);
                    parent.is_some_and(|parent| !tree.by_id.contains_key(&parent))
                })
                .map(|one| one.id.clone())
                .collect();
            if lost.is_empty() {
                break;
            }
            tracing::warn!(?lost, "Advancements without a parent were left out");
            tree.list.retain(|one| !lost.contains(&one.id));
            let ids = tree.list.iter().enumerate();
            tree.by_id = ids.map(|(index, one)| (one.id.clone(), index)).collect();
        }
        for index in 0..tree.list.len() {
            let parent = raw[&tree.list[index].id]["parent"].as_str().map(named);
            if let Some(parent) = parent.and_then(|parent| tree.by_id.get(&parent).copied()) {
                tree.list[index].parent = Some(parent);
                tree.list[parent].children.push(index);
            }
        }
        layout::arrange(&mut tree.list);
        for index in 0..tree.list.len() {
            let parent = tree.list[index]
                .parent
                .map(|parent| tree.list[parent].id.clone());
            let body = encode(&tree.list[index], parent.as_deref(), items);
            match body {
                Ok(body) => tree.list[index].body = body,
                Err(error) => {
                    let id = &tree.list[index].id;
                    tracing::warn!(%id, %error, "Advancement cannot be shown");
                }
            }
            tree.sort_goals(index, items, tag);
        }
        tree
    }

    fn sort_goals(&mut self, index: usize, items: &ItemCatalog, tag: &dyn Fn(&str) -> Vec<String>) {
        for (place, criterion) in self.list[index].criteria.iter().enumerate() {
            let goal = (index, place);
            if criterion.trigger != "inventory_changed" {
                let list = self.by_trigger.entry(criterion.trigger.clone());
                list.or_default().push(goal);
                continue;
            }
            match simple_items(&criterion.conditions, tag) {
                Some(names) => {
                    for item in names.iter().filter_map(|name| items.item_id(name)) {
                        self.by_item.entry(item).or_default().push(goal);
                    }
                }
                None => self.about_items.push(goal),
            }
        }
    }

    pub(crate) fn find(&self, id: &str) -> Option<usize> {
        self.by_id.get(id).copied()
    }

    pub(crate) fn goals(&self, trigger: &str) -> &[Goal] {
        self.by_trigger.get(trigger).map_or(&[], Vec::as_slice)
    }

    pub(crate) fn goals_of_item(&self, item: ItemId) -> &[Goal] {
        self.by_item.get(&item).map_or(&[], Vec::as_slice)
    }

    pub(crate) fn criterion(&self, (index, place): Goal) -> &Criterion {
        &self.list[index].criteria[place]
    }

    pub(crate) fn root(&self, mut index: usize) -> usize {
        while let Some(parent) = self.list[index].parent {
            index = parent;
        }
        index
    }

    pub(crate) fn done(&self, index: usize, progress: &Progress) -> bool {
        let reached = progress.reached(&self.list[index].id);
        let groups = &self.list[index].requirements;
        !groups.is_empty()
            && groups.iter().all(|group| {
                let mut names = group.iter();
                names.any(|name| reached.is_some_and(|reached| reached.contains_key(name)))
            })
    }

    /// Which advancements of a tab a player may see.
    pub(crate) fn visible(&self, root: usize, progress: &Progress) -> BTreeSet<usize> {
        let mut found = BTreeSet::new();
        self.look(root, progress, &mut Vec::new(), &mut found);
        found
    }

    fn look(
        &self,
        index: usize,
        progress: &Progress,
        path: &mut Vec<Option<bool>>,
        found: &mut BTreeSet<usize>,
    ) -> bool {
        let one = &self.list[index];
        let done = self.done(index, progress);
        path.push(match &one.display {
            None => Some(false),
            Some(_) if done => Some(true),
            Some(display) if display.hidden => Some(false),
            Some(_) => None,
        });
        let mut reached = done;
        for child in &one.children {
            reached |= self.look(*child, progress, path, found);
        }
        // Two steps beyond a finished one are shown.
        let near = path.iter().rev().take(3).find_map(|rule| *rule);
        if reached || near == Some(true) {
            found.insert(index);
        }
        path.pop();
        reached
    }

    /// `add` and `progress` are places in the list, `remove` are names.
    pub(crate) fn packet(
        &self,
        reset: bool,
        add: &BTreeSet<usize>,
        remove: &[&str],
        changed: &BTreeSet<usize>,
        progress: &Progress,
        show: bool,
    ) -> Vec<u8> {
        let mut out = Vec::new();
        put_varint(133, &mut out);
        out.push(u8::from(reset));
        put_varint(add.len() as i32, &mut out);
        for index in add {
            let one = &self.list[*index];
            put_string(&one.id, &mut out);
            out.extend_from_slice(&one.body);
            let (x, y) = one.display.as_ref().map_or((0.0, 0.0), |shown| shown.place);
            out.extend(x.to_be_bytes());
            out.extend(y.to_be_bytes());
        }
        put_varint(remove.len() as i32, &mut out);
        remove.iter().for_each(|id| put_string(id, &mut out));
        put_varint(changed.len() as i32, &mut out);
        for index in changed {
            let one = &self.list[*index];
            put_string(&one.id, &mut out);
            put_varint(one.criteria.len() as i32, &mut out);
            let reached = progress.reached(&one.id);
            for criterion in &one.criteria {
                put_string(&criterion.name, &mut out);
                let time = reached.and_then(|reached| reached.get(&criterion.name));
                out.push(u8::from(time.is_some()));
                if let Some(time) = time {
                    out.extend(time.to_be_bytes());
                }
            }
        }
        out.push(u8::from(show));
        out
    }

    /// The title in brackets, which shows the description under the cursor.
    pub(crate) fn name(&self, index: usize) -> Value {
        let one = &self.list[index];
        let Some(display) = &one.display else {
            return json!(one.id);
        };
        let color = match display.frame {
            Frame::Challenge => "dark_purple",
            _ => "green",
        };
        let colored = |text: &Value| json!({"text": "", "color": color, "extra": [text]});
        let hover = json!({"text": "", "extra": [
            colored(&display.title), "\n", display.description
        ]});
        json!({
            "translate": "chat.square_brackets",
            "with": [display.title],
            "color": color,
            "hover_event": {"action": "show_text", "value": hover},
        })
    }

    /// The title in English, for the console.
    pub(crate) fn title(&self, index: usize) -> String {
        let one = &self.list[index];
        let Some(display) = &one.display else {
            return one.id.clone();
        };
        let known = display.title["translate"]
            .as_str()
            .and_then(|key| VANILLA.1.get(key));
        known
            .cloned()
            .unwrap_or_else(|| rich_text::plain(&display.title))
    }
}

pub(crate) fn named(id: &str) -> String {
    if id.contains(':') {
        id.to_owned()
    } else {
        format!("minecraft:{id}")
    }
}

/// The names behind an item, a tag or a list of them.
pub(crate) fn names(value: &Value, tag: &dyn Fn(&str) -> Vec<String>) -> Vec<String> {
    let one = |name: &str| match name.strip_prefix('#') {
        Some(name) => tag(&named(name)),
        None => vec![named(name)],
    };
    match value {
        Value::String(name) => one(name),
        Value::Array(list) => list
            .iter()
            .filter_map(Value::as_str)
            .flat_map(one)
            .collect(),
        _ => Vec::new(),
    }
}

/// The items, if a goal asks for one of them and for nothing else.
fn simple_items(conditions: &Value, tag: &dyn Fn(&str) -> Vec<String>) -> Option<Vec<String>> {
    let fields = conditions.as_object()?;
    let [one] = fields.get("items")?.as_array()?.as_slice() else {
        return None;
    };
    let alone = fields.len() == 1 && one.as_object()?.len() == 1;
    alone.then(|| names(&one["items"], tag))
}

fn read(id: &str, value: &Value) -> Result<Advancement> {
    let criteria = value["criteria"]
        .as_object()
        .filter(|criteria| !criteria.is_empty() && criteria.len() <= 4096)
        .ok_or("no criteria")?
        .iter()
        .map(|(name, criterion)| {
            let trigger = criterion["trigger"].as_str().ok_or("no trigger")?;
            Ok(Criterion {
                name: name.clone(),
                trigger: trigger.trim_start_matches("minecraft:").to_owned(),
                conditions: criterion["conditions"].clone(),
            })
        })
        .collect::<Result<Vec<_>>>()?;
    let requirements: Vec<Vec<String>> = match value.get("requirements") {
        Some(groups) => serde_json::from_value(groups.clone())?,
        None => criteria.iter().map(|one| vec![one.name.clone()]).collect(),
    };
    let known = |name: &String| criteria.iter().any(|one| one.name == *name);
    if !requirements.iter().flatten().all(known) {
        return Err("a requirement names no criterion".into());
    }
    let display = value.get("display").map(|shown| {
        let on = |key: &str, default: bool| shown[key].as_bool().unwrap_or(default);
        Display {
            title: shown["title"].clone(),
            description: shown["description"].clone(),
            icon: shown["icon"].clone(),
            frame: match shown["frame"].as_str() {
                Some("challenge") => Frame::Challenge,
                Some("goal") => Frame::Goal,
                _ => Frame::Task,
            },
            announces: on("announce_to_chat", true),
            toast: on("show_toast", true),
            hidden: on("hidden", false),
            background: shown["background"].as_str().map(named),
            place: (0.0, 0.0),
        }
    });
    Ok(Advancement {
        id: id.to_owned(),
        parent: None,
        children: Vec::new(),
        display,
        criteria,
        requirements,
        rewards: value["rewards"].clone(),
        body: Vec::new(),
    })
}

fn encode(one: &Advancement, parent: Option<&str>, items: &ItemCatalog) -> Result<Vec<u8>> {
    let mut out = vec![u8::from(parent.is_some())];
    if let Some(parent) = parent {
        put_string(parent, &mut out);
    }
    out.push(u8::from(one.display.is_some()));
    if let Some(display) = &one.display {
        rich_text::encode(&display.title, &mut out)?;
        rich_text::encode(&display.description, &mut out)?;
        let stack = display.item(items)?;
        zerqon_inventory::encode_template(&stack, items, &mut out)?;
        put_varint(display.frame as i32, &mut out);
        let flags = i32::from(display.background.is_some())
            | i32::from(display.toast) << 1
            | i32::from(display.hidden) << 2;
        out.extend(flags.to_be_bytes());
        if let Some(background) = &display.background {
            put_string(background, &mut out);
        }
    }
    put_varint(one.requirements.len() as i32, &mut out);
    for group in &one.requirements {
        put_varint(group.len() as i32, &mut out);
        group.iter().for_each(|name| put_string(name, &mut out));
    }
    out.push(0);
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn tree(packs: &Raw) -> Tree {
        let stick = zerqon_inventory::ItemDef {
            id: ItemId(1),
            key: "minecraft:stick".into(),
            max_stack: 64,
            max_damage: None,
        };
        let items = ItemCatalog::from_definitions(vec![stick], Vec::new()).unwrap();
        Tree::load(&items, &|_| Vec::new(), packs)
    }

    #[test]
    fn all_advancements_of_the_game_are_loaded() {
        let tree = tree(&Raw::new());
        assert_eq!(tree.list.len(), 1866);
        let roots = tree.list.iter().filter(|one| one.parent.is_none());
        assert_eq!(roots.count(), 6);
        let place = |id: &str| {
            let one = &tree.list[tree.find(id).unwrap()];
            one.display.as_ref().unwrap().place
        };
        assert_eq!(place("minecraft:story/root").0, 0.0);
        assert_eq!(place("minecraft:story/mine_stone").0, 1.0);
        let story = tree.find("minecraft:story/mine_stone").unwrap();
        assert_eq!(tree.title(story), "Stone Age");
        assert_eq!(tree.list[tree.root(story)].id, "minecraft:story/root");
    }

    #[test]
    fn only_the_next_two_steps_are_shown() {
        let tree = tree(&Raw::new());
        let at = |id: &str| tree.find(&format!("minecraft:story/{id}")).unwrap();
        let mut progress = Progress::default();
        assert!(tree.visible(at("root"), &progress).is_empty());
        progress.reach("minecraft:story/root", "crafting_table", 1);
        assert!(tree.done(at("root"), &progress));
        let shown = tree.visible(at("root"), &progress);
        assert!(shown.contains(&at("mine_stone")) && shown.contains(&at("upgrade_tools")));
        assert!(!shown.contains(&at("smelt_iron")));
    }

    #[test]
    fn packs_can_add_and_replace_advancements() {
        let one = |parent: &str| json!({"parent": parent, "criteria": {"a": {"trigger": "minecraft:impossible"}}});
        let packs = Raw::from([
            ("test:good".to_owned(), one("minecraft:story/root")),
            ("test:lost".to_owned(), one("test:nowhere")),
            ("test:lost_too".to_owned(), one("test:lost")),
        ]);
        let tree = tree(&packs);
        assert!(tree.find("test:good").is_some());
        assert!(tree.find("test:lost").is_none() && tree.find("test:lost_too").is_none());
        assert_eq!(tree.goals("impossible").len(), 2);
    }
}
