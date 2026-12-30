package org.bukkit.craftbukkit.util;

import com.google.gson.JsonObject;
import com.google.gson.JsonParser;
import io.github.teighto.zerqon.paper.Nbt;
import io.github.teighto.zerqon.paper.Stubs;
import java.util.LinkedHashMap;
import java.util.Locale;
import java.util.Map;
import org.bukkit.Material;
import org.bukkit.NamespacedKey;
import org.bukkit.UnsafeValues;
import org.bukkit.block.data.BlockData;
import org.bukkit.craftbukkit.block.data.CraftBlockData;
import org.bukkit.craftbukkit.inventory.CraftItemStack;
import org.bukkit.inventory.ItemStack;
import org.bukkit.material.MaterialData;

/** Old numeric names, saved items and other things the API asks the server for. */
@SuppressWarnings({"deprecation", "removal"})
public abstract class CraftMagicNumbers implements UnsafeValues {
    public static final int DATA_VERSION = 5_023;
    private static final Map<String, String> RENAMED = Map.ofEntries(Map.entry("GRASS", "GRASS_BLOCK"), Map.entry("WOOD", "OAK_PLANKS"), Map.entry("SAPLING", "OAK_SAPLING"), Map.entry("LOG", "OAK_LOG"), Map.entry("LEAVES", "OAK_LEAVES"),
            Map.entry("WOOL", "WHITE_WOOL"), Map.entry("STAINED_GLASS", "WHITE_STAINED_GLASS"), Map.entry("STAINED_GLASS_PANE", "WHITE_STAINED_GLASS_PANE"), Map.entry("THIN_GLASS", "GLASS_PANE"), Map.entry("SKULL_ITEM", "SKELETON_SKULL"),
            Map.entry("SKULL", "SKELETON_SKULL"), Map.entry("WORKBENCH", "CRAFTING_TABLE"), Map.entry("SIGN", "OAK_SIGN"), Map.entry("BED", "RED_BED"), Map.entry("WATCH", "CLOCK"), Map.entry("INK_SACK", "INK_SAC"),
            Map.entry("STATIONARY_WATER", "WATER"), Map.entry("STATIONARY_LAVA", "LAVA"), Map.entry("LONG_GRASS", "SHORT_GRASS"), Map.entry("DOUBLE_PLANT", "SUNFLOWER"), Map.entry("RED_ROSE", "POPPY"), Map.entry("YELLOW_FLOWER", "DANDELION"),
            Map.entry("MONSTER_EGG", "PIG_SPAWN_EGG"), Map.entry("EXP_BOTTLE", "EXPERIENCE_BOTTLE"), Map.entry("FIREWORK", "FIREWORK_ROCKET"), Map.entry("BOOK_AND_QUILL", "WRITABLE_BOOK"), Map.entry("ENDER_PORTAL_FRAME", "END_PORTAL_FRAME"),
            Map.entry("SOIL", "FARMLAND"), Map.entry("STEP", "SMOOTH_STONE_SLAB"), Map.entry("CONCRETE", "WHITE_CONCRETE"), Map.entry("CARPET", "WHITE_CARPET"), Map.entry("SMOOTH_BRICK", "STONE_BRICKS"), Map.entry("FENCE", "OAK_FENCE"));

    @Override public Material toLegacy(Material material) {
        if (material == null || material.isLegacy()) return material;
        Material same = Material.getMaterial("LEGACY_" + material.name());
        if (same != null) return same;
        for (var renamed : RENAMED.entrySet()) if (renamed.getValue().equals(material.name())) { Material old = Material.getMaterial("LEGACY_" + renamed.getKey()); if (old != null) return old; }
        return Material.LEGACY_AIR;
    }
    @Override public Material fromLegacy(Material material) {
        if (material == null || !material.isLegacy()) return material;
        String name = material.name().substring(7);
        Material found = Material.getMaterial(RENAMED.getOrDefault(name, name));
        return found == null ? Material.AIR : found;
    }
    @Override public Material fromLegacy(MaterialData data) { return fromLegacy(data.getItemType()); }
    @Override public Material fromLegacy(MaterialData data, boolean item) { return fromLegacy(data.getItemType()); }
    @Override public BlockData fromLegacy(Material material, byte data) { return CraftBlockData.of(fromLegacy(material).getKey().getKey()); }
    @Override public Material getMaterial(String name, int version) { Material found = Material.getMaterial(name.toUpperCase(Locale.ROOT)); return found != null ? found : Material.getMaterial(RENAMED.getOrDefault(name, name)); }
    @Override public int getDataVersion() { return DATA_VERSION; }
    @Override public int getProtocolVersion() { return 777; }
    @Override public boolean isSupportedApiVersion(String version) { return version != null; }
    @Override public void checkSupported(org.bukkit.plugin.PluginDescriptionFile meta) {}
    @Override public byte[] processClass(org.bukkit.plugin.PluginDescriptionFile meta, String path, byte[] bytes) { return bytes; }
    @Override public String getMainLevelName() { return org.bukkit.Bukkit.getWorlds().getFirst().getName(); }
    @Override public <B extends org.bukkit.Keyed> B get(io.papermc.paper.registry.RegistryKey<B> registry, NamespacedKey key) { return io.papermc.paper.registry.RegistryAccess.registryAccess().getRegistry(registry).get(key); }
    @Override public String get(Class<?> type, String name) { return name; }

    private static org.bukkit.craftbukkit.advancement.Advancements advancements() { return ((org.bukkit.craftbukkit.CraftServer) org.bukkit.Bukkit.getServer()).advancements(); }
    @Override public org.bukkit.advancement.Advancement loadAdvancement(net.kyori.adventure.key.Key key, String text, boolean persist) { return loadAdvancements(Map.of(key, text), persist).getFirst(); }
    @Override public java.util.List<org.bukkit.advancement.Advancement> loadAdvancements(Map<net.kyori.adventure.key.Key, String> texts, boolean persist) { return advancements().load(texts, persist); }
    @Override public boolean removeAdvancement(NamespacedKey key) { return advancements().remove(key); }

    @Override public JsonObject serializeItemAsJson(ItemStack item) { JsonObject value = CraftItemStack.json(item).getAsJsonObject(); value.addProperty("DataVersion", DATA_VERSION); return value; }
    @Override public ItemStack deserializeItemFromJson(JsonObject value) { return CraftItemStack.read(value); }
    public static byte[] write(ItemStack item) { return Nbt.write(new LinkedHashMap<>(Map.of("DataVersion", DATA_VERSION, "zerqon_item", CraftItemStack.json(item).toString()))); }
    public static ItemStack read(byte[] data) {
        if (!(Nbt.read(data).get("zerqon_item") instanceof String text)) throw new IllegalArgumentException("Items saved by another server are not readable");
        return CraftItemStack.read(JsonParser.parseString(text));
    }
    /** The YAML form of an item. The details are one opaque string, which survives every version of this server. */
    public static Map<String, Object> saved(ItemStack item) {
        Map<String, Object> result = new LinkedHashMap<>();
        result.put("schema_version", 1);
        result.put("DataVersion", DATA_VERSION);
        result.put("id", item.getType().getKey().toString());
        result.put("count", item.getAmount());
        if (item.hasItemMeta()) result.put("zerqon", CraftItemStack.json(item).toString());
        return result;
    }
    @Override public ItemStack deserializeStack(Map<String, Object> values) {
        if (values.get("zerqon") instanceof String text) return CraftItemStack.read(JsonParser.parseString(text));
        Object name = values.containsKey("id") ? values.get("id") : values.get("type");
        Material type = Material.matchMaterial(String.valueOf(name));
        if (type == null) throw new IllegalArgumentException("Unknown item " + name);
        Object count = values.containsKey("count") ? values.get("count") : values.getOrDefault("amount", 1);
        ItemStack item = ItemStack.of(type, ((Number) count).intValue());
        if (values.get("meta") instanceof org.bukkit.inventory.meta.ItemMeta meta) item.setItemMeta(meta);
        return item;
    }
    protected Object dispatch(String method, Object[] arguments) { throw Stubs.unsupported("UnsafeValues." + method); }
}
