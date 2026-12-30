package org.bukkit.craftbukkit;

import com.google.gson.JsonArray;
import com.google.gson.JsonElement;
import com.google.gson.JsonObject;
import io.github.teighto.zerqon.paper.ServerView;
import io.github.teighto.zerqon.paper.Stubs;
import io.papermc.paper.math.Position;
import java.io.File;
import java.util.ArrayList;
import java.util.Collection;
import java.util.List;
import java.util.Locale;
import java.util.Map;
import java.util.Set;
import java.util.UUID;
import java.util.function.Consumer;
import java.util.function.Predicate;
import org.bukkit.Chunk;
import org.bukkit.Difficulty;
import org.bukkit.FluidCollisionMode;
import org.bukkit.HeightMap;
import org.bukkit.Location;
import org.bukkit.Material;
import org.bukkit.NamespacedKey;
import org.bukkit.Particle;
import org.bukkit.Registry;
import org.bukkit.SoundCategory;
import org.bukkit.World;
import org.bukkit.block.Biome;
import org.bukkit.block.Block;
import org.bukkit.block.BlockFace;
import org.bukkit.block.BlockState;
import org.bukkit.block.data.BlockData;
import org.bukkit.craftbukkit.block.CraftBlock;
import org.bukkit.craftbukkit.block.data.CraftBlockData;
import org.bukkit.craftbukkit.entity.CraftMob;
import org.bukkit.craftbukkit.inventory.CraftItemStack;
import org.bukkit.craftbukkit.persistence.CraftPersistentDataContainer;
import org.bukkit.entity.Entity;
import org.bukkit.entity.EntityType;
import org.bukkit.entity.Item;
import org.bukkit.entity.LivingEntity;
import org.bukkit.entity.Player;
import org.bukkit.event.entity.CreatureSpawnEvent.SpawnReason;
import org.bukkit.inventory.ItemStack;
import org.bukkit.metadata.MetadataValue;
import org.bukkit.plugin.Plugin;
import org.bukkit.util.BoundingBox;
import org.bukkit.util.RayTraceResult;
import org.bukkit.util.Vector;

@SuppressWarnings({"deprecation", "removal"})
public abstract class CraftWorld implements World {
    private final CraftServer server;
    private final ServerView.WorldData data;
    private final NamespacedKey key;
    private final CraftPersistentDataContainer container = new CraftPersistentDataContainer();
    private final java.util.Map<String, java.util.Map<Plugin, MetadataValue>> metadata = new java.util.HashMap<>();
    private volatile JsonObject state = new JsonObject();
    private boolean fresh;
    private List<Entity> entities;

    protected CraftWorld(CraftServer server, ServerView.WorldData data) {
        this.server = server; this.data = data;
        key = NamespacedKey.fromString(data.dimension());
    }
    void expire() { fresh = false; entities = null; }
    public CraftServer server() { return server; }
    /** The server's name of this world, such as minecraft:overworld. */
    public String dimension() { return data.dimension(); }

    JsonObject state() {
        if (!server.bridge().isMainThread() || fresh) return state;
        fresh = true;
        JsonObject query = new JsonObject();
        query.addProperty("query", "world_state");
        query.addProperty("dimension", dimension());
        return state = server.bridge().view().ask(query);
    }
    private void change(String field, com.google.gson.JsonPrimitive value) {
        JsonObject next = state().deepCopy();
        next.add(field, value);
        state = next;
    }
    private void command(String line) { server.bridge().outbox().send("run_command", "command", line); }

    @Override public String getName() { return data.name(); }
    @Override public UUID getUID() { return data.uuid(); }
    @Override public NamespacedKey getKey() { return key; }
    @Override public Environment getEnvironment() { return Environment.valueOf(data.environment().toUpperCase(Locale.ROOT)); }
    @Override public int getMinHeight() { return data.minHeight(); }
    @Override public int getMaxHeight() { return data.maxHeight(); }
    @Override public int getLogicalHeight() { return getEnvironment() == Environment.NETHER ? 128 : getMaxHeight() - getMinHeight(); }
    @Override public int getSeaLevel() { return switch (getEnvironment()) { case NETHER -> 32; case THE_END -> 0; default -> 63; }; }
    void overwrite(String field, com.google.gson.JsonElement value) { JsonObject next = state().deepCopy(); next.add(field, value); state = next; }
    private org.bukkit.WorldBorder border;
    @Override public synchronized org.bukkit.WorldBorder getWorldBorder() { if (border == null) border = Stubs.create(CraftWorldBorder.class, this); return border; }
    @Override public org.bukkit.WorldType getWorldType() { return org.bukkit.WorldType.NORMAL; }
    @Override public org.bukkit.generator.ChunkGenerator getGenerator() { return null; }
    @Override public boolean getAllowAnimals() { return true; }
    @Override public boolean getAllowMonsters() { return getDifficulty() != Difficulty.PEACEFUL; }
    @Override public org.bukkit.entity.LightningStrike strikeLightning(Location at) { return lightning(at, false); }
    @Override public org.bukkit.entity.LightningStrike strikeLightningEffect(Location at) { return lightning(at, true); }
    private org.bukkit.entity.LightningStrike lightning(Location at, boolean effect) {
        server.bridge().outbox().send("lightning", "dimension", dimension(), "x", at.getX(), "y", at.getY(), "z", at.getZ(), "effect", effect);
        return (org.bukkit.entity.LightningStrike) org.bukkit.craftbukkit.entity.CraftMob.pending(this, at, org.bukkit.entity.EntityType.LIGHTNING_BOLT);
    }
    @Override public void playEffect(Location at, org.bukkit.Effect effect, int data) { playEffect(at, effect, data, 64); }
    @Override public void playEffect(Location at, org.bukkit.Effect effect, int data, int radius) { near(at, radius, player -> player.playEffect(at, effect, data)); }
    @Override public <T> void playEffect(Location at, org.bukkit.Effect effect, T data) { playEffect(at, effect, data, 64); }
    @Override public <T> void playEffect(Location at, org.bukkit.Effect effect, T data, int radius) { near(at, radius, player -> player.playEffect(at, effect, data)); }
    @Override public void setBiome(int x, int y, int z, org.bukkit.block.Biome biome) { if (biome == Biome.CUSTOM) throw new IllegalArgumentException("Cannot set the biome to CUSTOM"); server.bridge().outbox().send("set_biome", "dimension", dimension(), "x", x, "y", y, "z", z, "biome", biome.getKey().toString()); }
    @Override public void setBiome(int x, int z, org.bukkit.block.Biome biome) { for (int y = getMinHeight(); y < getMaxHeight(); y += 4) setBiome(x, y, z, biome); }
    @Override public boolean generateTree(Location at, org.bukkit.TreeType type) {
        server.bridge().outbox().send("generate_tree", "dimension", dimension(), "x", at.getBlockX(), "y", at.getBlockY(), "z", at.getBlockZ(), "tree", type.name().toLowerCase(Locale.ROOT));
        return true;
    }
    @Override public boolean generateTree(Location at, java.util.Random random, org.bukkit.TreeType type) { return generateTree(at, type); }

    @Override public long getSeed() { return state().has("seed") ? Long.parseLong(state().get("seed").getAsString()) : 0; }
    @Override public File getWorldFolder() { return server.bridge().directory().resolve(getName()).toFile(); }
    @Override public java.nio.file.Path getWorldPath() { return getWorldFolder().toPath(); }
    @Override public Location getSpawnLocation() { ServerView.Position at = data.spawn(); return new Location(this, at.x(), at.y(), at.z(), at.yaw(), at.pitch()); }
    @Override public boolean setSpawnLocation(Location location) { return setSpawnLocation(location.getBlockX(), location.getBlockY(), location.getBlockZ(), location.getYaw()); }
    @Override public boolean setSpawnLocation(int x, int y, int z, float yaw) { command("setworldspawn " + x + " " + y + " " + z); return true; }
    @Override public CraftPersistentDataContainer getPersistentDataContainer() { return container; }

    // Time and weather.
    @Override public long getFullTime() { return state().has("time") ? state().get("time").getAsLong() : 0; }
    @Override public long getTime() { return Math.floorMod(getFullTime(), 24_000L); }
    @Override public void setTime(long time) { long passed = Math.floorMod(time - getTime(), 24_000L); setFullTime(getFullTime() + passed); }
    @Override public void setFullTime(long time) { change("time", new com.google.gson.JsonPrimitive(time)); command("time set " + Math.max(0, time)); }
    @Override public long getGameTime() { return state().has("game_time") ? state().get("game_time").getAsLong() : getFullTime(); }
    @Override public boolean isDayTime() { return getTime() < 13_000; }
    @Override public boolean isFixedTime() { return getEnvironment() != Environment.NORMAL; }
    @Override public boolean hasStorm() { return state().has("rain") && state().get("rain").getAsBoolean(); }
    @Override public boolean isThundering() { return state().has("thunder") && state().get("thunder").getAsBoolean(); }
    @Override public boolean isClearWeather() { return !hasStorm() && !isThundering(); }
    @Override public void setStorm(boolean storm) { change("rain", new com.google.gson.JsonPrimitive(storm)); command("weather " + (storm ? "rain" : "clear")); }
    @Override public void setThundering(boolean thunder) { change("thunder", new com.google.gson.JsonPrimitive(thunder)); command("weather " + (thunder ? "thunder" : hasStorm() ? "rain" : "clear")); }
    @Override public int getWeatherDuration() { return state().has("weather_ticks") ? state().get("weather_ticks").getAsInt() : 0; }
    @Override public int getThunderDuration() { return getWeatherDuration(); }
    @Override public int getClearWeatherDuration() { return isClearWeather() ? getWeatherDuration() : 0; }
    @Override public void setWeatherDuration(int ticks) { command("weather " + (isThundering() ? "thunder" : hasStorm() ? "rain" : "clear") + " " + Math.max(1, ticks / 20)); }
    @Override public void setThunderDuration(int ticks) { if (isThundering()) setWeatherDuration(ticks); }
    @Override public void setClearWeatherDuration(int ticks) { command("weather clear " + Math.max(1, ticks / 20)); }
    @Override public Difficulty getDifficulty() { return state().has("difficulty") ? Difficulty.valueOf(state().get("difficulty").getAsString().toUpperCase(Locale.ROOT)) : Difficulty.NORMAL; }
    @Override public void setDifficulty(Difficulty difficulty) { command("difficulty " + difficulty.name().toLowerCase(Locale.ROOT)); }

    // Rules.
    private JsonObject rules() { JsonObject rules = state().getAsJsonObject("rules"); return rules == null ? new JsonObject() : rules; }
    private static String rule(String name) {
        String plain = name.startsWith("minecraft:") ? name.substring(10) : name;
        StringBuilder snake = new StringBuilder();
        for (char letter : plain.toCharArray()) { if (Character.isUpperCase(letter)) snake.append('_'); snake.append(Character.toLowerCase(letter)); }
        return snake.toString();
    }
    @Override public String[] getGameRules() { return rules().keySet().toArray(String[]::new); }
    @Override public boolean isGameRule(String name) { return rules().has(rule(name)); }
    @Override public String getGameRuleValue(String name) { JsonElement value = rules().get(rule(name)); return value == null ? null : value.getAsString(); }
    @Override public boolean setGameRuleValue(String name, String value) {
        if (!isGameRule(name)) return false;
        rules().addProperty(rule(name), value);
        command("gamerule " + rule(name) + " " + value);
        return true;
    }
    @SuppressWarnings("unchecked")
    @Override public <T> T getGameRuleValue(org.bukkit.GameRule<T> rule) {
        String value = getGameRuleValue(rule.getKey().getKey());
        if (value == null) return getGameRuleDefault(rule);
        return (T) (rule.getType() == Boolean.class ? Boolean.valueOf(value) : Integer.valueOf(value));
    }
    @SuppressWarnings("unchecked")
    @Override public <T> T getGameRuleDefault(org.bukkit.GameRule<T> rule) { return (T) (rule.getType() == Boolean.class ? Boolean.TRUE : Integer.valueOf(0)); }
    @Override public <T> boolean setGameRule(org.bukkit.GameRule<T> rule, T value) { return setGameRuleValue(rule.getKey().getKey(), value.toString()); }
    @Override public boolean getPVP() { return !"false".equals(getGameRuleValue("pvp")); }
    @Override public void setPVP(boolean value) { setGameRuleValue("pvp", Boolean.toString(value)); }

    // Blocks.
    public String blockName(int x, int y, int z) { return y < getMinHeight() || y >= getMaxHeight() ? "minecraft:air" : server.bridge().blocks().block(dimension(), x, y, z); }
    public void setBlock(int x, int y, int z, BlockData block, boolean physics) {
        if (y >= getMinHeight() && y < getMaxHeight()) server.bridge().blocks().setBlock(dimension(), x, y, z, block.getAsString(), physics);
    }
    @Override public Block getBlockAt(int x, int y, int z) { return Stubs.create(CraftBlock.class, this, x, y, z); }
    @Override public BlockData getBlockData(int x, int y, int z) { return CraftBlockData.parse(null, blockName(x, y, z)); }
    @Override public Material getType(int x, int y, int z) { return getBlockData(x, y, z).getMaterial(); }
    @Override public void setBlockData(int x, int y, int z, BlockData block) { setBlock(x, y, z, block, true); }
    @Override public BlockState getBlockState(int x, int y, int z) { return getBlockAt(x, y, z).getState(); }
    @Override public Biome getBiome(int x, int y, int z) {
        JsonObject query = new JsonObject();
        query.addProperty("query", "biome"); query.addProperty("dimension", dimension());
        query.addProperty("x", x); query.addProperty("y", y); query.addProperty("z", z);
        Biome biome = io.papermc.paper.registry.RegistryAccess.registryAccess().getRegistry(io.papermc.paper.registry.RegistryKey.BIOME).get(NamespacedKey.fromString(server.bridge().view().ask(query).get("biome").getAsString()));
        return biome == null ? Biome.PLAINS : biome;
    }
    @Override public Biome getComputedBiome(int x, int y, int z) { return getBiome(x, y, z); }
    @Override public int getHighestBlockYAt(int x, int z) { return getHighestBlockYAt(x, z, HeightMap.MOTION_BLOCKING); }
    @Override public int getHighestBlockYAt(Location at) { return getHighestBlockYAt(at.getBlockX(), at.getBlockZ()); }
    @Override public int getHighestBlockYAt(Location at, HeightMap map) { return getHighestBlockYAt(at.getBlockX(), at.getBlockZ(), map); }
    @Override public int getHighestBlockYAt(int x, int z, HeightMap map) {
        for (int y = getMaxHeight() - 1; y >= getMinHeight(); y--) {
            String name = blockName(x, y, z);
            if (name.equals("minecraft:air")) continue;
            Material type = CraftBlockData.parse(null, name).getMaterial();
            boolean liquid = type == Material.WATER || type == Material.LAVA;
            boolean counts = switch (map) {
                case WORLD_SURFACE, WORLD_SURFACE_WG -> !type.isAir();
                case OCEAN_FLOOR, OCEAN_FLOOR_WG -> type.isCollidable();
                case MOTION_BLOCKING_NO_LEAVES -> (liquid || type.isCollidable()) && !type.name().endsWith("_LEAVES");
                default -> liquid || type.isCollidable();
            };
            if (counts) return y;
        }
        return getMinHeight() - 1;
    }
    @Override public Block getHighestBlockAt(int x, int z) { return getBlockAt(x, getHighestBlockYAt(x, z), z); }
    @Override public Block getHighestBlockAt(Location at) { return getHighestBlockAt(at.getBlockX(), at.getBlockZ()); }
    @Override public Block getHighestBlockAt(int x, int z, HeightMap map) { return getBlockAt(x, getHighestBlockYAt(x, z, map), z); }
    @Override public Block getHighestBlockAt(Location at, HeightMap map) { return getHighestBlockAt(at.getBlockX(), at.getBlockZ(), map); }

    // Chunks. The server loads what a read needs, so to a plugin every chunk is available.
    @Override public Chunk getChunkAt(int x, int z) { return Stubs.create(CraftChunk.class, this, x, z); }
    @Override public Chunk getChunkAt(int x, int z, boolean generate) { return getChunkAt(x, z); }
    @Override public Chunk getChunkAt(Block block) { return getChunkAt(block.getX() >> 4, block.getZ() >> 4); }
    @Override public void getChunkAtAsync(int x, int z, boolean generate, boolean urgent, Consumer<? super Chunk> callback) { server.bridge().onMain(() -> { callback.accept(getChunkAt(x, z)); return null; }); }
    @Override public void getChunksAtAsync(int fromX, int fromZ, int toX, int toZ, boolean urgent, Runnable callback) { server.bridge().onMain(() -> { callback.run(); return null; }); }
    private boolean near(int x, int z) {
        int distance = server.getViewDistance();
        for (Player player : getPlayers()) { Location at = player.getLocation(); if (Math.abs((at.getBlockX() >> 4) - x) <= distance && Math.abs((at.getBlockZ() >> 4) - z) <= distance) return true; }
        return false;
    }
    @Override public boolean isChunkLoaded(int x, int z) { return near(x, z); }
    @Override public boolean isChunkLoaded(Chunk chunk) { return isChunkLoaded(chunk.getX(), chunk.getZ()); }
    @Override public boolean isChunkInUse(int x, int z) { return near(x, z); }
    @Override public boolean isChunkGenerated(int x, int z) { return true; }
    @Override public void loadChunk(Chunk chunk) {}
    @Override public void loadChunk(int x, int z) {}
    @Override public boolean loadChunk(int x, int z, boolean generate) { return true; }
    @Override public boolean unloadChunk(int x, int z, boolean save) { return !near(x, z); }
    @Override public boolean unloadChunkRequest(int x, int z) { return !near(x, z); }
    @Override public boolean refreshChunk(int x, int z) { return near(x, z); }
    @Override public Chunk[] getLoadedChunks() {
        Set<Long> seen = new java.util.LinkedHashSet<>();
        int distance = server.getViewDistance();
        for (Player player : getPlayers()) {
            Location at = player.getLocation();
            for (int x = -distance; x <= distance; x++) for (int z = -distance; z <= distance; z++) seen.add(Chunk.getChunkKey((at.getBlockX() >> 4) + x, (at.getBlockZ() >> 4) + z));
        }
        return seen.stream().map(value -> getChunkAt((int) (long) value, (int) (value >> 32))).toArray(Chunk[]::new);
    }
    @Override public int getChunkCount() { return getLoadedChunks().length; }
    @Override public Collection<Chunk> getIntersectingChunks(BoundingBox box) {
        List<Chunk> chunks = new ArrayList<>();
        for (int x = (int) Math.floor(box.getMinX()) >> 4; x <= (int) Math.floor(box.getMaxX()) >> 4; x++) for (int z = (int) Math.floor(box.getMinZ()) >> 4; z <= (int) Math.floor(box.getMaxZ()) >> 4; z++) chunks.add(getChunkAt(x, z));
        return chunks;
    }
    @Override public Collection<Player> getPlayersSeeingChunk(Chunk chunk) { return getPlayersSeeingChunk(chunk.getX(), chunk.getZ()); }
    @Override public Collection<Player> getPlayersSeeingChunk(int x, int z) {
        return getPlayers().stream().filter(player -> { Location at = player.getLocation(); int distance = player.getSendViewDistance(); return Math.abs((at.getBlockX() >> 4) - x) <= distance && Math.abs((at.getBlockZ() >> 4) - z) <= distance; }).toList();
    }

    // Entities.
    @Override public List<Player> getPlayers() { List<Player> players = new ArrayList<>(); for (Player player : server.getOnlinePlayers()) if (player.getWorld().equals(this)) players.add(player); return players; }
    @Override public int getPlayerCount() { return getPlayers().size(); }
    @Override public List<Entity> getEntities() {
        if (entities == null) {
            server.bridge().checkThread();
            JsonObject query = new JsonObject();
            query.addProperty("query", "entities"); query.addProperty("dimension", dimension());
            List<Entity> found = new ArrayList<>(getPlayers());
            for (JsonElement entry : server.bridge().view().ask(query).getAsJsonArray("entities")) {
                Entity entity = CraftMob.of(this, entry.getAsJsonObject());
                if (entity != null) found.add(entity);
            }
            entities = found;
        }
        return new ArrayList<>(entities);
    }
    @Override public int getEntityCount() { return getEntities().size(); }
    @Override public List<LivingEntity> getLivingEntities() { return getEntities().stream().filter(LivingEntity.class::isInstance).map(LivingEntity.class::cast).toList(); }
    @Override public <T extends Entity> Collection<T> getEntitiesByClass(Class<T> type) { return getEntities().stream().filter(type::isInstance).map(type::cast).toList(); }
    @Override public Collection<Entity> getEntitiesByClasses(Class<?>... types) { return getEntities().stream().filter(entity -> java.util.Arrays.stream(types).anyMatch(type -> type.isInstance(entity))).toList(); }
    @Override public Entity getEntity(UUID id) { return getEntities().stream().filter(entity -> entity.getUniqueId().equals(id)).findFirst().orElse(null); }
    @Override public Collection<Entity> getNearbyEntities(Location at, double x, double y, double z) { return getNearbyEntities(at, x, y, z, null); }
    @Override public Collection<Entity> getNearbyEntities(Location at, double x, double y, double z, Predicate<? super Entity> filter) { return getNearbyEntities(BoundingBox.of(at, x, y, z), filter); }
    @Override public Collection<Entity> getNearbyEntities(BoundingBox box) { return getNearbyEntities(box, null); }
    @Override public Collection<Entity> getNearbyEntities(BoundingBox box, Predicate<? super Entity> filter) { return new ArrayList<>(getEntities().stream().filter(entity -> entity.getBoundingBox().overlaps(box) && (filter == null || filter.test(entity))).toList()); }
    @Override public Item dropItem(Location at, ItemStack item) { return dropItem(at, item, null); }
    @Override public Item dropItem(Location at, ItemStack item, Consumer<? super Item> change) { return drop(at, item, false); }
    @Override public Item dropItemNaturally(Location at, ItemStack item) { return dropItemNaturally(at, item, null); }
    @Override public Item dropItemNaturally(Location at, ItemStack item, Consumer<? super Item> change) { return drop(at, item, true); }
    private Item drop(Location at, ItemStack item, boolean scatter) {
        if (item == null || item.isEmpty()) throw new IllegalArgumentException("Cannot drop air");
        server.bridge().outbox().send("drop_item", "dimension", dimension(), "x", at.getX(), "y", at.getY(), "z", at.getZ(), "item", CraftItemStack.json(item), "scatter", scatter);
        return CraftMob.dropped(this, at, item.clone());
    }
    @Override public Entity spawnEntity(Location at, EntityType type) { return spawnEntity(at, type, true); }
    @Override public Entity spawnEntity(Location at, EntityType type, boolean randomize) {
        if (type == null || type.getEntityClass() == null) throw new IllegalArgumentException("Cannot spawn " + type);
        server.bridge().outbox().send("spawn_entity", "dimension", dimension(), "x", at.getX(), "y", at.getY(), "z", at.getZ(), "yaw", at.getYaw(), "entity_type", type.getKey().toString());
        return CraftMob.pending(this, at, type);
    }
    private <T extends Entity> T spawnClass(Location at, Class<T> type, Consumer<? super T> change) {
        for (EntityType known : EntityType.values()) if (known.getEntityClass() == type) {
            T entity = type.cast(spawnEntity(at, known));
            if (change != null) change.accept(entity);
            return entity;
        }
        throw new IllegalArgumentException("Cannot spawn an entity for " + type.getName());
    }
    @Override public <T extends Entity> T spawn(Location at, Class<T> type) { return spawnClass(at, type, null); }
    @Override public <T extends Entity> T spawn(Location at, Class<T> type, Consumer<? super T> change, SpawnReason reason) { return spawnClass(at, type, change); }
    @Override public <T extends Entity> T spawn(Location at, Class<T> type, boolean randomize, Consumer<? super T> change) { return spawnClass(at, type, change); }
    @Override public <T extends LivingEntity> T spawn(Location at, Class<T> type, SpawnReason reason, boolean randomize, Consumer<? super T> change) { return spawnClass(at, type, change); }

    // Rays walk block by block and test the block's box.
    @Override public RayTraceResult rayTraceBlocks(Location start, Vector direction, double distance) { return rayTraceBlocks(start, direction, distance, FluidCollisionMode.NEVER, false); }
    @Override public RayTraceResult rayTraceBlocks(Location start, Vector direction, double distance, FluidCollisionMode fluids) { return rayTraceBlocks(start, direction, distance, fluids, false); }
    @Override public RayTraceResult rayTraceBlocks(Location start, Vector direction, double distance, FluidCollisionMode fluids, boolean ignorePassable) { return rayTraceBlocks(start, direction, distance, fluids, ignorePassable, null); }
    @Override public RayTraceResult rayTraceBlocks(Position start, Vector direction, double distance, FluidCollisionMode fluids, boolean ignorePassable, Predicate<? super Block> filter) {
        Vector origin = new Vector(start.x(), start.y(), start.z()), step = direction.clone().normalize();
        int x = start.blockX(), y = start.blockY(), z = start.blockZ();
        double dx = step.getX(), dy = step.getY(), dz = step.getZ();
        double nextX = next(origin.getX(), dx), nextY = next(origin.getY(), dy), nextZ = next(origin.getZ(), dz), at = 0;
        while (at <= distance) {
            Block block = getBlockAt(x, y, z);
            Material type = block.getType();
            boolean liquid = type == Material.WATER || type == Material.LAVA;
            boolean tested = !type.isAir() && (liquid ? fluids != FluidCollisionMode.NEVER : !ignorePassable || type.isCollidable()) && (filter == null || filter.test(block));
            if (tested) {
                RayTraceResult hit = block.getBoundingBox().rayTrace(origin, step, distance);
                if (hit != null) return new RayTraceResult(hit.getHitPosition(), block, hit.getHitBlockFace() == null ? BlockFace.SELF : hit.getHitBlockFace());
            }
            if (nextX <= nextY && nextX <= nextZ) { at = nextX; x += dx > 0 ? 1 : -1; nextX += Math.abs(1 / dx); }
            else if (nextY <= nextZ) { at = nextY; y += dy > 0 ? 1 : -1; nextY += Math.abs(1 / dy); }
            else { at = nextZ; z += dz > 0 ? 1 : -1; nextZ += Math.abs(1 / dz); }
        }
        return null;
    }
    private static double next(double from, double step) { return step == 0 ? Double.POSITIVE_INFINITY : step > 0 ? (Math.floor(from) + 1 - from) / step : (Math.floor(from) - from) / step; }
    @Override public RayTraceResult rayTraceEntities(Location start, Vector direction, double distance) { return rayTraceEntities(start, direction, distance, 0, null); }
    @Override public RayTraceResult rayTraceEntities(Location start, Vector direction, double distance, double size) { return rayTraceEntities(start, direction, distance, size, null); }
    @Override public RayTraceResult rayTraceEntities(Location start, Vector direction, double distance, Predicate<? super Entity> filter) { return rayTraceEntities(start, direction, distance, 0, filter); }
    @Override public RayTraceResult rayTraceEntities(Location start, Vector direction, double distance, double size, Predicate<? super Entity> filter) { return rayTraceEntities((Position) start, direction, distance, size, filter); }
    @Override public RayTraceResult rayTraceEntities(Position start, Vector direction, double distance, double size, Predicate<? super Entity> filter) {
        Vector origin = new Vector(start.x(), start.y(), start.z());
        RayTraceResult best = null;
        for (Entity entity : getEntities()) {
            if (filter != null && !filter.test(entity)) continue;
            RayTraceResult hit = entity.getBoundingBox().expand(size).rayTrace(origin, direction, distance);
            if (hit != null && (best == null || hit.getHitPosition().distanceSquared(origin) < best.getHitPosition().distanceSquared(origin))) best = new RayTraceResult(hit.getHitPosition(), entity, hit.getHitBlockFace());
        }
        return best;
    }
    @Override public RayTraceResult rayTrace(Location start, Vector direction, double distance, FluidCollisionMode fluids, boolean ignorePassable, double size, Predicate<? super Entity> filter) { return rayTrace(start, direction, distance, fluids, ignorePassable, size, filter, null); }
    @Override public RayTraceResult rayTrace(Position start, Vector direction, double distance, FluidCollisionMode fluids, boolean ignorePassable, double size, Predicate<? super Entity> entities, Predicate<? super Block> blocks) {
        Vector origin = new Vector(start.x(), start.y(), start.z());
        RayTraceResult block = rayTraceBlocks(start, direction, distance, fluids, ignorePassable, blocks);
        RayTraceResult entity = rayTraceEntities(start, direction, block == null ? distance : Math.max(0.01, block.getHitPosition().distance(origin)), size, entities);
        return entity != null ? entity : block;
    }

    // Effects. Everybody near enough gets them.
    private void near(Location at, double radius, Consumer<Player> action) { for (Player player : getPlayers()) if (player.getLocation().distanceSquared(at) <= radius * radius) action.accept(player); }
    @Override public void playSound(Location at, org.bukkit.Sound sound, float volume, float pitch) { playSound(at, sound, SoundCategory.MASTER, volume, pitch); }
    @Override public void playSound(Location at, String sound, float volume, float pitch) { playSound(at, sound, SoundCategory.MASTER, volume, pitch); }
    @Override public void playSound(Location at, org.bukkit.Sound sound, SoundCategory category, float volume, float pitch) { near(at, 16 * Math.max(1, volume), player -> player.playSound(at, sound, category, volume, pitch)); }
    @Override public void playSound(Location at, String sound, SoundCategory category, float volume, float pitch) { near(at, 16 * Math.max(1, volume), player -> player.playSound(at, sound, category, volume, pitch)); }
    @Override public void playSound(Location at, org.bukkit.Sound sound, SoundCategory category, float volume, float pitch, long seed) { playSound(at, sound, category, volume, pitch); }
    @Override public void playSound(Location at, String sound, SoundCategory category, float volume, float pitch, long seed) { playSound(at, sound, category, volume, pitch); }
    @Override public void playSound(Entity at, org.bukkit.Sound sound, float volume, float pitch) { playSound(at.getLocation(), sound, volume, pitch); }
    @Override public void playSound(Entity at, String sound, float volume, float pitch) { playSound(at.getLocation(), sound, volume, pitch); }
    @Override public void playSound(Entity at, org.bukkit.Sound sound, SoundCategory category, float volume, float pitch) { playSound(at.getLocation(), sound, category, volume, pitch); }
    @Override public void playSound(Entity at, String sound, SoundCategory category, float volume, float pitch) { playSound(at.getLocation(), sound, category, volume, pitch); }
    @Override public void playSound(Entity at, org.bukkit.Sound sound, SoundCategory category, float volume, float pitch, long seed) { playSound(at, sound, category, volume, pitch); }
    @Override public void playSound(Entity at, String sound, SoundCategory category, float volume, float pitch, long seed) { playSound(at, sound, category, volume, pitch); }
    @Override public <T> void spawnParticle(Particle particle, List<Player> receivers, Player source, double x, double y, double z, int count, double dx, double dy, double dz, double speed, T value, boolean force) {
        Location at = new Location(this, x, y, z);
        for (Player player : receivers == null ? getPlayers() : receivers) if (player.getWorld().equals(this) && player.getLocation().distance(at) <= (force ? 512 : 32)) CraftParticles.send(player, particle, at, count, dx, dy, dz, speed, value, force);
    }
    @Override public boolean createExplosion(double x, double y, double z, float power, boolean fire, boolean breaks, Entity source) {
        server.bridge().outbox().send("explode", "dimension", dimension(), "x", x, "y", y, "z", z, "power", power, "fire", fire, "break_blocks", breaks, "entity", source == null || source.getEntityId() < 0 ? null : source.getEntityId());
        return true;
    }
    @Override public boolean createExplosion(Location at, float power, boolean fire, boolean breaks, Entity source) { return createExplosion(at.getX(), at.getY(), at.getZ(), power, fire, breaks, source); }
    @Override public boolean createExplosion(Entity source, Location at, float power, boolean fire, boolean breaks, boolean exclude) { return createExplosion(at, power, fire, breaks, source); }

    @Override public int getViewDistance() { return server.getViewDistance(); }
    @Override public int getSimulationDistance() { return server.getSimulationDistance(); }
    @Override public int getSendViewDistance() { return server.getViewDistance(); }
    @Override public void save(boolean flush) { command("save-all"); }
    @Override public void sendPluginMessage(Plugin source, String channel, byte[] message) { for (Player player : getPlayers()) player.sendPluginMessage(source, channel, message); }
    @Override public Set<String> getListeningPluginChannels() { return Set.of(); }
    @Override public synchronized void setMetadata(String name, MetadataValue value) { metadata.computeIfAbsent(name, ignored -> new java.util.LinkedHashMap<>()).put(value.getOwningPlugin(), value); }
    @Override public synchronized List<MetadataValue> getMetadata(String name) { return metadata.containsKey(name) ? List.copyOf(metadata.get(name).values()) : List.of(); }
    @Override public synchronized boolean hasMetadata(String name) { return !getMetadata(name).isEmpty(); }
    @Override public synchronized void removeMetadata(String name, Plugin owner) { if (metadata.containsKey(name)) metadata.get(name).remove(owner); }
    @Override public World.Spigot spigot() { return new World.Spigot(); }

    private JsonArray forced(String kind) { JsonObject forced = state().getAsJsonObject("forced"); return forced == null ? new JsonArray() : forced.getAsJsonArray(kind); }
    /** Changes the marks here at once and on the server right after. */
    private void force(String plugin, Collection<int[]> chunks, boolean add) {
        if (chunks.isEmpty()) return;
        JsonArray places = new JsonArray(), saved = forced("saved").deepCopy(), tickets = forced("tickets").deepCopy();
        for (int[] chunk : chunks) {
            JsonArray place = new JsonArray(); place.add(chunk[0]); place.add(chunk[1]); places.add(place);
            if (plugin == null) { if (add) { if (!saved.contains(place)) saved.add(place); } else saved.remove(place); continue; }
            JsonArray holders = null;
            for (JsonElement ticket : tickets) if (at(ticket, chunk[0], chunk[1])) holders = ticket.getAsJsonArray().get(2).getAsJsonArray();
            JsonElement name = new com.google.gson.JsonPrimitive(plugin);
            if (!add) { if (holders != null) holders.remove(name); continue; }
            if (holders == null) { JsonArray ticket = place.deepCopy(); ticket.add(holders = new JsonArray()); tickets.add(ticket); }
            if (!holders.contains(name)) holders.add(name);
        }
        JsonObject forced = new JsonObject(); forced.add("saved", saved); forced.add("tickets", tickets);
        overwrite("forced", forced);
        if (plugin == null) server.bridge().outbox().send("forced_chunks", "dimension", dimension(), "chunks", places, "add", add);
        else server.bridge().outbox().send("forced_chunks", "dimension", dimension(), "chunks", places, "add", add, "plugin", plugin);
    }
    private static boolean at(JsonElement place, int x, int z) { JsonArray pair = place.getAsJsonArray(); return pair.get(0).getAsInt() == x && pair.get(1).getAsInt() == z; }
    @Override public boolean isChunkForceLoaded(int x, int z) { for (JsonElement place : forced("saved")) if (at(place, x, z)) return true; return false; }
    @Override public void setChunkForceLoaded(int x, int z, boolean forced) { if (isChunkForceLoaded(x, z) != forced) force(null, List.of(new int[] {x, z}), forced); }
    @Override public Collection<Chunk> getForceLoadedChunks() { List<Chunk> found = new ArrayList<>(); for (JsonElement place : forced("saved")) found.add(getChunkAt(place.getAsJsonArray().get(0).getAsInt(), place.getAsJsonArray().get(1).getAsInt())); return found; }
    @Override public Collection<Plugin> getPluginChunkTickets(int x, int z) {
        List<Plugin> found = new ArrayList<>();
        for (JsonElement ticket : forced("tickets")) if (at(ticket, x, z)) for (JsonElement name : ticket.getAsJsonArray().get(2).getAsJsonArray()) { Plugin plugin = server.getPluginManager().getPlugin(name.getAsString()); if (plugin != null) found.add(plugin); }
        return found;
    }
    @Override public Map<Plugin, Collection<Chunk>> getPluginChunkTickets() {
        Map<Plugin, Collection<Chunk>> found = new java.util.LinkedHashMap<>();
        for (JsonElement ticket : forced("tickets")) { int x = ticket.getAsJsonArray().get(0).getAsInt(), z = ticket.getAsJsonArray().get(1).getAsInt(); for (Plugin plugin : getPluginChunkTickets(x, z)) found.computeIfAbsent(plugin, ignored -> new ArrayList<>()).add(getChunkAt(x, z)); }
        return found;
    }
    @Override public boolean addPluginChunkTicket(int x, int z, Plugin plugin) {
        if (!plugin.isEnabled()) throw new IllegalStateException("Plugin is not enabled");
        if (getPluginChunkTickets(x, z).contains(plugin)) return false;
        force(plugin.getName(), List.of(new int[] {x, z}), true);
        return true;
    }
    @Override public boolean removePluginChunkTicket(int x, int z, Plugin plugin) {
        if (!getPluginChunkTickets(x, z).contains(plugin)) return false;
        force(plugin.getName(), List.of(new int[] {x, z}), false);
        return true;
    }
    @Override public void removePluginChunkTickets(Plugin plugin) {
        List<int[]> held = new ArrayList<>();
        for (JsonElement ticket : forced("tickets")) { JsonArray parts = ticket.getAsJsonArray(); if (parts.get(2).getAsJsonArray().contains(new com.google.gson.JsonPrimitive(plugin.getName()))) held.add(new int[] {parts.get(0).getAsInt(), parts.get(1).getAsInt()}); }
        force(plugin.getName(), held, false);
    }

    protected Object dispatch(String method, Object[] arguments) {
        boolean normal = getEnvironment() == Environment.NORMAL;
        return switch (method) {
            case "isNatural", "isBedWorks", "hasRaids" -> normal;
            case "hasSkyLight" -> getEnvironment() != Environment.NETHER;
            case "hasCeiling", "isPiglinSafe", "isRespawnAnchorWorks", "isUltraWarm" -> getEnvironment() == Environment.NETHER;
            case "getCoordinateScale" -> getEnvironment() == Environment.NETHER ? 8.0 : 1.0;
            case "getGenerator", "getBiomeProvider", "getEnderDragonBattle", "getRaid", "locateNearestRaid" -> null;
            case "getPopulators" -> new ArrayList<>();
            case "getRaids", "getStructures", "getInfiniburn" -> List.of();
            case "getFeatureFlags" -> Set.of();
            case "isAutoSave", "canGenerateStructures", "getAllowAnimals", "getAllowMonsters", "isVoidDamageEnabled" -> true;
            case "hasBonusChest" -> false;
            case "isHardcore" -> server.isHardcore();
            case "setAutoSave", "setSpawnFlags" -> null;
            case "getSpawnLimit", "getTicksPerSpawns" -> server.dispatch(method, arguments) instanceof Integer number ? method.equals("getTicksPerSpawns") ? (Object) (long) number : number : 0;
            case "getWorldType" -> org.bukkit.WorldType.NORMAL;
            default -> throw Stubs.unsupported("World." + method);
        };
    }
    @Override public boolean equals(Object value) { return value instanceof World other && other.getUID().equals(getUID()); }
    @Override public int hashCode() { return getUID().hashCode(); }
    @Override public String toString() { return "CraftWorld{name=" + getName() + "}"; }
    static Registry<?> none() { return null; }
}
