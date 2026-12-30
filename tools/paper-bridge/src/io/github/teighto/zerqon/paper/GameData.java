package io.github.teighto.zerqon.paper;

import com.google.gson.JsonElement;
import com.google.gson.JsonObject;
import com.google.gson.JsonParser;
import java.io.IOException;
import java.nio.charset.StandardCharsets;
import java.nio.file.Files;
import java.nio.file.Path;
import java.util.ArrayList;
import java.util.Collections;
import java.util.LinkedHashMap;
import java.util.LinkedHashSet;
import java.util.List;
import java.util.Map;
import java.util.Set;
import java.util.TreeMap;

/** Names, block properties and tags of the running version, read from the data the server prepared on its first start. */
public final class GameData {
    /** Property names in state order, their values and the default value. */
    public record Block(Map<String, List<String>> values, Map<String, String> defaults) {}

    private static GameData current = new GameData(null);
    private final Path root;
    private Map<String, List<String>> registries;
    private Map<String, Block> blocks;
    private final Map<String, Set<String>> tags = new java.util.concurrent.ConcurrentHashMap<>();

    private GameData(Path root) { this.root = root; }

    static synchronized void open(Path root) { current = new GameData(root != null && Files.isDirectory(root) ? root : null); }
    public static synchronized GameData get() { return current; }
    public boolean available() { return root != null; }

    /** Entry names without the namespace, or null when this registry is not known here. */
    public synchronized List<String> registry(String name) {
        if (root == null) return null;
        if (registries == null) {
            registries = new LinkedHashMap<>();
            JsonObject report = json(root.resolve("generated/reports/registries.json"));
            for (var registry : report.entrySet()) {
                Map<Integer, String> ordered = new TreeMap<>();
                for (var entry : registry.getValue().getAsJsonObject().getAsJsonObject("entries").entrySet()) {
                    ordered.put(entry.getValue().getAsJsonObject().get("protocol_id").getAsInt(), plain(entry.getKey()));
                }
                registries.put(plain(registry.getKey()), List.copyOf(ordered.values()));
            }
        }
        List<String> known = registries.get(name);
        if (known == null) {
            // Data-driven registries have one file per entry instead of a list.
            Path directory = root.resolve("data/minecraft").resolve(name);
            if (!Files.isDirectory(directory)) return null;
            try (var files = Files.walk(directory)) {
                known = files.filter(file -> file.toString().endsWith(".json"))
                        .map(file -> directory.relativize(file).toString().replace('\\', '/').replaceFirst("\\.json$", "")).sorted().toList();
            } catch (IOException failure) { throw new IllegalStateException("Cannot list game data " + name, failure); }
            registries.put(name, known);
        }
        return known;
    }

    public synchronized Map<String, Block> blocks() {
        if (blocks != null) return blocks;
        blocks = new LinkedHashMap<>();
        if (root == null) return blocks;
        for (var entry : json(root.resolve("generated/reports/blocks.json")).entrySet()) {
            JsonObject block = entry.getValue().getAsJsonObject();
            Map<String, List<String>> values = new LinkedHashMap<>();
            if (block.has("properties")) {
                for (var property : block.getAsJsonObject("properties").entrySet()) {
                    List<String> names = new ArrayList<>();
                    for (JsonElement value : property.getValue().getAsJsonArray()) names.add(value.getAsString());
                    values.put(property.getKey(), List.copyOf(names));
                }
            }
            Map<String, String> defaults = new LinkedHashMap<>();
            for (JsonElement state : block.getAsJsonArray("states")) {
                JsonObject value = state.getAsJsonObject();
                if (!value.has("default") || !value.get("default").getAsBoolean() || !value.has("properties")) continue;
                for (var property : value.getAsJsonObject("properties").entrySet()) defaults.put(property.getKey(), property.getValue().getAsString());
            }
            blocks.put(plain(entry.getKey()), new Block(Collections.unmodifiableMap(values), Collections.unmodifiableMap(defaults)));
        }
        return blocks;
    }

    /** One data file, such as {@code enchantment/sharpness}. Null when the game has none. */
    public JsonObject entry(String registry, String name) {
        if (root == null) return null;
        Path file = root.resolve("data/minecraft").resolve(registry).resolve(name + ".json").normalize();
        return file.startsWith(root) && Files.isRegularFile(file) ? json(file) : null;
    }

    /** Members of a tag such as {@code block/logs}, with nested tags resolved. Null when there is no such tag. */
    public Set<String> tag(String registry, String name) {
        if (root == null) return null;
        String key = registry + "/" + name;
        Set<String> known = tags.get(key);
        if (known != null) return known;
        Path file = root.resolve("data/minecraft/tags").resolve(key + ".json").normalize();
        if (!file.startsWith(root) || !Files.isRegularFile(file)) return null;
        Set<String> members = new LinkedHashSet<>();
        for (JsonElement value : json(file).getAsJsonArray("values")) {
            String member = value.isJsonObject() ? value.getAsJsonObject().get("id").getAsString() : value.getAsString();
            if (member.startsWith("#")) {
                Set<String> nested = tag(registry, plain(member.substring(1)));
                if (nested != null) members.addAll(nested);
            } else members.add(plain(member));
        }
        known = Collections.unmodifiableSet(members);
        tags.put(key, known);
        return known;
    }

    public List<String> tags(String registry) {
        if (root == null) return List.of();
        Path directory = root.resolve("data/minecraft/tags").resolve(registry);
        if (!Files.isDirectory(directory)) return List.of();
        try (var files = Files.walk(directory)) {
            return files.filter(file -> file.toString().endsWith(".json"))
                    .map(file -> directory.relativize(file).toString().replace('\\', '/').replaceFirst("\\.json$", "")).sorted().toList();
        } catch (IOException failure) { throw new IllegalStateException("Cannot list tags", failure); }
    }

    private static JsonObject json(Path file) {
        try { return JsonParser.parseString(Files.readString(file, StandardCharsets.UTF_8)).getAsJsonObject(); }
        catch (IOException failure) { throw new IllegalStateException("Cannot read game data " + file.getFileName(), failure); }
    }
    private static String plain(String key) { return key.startsWith("minecraft:") ? key.substring(10) : key; }
}
