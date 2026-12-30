package io.github.teighto.zerqon.paper;

import com.google.gson.JsonArray;
import com.google.gson.JsonElement;
import com.google.gson.JsonObject;
import io.papermc.paper.threadedregions.scheduler.AsyncScheduler;
import io.papermc.paper.threadedregions.scheduler.EntityScheduler;
import java.io.IOException;
import java.io.InputStream;
import java.lang.reflect.InvocationTargetException;
import java.lang.reflect.Method;
import java.nio.file.Files;
import java.nio.file.Path;
import java.util.ArrayList;
import java.util.Arrays;
import java.util.HashMap;
import java.util.LinkedHashMap;
import java.util.LinkedHashSet;
import java.util.List;
import java.util.Locale;
import java.util.Map;
import java.util.Objects;
import java.util.Set;
import java.util.TreeMap;
import java.util.concurrent.Callable;
import java.util.concurrent.CompletableFuture;
import java.util.concurrent.ConcurrentLinkedQueue;
import java.util.jar.JarFile;
import java.util.logging.Level;
import java.util.logging.Logger;
import org.bukkit.Bukkit;
import org.bukkit.command.Command;
import org.bukkit.command.CommandSender;
import org.bukkit.command.PluginCommandYamlParser;
import org.bukkit.craftbukkit.CraftServer;
import org.bukkit.craftbukkit.block.BlockFacts;
import org.bukkit.craftbukkit.command.CraftCommandMap;
import org.bukkit.craftbukkit.command.CraftConsoleCommandSender;
import org.bukkit.craftbukkit.entity.CraftPlayer;
import org.bukkit.craftbukkit.entity.PlayerAttribute;
import org.bukkit.craftbukkit.inventory.CraftItemType;
import org.bukkit.entity.Entity;
import org.bukkit.event.Event;
import org.bukkit.event.EventHandler;
import org.bukkit.event.HandlerList;
import org.bukkit.event.Listener;
import org.bukkit.event.server.PluginDisableEvent;
import org.bukkit.event.server.PluginEnableEvent;
import org.bukkit.permissions.Permission;
import org.bukkit.plugin.EventExecutor;
import org.bukkit.plugin.InvalidDescriptionException;
import org.bukkit.plugin.Plugin;
import org.bukkit.plugin.PluginDescriptionFile;
import org.bukkit.plugin.RegisteredListener;
import org.bukkit.plugin.java.JavaPlugin;

/** Joins Bukkit plugins to the server. One callback runs at a time on the host thread, which plugins see as the main thread. */
@SuppressWarnings({"deprecation", "removal"})
public final class PaperBridge implements AutoCloseable {
    private static final Logger LOG = Logger.getLogger("Minecraft");
    private static volatile PaperBridge instance;
    private final Thread owner = Thread.currentThread();
    private final Path directory;
    private final CallbackContext callbackContext;
    private final ServerView view;
    private final WorldAccess blocks;
    private final Outbox outbox;
    private final Map<String, BridgeClassLoader> plugins = new LinkedHashMap<>();
    private final Map<Plugin, List<Permission>> ownedPermissions = new HashMap<>();
    private final ConcurrentLinkedQueue<Runnable> waiting = new ConcurrentLinkedQueue<>();
    private final Set<Runnable> watched = new LinkedHashSet<>();
    private final Map<String, String> announced = new TreeMap<>();
    private final BridgeScheduler scheduler;
    private final PaperSchedulers paperSchedulers;
    private final CraftServer server;
    private final BridgeEvents events;
    private volatile JsonObject serverInfo = new JsonObject();
    private boolean informed;
    private volatile boolean stopping;
    private volatile boolean closed;

    public PaperBridge(Path directory) { this(directory, plugin -> () -> {}); }
    public PaperBridge(Path directory, CallbackContext callbackContext) { this(directory, callbackContext, null); }
    public PaperBridge(Path directory, CallbackContext callbackContext, ServerView view) {
        if (instance != null || Bukkit.getServer() != null) throw new IllegalStateException("Only one Paper bridge may be installed in a JVM");
        this.directory = directory.toAbsolutePath().normalize();
        this.callbackContext = Objects.requireNonNull(callbackContext, "callbackContext");
        this.view = view == null ? new NoServer() : view;
        String data = System.getProperty("zerqon.data");
        GameData.open(data == null ? null : Path.of(data));
        blocks = new WorldAccess(this, this.view);
        outbox = new Outbox(blocks);
        instance = this;
        scheduler = Stubs.create(BridgeScheduler.class, this);
        paperSchedulers = new PaperSchedulers(this);
        server = Stubs.create(CraftServer.class, this);
        new BridgePlugins(this).attach(server.getPluginManager());
        events = new BridgeEvents(this, server);
        Bukkit.setServer(server);
        if (view != null) loadFacts();
    }

    /** Answers for a bridge that runs without a server, in tests and tools. */
    private static final class NoServer implements ServerView {
        @Override public List<PlayerData> onlinePlayers() { return List.of(); }
        @Override public java.util.Optional<PlayerData> player(java.util.UUID uuid, Integer session) { return java.util.Optional.empty(); }
        @Override public List<WorldData> worlds() { return List.of(); }
        @Override public PlayerData eventPlayer() { return null; }
    }

    @FunctionalInterface
    public interface CallbackContext { CallbackScope enter(Plugin plugin); }
    @FunctionalInterface
    public interface CallbackScope extends AutoCloseable { @Override void close(); }

    /** Block and item values that never change, asked once. */
    private void loadFacts() {
        try {
            Map<String, BlockFacts> known = new HashMap<>();
            for (JsonElement entry : ask("block_facts").getAsJsonArray("blocks")) {
                JsonArray value = entry.getAsJsonArray();
                int flags = value.get(1).getAsInt();
                known.put(value.get(0).getAsString(), new BlockFacts((flags & 1) != 0, (flags & 2) != 0, (flags & 4) != 0, (flags & 8) != 0, value.get(2).getAsFloat(), value.get(3).getAsFloat()));
            }
            BlockFacts.load(known);
            Map<String, JsonObject> items = new HashMap<>();
            JsonObject facts = ask("item_facts");
            facts.getAsJsonObject("items").asMap().forEach((name, value) -> items.put(name, value.getAsJsonObject()));
            CraftItemType.load(items);
            Map<String, PlayerAttribute.Limits> attributes = new HashMap<>();
            if (facts.has("attributes")) facts.getAsJsonObject("attributes").asMap().forEach((name, value) -> {
                JsonArray limits = value.getAsJsonArray();
                attributes.put(name, new PlayerAttribute.Limits(limits.get(0).getAsDouble(), limits.get(1).getAsDouble(), limits.get(2).getAsDouble()));
            });
            PlayerAttribute.load(attributes);
        } catch (UnsupportedOperationException unavailable) { LOG.fine("The server gives no block facts: " + unavailable.getMessage()); }
    }
    private JsonObject ask(String name) { JsonObject query = new JsonObject(); query.addProperty("query", name); return view.ask(query); }

    static Logger logger() { return LOG; }
    public static Logger log() { return LOG; }
    static PaperBridge current() { PaperBridge current = instance; if (current == null) throw new IllegalStateException("Paper bridge is not installed"); return current; }
    public CraftServer server() { return server; }
    public BridgeEvents events() { return events; }
    public ServerView view() { return view; }
    public WorldAccess blocks() { return blocks; }
    public Outbox outbox() { return outbox; }
    public Path directory() { return directory; }
    public Path pluginsDirectory() { return directory.resolve("plugins"); }
    /** plugins/Name as everywhere. Earlier versions of the server kept it in config/Name, which stays in use. */
    private Path dataDirectory(String name) {
        Path data = pluginsDirectory().resolve(name), earlier = directory.resolve("config").resolve(name);
        return !Files.exists(data) && Files.isDirectory(earlier) ? earlier : data;
    }
    public BridgeScheduler scheduler() { return scheduler; }
    public PaperSchedulers regions() { return paperSchedulers; }
    public AsyncScheduler asynchronous() { return paperSchedulers.async; }
    public EntityScheduler entityScheduler(Entity entity) { return paperSchedulers.entity(entity); }
    public long currentTick() { return scheduler.currentTick(); }
    public boolean stopping() { return stopping; }
    public boolean isMainThread() { return Thread.currentThread() == owner; }
    public void checkThread() {
        if (!isMainThread()) throw new IllegalStateException("Asynchronous access! This method may only be called on the main thread");
        if (closed) throw new IllegalStateException("Paper bridge is closed");
    }
    /** Server settings and lists, at most one callback old on the main thread. */
    public JsonObject serverInfo() {
        if (isMainThread() && !informed && !closed) {
            informed = true;
            try { serverInfo = ask("server_info"); } catch (UnsupportedOperationException unavailable) { LOG.fine(String.valueOf(unavailable.getMessage())); }
        }
        return serverInfo;
    }
    public void console(String line) { LOG.info(line); }
    public void watch(Runnable check) { watched.add(check); }

    /** Runs work on the main thread: now if this is it, otherwise at the next tick. */
    public <T> CompletableFuture<T> onMain(Callable<T> work) {
        CompletableFuture<T> result = new CompletableFuture<>();
        Runnable run = () -> { try { result.complete(work.call()); } catch (Throwable failure) { result.completeExceptionally(failure); } };
        if (isMainThread()) run.run(); else waiting.add(run);
        return result;
    }
    void runWaiting() { for (Runnable next = waiting.poll(); next != null; next = waiting.poll()) next.run(); }

    /** A new callback: nothing read earlier can be trusted. */
    public void begin() {
        checkThread();
        blocks.forget();
        watched.clear();
        informed = false;
        server.players().expire();
        server.worlds().expire();
    }
    /** Everything plugins changed since the last answer. */
    public List<JsonObject> drain() {
        checkThread();
        server.players().flush();
        List.copyOf(watched).forEach(Runnable::run);
        List<JsonObject> actions = new ArrayList<>(commandChanges());
        events.subscribe(actions);
        actions.addAll(outbox.drain());
        return actions;
    }

    private List<JsonObject> commandChanges() {
        List<JsonObject> actions = new ArrayList<>();
        Map<String, CraftCommandMap.Known> known = server.getCommandMap().plugins();
        for (String name : List.copyOf(announced.keySet())) if (!known.containsKey(name)) { announced.remove(name); actions.add(Outbox.action("unregister_command", "name", name)); }
        known.forEach((name, entry) -> {
            String permission = entry.command().getPermission();
            if (permission != null && permission.isBlank()) permission = null;
            String description = entry.command().getDescription() == null ? "" : entry.command().getDescription();
            if (description.length() > 100) description = description.substring(0, 100);
            String state = permission + "\n" + description;
            if (state.equals(announced.put(name, state))) return;
            JsonObject action = Outbox.action("register_command", "name", name, "description", description, "override_builtin", true, "owner", entry.owner());
            // The bridge checks permissions itself, because plugins may change them while the server runs.
            action.add("permission", com.google.gson.JsonNull.INSTANCE);
            actions.add(action);
        });
        return actions;
    }

    // Plugins.
    public static PluginDescriptionFile description(Path file) throws IOException, InvalidDescriptionException {
        try (JarFile jar = new JarFile(file.toFile())) {
            var entry = jar.getJarEntry("plugin.yml");
            if (entry == null) throw new InvalidDescriptionException("plugin.yml is required; paper-plugin.yml bootstrap is not implemented");
            try (InputStream stream = jar.getInputStream(entry)) {
                byte[] bytes = stream.readNBytes(1_048_577);
                if (bytes.length > 1_048_576) throw new InvalidDescriptionException("plugin.yml exceeds 1 MiB");
                return new PluginDescriptionFile(new java.io.ByteArrayInputStream(bytes));
            }
        }
    }
    private static void checkVersion(String declared) throws InvalidDescriptionException {
        if (declared == null) return;
        int[] version = Arrays.stream(declared.split("\\.")).mapToInt(part -> part.matches("\\d{1,6}") ? Integer.parseInt(part) : Integer.MAX_VALUE).toArray();
        int[] own = Arrays.stream(CraftServer.MINECRAFT.split("\\.")).mapToInt(Integer::parseInt).toArray();
        if (Arrays.compare(version, own) > 0) throw new InvalidDescriptionException("Unsupported API version " + declared + "; this server supports " + CraftServer.MINECRAFT);
    }

    public JavaPlugin load(Path file) throws Exception {
        checkThread();
        if (plugins.size() >= 256) throw new IllegalStateException("Paper plugin limit is 256");
        PluginDescriptionFile meta = description(file);
        checkVersion(meta.getAPIVersion());
        String key = meta.getName().toLowerCase(Locale.ROOT);
        if (plugins.containsKey(key)) throw new IllegalArgumentException("Duplicate plugin " + meta.getName());
        for (String dependency : meta.getDepend()) if (loader(dependency) == null) throw new IllegalStateException("Missing plugin dependency " + dependency);
        List<Path> libraries = Libraries.fetch(meta.getLibraries(), directory.resolve("libraries"));
        Path data = dataDirectory(meta.getName());
        if (meta.getMain().equals(WorldEditAdapter.MAIN)) System.setProperty("worldedit.bukkit.adapter", WorldEditAdapter.NAME);
        BridgeClassLoader loader = new BridgeClassLoader(file.toAbsolutePath(), data, meta, server, this, libraries);
        plugins.put(key, loader);
        Thread thread = Thread.currentThread();
        ClassLoader previous = thread.getContextClassLoader();
        try {
            thread.setContextClassLoader(loader);
            JavaPlugin plugin = loader.create();
            context(plugin, () -> { plugin.onLoad(); return null; });
            return plugin;
        } catch (Exception | Error failure) {
            plugins.remove(key);
            try { loader.close(); } catch (IOException cleanup) { failure.addSuppressed(cleanup); }
            if (failure instanceof InvocationTargetException || failure instanceof ExceptionInInitializerError) {
                Throwable cause = failure;
                for (int depth = 0; depth < 8 && cause.getCause() != null; depth++) cause = cause.getCause();
                throw new IllegalStateException(meta.getName() + " initialization failed: " + cause.getClass().getName() + (cause.getMessage() == null ? "" : ": " + cause.getMessage()), failure);
            }
            throw failure;
        } finally { thread.setContextClassLoader(previous); }
    }

    /** What became of one plugin file. */
    public record Started(Path file, String name, JavaPlugin plugin, Throwable failure) {}
    /**
     * Loads and enables plugins in Bukkit's order: all are loaded, those marked STARTUP are enabled, the
     * worlds appear, and the others follow.
     */
    public List<Started> start(Map<Path, PluginDescriptionFile> files) {
        checkThread();
        Map<Path, Started> results = new LinkedHashMap<>();
        for (Path file : order(files)) {
            PluginDescriptionFile meta = files.get(file);
            LOG.info("[" + meta.getName() + "] Loading " + meta.getFullName());
            try { results.put(file, new Started(file, meta.getName(), load(file), null)); }
            catch (Exception | LinkageError | AssertionError failure) {
                LOG.log(Level.SEVERE, "Could not load '" + file.getFileName() + "'", failure);
                results.put(file, new Started(file, meta.getName(), null, failure));
            }
        }
        enable(results, org.bukkit.plugin.PluginLoadOrder.STARTUP);
        if (server.getWorlds().isEmpty()) for (org.bukkit.World world : server.worlds().open()) {
            fire(new org.bukkit.event.world.WorldInitEvent(world));
            fire(new org.bukkit.event.world.WorldLoadEvent(world));
        }
        enable(results, org.bukkit.plugin.PluginLoadOrder.POSTWORLD);
        fire(new org.bukkit.event.server.ServerLoadEvent(org.bukkit.event.server.ServerLoadEvent.LoadType.STARTUP));
        return List.copyOf(results.values());
    }
    private void enable(Map<Path, Started> results, org.bukkit.plugin.PluginLoadOrder phase) {
        for (Started started : List.copyOf(results.values())) {
            if (started.plugin == null || started.plugin.getDescription().getLoad() != phase) continue;
            try {
                for (String dependency : started.plugin.getDescription().getDepend()) { Plugin needed = plugin(dependency); if (needed == null || !needed.isEnabled() && phase != org.bukkit.plugin.PluginLoadOrder.STARTUP) throw new IllegalStateException("Dependency " + dependency + " is not enabled"); }
                enable(started.plugin);
                // A plugin that switches itself off while starting has explained why in the log.
                if (!started.plugin.isEnabled()) throw new IllegalStateException(started.name + " disabled itself while starting");
            } catch (RuntimeException | LinkageError | AssertionError failure) {
                LOG.log(Level.SEVERE, "Error occurred while enabling " + started.name, failure);
                results.put(started.file, new Started(started.file, started.name, null, failure));
            }
        }
    }
    /** Dependencies first, otherwise by file name. */
    private static List<Path> order(Map<Path, PluginDescriptionFile> files) {
        Map<String, Path> names = new HashMap<>();
        files.forEach((file, meta) -> { meta.getProvides().forEach(name -> names.putIfAbsent(name.toLowerCase(Locale.ROOT), file)); });
        files.forEach((file, meta) -> names.put(meta.getName().toLowerCase(Locale.ROOT), file));
        Map<Path, Set<Path>> before = new HashMap<>();
        files.forEach((file, meta) -> {
            for (List<String> wanted : List.of(meta.getDepend(), meta.getSoftDepend())) for (String name : wanted) before.computeIfAbsent(file, ignored -> new LinkedHashSet<>()).add(names.get(name.toLowerCase(Locale.ROOT)));
            for (String name : meta.getLoadBefore()) { Path later = names.get(name.toLowerCase(Locale.ROOT)); if (later != null) before.computeIfAbsent(later, ignored -> new LinkedHashSet<>()).add(file); }
        });
        Set<Path> result = new LinkedHashSet<>(), visiting = new java.util.HashSet<>();
        files.keySet().stream().sorted().forEach(file -> visit(file, before, visiting, result));
        return List.copyOf(result);
    }
    private static void visit(Path file, Map<Path, Set<Path>> before, Set<Path> visiting, Set<Path> result) {
        if (file == null || result.contains(file) || !visiting.add(file)) return;
        for (Path next : before.getOrDefault(file, Set.of())) visit(next, before, visiting, result);
        result.add(file);
    }

    private BridgeClassLoader loader(String name) {
        BridgeClassLoader direct = plugins.get(name.toLowerCase(Locale.ROOT));
        if (direct != null) return direct;
        for (BridgeClassLoader loader : plugins.values()) if (loader.description().getProvides().stream().anyMatch(name::equalsIgnoreCase)) return loader;
        return null;
    }
    Plugin plugin(String name) { synchronized (plugins) { BridgeClassLoader loader = loader(name.replace(' ', '_')); return loader == null ? null : loader.getPlugin(); } }
    Plugin[] plugins() { return List.copyOf(plugins.values()).stream().map(BridgeClassLoader::getPlugin).filter(Objects::nonNull).toArray(Plugin[]::new); }
    /** A class of another plugin. Declared dependencies come first, then everybody else, as on Bukkit. */
    Class<?> shared(String name, BridgeClassLoader from) {
        Set<BridgeClassLoader> order = new LinkedHashSet<>();
        for (List<String> names : List.of(from.description().getDepend(), from.description().getSoftDepend())) for (String wanted : names) { BridgeClassLoader found = loader(wanted); if (found != null) order.add(found); }
        order.addAll(List.copyOf(plugins.values()));
        order.remove(from);
        for (BridgeClassLoader loader : order) { Class<?> found = loader.own(name); if (found != null) return found; }
        return null;
    }

    public void enable(JavaPlugin plugin) {
        checkThread(); requireOwned(plugin);
        if (plugin.isEnabled()) return;
        try {
            List<Permission> added = new ArrayList<>();
            ownedPermissions.put(plugin, added);
            for (Permission permission : plugin.getDescription().getPermissions()) {
                try { server.getPluginManager().addPermission(permission); added.add(permission); }
                catch (IllegalArgumentException taken) { LOG.warning("Plugin " + plugin.getName() + " tried to register permission '" + permission.getName() + "' but it's already registered"); }
            }
            List<Command> commands = PluginCommandYamlParser.parse(plugin);
            if (!commands.isEmpty()) server.getCommandMap().registerAll(plugin.getName(), commands);
            paperSchedulers.enable(plugin);
            LOG.info("[" + plugin.getName() + "] Enabling " + plugin.getDescription().getFullName());
            context(plugin, () -> { plugin.setEnabled(true); return null; });
            fire(new PluginEnableEvent(plugin));
        } catch (RuntimeException | Error failure) {
            try { disable(plugin); } catch (RuntimeException | Error cleanup) { failure.addSuppressed(cleanup); }
            throw failure;
        }
    }

    public void disable(JavaPlugin plugin) {
        checkThread();
        BridgeClassLoader loader = requireOwned(plugin);
        paperSchedulers.retire(plugin);
        try {
            if (plugin.isEnabled()) {
                LOG.info("[" + plugin.getName() + "] Disabling " + plugin.getDescription().getFullName());
                fire(new PluginDisableEvent(plugin));
                context(plugin, () -> { plugin.setEnabled(false); return null; });
            }
        } finally {
            scheduler.cancelTasks(plugin);
            server.getServicesManager().unregisterAll(plugin);
            HandlerList.unregisterAll(plugin);
            for (org.bukkit.World world : server.getWorlds()) world.removePluginChunkTickets(plugin);
            server.getMessenger().unregisterIncomingPluginChannel(plugin);
            server.getMessenger().unregisterOutgoingPluginChannel(plugin);
            server.getCommandMap().forget(command -> command instanceof org.bukkit.command.PluginIdentifiableCommand owned && owned.getPlugin() == plugin);
            List<Permission> removed = ownedPermissions.remove(plugin);
            if (removed != null) removed.forEach(server.getPluginManager()::removePermission);
            plugins.remove(plugin.getName().toLowerCase(Locale.ROOT));
            try { loader.close(); } catch (IOException failure) { throw new IllegalStateException("Cannot close plugin classloader", failure); }
        }
    }
    private BridgeClassLoader requireOwned(JavaPlugin plugin) {
        BridgeClassLoader loader = plugins.get(plugin.getName().toLowerCase(Locale.ROOT));
        if (loader == null || loader.getPlugin() != plugin) throw new IllegalArgumentException("Plugin does not belong to this bridge");
        return loader;
    }

    <T> T context(Plugin plugin, java.util.function.Supplier<T> action) {
        Thread thread = Thread.currentThread();
        ClassLoader previous = thread.getContextClassLoader();
        CallbackScope scope = isMainThread() ? callbackContext.enter(plugin) : () -> {};
        try { thread.setContextClassLoader(plugin.getClass().getClassLoader()); return action.get(); }
        finally { scope.close(); thread.setContextClassLoader(previous); }
    }

    public void tick(long tick) {
        checkThread();
        runWaiting();
        paperSchedulers.beginTick(tick);
        scheduler.tick(tick);
        paperSchedulers.runDue();
        events.tick();
        server.players().refreshWanted();
    }

    // Commands.
    /** Runs a plugin command and returns what it wrote to the console sender. */
    @SuppressWarnings("try")
    public List<String> execute(CommandSender sender, String line) {
        checkThread();
        List<String> replies = new ArrayList<>();
        try (AutoCloseable ignored = server.getConsoleSender() instanceof CraftConsoleCommandSender console ? console.capture(replies::add) : null) {
            if (!owned(line, () -> server.getCommandMap().dispatch(sender, line))) sender.sendMessage("Unknown command. Type \"/help\" for help.");
        } catch (org.bukkit.command.CommandException failure) {
            LOG.log(Level.SEVERE, failure.getMessage(), failure.getCause());
            sender.sendMessage("§cAn internal error occurred while attempting to perform this command");
        } catch (Exception failure) { throw new IllegalStateException(failure); }
        return replies;
    }
    /** Commands find the classes of their plugin through the thread, as its events do. */
    private <T> T owned(String line, java.util.function.Supplier<T> action) {
        Plugin plugin = server.getCommandMap().owner(line);
        return plugin == null ? action.get() : context(plugin, action);
    }
    public List<String> complete(CommandSender sender, String line) {
        checkThread();
        List<String> found = owned(line, () -> server.getCommandMap().tabComplete(sender, line));
        return found == null ? List.of() : found;
    }
    public boolean serverCommand(CommandSender sender, String line) {
        String name = line.split(" ", 2)[0].toLowerCase(Locale.ROOT);
        JsonArray known = serverInfo().getAsJsonArray("commands");
        if (known != null) {
            boolean found = false;
            String plain = name.startsWith("minecraft:") ? name.substring(10) : name;
            for (JsonElement command : known) found |= command.getAsString().equals(plain);
            if (!found) return false;
        }
        if (sender instanceof CraftPlayer player) player.send("player_command", "command", line); else outbox.send("run_command", "command", line);
        return true;
    }
    public void chat(CraftPlayer player, String message) { if (events.chat(player, message)) events.broadcastChat(player, message); }

    // Events.
    public boolean hasListeners(Plugin plugin, Class<? extends Event> event) { return Arrays.stream(handlers(event).getRegisteredListeners()).anyMatch(listener -> listener.getPlugin() == plugin); }
    public boolean listening(Class<? extends Event> event) { return handlers(event).getRegisteredListeners().length > 0; }
    public void fire(Event event) {
        if (!event.isAsynchronous()) checkThread();
        for (RegisteredListener listener : event.getHandlers().getRegisteredListeners()) {
            if (!listener.getPlugin().isEnabled()) continue;
            try { context(listener.getPlugin(), () -> { call(listener, event); return null; }); }
            catch (RuntimeException | LinkageError | AssertionError | StackOverflowError failure) {
                Throwable cause = failure instanceof HandlerFailure ? failure.getCause() : failure;
                LOG.log(Level.SEVERE, "Could not pass event " + event.getEventName() + " to " + listener.getPlugin().getDescription().getFullName(), cause);
            }
        }
    }
    private static void call(RegisteredListener listener, Event event) {
        try { listener.callEvent(event); }
        catch (org.bukkit.event.EventException failure) { throw new HandlerFailure(failure.getCause() == null ? failure : failure.getCause()); }
    }
    private static final class HandlerFailure extends RuntimeException { private static final long serialVersionUID = 1; HandlerFailure(Throwable cause) { super(cause); } }

    Map<Class<? extends Event>, Set<RegisteredListener>> listeners(Listener listener, Plugin plugin) {
        Map<Class<? extends Event>, Set<RegisteredListener>> result = new LinkedHashMap<>();
        Set<Method> methods = new LinkedHashSet<>();
        try { methods.addAll(List.of(listener.getClass().getMethods())); methods.addAll(List.of(listener.getClass().getDeclaredMethods())); }
        catch (NoClassDefFoundError missing) {
            plugin.getLogger().severe("Failed to register events for " + listener.getClass() + " because " + missing.getMessage() + " does not exist.");
            return result;
        }
        for (Method method : methods) {
            EventHandler handler = method.getAnnotation(EventHandler.class);
            if (handler == null || method.isBridge() || method.isSynthetic()) continue;
            if (method.getParameterCount() != 1 || !Event.class.isAssignableFrom(method.getParameterTypes()[0])) { plugin.getLogger().severe("attempted to register an invalid EventHandler method signature \"" + method.toGenericString() + "\" in " + listener.getClass()); continue; }
            Class<? extends Event> type = method.getParameterTypes()[0].asSubclass(Event.class);
            if (!method.trySetAccessible()) throw new IllegalArgumentException("Event handler is inaccessible: " + method);
            EventExecutor executor = (target, event) -> {
                if (!type.isInstance(event)) return;
                try { method.invoke(target, event); }
                catch (InvocationTargetException failure) { throw new org.bukkit.event.EventException(failure.getCause()); }
                catch (ReflectiveOperationException failure) { throw new org.bukkit.event.EventException(failure); }
            };
            result.computeIfAbsent(type, ignored -> new LinkedHashSet<>()).add(new RegisteredListener(listener, executor, handler.priority(), plugin, handler.ignoreCancelled()));
        }
        return result;
    }
    /** The nearest class with a handler list; subclasses of an event share it. */
    static HandlerList handlers(Class<?> event) {
        for (Class<?> type = event; type != null && type != Event.class; type = type.getSuperclass()) {
            try { Method list = type.getDeclaredMethod("getHandlerList"); list.trySetAccessible(); return (HandlerList) list.invoke(null); }
            catch (NoSuchMethodException next) { continue; }
            catch (ReflectiveOperationException failure) { throw new IllegalArgumentException("Cannot read the handlers of " + event.getName(), failure); }
        }
        throw new org.bukkit.plugin.IllegalPluginAccessException("Unable to find handler list for event " + event.getName() + ". Static getHandlerList method required!");
    }

    /** Plugins are about to be disabled for good. */
    public void stop() { stopping = true; }
    /** Disables plugins in the reverse of their loading order. What they change while stopping still reaches the server. */
    public void disableAll() {
        checkThread();
        RuntimeException failure = null;
        for (BridgeClassLoader loader : new ArrayList<>(plugins.values()).reversed()) {
            try { disable(loader.getPlugin()); }
            catch (RuntimeException exception) { if (failure == null) failure = exception; else failure.addSuppressed(exception); }
        }
        if (failure != null) throw failure;
    }
    @Override public void close() {
        checkThread();
        stopping = true;
        RuntimeException failure = null;
        try { disableAll(); } catch (RuntimeException exception) { failure = exception; }
        server.players().save();
        closed = true;
        paperSchedulers.close();
        scheduler.close();
        if (failure != null) throw failure;
    }
}
