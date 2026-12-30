package org.bukkit.craftbukkit.block;

import com.google.gson.JsonArray;
import com.google.gson.JsonElement;
import com.google.gson.JsonObject;
import io.github.teighto.zerqon.paper.Stubs;
import java.util.Collection;
import java.util.List;
import java.util.Map;
import org.bukkit.Chunk;
import org.bukkit.Location;
import org.bukkit.Material;
import org.bukkit.World;
import org.bukkit.block.*;
import org.bukkit.block.data.BlockData;
import org.bukkit.block.data.type.Chest;
import org.bukkit.craftbukkit.CraftWorld;
import org.bukkit.craftbukkit.inventory.CraftInventoryBlock;
import org.bukkit.craftbukkit.persistence.CraftPersistentDataContainer;
import org.bukkit.entity.Entity;
import org.bukkit.inventory.ItemStack;
import org.bukkit.material.MaterialData;
import org.bukkit.metadata.MetadataValue;
import org.bukkit.plugin.Plugin;

/** A snapshot of a block. Containers and signs add their interface at runtime. */
@SuppressWarnings({"deprecation", "removal"})
public abstract class CraftBlockState implements BlockState {
    private static final Map<String, Class<?>> KINDS = Map.ofEntries(Map.entry("chest", org.bukkit.block.Chest.class), Map.entry("trapped_chest", org.bukkit.block.Chest.class), Map.entry("barrel", Barrel.class),
            Map.entry("furnace", Furnace.class), Map.entry("blast_furnace", BlastFurnace.class), Map.entry("smoker", Smoker.class), Map.entry("hopper", Hopper.class), Map.entry("dispenser", Dispenser.class),
            Map.entry("dropper", Dropper.class), Map.entry("brewing_stand", BrewingStand.class), Map.entry("beacon", Beacon.class), Map.entry("spawner", CreatureSpawner.class), Map.entry("lectern", Lectern.class),
            Map.entry("jukebox", Jukebox.class), Map.entry("ender_chest", EnderChest.class), Map.entry("enchanting_table", EnchantingTable.class));
    private final Block block;
    private BlockData data;
    private Side front;
    private Side back;
    private CraftPersistentDataContainer container;

    protected CraftBlockState(Block block, BlockData data) { this.block = block; this.data = data; }
    static BlockState of(Block block, BlockData data) {
        String name = data.getMaterial().getKey().getKey();
        Class<?> kind = name.endsWith("_hanging_sign") ? HangingSign.class : name.endsWith("_sign") ? Sign.class : name.endsWith("shulker_box") ? ShulkerBox.class
                : name.endsWith("_head") || name.endsWith("_skull") ? Skull.class : name.endsWith("_banner") ? Banner.class : KINDS.get(name);
        return kind == null ? Stubs.create(CraftBlockState.class, block, data) : Stubs.create(CraftBlockState.class, List.of(kind), block, data);
    }

    @Override public Block getBlock() { return block; }
    @Override public BlockData getBlockData() { return data.clone(); }
    @Override public void setBlockData(BlockData value) { data = value.clone(); }
    @Override public Material getType() { return data.getMaterial(); }
    @Override public void setType(Material type) { if (type != getType()) data = type.createBlockData(); }
    @Override public MaterialData getData() { return org.bukkit.Bukkit.getUnsafe().toLegacy(getType()).getNewData((byte) 0); }
    @Override public void setData(MaterialData value) { data = org.bukkit.Bukkit.getUnsafe().fromLegacy(value.getItemType(), value.getData()); }
    @Override public byte getRawData() { return 0; }
    @Override public void setRawData(byte value) {}
    @Override public World getWorld() { return block.getWorld(); }
    @Override public int getX() { return block.getX(); }
    @Override public int getY() { return block.getY(); }
    @Override public int getZ() { return block.getZ(); }
    @Override public Location getLocation() { return block.getLocation(); }
    @Override public Location getLocation(Location target) { return block.getLocation(target); }
    @Override public Chunk getChunk() { return block.getChunk(); }
    @Override public byte getLightLevel() { return block.getLightLevel(); }
    @Override public boolean isPlaced() { return true; }
    @Override public boolean isCollidable() { return getType().isCollidable(); }
    @Override public boolean isSuffocating() { return getType().isOccluding(); }
    @Override public Collection<ItemStack> getDrops(ItemStack tool, Entity entity) { return block.getDrops(tool, entity); }
    @Override public BlockState copy() { return of(block, getBlockData()); }
    @Override public BlockState copy(Location at) { return of(at.getBlock(), getBlockData()); }
    @Override public boolean update() { return update(false); }
    @Override public boolean update(boolean force) { return update(force, true); }
    @Override public boolean update(boolean force, boolean physics) {
        if (block.getType() != getType() && !force) return false;
        if (!block.getBlockData().equals(data)) block.setBlockData(data, physics);
        if (front != null) {
            CraftWorld world = (CraftWorld) getWorld();
            world.server().bridge().outbox().send("set_sign", "dimension", world.dimension(), "x", getX(), "y", getY(), "z", getZ(), "front", front.json(), "back", back.json(), "waxed", waxed);
        }
        return true;
    }
    @Override public void setMetadata(String key, MetadataValue value) { block.setMetadata(key, value); }
    @Override public List<MetadataValue> getMetadata(String key) { return block.getMetadata(key); }
    @Override public boolean hasMetadata(String key) { return block.hasMetadata(key); }
    @Override public void removeMetadata(String key, Plugin plugin) { block.removeMetadata(key, plugin); }

    private boolean waxed;
    private Side side(org.bukkit.block.sign.Side side) {
        if (front == null) {
            CraftWorld world = (CraftWorld) getWorld();
            JsonObject query = new JsonObject();
            query.addProperty("query", "sign"); query.addProperty("dimension", world.dimension()); query.addProperty("x", getX()); query.addProperty("y", getY()); query.addProperty("z", getZ());
            JsonObject answer = world.server().bridge().view().ask(query);
            front = Stubs.create(Side.class, answer.getAsJsonObject("front"));
            back = Stubs.create(Side.class, answer.getAsJsonObject("back"));
            waxed = answer.has("waxed") && answer.get("waxed").getAsBoolean();
        }
        return side == org.bukkit.block.sign.Side.BACK ? back : front;
    }
    private CraftInventoryBlock inventory;
    private CraftInventoryBlock inventory() { if (inventory == null) inventory = CraftInventoryBlock.of((CraftWorld) getWorld(), block, this instanceof org.bukkit.inventory.InventoryHolder holder ? holder : null); return inventory; }
    protected Object dispatch(String method, Object[] arguments) {
        if (this instanceof Sign) switch (method) {
            case "getSide": return side((org.bukkit.block.sign.Side) arguments[0]);
            case "getTargetSide": return side(org.bukkit.block.sign.Side.FRONT);
            case "isWaxed": side(org.bukkit.block.sign.Side.FRONT); return waxed;
            case "setWaxed": side(org.bukkit.block.sign.Side.FRONT); waxed = (boolean) arguments[0]; return null;
            case "isEditable": side(org.bukkit.block.sign.Side.FRONT); return !waxed;
            case "setEditable": side(org.bukkit.block.sign.Side.FRONT); waxed = !(boolean) arguments[0]; return null;
            case "getAllowedEditor", "getAllowedEditorUniqueId": return null;
            case "setAllowedEditorUniqueId": return null;
            default: {
                // The methods without a side mean the front.
                Side front = side(org.bukkit.block.sign.Side.FRONT);
                switch (method) {
                    case "getLines": return front.getLines();
                    case "getLine": return front.getLine((int) arguments[0]);
                    case "setLine": front.setLine((int) arguments[0], (String) arguments[1]); return null;
                    case "lines": return front.lines();
                    case "line": if (arguments.length == 1) return front.line((int) arguments[0]); front.line((int) arguments[0], (net.kyori.adventure.text.Component) arguments[1]); return null;
                    case "getColor": return front.getColor();
                    case "setColor": front.setColor((org.bukkit.DyeColor) arguments[0]); return null;
                    case "isGlowingText": return front.isGlowingText();
                    case "setGlowingText": front.setGlowingText((boolean) arguments[0]); return null;
                    default: break;
                }
            }
        }
        return switch (method) {
            case "getPersistentDataContainer" -> { if (container == null) container = new CraftPersistentDataContainer(); yield container; }
            case "isSnapshot" -> false;
            case "getInventory", "getSnapshotInventory", "getBlockInventory" -> inventory();
            case "customName" -> null;
            case "getCustomName", "getLock" -> null;
            case "isLocked", "hasLootTable" -> false;
            case "getLootTable" -> null;
            case "isOpen" -> getBlockData() instanceof org.bukkit.block.data.Openable open && open.isOpen();
            case "getBaseColor" -> org.bukkit.DyeColor.valueOf(getType().name().replace("_WALL_BANNER", "").replace("_BANNER", ""));
            case "getPatterns" -> List.of();
            default -> throw Stubs.unsupported(getType() + " block state method " + method);
        };
    }
    @Override public boolean equals(Object value) { return value instanceof BlockState other && other.getLocation().equals(getLocation()) && other.getBlockData().equals(data); }
    @Override public int hashCode() { return 31 * getLocation().hashCode() + data.hashCode(); }
    @Override public String toString() { return "CraftBlockState{" + data.getAsString() + " at " + getX() + ", " + getY() + ", " + getZ() + "}"; }
    static boolean isDouble(BlockData data) { return data instanceof Chest chest && chest.getType() != Chest.Type.SINGLE; }

    /** One face of a sign. */
    public abstract static class Side implements org.bukkit.block.sign.SignSide {
        private static final net.kyori.adventure.text.serializer.gson.GsonComponentSerializer JSON = net.kyori.adventure.text.serializer.gson.GsonComponentSerializer.gson();
        private static final net.kyori.adventure.text.serializer.legacy.LegacyComponentSerializer LEGACY = net.kyori.adventure.text.serializer.legacy.LegacyComponentSerializer.legacySection();
        private final net.kyori.adventure.text.Component[] lines = new net.kyori.adventure.text.Component[4];
        private org.bukkit.DyeColor color = org.bukkit.DyeColor.BLACK;
        private boolean glowing;
        protected Side(JsonObject value) {
            JsonArray stored = value == null ? new JsonArray() : value.getAsJsonArray("lines");
            for (int index = 0; index < 4; index++) { JsonElement line = index < stored.size() ? stored.get(index) : null; lines[index] = line == null ? net.kyori.adventure.text.Component.empty() : JSON.deserializeFromTree(line); }
            if (value != null && value.has("color")) color = org.bukkit.DyeColor.valueOf(value.get("color").getAsString().toUpperCase(java.util.Locale.ROOT));
            glowing = value != null && value.has("glowing") && value.get("glowing").getAsBoolean();
        }
        JsonObject json() {
            JsonObject value = new JsonObject();
            JsonArray stored = new JsonArray();
            for (net.kyori.adventure.text.Component line : lines) stored.add(JSON.serializeToTree(line));
            value.add("lines", stored); value.addProperty("color", color.name().toLowerCase(java.util.Locale.ROOT)); value.addProperty("glowing", glowing);
            return value;
        }
        @Override public List<net.kyori.adventure.text.Component> lines() { return java.util.Arrays.asList(lines); }
        @Override public net.kyori.adventure.text.Component line(int index) { return lines[index]; }
        @Override public void line(int index, net.kyori.adventure.text.Component text) { lines[index] = text; }
        @Override public String[] getLines() { String[] result = new String[4]; for (int index = 0; index < 4; index++) result[index] = getLine(index); return result; }
        @Override public String getLine(int index) { return LEGACY.serialize(lines[index]); }
        @Override public void setLine(int index, String text) { lines[index] = text == null ? net.kyori.adventure.text.Component.empty() : LEGACY.deserialize(text); }
        @Override public boolean isGlowingText() { return glowing; }
        @Override public void setGlowingText(boolean value) { glowing = value; }
        @Override public org.bukkit.DyeColor getColor() { return color; }
        @Override public void setColor(org.bukkit.DyeColor value) { color = value; }
    }
}
