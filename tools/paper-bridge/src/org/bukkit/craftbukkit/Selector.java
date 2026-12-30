package org.bukkit.craftbukkit;

import java.util.ArrayList;
import java.util.Collections;
import java.util.Comparator;
import java.util.List;
import java.util.UUID;
import org.bukkit.Bukkit;
import org.bukkit.GameMode;
import org.bukkit.Location;
import org.bukkit.NamespacedKey;
import org.bukkit.World;
import org.bukkit.command.BlockCommandSender;
import org.bukkit.command.CommandSender;
import org.bukkit.entity.Entity;
import org.bukkit.entity.Player;

/** Target selectors such as {@code @e[type=cow,distance=..10]}. */
final class Selector {
    private Selector() {}

    static List<Entity> select(CommandSender sender, String text) {
        if (!text.startsWith("@")) {
            Entity named = text.length() == 36 ? Bukkit.getEntity(UUID.fromString(text)) : Bukkit.getPlayerExact(text);
            return named == null ? List.of() : List.of(named);
        }
        Location origin = sender instanceof Entity entity ? entity.getLocation() : sender instanceof BlockCommandSender block ? block.getBlock().getLocation() : new Location(Bukkit.getWorlds().getFirst(), 0, 0, 0);
        char kind = text.length() < 2 ? ' ' : text.charAt(1);
        List<Entity> found = new ArrayList<>();
        switch (kind) {
            case 's' -> { if (sender instanceof Entity entity) found.add(entity); }
            case 'a', 'p', 'r' -> found.addAll(Bukkit.getOnlinePlayers());
            case 'e', 'n' -> { for (World world : Bukkit.getWorlds()) found.addAll(world.getEntities()); }
            default -> throw new IllegalArgumentException("Unknown selector type '" + text + "'");
        }
        int limit = kind == 'p' || kind == 'r' || kind == 'n' ? 1 : Integer.MAX_VALUE;
        String sort = kind == 'p' || kind == 'n' ? "nearest" : kind == 'r' ? "random" : "arbitrary";
        if (text.length() > 2) {
            if (text.charAt(2) != '[' || !text.endsWith("]")) throw new IllegalArgumentException("Expected options after '" + text.substring(0, 2) + "'");
            for (String option : text.substring(3, text.length() - 1).split(",")) {
                if (option.isBlank()) continue;
                String[] parts = option.split("=", 2);
                if (parts.length != 2) throw new IllegalArgumentException("Expected value for option '" + option + "'");
                String name = parts[0].trim(), raw = parts[1].trim();
                boolean not = raw.startsWith("!");
                String value = (not ? raw.substring(1) : raw).replace("\"", "");
                switch (name) {
                    case "limit", "c" -> limit = Integer.parseInt(value);
                    case "sort" -> sort = value;
                    case "x" -> origin.setX(Double.parseDouble(value));
                    case "y" -> origin.setY(Double.parseDouble(value));
                    case "z" -> origin.setZ(Double.parseDouble(value));
                    case "type" -> { NamespacedKey type = NamespacedKey.fromString(value); found.removeIf(entity -> entity.getType().getKey().equals(type) == not); }
                    case "name" -> found.removeIf(entity -> entity.getName().equals(value) == not);
                    case "tag" -> found.removeIf(entity -> entity.getScoreboardTags().contains(value) == not);
                    case "gamemode" -> found.removeIf(entity -> !(entity instanceof Player player) || (player.getGameMode() == GameMode.valueOf(value.toUpperCase(java.util.Locale.ROOT))) == not);
                    case "distance" -> { double[] range = range(value); found.removeIf(entity -> entity.getWorld() != origin.getWorld() || outside(range, entity.getLocation().distance(origin))); }
                    case "level" -> { double[] range = range(value); found.removeIf(entity -> !(entity instanceof Player player) || outside(range, player.getLevel())); }
                    default -> throw new IllegalArgumentException("Unknown option '" + name + "'");
                }
            }
        }
        switch (sort) {
            case "random" -> Collections.shuffle(found);
            case "nearest", "furthest" -> {
                Comparator<Entity> nearest = Comparator.comparingDouble(entity -> entity.getWorld() == origin.getWorld() ? entity.getLocation().distanceSquared(origin) : Double.MAX_VALUE);
                found.sort(sort.equals("nearest") ? nearest : nearest.reversed());
            }
            default -> { }
        }
        return found.size() <= limit ? found : new ArrayList<>(found.subList(0, limit));
    }
    private static double[] range(String text) {
        int dots = text.indexOf("..");
        if (dots < 0) { double exact = Double.parseDouble(text); return new double[]{exact, exact}; }
        return new double[]{dots == 0 ? Double.NEGATIVE_INFINITY : Double.parseDouble(text.substring(0, dots)), dots + 2 == text.length() ? Double.POSITIVE_INFINITY : Double.parseDouble(text.substring(dots + 2))};
    }
    private static boolean outside(double[] range, double value) { return value < range[0] || value > range[1]; }
}
