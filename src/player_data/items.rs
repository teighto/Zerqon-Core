//! Vanilla 26.3 ItemStackWithSlot compound bodies. The list writer supplies
//! the tag type and length. Registry IDs on the wire become resource names.
use super::{byte, int, string, tag, utf};
use zerqon_inventory::{ComponentValue, EffectDetails, FireworkExplosion, ItemCatalog, ItemStack};

// Registry order from the 26.3 (protocol 777) registries report.
const POTIONS: [&str; 46] = [
    "minecraft:water",
    "minecraft:mundane",
    "minecraft:thick",
    "minecraft:awkward",
    "minecraft:night_vision",
    "minecraft:long_night_vision",
    "minecraft:invisibility",
    "minecraft:long_invisibility",
    "minecraft:leaping",
    "minecraft:long_leaping",
    "minecraft:strong_leaping",
    "minecraft:fire_resistance",
    "minecraft:long_fire_resistance",
    "minecraft:swiftness",
    "minecraft:long_swiftness",
    "minecraft:strong_swiftness",
    "minecraft:slowness",
    "minecraft:long_slowness",
    "minecraft:strong_slowness",
    "minecraft:turtle_master",
    "minecraft:long_turtle_master",
    "minecraft:strong_turtle_master",
    "minecraft:water_breathing",
    "minecraft:long_water_breathing",
    "minecraft:healing",
    "minecraft:strong_healing",
    "minecraft:harming",
    "minecraft:strong_harming",
    "minecraft:poison",
    "minecraft:long_poison",
    "minecraft:strong_poison",
    "minecraft:regeneration",
    "minecraft:long_regeneration",
    "minecraft:strong_regeneration",
    "minecraft:strength",
    "minecraft:long_strength",
    "minecraft:strong_strength",
    "minecraft:weakness",
    "minecraft:long_weakness",
    "minecraft:luck",
    "minecraft:slow_falling",
    "minecraft:long_slow_falling",
    "minecraft:wind_charged",
    "minecraft:weaving",
    "minecraft:oozing",
    "minecraft:infested",
];
pub(crate) const EFFECTS: [&str; 40] = [
    "minecraft:speed",
    "minecraft:slowness",
    "minecraft:haste",
    "minecraft:mining_fatigue",
    "minecraft:strength",
    "minecraft:instant_health",
    "minecraft:instant_damage",
    "minecraft:jump_boost",
    "minecraft:nausea",
    "minecraft:regeneration",
    "minecraft:resistance",
    "minecraft:fire_resistance",
    "minecraft:water_breathing",
    "minecraft:invisibility",
    "minecraft:blindness",
    "minecraft:night_vision",
    "minecraft:hunger",
    "minecraft:weakness",
    "minecraft:poison",
    "minecraft:wither",
    "minecraft:health_boost",
    "minecraft:absorption",
    "minecraft:saturation",
    "minecraft:glowing",
    "minecraft:levitation",
    "minecraft:luck",
    "minecraft:unluck",
    "minecraft:slow_falling",
    "minecraft:conduit_power",
    "minecraft:dolphins_grace",
    "minecraft:bad_omen",
    "minecraft:hero_of_the_village",
    "minecraft:darkness",
    "minecraft:trial_omen",
    "minecraft:raid_omen",
    "minecraft:wind_charged",
    "minecraft:weaving",
    "minecraft:oozing",
    "minecraft:infested",
    "minecraft:breath_of_the_nautilus",
];
const DYES: [&str; 16] = [
    "white",
    "orange",
    "magenta",
    "light_blue",
    "yellow",
    "lime",
    "pink",
    "gray",
    "light_gray",
    "cyan",
    "purple",
    "blue",
    "brown",
    "green",
    "red",
    "black",
];

fn list(out: &mut Vec<u8>, name: &str, kind: u8, size: usize) {
    tag(out, 9, name);
    out.push(kind);
    out.extend_from_slice(&(size as i32).to_be_bytes());
}

fn details(out: &mut Vec<u8>, effect: &EffectDetails) {
    byte(out, "amplifier", effect.amplifier as i8);
    int(out, "duration", effect.duration);
    byte(out, "ambient", effect.ambient as i8);
    byte(out, "show_particles", effect.particles as i8);
    byte(out, "show_icon", effect.icon as i8);
    if let Some(hidden) = &effect.hidden {
        tag(out, 10, "hidden_effect");
        details(out, hidden);
    }
    out.push(0);
}

fn explosion(out: &mut Vec<u8>, value: &FireworkExplosion) {
    const SHAPES: [&str; 5] = ["small_ball", "large_ball", "star", "creeper", "burst"];
    string(out, "shape", SHAPES[usize::from(value.shape)]);
    for (name, colors) in [
        ("colors", &value.colors),
        ("fade_colors", &value.fade_colors),
    ] {
        tag(out, 11, name);
        out.extend_from_slice(&(colors.len() as i32).to_be_bytes());
        for color in colors {
            out.extend_from_slice(&color.to_be_bytes());
        }
    }
    byte(out, "has_trail", value.has_trail as i8);
    byte(out, "has_twinkle", value.has_twinkle as i8);
    out.push(0);
}

fn component(out: &mut Vec<u8>, value: &ComponentValue) {
    use ComponentValue::*;
    let key = value.key();
    match value {
        MaxStackSize(n) | OminousBottleAmplifier(n) => int(out, key, i32::from(*n)),
        Damage(n) | MaxDamage(n) | RepairCost(n) => int(out, key, *n as i32),
        Unbreakable => {
            tag(out, 10, key);
            out.push(0);
        }
        CustomName(text) | ItemName(text) | ItemModel(text) | PaintingVariant(text) => {
            string(out, key, text);
        }
        TranslatedItemName(translation) => {
            tag(out, 10, key);
            string(out, "translate", translation);
            out.push(0);
        }
        Lore(lines) => {
            list(out, key, 8, lines.len());
            for line in lines {
                utf(out, line);
            }
        }
        Rarity(index) => {
            let names = ["common", "uncommon", "rare", "epic"];
            string(out, key, names[usize::from(*index)]);
        }
        EnchantmentGlint(enabled) => byte(out, key, *enabled as i8),
        Enchantments(entries) | StoredEnchantments(entries) => {
            tag(out, 10, key);
            for (name, level) in entries {
                int(out, name, i32::from(*level));
            }
            out.push(0);
        }
        ChargedProjectiles(arrows) => {
            list(out, key, 10, arrows.len());
            for arrow in arrows {
                string(out, "id", arrow.key());
                int(out, "count", 1);
                if let zerqon_inventory::ArrowAmmo::Tipped(potion) = arrow {
                    tag(out, 10, "components");
                    component(out, &PotionContents(potion.clone()));
                    out.push(0);
                } else if let zerqon_inventory::ArrowAmmo::Rocket(rocket) = arrow {
                    tag(out, 10, "components");
                    component(out, &Fireworks(rocket.clone()));
                    out.push(0);
                }
                out.push(0);
            }
        }
        PotionContents(contents) => {
            tag(out, 10, key);
            if let Some(id) = contents.potion {
                string(out, "potion", POTIONS[usize::from(id)]);
            }
            if let Some(color) = contents.color {
                int(out, "custom_color", color);
            }
            if let Some(name) = &contents.custom_name {
                string(out, "custom_name", name);
            }
            if !contents.effects.is_empty() {
                list(out, "custom_effects", 10, contents.effects.len());
                for effect in &contents.effects {
                    string(out, "id", EFFECTS[usize::from(effect.id)]);
                    details(out, &effect.details);
                }
            }
            out.push(0);
        }
        SuspiciousStewEffects(effects) => {
            list(out, key, 10, effects.len());
            for effect in effects {
                string(out, "id", EFFECTS[usize::from(effect.id)]);
                int(out, "duration", effect.duration);
                out.push(0);
            }
        }
        Fireworks(rocket) => {
            tag(out, 10, key);
            byte(out, "flight_duration", rocket.flight_duration as i8);
            list(out, "explosions", 10, rocket.explosions.len());
            for value in &rocket.explosions {
                explosion(out, value);
            }
            out.push(0);
        }
        FireworkExplosion(value) => {
            tag(out, 10, key);
            explosion(out, value);
        }
        Trim(trim) => {
            tag(out, 10, key);
            string(out, "material", &trim.material);
            string(out, "pattern", &trim.pattern);
            out.push(0);
        }
        BannerPatterns(layers) => {
            list(out, key, 10, layers.len());
            for layer in layers {
                string(out, "pattern", &layer.pattern);
                string(out, "color", DYES[usize::from(layer.color)]);
                out.push(0);
            }
        }
        TooltipDisplay(display) => {
            tag(out, 10, key);
            byte(out, "hide_tooltip", display.hide_tooltip as i8);
            list(out, "hidden_components", 8, display.hidden_components.len());
            for name in &display.hidden_components {
                utf(out, name);
            }
            out.push(0);
        }
        CustomData(bytes) | BucketEntityData(bytes) => {
            // The validated wire compound includes type 10 but no root name.
            tag(out, 10, key);
            out.extend_from_slice(&bytes[1..]);
        }
        BlockState(properties) => {
            tag(out, 10, key);
            for (property, value) in properties {
                string(out, property, value);
            }
            out.push(0);
        }
    }
}

pub(super) fn item(stack: &ItemStack, catalog: &ItemCatalog, slot: i8) -> crate::Result<Vec<u8>> {
    body(stack, catalog, Some(slot))
}

pub(super) fn body(
    stack: &ItemStack,
    catalog: &ItemCatalog,
    slot: Option<i8>,
) -> crate::Result<Vec<u8>> {
    catalog.validate_stack(stack)?;
    let mut out = Vec::new();
    if let Some(slot) = slot {
        byte(&mut out, "Slot", slot);
    }
    string(&mut out, "id", &catalog.item(stack.item())?.key);
    int(&mut out, "count", i32::from(stack.count()));
    let patch = stack.patch();
    if !patch.added().is_empty() || !patch.removed().is_empty() {
        tag(&mut out, 10, "components");
        for value in patch.added().values() {
            component(&mut out, value);
        }
        for id in patch.removed() {
            let key = &catalog.component(*id)?.key;
            tag(&mut out, 10, &format!("!{key}"));
            out.push(0);
        }
        out.push(0);
    }
    out.push(0);
    Ok(out)
}
