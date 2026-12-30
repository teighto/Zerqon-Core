package org.bukkit.craftbukkit.command;

import java.util.HashMap;
import java.util.LinkedHashMap;
import java.util.Locale;
import java.util.Map;
import java.util.Set;
import org.bukkit.Server;
import org.bukkit.command.Command;
import org.bukkit.command.PluginIdentifiableCommand;
import org.bukkit.command.SimpleCommandMap;
import org.bukkit.plugin.Plugin;

/** Commands of Java plugins. The server keeps its own commands and sends the others here. */
public final class CraftCommandMap extends SimpleCommandMap {
    private final Set<String> fallback;

    public CraftCommandMap(Server server) {
        super(server, new HashMap<>());
        fallback = Set.copyOf(knownCommands.keySet());
    }

    /** Whether a plugin has this command. */
    public synchronized boolean owns(String label) {
        String name = label.toLowerCase(Locale.ROOT);
        return knownCommands.containsKey(name) && !fallback.contains(name);
    }

    public record Known(Command command, String owner) {}
    /** Plugin commands by the name a player types, also as plugin:name. */
    public synchronized Map<String, Known> plugins() {
        Map<String, Known> result = new LinkedHashMap<>();
        knownCommands.forEach((name, command) -> {
            if (fallback.contains(name)) return;
            result.put(name, new Known(command, command instanceof PluginIdentifiableCommand owned ? owned.getPlugin().getName() : null));
        });
        return result;
    }
    /** The plugin that runs this command line, or null. */
    public Plugin owner(String line) {
        return getCommand(line.split(" ", 2)[0]) instanceof PluginIdentifiableCommand owned ? owned.getPlugin() : null;
    }
    public synchronized void forget(java.util.function.Predicate<Command> gone) { knownCommands.values().removeIf(gone); }
}
