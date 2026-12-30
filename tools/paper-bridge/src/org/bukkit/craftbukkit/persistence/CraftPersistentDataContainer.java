package org.bukkit.craftbukkit.persistence;

import io.github.teighto.zerqon.paper.Nbt;
import java.util.ArrayList;
import java.util.Arrays;
import java.util.LinkedHashMap;
import java.util.LinkedHashSet;
import java.util.List;
import java.util.Map;
import java.util.Objects;
import java.util.Set;
import net.kyori.adventure.key.Key;
import org.bukkit.NamespacedKey;
import org.bukkit.persistence.ListPersistentDataType;
import org.bukkit.persistence.PersistentDataAdapterContext;
import org.bukkit.persistence.PersistentDataContainer;
import org.bukkit.persistence.PersistentDataType;

/** Plugin values under their keys, in the form the game saves them. */
@SuppressWarnings({"unchecked", "rawtypes"})
public final class CraftPersistentDataContainer implements PersistentDataContainer {
    private final Map<String, Object> values;
    private final Runnable changed;

    public CraftPersistentDataContainer() { this(new LinkedHashMap<>(), () -> {}); }
    public CraftPersistentDataContainer(Map<String, Object> values, Runnable changed) { this.values = values; this.changed = changed; }
    public Map<String, Object> raw() { return values; }

    private static Object store(PersistentDataType type, Object primitive) {
        if (type instanceof ListPersistentDataType list) { List<Object> stored = new ArrayList<>(); for (Object element : (List<?>) primitive) stored.add(store(list.elementType(), element)); return stored; }
        return switch (primitive) {
            case CraftPersistentDataContainer container -> Nbt.copy(container.values);
            case PersistentDataContainer[] containers -> { List<Object> stored = new ArrayList<>(); for (PersistentDataContainer container : containers) stored.add(Nbt.copy(((CraftPersistentDataContainer) container).values)); yield stored; }
            default -> Nbt.copy(primitive);
        };
    }
    private static Object load(PersistentDataType type, Object stored) {
        if (type instanceof ListPersistentDataType list) {
            if (!(stored instanceof List<?> elements)) return null;
            List<Object> result = new ArrayList<>();
            for (Object element : elements) { Object loaded = load(list.elementType(), element); if (loaded == null) return null; result.add(loaded); }
            return result;
        }
        Class<?> primitive = type.getPrimitiveType();
        if (stored instanceof Map map && primitive.isAssignableFrom(PersistentDataContainer.class)) return new CraftPersistentDataContainer((Map<String, Object>) Nbt.copy(map), () -> {});
        if (stored instanceof List<?> list && primitive == PersistentDataContainer[].class) return list.stream().map(element -> new CraftPersistentDataContainer((Map<String, Object>) Nbt.copy(element), () -> {})).toArray(PersistentDataContainer[]::new);
        return primitive.isInstance(stored) ? Nbt.copy(stored) : null;
    }

    @Override public <P, C> void set(NamespacedKey key, PersistentDataType<P, C> type, C value) {
        Objects.requireNonNull(key, "key"); Objects.requireNonNull(value, "value");
        values.put(key.toString(), store(type, type.toPrimitive(value, getAdapterContext())));
        changed.run();
    }
    @Override public void remove(NamespacedKey key) { if (values.remove(key.toString()) != null) changed.run(); }
    @Override public <P, C> boolean has(NamespacedKey key, PersistentDataType<P, C> type) { Object stored = values.get(key.toString()); return stored != null && load(type, stored) != null; }
    @Override public boolean has(NamespacedKey key) { return values.containsKey(key.toString()); }
    @Override public <P, C> C get(NamespacedKey key, PersistentDataType<P, C> type) {
        Object stored = values.get(key.toString());
        if (stored == null) return null;
        Object primitive = load(type, stored);
        if (primitive == null) throw new IllegalArgumentException("The value of " + key + " is not a " + type.getPrimitiveType().getSimpleName());
        return type.fromPrimitive((P) primitive, getAdapterContext());
    }
    @Override public <P, C> C getOrDefault(NamespacedKey key, PersistentDataType<P, C> type, C fallback) { return has(key, type) ? get(key, type) : fallback; }
    @Override public PersistentDataType<?, ?> getPrimitiveStorageType(Key key) {
        Object stored = values.get(key.asString());
        return stored == null ? null : switch (Nbt.type(stored)) {
            case 1 -> PersistentDataType.BYTE; case 2 -> PersistentDataType.SHORT; case 3 -> PersistentDataType.INTEGER; case 4 -> PersistentDataType.LONG;
            case 5 -> PersistentDataType.FLOAT; case 6 -> PersistentDataType.DOUBLE; case 7 -> PersistentDataType.BYTE_ARRAY; case 8 -> PersistentDataType.STRING;
            case 10 -> PersistentDataType.TAG_CONTAINER; case 11 -> PersistentDataType.INTEGER_ARRAY; case 12 -> PersistentDataType.LONG_ARRAY; default -> null;
        };
    }
    @Override public Set<NamespacedKey> getKeys() { Set<NamespacedKey> keys = new LinkedHashSet<>(); for (String key : values.keySet()) { NamespacedKey parsed = NamespacedKey.fromString(key); if (parsed != null) keys.add(parsed); } return keys; }
    @Override public boolean isEmpty() { return values.isEmpty(); }
    @Override public int getSize() { return values.size(); }
    @Override public void copyTo(PersistentDataContainer other, boolean replace) {
        CraftPersistentDataContainer target = (CraftPersistentDataContainer) other;
        values.forEach((key, value) -> { if (replace || !target.values.containsKey(key)) target.values.put(key, Nbt.copy(value)); });
        target.changed.run();
    }
    @Override public PersistentDataAdapterContext getAdapterContext() { return CraftPersistentDataContainer::new; }
    @Override public byte[] serializeToBytes() { return Nbt.write(values); }
    @Override public void readFromBytes(byte[] bytes, boolean clear) { if (clear) values.clear(); values.putAll(Nbt.read(bytes)); changed.run(); }
    @Override public boolean equals(Object value) { return value instanceof CraftPersistentDataContainer other && Arrays.equals(Nbt.write(values), Nbt.write(other.values)); }
    @Override public int hashCode() { return Arrays.hashCode(Nbt.write(values)); }
    @Override public String toString() { return "CraftPersistentDataContainer" + values.keySet(); }
}
