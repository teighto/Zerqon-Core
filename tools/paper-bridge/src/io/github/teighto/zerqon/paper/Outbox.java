package io.github.teighto.zerqon.paper;

import com.google.gson.JsonObject;
import java.util.ArrayList;
import java.util.List;
import net.kyori.adventure.text.Component;
import net.kyori.adventure.text.serializer.gson.GsonComponentSerializer;

/** Changes waiting for the next answer to the server. Any thread may add one. */
public final class Outbox {
    private static final int LIMIT = 65_536;
    private final List<JsonObject> actions = new ArrayList<>();
    private final WorldAccess worlds;
    private boolean overflow;

    Outbox(WorldAccess worlds) { this.worlds = worlds; }

    /** Builds an action from name and value pairs. Null values are left out. */
    public static JsonObject action(String name, Object... fields) {
        JsonObject action = new JsonObject();
        action.addProperty("action", name);
        for (int index = 0; index < fields.length; index += 2) {
            String field = (String) fields[index];
            switch (fields[index + 1]) {
                case null -> { }
                case Number value -> action.addProperty(field, value);
                case Boolean value -> action.addProperty(field, value);
                case com.google.gson.JsonElement value -> action.add(field, value);
                case Component value -> action.add(field, GsonComponentSerializer.gson().serializeToTree(value));
                default -> action.addProperty(field, fields[index + 1].toString());
            }
        }
        return action;
    }

    public void send(String name, Object... fields) {
        JsonObject action = action(name, fields);
        synchronized (actions) {
            if (actions.size() < LIMIT) actions.add(action);
            else if (!overflow) { overflow = true; PaperBridge.log().severe("Too many plugin actions in one tick; the rest is dropped"); }
        }
    }

    /** Main thread. Block writes keep their place relative to nothing else, they are applied first. */
    List<JsonObject> drain() {
        List<JsonObject> result = new ArrayList<>();
        worlds.flush(result);
        synchronized (actions) { result.addAll(actions); actions.clear(); overflow = false; }
        return result;
    }
}
