//! Recipes whose result depends on what the ingredients hold: dyes, repairs,
//! copies of banners and books, fireworks, pots and tipped arrows.
use super::*;
use crate::{
    ComponentValue, FireworkExplosion, Fireworks, PackedItem, PotDecorations, WrittenBook,
    anvil::{component, damage, levels, max_damage, set},
    workstations::dye,
};

/// The colors of leather and of fireworks by dye, in the order of their ids.
const DYES: [(i32, i32); 16] = [
    (16383998, 15790320),
    (16351261, 15435844),
    (13061821, 12801229),
    (3847130, 6719955),
    (16701501, 14602026),
    (8439583, 4312372),
    (15961002, 14188952),
    (4673362, 4408131),
    (10329495, 11250603),
    (1481884, 2651799),
    (8991416, 8073150),
    (3949738, 2437522),
    (8606770, 5320730),
    (6192150, 3887386),
    (11546150, 11743532),
    (1908001, 1973019),
];
/// Banners with more patterns cannot be copied.
const MAX_COPIED_LAYERS: usize = 6;

#[derive(Debug)]
pub(super) enum Special {
    /// Changes the item and keeps all that it holds.
    Transmute {
        input: Ingredient,
        material: Ingredient,
        result: ItemId,
    },
    Dye {
        target: Ingredient,
        dye: Ingredient,
        result: ItemId,
    },
    CopyBanner {
        banner: Ingredient,
        result: ItemId,
    },
    CopyBook {
        source: Ingredient,
        material: Ingredient,
        result: ItemId,
    },
    Rocket {
        shell: Ingredient,
        fuel: Ingredient,
        star: Ingredient,
        result: ItemId,
        count: u8,
    },
    Star {
        fuel: Ingredient,
        dye: Ingredient,
        trail: Ingredient,
        twinkle: Ingredient,
        shapes: Vec<(u8, Ingredient)>,
        result: ItemId,
    },
    Fade {
        target: Ingredient,
        dye: Ingredient,
        result: ItemId,
    },
    Shield {
        target: Ingredient,
        banner: Ingredient,
        result: ItemId,
    },
    Pot {
        /// Back, left, right and front.
        sides: [Ingredient; 4],
        result: ItemId,
    },
    Imbue {
        source: Ingredient,
        material: Ingredient,
        result: ItemId,
        count: u8,
    },
    Repair,
}

fn takes(ingredient: &Ingredient, stack: &ItemStack) -> bool {
    ingredient.binary_search(&stack.item()).is_ok()
}

fn dye_of(catalog: &ItemCatalog, stack: &ItemStack) -> Option<usize> {
    dye(&catalog.item(stack.item()).ok()?.key, "_dye").map(usize::from)
}

fn layers<'a>(catalog: &ItemCatalog, stack: &'a ItemStack) -> &'a [crate::BannerLayer] {
    match component(catalog, stack, "minecraft:banner_patterns") {
        Some(ComponentValue::BannerPatterns(layers)) => layers,
        _ => &[],
    }
}

/// The mean of the colors, as bright as they are on average.
fn mixed(colors: impl IntoIterator<Item = i32>) -> i32 {
    let (mut sum, mut bright, mut count) = ([0_i32; 3], 0, 0);
    for color in colors {
        let parts = [color >> 16 & 255, color >> 8 & 255, color & 255];
        for (sum, part) in sum.iter_mut().zip(parts) {
            *sum += part;
        }
        bright += parts.into_iter().max().unwrap_or(0);
        count += 1;
    }
    if count == 0 {
        return 0;
    }
    let mean = sum.map(|sum| sum / count);
    let most = mean.into_iter().max().unwrap_or(0) as f32;
    if most == 0.0 {
        return 0;
    }
    let bright = bright as f32 / count as f32;
    mean.into_iter().fold(0, |color, part| {
        color << 8 | (part as f32 * bright / most) as i32
    })
}

impl ItemCatalog {
    /// A piece of leather in the mean of these colors of dye.
    pub fn dyed(&self, stack: &ItemStack, dyes: &[u8]) -> Result<ItemStack, ItemError> {
        let colors = dyes.iter().filter_map(|dye| DYES.get(usize::from(*dye)));
        let color = mixed(colors.map(|(color, _)| *color));
        with(self, stack.clone(), ComponentValue::DyedColor(color))
    }
}

/// An item of another kind with everything that the first one holds.
fn turned(stack: &ItemStack, result: ItemId, count: u8) -> Result<ItemStack, ItemError> {
    ItemStack::new(result, count, stack.patch().clone())
}

fn with(
    catalog: &ItemCatalog,
    stack: ItemStack,
    value: ComponentValue,
) -> Result<ItemStack, ItemError> {
    let mut patch = stack.patch().clone();
    set(catalog, &mut patch, value)?;
    ItemStack::new(stack.item(), stack.count(), patch)
}

/// One item of the first kind and at least one of the other, nothing else.
fn one_and_many<'a>(
    items: &[(usize, &'a ItemStack)],
    one: &Ingredient,
    many: &Ingredient,
) -> Option<(usize, &'a ItemStack, Vec<&'a ItemStack>)> {
    let mut found = None;
    let mut others = Vec::new();
    for &(index, stack) in items {
        if takes(one, stack) {
            if found.replace((index, stack)).is_some() {
                return None;
            }
        } else if takes(many, stack) {
            others.push(stack);
        } else {
            return None;
        }
    }
    let (index, stack) = found?;
    (!others.is_empty()).then_some((index, stack, others))
}

/// The result and the ingredients that stay in their slots.
pub(super) type Crafted = (ItemStack, BTreeMap<usize, ItemStack>);

impl Special {
    /// None when this kind of recipe is unknown.
    pub(super) fn parse(
        kind: &str,
        fields: &Map<String, Value>,
        resolver: &mut TagResolver<'_>,
        grid_size: usize,
    ) -> Result<Result<Self, CraftingExclusionReason>, ItemError> {
        let mut part = |name: &str| {
            resolver.ingredient(
                fields
                    .get(name)
                    .ok_or(ItemError::Invalid("missing special crafting ingredient"))?,
            )
        };
        let parsed = match kind.strip_prefix("minecraft:").unwrap_or(kind) {
            "crafting_transmute" => {
                if fields.contains_key("material_count") {
                    let kind = kind.to_owned();
                    return Ok(Err(CraftingExclusionReason::UnsupportedType(kind)));
                }
                Self::Transmute {
                    input: part("input")?,
                    material: part("material")?,
                    result: ItemId(0),
                }
            }
            "crafting_dye" => Self::Dye {
                target: part("target")?,
                dye: part("dye")?,
                result: ItemId(0),
            },
            "crafting_special_bannerduplicate" => Self::CopyBanner {
                banner: part("banner")?,
                result: ItemId(0),
            },
            "crafting_special_bookcloning" => Self::CopyBook {
                source: part("source")?,
                material: part("material")?,
                result: ItemId(0),
            },
            "crafting_special_firework_rocket" => Self::Rocket {
                shell: part("shell")?,
                fuel: part("fuel")?,
                star: part("star")?,
                result: ItemId(0),
                count: 1,
            },
            "crafting_special_firework_star" => {
                let mut shapes = Vec::new();
                let given = object(
                    fields
                        .get("shapes")
                        .ok_or(ItemError::Invalid("missing firework shapes"))?,
                )?;
                let (fuel, dye) = (part("fuel")?, part("dye")?);
                let (trail, twinkle) = (part("trail")?, part("twinkle")?);
                for (name, value) in given {
                    let shape = ["small_ball", "large_ball", "star", "creeper", "burst"]
                        .iter()
                        .position(|shape| shape == name)
                        .ok_or(ItemError::Invalid("unknown firework shape"))?;
                    shapes.push((shape as u8, resolver.ingredient(value)?));
                }
                Self::Star {
                    fuel,
                    dye,
                    trail,
                    twinkle,
                    shapes,
                    result: ItemId(0),
                }
            }
            "crafting_special_firework_star_fade" => Self::Fade {
                target: part("target")?,
                dye: part("dye")?,
                result: ItemId(0),
            },
            "crafting_special_shielddecoration" => Self::Shield {
                target: part("target")?,
                banner: part("banner")?,
                result: ItemId(0),
            },
            "crafting_decorated_pot" | "crafting_imbue" if grid_size < 3 => {
                return Ok(Err(CraftingExclusionReason::DoesNotFit));
            }
            "crafting_decorated_pot" => Self::Pot {
                sides: [part("back")?, part("left")?, part("right")?, part("front")?],
                result: ItemId(0),
            },
            "crafting_imbue" => Self::Imbue {
                source: part("source")?,
                material: part("material")?,
                result: ItemId(0),
                count: 1,
            },
            "crafting_special_repairitem" => return Ok(Ok(Self::Repair)),
            _ => {
                let kind = kind.to_owned();
                return Ok(Err(CraftingExclusionReason::UnsupportedType(kind)));
            }
        };
        let output = match parse_output(fields, resolver)? {
            Ok(output) => output,
            Err(reason) => return Ok(Err(reason)),
        };
        Ok(Ok(parsed.producing(output.item(), output.count())))
    }

    fn producing(mut self, item: ItemId, amount: u8) -> Self {
        match &mut self {
            Self::Rocket { result, count, .. } | Self::Imbue { result, count, .. } => {
                (*result, *count) = (item, amount);
            }
            Self::Transmute { result, .. }
            | Self::Dye { result, .. }
            | Self::CopyBanner { result, .. }
            | Self::CopyBook { result, .. }
            | Self::Star { result, .. }
            | Self::Fade { result, .. }
            | Self::Shield { result, .. }
            | Self::Pot { result, .. } => *result = item,
            Self::Repair => {}
        }
        self
    }

    /// The result and the ingredients that stay in their slots.
    /// Whether the recipe book does not show it.
    pub(super) fn unlisted(&self) -> bool {
        !matches!(
            self,
            Self::Transmute { .. } | Self::Dye { .. } | Self::Imbue { .. }
        )
    }

    pub(super) fn craft(
        &self,
        grid: &[Slot],
        catalog: &ItemCatalog,
    ) -> Result<Option<Crafted>, ItemError> {
        let items: Vec<_> = grid
            .iter()
            .enumerate()
            .filter_map(|(index, slot)| Some((index, slot.as_ref()?)))
            .collect();
        let mut kept = BTreeMap::new();
        let output = match self {
            Self::Transmute {
                input,
                material,
                result,
            } => {
                let Some((_, stack, materials)) = one_and_many(&items, input, material) else {
                    return Ok(None);
                };
                let output = turned(stack, *result, 1)?;
                if materials.len() != 1 || output.same_kind(stack) {
                    return Ok(None);
                }
                output
            }
            Self::Dye {
                target,
                dye,
                result,
            } => {
                let Some((_, stack, dyes)) = one_and_many(&items, target, dye) else {
                    return Ok(None);
                };
                let old = match component(catalog, stack, "minecraft:dyed_color") {
                    Some(ComponentValue::DyedColor(color)) => Some(*color),
                    _ => None,
                };
                let dyes = dyes.iter().filter_map(|stack| dye_of(catalog, stack));
                let color = mixed(old.into_iter().chain(dyes.map(|dye| DYES[dye].0)));
                let output = turned(stack, *result, 1)?;
                with(catalog, output, ComponentValue::DyedColor(color))?
            }
            Self::CopyBanner { banner, result } => {
                let &[(first, a), (second, b)] = items.as_slice() else {
                    return Ok(None);
                };
                if !takes(banner, a) || !takes(banner, b) {
                    return Ok(None);
                }
                let counts = [a, b].map(|stack| layers(catalog, stack).len());
                let (index, pattern) = match counts {
                    [1..=MAX_COPIED_LAYERS, 0] => (first, a),
                    [0, 1..=MAX_COPIED_LAYERS] => (second, b),
                    _ => return Ok(None),
                };
                kept.insert(index, pattern.with_count(1)?);
                turned(pattern, *result, 1)?
            }
            Self::CopyBook {
                source,
                material,
                result,
            } => {
                let Some((index, book, materials)) = one_and_many(&items, source, material) else {
                    return Ok(None);
                };
                let key = "minecraft:written_book_content";
                let Some(ComponentValue::WrittenBook(content)) = component(catalog, book, key)
                else {
                    return Ok(None);
                };
                if content.generation >= 2 {
                    return Ok(None);
                }
                kept.insert(index, book.with_count(1)?);
                let copy = WrittenBook {
                    generation: content.generation + 1,
                    ..content.clone()
                };
                let output = turned(book, *result, materials.len() as u8)?;
                with(catalog, output, ComponentValue::WrittenBook(copy))?
            }
            Self::Rocket {
                shell,
                fuel,
                star,
                result,
                count,
            } => {
                let (mut shells, mut flight, mut explosions) = (0, 0, Vec::new());
                for &(_, stack) in &items {
                    if takes(shell, stack) {
                        shells += 1;
                    } else if takes(fuel, stack) {
                        flight += 1;
                    } else if takes(star, stack) {
                        let key = "minecraft:firework_explosion";
                        if let Some(ComponentValue::FireworkExplosion(value)) =
                            component(catalog, stack, key)
                        {
                            explosions.push(value.clone());
                        }
                    } else {
                        return Ok(None);
                    }
                }
                if shells != 1 || !(1..=3).contains(&flight) {
                    return Ok(None);
                }
                let rocket = ComponentValue::Fireworks(Fireworks {
                    flight_duration: flight,
                    explosions,
                });
                let output = ItemStack::new(*result, *count, ValidatedPatch::default())?;
                with(catalog, output, rocket)?
            }
            Self::Star {
                fuel,
                dye,
                trail,
                twinkle,
                shapes,
                result,
            } => {
                let mut star = FireworkExplosion {
                    shape: 0,
                    colors: Vec::new(),
                    fade_colors: Vec::new(),
                    has_trail: false,
                    has_twinkle: false,
                };
                let (mut fueled, mut shaped) = (false, false);
                for &(_, stack) in &items {
                    let seen = if takes(twinkle, stack) {
                        &mut star.has_twinkle
                    } else if takes(trail, stack) {
                        &mut star.has_trail
                    } else if takes(fuel, stack) {
                        &mut fueled
                    } else if let Some(dye) = dye_of(catalog, stack).filter(|_| takes(dye, stack)) {
                        star.colors.push(DYES[dye].1);
                        continue;
                    } else if let Some((shape, _)) =
                        shapes.iter().find(|(_, items)| takes(items, stack))
                    {
                        star.shape = *shape;
                        &mut shaped
                    } else {
                        return Ok(None);
                    };
                    if std::mem::replace(seen, true) {
                        return Ok(None);
                    }
                }
                if !fueled || star.colors.is_empty() {
                    return Ok(None);
                }
                let output = ItemStack::new(*result, 1, ValidatedPatch::default())?;
                with(catalog, output, ComponentValue::FireworkExplosion(star))?
            }
            Self::Fade {
                target,
                dye,
                result,
            } => {
                let Some((_, stack, dyes)) = one_and_many(&items, target, dye) else {
                    return Ok(None);
                };
                let mut star = match component(catalog, stack, "minecraft:firework_explosion") {
                    Some(ComponentValue::FireworkExplosion(star)) => star.clone(),
                    _ => FireworkExplosion {
                        shape: 0,
                        colors: Vec::new(),
                        fade_colors: Vec::new(),
                        has_trail: false,
                        has_twinkle: false,
                    },
                };
                star.fade_colors = dyes
                    .iter()
                    .filter_map(|stack| dye_of(catalog, stack))
                    .map(|dye| DYES[dye].1)
                    .collect();
                let output = turned(stack, *result, 1)?;
                with(catalog, output, ComponentValue::FireworkExplosion(star))?
            }
            Self::Shield {
                target,
                banner,
                result,
            } => {
                let Some((_, shield, banners)) = one_and_many(&items, target, banner) else {
                    return Ok(None);
                };
                let &[banner] = banners.as_slice() else {
                    return Ok(None);
                };
                let color = dye(&catalog.item(banner.item())?.key, "_banner");
                let Some(color) = color.filter(|_| layers(catalog, shield).is_empty()) else {
                    return Ok(None);
                };
                let mut output = turned(shield, *result, 1)?;
                let patterns = layers(catalog, banner);
                if !patterns.is_empty() {
                    let patterns = ComponentValue::BannerPatterns(patterns.to_vec());
                    output = with(catalog, output, patterns)?;
                }
                with(catalog, output, ComponentValue::BaseColor(color))?
            }
            Self::Pot { sides, result } => {
                if grid.len() != 9 || items.len() != 4 {
                    return Ok(None);
                }
                let mut chosen = Vec::new();
                for (side, index) in sides.iter().zip([1, 3, 5, 7]) {
                    match &grid[index] {
                        Some(stack) if takes(side, stack) => {
                            chosen.push(Some(PackedItem::pack(&stack.with_count(1)?, catalog)?));
                        }
                        _ => return Ok(None),
                    }
                }
                let decorations =
                    PotDecorations(chosen.try_into().map_err(|_| ItemError::Invalid("pot"))?);
                let output = ItemStack::new(*result, 1, ValidatedPatch::default())?;
                with(
                    catalog,
                    output,
                    ComponentValue::PotDecorations(Box::new(decorations)),
                )?
            }
            Self::Imbue {
                source,
                material,
                result,
                count,
            } => {
                let fits = |(index, stack): &(usize, &ItemStack)| {
                    takes(if *index == 4 { source } else { material }, stack)
                };
                if grid.len() != 9 || items.len() != 9 || !items.iter().all(fits) {
                    return Ok(None);
                }
                let output = ItemStack::new(*result, *count, ValidatedPatch::default())?;
                match component(catalog, items[4].1, "minecraft:potion_contents") {
                    Some(potion) => with(catalog, output, potion.clone())?,
                    None => output,
                }
            }
            Self::Repair => {
                let &[(_, a), (_, b)] = items.as_slice() else {
                    return Ok(None);
                };
                let usual = catalog.item(a.item())?.max_damage;
                let (Some(first), Some(second)) =
                    (max_damage(catalog, a)?, max_damage(catalog, b)?)
                else {
                    return Ok(None);
                };
                let worn = catalog.component_id("minecraft:damage");
                let whole = |stack: &ItemStack| {
                    worn.is_some_and(|id| {
                        !stack.patch().removed().contains(&id)
                            && (usual.is_some() || stack.patch().added().contains_key(&id))
                    })
                };
                if a.item() != b.item() || a.count() != 1 || b.count() != 1 {
                    return Ok(None);
                }
                if !whole(a) || !whole(b) {
                    return Ok(None);
                }
                let most = first.max(second);
                let left = u64::from(first.saturating_sub(damage(catalog, a)))
                    + u64::from(second.saturating_sub(damage(catalog, b)))
                    + u64::from(most) * 5 / 100;
                let mut patch = ValidatedPatch::default();
                if usual != Some(most) {
                    set(catalog, &mut patch, ComponentValue::MaxDamage(most))?;
                }
                let worn = u64::from(most).saturating_sub(left) as u32;
                if worn > 0 || usual.is_none() {
                    set(catalog, &mut patch, ComponentValue::Damage(worn))?;
                }
                let mut curses = BTreeMap::new();
                for stack in [a, b] {
                    for (name, level) in levels(catalog, stack, false).into_iter().flatten() {
                        if name.ends_with("_curse") {
                            let known = curses.entry(name.clone()).or_insert(0);
                            *known = (*level).max(*known);
                        }
                    }
                }
                if !curses.is_empty() {
                    set(catalog, &mut patch, ComponentValue::Enchantments(curses))?;
                }
                ItemStack::new(a.item(), 1, patch)?
            }
        };
        Ok(Some((output, kept)))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn mixed_dyes_keep_their_brightness() {
        let [white, red, yellow, black] = [0, 14, 4, 15].map(|dye: usize| DYES[dye].0);
        assert_eq!(mixed([red]), red);
        assert_eq!(mixed([]), 0);
        assert_eq!(mixed([0, 0]), 0);
        // The brightest part of the mix is the mean of the brightest parts.
        for pair in [[red, yellow], [white, black], [yellow, black]] {
            let brightest = |color: i32| (color >> 16).max(color >> 8 & 255).max(color & 255);
            let mean = pair.into_iter().map(brightest).sum::<i32>() / 2;
            assert!((brightest(mixed(pair)) - mean).abs() <= 1, "{pair:?}");
        }
    }
}
