package io.github.teighto.zerqon.api;

import java.util.Objects;
import java.util.Set;
import java.util.UUID;

public sealed interface Action {
    enum Level { INFO, WARN, ERROR }

    record Log(Level level, String message) implements Action {
        public Log {
            Objects.requireNonNull(level, "level");
            Objects.requireNonNull(message, "message");
        }
    }

    record Reply(String message) implements Action {
        public Reply { Objects.requireNonNull(message, "message"); }
    }

    record RegisterCommand(String name, String description, String permission) implements Action {
        public RegisterCommand {
            Objects.requireNonNull(name, "name");
            Objects.requireNonNull(description, "description");
        }
    }

    /** Ask for optional events. Only valid in {@link Event.Enable}. */
    record Subscribe(Set<Subscription> events) implements Action {
        public Subscribe { events = Set.copyOf(events); }
        public Subscribe(Subscription... events) { this(Set.of(events)); }
    }

    /** Stop the chat line or block action that this callback is about. */
    record Cancel() implements Action {}

    record SendMessage(UUID player, String message) implements Action {
        public SendMessage {
            Objects.requireNonNull(player, "player");
            Objects.requireNonNull(message, "message");
        }
    }

    record Broadcast(String message) implements Action {
        public Broadcast { Objects.requireNonNull(message, "message"); }
    }

    record Kick(UUID player, String reason) implements Action {
        public Kick {
            Objects.requireNonNull(player, "player");
            Objects.requireNonNull(reason, "reason");
        }
    }

    /** Without a dimension the player stays in the current one. */
    record Teleport(UUID player, String dimension, double x, double y, double z) implements Action {
        public Teleport {
            Objects.requireNonNull(player, "player");
            if (!(Math.abs(x) <= 30_000_000) || !(Math.abs(z) <= 30_000_000) || !(Math.abs(y) <= 2048)) throw new IllegalArgumentException("Teleport destination is outside the world");
        }
        public Teleport(UUID player, double x, double y, double z) { this(player, null, x, y, z); }
    }

    record GiveItem(UUID player, String item, int count) implements Action {
        public GiveItem {
            Objects.requireNonNull(player, "player");
            Objects.requireNonNull(item, "item");
            if (count < 1 || count > 4096) throw new IllegalArgumentException("Item count must be 1..4096");
        }
    }

    /** The block uses the command syntax, for example {@code minecraft:oak_log[axis=x]}. */
    record SetBlock(String dimension, int x, int y, int z, String block) implements Action {
        public SetBlock {
            Objects.requireNonNull(dimension, "dimension");
            Objects.requireNonNull(block, "block");
        }
    }

    /** Run a built-in server command with console rights. */
    record RunCommand(String command) implements Action {
        public RunCommand { Objects.requireNonNull(command, "command"); }
    }

    /** Deliver {@link Event.Timer} after {@code delay} ticks, then every {@code repeat} ticks unless it is null. */
    record Schedule(String id, long delay, Long repeat) implements Action {
        public Schedule {
            Objects.requireNonNull(id, "id");
            if (delay < 1 || repeat != null && repeat < 1) throw new IllegalArgumentException("Timer ticks must be positive");
        }
        public Schedule(String id, long delay) { this(id, delay, null); }
    }

    record CancelTask(String id) implements Action {
        public CancelTask { Objects.requireNonNull(id, "id"); }
    }
}
