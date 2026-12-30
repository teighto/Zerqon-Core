package org.bukkit.craftbukkit.advancement;

import com.google.gson.JsonArray;
import com.google.gson.JsonElement;
import com.google.gson.JsonNull;
import com.google.gson.JsonObject;
import com.google.gson.JsonParser;
import io.github.teighto.zerqon.paper.PaperBridge;
import java.util.ArrayList;
import java.util.Collection;
import java.util.LinkedHashMap;
import java.util.List;
import java.util.Map;
import net.kyori.adventure.key.Key;
import org.bukkit.NamespacedKey;
import org.bukkit.advancement.Advancement;

/** All advancements that the server knows. They are asked for once, and again after data packs were read anew. */
public final class Advancements {
    private final PaperBridge bridge;
    private volatile Map<String, CraftAdvancement> known = Map.of();
    private int version = -1;

    public Advancements(PaperBridge bridge) { this.bridge = bridge; }

    private Map<String, CraftAdvancement> known() {
        if (!bridge.isMainThread()) return known;
        JsonElement now = bridge.serverInfo().get("advancements");
        int current = now == null ? 0 : now.getAsInt();
        if (current != version) {
            JsonObject query = new JsonObject();
            query.addProperty("query", "advancements");
            Map<String, CraftAdvancement> read = new LinkedHashMap<>();
            for (JsonElement one : bridge.view().ask(query).getAsJsonArray("advancements")) add(read, one.getAsJsonObject());
            known = read;
            version = current;
        }
        return known;
    }
    private CraftAdvancement add(Map<String, CraftAdvancement> to, JsonObject data) {
        CraftAdvancement one = new CraftAdvancement(this, data);
        to.put(one.getKey().toString(), one);
        return one;
    }

    public CraftAdvancement get(String key) { return known().get(key); }
    public Collection<CraftAdvancement> list() { return known().values(); }

    /** Reads advancements of plugins in the form of data packs. */
    public List<Advancement> load(Map<Key, String> texts, boolean persist) {
        bridge.checkThread();
        Map<String, CraftAdvancement> next = new LinkedHashMap<>(known());
        List<Advancement> loaded = new ArrayList<>();
        JsonObject entries = new JsonObject();
        texts.forEach((key, text) -> {
            if (next.containsKey(key.asString())) throw new IllegalArgumentException("Advancement " + key.asString() + " already exists");
            JsonObject raw;
            try { raw = JsonParser.parseString(text).getAsJsonObject(); }
            catch (RuntimeException broken) { throw new IllegalArgumentException("Advancement " + key.asString() + " is not valid JSON", broken); }
            loaded.add(add(next, shape(key.asString(), raw)));
            entries.add(key.asString(), raw);
        });
        known = next;
        bridge.outbox().send("load_advancements", "entries", entries, "persist", persist);
        return loaded;
    }
    public boolean remove(NamespacedKey key) {
        if (get(key.toString()) == null) return false;
        bridge.outbox().send("remove_advancement", "advancement", key);
        return true;
    }

    /** The answer that the server will give for an advancement in the form of a file. */
    private static JsonObject shape(String id, JsonObject raw) {
        JsonObject one = new JsonObject();
        one.addProperty("id", id);
        one.add("parent", raw.has("parent") ? raw.get("parent") : JsonNull.INSTANCE);
        if (!raw.has("criteria") || raw.getAsJsonObject("criteria").isEmpty()) throw new IllegalArgumentException("Advancement " + id + " has no criteria");
        JsonArray names = new JsonArray();
        JsonArray groups = new JsonArray();
        for (String name : raw.getAsJsonObject("criteria").keySet()) {
            names.add(name);
            JsonArray group = new JsonArray();
            group.add(name);
            groups.add(group);
        }
        one.add("criteria", names);
        one.add("requirements", raw.has("requirements") ? raw.get("requirements") : groups);
        JsonObject display = raw.getAsJsonObject("display");
        if (display == null) return one;
        JsonObject shown = new JsonObject();
        shown.add("title", display.get("title"));
        shown.add("description", display.get("description"));
        JsonObject icon = new JsonObject();
        icon.addProperty("item", Key.key(display.getAsJsonObject("icon").get("id").getAsString()).asString());
        icon.addProperty("count", 1);
        shown.add("icon", icon);
        shown.addProperty("frame", display.has("frame") ? display.get("frame").getAsString().toUpperCase(java.util.Locale.ROOT) : "TASK");
        shown.addProperty("toast", !display.has("show_toast") || display.get("show_toast").getAsBoolean());
        shown.addProperty("announce", !display.has("announce_to_chat") || display.get("announce_to_chat").getAsBoolean());
        shown.addProperty("hidden", display.has("hidden") && display.get("hidden").getAsBoolean());
        shown.add("background", display.has("background") ? display.get("background") : JsonNull.INSTANCE);
        one.add("display", shown);
        return one;
    }
}
