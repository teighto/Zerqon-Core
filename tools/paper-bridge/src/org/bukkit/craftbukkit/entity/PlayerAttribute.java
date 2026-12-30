package org.bukkit.craftbukkit.entity;

import com.google.gson.JsonArray;
import com.google.gson.JsonElement;
import com.google.gson.JsonObject;
import java.util.ArrayList;
import java.util.Collection;
import java.util.List;
import java.util.Map;
import java.util.UUID;
import net.kyori.adventure.key.Key;
import org.bukkit.NamespacedKey;
import org.bukkit.attribute.Attribute;
import org.bukkit.attribute.AttributeInstance;
import org.bukkit.attribute.AttributeModifier;
import org.bukkit.craftbukkit.inventory.CraftModifiers;

/** One attribute of a player: the base and the modifiers from items, effects, commands and plugins. */
@SuppressWarnings({"deprecation", "removal"})
public final class PlayerAttribute implements AttributeInstance {
    /** The usual base, the smallest and the largest value. */
    public record Limits(double base, double least, double most) {}

    private static volatile Map<String, Limits> known = Map.of();
    private final CraftPlayer player;
    private final Attribute attribute;
    private final Limits limits;

    private PlayerAttribute(CraftPlayer player, Attribute attribute, Limits limits) { this.player = player; this.attribute = attribute; this.limits = limits; }
    /** Values by attribute name; players lack the attributes that are not here. */
    public static void load(Map<String, Limits> values) { known = Map.copyOf(values); }
    static PlayerAttribute of(CraftPlayer player, Attribute attribute) {
        Limits limits = known.get(attribute.getKey().toString());
        return limits == null ? null : new PlayerAttribute(player, attribute, limits);
    }

    private JsonObject changed() {
        JsonElement all = player.state().get("attributes");
        JsonElement own = all == null ? null : all.getAsJsonObject().get(attribute.getKey().toString());
        return own == null ? null : own.getAsJsonObject();
    }
    private JsonArray modifiers() { JsonObject own = changed(); return own == null ? new JsonArray() : own.getAsJsonArray("modifiers"); }
    /** Shows the change at once to later reads and sends it. */
    private void change(double base, JsonArray modifiers, String edit, JsonElement value) {
        JsonObject own = new JsonObject();
        own.addProperty("base", base);
        own.add("modifiers", modifiers);
        player.attribute(attribute.getKey().toString(), own, edit, value);
    }

    @Override public Attribute getAttribute() { return attribute; }
    @Override public double getDefaultValue() { return attribute.getKey().getKey().equals("movement_speed") ? 0.7 : attribute.getKey().getKey().equals("attack_damage") ? 2 : limits.base(); }
    @Override public double getBaseValue() { JsonObject own = changed(); return own == null ? limits.base() : own.get("base").getAsDouble(); }
    @Override public void setBaseValue(double value) {
        if (!Double.isFinite(value)) throw new IllegalArgumentException("Attribute value must be finite: " + value);
        change(value, modifiers(), "base", new com.google.gson.JsonPrimitive(value));
    }
    @Override public Collection<AttributeModifier> getModifiers() {
        List<AttributeModifier> read = new ArrayList<>();
        for (JsonElement modifier : modifiers()) read.add(CraftModifiers.read(modifier.getAsJsonObject()));
        return read;
    }
    @Override public AttributeModifier getModifier(Key key) {
        for (AttributeModifier modifier : getModifiers()) if (modifier.getKey().asString().equals(key.asString())) return modifier;
        return null;
    }
    @Override public void removeModifier(Key key) {
        JsonArray kept = new JsonArray();
        boolean found = false;
        for (JsonElement modifier : modifiers()) {
            if (modifier.getAsJsonObject().get("id").getAsString().equals(key.asString())) found = true;
            else kept.add(modifier);
        }
        if (found) change(getBaseValue(), kept, "remove", new com.google.gson.JsonPrimitive(key.asString()));
    }
    // CraftBukkit keeps modifiers with an old random id under the id as a name.
    @Override public AttributeModifier getModifier(UUID id) { return getModifier(NamespacedKey.minecraft(id.toString())); }
    @Override public void removeModifier(UUID id) { removeModifier(NamespacedKey.minecraft(id.toString())); }
    @Override public void removeModifier(AttributeModifier modifier) { removeModifier(modifier.getKey()); }
    @Override public void addModifier(AttributeModifier modifier) { add(modifier, "add"); }
    @Override public void addTransientModifier(AttributeModifier modifier) { add(modifier, "add_transient"); }
    private void add(AttributeModifier modifier, String edit) {
        if (getModifier(modifier.getKey()) != null) throw new IllegalArgumentException("Modifier is already applied on this attribute!");
        JsonObject written = CraftModifiers.write(modifier);
        JsonArray more = modifiers().deepCopy();
        more.add(written);
        change(getBaseValue(), more, edit, written);
    }
    @Override public double getValue() {
        double base = getBaseValue();
        for (AttributeModifier modifier : getModifiers()) if (modifier.getOperation() == AttributeModifier.Operation.ADD_NUMBER) base += modifier.getAmount();
        double value = base;
        for (AttributeModifier modifier : getModifiers()) if (modifier.getOperation() == AttributeModifier.Operation.ADD_SCALAR) value += base * modifier.getAmount();
        for (AttributeModifier modifier : getModifiers()) if (modifier.getOperation() == AttributeModifier.Operation.MULTIPLY_SCALAR_1) value *= 1 + modifier.getAmount();
        return Math.clamp(value, limits.least(), limits.most());
    }
}
