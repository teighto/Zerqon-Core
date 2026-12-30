package org.bukkit.craftbukkit;

import io.github.teighto.zerqon.paper.GameData;
import io.github.teighto.zerqon.paper.Stubs;
import io.papermc.paper.registry.RegistryAccess;
import io.papermc.paper.registry.RegistryKey;
import io.papermc.paper.registry.tag.Tag;
import io.papermc.paper.registry.tag.TagKey;
import java.lang.reflect.Field;
import java.lang.reflect.ParameterizedType;
import java.lang.reflect.Type;
import java.util.Collection;
import java.util.Iterator;
import java.util.LinkedHashMap;
import java.util.List;
import java.util.Map;
import java.util.Objects;
import java.util.concurrent.ConcurrentHashMap;
import java.util.stream.Stream;
import org.bukkit.Keyed;
import org.bukkit.NamespacedKey;
import org.bukkit.Registry;
import org.bukkit.block.BlockType;
import org.bukkit.craftbukkit.block.CraftBlockType;
import org.bukkit.craftbukkit.inventory.CraftItemType;
import org.bukkit.inventory.ItemType;

/** One registry of the running version. Entries are created when a plugin first asks for them. */
public final class CraftRegistry<T extends Keyed> implements Registry<T> {
    private final Class<T> type;
    private final Map<String, Integer> names;
    private final Map<NamespacedKey, T> entries = new ConcurrentHashMap<>();

    private CraftRegistry(Class<T> type, String name) {
        this.type = type;
        List<String> known = GameData.get().registry(name);
        if (known == null) names = null;
        else {
            names = new LinkedHashMap<>();
            for (String entry : known) names.put(entry, names.size());
        }
        if (type.isEnum()) {
            for (T value : type.getEnumConstants()) {
                try { entries.put(value.getKey(), value); }
                catch (IllegalArgumentException | IllegalStateException unnamed) { continue; }
            }
        }
    }

    @Override public T get(NamespacedKey key) {
        Objects.requireNonNull(key, "key");
        T known = entries.get(key);
        if (known != null || type.isEnum()) return known;
        Integer index = names == null ? Integer.valueOf(entries.size()) : names.get(key.getKey());
        if (index == null || !key.getNamespace().equals(NamespacedKey.MINECRAFT)) return null;
        // Creating an entry may run the static initializer of its class, which asks for more entries.
        T created = create(key, index);
        T earlier = entries.putIfAbsent(key, created);
        return earlier == null ? created : earlier;
    }

    private T create(NamespacedKey key, int index) {
        if (type == BlockType.class) return type.cast(CraftBlockType.of(key));
        if (type == ItemType.class) return type.cast(CraftItemType.of(key));
        if (type == org.bukkit.inventory.MenuType.class) return type.cast(org.bukkit.craftbukkit.inventory.CraftMenuType.of(key));
        if (type == org.bukkit.damage.DamageType.class) return Stubs.handled(type, (self, method, arguments) -> {
            Object fact = RegistryFacts.answer(type, self, key, method, arguments);
            return fact != RegistryFacts.UNKNOWN ? fact : CraftRegistryItem.answer(self, key, index, method, arguments);
        });
        if (type.isInterface()) return type.cast(Stubs.create(CraftRegistryItem.class, List.of(type), key, index));
        return Stubs.handled(type, (self, method, arguments) -> {
            Object fact = RegistryFacts.answer(type, self, key, method, arguments);
            return fact != RegistryFacts.UNKNOWN ? fact : CraftRegistryItem.answer(self, key, index, method, arguments);
        });
    }

    private Collection<T> all() {
        if (!type.isEnum() && names != null) for (String name : names.keySet()) get(NamespacedKey.minecraft(name));
        return entries.values().stream().sorted(java.util.Comparator.comparingInt(this::order)).toList();
    }
    private int order(T value) {
        if (value instanceof Enum<?> constant) return constant.ordinal();
        NamespacedKey key = getKey(value);
        return names == null || key == null ? 0 : names.getOrDefault(key.getKey(), 0);
    }

    @Override public NamespacedKey getKey(T value) {
        for (var entry : entries.entrySet()) if (entry.getValue() == value) return entry.getKey();
        return null;
    }
    @Override public int size() { return type.isEnum() || names == null ? entries.size() : names.size(); }
    @Override public Stream<T> stream() { return all().stream(); }
    @Override public Stream<NamespacedKey> keyStream() { return stream().map(this::getKey); }
    @Override public Iterator<T> iterator() { return all().iterator(); }
    @Override public boolean hasTag(TagKey<T> key) { return false; }
    @Override public Tag<T> getTag(TagKey<T> key) { throw Stubs.unsupported("Registry.getTag(" + key.key() + ")"); }
    @Override public Collection<Tag<T>> getTags() { return List.of(); }

    /** Found by Paper through {@code META-INF/services}. */
    public static final class Access implements RegistryAccess {
        private static final Map<RegistryKey<?>, Class<?>> TYPES = types();
        private final Map<RegistryKey<?>, CraftRegistry<?>> registries = new ConcurrentHashMap<>();
        public Access() {}

        private static Map<RegistryKey<?>, Class<?>> types() {
            Map<RegistryKey<?>, Class<?>> result = new LinkedHashMap<>();
            for (Field field : RegistryKey.class.getFields()) {
                if (field.getType() != RegistryKey.class) continue;
                Type element = ((ParameterizedType) field.getGenericType()).getActualTypeArguments()[0];
                if (element instanceof ParameterizedType generic) element = generic.getRawType();
                try { result.put((RegistryKey<?>) field.get(null), (Class<?>) element); }
                catch (IllegalAccessException failure) { throw new IllegalStateException(failure); }
            }
            return result;
        }

        @SuppressWarnings("unchecked")
        @Override public <T extends Keyed> Registry<T> getRegistry(RegistryKey<T> key) {
            CraftRegistry<?> known = registries.get(key);
            if (known == null) {
                Class<?> type = TYPES.get(key);
                if (type == null) throw new java.util.NoSuchElementException("Unknown registry " + key);
                known = new CraftRegistry<>((Class<T>) type, key.key().value());
                CraftRegistry<?> earlier = registries.putIfAbsent(key, known);
                if (earlier != null) known = earlier;
            }
            return (Registry<T>) known;
        }
        @SuppressWarnings({"unchecked", "removal"})
        @Override public <T extends Keyed> Registry<T> getRegistry(Class<T> type) {
            for (var entry : TYPES.entrySet()) if (entry.getValue() == type) return getRegistry((RegistryKey<T>) entry.getKey());
            return null;
        }
    }
}
