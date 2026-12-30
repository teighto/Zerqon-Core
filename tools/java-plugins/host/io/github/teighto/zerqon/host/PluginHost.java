package io.github.teighto.zerqon.host;

import com.google.gson.JsonArray;
import com.google.gson.JsonElement;
import com.google.gson.JsonNull;
import com.google.gson.JsonObject;
import io.github.teighto.zerqon.api.Event;
import io.github.teighto.zerqon.api.AnvilListener;
import io.github.teighto.zerqon.api.Plugin;
import java.io.BufferedInputStream;
import java.io.IOException;
import java.io.InputStream;
import java.io.PrintStream;
import java.lang.reflect.InvocationTargetException;
import java.net.URL;
import java.net.URLClassLoader;
import java.nio.ByteBuffer;
import java.nio.charset.CodingErrorAction;
import java.nio.charset.StandardCharsets;
import java.nio.file.Files;
import java.nio.file.LinkOption;
import java.nio.file.Path;
import java.util.ArrayList;
import java.util.List;
import java.util.Map;
import java.util.TreeMap;
import java.util.UUID;
import java.util.jar.JarFile;
import java.util.jar.Manifest;

public final class PluginHost implements AutoCloseable {
    private static final int MAX_PLUGINS = 64;
    private static final int MAX_LINE_BYTES = 65536;
    private static final int EFFECTS_FRAME_CHARS = 1024 * 1024;
    private static final long MAX_PLUGIN_BYTES = 16 * 1024 * 1024;
    /** Published Bukkit plugins often carry their libraries inside. */
    private static final long MAX_PAPER_PLUGIN_BYTES = 256 * 1024 * 1024;
    private final Map<String, LoadedPlugin> plugins = new TreeMap<>();
    private final NativeTransport nativeTransport;
    private PaperSupport paper;

    private PluginHost(NativeTransport nativeTransport) { this.nativeTransport = nativeTransport; }

    public static void main(String[] args) throws IOException {
        PrintStream protocol = new PrintStream(System.out, true, StandardCharsets.UTF_8);
        InputStream requests = new BufferedInputStream(System.in);
        System.setErr(new PrintStream(System.err, true, StandardCharsets.UTF_8));
        System.setOut(System.err);
        System.setIn(InputStream.nullInputStream());
        HostLog.install(System.err);
        NativeTransport nativeTransport = new NativeTransport(protocol, requests);
        try (PluginHost host = new PluginHost(nativeTransport)) {
            byte[] line;
            while ((line = Wire.readLine(requests, MAX_LINE_BYTES)) != null) {
                JsonElement id = JsonNull.INSTANCE;
                JsonObject response;
                boolean shutdown = false;
                try {
                    String text = StandardCharsets.UTF_8.newDecoder()
                            .onMalformedInput(CodingErrorAction.REPORT)
                            .onUnmappableCharacter(CodingErrorAction.REPORT)
                            .decode(ByteBuffer.wrap(line)).toString();
                    JsonObject request = Wire.parse(text);
                    id = Wire.id(request);
                    String operation = Wire.string(request, "op", 32);
                    response = host.handle(id, operation, request);
                    shutdown = operation.equals("shutdown");
                } catch (RuntimeException | IOException exception) {
                    response = response(id, false, new JsonArray());
                    response.addProperty("error", Wire.error(exception));
                }
                nativeTransport.checkHealthy();
                String output = response.toString();
                if (output.getBytes(StandardCharsets.UTF_8).length > 8 * 1024 * 1024) throw new IOException("response exceeds 8 MiB");
                protocol.println(output);
                protocol.flush();
                if (protocol.checkError()) throw new IOException("protocol output closed");
                if (shutdown) break;
            }
        }
        // Plugins often leave threads behind that would keep the process alive.
        System.exit(0);
    }

    private JsonObject handle(JsonElement id, String operation, JsonObject request) throws IOException {
        if (operation.equals("hello")) return nativeTransport.negotiate(id, request);
        nativeTransport.begin(request, operation);
        try {
            JsonArray results = switch (operation) {
                case "load" -> {
                    Wire.fields(request, "id", "op", "directory", "paper_directory", "server_version");
                    Path directory = Path.of(Wire.string(request, "directory", 4096));
                    yield loadDirectory(directory, request.has("paper_directory") ? Path.of(Wire.string(request, "paper_directory", 4096)) : null, Wire.string(request, "server_version", 128));
                }
                case "event" -> {
                    Wire.fields(request, "id", "op", "plugin", "event", "context");
                    JsonElement event = request.get("event");
                    if (event == null || !event.isJsonObject()) throw new IllegalArgumentException("event must be an object");
                    String target = request.has("plugin") ? Wire.string(request, "plugin", 64) : null;
                    Event decoded = Wire.event(event.getAsJsonObject());
                    nativeTransport.context(decoded, request);
                    yield dispatch(target, decoded);
                }
                case "paper" -> {
                    Wire.fields(request, "id", "op", "event");
                    if (paper != null) paper.event(Wire.object(request, "event"));
                    yield new JsonArray();
                }
                case "anvil" -> reviewAnvil(request);
                case "list" -> {
                    Wire.fields(request, "id", "op");
                    JsonArray list = new JsonArray();
                    for (LoadedPlugin plugin : plugins.values()) list.add(result(plugin.name, plugin.enabled(), new JsonArray(), plugin.error));
                    if (paper != null) list.addAll(paper.list());
                    yield list;
                }
                case "shutdown" -> {
                    Wire.fields(request, "id", "op");
                    yield shutdown();
                }
                default -> throw new IllegalArgumentException("unknown operation: " + operation);
            };
            JsonObject response = response(id, true, results);
            if (paper != null) response.add("effects", effects());
            return response;
        } finally { nativeTransport.end(); }
    }

    /** Large world edits leave in several frames, the rest goes with the answer. */
    private JsonArray effects() {
        JsonArray part = new JsonArray();
        int size = 0;
        for (JsonObject effect : paper.takeEffects()) {
            int length = effect.toString().length();
            if (size > 0 && size + length > EFFECTS_FRAME_CHARS) { nativeTransport.effects(part); part = new JsonArray(); size = 0; }
            part.add(effect);
            size += length;
        }
        return part;
    }

    /** The name the server knows a file by. Published files often have versions with dots or spaces in their names. */
    static String identity(Path file) {
        String name = file.getFileName().toString();
        name = name.substring(0, name.length() - 4).replaceAll("[^A-Za-z0-9_-]", "_");
        return name.length() > 64 ? name.substring(0, 64) : name;
    }

    private static List<Path> jars(Path directory) throws IOException {
        List<Path> jars = new ArrayList<>();
        try (var entries = Files.newDirectoryStream(directory)) {
            for (Path path : entries) {
                if (Files.isRegularFile(path, LinkOption.NOFOLLOW_LINKS) && path.getFileName().toString().endsWith(".jar") && path.getFileName().toString().length() > 4) jars.add(path);
                if (jars.size() > MAX_PLUGINS) throw new IOException("too many Java plugin files; maximum is " + MAX_PLUGINS);
            }
        }
        jars.sort(Path::compareTo);
        return jars;
    }

    private JsonArray loadDirectory(Path directory, Path paperDirectory, String serverVersion) throws IOException {
        Files.createDirectories(directory);
        List<Path> jars = jars(directory);
        if (paperDirectory != null) jars.addAll(jars(paperDirectory));
        java.util.Set<String> identities = new java.util.HashSet<>();
        JsonArray results = new JsonArray();
        List<Path> paperJars = new ArrayList<>();
        for (Path path : jars) {
            String identity = identity(path);
            if (!identities.add(identity)) { System.err.println("[WARN] " + path + " is skipped, because another plugin file has the same name"); continue; }
            LoadedPlugin existing = plugins.get(identity);
            if (existing != null) { results.add(result(identity, existing.enabled(), new JsonArray(), "plugin already loaded")); continue; }
            if (paper != null && paper.contains(identity)) { results.add(result(identity, true, new JsonArray(), "plugin already loaded")); continue; }
            if (plugins.size() + paperJars.size() + (paper == null ? 0 : paper.size()) >= MAX_PLUGINS) { results.add(result(identity, false, new JsonArray(), "plugin count limit reached")); continue; }
            try {
                boolean paperPlugin;
                try (JarFile jar = new JarFile(path.toFile())) { paperPlugin = jar.getJarEntry("plugin.yml") != null || jar.getJarEntry("paper-plugin.yml") != null; }
                if (paperPlugin && Files.size(path) > MAX_PAPER_PLUGIN_BYTES) throw new IOException("plugin JAR exceeds 256 MiB");
                if (paperPlugin) paperJars.add(path); else results.add(load(path, identity, serverVersion));
            } catch (IOException failure) {
                results.add(result(identity, false, new JsonArray(), Wire.error(failure)));
            }
        }
        if (!paperJars.isEmpty()) {
            try {
                if (paper != null) throw new IllegalStateException("Bukkit plugins load only while the server starts");
                paper = new PaperSupport(root(directory), nativeTransport);
                results.addAll(paper.load(paperJars));
            } catch (RuntimeException | LinkageError failure) {
                for (Path path : paperJars) results.add(result(identity(path), false, new JsonArray(), "Paper bridge unavailable: " + Wire.error(failure)));
            }
        }
        return results;
    }

    private static Path root(Path directory) {
        Path parent = directory.toAbsolutePath().getParent();
        return directory.endsWith(Path.of("plugins", "java-plugins")) && parent != null && parent.getParent() != null ? parent.getParent() : directory;
    }

    private JsonObject load(Path path, String name, String serverVersion) {
        LoadedPlugin existing = plugins.get(name);
        if (existing != null) return result(name, existing.enabled(), new JsonArray(), "plugin already loaded");
        URLClassLoader loader = null;
        try {
            if (plugins.size() >= MAX_PLUGINS) throw new IllegalArgumentException("plugin count limit reached");
            if (Files.size(path) > MAX_PLUGIN_BYTES) throw new IOException("plugin JAR exceeds 16 MiB");
            String entry;
            try (JarFile jar = new JarFile(path.toFile(), true)) {
                Manifest manifest = jar.getManifest();
                if (manifest == null || (entry = manifest.getMainAttributes().getValue("Zerqon-Plugin")) == null) {
                    throw new IllegalArgumentException("missing Zerqon-Plugin manifest entry; this host accepts the Zerqon API only");
                }
                if (!"1".equals(manifest.getMainAttributes().getValue("Zerqon-API"))) throw new IllegalArgumentException("unsupported Zerqon-API; expected 1");
                if (!entry.matches("[A-Za-z_$][A-Za-z0-9_$.]{0,255}")) throw new IllegalArgumentException("invalid plugin entry class");
            }
            loader = new URLClassLoader("zerqon-" + name, new URL[] { path.toUri().toURL() }, Plugin.class.getClassLoader());
            Plugin instance = construct(entry, loader);
            LoadedPlugin loaded = new LoadedPlugin(name, loader, instance);
            JsonObject result = invoke(loaded, new Event.Enable(serverVersion));
            if (loaded.enabled()) plugins.put(name, loaded);
            return result;
        } catch (Exception | LinkageError | AssertionError error) {
            if (loader != null) closeLoader(loader, error);
            Throwable cause = error instanceof InvocationTargetException target && target.getCause() != null ? target.getCause() : error;
            return result(name, false, new JsonArray(), Wire.error(cause));
        }
    }

    private static Plugin construct(String entry, URLClassLoader loader) throws ReflectiveOperationException {
        Thread thread = Thread.currentThread();
        ClassLoader previous = thread.getContextClassLoader();
        try {
            thread.setContextClassLoader(loader);
            Class<? extends Plugin> type = Class.forName(entry, false, loader).asSubclass(Plugin.class);
            return type.getConstructor().newInstance();
        } finally {
            thread.setContextClassLoader(previous);
        }
    }

    private JsonArray reviewAnvil(JsonObject request) {
        Wire.fields(request, "id", "op", "uuid", "item", "cost", "creative", "take", "enchantments");
        UUID player = UUID.fromString(Wire.string(request, "uuid", 36));
        String item = Wire.string(request, "item", 256);
        boolean creative = Wire.bool(request, "creative");
        boolean take = Wire.bool(request, "take");
        int count = Wire.signedInteger(request, "enchantments", 0, 65536);
        long cost = Wire.integer(request, "cost", 1, 0xffff_ffffL);
        JsonArray results = new JsonArray();
        Thread thread = Thread.currentThread();
        ClassLoader previous = thread.getContextClassLoader();
        for (LoadedPlugin plugin : plugins.values()) {
            if (!plugin.enabled() || !(plugin.instance instanceof AnvilListener listener)) continue;
            try {
                thread.setContextClassLoader(plugin.loader);
                long decision = listener.reviewAnvil(new AnvilListener.Offer(player, item, count, cost, creative, take));
                if (decision < 0 || decision > 0xffff_ffffL || (take && decision != cost)) decision = 0;
                JsonObject result = result(plugin.name, true, new JsonArray(), null);
                result.addProperty("anvil_cost", decision);
                results.add(result);
                if (decision == 0) break;
                cost = decision;
            } catch (Exception | LinkageError | AssertionError error) {
                if (error instanceof InterruptedException) thread.interrupt();
                // Keep the listener registered. Silently skipping it on retry could bypass a veto.
                results.add(result(plugin.name, true, new JsonArray(), Wire.error(error)));
                break;
            } finally {
                thread.setContextClassLoader(previous);
            }
        }
        return results;
    }

    private JsonArray dispatch(String target, Event event) {
        JsonArray results = new JsonArray();
        if (target != null) {
            LoadedPlugin plugin = plugins.get(target);
            if (plugin == null) throw new IllegalArgumentException("plugin not found: " + target);
            if (plugin.enabled()) results.add(invoke(plugin, event));
            else results.add(result(target, false, new JsonArray(), "plugin is disabled: " + plugin.error));
        } else {
            for (LoadedPlugin plugin : plugins.values()) if (plugin.enabled()) results.add(invoke(plugin, event));
        }
        return results;
    }

    private JsonObject invoke(LoadedPlugin plugin, Event event) {
        Thread thread = Thread.currentThread();
        ClassLoader previous = thread.getContextClassLoader();
        var scope = nativeTransport.bind(plugin.name);
        try {
            thread.setContextClassLoader(plugin.loader);
            if (event instanceof Event.Command command && plugin.permissions.containsKey(command.command()) && !command.operator() && command.senderKind() != Event.SenderKind.CONSOLE) {
                return result(plugin.name, true, Wire.actions(List.of(new io.github.teighto.zerqon.api.Action.Reply("Permission denied")), event), null);
            }
            JsonArray actions = Wire.actions(plugin.instance.onEvent(event), event);
            if (event instanceof Event.Enable) {
                for (JsonElement action : actions) {
                    JsonObject value = action.getAsJsonObject();
                    if (value.get("action").getAsString().equals("register_command") && !value.get("permission").isJsonNull()) plugin.permissions.put(value.get("name").getAsString(), value.get("permission").getAsString());
                }
            }
            return result(plugin.name, true, actions, null);
        } catch (Exception | LinkageError | AssertionError error) {
            if (error instanceof InterruptedException) thread.interrupt();
            plugin.error = Wire.error(error);
            plugin.instance = null;
            closeLoader(plugin.loader, error);
            return result(plugin.name, false, new JsonArray(), plugin.error);
        } finally {
            scope.close();
            thread.setContextClassLoader(previous);
        }
    }

    private JsonArray shutdown() {
        JsonArray results = new JsonArray();
        for (LoadedPlugin plugin : plugins.values()) {
            JsonObject result = plugin.enabled() ? invoke(plugin, new Event.Disable()) : result(plugin.name, false, new JsonArray(), plugin.error);
            plugin.instance = null;
            try {
                plugin.loader.close();
            } catch (IOException error) {
                result.addProperty("error", Wire.error(error));
                System.err.println("Java plugin " + plugin.name + ": " + Wire.error(error));
            }
            result.addProperty("enabled", false);
            results.add(result);
        }
        plugins.clear();
        if (paper != null) results.addAll(paper.shutdown());
        return results;
    }

    @Override
    public void close() {
        shutdown();
    }

    private static void closeLoader(URLClassLoader loader, Throwable original) {
        try {
            loader.close();
        } catch (IOException failure) {
            original.addSuppressed(failure);
            System.err.println("Java plugin classloader close failed: " + Wire.error(failure));
        }
    }

    private static JsonObject response(JsonElement id, boolean ok, JsonArray results) {
        JsonObject response = new JsonObject();
        response.add("id", id);
        response.addProperty("ok", ok);
        response.add("results", results);
        return response;
    }

    static JsonObject result(String name, boolean enabled, JsonArray actions, String error) {
        JsonObject result = new JsonObject();
        result.addProperty("name", name);
        result.addProperty("enabled", enabled);
        result.add("actions", actions);
        if (error != null) result.addProperty("error", error);
        return result;
    }

    private static final class LoadedPlugin {
        private final String name;
        private final URLClassLoader loader;
        private Plugin instance;
        private String error;
        private final Map<String, String> permissions = new TreeMap<>();

        private LoadedPlugin(String name, URLClassLoader loader, Plugin instance) {
            this.name = name;
            this.loader = loader;
            this.instance = instance;
        }

        private boolean enabled() { return instance != null; }
    }
}
