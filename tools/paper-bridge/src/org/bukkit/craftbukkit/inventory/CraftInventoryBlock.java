package org.bukkit.craftbukkit.inventory;

import com.google.gson.JsonArray;
import com.google.gson.JsonElement;
import com.google.gson.JsonNull;
import com.google.gson.JsonObject;
import org.bukkit.Location;
import org.bukkit.block.Block;
import org.bukkit.craftbukkit.CraftWorld;
import org.bukkit.event.inventory.InventoryType;
import org.bukkit.inventory.InventoryHolder;

/** The items inside a placed container. Changed slots go back to the server after the callback. */
public final class CraftInventoryBlock extends CraftInventory {
    private final CraftWorld world;
    private final Block block;
    private JsonElement[] sent;

    private CraftInventoryBlock(CraftWorld world, Block block, InventoryHolder holder, InventoryType type, JsonArray items) {
        super(holder, type, items.size(), type.defaultTitle());
        this.world = world; this.block = block;
        sent = new JsonElement[items.size()];
        for (int slot = 0; slot < sent.length; slot++) { slots[slot] = CraftItemStack.read(items.get(slot)); sent[slot] = CraftItemStack.json(slots[slot]); }
        world.server().bridge().watch(this::flush);
    }
    public static CraftInventoryBlock of(CraftWorld world, Block block, InventoryHolder holder) {
        JsonObject query = new JsonObject();
        query.addProperty("query", "container"); query.addProperty("dimension", world.dimension());
        query.addProperty("x", block.getX()); query.addProperty("y", block.getY()); query.addProperty("z", block.getZ());
        String name = block.getType().getKey().getKey();
        InventoryType type = switch (name) {
            case "furnace" -> InventoryType.FURNACE; case "blast_furnace" -> InventoryType.BLAST_FURNACE; case "smoker" -> InventoryType.SMOKER; case "hopper" -> InventoryType.HOPPER;
            case "dispenser" -> InventoryType.DISPENSER; case "dropper" -> InventoryType.DROPPER; case "brewing_stand" -> InventoryType.BREWING; case "barrel" -> InventoryType.BARREL;
            default -> name.endsWith("shulker_box") ? InventoryType.SHULKER_BOX : InventoryType.CHEST;
        };
        return new CraftInventoryBlock(world, block, holder, type, world.server().bridge().view().ask(query).getAsJsonArray("items"));
    }
    private void flush() {
        for (int slot = 0; slot < sent.length; slot++) {
            JsonElement now = CraftItemStack.json(slots[slot]);
            if (now.equals(sent[slot])) continue;
            world.server().bridge().outbox().send("set_container_slot", "dimension", world.dimension(), "x", block.getX(), "y", block.getY(), "z", block.getZ(), "slot", slot, "item", now);
            sent[slot] = now;
        }
    }
    @Override public Location getLocation() { return block.getLocation(); }
    static JsonElement nothing() { return JsonNull.INSTANCE; }
}
