package io.github.teighto.zerqon.paper;

import com.google.gson.JsonArray;
import com.google.gson.JsonElement;
import com.google.gson.JsonObject;
import java.util.ArrayList;
import java.util.HashMap;
import java.util.LinkedHashMap;
import java.util.LinkedHashSet;
import java.util.List;
import java.util.Map;
import java.util.Set;

/**
 * Blocks as a plugin sees them inside one callback. Reads fetch a whole 16x16x16 section once. Writes
 * are visible to later reads at once and reach the server together when the callback returns.
 */
public final class WorldAccess {
    private static final int BATCH = 16_384;
    private record Section(String dimension, int x, int y, int z) {}
    private record Position(int x, int y, int z) {}
    private final PaperBridge bridge;
    private final ServerView view;
    private final Map<Section, String[]> sections = new HashMap<>();
    private final Map<String, Map<Position, String>> changes = new LinkedHashMap<>();
    /** Written blocks whose neighbours react, by dimension. */
    private final Map<String, Set<Position>> physics = new LinkedHashMap<>();
    private int pending;

    WorldAccess(PaperBridge bridge, ServerView view) { this.bridge = bridge; this.view = view; }

    public String block(String dimension, int x, int y, int z) {
        bridge.checkThread();
        Section key = new Section(dimension, x >> 4, y >> 4, z >> 4);
        String[] section = sections.get(key);
        if (section == null) {
            section = read(key);
            Map<Position, String> written = changes.get(dimension);
            if (written != null) for (var change : written.entrySet()) {
                Position at = change.getKey();
                if (at.x >> 4 == key.x && at.y >> 4 == key.y && at.z >> 4 == key.z) section[index(at.x, at.y, at.z)] = change.getValue();
            }
            sections.put(key, section);
        }
        return section[index(x, y, z)];
    }

    private static int index(int x, int y, int z) { return (y & 15) << 8 | (z & 15) << 4 | x & 15; }

    private String[] read(Section key) {
        JsonObject query = new JsonObject();
        query.addProperty("query", "section");
        query.addProperty("dimension", key.dimension);
        query.addProperty("x", key.x);
        query.addProperty("y", key.y);
        query.addProperty("z", key.z);
        JsonObject answer = view.ask(query);
        JsonArray palette = answer.getAsJsonArray("palette");
        JsonArray runs = answer.getAsJsonArray("runs");
        String[] result = new String[4096];
        int at = 0;
        for (int run = 0; run + 1 < runs.size(); run += 2) {
            String state = palette.get(runs.get(run + 1).getAsInt()).getAsString();
            for (int count = runs.get(run).getAsInt(); count > 0; count--) result[at++] = state;
        }
        if (at != result.length) throw new IllegalStateException("Incomplete world section");
        return result;
    }

    public void setBlock(String dimension, int x, int y, int z, String state, boolean reacts) {
        bridge.checkThread();
        if (reacts) physics.computeIfAbsent(dimension, ignored -> new LinkedHashSet<>()).add(new Position(x, y, z));
        String[] section = sections.get(new Section(dimension, x >> 4, y >> 4, z >> 4));
        if (section != null) section[index(x, y, z)] = state;
        if (changes.computeIfAbsent(dimension, ignored -> new LinkedHashMap<>()).put(new Position(x, y, z), state) == null) pending++;
    }

    /** Shows a block to plugins without changing it on the server. */
    void preview(String dimension, int x, int y, int z, String state) {
        block(dimension, x, y, z);
        sections.get(new Section(dimension, x >> 4, y >> 4, z >> 4))[index(x, y, z)] = state;
    }

    public int pending() { return pending; }

    /** Turns the collected writes into actions. */
    void flush(List<JsonObject> actions) {
        for (var world : changes.entrySet()) {
            Map<String, Integer> palette = new LinkedHashMap<>();
            JsonArray blocks = new JsonArray();
            int count = 0;
            for (var change : world.getValue().entrySet()) {
                Integer known = palette.get(change.getValue());
                if (known == null) palette.put(change.getValue(), known = palette.size());
                blocks.add(change.getKey().x); blocks.add(change.getKey().y); blocks.add(change.getKey().z); blocks.add(known);
                if (++count == BATCH) { actions.add(action(world.getKey(), palette, blocks)); palette = new LinkedHashMap<>(); blocks = new JsonArray(); count = 0; }
            }
            if (count > 0) actions.add(action(world.getKey(), palette, blocks));
        }
        // Only now does every block that holds up another one stand.
        for (var world : physics.entrySet()) {
            JsonObject action = new JsonObject();
            action.addProperty("action", "settle_blocks");
            action.addProperty("dimension", world.getKey());
            JsonArray blocks = new JsonArray();
            for (Position at : world.getValue()) { blocks.add(at.x); blocks.add(at.y); blocks.add(at.z); }
            action.add("blocks", blocks);
            actions.add(action);
        }
        changes.clear();
        physics.clear();
        pending = 0;
    }
    private static JsonObject action(String dimension, Map<String, Integer> palette, JsonArray blocks) {
        JsonObject action = new JsonObject();
        action.addProperty("action", "set_blocks");
        action.addProperty("dimension", dimension);
        JsonArray names = new JsonArray();
        palette.keySet().forEach(names::add);
        action.add("palette", names);
        action.add("blocks", blocks);
        return action;
    }

    /** The world may change between callbacks, so nothing read is kept. */
    void forget() { sections.clear(); }
    static List<String> strings(JsonArray values) {
        List<String> result = new ArrayList<>(values.size());
        for (JsonElement value : values) result.add(value.getAsString());
        return result;
    }
}
