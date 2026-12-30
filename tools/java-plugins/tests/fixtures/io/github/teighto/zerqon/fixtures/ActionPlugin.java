package io.github.teighto.zerqon.fixtures;

import io.github.teighto.zerqon.api.Action;
import io.github.teighto.zerqon.api.Event;
import io.github.teighto.zerqon.api.NativeQueries;
import io.github.teighto.zerqon.api.Plugin;
import io.github.teighto.zerqon.api.Subscription;
import java.util.List;
import java.util.UUID;

/** Returns every action that changes the server, and cancels what it is asked about. */
public final class ActionPlugin implements Plugin {
    private static final UUID PLAYER = new UUID(0, 1);
    private static final String WORLD = "minecraft:overworld";

    @Override public List<Action> onEvent(Event event) {
        return switch (event) {
            case Event.Enable ignored -> List.of(new Action.Subscribe(Subscription.values()), new Action.Schedule("start", 20), new Action.RegisterCommand("block", "Block probe", null));
            case Event.PlayerChat chat -> List.of(new Action.Cancel(), new Action.SendMessage(UUID.fromString(chat.uuid()), chat.name() + ": " + chat.message()));
            case Event.BlockBreak block -> List.of(new Action.Cancel(), new Action.Broadcast(block.dimension() + " " + block.x() + " " + block.y() + " " + block.z()));
            case Event.BlockInteract block -> List.of(new Action.Broadcast("item " + block.item()));
            case Event.PlayerDeath death -> List.of(new Action.Broadcast(death.name() + " died"));
            case Event.Timer timer -> List.of(new Action.CancelTask(timer.id()), new Action.Log(Action.Level.INFO, "timer " + timer.id()));
            case Event.Command command -> command(command.command());
            default -> List.of();
        };
    }

    private static List<Action> command(String name) {
        return switch (name) {
            case "all" -> List.of(
                    new Action.Kick(PLAYER, "bye"),
                    new Action.Teleport(PLAYER, 1.5, 64, -2.5),
                    new Action.Teleport(PLAYER, "minecraft:the_nether", 0, 70, 0),
                    new Action.GiveItem(PLAYER, "minecraft:bread", 3),
                    new Action.SetBlock(WORLD, 1, 64, 2, "minecraft:oak_log[axis=x]"),
                    new Action.RunCommand("time set day"),
                    new Action.Schedule("again", 5, 10L));
            case "block" -> List.of(new Action.Reply(NativeQueries.block(WORLD, 1, 64, 2)));
            case "cancel" -> List.of(new Action.Cancel());
            case "subscribe" -> List.of(new Action.Subscribe(Subscription.PLAYER_CHAT));
            case "badtimer" -> List.of(new Action.Schedule("bad id", 1));
            default -> List.of();
        };
    }
}
