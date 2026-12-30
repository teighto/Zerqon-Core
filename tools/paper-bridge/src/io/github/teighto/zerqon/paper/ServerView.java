package io.github.teighto.zerqon.paper;

import com.google.gson.JsonObject;
import java.util.List;
import java.util.Optional;
import java.util.UUID;

/** The server as the bridge sees it: reads during a callback, and changes queued until the callback returns. */
public interface ServerView {
    List<PlayerData> onlinePlayers();
    Optional<PlayerData> player(UUID uuid, Integer sessionId);
    List<WorldData> worlds();
    PlayerData eventPlayer();

    /** Asks the server a question. Only during a synchronous callback. */
    default JsonObject ask(JsonObject query) { throw new UnsupportedOperationException("Native queries are unavailable"); }

    record Position(double x, double y, double z, float yaw, float pitch) {}
    record PlayerData(UUID uuid, int sessionId, int entityId, String name, UUID worldUuid, Position position, boolean operator, boolean online) {}
    record WorldData(UUID uuid, String name, String key, String dimension, String environment, int minHeight, int maxHeight, Position spawn) {}
}
