package org.bukkit.craftbukkit.boss;

import com.google.gson.JsonArray;
import java.util.EnumSet;
import java.util.LinkedHashMap;
import java.util.List;
import java.util.Map;
import java.util.Set;
import java.util.UUID;
import net.kyori.adventure.text.Component;
import net.kyori.adventure.text.serializer.legacy.LegacyComponentSerializer;
import org.bukkit.boss.BarColor;
import org.bukkit.boss.BarFlag;
import org.bukkit.boss.BarStyle;
import org.bukkit.boss.BossBar;
import org.bukkit.craftbukkit.entity.CraftPlayer;
import org.bukkit.entity.Player;

/** A bar at the top of the screen. Each change is one message to every viewer. */
@SuppressWarnings({"deprecation", "removal"})
public final class CraftBossBar implements BossBar {
    private final UUID id = UUID.randomUUID();
    private final Map<UUID, CraftPlayer> players = new LinkedHashMap<>();
    private final Set<BarFlag> flags = EnumSet.noneOf(BarFlag.class);
    private Component title;
    private BarColor color;
    private BarStyle style;
    private double progress = 1;
    private boolean visible = true;

    public CraftBossBar(String title, BarColor color, BarStyle style, BarFlag... flags) { this(title == null ? Component.empty() : LegacyComponentSerializer.legacySection().deserialize(title), color, style); this.flags.addAll(List.of(flags)); }
    CraftBossBar(Component title, BarColor color, BarStyle style) { this.title = title; this.color = color; this.style = style; }

    private void show(CraftPlayer player) {
        JsonArray names = new JsonArray();
        flags.forEach(flag -> names.add(flag.name().toLowerCase(java.util.Locale.ROOT)));
        player.send("boss_bar", "bar", id, "title", title, "progress", progress, "color", color.name().toLowerCase(java.util.Locale.ROOT), "style", style.name().toLowerCase(java.util.Locale.ROOT), "flags", names);
    }
    private void hide(CraftPlayer player) { player.send("remove_boss_bar", "bar", id); }
    private synchronized void changed() { if (visible) players.values().forEach(this::show); }
    void look(Component text, float value, BarColor tint, BarStyle notches, Set<BarFlag> effects) { title = text; progress = value; color = tint; style = notches; flags.clear(); flags.addAll(effects); changed(); }

    @Override public String getTitle() { return LegacyComponentSerializer.legacySection().serialize(title); }
    @Override public void setTitle(String text) { title = text == null ? Component.empty() : LegacyComponentSerializer.legacySection().deserialize(text); changed(); }
    @Override public BarColor getColor() { return color; }
    @Override public void setColor(BarColor value) { color = value; changed(); }
    @Override public BarStyle getStyle() { return style; }
    @Override public void setStyle(BarStyle value) { style = value; changed(); }
    @Override public void addFlag(BarFlag flag) { if (flags.add(flag)) changed(); }
    @Override public void removeFlag(BarFlag flag) { if (flags.remove(flag)) changed(); }
    @Override public boolean hasFlag(BarFlag flag) { return flags.contains(flag); }
    @Override public double getProgress() { return progress; }
    @Override public void setProgress(double value) { if (!(value >= 0 && value <= 1)) throw new IllegalArgumentException("Progress must be between 0.0 and 1.0 (" + value + ")"); if (value != progress) { progress = value; changed(); } }
    @Override public synchronized void addPlayer(Player player) { CraftPlayer own = (CraftPlayer) player; if (players.put(player.getUniqueId(), own) != own && visible) show(own); }
    @Override public synchronized void removePlayer(Player player) { CraftPlayer own = players.remove(player.getUniqueId()); if (own != null && visible) hide(own); }
    @Override public synchronized void removeAll() { if (visible) players.values().forEach(this::hide); players.clear(); }
    @Override public synchronized List<Player> getPlayers() { return List.copyOf(players.values()); }
    @Override public boolean isVisible() { return visible; }
    @Override public synchronized void setVisible(boolean value) { if (value == visible) return; visible = value; players.values().forEach(value ? this::show : this::hide); }
    @Override public void show() { setVisible(true); }
    @Override public void hide() { setVisible(false); }
}
