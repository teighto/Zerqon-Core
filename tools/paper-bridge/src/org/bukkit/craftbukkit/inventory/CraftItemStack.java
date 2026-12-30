package org.bukkit.craftbukkit.inventory;

import com.google.gson.JsonArray;
import com.google.gson.JsonElement;
import com.google.gson.JsonNull;
import com.google.gson.JsonObject;
import com.google.gson.JsonPrimitive;
import io.papermc.paper.persistence.PersistentDataContainerView;
import java.util.LinkedHashMap;
import java.util.LinkedHashSet;
import java.util.Map;
import java.util.Objects;
import java.util.Set;
import java.util.TreeMap;
import java.util.function.Consumer;
import org.bukkit.Material;
import org.bukkit.enchantments.Enchantment;
import org.bukkit.inventory.ItemStack;
import org.bukkit.inventory.meta.ItemMeta;
import org.bukkit.material.MaterialData;
import org.bukkit.persistence.PersistentDataContainer;

/**
 * An item with its components in the server's saved form. Components the bridge has no methods for
 * stay as they came, so passing an item through a plugin loses nothing.
 */
@SuppressWarnings({"deprecation", "removal"})
public final class CraftItemStack extends ItemStack {
    private String type;
    private int count;
    /** Component name to its saved value, {"type": ..., "value": ...}. */
    private Map<String, JsonObject> components = new TreeMap<>();
    private Set<String> removed = new LinkedHashSet<>();

    public CraftItemStack(String type, int count) { this.type = type; this.count = count; }

    /** The server's form of an item, or JSON null for nothing. */
    public static JsonElement json(ItemStack item) {
        if (item == null || item.isEmpty()) return JsonNull.INSTANCE;
        CraftItemStack own = of(item);
        JsonObject result = new JsonObject();
        result.addProperty("item", own.type);
        result.addProperty("count", own.count);
        JsonArray added = new JsonArray();
        own.components.forEach((name, value) -> { JsonObject entry = new JsonObject(); entry.addProperty("component", name); entry.add("value", value.deepCopy()); added.add(entry); });
        result.add("added", added);
        JsonArray gone = new JsonArray();
        own.removed.forEach(gone::add);
        result.add("removed", gone);
        return result;
    }
    public static CraftItemStack read(JsonElement json) {
        if (json == null || json.isJsonNull()) return null;
        JsonObject value = json.getAsJsonObject();
        CraftItemStack item = new CraftItemStack(value.get("item").getAsString(), value.get("count").getAsInt());
        if (value.has("added")) for (JsonElement entry : value.getAsJsonArray("added")) item.components.put(entry.getAsJsonObject().get("component").getAsString(), entry.getAsJsonObject().getAsJsonObject("value"));
        if (value.has("removed")) for (JsonElement entry : value.getAsJsonArray("removed")) item.removed.add(entry.getAsString());
        return item;
    }
    /** The bridge's own object behind an item, or a copy if it is somebody else's subclass. */
    static CraftItemStack of(ItemStack item) {
        if (item instanceof CraftItemStack own) return own;
        ItemStack copy = item.clone();
        if (copy instanceof CraftItemStack own) return own;
        CraftItemStack made = new CraftItemStack(item.getType().getKey().toString(), item.getAmount());
        if (item.hasItemMeta()) made.setItemMeta(item.getItemMeta());
        return made;
    }
    public static CraftItemStack asCraftCopy(ItemStack item) { return item == null ? null : of(item).clone(); }
    public static ItemStack nothing() { return new CraftItemStack("minecraft:air", 0); }

    JsonElement component(String name) { JsonObject value = components.get("minecraft:" + name); return value == null ? null : value.has("value") ? value.get("value") : JsonNull.INSTANCE; }
    boolean has(String name) { return components.containsKey("minecraft:" + name); }
    void component(String name, String kind, JsonElement value) {
        if (value == null) { components.remove("minecraft:" + name); return; }
        JsonObject stored = new JsonObject();
        stored.addProperty("type", kind);
        if (!value.isJsonNull()) stored.add("value", value);
        components.put("minecraft:" + name, stored);
    }
    String kind(String name) { JsonObject value = components.get("minecraft:" + name); return value == null ? null : value.get("type").getAsString(); }

    @Override public Material getType() { Material found = Material.matchMaterial(type); return found == null || count <= 0 ? Material.AIR : found; }
    @Override public void setType(Material material) {
        if (material.isLegacy()) material = org.bukkit.Bukkit.getUnsafe().fromLegacy(material);
        ItemMeta meta = material == Material.AIR || components.isEmpty() ? null : getItemMeta();
        type = material.getKey().toString();
        if (material == Material.AIR) { components.clear(); removed.clear(); }
        else if (meta != null) setItemMeta(org.bukkit.Bukkit.getItemFactory().asMetaFor(meta, material));
    }
    @Override public ItemStack withType(Material material) { CraftItemStack copy = clone(); copy.type = material.getKey().toString(); return copy; }
    @Override public int getAmount() { return count; }
    @Override public void setAmount(int amount) { count = Math.max(0, amount); }
    @Override public boolean isEmpty() { return count <= 0 || type.equals("minecraft:air"); }
    @Override public int getMaxStackSize() { JsonElement value = component("max_stack_size"); return value != null ? value.getAsInt() : CraftItemType.fact(getType(), "stack", 64); }
    @Override public short getDurability() { JsonElement value = component("damage"); return value == null ? 0 : (short) value.getAsInt(); }
    @Override public void setDurability(short damage) { component("damage", "damage", damage <= 0 ? null : new JsonPrimitive(damage)); }
    @Override public MaterialData getData() { return org.bukkit.Bukkit.getUnsafe().toLegacy(getType()).getNewData((byte) 0); }
    @Override public void setData(MaterialData data) { if (data != null) setType(org.bukkit.Bukkit.getUnsafe().fromLegacy(data)); }

    @Override public boolean hasItemMeta() { return !isEmpty() && (!components.isEmpty() || !removed.isEmpty()); }
    @Override public ItemMeta getItemMeta() { return isEmpty() ? null : CraftMetaItem.create(getType(), clone()); }
    @Override public boolean setItemMeta(ItemMeta meta) {
        if (isEmpty()) return false;
        if (meta == null) { components = new TreeMap<>(); removed = new LinkedHashSet<>(); return true; }
        CraftItemStack source = ((CraftMetaItem) org.bukkit.Bukkit.getItemFactory().asMetaFor(meta, getType())).stored();
        components = copy(source.components);
        removed = new LinkedHashSet<>(source.removed);
        return true;
    }
    @Override public boolean editMeta(Consumer<? super ItemMeta> change) { return editMeta(ItemMeta.class, change); }
    @Override public <M extends ItemMeta> boolean editMeta(Class<M> kind, Consumer<? super M> change) {
        ItemMeta meta = getItemMeta();
        if (!kind.isInstance(meta)) return false;
        change.accept(kind.cast(meta));
        return setItemMeta(meta);
    }
    @Override public PersistentDataContainerView getPersistentDataContainer() { ItemMeta meta = getItemMeta(); return meta == null ? new org.bukkit.craftbukkit.persistence.CraftPersistentDataContainer() : meta.getPersistentDataContainer(); }
    @Override public boolean editPersistentDataContainer(Consumer<PersistentDataContainer> change) { return editMeta(meta -> change.accept(meta.getPersistentDataContainer())); }

    @Override public Map<Enchantment, Integer> getEnchantments() { ItemMeta meta = getItemMeta(); return meta == null ? Map.of() : meta.getEnchants(); }
    @Override public int getEnchantmentLevel(Enchantment enchantment) { return getEnchantments().getOrDefault(enchantment, 0); }
    @Override public boolean containsEnchantment(Enchantment enchantment) { return getEnchantmentLevel(enchantment) > 0; }
    @Override public void addEnchantment(Enchantment enchantment, int level) {
        if (level < enchantment.getStartLevel() || level > enchantment.getMaxLevel()) throw new IllegalArgumentException("Enchantment level is either too low or too high (given " + level + ", bounds are " + enchantment.getStartLevel() + " to " + enchantment.getMaxLevel() + ")");
        if (!enchantment.canEnchantItem(this)) throw new IllegalArgumentException("Specified enchantment cannot be applied to this itemstack");
        addUnsafeEnchantment(enchantment, level);
    }
    @Override public void addUnsafeEnchantment(Enchantment enchantment, int level) { editMeta(meta -> meta.addEnchant(enchantment, level, true)); }
    @Override public int removeEnchantment(Enchantment enchantment) { int level = getEnchantmentLevel(enchantment); if (level > 0) editMeta(meta -> meta.removeEnchant(enchantment)); return level; }
    @Override public void removeEnchantments() { editMeta(ItemMeta::removeEnchantments); }

    @Override public boolean isSimilar(ItemStack other) {
        if (other == null) return false;
        CraftItemStack own = of(other);
        return own.type.equals(type) && own.components.equals(components) && own.removed.equals(removed);
    }
    @Override public boolean equals(Object value) { return value instanceof ItemStack other && (isEmpty() ? other.isEmpty() : other.getAmount() == count && isSimilar(other)); }
    @Override public int hashCode() { return isEmpty() ? 0 : Objects.hash(type, count, components); }
    private static Map<String, JsonObject> copy(Map<String, JsonObject> from) { Map<String, JsonObject> result = new TreeMap<>(); from.forEach((name, value) -> result.put(name, value.deepCopy())); return result; }
    @Override public CraftItemStack clone() { CraftItemStack copy = new CraftItemStack(type, count); copy.components = copy(components); copy.removed = new LinkedHashSet<>(removed); return copy; }
    @Override public Map<String, Object> serialize() { return org.bukkit.craftbukkit.util.CraftMagicNumbers.saved(this); }
    @Override public byte[] serializeAsBytes() { return org.bukkit.craftbukkit.util.CraftMagicNumbers.write(this); }
    @Override public String translationKey() { return getType().isAir() ? "block.minecraft.air" : getType().asItemType().translationKey(); }
    @Override public String toString() { return "ItemStack{" + getType().name() + " x " + count + (components.isEmpty() ? "" : ", " + components) + "}"; }
}
