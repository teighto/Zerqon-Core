package io.github.teighto.zerqon.paper;

import io.papermc.paper.plugin.configuration.PluginMeta;
import io.papermc.paper.plugin.provider.classloader.ConfiguredPluginClassLoader;
import io.papermc.paper.plugin.provider.classloader.PluginClassLoaderGroup;
import java.io.IOException;
import java.io.InputStream;
import java.net.MalformedURLException;
import java.net.URL;
import java.net.URLClassLoader;
import java.nio.file.Path;
import java.security.CodeSource;
import java.util.List;
import java.util.jar.JarFile;
import java.util.jar.Manifest;
import org.bukkit.Server;
import org.bukkit.plugin.PluginDescriptionFile;
import org.bukkit.plugin.java.JavaPlugin;

/** Classes of one plugin. Old bytecode is adapted while it loads, see {@link OldBytecode}. */
@SuppressWarnings({"deprecation", "removal"})
final class BridgeClassLoader extends URLClassLoader implements ConfiguredPluginClassLoader {
    static { registerAsParallelCapable(); }
    private final Path file;
    private final Path data;
    private final PluginDescriptionFile meta;
    private final Server server;
    private final PaperBridge bridge;
    private final URLClassLoader libraries;
    private final JarFile jar;
    private final URL source;
    private final Manifest manifest;
    private JavaPlugin plugin;

    BridgeClassLoader(Path file, Path data, PluginDescriptionFile meta, Server server, PaperBridge bridge, List<Path> libraries) throws IOException {
        super(meta.getName(), new URL[]{file.toUri().toURL()}, BridgeClassLoader.class.getClassLoader());
        this.file = file; this.data = data; this.meta = meta; this.server = server; this.bridge = bridge;
        source = file.toUri().toURL();
        jar = new JarFile(file.toFile(), true, java.util.zip.ZipFile.OPEN_READ, JarFile.runtimeVersion());
        manifest = jar.getManifest();
        this.libraries = libraries.isEmpty() ? null : new URLClassLoader(libraries.stream().map(BridgeClassLoader::url).toArray(URL[]::new), getParent());
    }
    private static URL url(Path path) { try { return path.toUri().toURL(); } catch (MalformedURLException impossible) { throw new IllegalArgumentException(impossible); } }

    JavaPlugin create() throws ReflectiveOperationException {
        var constructor = loadClass(meta.getMain()).asSubclass(JavaPlugin.class).getDeclaredConstructor();
        constructor.trySetAccessible();
        return constructor.newInstance();
    }
    PluginDescriptionFile description() { return meta; }
    @Override public PluginMeta getConfiguration() { return meta; }

    @Override protected Class<?> loadClass(String name, boolean resolve) throws ClassNotFoundException { return loadClass(name, resolve, true, true); }
    @Override public Class<?> loadClass(String name, boolean resolve, boolean checkGlobal, boolean checkLibraries) throws ClassNotFoundException {
        try { return super.loadClass(name, resolve); } catch (ClassNotFoundException missing) {
            if (checkLibraries && libraries != null) try { return libraries.loadClass(name); } catch (ClassNotFoundException next) { missing.addSuppressed(next); }
            Class<?> found = checkGlobal ? bridge.shared(name, this) : null;
            if (found != null) return found;
            throw missing;
        }
    }
    /** This plugin's own class, or null. */
    Class<?> own(String name) {
        synchronized (getClassLoadingLock(name)) {
            Class<?> loaded = findLoadedClass(name);
            if (loaded != null) return loaded;
            try { return findClass(name); } catch (ClassNotFoundException missing) { return null; }
        }
    }

    @Override protected Class<?> findClass(String name) throws ClassNotFoundException {
        if (name.equals(WorldEditAdapter.NAME)) { byte[] own = WorldEditAdapter.generate(this); return defineClass(name, own, 0, own.length); }
        var entry = jar.getJarEntry(name.replace('.', '/') + ".class");
        if (entry == null) return super.findClass(name);
        byte[] bytes;
        try (InputStream stream = jar.getInputStream(entry)) { bytes = OldBytecode.adapt(stream.readAllBytes(), name); }
        catch (IOException failure) { throw new ClassNotFoundException(name, failure); }
        int dot = name.lastIndexOf('.');
        if (dot > 0 && getDefinedPackage(name.substring(0, dot)) == null) {
            try {
                if (manifest != null) definePackage(name.substring(0, dot), manifest, source); else definePackage(name.substring(0, dot), null, null, null, null, null, null, null);
            } catch (IllegalArgumentException raced) { if (getDefinedPackage(name.substring(0, dot)) == null) throw raced; }
        }
        return defineClass(name, bytes, 0, bytes.length, new CodeSource(source, entry.getCodeSigners()));
    }

    @Override public void init(JavaPlugin value) {
        bridge.checkThread();
        if (plugin != null) throw new IllegalStateException("Plugin already initialized");
        plugin = value;
        value.init(server, meta, data.toFile(), file.toFile(), this, meta, com.destroystokyo.paper.utils.PaperPluginLogger.getLogger(meta));
    }
    @Override public JavaPlugin getPlugin() { return plugin; }
    @Override public PluginClassLoaderGroup getGroup() { return null; }
    @Override public void close() throws IOException { try (jar; libraries) { super.close(); } }
}
