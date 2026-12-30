package io.github.teighto.zerqon.host;

import com.google.gson.JsonArray;
import com.google.gson.JsonElement;
import com.google.gson.JsonObject;
import io.github.teighto.zerqon.api.NativeQueries;
import io.github.teighto.zerqon.paper.PaperBridge;
import io.github.teighto.zerqon.paper.ServerView;
import java.nio.file.Path;
import java.util.ArrayList;
import java.util.LinkedHashMap;
import java.util.List;
import java.util.Map;
import java.util.Optional;
import java.util.UUID;
import java.util.logging.Level;
import org.bukkit.plugin.PluginDescriptionFile;
import org.bukkit.plugin.java.JavaPlugin;

/** Runs Bukkit plugins. The server sends events as plain JSON, and gets back everything the plugins changed. */
final class PaperSupport implements AutoCloseable {
    private final PaperBridge bridge;
    private final Map<String, Entry> entries = new LinkedHashMap<>();
    private final List<JsonObject> effects = new ArrayList<>();
    private ServerView.PlayerData actor;
    private boolean closed;

    /** {@code root} is the server directory, which plugins see as the current one. */
    PaperSupport(Path root, NativeTransport transport) {
        bridge = new PaperBridge(root, plugin -> () -> {}, new ServerView() {
            @Override public JsonObject ask(JsonObject query) { return transport.ask(query); }
            @Override public PlayerData eventPlayer() { return actor; }
            @Override public List<PlayerData> onlinePlayers() {
                List<PlayerData> players = new ArrayList<>();
                for (JsonElement player : ask(query("online_players")).getAsJsonArray("players")) players.add(playerData(player.getAsJsonObject()));
                return players;
            }
            @Override public Optional<PlayerData> player(UUID uuid, Integer session) {
                return onlinePlayers().stream().filter(player -> player.uuid().equals(uuid) && (session == null || session == player.sessionId())).findFirst();
            }
            @Override public List<WorldData> worlds() {
                List<WorldData> worlds = new ArrayList<>();
                for (JsonElement entry : ask(query("worlds")).getAsJsonArray("worlds")) {
                    NativeQueries.WorldSnapshot world = NativeTransport.world(entry.getAsJsonObject());
                    worlds.add(new WorldData(world.uuid(), world.name(), world.key(), world.dimension(), world.environment(), world.minHeight(), world.maxHeight(), position(world.spawn())));
                }
                return worlds;
            }
        });
    }

    private static JsonObject query(String name) { JsonObject query = new JsonObject(); query.addProperty("query", name); return query; }
    private static ServerView.Position position(NativeQueries.Position at) { return new ServerView.Position(at.x(), at.y(), at.z(), at.yaw(), at.pitch()); }
    private static ServerView.PlayerData playerData(JsonObject value) {
        NativeQueries.PlayerSnapshot player = NativeTransport.player(value);
        return new ServerView.PlayerData(player.uuid(), player.sessionId(), player.entityId(), player.name(), player.worldUuid(), position(player.position()), player.operator(), player.online());
    }

    JsonArray load(List<Path> files) {
        JsonArray results = new JsonArray();
        Map<Path, PluginDescriptionFile> found = new LinkedHashMap<>();
        for (Path file : files) {
            try {
                PluginDescriptionFile meta = PaperBridge.description(file);
                if (found.values().stream().anyMatch(other -> other.getName().equalsIgnoreCase(meta.getName()))) throw new IllegalArgumentException("Another file already holds the plugin " + meta.getName());
                found.put(file, meta);
            } catch (Exception | LinkageError failure) { results.add(PluginHost.result(PluginHost.identity(file), false, new JsonArray(), Wire.error(failure))); }
        }
        bridge.begin();
        for (PaperBridge.Started started : bridge.start(found)) {
            String identity = PluginHost.identity(started.file());
            if (started.plugin() != null) entries.put(identity, new Entry(started.plugin()));
            results.add(result(identity, started.name(), started.plugin() != null, started.failure() == null ? null : Wire.error(started.failure())));
        }
        effects.addAll(bridge.drain());
        return results;
    }

    boolean contains(String identity) { return entries.containsKey(identity); }
    int size() { return entries.size(); }

    JsonArray list() {
        JsonArray result = new JsonArray();
        entries.forEach((identity, entry) -> result.add(result(identity, entry.plugin.getName(), entry.plugin.isEnabled(), null)));
        return result;
    }

    /** One callback. A failure in it is logged, and what plugins changed before it still counts. */
    void event(JsonObject event) {
        String kind = Wire.string(event, "event", 64);
        actor = event.has("player") ? playerData(event.getAsJsonObject("player")) : null;
        bridge.begin();
        try {
            switch (kind) {
                case "tick" -> bridge.tick(event.get("tick").getAsLong());
                case "player_join" -> bridge.events().joined(actor);
                case "player_quit" -> bridge.events().left(actor);
                case "command" -> {
                    for (String line : bridge.events().run(actor, event.get("line").getAsString())) effects.add(effect("reply", "text", line));
                }
                case "complete" -> {
                    JsonArray values = new JsonArray();
                    bridge.events().complete(actor, event.get("line").getAsString()).stream().limit(1000).forEach(values::add);
                    JsonObject answer = new JsonObject();
                    answer.addProperty("action", "suggestions");
                    answer.add("values", values);
                    effects.add(answer);
                }
                default -> bridge.events().handle(event, actor);
            }
        } catch (RuntimeException | LinkageError | AssertionError | StackOverflowError failure) {
            PaperBridge.log().log(Level.SEVERE, "Could not handle the server event " + kind, failure);
        } finally {
            effects.addAll(bridge.drain());
            actor = null;
        }
    }
    private static JsonObject effect(String action, String field, String value) {
        JsonObject effect = new JsonObject();
        effect.addProperty("action", action);
        effect.addProperty(field, value);
        return effect;
    }

    /** What plugins changed since the last answer. */
    List<JsonObject> takeEffects() { List<JsonObject> taken = List.copyOf(effects); effects.clear(); return taken; }

    JsonArray shutdown() {
        JsonArray results = new JsonArray();
        if (closed) return results;
        closed = true;
        bridge.begin();
        String error = null;
        try { bridge.stop(); bridge.disableAll(); }
        catch (RuntimeException | LinkageError | AssertionError failure) { error = Wire.error(failure); PaperBridge.log().log(Level.SEVERE, "Plugins did not stop cleanly", failure); }
        effects.addAll(bridge.drain());
        bridge.close();
        for (var entry : entries.entrySet()) results.add(result(entry.getKey(), entry.getValue().plugin.getName(), false, error));
        entries.clear();
        return results;
    }

    @Override public void close() { shutdown(); }
    private static JsonObject result(String identity, String title, boolean enabled, String error) {
        JsonObject value = PluginHost.result(identity, enabled, new JsonArray(), error);
        value.addProperty("title", title);
        return value;
    }
    private record Entry(JavaPlugin plugin) {}
}
