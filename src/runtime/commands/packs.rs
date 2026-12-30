//! Data packs of the world: their functions and the tags that group them.
use super::select::namespaced;
use crate::Result;
use crate::nbt::Nbt;
use serde_json::Value;
use std::{
    collections::{BTreeMap, BTreeSet, HashMap},
    io::Read,
    path::Path,
    sync::Arc,
};

const MAX_FILES: usize = 65_536;
const MAX_TEXT: u64 = 4 * 1024 * 1024;
const MAX_TOTAL: u64 = 256 * 1024 * 1024;

#[derive(Clone, Debug, PartialEq)]
pub(super) enum Line {
    Plain(Vec<String>),
    /// A line with `$(name)` parts that the caller fills in.
    Macro(String),
}

#[derive(Default)]
pub(in crate::runtime) struct Library {
    pub(super) functions: HashMap<String, Arc<Vec<Line>>>,
    tags: HashMap<String, Vec<String>>,
    pub(super) advancements: BTreeMap<String, Value>,
    /// Every pack in the folder and whether it is on.
    pub(super) packs: BTreeMap<String, bool>,
}

/// One text file of a pack, such as `data/test/function/hello.mcfunction`.
type Files = Vec<(String, String)>;

impl Library {
    /// Reads the folder `datapacks` of the world. A broken pack is left out.
    pub(in crate::runtime) fn load(world: &Path, disabled: &BTreeSet<String>) -> Result<Self> {
        let mut library = Self::default();
        let folder = world.join("datapacks");
        let mut entries = match std::fs::read_dir(&folder) {
            Ok(entries) => entries.collect::<std::io::Result<Vec<_>>>()?,
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(library),
            Err(error) => return Err(error.into()),
        };
        entries.sort_by_key(std::fs::DirEntry::file_name);
        for entry in entries {
            let name = entry.file_name().to_string_lossy().into_owned();
            let zipped = name.to_ascii_lowercase().ends_with(".zip");
            if !zipped && !entry.file_type()?.is_dir() {
                continue;
            }
            let id = format!("file/{name}");
            let on = !disabled.contains(&id);
            library.packs.insert(id, on);
            if !on {
                continue;
            }
            let files = if zipped {
                zip_files(&entry.path())
            } else {
                folder_files(&entry.path())
            };
            match files {
                Ok(files) => library.add(&name, files),
                Err(error) => tracing::warn!(pack = %name, %error, "Data pack was not loaded"),
            }
        }
        Ok(library)
    }

    fn add(&mut self, pack: &str, files: Files) {
        for (path, text) in files {
            let mut parts = path.splitn(4, '/');
            let (Some("data"), Some(space), Some(kind), Some(rest)) =
                (parts.next(), parts.next(), parts.next(), parts.next())
            else {
                continue;
            };
            if kind == "function"
                && let Some(name) = rest.strip_suffix(".mcfunction")
            {
                let lines = Arc::new(lines(&text));
                self.functions.insert(format!("{space}:{name}"), lines);
            } else if kind == "advancement"
                && let Some(name) = rest.strip_suffix(".json")
            {
                match serde_json::from_str(&text) {
                    Ok(value) => {
                        self.advancements.insert(format!("{space}:{name}"), value);
                    }
                    Err(error) => {
                        tracing::warn!(%pack, %path, %error, "Advancement was not loaded");
                    }
                }
            } else if kind == "tags"
                && let Some(name) = rest
                    .strip_prefix("function/")
                    .and_then(|name| name.strip_suffix(".json"))
            {
                match serde_json::from_str::<Value>(&text) {
                    Ok(tag) => self.add_tag(format!("{space}:{name}"), &tag),
                    Err(error) => {
                        tracing::warn!(%pack, %path, %error, "Function tag was not loaded");
                    }
                }
            }
        }
    }

    fn add_tag(&mut self, name: String, tag: &Value) {
        let names = self.tags.entry(name).or_default();
        if tag["replace"] == true {
            names.clear();
        }
        for value in tag["values"].as_array().into_iter().flatten() {
            let id = value.as_str().or_else(|| value["id"].as_str());
            if let Some(id) = id {
                names.push(match id.strip_prefix('#') {
                    Some(tag) => format!("#{}", namespaced(tag)),
                    None => namespaced(id),
                });
            }
        }
    }

    /// The functions that a name or a `#tag` stands for.
    pub(super) fn resolve(&self, name: &str) -> Vec<String> {
        let mut found = Vec::new();
        let mut seen = BTreeSet::new();
        self.collect(name, &mut seen, &mut found);
        found
    }

    fn collect(&self, name: &str, seen: &mut BTreeSet<String>, found: &mut Vec<String>) {
        if !seen.insert(name.to_owned()) {
            return;
        }
        match name.strip_prefix('#') {
            Some(tag) => {
                for name in self.tags.get(&namespaced(tag)).into_iter().flatten() {
                    self.collect(name, seen, found);
                }
            }
            None => {
                let name = namespaced(name);
                if self.functions.contains_key(&name) {
                    found.push(name);
                }
            }
        }
    }
}

/// Lines without comments. A `\` at the end joins the next line.
fn lines(text: &str) -> Vec<Line> {
    let mut lines = Vec::new();
    let mut whole = String::new();
    for line in text.lines() {
        whole.push_str(line.trim());
        if let Some(start) = whole.strip_suffix('\\') {
            whole.truncate(start.len());
            continue;
        }
        let line = std::mem::take(&mut whole);
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        lines.push(match line.strip_prefix('$') {
            Some(line) => Line::Macro(line.to_owned()),
            None => Line::Plain(super::execute::words(&line)),
        });
    }
    lines
}

/// Fills in the `$(name)` parts.
pub(super) fn fill_in(line: &str, values: &Nbt) -> Result<String> {
    let mut out = String::new();
    let mut rest = line;
    while let Some(start) = rest.find("$(") {
        out.push_str(&rest[..start]);
        let after = &rest[start + 2..];
        let end = after.find(')').ok_or("Unterminated macro variable")?;
        let name = &after[..end];
        match values.get(name) {
            None => return Err(format!("Missing argument {name} to function").into()),
            Some(Nbt::Text(text)) => out.push_str(text),
            // Numbers are written without their types.
            Some(value) => match value.number() {
                Some(_) => out.push_str(&match value {
                    Nbt::Byte(value) => value.to_string(),
                    value => value.json().to_string().trim_end_matches(".0").to_owned(),
                }),
                None => out.push_str(&crate::snbt::show(value)),
            },
        }
        rest = &after[end + 1..];
    }
    out.push_str(rest);
    Ok(out)
}

fn wanted(path: &str) -> bool {
    path.starts_with("data/") && (path.ends_with(".mcfunction") || path.ends_with(".json"))
}

fn folder_files(root: &Path) -> Result<Files> {
    let mut files = Vec::new();
    let mut total = 0;
    let mut open = vec![(root.join("data"), "data".to_owned())];
    while let Some((folder, inside)) = open.pop() {
        let entries = match std::fs::read_dir(&folder) {
            Ok(entries) => entries,
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => continue,
            Err(error) => return Err(error.into()),
        };
        for entry in entries {
            let entry = entry?;
            let path = format!("{inside}/{}", entry.file_name().to_string_lossy());
            let kind = entry.file_type()?;
            // Links could lead out of the world.
            if kind.is_dir() {
                open.push((entry.path(), path));
            } else if kind.is_file() && wanted(&path) {
                let file = std::fs::File::open(entry.path())?;
                add_file(&mut files, &mut total, path, file)?;
            }
        }
    }
    Ok(files)
}

fn zip_files(path: &Path) -> Result<Files> {
    let mut archive = zip::ZipArchive::new(std::fs::File::open(path)?)?;
    let mut files = Vec::new();
    let mut total = 0;
    for index in 0..archive.len() {
        let file = archive.by_index(index)?;
        let name = file.name()?.into_owned();
        if file.is_file() && wanted(&name) {
            add_file(&mut files, &mut total, name, file)?;
        }
    }
    Ok(files)
}

fn add_file(files: &mut Files, total: &mut u64, path: String, file: impl Read) -> Result<()> {
    let mut text = String::new();
    let size = file.take(MAX_TEXT + 1).read_to_string(&mut text)? as u64;
    *total += size;
    if size > MAX_TEXT || *total > MAX_TOTAL || files.len() >= MAX_FILES {
        return Err("The data pack is too large".into());
    }
    files.push((path, text));
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn packs_give_functions_and_nested_tags() {
        let world = tempfile::tempdir().unwrap();
        let pack = world.path().join("datapacks/first/data");
        for (path, text) in [
            (
                "test/function/deep/one.mcfunction",
                "# note\n\nsay  hi\\\n there\r\n$say $(who)\n",
            ),
            ("test/function/two.mcfunction", "say two"),
            (
                "minecraft/tags/function/tick.json",
                r##"{"values":["test:deep/one","#test:all",{"id":"test:none","required":false}]}"##,
            ),
            (
                "test/tags/function/all.json",
                r##"{"values":["test:two","#minecraft:tick"]}"##,
            ),
        ] {
            let path = pack.join(path);
            std::fs::create_dir_all(path.parent().unwrap()).unwrap();
            std::fs::write(path, text).unwrap();
        }
        let library = Library::load(world.path(), &BTreeSet::new()).unwrap();
        assert_eq!(library.resolve("#tick"), ["test:deep/one", "test:two"]);
        assert_eq!(library.resolve("test:none"), Vec::<String>::new());
        let words = |text: &str| Line::Plain(super::super::execute::words(text));
        assert_eq!(
            **library.functions.get("test:deep/one").unwrap(),
            [words("say hithere"), Line::Macro("say $(who)".into())]
        );
        let off = BTreeSet::from(["file/first".to_owned()]);
        let library = Library::load(world.path(), &off).unwrap();
        assert!(library.functions.is_empty() && !library.packs["file/first"]);
    }

    #[test]
    fn macros_take_their_arguments() {
        let values = crate::snbt::parse("{who: One, n: 3, on: 1b, half: 0.5f, two: 2d}").unwrap();
        assert_eq!(
            fill_in("give $(who) stick $(n)", &values).unwrap(),
            "give One stick 3"
        );
        assert_eq!(fill_in("$(on) $(half) $(two)", &values).unwrap(), "1 0.5 2");
        assert!(fill_in("say $(what)", &values).is_err());
        assert!(fill_in("say $(who", &values).is_err());
    }
}
