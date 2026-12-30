package org.bukkit.craftbukkit.entity;

import com.google.gson.JsonObject;
import io.github.teighto.zerqon.paper.PaperBridge;
import io.github.teighto.zerqon.paper.ServerView;
import io.github.teighto.zerqon.paper.Stubs;
import io.papermc.paper.entity.LookAnchor;
import io.papermc.paper.entity.TeleportFlag;
import io.papermc.paper.threadedregions.scheduler.EntityScheduler;
import java.util.List;
import java.util.Objects;
import java.util.Set;
import java.util.UUID;
import java.util.concurrent.CompletableFuture;
import net.kyori.adventure.text.Component;
import net.kyori.adventure.text.serializer.legacy.LegacyComponentSerializer;
import org.bukkit.Location;
import org.bukkit.World;
import org.bukkit.block.BlockFace;
import org.bukkit.craftbukkit.CraftServer;
import org.bukkit.craftbukkit.persistence.CraftPersistentDataContainer;
import org.bukkit.entity.Entity;
import org.bukkit.event.entity.EntityDamageEvent;
import org.bukkit.event.player.PlayerTeleportEvent.TeleportCause;
import org.bukkit.metadata.MetadataValue;
import org.bukkit.permissions.PermissibleBase;
import org.bukkit.permissions.Permission;
import org.bukkit.permissions.PermissionAttachment;
import org.bukkit.permissions.PermissionAttachmentInfo;
import org.bukkit.plugin.Plugin;
import org.bukkit.util.BoundingBox;
import org.bukkit.util.Vector;

/** What all entities share. Subclasses provide the position and a bag of server-side values. */
@SuppressWarnings({"deprecation", "removal"})
public abstract class CraftEntity implements Entity {
    protected static final LegacyComponentSerializer LEGACY = LegacyComponentSerializer.legacySection();
    protected final CraftServer server;
    private final EntityMetadata metadata = new EntityMetadata();
    private final CraftPersistentDataContainer data = new CraftPersistentDataContainer();
    private PermissibleBase permissions;
    private EntityDamageEvent damage;
    private EntityScheduler scheduler;

    protected CraftEntity(CraftServer server) { this.server = server; }

    protected abstract ServerView.Position position();
    /** Values such as health, from the server. Any thread; other threads get the last known ones. */
    protected abstract JsonObject state();
    /** Queues a change and shows it at once to later reads. */
    protected abstract void change(String field, Object value);

    protected final PaperBridge bridge() { return server.bridge(); }
    protected final double number(String field, double fallback) { JsonObject state = state(); return state.has(field) && !state.get(field).isJsonNull() ? state.get(field).getAsDouble() : fallback; }
    protected final boolean flag(String field) { JsonObject state = state(); return state.has(field) && state.get(field).getAsBoolean(); }
    protected final String text(String field) { JsonObject state = state(); return state.has(field) && !state.get(field).isJsonNull() ? state.get(field).getAsString() : null; }

    @Override public CraftServer getServer() { return server; }
    @Override public Location getLocation() { ServerView.Position at = position(); return new Location(getWorld(), at.x(), at.y(), at.z(), at.yaw(), at.pitch()); }
    @Override public Location getLocation(Location target) {
        if (target == null) return null;
        ServerView.Position at = position();
        target.setWorld(getWorld()); target.setX(at.x()); target.setY(at.y()); target.setZ(at.z()); target.setYaw(at.yaw()); target.setPitch(at.pitch());
        return target;
    }
    @Override public double getX() { return position().x(); }
    @Override public double getY() { return position().y(); }
    @Override public double getZ() { return position().z(); }
    @Override public float getYaw() { return position().yaw(); }
    @Override public float getPitch() { return position().pitch(); }
    @Override public double getHeight() { return number("height", 1.8); }
    @Override public double getWidth() { return number("width", 0.6); }
    @Override public BoundingBox getBoundingBox() {
        ServerView.Position at = position();
        double half = getWidth() / 2;
        return new BoundingBox(at.x() - half, at.y(), at.z() - half, at.x() + half, at.y() + getHeight(), at.z() + half);
    }
    @Override public Vector getVelocity() { return new Vector(number("motion_x", 0), number("motion_y", 0), number("motion_z", 0)); }
    @Override public void setVelocity(Vector velocity) {
        Objects.requireNonNull(velocity, "velocity");
        velocity.checkFinite();
        bridge().outbox().send("set_velocity", "entity", getEntityId(), "x", velocity.getX(), "y", velocity.getY(), "z", velocity.getZ());
    }
    @Override public boolean isOnGround() { return flag("on_ground"); }
    @Override public boolean isInWater() { return getLocation().getBlock().getType() == org.bukkit.Material.WATER; }
    @Override public boolean isInLava() { return getLocation().getBlock().getType() == org.bukkit.Material.LAVA; }
    @Override public boolean isUnderWater() { return getLocation().add(0, getHeight() * 0.85, 0).getBlock().getType() == org.bukkit.Material.WATER; }
    @Override public boolean isInRain() { return getWorld().hasStorm() && getWorld().getHighestBlockYAt(getLocation()) < getY(); }
    @Override public boolean isInPowderedSnow() { return getLocation().getBlock().getType() == org.bukkit.Material.POWDER_SNOW; }
    @Override public BlockFace getFacing() { return List.of(BlockFace.SOUTH, BlockFace.WEST, BlockFace.NORTH, BlockFace.EAST).get(Math.floorMod(Math.round(getYaw() / 90), 4)); }

    @Override public boolean teleport(Location location) { return teleport(location, TeleportCause.PLUGIN); }
    @Override public boolean teleport(Location location, TeleportCause cause, TeleportFlag... flags) { return teleport(location, cause); }
    @Override public boolean teleport(Entity destination) { return teleport(destination.getLocation()); }
    @Override public boolean teleport(Entity destination, TeleportCause cause) { return teleport(destination.getLocation(), cause); }
    @Override public CompletableFuture<Boolean> teleportAsync(Location location, TeleportCause cause, TeleportFlag... flags) { return bridge().onMain(() -> teleport(location, cause)); }
    @Override public void setRotation(float yaw, float pitch) { Location at = getLocation(); at.setYaw(yaw); at.setPitch(pitch); teleport(at); }
    @Override public void lookAt(double x, double y, double z, LookAnchor anchor) {
        Location at = getLocation();
        at.setDirection(new Vector(x - at.getX(), y - at.getY() - (anchor == LookAnchor.EYES ? getHeight() * 0.85 : 0), z - at.getZ()));
        setRotation(at.getYaw(), at.getPitch());
    }
    @Override public List<Entity> getNearbyEntities(double x, double y, double z) {
        return getWorld().getNearbyEntities(getBoundingBox().expand(x, y, z)).stream().filter(entity -> !entity.equals(this)).toList();
    }
    @Override public int getFireTicks() { return (int) number("fire", 0); }
    @Override public void setFireTicks(int ticks) { change("fire", ticks); }
    @Override public int getMaxFireTicks() { return 1; }
    @Override public int getFreezeTicks() { return 0; }
    @Override public int getMaxFreezeTicks() { return 140; }
    @Override public boolean isFrozen() { return false; }
    @Override public boolean isVisualFire() { return getFireTicks() > 0; }
    @Override public float getFallDistance() { return (float) number("fall_distance", 0); }
    @Override public void setFallDistance(float distance) { change("fall_distance", distance); }
    @Override public void remove() { bridge().outbox().send("remove_entity", "entity", getEntityId()); }
    @Override public boolean isDead() { return number("health", 1) <= 0; }
    @Override public boolean isInWorld() { return isValid(); }
    @Override public boolean isTicking() { return isValid(); }
    @Override public boolean isPersistent() { return true; }
    @Override public int getTicksLived() { return Math.max(1, (int) number("age", 1)); }
    @Override public Entity getPassenger() { return null; }
    @Override public List<Entity> getPassengers() { return List.of(); }
    @Override public boolean isEmpty() { return true; }
    @Override public boolean eject() { return false; }
    @Override public Entity getVehicle() { return null; }
    @Override public boolean isInsideVehicle() { return false; }
    @Override public boolean leaveVehicle() { return false; }
    @Override public void setLastDamageCause(EntityDamageEvent event) { damage = event; }
    @Override public EntityDamageEvent getLastDamageCause() { return damage; }
    @Override public boolean isCustomNameVisible() { return flag("name_visible"); }
    @Override public void setCustomNameVisible(boolean value) { change("name_visible", value); }
    @Override public Component customName() { String name = text("custom_name"); return name == null ? null : LEGACY.deserialize(name); }
    @Override public void customName(Component name) { change("custom_name", name == null ? null : LEGACY.serialize(name)); }
    @Override public String getCustomName() { return text("custom_name"); }
    @Override public void setCustomName(String name) { change("custom_name", name); }
    @Override public boolean isGlowing() { return flag("glowing"); }
    @Override public boolean isInvulnerable() { return flag("invulnerable"); }
    @Override public boolean isSilent() { return flag("silent"); }
    @Override public boolean isInvisible() { return flag("invisible"); }
    @Override public boolean hasGravity() { return true; }
    @Override public boolean isVisibleByDefault() { return true; }
    @Override public boolean isSneaking() { return flag("sneaking"); }
    @Override public org.bukkit.entity.Pose getPose() { return isSneaking() ? org.bukkit.entity.Pose.SNEAKING : isDead() ? org.bukkit.entity.Pose.DYING : org.bukkit.entity.Pose.STANDING; }
    @Override public Set<String> getScoreboardTags() { return Set.of(); }
    @Override public Location getOrigin() { return null; }
    @Override public boolean fromMobSpawner() { return false; }
    @Override public int getPortalCooldown() { return 0; }
    @Override public String getScoreboardEntryName() { return getUniqueId().toString(); }
    @Override public Component teamDisplayName() { return name(); }
    @Override public Component name() { Component custom = customName(); return custom != null ? custom : Component.text(getName()); }
    @Override public String getName() { String custom = getCustomName(); return custom != null ? custom : getType().getName() == null ? getType().name() : getType().getName(); }
    @Override public CraftPersistentDataContainer getPersistentDataContainer() { return data; }
    @Override public Entity.Spigot spigot() { return new Entity.Spigot(); }
    @Override public synchronized EntityScheduler getScheduler() {
        if (scheduler == null) scheduler = bridge().entityScheduler(this);
        return scheduler;
    }

    @Override public void setMetadata(String key, MetadataValue value) { metadata.set(key, value); }
    @Override public List<MetadataValue> getMetadata(String key) { return metadata.get(key); }
    @Override public boolean hasMetadata(String key) { return !metadata.get(key).isEmpty(); }
    @Override public void removeMetadata(String key, Plugin plugin) { metadata.remove(key, plugin); }

    @Override public void sendMessage(String message) {}
    @Override public void sendMessage(String... messages) {}
    @Override public void sendMessage(UUID sender, String message) { sendMessage(message); }
    @Override public void sendMessage(UUID sender, String... messages) { sendMessage(messages); }

    protected PermissibleBase permissible() { if (permissions == null) permissions = new PermissibleBase(this); return permissions; }
    @Override public boolean isOp() { return false; }
    @Override public void setOp(boolean value) {}
    @Override public boolean isPermissionSet(String name) { return permissible().isPermissionSet(name); }
    @Override public boolean isPermissionSet(Permission permission) { return permissible().isPermissionSet(permission); }
    @Override public boolean hasPermission(String name) { return permissible().hasPermission(name); }
    @Override public boolean hasPermission(Permission permission) { return permissible().hasPermission(permission); }
    @Override public PermissionAttachment addAttachment(Plugin plugin, String name, boolean value) { return permissible().addAttachment(plugin, name, value); }
    @Override public PermissionAttachment addAttachment(Plugin plugin) { return permissible().addAttachment(plugin); }
    @Override public PermissionAttachment addAttachment(Plugin plugin, String name, boolean value, int ticks) { return permissible().addAttachment(plugin, name, value, ticks); }
    @Override public PermissionAttachment addAttachment(Plugin plugin, int ticks) { return permissible().addAttachment(plugin, ticks); }
    @Override public void removeAttachment(PermissionAttachment attachment) { permissible().removeAttachment(attachment); }
    @Override public void recalculatePermissions() { permissible().recalculatePermissions(); }
    @Override public Set<PermissionAttachmentInfo> getEffectivePermissions() { return permissible().getEffectivePermissions(); }

    @Override public org.bukkit.block.PistonMoveReaction getPistonMoveReaction() { return org.bukkit.block.PistonMoveReaction.MOVE; }
    // Riding is not on this server yet. False is Bukkit's own answer when a rider does not fit.
    @Override public boolean addPassenger(org.bukkit.entity.Entity passenger) { return false; }
    @Override public boolean setPassenger(org.bukkit.entity.Entity passenger) { return false; }
    @Override public void setFreezeTicks(int ticks) { change("freeze", ticks); }
    @Override public void playEffect(org.bukkit.EntityEffect effect) { bridge().outbox().send("entity_effect", "entity", getEntityId(), "effect", effect.name().toLowerCase(java.util.Locale.ROOT)); }
    @Override public boolean equals(Object value) { return value instanceof Entity other && other.getUniqueId().equals(getUniqueId()); }
    @Override public int hashCode() { return 203 + getUniqueId().hashCode(); }
    @Override public String toString() { return getClass().getSuperclass().getSimpleName() + "{name=" + getName() + ", uuid=" + getUniqueId() + "}"; }
    protected final World world(UUID id) {
        World world = server.getWorld(id);
        if (world == null) throw new IllegalStateException("The entity's world is unavailable");
        return world;
    }

    private static final class EntityMetadata {
        private final java.util.Map<String, java.util.Map<Plugin, MetadataValue>> values = new java.util.HashMap<>();
        synchronized void set(String key, MetadataValue value) { values.computeIfAbsent(key, ignored -> new java.util.LinkedHashMap<>()).put(value.getOwningPlugin(), value); }
        synchronized List<MetadataValue> get(String key) { return values.containsKey(key) ? List.copyOf(values.get(key).values()) : List.of(); }
        synchronized void remove(String key, Plugin plugin) { if (values.containsKey(key)) values.get(key).remove(plugin); }
    }
    protected static UnsupportedOperationException unsupported(String member) { return Stubs.unsupported(member); }
}
