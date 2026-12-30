package io.github.teighto.zerqon.api;

import java.util.List;
import java.util.Objects;

public sealed interface Event {
    enum SenderKind { CONSOLE, PLAYER }

    record Enable(String serverVersion) implements Event {
        public Enable { Objects.requireNonNull(serverVersion, "serverVersion"); }
    }

    record Disable() implements Event {}

    record Command(String sender, SenderKind senderKind, boolean operator, String command, List<String> args) implements Event {
        public Command(String sender, SenderKind senderKind, String command, List<String> args) {
            this(sender, senderKind, false, command, args);
        }
        public Command {
            Objects.requireNonNull(sender, "sender");
            Objects.requireNonNull(senderKind, "senderKind");
            Objects.requireNonNull(command, "command");
            args = List.copyOf(args);
        }
    }

    record Tick(long tick) implements Event {
        public Tick { if (tick < 0) throw new IllegalArgumentException("tick must not be negative"); }
    }

    record PlayerJoin(String uuid, String name) implements Event {
        public PlayerJoin {
            Objects.requireNonNull(uuid, "uuid");
            Objects.requireNonNull(name, "name");
        }
    }

    record PlayerQuit(String uuid, String name) implements Event {
        public PlayerQuit {
            Objects.requireNonNull(uuid, "uuid");
            Objects.requireNonNull(name, "name");
        }
    }

    /** A task created with {@link Action.Schedule} is due. */
    record Timer(String id) implements Event {
        public Timer { Objects.requireNonNull(id, "id"); }
    }

    /** A valid chat line, before anybody sees it. Can be cancelled. */
    record PlayerChat(String uuid, String name, String message) implements Event {
        public PlayerChat {
            Objects.requireNonNull(uuid, "uuid");
            Objects.requireNonNull(name, "name");
            Objects.requireNonNull(message, "message");
        }
    }

    /** A player finished breaking a block. Can be cancelled. */
    record BlockBreak(String uuid, String name, String dimension, int x, int y, int z) implements Event {
        public BlockBreak {
            Objects.requireNonNull(uuid, "uuid");
            Objects.requireNonNull(name, "name");
            Objects.requireNonNull(dimension, "dimension");
        }
    }

    /** A player used a block or placed something on it. The item is null for an empty hand. Can be cancelled. */
    record BlockInteract(String uuid, String name, String dimension, int x, int y, int z, String item) implements Event {
        public BlockInteract {
            Objects.requireNonNull(uuid, "uuid");
            Objects.requireNonNull(name, "name");
            Objects.requireNonNull(dimension, "dimension");
        }
    }

    record PlayerDeath(String uuid, String name) implements Event {
        public PlayerDeath {
            Objects.requireNonNull(uuid, "uuid");
            Objects.requireNonNull(name, "name");
        }
    }
}
