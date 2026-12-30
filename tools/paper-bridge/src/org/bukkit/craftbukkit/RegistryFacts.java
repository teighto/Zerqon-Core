package org.bukkit.craftbukkit;

import com.google.gson.JsonArray;
import com.google.gson.JsonElement;
import com.google.gson.JsonObject;
import io.github.teighto.zerqon.paper.GameData;
import java.util.LinkedHashSet;
import java.util.Locale;
import java.util.Set;
import net.kyori.adventure.text.Component;
import net.kyori.adventure.text.format.NamedTextColor;
import org.bukkit.NamespacedKey;
import org.bukkit.enchantments.Enchantment;
import org.bukkit.enchantments.EnchantmentTarget;
import org.bukkit.inventory.EquipmentSlotGroup;
import org.bukkit.inventory.ItemStack;
import org.bukkit.potion.PotionEffect;
import org.bukkit.potion.PotionEffectType;

/** Values of enchantments, damage types and effects, from the game's own data. */
@SuppressWarnings({"deprecation", "removal"})
final class RegistryFacts {
    /** Says that this class does not know the method. */
    static final Object UNKNOWN = new Object();
    private static final Set<String> HARMFUL = Set.of("slowness", "mining_fatigue", "instant_damage", "nausea", "blindness", "hunger", "weakness", "poison", "wither", "levitation", "unluck", "darkness", "wind_charged", "weaving", "oozing", "infested");
    private static final Set<String> NEUTRAL = Set.of("glowing", "bad_omen", "trial_omen", "raid_omen");
    private RegistryFacts() {}

    static Object answer(Class<?> type, Object self, NamespacedKey key, String method, Object[] arguments) {
        if (type == Enchantment.class) return enchantment((Enchantment) self, key, method, arguments);
        if (type == org.bukkit.damage.DamageType.class) return damage(key, method);
        return type == PotionEffectType.class ? effect((PotionEffectType) self, key, method, arguments) : UNKNOWN;
    }

    private static JsonObject file(String registry, NamespacedKey key) {
        JsonObject found = GameData.get().entry(registry, key.getKey());
        return found == null ? new JsonObject() : found;
    }
    private static int number(JsonObject data, String field, int standard) { return data.has(field) ? data.get(field).getAsInt() : standard; }
    /** Names in a list, a single name or a #tag. */
    private static Set<String> names(String registry, JsonElement value) {
        Set<String> result = new LinkedHashSet<>();
        if (value == null) return result;
        for (JsonElement entry : value instanceof JsonArray list ? list : java.util.List.of(value)) {
            String name = entry.getAsString();
            if (name.startsWith("#")) result.addAll(GameData.get().tag(registry, name.substring(name.indexOf(':') + 1))); else result.add(name.substring(name.indexOf(':') + 1));
        }
        return result;
    }

    private static Object enchantment(Enchantment self, NamespacedKey key, String method, Object[] arguments) {
        JsonObject data = file("enchantment", key);
        return switch (method) {
            case "getName" -> key.getKey().toUpperCase(Locale.ROOT);
            case "getMaxLevel" -> number(data, "max_level", 1);
            case "getStartLevel" -> 1;
            case "getAnvilCost" -> number(data, "anvil_cost", 1);
            case "getWeight" -> number(data, "weight", 1);
            case "getMinModifiedCost", "getMaxModifiedCost" -> { JsonObject cost = data.getAsJsonObject(method.startsWith("getMin") ? "min_cost" : "max_cost"); yield cost == null ? 0 : number(cost, "base", 0) + number(cost, "per_level_above_first", 0) * ((int) arguments[0] - 1); }
            case "isCursed" -> GameData.get().tag("enchantment", "curse").contains(key.getKey());
            case "isTreasure" -> GameData.get().tag("enchantment", "treasure").contains(key.getKey());
            case "isTradeable" -> GameData.get().tag("enchantment", "tradeable").contains(key.getKey());
            case "isDiscoverable" -> GameData.get().tag("enchantment", "in_enchanting_table").contains(key.getKey());
            case "canEnchantItem" -> arguments[0] instanceof ItemStack item && names("item", data.get("supported_items")).contains(item.getType().getKey().getKey());
            case "conflictsWith" -> arguments[0] == self || names("enchantment", data.get("exclusive_set")).contains(((Enchantment) arguments[0]).getKey().getKey());
            case "translationKey", "getTranslationKey" -> "enchantment." + key.getNamespace() + "." + key.getKey();
            case "description" -> Component.translatable("enchantment." + key.getNamespace() + "." + key.getKey());
            case "displayName" -> {
                Component name = Component.translatable("enchantment." + key.getNamespace() + "." + key.getKey(), self.isCursed() ? NamedTextColor.RED : NamedTextColor.GRAY);
                int level = (int) arguments[0];
                yield level == 1 && self.getMaxLevel() == 1 ? name : name.append(Component.space()).append(Component.translatable("enchantment.level." + level));
            }
            case "getActiveSlotGroups" -> {
                Set<EquipmentSlotGroup> groups = new LinkedHashSet<>();
                if (data.has("slots")) for (JsonElement slot : data.getAsJsonArray("slots")) { EquipmentSlotGroup group = EquipmentSlotGroup.getByName(slot.getAsString()); if (group != null) groups.add(group); }
                yield groups;
            }
            case "getItemTarget" -> target(data.has("supported_items") ? data.get("supported_items").toString() : "");
            default -> UNKNOWN;
        };
    }
    private static EnchantmentTarget target(String items) {
        String name = items.replace("\"", "").replace("#minecraft:enchantable/", "");
        return switch (name) {
            case "armor", "equippable" -> name.equals("armor") ? EnchantmentTarget.ARMOR : EnchantmentTarget.WEARABLE;
            case "head_armor" -> EnchantmentTarget.ARMOR_HEAD; case "chest_armor" -> EnchantmentTarget.ARMOR_TORSO; case "leg_armor" -> EnchantmentTarget.ARMOR_LEGS; case "foot_armor" -> EnchantmentTarget.ARMOR_FEET;
            case "bow" -> EnchantmentTarget.BOW; case "crossbow" -> EnchantmentTarget.CROSSBOW; case "trident" -> EnchantmentTarget.TRIDENT; case "fishing" -> EnchantmentTarget.FISHING_ROD;
            case "mining", "mining_loot" -> EnchantmentTarget.TOOL; case "durability" -> EnchantmentTarget.BREAKABLE; case "vanishing" -> EnchantmentTarget.VANISHABLE;
            default -> EnchantmentTarget.WEAPON;
        };
    }

    private static Object damage(NamespacedKey key, String method) {
        JsonObject data = file("damage_type", key);
        return switch (method) {
            case "getTranslationKey" -> data.has("message_id") ? data.get("message_id").getAsString() : key.getKey();
            case "getExhaustion" -> data.has("exhaustion") ? data.get("exhaustion").getAsFloat() : 0f;
            case "getDamageScaling" -> org.bukkit.damage.DamageScaling.valueOf(data.has("scaling") ? data.get("scaling").getAsString().toUpperCase(Locale.ROOT) : "NEVER");
            case "getDeathMessageType" -> org.bukkit.damage.DeathMessageType.valueOf(data.has("death_message_type") ? data.get("death_message_type").getAsString().toUpperCase(Locale.ROOT) : "DEFAULT");
            case "getDamageEffect" -> io.papermc.paper.InternalAPIBridge.get().getDamageEffect(data.has("effects") ? data.get("effects").getAsString() : "hurt");
            default -> UNKNOWN;
        };
    }

    private static Object effect(PotionEffectType self, NamespacedKey key, String method, Object[] arguments) {
        String name = key.getKey();
        return switch (method) {
            case "isInstant" -> name.equals("instant_health") || name.equals("instant_damage") || name.equals("saturation");
            case "createEffect" -> new PotionEffect(self, (int) arguments[0], (int) arguments[1]);
            case "getDurationModifier" -> 1.0;
            case "getCategory" -> HARMFUL.contains(name) ? org.bukkit.potion.PotionEffectTypeCategory.HARMFUL : NEUTRAL.contains(name) ? org.bukkit.potion.PotionEffectTypeCategory.NEUTRAL : org.bukkit.potion.PotionEffectTypeCategory.BENEFICIAL;
            case "getEffectCategory" -> HARMFUL.contains(name) ? PotionEffectType.Category.HARMFUL : NEUTRAL.contains(name) ? PotionEffectType.Category.NEUTRAL : PotionEffectType.Category.BENEFICIAL;
            case "translationKey", "getTranslationKey" -> "effect." + key.getNamespace() + "." + name;
            default -> UNKNOWN;
        };
    }
}
