package io.github.teighto.zerqon.paper;

import java.util.HashMap;
import java.util.HashSet;
import java.util.Locale;
import java.util.Map;
import java.util.Set;
import org.bukkit.permissions.Permission;

/** Rebuild effective defaults on plugin lifecycle changes, never during command dispatch. */
final class PermissionDefaults {
    private final Map<String, Permission> declarations;
    private final Map<String, Boolean> values = new HashMap<>();
    private final Set<String> visiting = new HashSet<>();
    private int edges;

    private PermissionDefaults(Map<String, Permission> declarations) {
        this.declarations = declarations;
    }

    static Map<String, Boolean> resolve(Map<String, Permission> declarations, boolean operator) {
        PermissionDefaults graph = new PermissionDefaults(declarations);
        for (var entry : declarations.entrySet()) {
            if (entry.getValue().getDefault().getValue(operator)) graph.apply(entry.getKey(), true);
        }
        return Map.copyOf(graph.values);
    }

    private void apply(String name, boolean allowed) {
        if (++edges > 65_536 || visiting.size() >= 128) {
            throw new IllegalArgumentException("Permission inheritance exceeds bridge limits");
        }
        if (!visiting.add(name)) throw new IllegalArgumentException("Permission inheritance cycle at " + name);
        Boolean previous = values.put(name, allowed);
        Permission permission = declarations.get(name);
        if (permission != null && (previous == null || previous != allowed)) {
            for (var child : permission.getChildren().entrySet()) {
                apply(child.getKey().toLowerCase(Locale.ROOT), allowed == child.getValue());
            }
        }
        visiting.remove(name);
    }
}
