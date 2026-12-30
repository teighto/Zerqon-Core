package org.bukkit.craftbukkit.inventory;

import com.google.common.collect.ImmutableMultimap;
import com.google.common.collect.Multimap;
import com.google.gson.JsonObject;
import io.github.teighto.zerqon.paper.GameData;
import io.github.teighto.zerqon.paper.Stubs;
import java.util.Map;
import java.util.Set;
import java.util.function.Consumer;
import org.bukkit.Material;
import org.bukkit.NamespacedKey;
import org.bukkit.Registry;
import org.bukkit.attribute.Attribute;
import org.bukkit.attribute.AttributeModifier;
import org.bukkit.block.BlockType;
import org.bukkit.inventory.EquipmentSlot;
import org.bukkit.inventory.ItemRarity;
import org.bukkit.inventory.ItemStack;
import org.bukkit.inventory.ItemType;
import org.bukkit.inventory.meta.ItemMeta;

/** An item kind. Stack sizes and the like come from the server once, before plugins load. */
@SuppressWarnings({"deprecation", "removal"})
public abstract class CraftItemType<M extends ItemMeta> implements ItemType.Typed<M> {
    private static final JsonObject NOTHING = new JsonObject();
    private static volatile Map<String, JsonObject> facts = Map.of();
    private final NamespacedKey key;

    protected CraftItemType(NamespacedKey key) { this.key = key; }
    public static ItemType of(NamespacedKey key) { return Stubs.create(CraftItemType.class, key); }
    /** Values by item name without a namespace: stack, damage, food, fuel, rarity. */
    public static void load(Map<String, JsonObject> values) { facts = Map.copyOf(values); }
    static int fact(Material type, String name, int fallback) { JsonObject value = facts.getOrDefault(type.getKey().getKey(), NOTHING); return value.has(name) ? value.get(name).getAsInt() : fallback; }
    private int fact(String name, int fallback) { JsonObject value = facts.getOrDefault(key.getKey(), NOTHING); return value.has(name) ? value.get(name).getAsInt() : fallback; }

    @Override public NamespacedKey getKey() { return key; }
    @Override public Material asMaterial() { return Material.matchMaterial(key.toString()); }
    @SuppressWarnings("unchecked")
    @Override public ItemType.Typed<ItemMeta> typed() { return (ItemType.Typed<ItemMeta>) (Object) this; }
    @SuppressWarnings("unchecked")
    @Override public <N extends ItemMeta> ItemType.Typed<N> typed(Class<N> type) {
        if (!type.isAssignableFrom(getItemMetaClass())) throw new IllegalArgumentException(key + " has no meta of type " + type.getSimpleName());
        return (ItemType.Typed<N>) (Object) this;
    }
    @Override public ItemStack createItemStack() { return createItemStack(1); }
    @Override public ItemStack createItemStack(int amount) { return new CraftItemStack(key.toString(), amount); }
    @Override public ItemStack createItemStack(Consumer<? super M> change) { return createItemStack(1, change); }
    @SuppressWarnings("unchecked")
    @Override public ItemStack createItemStack(int amount, Consumer<? super M> change) {
        ItemStack item = createItemStack(amount);
        if (change != null) { ItemMeta meta = item.getItemMeta(); change.accept((M) meta); item.setItemMeta(meta); }
        return item;
    }
    @Override public boolean hasBlockType() { return Registry.BLOCK.get(key) != null; }
    @Override public BlockType getBlockType() { BlockType block = Registry.BLOCK.get(key); if (block == null) throw new IllegalArgumentException(key + " has no block"); return block; }
    @SuppressWarnings("unchecked")
    @Override public Class<M> getItemMetaClass() { return (Class<M>) CraftMetaItem.type(asMaterial()); }
    @Override public int getMaxStackSize() { return key.getKey().equals("air") ? 0 : fact("stack", 64); }
    @Override public short getMaxDurability() { return (short) fact("damage", 0); }
    @Override public boolean isEdible() { return fact("food", 0) > 0; }
    @Override public boolean isFuel() { return fact("fuel", 0) > 0; }
    @Override public int getBurnDuration() { return fact("fuel", 0); }
    @Override public boolean isRecord() { return key.getKey().startsWith("music_disc_"); }
    @Override public ItemRarity getItemRarity() { return ItemRarity.values()[fact("rarity", 0)]; }
    @Override public ItemType getCraftingRemainingItem() {
        String rest = switch (key.getKey()) { case "water_bucket", "lava_bucket", "milk_bucket" -> "bucket"; case "honey_bottle", "dragon_breath" -> "glass_bottle"; default -> null; };
        return rest == null ? null : Registry.ITEM.get(NamespacedKey.minecraft(rest));
    }
    @Override public Multimap<Attribute, AttributeModifier> getDefaultAttributeModifiers() { return ImmutableMultimap.copyOf(CraftModifiers.readAll(facts.getOrDefault(key.getKey(), NOTHING).get("modifiers"))); }
    @Override public Multimap<Attribute, AttributeModifier> getDefaultAttributeModifiers(EquipmentSlot slot) {
        Multimap<Attribute, AttributeModifier> usual = CraftModifiers.readAll(facts.getOrDefault(key.getKey(), NOTHING).get("modifiers"));
        usual.values().removeIf(modifier -> !modifier.getSlotGroup().test(slot));
        return ImmutableMultimap.copyOf(usual);
    }
    @Override public boolean isEnabledByFeature(org.bukkit.World world) { return true; }
    @Override public String translationKey() { return (GameData.get().blocks().containsKey(key.getKey()) ? "block" : "item") + ".minecraft." + key.getKey(); }
    @Override public String getTranslationKey() { return translationKey(); }
    static Set<String> tag(String name) { Set<String> values = GameData.get().tag("item", name); return values == null ? Set.of() : values; }
    @Override public String toString() { return key.toString(); }
}
