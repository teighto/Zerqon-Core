package org.bukkit.craftbukkit.entity;

import com.google.gson.JsonObject;
import io.github.teighto.zerqon.paper.ServerView;
import io.github.teighto.zerqon.paper.Stubs;
import java.util.UUID;
import org.bukkit.Location;
import org.bukkit.World;
import org.bukkit.craftbukkit.CraftWorld;
import org.bukkit.craftbukkit.inventory.CraftItemStack;
import org.bukkit.entity.EntityType;
import org.bukkit.event.player.PlayerTeleportEvent.TeleportCause;
import org.bukkit.inventory.ItemStack;

/** An entity that is not alive: a dropped item, an arrow, lit TNT. */
@SuppressWarnings({"deprecation", "removal"})
public abstract class CraftThing extends CraftEntity {
    private final CraftWorld world;
    private final EntityType type;
    private final UUID id;
    private final int number;
    private JsonObject state;

    protected CraftThing(CraftWorld world, EntityType type, UUID id, int number, JsonObject state) { super(world.server()); this.world = world; this.type = type; this.id = id; this.number = number; this.state = state; }
    @Override protected ServerView.Position position() { return CraftMob.position(state); }
    @Override protected JsonObject state() { return state; }
    @Override protected void change(String field, Object value) { state = CraftMob.update(this, state, field, value); }
    @Override public boolean teleport(Location location, TeleportCause cause) { state = CraftMob.move(this, state, location); return true; }
    @Override public UUID getUniqueId() { return id; }
    @Override public int getEntityId() { return number; }
    @Override public EntityType getType() { return type; }
    @Override public World getWorld() { return world; }
    @Override public boolean isValid() { return true; }

    protected Object dispatch(String method, Object[] arguments) {
        return switch (method) {
            case "getItemStack", "getItem" -> { CraftItemStack item = state.has("item") ? CraftItemStack.read(state.get("item")) : null; yield item == null ? ItemStack.empty() : item; }
            case "setItemStack" -> { JsonObject next = state.deepCopy(); next.add("item", CraftItemStack.json((ItemStack) arguments[0])); state = next; if (number >= 0) bridge().outbox().send("set_item_entity", "entity", number, "item", next.get("item")); yield null; }
            case "getPickupDelay" -> (int) number("pickup_delay", 10);
            case "setPickupDelay" -> { change("pickup_delay", arguments[0]); yield null; }
            case "getFuseTicks" -> (int) number("fuse", 80);
            case "canMobPickup", "canPlayerPickup", "willAge" -> true;
            case "isUnlimitedLifetime" -> false;
            case "getOwner", "getThrower", "getShooter", "getSource" -> null;
            default -> throw Stubs.unsupported(type + " entity method " + method);
        };
    }
}
