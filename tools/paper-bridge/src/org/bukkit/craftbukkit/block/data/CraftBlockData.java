package org.bukkit.craftbukkit.block.data;

import io.github.teighto.zerqon.paper.GameData;
import io.github.teighto.zerqon.paper.Stubs;
import java.util.ArrayList;
import java.util.Collections;
import java.util.LinkedHashMap;
import java.util.LinkedHashSet;
import java.util.List;
import java.util.Locale;
import java.util.Map;
import java.util.Set;
import org.bukkit.Axis;
import org.bukkit.Location;
import org.bukkit.Material;
import org.bukkit.block.Block;
import org.bukkit.block.BlockFace;
import org.bukkit.block.data.BlockData;
import org.bukkit.block.structure.Mirror;
import org.bukkit.block.structure.StructureRotation;

/**
 * A block state. Typed access such as {@code Openable.isOpen()} is answered from the state's
 * property with the matching name, so every block kind works without its own class.
 */
public abstract class CraftBlockData implements BlockData {
    private static final BlockFace[] TURN = {BlockFace.SOUTH, BlockFace.SOUTH_SOUTH_WEST, BlockFace.SOUTH_WEST, BlockFace.WEST_SOUTH_WEST, BlockFace.WEST,
            BlockFace.WEST_NORTH_WEST, BlockFace.NORTH_WEST, BlockFace.NORTH_NORTH_WEST, BlockFace.NORTH, BlockFace.NORTH_NORTH_EAST, BlockFace.NORTH_EAST,
            BlockFace.EAST_NORTH_EAST, BlockFace.EAST, BlockFace.EAST_SOUTH_EAST, BlockFace.SOUTH_EAST, BlockFace.SOUTH_SOUTH_EAST};
    private final String block;
    private final Material material;
    private Map<String, String> properties;
    /** Properties the caller wrote down. {@code merge} and {@code matches} only look at these. */
    private final Set<String> explicit;

    protected CraftBlockData(String block, Material material, Map<String, String> properties, Set<String> explicit) {
        this.block = block; this.material = material; this.properties = new LinkedHashMap<>(properties); this.explicit = explicit;
    }

    /** The Bukkit interface for this block, such as {@code Stairs}. */
    public static Class<?> type(Material material) {
        return material != null && BlockData.class.isAssignableFrom(material.data) ? material.data : BlockData.class;
    }
    private static CraftBlockData create(String block, Map<String, String> properties, Set<String> explicit) {
        Material material = Material.matchMaterial("minecraft:" + block);
        if (material == null) throw new IllegalArgumentException("Unknown block: minecraft:" + block);
        Class<?> type = type(material);
        return Stubs.create(CraftBlockData.class, type == BlockData.class ? List.of() : List.of(type), block, material, properties, explicit);
    }
    private static GameData.Block definition(String block) {
        GameData.Block definition = GameData.get().blocks().get(block);
        if (definition == null) throw new IllegalArgumentException("Unknown block: minecraft:" + block);
        return definition;
    }
    public static CraftBlockData of(String block) { return create(block, definition(block).defaults(), Set.of()); }

    /** Reads {@code minecraft:oak_log[axis=x]}. With a material the text may be just the bracket part. */
    public static CraftBlockData parse(Material material, String text) {
        String value = text == null ? "" : text.strip();
        if (material != null) {
            if (value.isEmpty()) return of(material.getKey().getKey());
            if (value.startsWith("[")) value = material.getKey() + value;
        }
        int bracket = value.indexOf('[');
        String name = (bracket < 0 ? value : value.substring(0, bracket)).toLowerCase(Locale.ROOT);
        if (name.startsWith("minecraft:")) name = name.substring(10);
        GameData.Block definition = definition(name);
        Map<String, String> properties = new LinkedHashMap<>(definition.defaults());
        Set<String> explicit = new LinkedHashSet<>();
        if (bracket >= 0) {
            if (!value.endsWith("]")) throw new IllegalArgumentException("Could not parse data: " + text);
            for (String pair : value.substring(bracket + 1, value.length() - 1).split(",")) {
                if (pair.isBlank()) continue;
                String[] parts = pair.split("=", 2);
                String property = parts[0].strip();
                List<String> allowed = definition.values().get(property);
                if (allowed == null || parts.length != 2 || !allowed.contains(parts[1].strip())) throw new IllegalArgumentException("Could not parse data: " + text);
                properties.put(property, parts[1].strip());
                explicit.add(property);
            }
        }
        return create(name, properties, explicit);
    }

    public static List<CraftBlockData> states(String block) {
        List<Map<String, String>> states = new ArrayList<>(List.of(Map.of()));
        for (var property : definition(block).values().entrySet()) {
            List<Map<String, String>> next = new ArrayList<>();
            for (Map<String, String> state : states) for (String value : property.getValue()) {
                Map<String, String> extended = new LinkedHashMap<>(state);
                extended.put(property.getKey(), value);
                next.add(extended);
            }
            states = next;
        }
        return states.stream().map(state -> create(block, state, Set.of())).toList();
    }

    @Override public Material getMaterial() { return material; }
    @Override public Material getPlacementMaterial() {
        String plain = block.replace("wall_", "");
        Material item = Material.matchMaterial("minecraft:" + plain);
        return material.isItem() ? material : item != null && item.isItem() ? item : Material.AIR;
    }
    @Override public String getAsString() { return text(properties, null); }
    @Override public String getAsString(boolean hideUnspecified) { return text(properties, hideUnspecified ? explicit : null); }
    private String text(Map<String, String> values, Set<String> only) {
        List<String> parts = new ArrayList<>();
        values.forEach((name, value) -> { if (only == null || only.contains(name)) parts.add(name + "=" + value); });
        return "minecraft:" + block + (parts.isEmpty() ? "" : "[" + String.join(",", parts) + "]");
    }
    @Override public BlockData merge(BlockData data) {
        CraftBlockData other = (CraftBlockData) data;
        if (other.material != material) throw new IllegalArgumentException("Cannot merge " + other.material + " into " + material);
        Map<String, String> merged = new LinkedHashMap<>(properties);
        for (String name : other.explicit) merged.put(name, other.properties.get(name));
        return create(block, merged, explicit);
    }
    @Override public boolean matches(BlockData data) {
        if (!(data instanceof CraftBlockData other) || other.material != material) return false;
        return other.explicit.isEmpty() ? other.properties.equals(properties) : other.explicit.stream().allMatch(name -> other.properties.get(name).equals(properties.get(name)));
    }
    @Override public CraftBlockData clone() { return create(block, properties, explicit); }
    @Override public boolean equals(Object value) { return value instanceof CraftBlockData other && other.block.equals(block) && other.properties.equals(properties); }
    @Override public int hashCode() { return block.hashCode() * 31 + properties.hashCode(); }
    @Override public String toString() { return "CraftBlockData{" + getAsString() + "}"; }

    @Override public boolean isOccluding() { return material.isOccluding(); }
    @Override public boolean isReplaceable() { return material.isAir() || GameData.get().tag("block", "replaceable") instanceof Set<String> tag && tag.contains(block); }
    @Override public boolean isSupported(Block position) { return true; }
    @Override public boolean isSupported(Location position) { return true; }
    @Override public void copyTo(BlockData target) {
        CraftBlockData other = (CraftBlockData) target;
        properties.forEach((name, value) -> { if (other.properties.containsKey(name)) other.properties.put(name, value); });
    }
    @Override public void rotate(StructureRotation rotation) {
        int quarters = switch (rotation) { case NONE -> 0; case CLOCKWISE_90 -> 1; case CLOCKWISE_180 -> 2; case COUNTERCLOCKWISE_90 -> 3; };
        for (int turn = 0; turn < quarters; turn++) turn();
    }
    private static String clockwise(String side) { return switch (side) { case "north" -> "east"; case "east" -> "south"; case "south" -> "west"; case "west" -> "north"; default -> side; }; }
    private void turn() {
        Map<String, String> next = new LinkedHashMap<>(properties);
        for (String side : List.of("north", "east", "south", "west")) if (properties.containsKey(side)) next.put(clockwise(side), properties.get(side));
        next.computeIfPresent("facing", (name, value) -> clockwise(value));
        next.computeIfPresent("axis", (name, value) -> value.equals("x") ? "z" : value.equals("z") ? "x" : value);
        next.computeIfPresent("rotation", (name, value) -> String.valueOf((Integer.parseInt(value) + 4) % 16));
        if (block.endsWith("rail")) next.computeIfPresent("shape", (name, value) -> {
            if (value.startsWith("ascending_")) return "ascending_" + clockwise(value.substring(10));
            String[] ends = value.split("_");
            String first = clockwise(ends[0]), second = clockwise(ends[1]);
            boolean ordered = first.equals("north") || first.equals("south") && !second.equals("north");
            String turned = first.equals("east") || second.equals("north") || !ordered ? second + "_" + first : first + "_" + second;
            return definition(block).values().get("shape").contains(turned) ? turned : value;
        });
        properties = next;
    }
    @Override public void mirror(Mirror mirror) {
        if (mirror == Mirror.NONE) return;
        // LEFT_RIGHT swaps north and south, FRONT_BACK swaps east and west.
        String one = mirror == Mirror.LEFT_RIGHT ? "north" : "east", two = mirror == Mirror.LEFT_RIGHT ? "south" : "west";
        Map<String, String> next = new LinkedHashMap<>(properties);
        if (properties.containsKey(one) && properties.containsKey(two)) { next.put(one, properties.get(two)); next.put(two, properties.get(one)); }
        next.computeIfPresent("facing", (name, value) -> value.equals(one) ? two : value.equals(two) ? one : value);
        next.computeIfPresent("rotation", (name, value) -> String.valueOf(Math.floorMod((mirror == Mirror.LEFT_RIGHT ? 8 : 16) - Integer.parseInt(value), 16)));
        next.computeIfPresent("hinge", (name, value) -> value.equals("left") ? "right" : "left");
        if (block.endsWith("stairs")) next.computeIfPresent("shape", (name, value) -> value.endsWith("left") ? value.replace("left", "right") : value.replace("right", "left"));
        properties = next;
    }

    private String property(String name) {
        String value = properties.get(name);
        if (value == null) throw new IllegalArgumentException("The block " + material + " has no property " + name);
        return value;
    }
    private void property(String name, Object value) {
        String text = value instanceof Enum<?> constant ? constant.name().toLowerCase(Locale.ROOT) : String.valueOf(value);
        List<String> allowed = definition(block).values().get(name);
        if (allowed == null) throw new IllegalArgumentException("The block " + material + " has no property " + name);
        if (!allowed.contains(text)) {
            // Bukkit calls the halves of doors and plants TOP and BOTTOM too.
            text = text.equals("top") ? "upper" : text.equals("bottom") ? "lower" : text;
            if (!allowed.contains(text)) throw new IllegalArgumentException("Property " + name + " of " + material + " cannot be " + value);
        }
        properties.put(name, text);
    }
    private static String snake(String name) { return name.replaceAll("([a-z])([A-Z])", "$1_$2").toLowerCase(Locale.ROOT); }

    protected Object dispatch(String method, Object[] arguments) {
        Map<String, List<String>> values = definition(block).values();
        switch (method) {
            case "getFaces", "getAllowedFaces" -> {
                Set<BlockFace> faces = new LinkedHashSet<>();
                for (BlockFace face : BlockFace.values()) {
                    String name = face.name().toLowerCase(Locale.ROOT);
                    if (values.containsKey(name) && (method.equals("getAllowedFaces") || "true".equals(properties.get(name)))) faces.add(face);
                }
                if (method.equals("getFaces") || !faces.isEmpty()) return faces;
                Set<BlockFace> facing = new LinkedHashSet<>();
                for (String value : values.getOrDefault("facing", List.of())) facing.add(BlockFace.valueOf(value.toUpperCase(Locale.ROOT)));
                return facing;
            }
            case "hasFace" -> { return "true".equals(property(((BlockFace) arguments[0]).name().toLowerCase(Locale.ROOT))); }
            case "setFace" -> { property(((BlockFace) arguments[0]).name().toLowerCase(Locale.ROOT), arguments[1]); return null; }
            case "getRotation" -> { return TURN[Integer.parseInt(property("rotation"))]; }
            case "setRotation" -> { property("rotation", List.of(TURN).indexOf(arguments[0])); return null; }
            case "getAxes" -> {
                Set<Axis> axes = java.util.EnumSet.noneOf(Axis.class);
                for (String value : values.getOrDefault("axis", List.of())) axes.add(Axis.valueOf(value.toUpperCase(Locale.ROOT)));
                return axes;
            }
            case "getShapes" -> {
                Set<org.bukkit.block.data.Rail.Shape> shapes = new LinkedHashSet<>();
                for (String value : values.getOrDefault("shape", List.of())) shapes.add(org.bukkit.block.data.Rail.Shape.valueOf(value.toUpperCase(Locale.ROOT)));
                return Collections.unmodifiableSet(shapes);
            }
            default -> { }
        }
        if (arguments.length == 0 && (method.startsWith("getMaximum") || method.startsWith("getMinimum"))) {
            var numbers = numbers(values, snake(method.substring(10)));
            if (!numbers.isEmpty()) return method.startsWith("getMaximum") ? Collections.max(numbers) : Collections.min(numbers);
        }
        boolean setter = method.startsWith("set") && arguments.length == 1;
        if (setter || arguments.length == 0 && (method.startsWith("get") || method.startsWith("is") || method.startsWith("has"))) {
            String name = snake(method.substring(method.startsWith("is") ? 2 : 3));
            name = switch (name) { case "level" -> values.containsKey("level") ? "level" : "layers"; case "inverted" -> "inverted"; default -> name; };
            if (!values.containsKey(name) && values.containsKey("has_" + name)) name = "has_" + name;
            if (values.containsKey(name)) {
                if (setter) { property(name, arguments[0]); return null; }
                return typed(method, name, property(name));
            }
        }
        throw Stubs.unsupported(type(material).getSimpleName() + "." + method + " of " + material);
    }
    private static List<Integer> numbers(Map<String, List<String>> values, String name) {
        String property = values.containsKey(name) ? name : name.equals("level") && values.containsKey("layers") ? "layers" : null;
        return property == null ? List.of() : values.get(property).stream().filter(value -> value.matches("\\d+")).map(Integer::valueOf).toList();
    }
    @SuppressWarnings({"unchecked", "rawtypes"})
    private Object typed(String method, String name, String value) {
        if (value.equals("true") || value.equals("false")) return Boolean.valueOf(value);
        if (value.matches("\\d+")) return Integer.valueOf(value);
        for (var candidate : type(material).getMethods()) {
            if (!candidate.getName().equals(method) || candidate.getParameterCount() != 0 || !candidate.getReturnType().isEnum()) continue;
            String constant = value.toUpperCase(Locale.ROOT);
            if (name.equals("half")) constant = constant.equals("UPPER") ? "TOP" : constant.equals("LOWER") ? "BOTTOM" : constant;
            return Enum.valueOf((Class) candidate.getReturnType(), constant);
        }
        return value;
    }
}
