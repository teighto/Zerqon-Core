package org.bukkit.craftbukkit.advancement;

import com.google.gson.JsonArray;
import com.google.gson.JsonElement;
import com.google.gson.JsonObject;
import io.papermc.paper.advancement.AdvancementDisplay;
import java.util.ArrayList;
import java.util.Collection;
import java.util.LinkedHashSet;
import java.util.List;
import net.kyori.adventure.text.Component;
import net.kyori.adventure.text.event.HoverEvent;
import net.kyori.adventure.text.format.NamedTextColor;
import net.kyori.adventure.text.serializer.gson.GsonComponentSerializer;
import org.bukkit.NamespacedKey;
import org.bukkit.advancement.Advancement;
import org.bukkit.advancement.AdvancementRequirement;
import org.bukkit.advancement.AdvancementRequirements;
import org.bukkit.craftbukkit.inventory.CraftItemStack;
import org.bukkit.inventory.ItemStack;

/** An advancement of the game, of a data pack or of a plugin. */
public final class CraftAdvancement implements Advancement {
    private final Advancements all;
    private final NamespacedKey key;
    private final String parent;
    private final List<String> criteria;
    private final List<List<String>> requirements = new ArrayList<>();
    private final Display display;

    CraftAdvancement(Advancements all, JsonObject data) {
        this.all = all;
        key = NamespacedKey.fromString(data.get("id").getAsString());
        parent = data.has("parent") && !data.get("parent").isJsonNull() ? data.get("parent").getAsString() : null;
        criteria = names(data.getAsJsonArray("criteria"));
        for (JsonElement group : data.getAsJsonArray("requirements")) requirements.add(names(group.getAsJsonArray()));
        JsonElement shown = data.get("display");
        display = shown == null || shown.isJsonNull() ? null : new Display(shown.getAsJsonObject());
    }

    private static List<String> names(JsonArray list) {
        List<String> names = new ArrayList<>();
        list.forEach(name -> names.add(name.getAsString()));
        return List.copyOf(names);
    }

    @Override public NamespacedKey getKey() { return key; }
    @Override public Collection<String> getCriteria() { return criteria; }
    @Override public AdvancementRequirements getRequirements() {
        List<AdvancementRequirement> groups = new ArrayList<>();
        for (List<String> names : requirements) groups.add(new Requirement(names));
        return () -> groups;
    }
    @Override public AdvancementDisplay getDisplay() { return display; }
    @Override public Component displayName() { return display == null ? Component.text(key.toString()) : display.displayName(); }
    @Override public Advancement getParent() { return parent == null ? null : all.get(parent); }
    @Override public Collection<Advancement> getChildren() {
        Collection<Advancement> children = new LinkedHashSet<>();
        for (CraftAdvancement other : all.list()) if (key.toString().equals(other.parent)) children.add(other);
        return children;
    }
    @Override public Advancement getRoot() {
        Advancement root = this;
        for (Advancement next = getParent(); next != null; next = next.getParent()) root = next;
        return root;
    }
    /** Whether these criteria are enough: one of every group. */
    boolean done(Collection<String> reached) {
        return !requirements.isEmpty() && requirements.stream().allMatch(group -> group.stream().anyMatch(reached::contains));
    }
    @Override public boolean equals(Object other) { return other instanceof CraftAdvancement same && same.key.equals(key); }
    @Override public int hashCode() { return key.hashCode(); }
    @Override public String toString() { return "CraftAdvancement{" + key + "}"; }

    private record Requirement(List<String> names) implements AdvancementRequirement {
        @Override public List<String> getRequiredCriteria() { return names; }
        @Override public boolean isStrict() { return names.size() == 1; }
    }

    private static final class Display implements AdvancementDisplay {
        private final JsonObject data;
        private final Component title;
        private final Component description;
        private final Frame frame;
        Display(JsonObject data) {
            this.data = data;
            title = GsonComponentSerializer.gson().deserializeFromTree(data.get("title"));
            description = GsonComponentSerializer.gson().deserializeFromTree(data.get("description"));
            frame = Frame.valueOf(data.get("frame").getAsString());
        }
        private boolean flag(String name) { return data.get(name).getAsBoolean(); }
        @Override public Frame frame() { return frame; }
        @Override public Component title() { return title; }
        @Override public Component description() { return description; }
        @Override public ItemStack icon() {
            JsonElement icon = data.get("icon");
            return icon == null || icon.isJsonNull() ? ItemStack.of(org.bukkit.Material.AIR) : CraftItemStack.read(icon);
        }
        @Override public boolean doesShowToast() { return flag("toast"); }
        @Override public boolean doesAnnounceToChat() { return flag("announce"); }
        @Override public boolean isHidden() { return flag("hidden"); }
        @Override public NamespacedKey backgroundPath() {
            JsonElement path = data.get("background");
            return path == null || path.isJsonNull() ? null : NamespacedKey.fromString(path.getAsString());
        }
        @Override public Component displayName() {
            NamedTextColor color = frame == Frame.CHALLENGE ? NamedTextColor.DARK_PURPLE : NamedTextColor.GREEN;
            Component hover = Component.text().append(title.colorIfAbsent(color)).append(Component.newline()).append(description).build();
            return Component.translatable("chat.square_brackets", color, title).hoverEvent(HoverEvent.showText(hover));
        }
    }
}
