//! Paths such as `Items[{id:"stick"}].count` that `/data` and `/execute` use.
use crate::{
    Result,
    nbt::{Fields, Kind, Nbt},
    snbt,
};

#[derive(Clone, Debug, PartialEq)]
enum Step {
    Key(String),
    /// A value that has at least these fields.
    Like(Nbt),
    Index(i64),
    All,
    /// The elements that have at least these fields.
    Each(Nbt),
}

#[derive(Clone, Debug, PartialEq)]
pub(crate) struct NbtPath(Vec<Step>);

/// Whether `value` has everything that `wanted` asks for.
pub(crate) fn like(wanted: &Nbt, value: &Nbt) -> bool {
    match (wanted, value) {
        (Nbt::Compound(wanted), Nbt::Compound(value)) => wanted
            .iter()
            .all(|(key, wanted)| value.get(key).is_some_and(|value| like(wanted, value))),
        (Nbt::List(_, wanted), Nbt::List(_, value)) => {
            (wanted.is_empty() == value.is_empty())
                && wanted
                    .iter()
                    .all(|wanted| value.iter().any(|value| like(wanted, value)))
        }
        _ => wanted == value,
    }
}

/// Adds the fields of `new` to `old`, one level after another.
pub(crate) fn merge(old: &mut Fields, new: &Fields) {
    for (key, value) in new {
        match (old.get_mut(key), value) {
            (Some(Nbt::Compound(old)), Nbt::Compound(new)) => merge(old, new),
            _ => {
                old.insert(key.clone(), value.clone());
            }
        }
    }
}

impl NbtPath {
    pub(crate) fn parse(text: &str) -> Result<Self> {
        let wrong = || format!("Invalid NBT path element in '{text}'");
        let mut steps = Vec::new();
        let mut rest = text;
        while !rest.is_empty() {
            if !steps.is_empty() && !rest.starts_with(['[', '{']) {
                rest = rest.strip_prefix('.').ok_or_else(wrong)?;
            }
            if rest.starts_with('{') {
                let (value, used) = snbt::parse_prefix(rest)?;
                steps.push(Step::Like(value));
                rest = &rest[used..];
            } else if let Some(inner) = rest.strip_prefix('[') {
                if steps.is_empty() {
                    return Err(wrong().into());
                }
                let used = if inner.starts_with('{') {
                    let (value, used) = snbt::parse_prefix(inner)?;
                    steps.push(Step::Each(value));
                    used
                } else {
                    let end = inner.find(']').ok_or_else(wrong)?;
                    steps.push(match &inner[..end] {
                        "" => Step::All,
                        index => Step::Index(index.parse().map_err(|_| wrong())?),
                    });
                    end
                };
                rest = inner[used..].strip_prefix(']').ok_or_else(wrong)?;
            } else if rest.starts_with(['"', '\'']) {
                let (value, used) = snbt::parse_prefix(rest)?;
                steps.push(Step::Key(value.text().ok_or_else(wrong)?.to_owned()));
                rest = &rest[used..];
            } else {
                let end = rest.find(['.', '[', '{', '"', ' ']).unwrap_or(rest.len());
                if end == 0 {
                    return Err(wrong().into());
                }
                steps.push(Step::Key(rest[..end].to_owned()));
                rest = &rest[end..];
            }
        }
        if steps.is_empty() {
            return Err(wrong().into());
        }
        Ok(Self(steps))
    }

    pub(crate) fn get<'a>(&self, root: &'a Nbt) -> Vec<&'a Nbt> {
        let mut found = vec![root];
        for step in &self.0 {
            found = found
                .into_iter()
                .flat_map(|value| step.pick(value))
                .collect();
        }
        found
    }

    /// Calls `change` for each place, which is created where only names lead to it.
    /// Returns how many places really changed.
    pub(crate) fn change(
        &self,
        root: &mut Nbt,
        change: &mut dyn FnMut(&mut Nbt) -> Result<()>,
    ) -> Result<usize> {
        walk(&self.0, root, change)
    }

    pub(crate) fn set(&self, root: &mut Nbt, value: &Nbt) -> Result<usize> {
        self.change(root, &mut |place| {
            place.clone_from(value);
            Ok(())
        })
    }

    pub(crate) fn remove(&self, root: &mut Nbt) -> usize {
        let Some((last, steps)) = self.0.split_last() else {
            return 0;
        };
        let mut count = 0;
        remove(steps, last, root, &mut count);
        count
    }
}

fn index(at: i64, length: usize) -> Option<usize> {
    let at = if at < 0 {
        at.checked_add(i64::try_from(length).ok()?)?
    } else {
        at
    };
    usize::try_from(at).ok().filter(|at| *at < length)
}

impl Step {
    fn pick<'a>(&self, value: &'a Nbt) -> Vec<&'a Nbt> {
        match self {
            Self::Key(key) => value.get(key).into_iter().collect(),
            Self::Like(wanted) => Some(value)
                .filter(|value| like(wanted, value))
                .into_iter()
                .collect(),
            Self::Index(at) => value
                .items()
                .get(index(*at, value.items().len()).unwrap_or(usize::MAX))
                .into_iter()
                .collect(),
            Self::All => value.items().iter().collect(),
            Self::Each(wanted) => value
                .items()
                .iter()
                .filter(|value| like(wanted, value))
                .collect(),
        }
    }

    fn pick_mut<'a>(&self, value: &'a mut Nbt) -> Vec<&'a mut Nbt> {
        match self {
            Self::Key(key) => value
                .fields_mut()
                .and_then(|fields| fields.get_mut(key))
                .into_iter()
                .collect(),
            Self::Like(wanted) => Some(value)
                .filter(|value| like(wanted, value))
                .into_iter()
                .collect(),
            Self::Index(at) => value
                .items_mut()
                .and_then(|list| {
                    let at = index(*at, list.len())?;
                    list.get_mut(at)
                })
                .into_iter()
                .collect(),
            Self::All => value.items_mut().into_iter().flatten().collect(),
            Self::Each(wanted) => value
                .items_mut()
                .into_iter()
                .flatten()
                .filter(|value| like(wanted, value))
                .collect(),
        }
    }
}

fn walk(
    steps: &[Step],
    value: &mut Nbt,
    change: &mut dyn FnMut(&mut Nbt) -> Result<()>,
) -> Result<usize> {
    let Some((step, rest)) = steps.split_first() else {
        let before = value.clone();
        change(value)?;
        return Ok(usize::from(*value != before));
    };
    // Names that do not exist yet are created on the way.
    let empty = || match rest.first() {
        Some(Step::Index(_) | Step::All | Step::Each(_)) => Nbt::List(Kind::List, Vec::new()),
        _ => Nbt::Compound(Fields::new()),
    };
    match (step, &mut *value) {
        (Step::Key(key), Nbt::Compound(fields)) if !fields.contains_key(key) => {
            let mut made = if rest.is_empty() { Nbt::End } else { empty() };
            let count = walk(rest, &mut made, change)?;
            if count > 0 && made != Nbt::End {
                fields.insert(key.clone(), made);
            }
            return Ok(count);
        }
        (Step::Each(wanted), Nbt::List(_, list))
            if !list.iter().any(|value| like(wanted, value)) =>
        {
            let mut made = wanted.clone();
            walk(rest, &mut made, change)?;
            list.push(made);
            return Ok(1);
        }
        _ => {}
    }
    let mut count = 0;
    for value in step.pick_mut(value) {
        count += walk(rest, value, change)?;
    }
    Ok(count)
}

fn remove(steps: &[Step], last: &Step, value: &mut Nbt, count: &mut usize) {
    if let Some((step, rest)) = steps.split_first() {
        for value in step.pick_mut(value) {
            remove(rest, last, value, count);
        }
        return;
    }
    match (last, value) {
        (Step::Key(key), Nbt::Compound(fields)) => {
            *count += usize::from(fields.remove(key).is_some());
        }
        (Step::Index(at), Nbt::List(_, list)) => {
            if let Some(at) = index(*at, list.len()) {
                list.remove(at);
                *count += 1;
            }
        }
        (Step::All, Nbt::List(_, list)) => *count += std::mem::take(list).len(),
        (Step::Each(wanted), Nbt::List(_, list)) => {
            let before = list.len();
            list.retain(|value| !like(wanted, value));
            *count += before - list.len();
        }
        (Step::Like(wanted), value) if like(wanted, value) => {
            *value = Nbt::Compound(Fields::new());
            *count += 1;
        }
        _ => {}
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json as value;

    macro_rules! json {
        ($($any:tt)*) => { Nbt::from(&value!($($any)*)) };
    }

    fn path(text: &str) -> NbtPath {
        NbtPath::parse(text).unwrap()
    }

    #[test]
    fn paths_find_fields_and_elements() {
        let data = json!({"a": {"b.c": [1, 2, 3]}, "Items": [
            {"id": "stick", "count": 2}, {"id": "stone", "count": 5}, {"id": "stick", "count": 7}]});
        assert_eq!(path("a.\"b.c\"[-1]").get(&data), [&json!(3)]);
        assert_eq!(path("a.'b.c'[]").get(&data).len(), 3);
        assert_eq!(
            path("Items[{id:\"stick\"}].count").get(&data),
            [&json!(2), &json!(7)]
        );
        assert_eq!(path("Items[1]{count:5}.id").get(&data), [&json!("stone")]);
        assert!(path("Items[9].id").get(&data).is_empty());
        assert!(path("{a:{}}.a").get(&data).len() == 1);
        for wrong in ["", ".a", "a.", "a[", "a[x]", "[0]", "a b"] {
            assert!(NbtPath::parse(wrong).is_err(), "{wrong}");
        }
    }

    #[test]
    fn paths_create_change_and_remove() {
        let mut data = json!({});
        assert_eq!(path("a.b.c").set(&mut data, &json!(1)).unwrap(), 1);
        assert_eq!(path("a.b.c").set(&mut data, &json!(1)).unwrap(), 0);
        assert_eq!(path("l[{id:1}].x").set(&mut data, &json!(2)).unwrap(), 1);
        assert_eq!(
            data,
            json!({"a": {"b": {"c": 1}}, "l": [{"id": 1, "x": 2}]})
        );
        assert_eq!(path("l[3]").set(&mut data, &json!(2)).unwrap(), 0);
        assert_eq!(path("l[0].x").remove(&mut data), 1);
        assert_eq!(path("a.b").remove(&mut data), 1);
        assert_eq!(path("a.b").remove(&mut data), 0);
        assert_eq!(path("l[]").remove(&mut data), 1);
        assert_eq!(data, json!({"a": {}, "l": []}));
        let mut old = json!({"a": {"x": 1}, "b": [1]});
        let new = json!({"a": {"y": 2}, "b": [2]});
        merge(old.fields_mut().unwrap(), new.fields().unwrap());
        assert_eq!(old, json!({"a": {"x": 1, "y": 2}, "b": [2]}));
        assert!(like(&json!({"on": true}), &json!({"on": true, "z": 0})));
        // A byte is not an integer.
        assert!(!like(&json!({"on": true}), &json!({"on": 1})));
    }
}
