package io.github.teighto.zerqon.paper;

import io.papermc.paper.plugin.PermissionManager;
import io.papermc.paper.plugin.configuration.PluginMeta;
import java.io.File;
import java.util.HashSet;
import java.util.LinkedHashMap;
import java.util.LinkedHashSet;
import java.util.List;
import java.util.Locale;
import java.util.Map;
import java.util.Set;
import java.util.WeakHashMap;
import org.bukkit.event.Event;
import org.bukkit.event.EventPriority;
import org.bukkit.event.Listener;
import org.bukkit.permissions.Permissible;
import org.bukkit.permissions.Permission;
import org.bukkit.permissions.PermissionDefault;
import org.bukkit.plugin.EventExecutor;
import org.bukkit.plugin.InvalidPluginException;
import org.bukkit.plugin.Plugin;
import org.bukkit.plugin.PluginLoader;
import org.bukkit.plugin.PluginManager;
import org.bukkit.plugin.RegisteredListener;
import org.bukkit.plugin.SimplePluginManager;
import org.bukkit.plugin.java.JavaPlugin;

/**
 * The half of the plugin manager behind {@link SimplePluginManager}. Permissions stay in the public
 * maps of that class, because permission plugins replace those maps with their own.
 */
@SuppressWarnings({"deprecation", "removal"})
final class BridgePlugins implements PluginManager {
    private final PaperBridge bridge;
    private SimplePluginManager shared;
    private final java.util.concurrent.locks.ReentrantLock lock = new java.util.concurrent.locks.ReentrantLock();

    BridgePlugins(PaperBridge bridge) { this.bridge = bridge; }
    void attach(SimplePluginManager manager) {
        shared = manager;
        manager.paperPluginManager = this;
        manager.defaultPerms.putIfAbsent(true, new LinkedHashSet<>());
        manager.defaultPerms.putIfAbsent(false, new LinkedHashSet<>());
    }

    @Override public Plugin getPlugin(String name) { return bridge.plugin(name); }
    @Override public Plugin[] getPlugins() { return bridge.plugins(); }
    @Override public boolean isPluginEnabled(String name) { return isPluginEnabled(getPlugin(name)); }
    @Override public boolean isPluginEnabled(Plugin plugin) { return plugin != null && plugin.isEnabled(); }
    @Override public Plugin loadPlugin(File file) throws InvalidPluginException {
        try { return bridge.load(file.toPath()); }
        catch (Exception failure) { throw new InvalidPluginException(failure); }
    }
    @Override public Plugin[] loadPlugins(File directory) {
        File[] files = directory.listFiles((folder, name) -> name.endsWith(".jar"));
        return loadPlugins(files == null ? new File[0] : files);
    }
    @Override public Plugin[] loadPlugins(File[] files) {
        List<Plugin> loaded = new java.util.ArrayList<>();
        for (File file : files) {
            try { loaded.add(loadPlugin(file)); }
            catch (InvalidPluginException failure) { PaperBridge.log().log(java.util.logging.Level.SEVERE, "Could not load " + file.getName(), failure); }
        }
        return loaded.toArray(Plugin[]::new);
    }
    @Override public void enablePlugin(Plugin plugin) { bridge.enable((JavaPlugin) plugin); }
    @Override public void disablePlugin(Plugin plugin) { bridge.disable((JavaPlugin) plugin); }
    @Override public void disablePlugins() { for (Plugin plugin : List.of(getPlugins()).reversed()) disablePlugin(plugin); }
    @Override public void clearPlugins() { disablePlugins(); }
    @Override public void registerInterface(Class<? extends PluginLoader> loader) { throw Stubs.unsupported("PluginManager.registerInterface(Class)"); }
    @Override public boolean useTimings() { return false; }
    @Override public boolean isTransitiveDependency(PluginMeta plugin, PluginMeta dependency) { return dependsOn(plugin, dependency.getName(), new HashSet<>()); }
    private boolean dependsOn(PluginMeta plugin, String name, Set<String> seen) {
        List<String> direct = new java.util.ArrayList<>(plugin.getPluginDependencies());
        direct.addAll(plugin.getPluginSoftDependencies());
        for (String dependency : direct) {
            if (dependency.equalsIgnoreCase(name)) return true;
            Plugin next = getPlugin(dependency);
            if (next != null && seen.add(dependency) && dependsOn(next.getPluginMeta(), name, seen)) return true;
        }
        return false;
    }

    @Override public void callEvent(Event event) { bridge.fire(event); }
    @Override public void registerEvents(Listener listener, Plugin plugin) {
        if (!plugin.isEnabled()) throw new org.bukkit.plugin.IllegalPluginAccessException("Plugin attempted to register " + listener + " while not enabled");
        bridge.listeners(listener, plugin).forEach((type, registered) -> PaperBridge.handlers(type).registerAll(registered));
    }
    @Override public void registerEvent(Class<? extends Event> event, Listener listener, EventPriority priority, EventExecutor executor, Plugin plugin) { registerEvent(event, listener, priority, executor, plugin, false); }
    @Override public void registerEvent(Class<? extends Event> event, Listener listener, EventPriority priority, EventExecutor executor, Plugin plugin, boolean ignoreCancelled) {
        if (!plugin.isEnabled()) throw new org.bukkit.plugin.IllegalPluginAccessException("Plugin attempted to register " + event + " while not enabled");
        PaperBridge.handlers(event).register(new RegisteredListener(listener, executor, priority, plugin, ignoreCancelled));
    }

    // Permissions. Maps are read from the shared manager on every call, see the class comment.
    private static String key(String name) { return name.toLowerCase(Locale.ROOT); }
    @Override public Permission getPermission(String name) { return shared.permissions.get(key(name)); }
    @Override public void addPermission(Permission permission) {
        lock.lock();
        try {
            String key = key(permission.getName());
            if (shared.permissions.containsKey(key)) throw new IllegalArgumentException("The permission " + key + " is already defined!");
            shared.permissions.put(key, permission);
            place(permission);
        } finally { lock.unlock(); }
        refresh(permission);
    }
    @Override public void addPermissions(List<Permission> permissions) { permissions.forEach(this::addPermission); }
    @Override public void removePermission(Permission permission) { removePermission(permission.getName()); }
    @Override public void removePermission(String name) {
        lock.lock();
        try {
            Permission removed = shared.permissions.remove(key(name));
            if (removed != null) for (boolean operator : new boolean[]{true, false}) shared.defaultPerms.get(operator).remove(removed);
        } finally { lock.unlock(); }
        for (boolean operator : new boolean[]{true, false}) getDefaultPermSubscriptions(operator).forEach(Permissible::recalculatePermissions);
    }
    private void place(Permission permission) {
        PermissionDefault value = permission.getDefault();
        for (boolean operator : new boolean[]{true, false}) if (value.getValue(operator)) shared.defaultPerms.get(operator).add(permission);
    }
    private void refresh(Permission permission) {
        for (boolean operator : new boolean[]{true, false}) {
            if (permission.getDefault().getValue(operator)) getDefaultPermSubscriptions(operator).forEach(Permissible::recalculatePermissions);
        }
    }
    @Override public Set<Permission> getDefaultPermissions(boolean operator) { lock.lock(); try { return Set.copyOf(shared.defaultPerms.get(operator)); } finally { lock.unlock(); } }
    @Override public void recalculatePermissionDefaults(Permission permission) {
        lock.lock();
        try {
            if (shared.permissions.get(key(permission.getName())) != permission) return;
            for (boolean operator : new boolean[]{true, false}) shared.defaultPerms.get(operator).remove(permission);
            place(permission);
        } finally { lock.unlock(); }
        refresh(permission);
    }
    @Override public void subscribeToPermission(String name, Permissible permissible) {
        lock.lock();
        try { shared.permSubs.computeIfAbsent(key(name), ignored -> new WeakHashMap<>()).put(permissible, true); } finally { lock.unlock(); }
    }
    @Override public void unsubscribeFromPermission(String name, Permissible permissible) {
        lock.lock();
        try {
            Map<Permissible, Boolean> known = shared.permSubs.get(key(name));
            if (known == null) return;
            known.remove(permissible);
            if (known.isEmpty()) shared.permSubs.remove(key(name));
        } finally { lock.unlock(); }
    }
    @Override public Set<Permissible> getPermissionSubscriptions(String name) {
        lock.lock();
        try { Map<Permissible, Boolean> known = shared.permSubs.get(key(name)); return known == null ? Set.of() : new HashSet<>(known.keySet()); } finally { lock.unlock(); }
    }
    @Override public void subscribeToDefaultPerms(boolean operator, Permissible permissible) {
        lock.lock();
        try { shared.defSubs.computeIfAbsent(operator, ignored -> new WeakHashMap<>()).put(permissible, true); } finally { lock.unlock(); }
    }
    @Override public void unsubscribeFromDefaultPerms(boolean operator, Permissible permissible) {
        lock.lock();
        try { Map<Permissible, Boolean> known = shared.defSubs.get(operator); if (known != null) known.remove(permissible); } finally { lock.unlock(); }
    }
    @Override public Set<Permissible> getDefaultPermSubscriptions(boolean operator) {
        lock.lock();
        try { Map<Permissible, Boolean> known = shared.defSubs.get(operator); return known == null ? Set.of() : new HashSet<>(known.keySet()); } finally { lock.unlock(); }
    }
    @Override public Set<Permission> getPermissions() { lock.lock(); try { return new LinkedHashSet<>(shared.permissions.values()); } finally { lock.unlock(); } }
    @Override public void clearPermissions() {
        lock.lock();
        try { shared.permissions.clear(); shared.defaultPerms.get(true).clear(); shared.defaultPerms.get(false).clear(); } finally { lock.unlock(); }
    }
    @Override public void overridePermissionManager(Plugin plugin, PermissionManager manager) { throw Stubs.unsupported("PluginManager.overridePermissionManager(Plugin, PermissionManager)"); }
    static Map<String, Boolean> children(Permission permission) { return new LinkedHashMap<>(permission.getChildren()); }
}
