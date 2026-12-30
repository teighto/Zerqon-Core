package org.bukkit.craftbukkit;

import io.github.teighto.zerqon.paper.Stubs;
import java.util.ArrayList;
import java.util.Collection;
import java.util.List;
import java.util.function.Predicate;
import org.bukkit.Chunk;
import org.bukkit.ChunkSnapshot;
import org.bukkit.Location;
import org.bukkit.Material;
import org.bukkit.World;
import org.bukkit.block.Block;
import org.bukkit.block.BlockState;
import org.bukkit.block.TileState;
import org.bukkit.block.data.BlockData;
import org.bukkit.craftbukkit.block.data.CraftBlockData;
import org.bukkit.craftbukkit.persistence.CraftPersistentDataContainer;
import org.bukkit.entity.Entity;
import org.bukkit.entity.Player;

@SuppressWarnings({"deprecation", "removal"})
public abstract class CraftChunk implements Chunk {
    private final CraftWorld world;
    private final int x;
    private final int z;
    private final CraftPersistentDataContainer container = new CraftPersistentDataContainer();

    protected CraftChunk(CraftWorld world, int x, int z) { this.world = world; this.x = x; this.z = z; }
    @Override public int getX() { return x; }
    @Override public int getZ() { return z; }
    @Override public World getWorld() { return world; }
    @Override public Block getBlock(int bx, int y, int bz) {
        if ((bx | bz) < 0 || bx > 15 || bz > 15) throw new IllegalArgumentException("Chunk coordinates must be from 0 to 15");
        return world.getBlockAt(x << 4 | bx, y, z << 4 | bz);
    }
    @Override public boolean isLoaded() { return true; }
    @Override public boolean isGenerated() { return true; }
    @Override public boolean isEntitiesLoaded() { return true; }
    @Override public boolean load() { return true; }
    @Override public boolean load(boolean generate) { return true; }
    @Override public boolean unload() { return world.unloadChunk(x, z, true); }
    @Override public boolean unload(boolean save) { return world.unloadChunk(x, z, save); }
    @Override public boolean isForceLoaded() { return world.isChunkForceLoaded(x, z); }
    @Override public Entity[] getEntities() {
        return world.getEntities().stream().filter(entity -> { Location at = entity.getLocation(); return at.getBlockX() >> 4 == x && at.getBlockZ() >> 4 == z; }).toArray(Entity[]::new);
    }
    @Override public BlockState[] getTileEntities(boolean snapshot) { return getTileEntities(block -> true, snapshot).toArray(BlockState[]::new); }
    @Override public Collection<BlockState> getTileEntities(Predicate<? super Block> filter, boolean snapshot) {
        List<BlockState> found = new ArrayList<>();
        for (int y = world.getMinHeight(); y < world.getMaxHeight(); y++) for (int bz = 0; bz < 16; bz++) for (int bx = 0; bx < 16; bx++) {
            if (world.blockName(x << 4 | bx, y, z << 4 | bz).equals("minecraft:air")) continue;
            Block block = getBlock(bx, y, bz);
            if (block.getState() instanceof TileState tile && filter.test(block)) found.add(tile);
        }
        return found;
    }
    @Override public boolean contains(BlockData data) {
        for (int y = world.getMinHeight(); y < world.getMaxHeight(); y++) for (int bz = 0; bz < 16; bz++) for (int bx = 0; bx < 16; bx++) if (world.getBlockData(x << 4 | bx, y, z << 4 | bz).matches(data)) return true;
        return false;
    }
    @Override public Collection<Player> getPlayersSeeingChunk() { return world.getPlayersSeeingChunk(x, z); }
    @Override public Chunk.LoadLevel getLoadLevel() { return world.isChunkLoaded(x, z) ? Chunk.LoadLevel.ENTITY_TICKING : Chunk.LoadLevel.BORDER; }
    @Override public CraftPersistentDataContainer getPersistentDataContainer() { return container; }
    @Override public boolean isSlimeChunk() {
        long seed = world.getSeed() + (long) (x * x * 4987142) + (long) (x * 5947611) + (long) (z * z) * 4392871L + (long) (z * 389711) ^ 987234911L;
        return new java.util.Random(seed).nextInt(10) == 0;
    }
    @Override public ChunkSnapshot getChunkSnapshot(boolean heights, boolean biomes, boolean temperatures, boolean light) {
        int bottom = world.getMinHeight(), height = world.getMaxHeight() - bottom;
        String[] blocks = new String[height * 256];
        for (int y = 0; y < height; y++) for (int bz = 0; bz < 16; bz++) for (int bx = 0; bx < 16; bx++) blocks[y << 8 | bz << 4 | bx] = world.blockName(x << 4 | bx, bottom + y, z << 4 | bz);
        return Stubs.create(Snapshot.class, world.getName(), x, z, bottom, blocks, world.getFullTime());
    }
    @Override public boolean equals(Object value) { return value instanceof Chunk other && other.getX() == x && other.getZ() == z && other.getWorld().equals(world); }
    @Override public int hashCode() { return 31 * (31 * world.hashCode() + x) + z; }
    @Override public String toString() { return "CraftChunk{x=" + x + "z=" + z + "}"; }

    /** Safe on any thread. */
    public abstract static class Snapshot implements ChunkSnapshot {
        private final String world;
        private final int x;
        private final int z;
        private final int bottom;
        private final String[] blocks;
        private final long time;
        protected Snapshot(String world, int x, int z, int bottom, String[] blocks, long time) { this.world = world; this.x = x; this.z = z; this.bottom = bottom; this.blocks = blocks; this.time = time; }
        @Override public int getX() { return x; }
        @Override public int getZ() { return z; }
        @Override public String getWorldName() { return world; }
        @Override public long getCaptureFullTime() { return time; }
        @Override public BlockData getBlockData(int bx, int y, int bz) { return CraftBlockData.parse(null, blocks[y - bottom << 8 | bz << 4 | bx]); }
        @Override public Material getBlockType(int bx, int y, int bz) { return getBlockData(bx, y, bz).getMaterial(); }
        @Override public int getHighestBlockYAt(int bx, int bz) { for (int y = blocks.length / 256 - 1; y >= 0; y--) if (!blocks[y << 8 | bz << 4 | bx].equals("minecraft:air")) return y + bottom; return bottom; }
        @Override public boolean isSectionEmpty(int section) { for (int at = section * 4096; at < (section + 1) * 4096; at++) if (!blocks[at].equals("minecraft:air")) return false; return true; }
        @Override public boolean contains(BlockData data) { for (String block : blocks) if (CraftBlockData.parse(null, block).matches(data)) return true; return false; }
    }
}
