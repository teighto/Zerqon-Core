package org.bukkit.craftbukkit.entity;

import com.google.gson.JsonNull;
import com.google.gson.JsonObject;
import io.github.teighto.zerqon.paper.ServerView;
import io.github.teighto.zerqon.paper.Stubs;
import java.util.ArrayList;
import java.util.List;
import java.util.Locale;
import java.util.UUID;
import org.bukkit.Location;
import org.bukkit.NamespacedKey;
import org.bukkit.Registry;
import org.bukkit.World;
import org.bukkit.craftbukkit.CraftWorld;
import org.bukkit.craftbukkit.inventory.CraftItemStack;
import org.bukkit.entity.Entity;
import org.bukkit.entity.EntityType;
import org.bukkit.entity.Item;
import org.bukkit.entity.LivingEntity;
import org.bukkit.event.player.PlayerTeleportEvent.TeleportCause;
import org.bukkit.inventory.ItemStack;

/** Any entity but a player. Its interface, such as Zombie or Item, is added when it is made. */
@SuppressWarnings({"deprecation", "removal"})
public abstract class CraftMob extends CraftLivingEntity {
    private final CraftWorld world;
    private final EntityType type;
    private final UUID id;
    private final int number;
    private JsonObject state;

    protected CraftMob(CraftWorld world, EntityType type, UUID id, int number, JsonObject state) { super(world.server()); this.world = world; this.type = type; this.id = id; this.number = number; this.state = state; }

    private static CraftEntity make(CraftWorld world, EntityType type, UUID id, int number, JsonObject state) {
        Class<? extends Entity> kind = type.getEntityClass();
        Class<? extends CraftEntity> base = LivingEntity.class.isAssignableFrom(kind) ? CraftMob.class : CraftThing.class;
        List<Class<?>> interfaces = new ArrayList<>(List.of(kind));
        return Stubs.create(base, interfaces, world, type, id, number, state);
    }
    /** An entity from the server's list, or null if this API version does not know it. */
    public static Entity of(CraftWorld world, JsonObject data) {
        EntityType type = Registry.ENTITY_TYPE.get(NamespacedKey.fromString(data.get("type").getAsString()));
        return type == null || type.getEntityClass() == null ? null : make(world, type, UUID.fromString(data.get("uuid").getAsString()), data.get("id").getAsInt(), data);
    }
    private static JsonObject at(Location at) { JsonObject state = new JsonObject(); state.addProperty("x", at.getX()); state.addProperty("y", at.getY()); state.addProperty("z", at.getZ()); state.addProperty("yaw", at.getYaw()); state.addProperty("pitch", at.getPitch()); return state; }
    /** An entity the server creates after this callback. It has no number yet, so later changes to it cannot be sent. */
    public static Entity pending(CraftWorld world, Location at, EntityType type) { return make(world, type, UUID.randomUUID(), -1, at(at)); }
    public static Item dropped(CraftWorld world, Location at, ItemStack item) {
        JsonObject state = at(at);
        state.add("item", CraftItemStack.json(item));
        return (Item) make(world, EntityType.ITEM, UUID.randomUUID(), -1, state);
    }

    static ServerView.Position position(JsonObject state) { return new ServerView.Position(state.get("x").getAsDouble(), state.get("y").getAsDouble(), state.get("z").getAsDouble(), state.has("yaw") ? state.get("yaw").getAsFloat() : 0, state.has("pitch") ? state.get("pitch").getAsFloat() : 0); }
    static JsonObject changed(JsonObject state, String field, Object value) {
        JsonObject next = state.deepCopy();
        switch (value) { case null -> next.add(field, JsonNull.INSTANCE); case Number number -> next.addProperty(field, number); case Boolean flag -> next.addProperty(field, flag); default -> next.addProperty(field, value.toString()); }
        return next;
    }
    static JsonObject update(CraftEntity entity, JsonObject state, String field, Object value) {
        JsonObject next = changed(state, field, value), only = new JsonObject();
        only.add(field, next.get(field));
        if (entity.getEntityId() >= 0) entity.bridge().outbox().send("update_entity", "entity", entity.getEntityId(), "fields", only);
        return next;
    }
    static JsonObject move(CraftEntity entity, JsonObject state, Location to) {
        if (entity.getEntityId() >= 0) entity.bridge().outbox().send("teleport_entity", "entity", entity.getEntityId(), "dimension", (to.getWorld() == null ? entity.getWorld() : to.getWorld()).getKey().toString(), "x", to.getX(), "y", to.getY(), "z", to.getZ(), "yaw", to.getYaw(), "pitch", to.getPitch());
        JsonObject next = state.deepCopy();
        at(to).asMap().forEach(next::add);
        return next;
    }

    @Override protected ServerView.Position position() { return position(state); }
    @Override protected JsonObject state() { return state; }
    @Override protected void change(String field, Object value) { state = update(this, state, field, value); }
    @Override public boolean teleport(Location location, TeleportCause cause) { state = move(this, state, location); return true; }
    @Override public UUID getUniqueId() { return id; }
    @Override public int getEntityId() { return number; }
    @Override public EntityType getType() { return type; }
    @Override public World getWorld() { return world; }
    @Override public boolean isValid() { return !isDead(); }

    protected Object dispatch(String method, Object[] arguments) {
        return switch (method) {
            case "isBaby" -> number("age", 0) < 0 || flag("baby");
            case "isAdult" -> number("age", 0) >= 0 && !flag("baby");
            case "getAge" -> (int) number("age", 0);
            case "setAge" -> { change("age", arguments[0]); yield null; }
            case "setBaby" -> { change("age", arguments.length == 0 || (boolean) arguments[0] ? -24_000 : 0); yield null; }
            case "setAdult" -> { change("age", 0); yield null; }
            case "getColor" -> { String color = text("color"); yield color == null ? null : org.bukkit.DyeColor.valueOf(color.toUpperCase(Locale.ROOT)); }
            case "isSheared", "isTamed", "isSaddled", "isSitting", "isPowered", "isAggressive", "isLeftHanded" -> flag(method.substring(2).toLowerCase(Locale.ROOT));
            case "getSize" -> (int) number("size", 1);
            case "getTarget", "getOwner", "getOwnerUniqueId" -> null;
            case "isAware" -> true;
            default -> throw Stubs.unsupported(type + " entity method " + method);
        };
    }
}
