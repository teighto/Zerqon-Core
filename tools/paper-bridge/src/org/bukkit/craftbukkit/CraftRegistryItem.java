package org.bukkit.craftbukkit;

import io.github.teighto.zerqon.paper.Stubs;
import java.util.Locale;
import org.bukkit.Keyed;
import org.bukkit.NamespacedKey;

/** A registry entry that plugins mostly compare and print: sounds, biomes, attributes and others. */
public abstract class CraftRegistryItem implements Keyed {
    private final NamespacedKey key;
    private final int ordinal;

    protected CraftRegistryItem(NamespacedKey key, int ordinal) { this.key = key; this.ordinal = ordinal; }

    @Override public final NamespacedKey getKey() { return key; }
    public final String name() { return name(key); }
    public final int ordinal() { return ordinal; }
    @Override public String toString() { return name(); }

    protected Object dispatch(String method, Object[] arguments) { return answer(this, key, ordinal, method, arguments); }

    static String name(NamespacedKey key) {
        String name = key.getKey().toUpperCase(Locale.ROOT).replace('.', '_').replace('/', '_');
        return key.getNamespace().equals(NamespacedKey.MINECRAFT) ? name : key.toString();
    }

    static Object answer(Object self, NamespacedKey key, int ordinal, String method, Object[] arguments) {
        return switch (method) {
            case "getKey", "key" -> key;
            case "name", "getName" -> name(key);
            case "ordinal", "getId" -> ordinal;
            case "compareTo" -> Integer.compare(ordinal, ((CraftRegistryItem) arguments[0]).ordinal());
            case "isEnabledByFeature" -> true;
            case "translationKey", "getTranslationKey" -> key.getNamespace() + "." + key.getKey();
            default -> throw Stubs.unsupported(self.getClass().getName().replaceFirst("\\$Complete\\d+$", "") + "." + method + " of " + key);
        };
    }
}
