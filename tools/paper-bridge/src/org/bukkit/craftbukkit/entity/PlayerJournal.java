package org.bukkit.craftbukkit.entity;

import com.google.gson.JsonArray;
import com.google.gson.JsonElement;
import com.google.gson.JsonObject;
import java.util.ArrayList;
import java.util.Collection;
import java.util.HashMap;
import java.util.LinkedHashMap;
import java.util.LinkedHashSet;
import java.util.List;
import java.util.Locale;
import java.util.Map;
import java.util.Set;
import java.util.UUID;
import org.bukkit.Material;
import org.bukkit.NamespacedKey;
import org.bukkit.Statistic;
import org.bukkit.craftbukkit.CraftServer;

/** Statistics, known recipes and advancements of one player. They are asked for once per callback. */
public final class PlayerJournal {
    private static final Map<Statistic, String> KINDS = Map.of(Statistic.DROP, "dropped", Statistic.PICKUP, "picked_up", Statistic.MINE_BLOCK, "mined", Statistic.USE_ITEM, "used", Statistic.BREAK_ITEM, "broken",
            Statistic.CRAFT_ITEM, "crafted", Statistic.KILL_ENTITY, "killed", Statistic.ENTITY_KILLED_BY, "killed_by");
    /** Bukkit has older names for these. */
    private static final Map<Statistic, String> NAMES = Map.ofEntries(Map.entry(Statistic.DROP_COUNT, "drop"), Map.entry(Statistic.PLAY_ONE_MINUTE, "play_time"), Map.entry(Statistic.CAKE_SLICES_EATEN, "eat_cake_slice"),
            Map.entry(Statistic.CAULDRON_FILLED, "fill_cauldron"), Map.entry(Statistic.CAULDRON_USED, "use_cauldron"), Map.entry(Statistic.ARMOR_CLEANED, "clean_armor"), Map.entry(Statistic.BANNER_CLEANED, "clean_banner"),
            Map.entry(Statistic.BREWINGSTAND_INTERACTION, "interact_with_brewingstand"), Map.entry(Statistic.BEACON_INTERACTION, "interact_with_beacon"), Map.entry(Statistic.DROPPER_INSPECTED, "inspect_dropper"),
            Map.entry(Statistic.HOPPER_INSPECTED, "inspect_hopper"), Map.entry(Statistic.DISPENSER_INSPECTED, "inspect_dispenser"), Map.entry(Statistic.NOTEBLOCK_PLAYED, "play_noteblock"), Map.entry(Statistic.NOTEBLOCK_TUNED, "tune_noteblock"),
            Map.entry(Statistic.FLOWER_POTTED, "pot_flower"), Map.entry(Statistic.TRAPPED_CHEST_TRIGGERED, "trigger_trapped_chest"), Map.entry(Statistic.ENDERCHEST_OPENED, "open_enderchest"), Map.entry(Statistic.ITEM_ENCHANTED, "enchant_item"),
            Map.entry(Statistic.RECORD_PLAYED, "play_record"), Map.entry(Statistic.FURNACE_INTERACTION, "interact_with_furnace"), Map.entry(Statistic.CRAFTING_TABLE_INTERACTION, "interact_with_crafting_table"),
            Map.entry(Statistic.CHEST_OPENED, "open_chest"), Map.entry(Statistic.SHULKER_BOX_OPENED, "open_shulker_box"));
    private static final Map<String, Statistic> BY_NAME = new HashMap<>();
    static { for (Statistic statistic : Statistic.values()) BY_NAME.put(name(statistic), statistic); }

    private final CraftServer server;
    private final UUID player;
    private final Map<String, Map<String, Long>> progress = new HashMap<>();
    private volatile JsonObject counts = new JsonObject();
    private volatile Set<String> recipes = Set.of();
    private boolean counted;
    private boolean learned;
    private volatile boolean wanted;

    public PlayerJournal(CraftServer server, UUID player) { this.server = server; this.player = player; }
    void expire() { counted = false; learned = false; progress.clear(); }
    /** Other threads read what the main thread asked for last. */
    void refreshIfWanted() { if (wanted) { wanted = false; counts(); recipes(); } }

    /** What the server calls a statistic: the last part of its name. */
    public static String name(Statistic statistic) {
        String kind = KINDS.get(statistic);
        return kind != null ? kind : NAMES.getOrDefault(statistic, statistic.name().toLowerCase(Locale.ROOT));
    }
    /** The statistic behind a kind and a name of the server, or null for one that Bukkit lacks. */
    public static Statistic find(String kind, String name) {
        return BY_NAME.get((kind.equals("minecraft:custom") ? name : kind).replace("minecraft:", ""));
    }

    private JsonObject ask(String part, String advancement) {
        JsonObject query = new JsonObject();
        query.addProperty("query", "journal");
        query.addProperty("uuid", player.toString());
        query.addProperty("part", part);
        if (advancement != null) query.addProperty("advancement", advancement);
        return server.bridge().view().ask(query);
    }
    private JsonObject counts() {
        if (!server.bridge().isMainThread()) wanted = true;
        else if (!counted) { counts = ask("statistics", null).getAsJsonObject("statistics"); counted = true; }
        return counts;
    }

    // Statistics.
    private static String kind(Statistic statistic) { return "minecraft:" + (statistic.getType() == Statistic.Type.UNTYPED ? "custom" : KINDS.get(statistic)); }
    /** The name inside of its kind. Checks that the statistic takes exactly this sort of part. */
    private static String part(Statistic statistic, Object part) {
        if (statistic == null) throw new IllegalArgumentException("Statistic cannot be null");
        switch (statistic.getType()) {
            case UNTYPED -> {
                if (part != null) throw new IllegalArgumentException("This statistic does not take a parameter");
                return "minecraft:" + name(statistic);
            }
            case ENTITY -> {
                if (!(part instanceof org.bukkit.entity.EntityType type)) throw new IllegalArgumentException("Must supply additional parameter for this statistic");
                return type.getKey().toString();
            }
            default -> {
                if (!(part instanceof Material material)) throw new IllegalArgumentException("Must supply additional parameter for this statistic");
                if (statistic.getType() == Statistic.Type.BLOCK ? !material.isBlock() : !material.isItem()) throw new IllegalArgumentException("The supplied Material does not have a corresponding statistic");
                return material.getKey().toString();
            }
        }
    }
    public int statistic(Statistic statistic, Object part) {
        String name = part(statistic, part);
        JsonObject kind = counts().getAsJsonObject(kind(statistic));
        JsonElement value = kind == null ? null : kind.get(name);
        return value == null ? 0 : value.getAsInt();
    }
    public void statistic(Statistic statistic, Object part, int value) {
        String name = part(statistic, part);
        if (value < 0) throw new IllegalArgumentException("Value must be greater than or equal to 0");
        String kind = kind(statistic);
        JsonObject next = counts().deepCopy();
        if (!next.has(kind)) next.add(kind, new JsonObject());
        next.getAsJsonObject(kind).addProperty(name, value);
        counts = next;
        server.bridge().outbox().send("change_statistic", "player", player, "kind", kind, "name", name, "value", value);
    }
    void add(Statistic statistic, Object part, int amount) { statistic(statistic, part, statistic(statistic, part) + amount); }
    static int positive(int amount) {
        if (amount <= 0) throw new IllegalArgumentException("Amount must be greater than 0");
        return amount;
    }

    // Recipes.
    private Set<String> recipes() {
        if (!server.bridge().isMainThread()) wanted = true;
        else if (!learned) {
            Set<String> read = new LinkedHashSet<>();
            ask("recipes", null).getAsJsonArray("recipes").forEach(name -> read.add(name.getAsString()));
            recipes = read;
            learned = true;
        }
        return recipes;
    }
    boolean knows(NamespacedKey recipe) { return recipes().contains(recipe.toString()); }
    Set<NamespacedKey> known() {
        Set<NamespacedKey> keys = new LinkedHashSet<>();
        for (String name : recipes()) keys.add(NamespacedKey.fromString(name));
        return keys;
    }
    int learn(Collection<NamespacedKey> chosen, boolean give) {
        Set<String> next = new LinkedHashSet<>(recipes());
        Set<String> existing = server.recipeNames();
        List<String> changed = new ArrayList<>();
        for (NamespacedKey key : chosen) {
            String name = key.toString();
            if (existing.contains(name) && (give ? next.add(name) : next.remove(name))) changed.add(name);
        }
        if (changed.isEmpty()) return 0;
        recipes = next;
        JsonArray names = new JsonArray();
        changed.forEach(names::add);
        server.bridge().outbox().send("change_recipes", "player", player, "recipes", names, "give", give);
        return changed.size();
    }

    // Advancements.
    public Map<String, Long> reached(String advancement) {
        Map<String, Long> known = progress.get(advancement);
        if (known != null) return known;
        Map<String, Long> read = new LinkedHashMap<>();
        if (server.bridge().isMainThread()) {
            JsonElement criteria = ask("progress", advancement).get("criteria");
            if (criteria != null && criteria.isJsonObject()) criteria.getAsJsonObject().entrySet().forEach(one -> read.put(one.getKey(), one.getValue().getAsLong()));
            progress.put(advancement, read);
        }
        return read;
    }
    public void criterion(String advancement, String criterion, boolean grant) {
        server.bridge().checkThread();
        Map<String, Long> known = reached(advancement);
        if (grant) known.put(criterion, System.currentTimeMillis()); else known.remove(criterion);
        server.bridge().outbox().send("award_criterion", "player", player, "advancement", advancement, "criterion", criterion, "grant", grant);
    }
}
