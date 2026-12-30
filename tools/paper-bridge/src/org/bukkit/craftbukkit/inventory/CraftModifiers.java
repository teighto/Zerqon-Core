package org.bukkit.craftbukkit.inventory;

import com.google.common.collect.LinkedHashMultimap;
import com.google.common.collect.Multimap;
import com.google.gson.JsonArray;
import com.google.gson.JsonElement;
import com.google.gson.JsonObject;
import org.bukkit.NamespacedKey;
import org.bukkit.Registry;
import org.bukkit.attribute.Attribute;
import org.bukkit.attribute.AttributeModifier;
import org.bukkit.inventory.EquipmentSlotGroup;

/** Attribute modifiers as the server writes them. */
public final class CraftModifiers {
    private static final String[] OPERATIONS = {"add_value", "add_multiplied_base", "add_multiplied_total"};

    private CraftModifiers() {}

    public static AttributeModifier read(JsonObject value) {
        String name = value.get("operation").getAsString();
        AttributeModifier.Operation operation = AttributeModifier.Operation.ADD_NUMBER;
        for (int index = 0; index < OPERATIONS.length; index++) if (OPERATIONS[index].equals(name)) operation = AttributeModifier.Operation.values()[index];
        EquipmentSlotGroup slot = value.has("slot") ? EquipmentSlotGroup.getByName(value.get("slot").getAsString()) : null;
        return new AttributeModifier(NamespacedKey.fromString(value.get("id").getAsString()), value.get("amount").getAsDouble(), operation, slot == null ? EquipmentSlotGroup.ANY : slot);
    }
    /** Without the place where an item has to be. */
    public static JsonObject write(AttributeModifier modifier) {
        JsonObject value = new JsonObject();
        value.addProperty("id", modifier.getKey().toString());
        value.addProperty("amount", modifier.getAmount());
        value.addProperty("operation", OPERATIONS[modifier.getOperation().ordinal()]);
        return value;
    }
    static Multimap<Attribute, AttributeModifier> readAll(JsonElement values) {
        Multimap<Attribute, AttributeModifier> read = LinkedHashMultimap.create();
        if (values == null || !values.isJsonArray()) return read;
        for (JsonElement entry : values.getAsJsonArray()) {
            JsonObject value = entry.getAsJsonObject();
            Attribute attribute = Registry.ATTRIBUTE.get(NamespacedKey.fromString(value.get("type").getAsString()));
            if (attribute != null) read.put(attribute, read(value));
        }
        return read;
    }
    static JsonArray writeAll(Multimap<Attribute, AttributeModifier> modifiers) {
        JsonArray written = new JsonArray();
        modifiers.forEach((attribute, modifier) -> {
            JsonObject value = write(modifier);
            value.addProperty("type", attribute.getKey().toString());
            value.addProperty("slot", modifier.getSlotGroup().toString());
            written.add(value);
        });
        return written;
    }
}
