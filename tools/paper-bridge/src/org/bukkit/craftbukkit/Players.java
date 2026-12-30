package org.bukkit.craftbukkit;

import com.google.gson.JsonArray;
import com.google.gson.JsonElement;
import com.google.gson.JsonObject;
import com.google.gson.JsonParser;
import io.github.teighto.zerqon.paper.PaperBridge;
import io.github.teighto.zerqon.paper.ServerView;
import io.github.teighto.zerqon.paper.Stubs;
import java.io.IOException;
import java.nio.charset.StandardCharsets;
import java.nio.file.Files;
import java.nio.file.Path;
import java.util.ArrayList;
import java.util.Collection;
import java.util.Collections;
import java.util.LinkedHashMap;
import java.util.LinkedHashSet;
import java.util.List;
import java.util.Locale;
import java.util.Map;
import java.util.Set;
import java.util.UUID;
import java.util.concurrent.ConcurrentHashMap;
import org.bukkit.OfflinePlayer;
import org.bukkit.craftbukkit.entity.CraftPlayer;
import org.bukkit.entity.Player;

/**
 * Online and known players. The main thread reads the server; other threads get the same objects
 * with the last state the main thread saw, which is refreshed every tick.
 */
public final class Players {
    private static final int REMEMBERED = 10_000;
    public record Seen(UUID id, String name, long first, long last) {}
    private final CraftServer server;
    private final PaperBridge bridge;
    private final Map<UUID, CraftPlayer> online = new ConcurrentHashMap<>();
    private final Map<UUID, Seen> seen = new LinkedHashMap<>();
    private final Path file;
    private boolean changed;
    private boolean current;

    Players(CraftServer server, PaperBridge bridge) {
        this.server = server; this.bridge = bridge;
        file = bridge.directory().resolve("config/paper-players.json");
        if (Files.isRegularFile(file)) {
            try {
                for (JsonElement entry : JsonParser.parseString(Files.readString(file)).getAsJsonArray()) {
                    JsonObject value = entry.getAsJsonObject();
                    UUID id = UUID.fromString(value.get("uuid").getAsString());
                    seen.put(id, new Seen(id, value.get("name").getAsString(), value.get("first").getAsLong(), value.get("last").getAsLong()));
                }
            } catch (IOException | RuntimeException failure) { PaperBridge.log().warning("Cannot read " + file + ": " + failure.getMessage()); }
        }
    }

    /** Start of a callback: what was read before may be old. */
    public void expire() { current = false; online.values().forEach(CraftPlayer::expire); }

    public void flush() { online.values().forEach(CraftPlayer::flush); }
    public void refreshWanted() { online.values().forEach(CraftPlayer::refreshIfWanted); }

    private void refresh() {
        if (current || !bridge.isMainThread()) return;
        List<ServerView.PlayerData> snapshot = bridge.view().onlinePlayers();
        Set<UUID> present = new LinkedHashSet<>();
        for (ServerView.PlayerData data : snapshot) { present.add(data.uuid()); observe(data); }
        online.entrySet().removeIf(entry -> {
            if (present.contains(entry.getKey()) || entry.getValue().joining()) return false;
            entry.getValue().retire();
            return true;
        });
        current = true;
    }

    /** The object for this session. A new session of the same player gets a new object, as on Bukkit. */
    public CraftPlayer observe(ServerView.PlayerData data) {
        CraftPlayer known = online.get(data.uuid());
        if (known != null && known.getEntityId() == data.entityId() && known.session() == data.sessionId()) { known.update(data); return known; }
        if (known != null) known.retire();
        CraftPlayer created = Stubs.create(CraftPlayer.class, server, data);
        online.put(data.uuid(), created);
        return created;
    }

    public Collection<CraftPlayer> online() { refresh(); return Collections.unmodifiableCollection(new ArrayList<>(online.values())); }
    public CraftPlayer get(UUID id) {
        java.util.Objects.requireNonNull(id, "id");
        ServerView.PlayerData event = bridge.isMainThread() ? bridge.view().eventPlayer() : null;
        if (event != null && event.uuid().equals(id)) return observe(event);
        refresh();
        return online.get(id);
    }
    Player named(String name, boolean exact) {
        java.util.Objects.requireNonNull(name, "name");
        Player found = null;
        for (Player player : online()) {
            if (player.getName().equalsIgnoreCase(name)) return player;
            if (!exact && player.getName().toLowerCase(Locale.ROOT).startsWith(name.toLowerCase(Locale.ROOT)) && (found == null || player.getName().length() < found.getName().length())) found = player;
        }
        return found;
    }

    public void joined(CraftPlayer player) {
        long now = System.currentTimeMillis();
        synchronized (seen) {
            Seen earlier = seen.remove(player.getUniqueId());
            seen.put(player.getUniqueId(), new Seen(player.getUniqueId(), player.getName(), earlier == null ? now : earlier.first, now));
            while (seen.size() > REMEMBERED) seen.remove(seen.keySet().iterator().next());
            changed = true;
        }
    }
    public void left(CraftPlayer player) {
        joined(player);
        online.remove(player.getUniqueId(), player);
        player.retire();
        save();
    }

    Seen record(UUID id) { synchronized (seen) { return seen.get(id); } }
    OfflinePlayer offline(UUID id, String name) {
        CraftPlayer player = get(id);
        if (player != null) return player;
        Seen record = record(id);
        return Stubs.create(CraftOfflinePlayer.class, server, id, record != null ? record.name : name == null ? "" : name);
    }
    OfflinePlayer cached(String name) {
        Player player = named(name, true);
        if (player != null) return player;
        synchronized (seen) {
            for (Seen record : seen.values()) if (record.name.equalsIgnoreCase(name)) return Stubs.create(CraftOfflinePlayer.class, server, record.id, record.name);
        }
        for (String list : List.of("operators", "whitelisted", "banned")) for (OfflinePlayer listed : listed(list)) if (name.equalsIgnoreCase(listed.getName())) return listed;
        return null;
    }
    OfflinePlayer offline(String name) {
        OfflinePlayer known = cached(name);
        // Without a record the identity is the one an offline-mode server would give.
        return known != null ? known : Stubs.create(CraftOfflinePlayer.class, server, UUID.nameUUIDFromBytes(("OfflinePlayer:" + name).getBytes(StandardCharsets.UTF_8)), name);
    }
    Set<OfflinePlayer> seen() {
        List<Seen> all;
        synchronized (seen) { all = List.copyOf(seen.values()); }
        Set<OfflinePlayer> result = new LinkedHashSet<>();
        for (Seen record : all) result.add(offline(record.id, record.name));
        return result;
    }
    Set<OfflinePlayer> listed(String list) {
        JsonArray entries = bridge.serverInfo().getAsJsonArray(list);
        Set<OfflinePlayer> result = new LinkedHashSet<>();
        if (entries != null) for (JsonElement entry : entries) {
            JsonObject value = entry.getAsJsonObject();
            result.add(offline(UUID.fromString(value.get("uuid").getAsString()), value.get("name").getAsString()));
        }
        return result;
    }
    Set<String> addresses() {
        Set<String> result = new LinkedHashSet<>();
        JsonArray entries = bridge.serverInfo().getAsJsonArray("banned_addresses");
        if (entries != null) for (JsonElement entry : entries) result.add(entry.getAsString());
        return result;
    }

    public void save() {
        JsonArray entries = new JsonArray();
        synchronized (seen) {
            if (!changed) return;
            changed = false;
            for (Seen record : seen.values()) {
                JsonObject entry = new JsonObject();
                entry.addProperty("uuid", record.id.toString());
                entry.addProperty("name", record.name);
                entry.addProperty("first", record.first);
                entry.addProperty("last", record.last);
                entries.add(entry);
            }
        }
        try {
            Files.createDirectories(file.getParent());
            Path next = file.resolveSibling(file.getFileName() + ".new");
            Files.writeString(next, entries.toString());
            Files.move(next, file, java.nio.file.StandardCopyOption.REPLACE_EXISTING);
        } catch (IOException failure) { PaperBridge.log().warning("Cannot save " + file + ": " + failure.getMessage()); }
    }
}
