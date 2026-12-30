package org.bukkit.craftbukkit.block;

import io.github.teighto.zerqon.paper.GameData;
import io.github.teighto.zerqon.paper.Stubs;
import java.util.Set;
import org.bukkit.Material;
import org.bukkit.NamespacedKey;
import org.bukkit.Registry;
import org.bukkit.block.BlockType;
import org.bukkit.block.data.BlockData;
import org.bukkit.craftbukkit.block.data.CraftBlockData;
import org.bukkit.inventory.ItemType;

/** A block kind. Its physical facts come from the server, see {@link BlockFacts}. */
@SuppressWarnings({"deprecation", "removal"})
public abstract class CraftBlockType<B extends BlockData> implements BlockType.Typed<B> {
    private static final Set<String> FALLING = Set.of("sand", "red_sand", "gravel", "suspicious_sand", "suspicious_gravel", "dragon_egg", "anvil", "chipped_anvil", "damaged_anvil", "scaffolding", "pointed_dripstone");
    private final NamespacedKey key;

    protected CraftBlockType(NamespacedKey key) { this.key = key; }
    public static BlockType of(NamespacedKey key) { return Stubs.create(CraftBlockType.class, key); }

    @Override public NamespacedKey getKey() { return key; }
    @Override public Material asMaterial() { return Material.matchMaterial(key.toString()); }
    @SuppressWarnings("unchecked")
    @Override public BlockType.Typed<BlockData> typed() { return (BlockType.Typed<BlockData>) (Object) this; }
    @SuppressWarnings("unchecked")
    @Override public <D extends BlockData> BlockType.Typed<D> typed(Class<D> type) {
        if (!type.isAssignableFrom(getBlockDataClass())) throw new IllegalArgumentException(key + " has no data of type " + type.getSimpleName());
        return (BlockType.Typed<D>) (Object) this;
    }
    @Override public boolean hasItemType() { return Registry.ITEM.get(key) != null; }
    @Override public ItemType getItemType() {
        ItemType item = Registry.ITEM.get(key);
        if (item == null) throw new IllegalArgumentException(key + " has no item");
        return item;
    }
    @SuppressWarnings("unchecked")
    @Override public Class<B> getBlockDataClass() { return (Class<B>) CraftBlockData.type(asMaterial()); }
    @SuppressWarnings("unchecked")
    @Override public B createBlockData() { return (B) CraftBlockData.of(key.getKey()); }
    @SuppressWarnings("unchecked")
    @Override public B createBlockData(String data) { return (B) CraftBlockData.parse(asMaterial(), data); }
    @SuppressWarnings("unchecked")
    @Override public java.util.Collection<B> createBlockDataStates() { return (java.util.Collection<B>) CraftBlockData.states(key.getKey()); }
    @Override public boolean isAir() { return key.getKey().endsWith("air") && Set.of("air", "cave_air", "void_air").contains(key.getKey()); }
    @Override public boolean isSolid() { return BlockFacts.of(key.getKey()).solid(); }
    @Override public boolean hasCollision() { return BlockFacts.of(key.getKey()).collision(); }
    @Override public boolean isOccluding() { return BlockFacts.of(key.getKey()).occluding(); }
    @Override public float getHardness() { return BlockFacts.of(key.getKey()).hardness(); }
    @Override public float getBlastResistance() { return BlockFacts.of(key.getKey()).resistance(); }
    @Override public boolean isFlammable() { return BlockFacts.of(key.getKey()).flammable(); }
    @Override public boolean isBurnable() { return BlockFacts.of(key.getKey()).flammable(); }
    @Override public boolean hasGravity() { return FALLING.contains(key.getKey()) || key.getKey().endsWith("concrete_powder"); }
    @Override public boolean isInteractable() {
        Set<String> doors = GameData.get().tag("block", "doors");
        return BlockFacts.INTERACTIVE.stream().anyMatch(key.getKey()::endsWith) || doors != null && doors.contains(key.getKey());
    }
    @Override public float getSlipperiness() {
        return switch (key.getKey()) { case "ice", "packed_ice", "frosted_ice" -> 0.98f; case "blue_ice" -> 0.989f; case "slime_block" -> 0.8f; default -> 0.6f; };
    }
    @Override public boolean isEnabledByFeature(org.bukkit.World world) { return true; }
    @Override public String translationKey() { return "block.minecraft." + key.getKey(); }
    @Override public String getTranslationKey() { return translationKey(); }
    @Override public String toString() { return key.toString(); }
}
