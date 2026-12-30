package org.bukkit.craftbukkit.boss;

import java.util.EnumSet;
import java.util.Set;
import net.kyori.adventure.bossbar.BossBar;
import net.kyori.adventure.text.Component;
import org.bukkit.boss.BarColor;
import org.bukkit.boss.BarFlag;
import org.bukkit.boss.BarStyle;
import org.bukkit.craftbukkit.entity.CraftPlayer;

/** Shows an Adventure bar to one player and follows its changes. */
public final class BossBarBridge implements BossBar.Listener, AutoCloseable {
    private final BossBar source;
    private final CraftBossBar shown;
    public BossBarBridge(CraftPlayer player, BossBar source) {
        this.source = source;
        shown = new CraftBossBar(Component.empty(), BarColor.PINK, BarStyle.SOLID);
        update();
        shown.addPlayer(player);
        source.addListener(this);
    }
    private void update() {
        Set<BarFlag> flags = EnumSet.noneOf(BarFlag.class);
        for (BossBar.Flag flag : source.flags()) flags.add(switch (flag) { case DARKEN_SCREEN -> BarFlag.DARKEN_SKY; case PLAY_BOSS_MUSIC -> BarFlag.PLAY_BOSS_MUSIC; case CREATE_WORLD_FOG -> BarFlag.CREATE_FOG; });
        BarStyle style = switch (source.overlay()) { case PROGRESS -> BarStyle.SOLID; case NOTCHED_6 -> BarStyle.SEGMENTED_6; case NOTCHED_10 -> BarStyle.SEGMENTED_10; case NOTCHED_12 -> BarStyle.SEGMENTED_12; case NOTCHED_20 -> BarStyle.SEGMENTED_20; };
        shown.look(source.name(), source.progress(), BarColor.valueOf(source.color().name()), style, flags);
    }
    @Override public void bossBarNameChanged(BossBar bar, Component before, Component now) { update(); }
    @Override public void bossBarProgressChanged(BossBar bar, float before, float now) { update(); }
    @Override public void bossBarColorChanged(BossBar bar, BossBar.Color before, BossBar.Color now) { update(); }
    @Override public void bossBarOverlayChanged(BossBar bar, BossBar.Overlay before, BossBar.Overlay now) { update(); }
    @Override public void bossBarFlagsChanged(BossBar bar, Set<BossBar.Flag> added, Set<BossBar.Flag> removed) { update(); }
    @Override public void close() { source.removeListener(this); shown.removeAll(); }
}
