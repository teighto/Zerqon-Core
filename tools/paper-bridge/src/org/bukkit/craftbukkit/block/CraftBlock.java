package org.bukkit.craftbukkit.block;

import io.github.teighto.zerqon.paper.Stubs;
import java.util.Collection;
import java.util.List;
import org.bukkit.Chunk;
import org.bukkit.FluidCollisionMode;
import org.bukkit.Location;
import org.bukkit.Material;
import org.bukkit.World;
import org.bukkit.block.Biome;
import org.bukkit.block.Block;
import org.bukkit.block.BlockFace;
import org.bukkit.block.BlockState;
import org.bukkit.block.data.BlockData;
import org.bukkit.block.data.type.Slab;
import org.bukkit.craftbukkit.CraftWorld;
import org.bukkit.entity.Entity;
import org.bukkit.inventory.ItemStack;
import org.bukkit.metadata.MetadataValue;
import org.bukkit.plugin.Plugin;
import org.bukkit.util.BoundingBox;
import org.bukkit.util.RayTraceResult;
import org.bukkit.util.Vector;

@SuppressWarnings({"deprecation", "removal"})
public abstract class CraftBlock implements Block {
    private static final java.util.Map<Block, java.util.Map<String, java.util.Map<Plugin, MetadataValue>>> METADATA = new java.util.concurrent.ConcurrentHashMap<>();
    private final CraftWorld world;
    private final int x;
    private final int y;
    private final int z;

    protected CraftBlock(CraftWorld world, int x, int y, int z) { this.world = world; this.x = x; this.y = y; this.z = z; }
    @Override public World getWorld() { return world; }
    @Override public int getX() { return x; }
    @Override public int getY() { return y; }
    @Override public int getZ() { return z; }
    @Override public Location getLocation() { return new Location(world, x, y, z); }
    @Override public Location getLocation(Location target) { if (target != null) { target.setWorld(world); target.setX(x); target.setY(y); target.setZ(z); target.setYaw(0); target.setPitch(0); } return target; }
    @Override public Chunk getChunk() { return world.getChunkAt(x >> 4, z >> 4); }
    @Override public Block getRelative(int dx, int dy, int dz) { return world.getBlockAt(x + dx, y + dy, z + dz); }
    @Override public Block getRelative(BlockFace face) { return getRelative(face, 1); }
    @Override public Block getRelative(BlockFace face, int distance) { return getRelative(face.getModX() * distance, face.getModY() * distance, face.getModZ() * distance); }
    @Override public BlockFace getFace(Block other) { for (BlockFace face : BlockFace.values()) if (x + face.getModX() == other.getX() && y + face.getModY() == other.getY() && z + face.getModZ() == other.getZ()) return face; return null; }
    @Override public BlockData getBlockData() { return world.getBlockData(x, y, z); }
    @Override public Material getType() { return getBlockData().getMaterial(); }
    @Override public void setBlockData(BlockData data) { setBlockData(data, true); }
    @Override public void setBlockData(BlockData data, boolean physics) { world.setBlock(x, y, z, java.util.Objects.requireNonNull(data, "data"), physics); }
    @Override public void setType(Material type) { setType(type, true); }
    @Override public void setType(Material type, boolean physics) { setBlockData(type.createBlockData(), physics); }
    @Override public byte getData() { return 0; }
    @Override public BlockState getState() { return CraftBlockState.of(this, getBlockData()); }
    @Override public BlockState getState(boolean snapshot) { return getState(); }
    @Override public Biome getBiome() { return world.getBiome(x, y, z); }
    @Override public Biome getComputedBiome() { return getBiome(); }
    @Override public void setBiome(Biome biome) { world.setBiome(x, y, z, biome); }
    @Override public boolean isEmpty() { return getType().isAir(); }
    @Override public boolean isLiquid() { return getType() == Material.WATER || getType() == Material.LAVA; }
    @Override public boolean isSolid() { return getType().isSolid(); }
    @Override public boolean isBuildable() { return isSolid(); }
    @Override public boolean isCollidable() { return getType().isCollidable(); }
    @Override public boolean isPassable() { return !isCollidable(); }
    @Override public boolean isBurnable() { return getType().isBurnable(); }
    @Override public boolean isSuffocating() { return getType().isOccluding(); }
    @Override public boolean isReplaceable() { return getBlockData().isReplaceable(); }
    @Override public boolean isBlockPowered() { return getBlockPower() > 0; }
    @Override public boolean isBlockIndirectlyPowered() { return getBlockPower() > 0; }
    @Override public int getBlockPower() { return getBlockPower(BlockFace.SELF); }
    @Override public byte getLightLevel() { return light("light"); }
    @Override public byte getLightFromSky() { return light("sky"); }
    @Override public byte getLightFromBlocks() { return light("block"); }
    private byte light(String kind) {
        com.google.gson.JsonObject query = new com.google.gson.JsonObject();
        query.addProperty("query", "light"); query.addProperty("dimension", world.dimension());
        query.addProperty("x", x); query.addProperty("y", y); query.addProperty("z", z);
        com.google.gson.JsonObject answer = world.server().bridge().view().ask(query);
        return kind.equals("light") ? (byte) Math.max(answer.get("sky").getAsInt(), answer.get("block").getAsInt()) : answer.get(kind).getAsByte();
    }
    @Override public boolean breakNaturally() { return breakNaturally(null, false, false); }
    @Override public boolean breakNaturally(ItemStack tool) { return breakNaturally(tool, false, false); }
    @Override public boolean breakNaturally(boolean effect, boolean experience) { return breakNaturally(null, effect, experience); }
    @Override public boolean breakNaturally(ItemStack tool, boolean effect, boolean experience) { return breakNaturally(tool, effect, experience, false); }
    @Override public boolean breakNaturally(ItemStack tool, boolean effect, boolean experience, boolean force) {
        if (isEmpty() || isLiquid()) return false;
        for (ItemStack drop : getDrops(tool)) world.dropItemNaturally(getLocation().add(0.5, 0.5, 0.5), drop);
        setType(Material.AIR);
        return true;
    }
    @Override public Collection<ItemStack> getDrops() { return getDrops(null, null); }
    @Override public Collection<ItemStack> getDrops(ItemStack tool) { return getDrops(tool, null); }
    @Override public Collection<ItemStack> getDrops(ItemStack tool, Entity entity) {
        com.google.gson.JsonObject query = new com.google.gson.JsonObject();
        query.addProperty("query", "drops"); query.addProperty("block", getBlockData().getAsString());
        if (tool != null && !tool.isEmpty()) query.add("tool", org.bukkit.craftbukkit.inventory.CraftItemStack.json(tool));
        List<ItemStack> drops = new java.util.ArrayList<>();
        for (var drop : world.server().bridge().view().ask(query).getAsJsonArray("items")) drops.add(org.bukkit.craftbukkit.inventory.CraftItemStack.read(drop));
        return drops;
    }
    @Override public BoundingBox getBoundingBox() {
        if (isEmpty() || isLiquid() && !(getBlockData() instanceof org.bukkit.block.data.Levelled)) return new BoundingBox();
        double top = 1, bottom = 0;
        if (getBlockData() instanceof Slab slab) { if (slab.getType() == Slab.Type.BOTTOM) top = 0.5; else if (slab.getType() == Slab.Type.TOP) bottom = 0.5; }
        else if (getType().name().endsWith("_CARPET")) top = 0.0625;
        return new BoundingBox(x, y + bottom, z, x + 1, y + top, z + 1);
    }
    @Override public RayTraceResult rayTrace(Location start, Vector direction, double distance, FluidCollisionMode fluids) {
        RayTraceResult hit = isEmpty() || isLiquid() && fluids == FluidCollisionMode.NEVER ? null : getBoundingBox().rayTrace(start.toVector(), direction, distance);
        return hit == null ? null : new RayTraceResult(hit.getHitPosition(), this, hit.getHitBlockFace());
    }
    @Override public String getTranslationKey() { return translationKey(); }
    @Override public String translationKey() { return "block.minecraft." + getType().getKey().getKey(); }
    @Override public void setMetadata(String key, MetadataValue value) { METADATA.computeIfAbsent(this, ignored -> new java.util.concurrent.ConcurrentHashMap<>()).computeIfAbsent(key, ignored -> new java.util.concurrent.ConcurrentHashMap<>()).put(value.getOwningPlugin(), value); }
    @Override public List<MetadataValue> getMetadata(String key) { var values = METADATA.get(this); return values == null || !values.containsKey(key) ? List.of() : List.copyOf(values.get(key).values()); }
    @Override public boolean hasMetadata(String key) { return !getMetadata(key).isEmpty(); }
    @Override public void removeMetadata(String key, Plugin plugin) {
        METADATA.computeIfPresent(this, (block, values) -> { if (values.containsKey(key)) { values.get(key).remove(plugin); if (values.get(key).isEmpty()) values.remove(key); } return values.isEmpty() ? null : values; });
    }
    protected Object dispatch(String method, Object[] arguments) {
        return switch (method) {
            case "getBlockPower" -> getBlockData() instanceof org.bukkit.block.data.AnaloguePowerable power ? power.getPower() : getBlockData() instanceof org.bukkit.block.data.Powerable switched && switched.isPowered() ? 15 : 0;
            case "isBlockFacePowered", "isBlockFaceIndirectlyPowered" -> isBlockPowered();
            case "isValidTool", "isPreferredTool" -> !getDrops((ItemStack) arguments[0]).isEmpty();
            default -> throw Stubs.unsupported("Block." + method);
        };
    }
    @Override public boolean equals(Object value) { return value instanceof Block other && other.getX() == x && other.getY() == y && other.getZ() == z && other.getWorld().equals(world); }
    @Override public int hashCode() { return y << 24 ^ x ^ z ^ world.hashCode(); }
    @Override public String toString() { return "CraftBlock{pos=BlockPos{x=" + x + ", y=" + y + ", z=" + z + "}}"; }
}
