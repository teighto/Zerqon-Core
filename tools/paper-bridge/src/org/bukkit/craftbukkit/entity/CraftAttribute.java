package org.bukkit.craftbukkit.entity;

import java.util.Collection;
import java.util.List;
import java.util.UUID;
import java.util.function.DoubleConsumer;
import java.util.function.DoubleSupplier;
import net.kyori.adventure.key.Key;
import org.bukkit.attribute.Attribute;
import org.bukkit.attribute.AttributeInstance;
import org.bukkit.attribute.AttributeModifier;

/** A single value without modifiers. */
@SuppressWarnings({"deprecation", "removal"})
record CraftAttribute(Attribute getAttribute, double getDefaultValue, DoubleSupplier value, DoubleConsumer change) implements AttributeInstance {
    @Override public double getBaseValue() { return value.getAsDouble(); }
    @Override public void setBaseValue(double next) { change.accept(next); }
    @Override public double getValue() { return value.getAsDouble(); }
    @Override public Collection<AttributeModifier> getModifiers() { return List.of(); }
    @Override public AttributeModifier getModifier(Key key) { return null; }
    @Override public AttributeModifier getModifier(UUID id) { return null; }
    @Override public void removeModifier(Key key) {}
    @Override public void removeModifier(UUID id) {}
    @Override public void removeModifier(AttributeModifier modifier) {}
    @Override public void addModifier(AttributeModifier modifier) { throw CraftEntity.unsupported("AttributeInstance.addModifier"); }
    @Override public void addTransientModifier(AttributeModifier modifier) { addModifier(modifier); }
}
