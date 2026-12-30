package org.bukkit.craftbukkit;

import io.github.teighto.zerqon.paper.GameData;
import java.util.Collections;
import java.util.LinkedHashSet;
import java.util.Set;
import org.bukkit.Keyed;
import org.bukkit.Material;
import org.bukkit.NamespacedKey;
import org.bukkit.Registry;
import org.bukkit.Tag;

/** A vanilla tag. Members are resolved when the tag is first read. */
final class CraftTag<T extends Keyed> implements Tag<T> {
    private final NamespacedKey key;
    private final Set<String> names;
    private final Class<T> type;
    private Set<T> values;

    private CraftTag(NamespacedKey key, Set<String> names, Class<T> type) { this.key = key; this.names = names; this.type = type; }
    static <T extends Keyed> CraftTag<T> find(String registry, NamespacedKey key, Class<T> type) {
        Set<String> names = key.getNamespace().equals(NamespacedKey.MINECRAFT) ? GameData.get().tag(registry, key.getKey()) : null;
        return names == null ? null : new CraftTag<>(key, names, type);
    }
    @Override public NamespacedKey getKey() { return key; }
    @Override public boolean isTagged(T value) { return value.getKey().getNamespace().equals(NamespacedKey.MINECRAFT) && names.contains(value.getKey().getKey()); }
    @SuppressWarnings("removal")
    @Override public synchronized Set<T> getValues() {
        if (values == null) {
            Set<T> found = new LinkedHashSet<>();
            Registry<T> registry = type == Material.class ? null : io.papermc.paper.registry.RegistryAccess.registryAccess().getRegistry(type);
            for (String name : names) {
                T value = registry == null ? type.cast(Material.matchMaterial("minecraft:" + name)) : registry.get(NamespacedKey.minecraft(name));
                if (value != null) found.add(value);
            }
            values = Collections.unmodifiableSet(found);
        }
        return values;
    }
}
