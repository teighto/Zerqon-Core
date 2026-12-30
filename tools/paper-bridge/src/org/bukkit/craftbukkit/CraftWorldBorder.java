package org.bukkit.craftbukkit;

import com.google.gson.JsonObject;
import io.github.teighto.zerqon.paper.Stubs;
import org.bukkit.Location;
import org.bukkit.World;
import org.bukkit.WorldBorder;

/** The border of a world. */
@SuppressWarnings({"deprecation", "removal"})
public abstract class CraftWorldBorder implements WorldBorder {
    private static final double LARGEST = 59_999_968;
    private final CraftWorld world;
    protected CraftWorldBorder(CraftWorld world) { this.world = world; }

    private double value(String field, double standard) { JsonObject border = world.state().getAsJsonObject("border"); return border != null && border.has(field) ? border.get(field).getAsDouble() : standard; }
    private void set(Object... fields) {
        JsonObject changed = Stubs.fields(fields);
        JsonObject border = world.state().has("border") ? world.state().getAsJsonObject("border").deepCopy() : new JsonObject();
        changed.asMap().forEach(border::add);
        world.overwrite("border", border);
        world.server().bridge().outbox().send("world_border", "dimension", world.dimension(), "fields", changed);
    }
    @Override public World getWorld() { return world; }
    @Override public void reset() { set("x", 0, "z", 0, "size", LARGEST, "damage", 0.2, "buffer", 5, "warning_time", 300, "warning_distance", 5); }
    @Override public double getSize() { return value("size", LARGEST); }
    @Override public void setSize(double size) { set("size", size(size)); }
    @Override public void changeSize(double size, long ticks) { set("size", size(size), "ticks", Math.max(0, ticks)); }
    private static double size(double size) { if (!(size >= 1 && size <= LARGEST)) throw new IllegalArgumentException("size must be between 1.0D and " + LARGEST); return size; }
    @Override public Location getCenter() { return new Location(world, value("x", 0), 0, value("z", 0)); }
    @Override public void setCenter(double x, double z) { set("x", x, "z", z); }
    @Override public void setCenter(Location at) { setCenter(at.getX(), at.getZ()); }
    @Override public double getDamageBuffer() { return value("buffer", 5); }
    @Override public void setDamageBuffer(double blocks) { set("buffer", blocks); }
    @Override public double getDamageAmount() { return value("damage", 0.2); }
    @Override public void setDamageAmount(double amount) { set("damage", amount); }
    @Override public int getWarningTimeTicks() { return (int) value("warning_time", 300); }
    @Override public void setWarningTimeTicks(int ticks) { set("warning_time", ticks); }
    @Override public int getWarningDistance() { return (int) value("warning_distance", 5); }
    @Override public void setWarningDistance(int blocks) { set("warning_distance", blocks); }
    @Override public boolean isInside(Location at) {
        double half = getSize() / 2;
        return at.getWorld() == world && Math.abs(at.getX() - value("x", 0)) < half && Math.abs(at.getZ() - value("z", 0)) < half;
    }
    @Override public double getMaxSize() { return LARGEST; }
    @Override public double getMaxCenterCoordinate() { return LARGEST / 2; }
    protected Object dispatch(String method, Object[] arguments) {
        // The deprecated forms take seconds.
        return switch (method) {
            case "setSize" -> { changeSize(((Number) arguments[0]).doubleValue(), arguments.length == 3 ? ((java.util.concurrent.TimeUnit) arguments[1]).toSeconds((long) arguments[2]) * 20 : (long) arguments[1] * 20); yield null; }
            case "getWarningTime" -> getWarningTimeTicks() / 20;
            case "setWarningTime" -> { setWarningTimeTicks((int) arguments[0] * 20); yield null; }
            default -> throw Stubs.unsupported("WorldBorder." + method);
        };
    }
}
