package org.bukkit.craftbukkit;

import io.github.teighto.zerqon.paper.PaperBridge;
import io.github.teighto.zerqon.paper.ServerView;
import io.github.teighto.zerqon.paper.Stubs;
import java.util.ArrayList;
import java.util.List;
import java.util.UUID;
import net.kyori.adventure.key.Key;
import org.bukkit.World;
import org.bukkit.entity.Entity;

/** The server's worlds. They do not change while it runs, so they are read once. */
public final class Worlds {
    private final CraftServer server;
    private final PaperBridge bridge;
    private volatile List<CraftWorld> worlds = List.of();

    private volatile boolean open;

    Worlds(CraftServer server, PaperBridge bridge) { this.server = server; this.bridge = bridge; }

    private List<CraftWorld> known() {
        List<CraftWorld> current = worlds;
        if (!open || !current.isEmpty() || !bridge.isMainThread() || bridge.view() == null) return current;
        List<CraftWorld> loaded = new ArrayList<>();
        for (ServerView.WorldData data : bridge.view().worlds()) loaded.add(Stubs.create(CraftWorld.class, server, data));
        return worlds = List.copyOf(loaded);
    }
    /** Plugins that start first run before there are worlds, as on Bukkit. */
    public List<World> open() { open = true; return all(); }
    /** What was read about time, weather and entities may be old by the next callback. */
    public void expire() { worlds.forEach(CraftWorld::expire); }
    List<World> all() { return new ArrayList<>(known()); }
    World named(String name) { for (CraftWorld world : known()) if (world.getName().equalsIgnoreCase(name)) return world; return null; }
    public World dimension(String name) { for (CraftWorld world : known()) if (world.dimension().equals(name)) return world; throw new IllegalArgumentException("Unknown dimension " + name); }
    World get(UUID id) { for (CraftWorld world : known()) if (world.getUID().equals(id)) return world; return null; }
    World keyed(Key key) { for (CraftWorld world : known()) if (world.getKey().asString().equals(key.asString())) return world; return null; }
    Entity entity(UUID id) { for (CraftWorld world : known()) for (Entity entity : world.getEntities()) if (entity.getUniqueId().equals(id)) return entity; return null; }
}
