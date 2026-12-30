package org.bukkit.craftbukkit.inventory;

import com.google.common.collect.Multimap;
import com.google.gson.JsonArray;
import com.google.gson.JsonElement;
import com.google.gson.JsonNull;
import com.google.gson.JsonObject;
import com.google.gson.JsonPrimitive;
import io.github.teighto.zerqon.paper.GameData;
import io.github.teighto.zerqon.paper.Nbt;
import io.github.teighto.zerqon.paper.Stubs;
import java.util.ArrayList;
import java.util.Arrays;
import java.util.Collection;
import java.util.LinkedHashMap;
import java.util.LinkedHashSet;
import java.util.List;
import java.util.Map;
import java.util.Set;
import net.kyori.adventure.text.Component;
import net.kyori.adventure.text.format.TextDecoration;
import net.kyori.adventure.text.serializer.gson.GsonComponentSerializer;
import net.kyori.adventure.text.serializer.legacy.LegacyComponentSerializer;
import net.md_5.bungee.api.chat.BaseComponent;
import org.bukkit.Color;
import org.bukkit.DyeColor;
import org.bukkit.FireworkEffect;
import org.bukkit.Material;
import org.bukkit.NamespacedKey;
import org.bukkit.OfflinePlayer;
import org.bukkit.Registry;
import org.bukkit.attribute.Attribute;
import org.bukkit.attribute.AttributeModifier;
import org.bukkit.block.banner.Pattern;
import org.bukkit.craftbukkit.CraftServer;
import org.bukkit.craftbukkit.persistence.CraftPersistentDataContainer;
import org.bukkit.craftbukkit.profile.CraftPlayerProfile;
import org.bukkit.enchantments.Enchantment;
import org.bukkit.inventory.ItemFlag;
import org.bukkit.inventory.ItemRarity;
import org.bukkit.inventory.ItemStack;
import org.bukkit.inventory.meta.*;
import org.bukkit.inventory.meta.components.CustomModelDataComponent;
import org.bukkit.potion.PotionEffect;
import org.bukkit.potion.PotionEffectType;
import org.bukkit.potion.PotionType;

/** Item details. A view of the item's components; kinds such as books add their interface at runtime. */
@SuppressWarnings({"deprecation", "removal"})
public abstract class CraftMetaItem implements ItemMeta, Damageable, Repairable {
    private static final GsonComponentSerializer JSON = GsonComponentSerializer.gson();
    private static final LegacyComponentSerializer LEGACY = LegacyComponentSerializer.builder().character('§').hexColors().useUnusualXRepeatedCharacterHexFormat().build();
    private static final Map<ItemFlag, String> HIDDEN = Map.of(ItemFlag.HIDE_ENCHANTS, "enchantments", ItemFlag.HIDE_ATTRIBUTES, "attribute_modifiers", ItemFlag.HIDE_UNBREAKABLE, "unbreakable",
            ItemFlag.HIDE_DESTROYS, "can_break", ItemFlag.HIDE_PLACED_ON, "can_place_on", ItemFlag.HIDE_ADDITIONAL_TOOLTIP, "potion_contents", ItemFlag.HIDE_DYE, "dyed_color",
            ItemFlag.HIDE_ARMOR_TRIM, "trim", ItemFlag.HIDE_STORED_ENCHANTS, "stored_enchantments");
    private final CraftItemStack item;
    private CraftPersistentDataContainer container;

    protected CraftMetaItem(CraftItemStack item) { this.item = item; }
    static ItemMeta create(Material type, CraftItemStack item) {
        Class<?> kind = type(type);
        return kind == ItemMeta.class ? Stubs.create(CraftMetaItem.class, item) : Stubs.create(CraftMetaItem.class, List.of(kind), item);
    }
    static Class<? extends ItemMeta> type(Material type) {
        String name = type.getKey().getKey();
        if (name.endsWith("_banner")) return BannerMeta.class;
        if (name.endsWith("_head") || name.endsWith("_skull")) return SkullMeta.class;
        if (name.startsWith("leather_") && !name.equals("leather_horse_armor")) return ColorableArmorMeta.class;
        if (CraftItemType.tag("trimmable_armor").contains(name)) return ArmorMeta.class;
        if (name.endsWith("_spawn_egg")) return SpawnEggMeta.class;
        return switch (name) {
            case "leather_horse_armor", "wolf_armor" -> LeatherArmorMeta.class;
            case "written_book" -> BookMeta.class;
            case "writable_book" -> WritableBookMeta.class;
            case "enchanted_book" -> EnchantmentStorageMeta.class;
            case "potion", "splash_potion", "lingering_potion", "tipped_arrow" -> PotionMeta.class;
            case "firework_rocket" -> FireworkMeta.class;
            case "firework_star" -> FireworkEffectMeta.class;
            case "crossbow" -> CrossbowMeta.class;
            case "suspicious_stew" -> SuspiciousStewMeta.class;
            case "filled_map" -> MapMeta.class;
            case "compass" -> CompassMeta.class;
            case "knowledge_book" -> KnowledgeBookMeta.class;
            case "ominous_bottle" -> OminousBottleMeta.class;
            case "bundle" -> BundleMeta.class;
            case "shield" -> ShieldMeta.class;
            default -> name.endsWith("shulker_box") || name.equals("spawner") || name.equals("chest") || name.equals("barrel") || name.endsWith("_sign") ? BlockStateMeta.class
                    : GameData.get().blocks().containsKey(name) && !GameData.get().blocks().get(name).values().isEmpty() ? BlockDataMeta.class : ItemMeta.class;
        };
    }
    CraftItemStack stored() { saveContainer(); return item; }

    // Text. Plain text keeps the plain form, which stacks with items the game made.
    static Component text(String kind, JsonElement value) { return kind.startsWith("rich") ? JSON.deserialize(value.getAsString()) : kind.equals("translated_item_name") ? Component.translatable(value.getAsString()) : LEGACY.deserialize(value.getAsString()); }
    private static boolean plain(Component value) { return value instanceof net.kyori.adventure.text.TextComponent text && value.children().isEmpty() && !value.hasStyling() && text.content().indexOf('§') < 0; }
    private static String plainText(Component value) { return ((net.kyori.adventure.text.TextComponent) value).content(); }
    private Component name(String component) { JsonElement value = item.component(component); return value == null ? null : text(item.kind(component), value); }
    private void name(String component, Component value) {
        if (value == null) item.component(component, null, null);
        else if (plain(value)) item.component(component, component, new JsonPrimitive(plainText(value)));
        else item.component(component, component.equals("item_name") ? "rich_item_name" : "rich_name", new JsonPrimitive(JSON.serialize(value)));
    }
    /** Section-sign text from a plugin is upright, unlike a name typed into an anvil. */
    private static Component legacy(String value) { return value == null ? null : Component.empty().decoration(TextDecoration.ITALIC, false).append(LEGACY.deserialize(value)); }
    private static String legacy(Component value) { return value == null ? null : LEGACY.serialize(value); }
    @Override public boolean hasCustomName() { return item.has("custom_name"); }
    @Override public Component customName() { return name("custom_name"); }
    @Override public void customName(Component value) { name("custom_name", value); }
    @Override public String getDisplayName() { return hasCustomName() ? legacy(customName()) : ""; }
    @Override public void setDisplayName(String value) { customName(legacy(value)); }
    @Override public BaseComponent[] getDisplayNameComponent() { return hasCustomName() ? bungee(customName()) : new BaseComponent[0]; }
    @Override public void setDisplayNameComponent(BaseComponent[] value) { customName(value == null ? null : CraftServer.bungee(value)); }
    static BaseComponent[] bungee(Component value) { return net.md_5.bungee.chat.ComponentSerializer.parse(JSON.serialize(value)); }
    @Override public boolean hasItemName() { return item.has("item_name"); }
    @Override public Component itemName() { Component value = name("item_name"); return value == null ? Component.empty() : value; }
    @Override public void itemName(Component value) { name("item_name", value); }
    @Override public String getItemName() { return legacy(itemName()); }
    @Override public void setItemName(String value) { itemName(value == null ? null : LEGACY.deserialize(value)); }
    @Override public boolean hasLocalizedName() { return false; }
    @Override public String getLocalizedName() { return ""; }
    @Override public void setLocalizedName(String value) {}
    @Override public boolean hasLore() { return item.has("lore"); }
    @Override public List<Component> lore() {
        JsonElement value = item.component("lore");
        if (value == null) return null;
        List<Component> lines = new ArrayList<>();
        for (JsonElement line : value.getAsJsonArray()) lines.add(text(item.kind("lore"), line));
        return lines;
    }
    @Override public void lore(List<? extends Component> lines) {
        if (lines == null || lines.isEmpty()) { item.component("lore", null, null); return; }
        boolean simple = lines.stream().allMatch(CraftMetaItem::plain);
        JsonArray stored = new JsonArray();
        for (Component line : lines) stored.add(simple ? plainText(line) : JSON.serialize(line));
        item.component("lore", simple ? "lore" : "rich_lore", stored);
    }
    @Override public List<String> getLore() { List<Component> lines = lore(); return lines == null ? null : new ArrayList<>(lines.stream().map(CraftMetaItem::legacy).toList()); }
    @Override public void setLore(List<String> lines) { lore(lines == null ? null : lines.stream().map(line -> legacy(line == null ? "" : line)).toList()); }
    @Override public List<BaseComponent[]> getLoreComponents() { List<Component> lines = lore(); return lines == null ? null : new ArrayList<>(lines.stream().map(CraftMetaItem::bungee).toList()); }
    @Override public void setLoreComponents(List<BaseComponent[]> lines) { lore(lines == null ? null : lines.stream().map(CraftServer::bungee).toList()); }

    // Enchantments.
    private Map<Enchantment, Integer> enchantments(String component) {
        Map<Enchantment, Integer> result = new LinkedHashMap<>();
        JsonElement value = item.component(component);
        if (value != null) value.getAsJsonObject().asMap().forEach((name, level) -> {
            Enchantment known = io.papermc.paper.registry.RegistryAccess.registryAccess().getRegistry(io.papermc.paper.registry.RegistryKey.ENCHANTMENT).get(NamespacedKey.fromString(name));
            if (known != null) result.put(known, level.getAsInt());
        });
        return result;
    }
    private boolean enchant(String component, Enchantment enchantment, int level, boolean unsafe) {
        if (!unsafe && (level < enchantment.getStartLevel() || level > enchantment.getMaxLevel())) return false;
        JsonElement value = item.component(component);
        JsonObject levels = value == null ? new JsonObject() : value.getAsJsonObject();
        String key = enchantment.getKey().toString();
        int next = Math.clamp(level, 1, 255);
        if (levels.has(key) && levels.get(key).getAsInt() == next) return false;
        levels.addProperty(key, next);
        item.component(component, component, levels);
        return true;
    }
    private boolean disenchant(String component, Enchantment enchantment) {
        JsonElement value = item.component(component);
        if (value == null || value.getAsJsonObject().remove(enchantment.getKey().toString()) == null) return false;
        if (value.getAsJsonObject().isEmpty()) item.component(component, null, null);
        return true;
    }
    @Override public boolean hasEnchants() { return !getEnchants().isEmpty(); }
    @Override public boolean hasEnchant(Enchantment value) { return getEnchants().containsKey(value); }
    @Override public int getEnchantLevel(Enchantment value) { return getEnchants().getOrDefault(value, 0); }
    @Override public Map<Enchantment, Integer> getEnchants() { return enchantments("enchantments"); }
    @Override public boolean addEnchant(Enchantment value, int level, boolean unsafe) { return enchant("enchantments", value, level, unsafe); }
    @Override public boolean removeEnchant(Enchantment value) { return disenchant("enchantments", value); }
    @Override public void removeEnchantments() { item.component("enchantments", null, null); }
    @Override public boolean hasConflictingEnchant(Enchantment value) { return getEnchants().keySet().stream().anyMatch(value::conflictsWith); }

    // Flags and simple components.
    private JsonObject tooltip() { JsonElement value = item.component("tooltip_display"); return value == null ? new JsonObject() : value.getAsJsonObject(); }
    private Set<String> hidden() { Set<String> names = new LinkedHashSet<>(); if (tooltip().has("hidden_components")) for (JsonElement name : tooltip().getAsJsonArray("hidden_components")) names.add(name.getAsString()); return names; }
    private void tooltip(boolean hide, Set<String> hidden) {
        if (!hide && hidden.isEmpty()) { item.component("tooltip_display", null, null); return; }
        JsonObject value = new JsonObject();
        value.addProperty("hide_tooltip", hide);
        JsonArray names = new JsonArray();
        hidden.forEach(names::add);
        value.add("hidden_components", names);
        item.component("tooltip_display", "tooltip_display", value);
    }
    @Override public void addItemFlags(ItemFlag... flags) { Set<String> names = hidden(); for (ItemFlag flag : flags) if (HIDDEN.containsKey(flag)) names.add("minecraft:" + HIDDEN.get(flag)); tooltip(isHideTooltip(), names); }
    @Override public void removeItemFlags(ItemFlag... flags) { Set<String> names = hidden(); for (ItemFlag flag : flags) names.remove("minecraft:" + HIDDEN.get(flag)); tooltip(isHideTooltip(), names); }
    @Override public Set<ItemFlag> getItemFlags() { Set<String> names = hidden(); Set<ItemFlag> flags = java.util.EnumSet.noneOf(ItemFlag.class); HIDDEN.forEach((flag, name) -> { if (names.contains("minecraft:" + name)) flags.add(flag); }); return flags; }
    @Override public boolean hasItemFlag(ItemFlag flag) { return getItemFlags().contains(flag); }
    @Override public boolean isHideTooltip() { return tooltip().has("hide_tooltip") && tooltip().get("hide_tooltip").getAsBoolean(); }
    @Override public void setHideTooltip(boolean value) { tooltip(value, hidden()); }
    @Override public boolean isUnbreakable() { return item.has("unbreakable"); }
    @Override public void setUnbreakable(boolean value) { item.component("unbreakable", "unbreakable", value ? JsonNull.INSTANCE : null); }
    @Override public boolean hasEnchantmentGlintOverride() { return item.has("enchantment_glint_override"); }
    @Override public Boolean getEnchantmentGlintOverride() { JsonElement value = item.component("enchantment_glint_override"); return value == null ? null : value.getAsBoolean(); }
    @Override public void setEnchantmentGlintOverride(Boolean value) { item.component("enchantment_glint_override", "enchantment_glint", value == null ? null : new JsonPrimitive(value)); }
    @Override public boolean hasItemModel() { return item.has("item_model"); }
    @Override public NamespacedKey getItemModel() { JsonElement value = item.component("item_model"); return value == null ? null : NamespacedKey.fromString(value.getAsString()); }
    @Override public void setItemModel(NamespacedKey value) { item.component("item_model", "item_model", value == null ? null : new JsonPrimitive(value.toString())); }
    @Override public boolean hasMaxStackSize() { return item.has("max_stack_size"); }
    @Override public int getMaxStackSize() { return item.getMaxStackSize(); }
    @Override public void setMaxStackSize(Integer value) { item.component("max_stack_size", "max_stack_size", value == null ? null : new JsonPrimitive(Math.clamp(value, 1, 99))); }
    @Override public boolean hasRarity() { return item.has("rarity"); }
    @Override public ItemRarity getRarity() { JsonElement value = item.component("rarity"); return value == null ? item.getType().asItemType().getItemRarity() : ItemRarity.values()[value.getAsInt()]; }
    @Override public void setRarity(ItemRarity value) { item.component("rarity", "rarity", value == null ? null : new JsonPrimitive(value.ordinal())); }
    @Override public boolean hasDamage() { return item.has("damage") && getDamage() > 0; }
    @Override public boolean hasDamageValue() { return item.has("damage"); }
    @Override public int getDamage() { JsonElement value = item.component("damage"); return value == null ? 0 : value.getAsInt(); }
    @Override public void setDamage(int value) { item.component("damage", "damage", value <= 0 ? null : new JsonPrimitive(value)); }
    @Override public void resetDamage() { setDamage(0); }
    @Override public boolean hasMaxDamage() { return item.has("max_damage"); }
    @Override public int getMaxDamage() { JsonElement value = item.component("max_damage"); return value == null ? item.getType().getMaxDurability() : value.getAsInt(); }
    @Override public void setMaxDamage(Integer value) { item.component("max_damage", "max_damage", value == null ? null : new JsonPrimitive(value)); }
    @Override public boolean hasRepairCost() { return item.has("repair_cost"); }
    @Override public int getRepairCost() { JsonElement value = item.component("repair_cost"); return value == null ? 0 : value.getAsInt(); }
    @Override public void setRepairCost(int value) { item.component("repair_cost", "repair_cost", value <= 0 ? null : new JsonPrimitive(value)); }

    // Model data.
    @Override public boolean hasCustomModelDataComponent() { return item.has("custom_model_data"); }
    @Override public boolean hasCustomModelData() { return hasCustomModelDataComponent() && !getCustomModelDataComponent().getFloats().isEmpty(); }
    @Override public int getCustomModelData() { if (!hasCustomModelData()) throw new IllegalStateException("We don't have CustomModelData! Check hasCustomModelData first!"); return getCustomModelDataComponent().getFloats().getFirst().intValue(); }
    @Override public void setCustomModelData(Integer value) {
        if (value == null) { item.component("custom_model_data", null, null); return; }
        CraftModelData data = new CraftModelData();
        data.setFloats(List.of(value.floatValue()));
        setCustomModelDataComponent(data);
    }
    @Override public CustomModelDataComponent getCustomModelDataComponent() { JsonElement value = item.component("custom_model_data"); return value == null ? new CraftModelData() : new CraftModelData(value.getAsJsonObject()); }
    @Override public void setCustomModelDataComponent(CustomModelDataComponent value) { item.component("custom_model_data", "custom_model_data", value == null ? null : CraftModelData.json(value)); }

    private Multimap<Attribute, AttributeModifier> modifiers() { return CraftModifiers.readAll(item.component("attribute_modifiers")); }
    @Override public boolean hasAttributeModifiers() { return !modifiers().isEmpty(); }
    @Override public Multimap<Attribute, AttributeModifier> getAttributeModifiers() { Multimap<Attribute, AttributeModifier> own = modifiers(); return own.isEmpty() ? null : own; }
    @Override public Multimap<Attribute, AttributeModifier> getAttributeModifiers(org.bukkit.inventory.EquipmentSlot slot) {
        Multimap<Attribute, AttributeModifier> own = modifiers();
        own.values().removeIf(modifier -> !modifier.getSlotGroup().test(slot));
        return own;
    }
    @Override public Collection<AttributeModifier> getAttributeModifiers(Attribute attribute) {
        java.util.Objects.requireNonNull(attribute, "Attribute cannot be null");
        Multimap<Attribute, AttributeModifier> own = modifiers();
        return own.containsKey(attribute) ? List.copyOf(own.get(attribute)) : null;
    }
    @Override public void setAttributeModifiers(Multimap<Attribute, AttributeModifier> modifiers) {
        item.component("attribute_modifiers", "attribute_modifiers", modifiers == null ? null : CraftModifiers.writeAll(modifiers));
    }
    @Override public boolean addAttributeModifier(Attribute attribute, AttributeModifier modifier) {
        java.util.Objects.requireNonNull(attribute, "Attribute cannot be null");
        java.util.Objects.requireNonNull(modifier, "AttributeModifier cannot be null");
        Multimap<Attribute, AttributeModifier> own = modifiers();
        for (AttributeModifier known : own.values()) if (known.getKey().equals(modifier.getKey())) throw new IllegalArgumentException("Cannot register AttributeModifier. Modifier is already applied! " + modifier);
        own.put(attribute, modifier);
        setAttributeModifiers(own);
        return true;
    }
    @Override public boolean removeAttributeModifier(Attribute attribute) { return removeModifiers(entry -> entry.getKey().equals(attribute)); }
    @Override public boolean removeAttributeModifier(org.bukkit.inventory.EquipmentSlot slot) { return removeModifiers(entry -> entry.getValue().getSlotGroup().test(slot)); }
    @Override public boolean removeAttributeModifier(Attribute attribute, AttributeModifier modifier) { return removeModifiers(entry -> entry.getKey().equals(attribute) && entry.getValue().getKey().equals(modifier.getKey())); }
    private boolean removeModifiers(java.util.function.Predicate<Map.Entry<Attribute, AttributeModifier>> which) {
        Multimap<Attribute, AttributeModifier> own = modifiers();
        if (!own.entries().removeIf(which)) return false;
        setAttributeModifiers(own.isEmpty() ? null : own);
        return true;
    }

    // Plugin data lives in the custom data under the name CraftBukkit uses.
    @SuppressWarnings("unchecked")
    @Override public CraftPersistentDataContainer getPersistentDataContainer() {
        if (container == null) {
            Map<String, Object> values = custom().get("PublicBukkitValues") instanceof Map<?, ?> map ? (Map<String, Object>) map : new LinkedHashMap<>();
            container = new CraftPersistentDataContainer(values, this::saveContainer);
        }
        return container;
    }
    private Map<String, Object> custom() {
        JsonElement value = item.component("custom_data");
        if (value == null) return new LinkedHashMap<>();
        JsonArray stored = value.getAsJsonArray();
        byte[] bytes = new byte[stored.size()];
        for (int index = 0; index < bytes.length; index++) bytes[index] = (byte) stored.get(index).getAsInt();
        return Nbt.read(bytes);
    }
    private void saveContainer() {
        if (container == null) return;
        Map<String, Object> custom = custom();
        if (container.isEmpty()) custom.remove("PublicBukkitValues"); else custom.put("PublicBukkitValues", container.raw());
        if (custom.isEmpty()) { item.component("custom_data", null, null); return; }
        JsonArray stored = new JsonArray();
        for (byte value : Nbt.write(custom)) stored.add(value & 255);
        item.component("custom_data", "custom_data", stored);
    }

    @Override public CraftMetaItem clone() { return (CraftMetaItem) create(item.getType(), stored().clone()); }
    @Override public Map<String, Object> serialize() { Map<String, Object> result = new LinkedHashMap<>(); result.put("meta-type", "ZERQON"); result.put("item", CraftItemStack.json(stored()).toString()); return result; }
    @Override public String getAsString() { return getAsComponentString(); }
    @Override public String getAsComponentString() { return CraftItemStack.json(stored()).getAsJsonObject().get("added").toString(); }
    @Override public boolean equals(Object value) { return value instanceof CraftMetaItem other && stored().isSimilar(other.stored()); }
    @Override public int hashCode() { return stored().hashCode(); }
    @Override public String toString() { return "ItemMeta" + getAsComponentString(); }

    // The rest belongs to particular kinds of items.
    private JsonObject object(String component, String empty) { JsonElement value = item.component(component); return value == null ? com.google.gson.JsonParser.parseString(empty).getAsJsonObject() : value.getAsJsonObject(); }
    private JsonObject potion() { return object("potion_contents", "{\"potion\":null,\"color\":null,\"effects\":[],\"custom_name\":null}"); }
    private void potion(JsonObject value) { item.component("potion_contents", "potion_contents", value); }
    private static final List<String> POTIONS = GameData.get().registry("potion");
    private static final List<String> EFFECTS = GameData.get().registry("mob_effect");
    private List<PotionEffect> effects() {
        List<PotionEffect> result = new ArrayList<>();
        for (JsonElement entry : potion().getAsJsonArray("effects")) {
            JsonObject details = entry.getAsJsonObject().getAsJsonObject("details");
            PotionEffectType type = Registry.MOB_EFFECT.get(NamespacedKey.minecraft(EFFECTS.get(entry.getAsJsonObject().get("id").getAsInt())));
            result.add(new PotionEffect(type, details.get("duration").getAsInt(), details.get("amplifier").getAsInt(), details.get("ambient").getAsBoolean(), details.get("particles").getAsBoolean(), details.get("icon").getAsBoolean()));
        }
        return result;
    }
    private void effects(List<PotionEffect> effects) {
        JsonObject potion = potion();
        JsonArray stored = new JsonArray();
        for (PotionEffect effect : effects) {
            JsonObject details = new JsonObject();
            details.addProperty("amplifier", effect.getAmplifier()); details.addProperty("duration", effect.getDuration()); details.addProperty("ambient", effect.isAmbient());
            details.addProperty("particles", effect.hasParticles()); details.addProperty("icon", effect.hasIcon()); details.add("hidden", JsonNull.INSTANCE);
            JsonObject entry = new JsonObject();
            entry.addProperty("id", EFFECTS.indexOf(effect.getType().getKey().getKey())); entry.add("details", details);
            stored.add(entry);
        }
        potion.add("effects", stored);
        potion(potion);
    }
    private static JsonObject explosion(FireworkEffect effect) {
        JsonObject value = new JsonObject();
        value.addProperty("shape", switch (effect.getType()) { case BALL -> 0; case BALL_LARGE -> 1; case STAR -> 2; case CREEPER -> 3; case BURST -> 4; });
        value.add("colors", colors(effect.getColors())); value.add("fade_colors", colors(effect.getFadeColors()));
        value.addProperty("has_trail", effect.hasTrail()); value.addProperty("has_twinkle", effect.hasFlicker());
        return value;
    }
    private static JsonArray colors(List<Color> colors) { JsonArray values = new JsonArray(); colors.forEach(color -> values.add(color.asRGB())); return values; }
    private static List<Color> colors(JsonArray values) { List<Color> colors = new ArrayList<>(); values.forEach(value -> colors.add(Color.fromRGB(value.getAsInt() & 0xffffff))); return colors; }
    private static FireworkEffect explosion(JsonObject value) {
        FireworkEffect.Type shape = List.of(FireworkEffect.Type.BALL, FireworkEffect.Type.BALL_LARGE, FireworkEffect.Type.STAR, FireworkEffect.Type.CREEPER, FireworkEffect.Type.BURST).get(value.get("shape").getAsInt());
        return FireworkEffect.builder().with(shape).withColor(colors(value.getAsJsonArray("colors"))).withFade(colors(value.getAsJsonArray("fade_colors"))).trail(value.get("has_trail").getAsBoolean()).flicker(value.get("has_twinkle").getAsBoolean()).build();
    }
    private JsonObject rocket() { JsonObject value = object("fireworks", "{\"flight_duration\":1,\"explosions\":[]}"); if (!value.has("explosions")) value.add("explosions", new JsonArray()); return value; }
    private Object firework(String method, Object[] arguments) {
        JsonObject rocket = rocket();
        JsonArray explosions = rocket.getAsJsonArray("explosions");
        switch (method) {
            case "getEffects": { List<FireworkEffect> effects = new ArrayList<>(); explosions.forEach(value -> effects.add(explosion(value.getAsJsonObject()))); return effects; }
            case "getEffectsSize": return explosions.size();
            case "hasEffects": return !explosions.isEmpty();
            case "hasPower": return item.has("fireworks");
            case "getPower": return rocket.get("flight_duration").getAsInt();
            case "setPower": rocket.addProperty("flight_duration", Math.clamp((int) arguments[0], 0, 255)); break;
            case "clearEffects": rocket.add("explosions", new JsonArray()); break;
            case "removeEffect": explosions.remove((int) arguments[0]); break;
            default: {
                Iterable<?> added = arguments[0] instanceof FireworkEffect one ? List.of(one) : arguments[0] instanceof FireworkEffect[] many ? List.of(many) : (Iterable<?>) arguments[0];
                for (Object effect : added) explosions.add(explosion((FireworkEffect) effect));
            }
        }
        item.component("fireworks", "fireworks", rocket);
        return null;
    }
    private List<Pattern> patterns() {
        List<Pattern> patterns = new ArrayList<>();
        JsonElement value = item.component("banner_patterns");
        if (value != null) for (JsonElement entry : value.getAsJsonArray()) patterns.add(new Pattern(DyeColor.values()[entry.getAsJsonObject().get("color").getAsInt()], Registry.BANNER_PATTERN.get(NamespacedKey.fromString(entry.getAsJsonObject().get("pattern").getAsString()))));
        return patterns;
    }
    private Object patterns(String method, Object[] arguments) {
        List<Pattern> patterns = patterns();
        Object result = null;
        switch (method) {
            case "addPattern" -> patterns.add((Pattern) arguments[0]);
            case "setPattern" -> patterns.set((int) arguments[0], (Pattern) arguments[1]);
            case "removePattern" -> result = patterns.remove((int) arguments[0]);
            case "setPatterns" -> { patterns.clear(); for (Object pattern : (List<?>) arguments[0]) patterns.add((Pattern) pattern); }
            default -> { return null; }
        }
        JsonArray stored = new JsonArray();
        for (Pattern pattern : patterns) { JsonObject entry = new JsonObject(); entry.addProperty("pattern", Registry.BANNER_PATTERN.getKeyOrThrow(pattern.getPattern()).toString()); entry.addProperty("color", pattern.getColor().ordinal()); stored.add(entry); }
        item.component("banner_patterns", "banner_patterns", stored.isEmpty() ? null : stored);
        return result;
    }
    private JsonObject book() { return item.getType() == Material.WRITTEN_BOOK ? object("written_book_content", "{\"title\":\"\",\"author\":\"\",\"generation\":0,\"pages\":[]}") : object("writable_book_content", "{\"pages\":[]}"); }
    private void book(JsonObject value) { boolean written = item.getType() == Material.WRITTEN_BOOK; item.component(written ? "written_book_content" : "writable_book_content", written ? "written_book" : "writable_book", value); }
    private List<Component> pages() { boolean written = item.getType() == Material.WRITTEN_BOOK; List<Component> pages = new ArrayList<>(); book().getAsJsonArray("pages").forEach(page -> pages.add(written ? JSON.deserialize(page.getAsString()) : Component.text(page.getAsString()))); return pages; }
    private void pages(List<Component> pages) {
        boolean written = item.getType() == Material.WRITTEN_BOOK;
        JsonObject book = book();
        JsonArray stored = new JsonArray();
        for (Component page : pages) stored.add(written ? JSON.serialize(page) : legacy(page));
        book.add("pages", stored);
        book(book);
    }
    private static List<Component> texts(Object value) {
        List<Component> result = new ArrayList<>();
        for (Object page : value instanceof Object[] array ? Arrays.asList(array) : (List<?>) value) result.add(page instanceof Component text ? text : LEGACY.deserialize(page == null ? "" : page.toString()));
        return result;
    }
    private Object bookCall(String method, Object[] arguments) {
        JsonObject book = book();
        List<Component> pages = pages();
        switch (method) {
            case "hasTitle": return book.has("title") && !book.get("title").getAsString().isEmpty();
            case "getTitle": return book.has("title") ? book.get("title").getAsString() : null;
            case "hasAuthor": return book.has("author") && !book.get("author").getAsString().isEmpty();
            case "getAuthor": return book.has("author") ? book.get("author").getAsString() : null;
            case "setTitle": if (arguments[0] != null && ((String) arguments[0]).length() > 32) return false; book.addProperty("title", arguments[0] == null ? "" : (String) arguments[0]); book(book); return true;
            case "setAuthor": book.addProperty("author", arguments[0] == null ? "" : (String) arguments[0]); book(book); return null;
            case "title": case "author": if (arguments.length == 0) return LEGACY.deserialize(book.get(method).getAsString()); book.addProperty(method, arguments[0] == null ? "" : legacy((Component) arguments[0])); book(book); return this;
            case "hasGeneration": return book.has("generation");
            case "getGeneration": return BookMeta.Generation.values()[book.get("generation").getAsInt()];
            case "setGeneration": book.addProperty("generation", arguments[0] == null ? 0 : ((BookMeta.Generation) arguments[0]).ordinal()); book(book); return null;
            case "hasPages": return !pages.isEmpty();
            case "getPageCount": return pages.size();
            case "getPages": return new ArrayList<>(pages.stream().map(CraftMetaItem::legacy).toList());
            case "getPage": return legacy(pages.get((int) arguments[0] - 1));
            case "page": if (arguments.length == 1) return pages.get((int) arguments[0] - 1); pages.set((int) arguments[0] - 1, (Component) arguments[1]); pages(pages); return null;
            case "setPage": pages.set((int) arguments[0] - 1, LEGACY.deserialize((String) arguments[1])); pages(pages); return null;
            case "addPage": case "addPages": pages.addAll(texts(arguments[0])); pages(pages); return null;
            case "setPages": pages(texts(arguments[0])); return null;
            case "pages": if (arguments.length == 0) return pages; pages(texts(arguments[0])); return this;
            default: return new BookMeta.Spigot() {
                @Override public BaseComponent[] getPage(int page) { return bungee(pages().get(page - 1)); }
                @Override public void setPage(int page, BaseComponent... text) { List<Component> all = CraftMetaItem.this.pages(); all.set(page - 1, CraftServer.bungee(text)); CraftMetaItem.this.pages(all); }
                @Override public List<BaseComponent[]> getPages() { return new ArrayList<>(CraftMetaItem.this.pages().stream().map(CraftMetaItem::bungee).toList()); }
                @Override public void setPages(List<BaseComponent[]> all) { CraftMetaItem.this.pages(all.stream().map(CraftServer::bungee).toList()); }
                @Override public void setPages(BaseComponent[]... all) { setPages(Arrays.asList(all)); }
                @Override public void addPage(BaseComponent[]... more) { List<Component> all = CraftMetaItem.this.pages(); for (BaseComponent[] page : more) all.add(CraftServer.bungee(page)); CraftMetaItem.this.pages(all); }
            };
        }
    }
    private CraftPlayerProfile profile() { JsonElement value = item.component("profile"); return value == null ? null : CraftPlayerProfile.read(value.getAsJsonObject()); }
    private Object skull(String method, Object[] arguments) {
        CraftPlayerProfile profile = profile();
        return switch (method) {
            case "hasOwner" -> profile != null;
            case "getOwner" -> profile == null ? null : profile.getName();
            case "getPlayerProfile", "getOwnerProfile" -> profile;
            case "getOwningPlayer" -> profile == null ? null : profile.getId() != null ? org.bukkit.Bukkit.getOfflinePlayer(profile.getId()) : profile.getName() == null ? null : org.bukkit.Bukkit.getOfflinePlayer(profile.getName());
            default -> {
                CraftPlayerProfile next = switch (arguments[0]) {
                    case null -> null;
                    case String name -> new CraftPlayerProfile(null, name);
                    case OfflinePlayer player -> new CraftPlayerProfile(player.getUniqueId(), player.getName());
                    case CraftPlayerProfile own -> own;
                    default -> throw new IllegalArgumentException("Unknown profile " + arguments[0].getClass());
                };
                item.component("profile", "profile", next == null ? null : next.json());
                yield true;
            }
        };
    }
    private Object trim(String method, Object[] arguments) {
        if (method.equals("hasTrim")) return item.has("trim");
        if (method.equals("getTrim")) {
            if (!item.has("trim")) return null;
            JsonObject value = item.component("trim").getAsJsonObject();
            return new org.bukkit.inventory.meta.trim.ArmorTrim(Registry.TRIM_MATERIAL.get(NamespacedKey.fromString(value.get("material").getAsString())), Registry.TRIM_PATTERN.get(NamespacedKey.fromString(value.get("pattern").getAsString())));
        }
        org.bukkit.inventory.meta.trim.ArmorTrim trim = (org.bukkit.inventory.meta.trim.ArmorTrim) arguments[0];
        JsonObject value = new JsonObject();
        if (trim != null) { value.addProperty("material", Registry.TRIM_MATERIAL.getKeyOrThrow(trim.getMaterial()).toString()); value.addProperty("pattern", Registry.TRIM_PATTERN.getKeyOrThrow(trim.getPattern()).toString()); }
        item.component("trim", "trim", trim == null ? null : value);
        return null;
    }
    private Object potionCall(String method, Object[] arguments) {
        JsonObject potion = potion();
        JsonElement base = potion.get("potion"), color = potion.get("color");
        List<PotionEffect> effects = effects();
        switch (method) {
            case "hasBasePotionType": return !base.isJsonNull();
            case "getBasePotionType": return base.isJsonNull() ? null : Registry.POTION.get(NamespacedKey.minecraft(POTIONS.get(base.getAsInt())));
            case "setBasePotionType": potion.add("potion", arguments[0] == null ? JsonNull.INSTANCE : new JsonPrimitive(POTIONS.indexOf(((PotionType) arguments[0]).getKey().getKey()))); potion(potion); return null;
            case "hasCustomEffects": return !effects.isEmpty();
            case "getCustomEffects": return effects;
            case "getAllEffects": { List<PotionEffect> all = new ArrayList<>(effects); if (potionCall("getBasePotionType", arguments) instanceof PotionType type) all.addAll(0, type.getPotionEffects()); return all; }
            case "addCustomEffect": { PotionEffect added = (PotionEffect) arguments[0]; if (effects.stream().anyMatch(effect -> effect.getType().equals(added.getType()))) { if (!(boolean) arguments[1]) return false; effects.removeIf(effect -> effect.getType().equals(added.getType())); } effects.add(added); effects(effects); return true; }
            case "removeCustomEffect": { boolean any = effects.removeIf(effect -> effect.getType().equals(arguments[0])); effects(effects); return any; }
            case "hasCustomEffect": return effects.stream().anyMatch(effect -> effect.getType().equals(arguments[0]));
            case "clearCustomEffects": effects(List.of()); return !effects.isEmpty();
            case "setMainEffect": { for (PotionEffect effect : effects) if (effect.getType().equals(arguments[0])) { effects.remove(effect); effects.addFirst(effect); effects(effects); return true; } return false; }
            case "hasColor": return !color.isJsonNull();
            case "getColor": return color.isJsonNull() ? null : Color.fromRGB(color.getAsInt() & 0xffffff);
            case "setColor": potion.add("color", arguments[0] == null ? JsonNull.INSTANCE : new JsonPrimitive(((Color) arguments[0]).asRGB())); potion(potion); return null;
            case "hasCustomPotionName": return !potion.get("custom_name").isJsonNull();
            case "getCustomPotionName": return potion.get("custom_name").isJsonNull() ? null : potion.get("custom_name").getAsString();
            case "setCustomPotionName": potion.add("custom_name", arguments[0] == null ? JsonNull.INSTANCE : new JsonPrimitive((String) arguments[0])); potion(potion); return null;
            default: throw Stubs.unsupported("PotionMeta." + method);
        }
    }

    protected Object dispatch(String method, Object[] arguments) {
        if (method.equals("clone")) return clone();
        Material type = item.getType();
        Class<?> kind = type(type);
        if (BookMeta.class.isAssignableFrom(kind) || kind == WritableBookMeta.class) { if (method.contains("age") || method.contains("itle") || method.contains("uthor") || method.contains("eneration") || method.equals("spigot")) return bookCall(method, arguments); }
        if (kind == SkullMeta.class && (method.contains("Own") || method.contains("PlayerProfile"))) return skull(method, arguments);
        if (kind == PotionMeta.class) return potionCall(method, arguments);
        if (kind == FireworkMeta.class && (method.contains("Effect") || method.contains("Power"))) return firework(method, arguments);
        if (method.endsWith("Trim")) return trim(method, arguments);
        if (kind == BannerMeta.class) {
            if (method.equals("getPatterns")) return patterns();
            if (method.equals("numberOfPatterns")) return patterns().size();
            if (method.equals("getPattern")) return patterns().get((int) arguments[0]);
            if (method.endsWith("Pattern") || method.endsWith("Patterns")) return patterns(method, arguments);
        }
        return switch (method) {
            case "hasStoredEnchants" -> item.has("stored_enchantments");
            case "getStoredEnchants" -> enchantments("stored_enchantments");
            case "hasStoredEnchant" -> enchantments("stored_enchantments").containsKey(arguments[0]);
            case "getStoredEnchantLevel" -> enchantments("stored_enchantments").getOrDefault(arguments[0], 0);
            case "addStoredEnchant" -> enchant("stored_enchantments", (Enchantment) arguments[0], (int) arguments[1], (boolean) arguments[2]);
            case "removeStoredEnchant" -> disenchant("stored_enchantments", (Enchantment) arguments[0]);
            case "hasConflictingStoredEnchant" -> enchantments("stored_enchantments").keySet().stream().anyMatch(((Enchantment) arguments[0])::conflictsWith);
            case "isDyed" -> item.has("dyed_color");
            case "getColor" -> item.has("dyed_color") ? Color.fromRGB(item.component("dyed_color").getAsInt() & 0xffffff) : CraftItemFactory.LEATHER;
            case "setColor" -> { item.component("dyed_color", "dyed_color", arguments[0] == null ? null : new JsonPrimitive(((Color) arguments[0]).asRGB())); yield null; }
            case "hasEffect" -> item.has("firework_explosion");
            case "getEffect" -> item.has("firework_explosion") ? explosion(item.component("firework_explosion").getAsJsonObject()) : null;
            case "setEffect" -> { item.component("firework_explosion", "firework_explosion", arguments[0] == null ? null : explosion((FireworkEffect) arguments[0])); yield null; }
            case "hasBlockData" -> item.has("block_state");
            case "getBlockData" -> {
                org.bukkit.block.data.BlockData data = ((Material) arguments[0]).createBlockData();
                if (!item.has("block_state")) yield data;
                List<String> properties = new ArrayList<>();
                item.component("block_state").getAsJsonObject().asMap().forEach((name, value) -> properties.add(name + "=" + value.getAsString()));
                yield ((Material) arguments[0]).createBlockData(properties.toString().replace(" ", ""));
            }
            case "setBlockData" -> {
                String text = ((org.bukkit.block.data.BlockData) arguments[0]).getAsString(true);
                JsonObject values = new JsonObject();
                int open = text.indexOf('[');
                if (open >= 0) for (String property : text.substring(open + 1, text.length() - 1).split(",")) values.addProperty(property.split("=")[0], property.split("=")[1]);
                item.component("block_state", "block_state", values.isEmpty() ? null : values);
                yield null;
            }
            case "hasBlockState" -> false;
            case "hasAmplifier" -> item.has("ominous_bottle_amplifier");
            case "getAmplifier" -> item.has("ominous_bottle_amplifier") ? item.component("ominous_bottle_amplifier").getAsInt() : 0;
            case "setAmplifier" -> { item.component("ominous_bottle_amplifier", "ominous_bottle_amplifier", new JsonPrimitive((int) arguments[0])); yield null; }
            case "hasEnchantable", "hasTooltipStyle", "isGlider", "isFireResistant", "hasDamageResistant", "hasUseRemainder", "hasUseCooldown", "hasFood", "hasTool", "hasEquippable", "hasJukeboxPlayable", "hasPlaceableKeys", "hasDestroyableKeys",
                 "hasChargedProjectiles", "hasItems", "hasMapId", "hasMapView", "hasLodestone", "hasRecipes", "hasCustomEffects" -> false;
            case "getCanDestroy", "getCanPlaceOn", "getDestroyableKeys", "getPlaceableKeys" -> Set.of();
            case "setVersion" -> null;
            default -> throw Stubs.unsupported("ItemMeta." + method);
        };
    }
    static ItemStack none() { return null; }
}
