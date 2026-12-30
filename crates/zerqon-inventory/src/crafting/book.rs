//! What the recipe book of the client shows: every recipe as a picture, and
//! the places of its ingredients in a grid.
use super::*;
use zerqon_protocol::codec::{put_string, put_varint};

/// A recipe that players can unlock.
#[derive(Debug)]
pub struct BookRecipe {
    /// The entries of the client, one for each picture.
    pages: Vec<Page>,
    /// Whether the client shows a toast when it is unlocked.
    pub notifies: bool,
    pub(crate) pattern: Picture,
    /// Whether it is made in a crafting grid.
    pub(crate) crafted: bool,
}

#[derive(Debug)]
struct Page {
    id: i32,
    display: Vec<u8>,
    /// All of the entry but its flags.
    entry: Vec<u8>,
}

/// The ingredients row by row. Without a width their order is free.
#[derive(Debug)]
pub(crate) struct Picture {
    pub(crate) size: Option<(usize, usize)>,
    pub(crate) cells: Vec<Option<Ingredient>>,
}

/// All recipes that the book can hold, by name.
#[derive(Debug, Default)]
pub struct RecipeBook {
    recipes: BTreeMap<String, BookRecipe>,
    by_page: Vec<String>,
    names: BTreeSet<String>,
}

impl RecipeBook {
    pub fn from_json(
        catalog: &ItemCatalog,
        recipes: &BTreeMap<String, Value>,
        tags: &BTreeMap<String, Value>,
    ) -> Result<Self, CraftingError> {
        let mut resolver = TagResolver {
            catalog,
            tags,
            resolved: BTreeMap::new(),
            visiting: BTreeSet::new(),
            expanded: 0,
        };
        for id in tags.keys() {
            resolver.resolve(id)?;
        }
        let mut book = Self::default();
        let mut groups: Vec<&str> = Vec::new();
        for (name, value) in recipes {
            book.names.insert(name.clone());
            let failed = |source| CraftingError::Recipe {
                recipe_id: name.clone(),
                source,
            };
            let Some(sketch) = sketch(value, &mut resolver).map_err(failed)? else {
                continue;
            };
            let group = value["group"].as_str().filter(|group| !group.is_empty());
            let group = group.map_or(0, |group| {
                let known = groups.iter().position(|known| *known == group);
                known.unwrap_or_else(|| {
                    groups.push(group);
                    groups.len() - 1
                }) as i32
                    + 1
            });
            let mut pages = Vec::new();
            for display in sketch.displays {
                let id = book.by_page.len() as i32;
                book.by_page.push(name.clone());
                let mut entry = Vec::new();
                put_varint(id, &mut entry);
                entry.extend_from_slice(&display);
                put_varint(group, &mut entry);
                put_varint(sketch.category, &mut entry);
                entry.push(1);
                put_varint(sketch.needs.len() as i32, &mut entry);
                sketch.needs.iter().for_each(|need| entry.extend(need));
                pages.push(Page { id, display, entry });
            }
            let recipe = BookRecipe {
                pages,
                notifies: value["show_notification"] != false,
                pattern: sketch.pattern,
                crafted: sketch.crafted,
            };
            book.recipes.insert(name.clone(), recipe);
        }
        Ok(book)
    }

    pub fn get(&self, name: &str) -> Option<&BookRecipe> {
        self.recipes.get(name)
    }

    /// The names of all recipes that can be unlocked.
    pub fn names(&self) -> impl Iterator<Item = &String> {
        self.recipes.keys()
    }

    /// Whether there is such a recipe, even one that is never in the book.
    pub fn exists(&self, name: &str) -> bool {
        self.names.contains(name)
    }

    /// The recipe behind the number that a client sends.
    pub fn page(&self, id: i32) -> Option<&str> {
        let index = usize::try_from(id).ok()?;
        self.by_page.get(index).map(String::as_str)
    }

    /// Adds recipes to the book of a client, or replaces all of them.
    /// Each has its own flags: 1 for a toast and 2 for a highlight.
    pub fn add_packet<'a>(
        &self,
        recipes: impl Iterator<Item = (&'a str, u8)>,
        replace: bool,
    ) -> Vec<u8> {
        let mut count = 0;
        let mut entries = Vec::new();
        for (name, flags) in recipes {
            for page in self.get(name).into_iter().flat_map(|recipe| &recipe.pages) {
                count += 1;
                entries.extend_from_slice(&page.entry);
                entries.push(flags);
            }
        }
        let mut packet = vec![75];
        put_varint(count, &mut packet);
        packet.extend(entries);
        packet.push(u8::from(replace));
        packet
    }

    pub fn remove_packet<'a>(&self, recipes: impl Iterator<Item = &'a str>) -> Vec<u8> {
        let pages: Vec<_> = recipes
            .filter_map(|name| self.get(name))
            .flat_map(|recipe| &recipe.pages)
            .map(|page| page.id)
            .collect();
        let mut packet = vec![76];
        put_varint(pages.len() as i32, &mut packet);
        pages.iter().for_each(|id| put_varint(*id, &mut packet));
        packet
    }

    /// Shows the ingredients that are still missing in an open menu.
    pub fn ghost_packet(&self, container: i32, page: i32) -> Option<Vec<u8>> {
        let recipe = self.get(self.page(page)?)?;
        let shown = recipe.pages.iter().find(|shown| shown.id == page)?;
        let mut packet = vec![64];
        put_varint(container, &mut packet);
        packet.extend_from_slice(&shown.display);
        Some(packet)
    }
}

struct Sketch {
    displays: Vec<Vec<u8>>,
    needs: Vec<Vec<u8>>,
    category: i32,
    pattern: Picture,
    crafted: bool,
}

/// An ingredient as the client reads it, and the items that it stands for.
struct Need {
    holders: Vec<u8>,
    items: Ingredient,
}

impl Need {
    fn new(value: &Value, resolver: &mut TagResolver<'_>) -> Result<Self, ItemError> {
        let items = resolver.ingredient(value)?;
        let mut holders = Vec::new();
        if let Some(tag) = value.as_str().and_then(|name| name.strip_prefix('#')) {
            put_varint(0, &mut holders);
            put_string(&identifier(tag)?, &mut holders);
        } else {
            // The client shows alternatives one by one in the order of the file.
            let names = value
                .as_array()
                .map_or(std::slice::from_ref(value), Vec::as_slice);
            put_varint(names.len() as i32 + 1, &mut holders);
            for name in names {
                let item = resolver.item(string(Some(name))?)?;
                put_varint(item.0 as i32, &mut holders);
            }
        }
        Ok(Self { holders, items })
    }

    fn shown(&self) -> Vec<u8> {
        let mut out = vec![6];
        out.extend_from_slice(&self.holders);
        out
    }
}

fn shown_item(name: &str, catalog: &ItemCatalog) -> Result<Vec<u8>, ItemError> {
    let id = catalog
        .item_id(name)
        .ok_or(ItemError::Invalid("unknown recipe station"))?;
    let mut out = vec![4];
    put_varint(id.0 as i32, &mut out);
    Ok(out)
}

fn shown_stack(stack: &ItemStack, catalog: &ItemCatalog) -> Result<Vec<u8>, ItemError> {
    let mut out = vec![5];
    crate::encode_template(stack, catalog, &mut out)?;
    Ok(out)
}

fn shapeless(slots: &[Vec<u8>], result: &[u8], station: &[u8]) -> Vec<u8> {
    let mut out = vec![0];
    put_varint(slots.len() as i32, &mut out);
    slots.iter().for_each(|slot| out.extend_from_slice(slot));
    out.extend_from_slice(result);
    out.extend_from_slice(station);
    out
}

fn shaped(size: (usize, usize), slots: &[Vec<u8>], result: &[u8], station: &[u8]) -> Vec<u8> {
    let mut out = vec![1, size.0 as u8, size.1 as u8];
    out.extend_from_slice(&shapeless(slots, result, station)[1..]);
    out
}

fn sketch(value: &Value, resolver: &mut TagResolver<'_>) -> Result<Option<Sketch>, ItemError> {
    const EMPTY: u8 = 0;
    const ANY_FUEL: u8 = 1;
    let catalog = resolver.catalog;
    let fields = object(value)?;
    let kind = identifier(string(fields.get("type"))?)?;
    let table = shown_item("minecraft:crafting_table", catalog);
    let output = |resolver: &TagResolver<'_>| match parse_output(fields, resolver)? {
        Ok(stack) => shown_stack(&stack, catalog),
        Err(_) => Err(ItemError::Invalid("unsupported recipe result")),
    };
    let section = value["category"].as_str();
    let mut category = match section {
        Some("building") => 0,
        Some("redstone") => 1,
        Some("equipment") => 2,
        _ => 3,
    };
    let mut crafted = true;
    let (displays, needs, pattern) = match kind.as_str() {
        "minecraft:crafting_shaped" => {
            let pattern = parse_shaped(fields, resolver, 3)?;
            let Ok(Pattern::Shaped {
                width,
                height,
                cells,
            }) = pattern
            else {
                return Err(ItemError::Invalid("shaped recipe does not fit"));
            };
            // The rows were trimmed, so find the letters of what is left.
            let rows: Vec<Vec<char>> = value["pattern"]
                .as_array()
                .into_iter()
                .flatten()
                .map(|row| row.as_str().unwrap_or_default().chars().collect())
                .collect();
            let filled = |row: &Vec<char>| row.iter().any(|letter| *letter != ' ');
            let top = rows.iter().position(filled).unwrap_or(0);
            let left = rows
                .iter()
                .filter_map(|row| row.iter().position(|letter| *letter != ' '))
                .min()
                .unwrap_or(0);
            let mut needs = Vec::new();
            let mut slots = Vec::new();
            for (index, cell) in cells.iter().enumerate() {
                if cell.is_none() {
                    slots.push(vec![EMPTY]);
                    continue;
                }
                let letter = rows[top + index / width][left + index % width];
                let need = Need::new(&value["key"][letter.to_string()], resolver)?;
                slots.push(need.shown());
                needs.push(need);
            }
            let size = (width, height);
            let display = shaped(size, &slots, &output(resolver)?, &table?);
            let pattern = Picture {
                size: Some(size),
                cells,
            };
            (vec![display], needs, pattern)
        }
        "minecraft:crafting_shapeless" => {
            let needs = value["ingredients"]
                .as_array()
                .ok_or(ItemError::Invalid("missing shapeless ingredients"))?
                .iter()
                .map(|need| Need::new(need, resolver))
                .collect::<Result<Vec<_>, _>>()?;
            let slots: Vec<_> = needs.iter().map(Need::shown).collect();
            let display = shapeless(&slots, &output(resolver)?, &table?);
            let pattern = free(&needs);
            (vec![display], needs, pattern)
        }
        "minecraft:crafting_transmute" => {
            let input = Need::new(&value["input"], resolver)?;
            let bound = |side: &str, default: u64| {
                let count = &value["material_count"];
                let exact = count.as_u64().or_else(|| count[side].as_u64());
                exact.unwrap_or(default).clamp(1, 8) as usize
            };
            let (least, most) = (bound("min", 1), bound("max", 1));
            let most = if value["material_count"].is_object()
                && value["material_count"]["max"].is_null()
            {
                8
            } else {
                most
            };
            let result = &value["result"];
            let base = result["count"].as_u64().unwrap_or(1) as usize;
            let kinds = match result.get("id") {
                Some(id) => vec![resolver.item(string(Some(id))?)?],
                None => input.items.clone(),
            };
            let table = table?;
            let mut slots = vec![input.shown()];
            let mut needs = vec![input];
            let mut displays = Vec::new();
            for count in 1..=most {
                let material = Need::new(&value["material"], resolver)?;
                slots.push(material.shown());
                needs.push(material);
                if count < least {
                    continue;
                }
                let grows = value["add_material_count_to_result"] == true;
                let size = (if grows { base + count } else { base }).min(99) as u8;
                let mut results = kinds
                    .iter()
                    .map(|item| {
                        let stack = ItemStack::new(*item, size, ValidatedPatch::default())?;
                        shown_stack(&stack, catalog)
                    })
                    .collect::<Result<Vec<_>, _>>()?;
                let shown = if result.get("id").is_some() {
                    results.remove(0)
                } else {
                    let mut list = vec![10];
                    put_varint(results.len() as i32, &mut list);
                    results.iter().for_each(|one| list.extend_from_slice(one));
                    list
                };
                displays.push(shapeless(&slots, &shown, &table));
            }
            let pattern = free(&needs);
            (displays, needs, pattern)
        }
        "minecraft:crafting_dye" => {
            let target = Need::new(&value["target"], resolver)?;
            let dye = Need::new(&value["dye"], resolver)?;
            let component = catalog
                .component_id("minecraft:dye")
                .ok_or(ItemError::Invalid("missing dye component"))?;
            let mut dyes = vec![3];
            dyes.extend(dye.shown());
            put_varint(component.0 as i32, &mut dyes);
            let mut result = vec![7];
            result.extend_from_slice(&dyes);
            result.extend(target.shown());
            let display = shapeless(&[target.shown(), dyes], &result, &table?);
            let needs = vec![target, dye];
            let pattern = free(&needs);
            (vec![display], needs, pattern)
        }
        "minecraft:crafting_imbue" => {
            let material = Need::new(&value["material"], resolver)?;
            let source = Need::new(&value["source"], resolver)?;
            let mut slots = vec![material.shown(); 9];
            slots[4] = [vec![2], source.shown()].concat();
            let result = [vec![2], output(resolver)?].concat();
            let display = shaped((3, 3), &slots, &result, &table?);
            let mut cells = vec![Some(material.items.clone()); 9];
            cells[4] = Some(source.items.clone());
            let mut needs = Vec::new();
            for index in 0..9 {
                let part = if index == 4 { "source" } else { "material" };
                needs.push(Need::new(&value[part], resolver)?);
            }
            let pattern = Picture {
                size: Some((3, 3)),
                cells,
            };
            (vec![display], needs, pattern)
        }
        "minecraft:smelting"
        | "minecraft:blasting"
        | "minecraft:smoking"
        | "minecraft:campfire_cooking" => {
            crafted = false;
            let (icon, page, time) = match kind.as_str() {
                "minecraft:smelting" => match section {
                    Some("food") => ("minecraft:furnace", 4, 200),
                    Some("blocks") => ("minecraft:furnace", 5, 200),
                    _ => ("minecraft:furnace", 6, 200),
                },
                "minecraft:blasting" if section == Some("blocks") => {
                    ("minecraft:blast_furnace", 7, 100)
                }
                "minecraft:blasting" => ("minecraft:blast_furnace", 8, 100),
                "minecraft:smoking" => ("minecraft:smoker", 9, 100),
                _ => ("minecraft:campfire", 12, 100),
            };
            category = page;
            let need = Need::new(&value["ingredient"], resolver)?;
            let mut display = vec![2];
            display.extend(need.shown());
            display.push(ANY_FUEL);
            display.extend(output(resolver)?);
            display.extend(shown_item(icon, catalog)?);
            let time = value["cookingtime"].as_u64().unwrap_or(time);
            put_varint(time.min(32_767) as i32, &mut display);
            let experience = value["experience"].as_f64().unwrap_or(0.0) as f32;
            display.extend(experience.to_be_bytes());
            let needs = vec![need];
            let pattern = free(&needs);
            (vec![display], needs, pattern)
        }
        "minecraft:stonecutting" => {
            crafted = false;
            category = 10;
            let need = Need::new(&value["ingredient"], resolver)?;
            let mut display = vec![3];
            display.extend(need.shown());
            display.extend(output(resolver)?);
            display.extend(shown_item("minecraft:stonecutter", catalog)?);
            let needs = vec![need];
            let pattern = free(&needs);
            (vec![display], needs, pattern)
        }
        "minecraft:smithing_transform" | "minecraft:smithing_trim" => {
            crafted = false;
            category = 11;
            let mut needs = Vec::new();
            let mut display = vec![4];
            for part in ["template", "base", "addition"] {
                if value[part].is_null() {
                    display.push(EMPTY);
                    continue;
                }
                let need = Need::new(&value[part], resolver)?;
                display.extend(need.shown());
                needs.push(need);
            }
            if kind == "minecraft:smithing_transform" {
                display.extend(output(resolver)?);
            } else {
                let name = identifier(string(fields.get("pattern"))?)?;
                let patterns = &catalog.decorations.trim_patterns;
                let pattern = patterns
                    .iter()
                    .position(|known| *known == name)
                    .ok_or(ItemError::Invalid("unregistered trim pattern"))?;
                display.push(8);
                display.extend(Need::new(&value["base"], resolver)?.shown());
                display.extend(Need::new(&value["addition"], resolver)?.shown());
                put_varint(pattern as i32 + 1, &mut display);
            }
            display.extend(shown_item("minecraft:smithing_table", catalog)?);
            let pattern = free(&needs);
            (vec![display], needs, pattern)
        }
        _ => return Ok(None),
    };
    Ok(Some(Sketch {
        displays,
        needs: needs.into_iter().map(|need| need.holders).collect(),
        category,
        pattern,
        crafted,
    }))
}

fn free(needs: &[Need]) -> Picture {
    Picture {
        size: None,
        cells: needs.iter().map(|need| Some(need.items.clone())).collect(),
    }
}

impl Picture {
    /// The place in a grid for each filled cell, or nothing if it is too large.
    pub(crate) fn places(&self, width: usize, height: usize) -> Option<Vec<(usize, &Ingredient)>> {
        let mut found = Vec::new();
        let Some((columns, rows)) = self.size else {
            if self.cells.len() > width * height {
                return None;
            }
            found.extend(self.cells.iter().flatten().enumerate());
            return Some(found);
        };
        if columns > width || rows > height {
            return None;
        }
        // Small patterns go to the middle.
        let shift = |part: usize, whole: usize| {
            if part * 2 < whole {
                (whole - part) / 2
            } else {
                0
            }
        };
        let (left, top) = (shift(columns, width), shift(rows, height));
        for (index, cell) in self.cells.iter().enumerate() {
            if let Some(cell) = cell {
                let (x, y) = (left + index % columns, top + index / columns);
                found.push((y * width + x, cell));
            }
        }
        Some(found)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn patterns_take_the_same_places_as_in_the_original() {
        let cell = |used| if used { Some(vec![ItemId(1)]) } else { None };
        let places = |size, cells: &[bool], grid| {
            let picture = Picture {
                size,
                cells: cells.iter().map(|used| cell(*used)).collect(),
            };
            let found = picture.places(grid, grid)?;
            Some(found.iter().map(|(place, _)| *place).collect::<Vec<_>>())
        };
        // A torch, a slab, a door and a button.
        assert_eq!(places(Some((1, 2)), &[true; 2], 3), Some(vec![1, 4]));
        assert_eq!(places(Some((3, 1)), &[true; 3], 3), Some(vec![3, 4, 5]));
        assert_eq!(
            places(Some((2, 3)), &[true; 6], 3),
            Some(vec![0, 1, 3, 4, 6, 7])
        );
        assert_eq!(places(None, &[true], 2), Some(vec![0]));
        assert_eq!(places(Some((1, 2)), &[true; 2], 2), Some(vec![0, 2]));
        assert_eq!(places(Some((3, 1)), &[true; 3], 2), None);
    }
}
