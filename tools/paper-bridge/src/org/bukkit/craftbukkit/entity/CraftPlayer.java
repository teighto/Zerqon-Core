package org.bukkit.craftbukkit.entity;

import com.google.gson.JsonObject;
import io.github.teighto.zerqon.paper.PaperBridge;
import io.github.teighto.zerqon.paper.ServerView;
import io.github.teighto.zerqon.paper.Stubs;
import java.net.InetAddress;
import java.net.InetSocketAddress;
import java.net.UnknownHostException;
import java.time.Duration;
import java.util.Collection;
import java.util.HashMap;
import java.util.HashSet;
import java.util.LinkedHashMap;
import java.util.List;
import java.util.Locale;
import java.util.Map;
import java.util.Set;
import java.util.UUID;
import net.kyori.adventure.bossbar.BossBar;
import net.kyori.adventure.identity.Identity;
import net.kyori.adventure.sound.Sound;
import net.kyori.adventure.sound.SoundStop;
import net.kyori.adventure.text.Component;
import net.kyori.adventure.title.Title;
import net.kyori.adventure.title.TitlePart;
import net.md_5.bungee.api.chat.BaseComponent;
import org.bukkit.GameMode;
import org.bukkit.Location;
import org.bukkit.Material;
import org.bukkit.NamespacedKey;
import org.bukkit.SoundCategory;
import org.bukkit.Statistic;
import org.bukkit.World;
import org.bukkit.block.data.BlockData;
import org.bukkit.craftbukkit.CraftServer;
import org.bukkit.craftbukkit.CraftWorld;
import org.bukkit.craftbukkit.inventory.CraftInventoryPlayer;
import org.bukkit.craftbukkit.inventory.CraftInventoryView;
import org.bukkit.craftbukkit.inventory.Menus;
import org.bukkit.entity.Entity;
import org.bukkit.entity.EntityType;
import org.bukkit.entity.Player;
import org.bukkit.event.inventory.InventoryCloseEvent;
import org.bukkit.event.player.PlayerKickEvent;
import org.bukkit.event.player.PlayerTeleportEvent.TeleportCause;
import org.bukkit.event.player.PlayerTeleportEvent;
import org.bukkit.inventory.EquipmentSlot;
import org.bukkit.inventory.Inventory;
import org.bukkit.inventory.InventoryView;
import org.bukkit.inventory.ItemStack;
import org.bukkit.plugin.Plugin;

/** One connection of a player. */
@SuppressWarnings({"deprecation", "removal", "this-escape"})
public abstract class CraftPlayer extends CraftHumanEntity implements Player {
    private volatile ServerView.PlayerData last;
    private volatile JsonObject state = new JsonObject();
    private volatile boolean fresh;
    private volatile boolean located;
    private volatile boolean retired;
    private volatile boolean joining;
    private volatile boolean wanted;
    private ServerView.Position moved;
    private UUID movedWorld;
    private Component displayName;
    private Component listName;
    private Component header = Component.empty();
    private Component footer = Component.empty();
    private Location compass;
    private final Set<UUID> hidden = new HashSet<>();
    private final CraftInventoryPlayer inventory;
    public final Menus menus;
    private final PlayerJournal journal;
    private final Map<BossBar, org.bukkit.craftbukkit.boss.BossBarBridge> bars = new LinkedHashMap<>();
    private long joined = System.currentTimeMillis();

    protected CraftPlayer(CraftServer server, ServerView.PlayerData data) {
        super(server);
        last = data;
        perm = new org.bukkit.permissions.PermissibleBase(this);
        inventory = new CraftInventoryPlayer(this);
        menus = new Menus(this);
        journal = new PlayerJournal(server, data.uuid());
        displayName = Component.text(data.name());
    }

    // The life of this object.
    public int session() { return last.sessionId(); }
    public void update(ServerView.PlayerData data) { last = data; located = true; if (moved != null && !pendingMove) { moved = null; movedWorld = null; } }
    private boolean pendingMove;
    public void expire() { fresh = false; located = false; pendingMove = false; inventory.expire(); journal.expire(); }
    public void retire() { retired = true; }
    public boolean retired() { return retired; }
    public boolean joining() { return joining; }
    public void joining(boolean value) { joining = value; }
    /** Queues what plugins did to items in place. */
    public void flush() { if (!retired) { inventory.flush(); menus.flush(); } }
    /** Called once per tick for players that other threads read. */
    public void refreshIfWanted() { if (retired) return; if (wanted) { wanted = false; state(); } journal.refreshIfWanted(); }

    private ServerView.PlayerData current() {
        if (retired || located || !bridge().isMainThread()) return last;
        located = true;
        ServerView.PlayerData event = bridge().view().eventPlayer();
        if (event != null && event.uuid().equals(last.uuid()) && event.sessionId() == last.sessionId()) update(event);
        else bridge().view().player(last.uuid(), last.sessionId()).ifPresentOrElse(this::update, () -> { if (!joining) retired = true; });
        return last;
    }
    @Override protected ServerView.Position position() { ServerView.Position at = moved; return at != null ? at : current().position(); }
    @Override protected JsonObject state() {
        if (!bridge().isMainThread()) { wanted = true; return state; }
        if (!fresh && !retired) {
            fresh = true;
            JsonObject query = new JsonObject();
            query.addProperty("query", "player_state");
            query.addProperty("uuid", last.uuid().toString());
            try {
                JsonObject answer = bridge().view().ask(query);
                if (answer.has("state") && answer.get("state").isJsonObject()) state = answer.getAsJsonObject("state");
            } catch (UnsupportedOperationException | IllegalStateException unavailable) { PaperBridge.log().fine("No player state: " + unavailable.getMessage()); }
        }
        return state;
    }
    @Override protected void change(String field, Object value) {
        JsonObject fields = new JsonObject();
        switch (value) {
            case null -> fields.add(field, com.google.gson.JsonNull.INSTANCE);
            case Number number -> fields.addProperty(field, number);
            case Boolean flag -> fields.addProperty(field, flag);
            default -> fields.addProperty(field, value.toString());
        }
        JsonObject known = state();
        synchronized (this) { JsonObject next = known.deepCopy(); next.add(field, fields.get(field)); state = next; }
        send("update_player", "fields", fields);
    }
    @Override public org.bukkit.attribute.AttributeInstance getAttribute(org.bukkit.attribute.Attribute attribute) { return PlayerAttribute.of(this, attribute); }
    @Override public double getMaxHealth() { var health = getAttribute(org.bukkit.attribute.Attribute.MAX_HEALTH); return health == null ? 20 : health.getValue(); }
    @Override public void setMaxHealth(double health) {
        if (!(health > 0)) throw new IllegalArgumentException("Max health amount (" + health + ") must be greater than 0");
        getAttribute(org.bukkit.attribute.Attribute.MAX_HEALTH).setBaseValue(health);
        if (getHealth() > health) setHealth(health);
    }
    void attribute(String name, JsonObject shown, String edit, com.google.gson.JsonElement value) {
        JsonObject known = state();
        synchronized (this) {
            JsonObject next = known.deepCopy();
            JsonObject all = next.has("attributes") ? next.getAsJsonObject("attributes") : new JsonObject();
            all.add(name, shown);
            next.add("attributes", all);
            state = next;
        }
        send("update_attribute", "attribute", name, "edit", edit, "value", value);
    }
    /** Queues an action about this player. */
    public void send(String action, Object... fields) {
        Object[] all = new Object[fields.length + 2];
        all[0] = "player"; all[1] = last.uuid();
        System.arraycopy(fields, 0, all, 2, fields.length);
        if (!retired) bridge().outbox().send(action, all);
    }
    private void message(Component text, boolean overlay) { send("send_component", "text", text, "overlay", overlay); }

    @Override public UUID getUniqueId() { return last.uuid(); }
    @Override public int getEntityId() { return last.entityId(); }
    @Override public String getName() { return last.name(); }
    @Override public Component name() { return Component.text(last.name()); }
    @Override public EntityType getType() { return EntityType.PLAYER; }
    @Override public CraftPlayer getPlayer() { return this; }
    @Override public boolean isOnline() { return server.getPlayer(getUniqueId()) != null; }
    @Override public boolean isConnected() { return !retired && isOnline(); }
    @Override public boolean isValid() { current(); return !retired && last.online(); }
    @Override public World getWorld() { UUID world = movedWorld; return world(world != null ? world : current().worldUuid()); }
    @Override public String getScoreboardEntryName() { return getName(); }
    @Override public Identity identity() { return Identity.identity(getUniqueId()); }

    @Override public boolean teleport(Location location, TeleportCause cause) {
        bridge().checkThread();
        World target = location.getWorld() == null ? getWorld() : location.getWorld();
        location.checkFinite();
        if (retired || isDead()) return false;
        PlayerTeleportEvent event = new PlayerTeleportEvent(this, getLocation(), location.clone(), cause);
        bridge().fire(event);
        if (event.isCancelled() || event.getTo() == null) return false;
        Location to = event.getTo();
        if (to.getWorld() != null) target = to.getWorld();
        send("teleport_exact", "dimension", target.getKey().toString(), "x", to.getX(), "y", to.getY(), "z", to.getZ(), "yaw", to.getYaw(), "pitch", to.getPitch());
        moved = new ServerView.Position(to.getX(), to.getY(), to.getZ(), to.getYaw(), to.getPitch());
        movedWorld = target.getUID();
        pendingMove = true;
        return true;
    }

    // Permissions and operators.
    @Override public boolean isOp() { return bridge().isMainThread() ? current().operator() : last.operator(); }
    @Override public void setOp(boolean value) {
        if (value == isOp()) return;
        ServerView.PlayerData data = last;
        last = new ServerView.PlayerData(data.uuid(), data.sessionId(), data.entityId(), data.name(), data.worldUuid(), data.position(), value, data.online());
        bridge().outbox().send("run_command", "command", (value ? "op " : "deop ") + getName());
        perm.recalculatePermissions();
    }

    // Text.
    @Override public void sendMessage(String message) { if (message != null) message(LEGACY.deserialize(message), false); }
    @Override public void sendMessage(String... messages) { for (String message : messages) sendMessage(message); }
    @Override public void sendMessage(Component message, net.kyori.adventure.chat.ChatType.Bound type) { message(message, false); }
    @Override public void sendMessage(net.kyori.adventure.chat.SignedMessage message, net.kyori.adventure.chat.ChatType.Bound type) { Component text = message.unsignedContent(); message(text != null ? text : Component.text(message.message()), false); }
    @Override public void sendRawMessage(String message) { sendMessage(message); }
    @Override public void sendRawMessage(UUID sender, String message) { sendMessage(message); }
    @Override public void sendActionBar(Component message) { message(message, true); }
    @Override public void sendActionBar(String message) { message(LEGACY.deserialize(message), true); }
    @Override public void sendActionBar(char alternate, String message) { sendActionBar(org.bukkit.ChatColor.translateAlternateColorCodes(alternate, message)); }
    @Override public void sendActionBar(BaseComponent... message) { sendActionBar(CraftServer.bungee(message)); }
    @Override public Player.Spigot spigot() {
        return new Player.Spigot() {
            @Override public void sendMessage(BaseComponent component) { message(CraftServer.bungee(component), false); }
            @Override public void sendMessage(BaseComponent... components) { message(CraftServer.bungee(components), false); }
            @Override public void sendMessage(net.md_5.bungee.api.ChatMessageType position, BaseComponent component) { sendMessage(position, new BaseComponent[]{component}); }
            @Override public void sendMessage(net.md_5.bungee.api.ChatMessageType position, BaseComponent... components) { message(CraftServer.bungee(components), position == net.md_5.bungee.api.ChatMessageType.ACTION_BAR); }
            @Override public int getPing() { return CraftPlayer.this.getPing(); }
            @Override public InetSocketAddress getRawAddress() { return getAddress(); }
            @Override public Set<Player> getHiddenPlayers() { Set<Player> result = new HashSet<>(); for (UUID id : hidden) { Player other = server.getPlayer(id); if (other != null) result.add(other); } return result; }
            @Override public void respawn() { throw unsupported("Player.Spigot.respawn()"); }
        };
    }
    @Override public void showTitle(Title title) {
        Title.Times times = title.times() == null ? Title.DEFAULT_TIMES : title.times();
        title(title.title(), title.subtitle(), ticks(times.fadeIn()), ticks(times.stay()), ticks(times.fadeOut()));
    }
    @Override public <T> void sendTitlePart(TitlePart<T> part, T value) {
        if (part == TitlePart.TITLE) send("title", "title", value);
        else if (part == TitlePart.SUBTITLE) send("title", "subtitle", value);
        else if (value instanceof Title.Times times) send("title", "fade_in", ticks(times.fadeIn()), "stay", ticks(times.stay()), "fade_out", ticks(times.fadeOut()));
    }
    private static int ticks(Duration time) { return (int) Math.min(Integer.MAX_VALUE, time.toMillis() / 50); }
    private void title(Component title, Component subtitle, int in, int stay, int out) { send("title", "title", title, "subtitle", subtitle, "fade_in", in, "stay", stay, "fade_out", out); }
    @Override public void sendTitle(String title, String subtitle) { sendTitle(title, subtitle, 10, 70, 20); }
    @Override public void sendTitle(String title, String subtitle, int in, int stay, int out) {
        if (title == null && subtitle == null) return;
        title(title == null ? Component.empty() : LEGACY.deserialize(title), subtitle == null ? Component.empty() : LEGACY.deserialize(subtitle), in, stay, out);
    }
    @Override public void clearTitle() { send("clear_title", "reset", false); }
    @Override public void resetTitle() { send("clear_title", "reset", true); }
    @Override public void hideTitle() { clearTitle(); }
    @Override public Component displayName() { return displayName; }
    @Override public void displayName(Component name) { displayName = name == null ? name() : name; }
    @Override public String getDisplayName() { return LEGACY.serialize(displayName); }
    @Override public void setDisplayName(String name) { displayName(name == null ? null : LEGACY.deserialize(name)); }
    @Override public Component playerListName() { return listName == null ? name() : listName; }
    @Override public void playerListName(Component name) { listName = name; send("list_name", "name", name); }
    @Override public String getPlayerListName() { return LEGACY.serialize(playerListName()); }
    @Override public void setPlayerListName(String name) { playerListName(name == null ? null : LEGACY.deserialize(name)); }
    @Override public Component playerListHeader() { return header; }
    @Override public Component playerListFooter() { return footer; }
    @Override public String getPlayerListHeader() { return LEGACY.serialize(header); }
    @Override public String getPlayerListFooter() { return LEGACY.serialize(footer); }
    private static Component legacy(String text) { return text == null ? Component.empty() : LEGACY.deserialize(text); }
    @Override public void setPlayerListHeader(String text) { sendPlayerListHeaderAndFooter(legacy(text), footer); }
    @Override public void setPlayerListFooter(String text) { sendPlayerListHeaderAndFooter(header, legacy(text)); }
    @Override public void setPlayerListHeaderFooter(String top, String bottom) { sendPlayerListHeaderAndFooter(legacy(top), legacy(bottom)); }
    @Override public void setPlayerListHeaderFooter(BaseComponent[] top, BaseComponent[] bottom) { sendPlayerListHeaderAndFooter(top == null ? Component.empty() : CraftServer.bungee(top), bottom == null ? Component.empty() : CraftServer.bungee(bottom)); }
    @Override public void setPlayerListHeaderFooter(BaseComponent top, BaseComponent bottom) { setPlayerListHeaderFooter(top == null ? null : new BaseComponent[]{top}, bottom == null ? null : new BaseComponent[]{bottom}); }
    @Override public void sendPlayerListHeaderAndFooter(Component top, Component bottom) { header = top; footer = bottom; send("tab_text", "header", top, "footer", bottom); }
    @Override public void showBossBar(BossBar bar) { synchronized (bars) { bars.computeIfAbsent(bar, value -> new org.bukkit.craftbukkit.boss.BossBarBridge(this, value)); } }
    @Override public void hideBossBar(BossBar bar) { synchronized (bars) { var shown = bars.remove(bar); if (shown != null) shown.close(); } }
    @Override public Iterable<? extends BossBar> activeBossBars() { synchronized (bars) { return Set.copyOf(bars.keySet()); } }

    // Connection.
    @Override public void kickPlayer(String message) { kick(message == null ? Component.empty() : LEGACY.deserialize(message)); }
    @Override public void kick() { kick(null, PlayerKickEvent.Cause.PLUGIN); }
    @Override public void kick(Component message) { kick(message, PlayerKickEvent.Cause.PLUGIN); }
    @Override public void kick(Component message, PlayerKickEvent.Cause cause) {
        Component reason = message == null ? Component.translatable("multiplayer.disconnect.kicked") : message;
        if (bridge().isMainThread()) {
            PlayerKickEvent event = new PlayerKickEvent(this, reason, Component.empty(), cause);
            bridge().fire(event);
            if (event.isCancelled()) return;
            reason = event.reason();
        }
        send("kick_component", "text", reason);
    }
    @Override public InetSocketAddress getAddress() {
        String address = text("address");
        if (address == null) return null;
        try { return new InetSocketAddress(InetAddress.ofLiteral(address), (int) number("port", 0)); }
        catch (IllegalArgumentException invalid) { return null; }
    }
    @Override public java.net.SocketAddress getSocketAddress() { return getAddress(); }
    @Override public InetSocketAddress getHAProxyAddress() { return null; }
    @Override public InetSocketAddress getVirtualHost() { return null; }
    @Override public boolean isTransferred() { return false; }
    @Override public int getProtocolVersion() { return 777; }
    @Override public int getPing() { return (int) number("ping", 0); }
    @Override public String getLocale() { String locale = text("locale"); return locale == null ? "en_us" : locale; }
    @Override public Locale locale() { return Locale.forLanguageTag(getLocale().replace('_', '-')); }
    @Override public int getClientViewDistance() { return (int) number("view_distance", server.getViewDistance()); }
    @Override public int getViewDistance() { return server.getViewDistance(); }
    @Override public int getSimulationDistance() { return server.getSimulationDistance(); }
    @Override public int getSendViewDistance() { return getClientViewDistance(); }
    @Override public String getClientBrandName() { return text("brand"); }
    @Override public Duration getIdleDuration() { return Duration.ofSeconds((long) number("idle_seconds", 0)); }
    @Override public com.destroystokyo.paper.profile.PlayerProfile getPlayerProfile() { return server.createProfile(getUniqueId(), getName()); }
    @Override public void sendPluginMessage(Plugin source, String channel, byte[] message) {
        org.bukkit.plugin.messaging.StandardMessenger.validatePluginMessage(server.getMessenger(), source, channel, message);
        send("plugin_message", "channel", channel, "data", java.util.Base64.getEncoder().encodeToString(message));
    }
    @Override public Set<String> getListeningPluginChannels() { return Set.of(); }
    @Override public void updateCommands() { send("update_commands"); }

    // Chat and commands.
    @Override public void chat(String message) {
        if (message.startsWith("/")) performCommand(message.substring(1));
        else bridge().onMain(() -> { bridge().chat(this, message); return null; });
    }
    @Override public boolean performCommand(String command) { return server.dispatchCommand(this, command); }

    // Modes and abilities.
    @Override public void setGameMode(GameMode mode) {
        if (mode == getGameMode()) return;
        org.bukkit.event.player.PlayerGameModeChangeEvent event = new org.bukkit.event.player.PlayerGameModeChangeEvent(this, mode, org.bukkit.event.player.PlayerGameModeChangeEvent.Cause.PLUGIN, null);
        bridge().fire(event);
        if (!event.isCancelled()) change("gamemode", mode.name().toLowerCase(Locale.ROOT));
    }
    @Override public GameMode getPreviousGameMode() { return null; }
    @Override public boolean isFlying() { return flag("flying"); }
    @Override public void setFlying(boolean value) {
        if (value && !getAllowFlight()) throw new IllegalArgumentException("Player is not allowed to fly");
        change("flying", value);
    }
    @Override public boolean getAllowFlight() { return flag("allow_flight") || getGameMode() == GameMode.CREATIVE || getGameMode() == GameMode.SPECTATOR; }
    @Override public void setAllowFlight(boolean value) { if (isFlying() && !value) change("flying", false); change("allow_flight", value); }
    @Override public float getFlySpeed() { return (float) number("fly_speed", 0.05) * 2; }
    @Override public void setFlySpeed(float value) { speed(value); change("fly_speed", value / 2); }
    @Override public float getWalkSpeed() { return (float) number("walk_speed", 0.1) * 2; }
    @Override public void setWalkSpeed(float value) { speed(value); change("walk_speed", value / 2); }
    private static void speed(float value) { if (!(Math.abs(value) <= 1)) throw new IllegalArgumentException(value + " is too " + (value > 0 ? "high" : "low")); }
    @Override public boolean isSprinting() { return flag("sprinting"); }

    // Experience.
    @Override public float getExp() { return (float) number("exp", 0); }
    @Override public void setExp(float value) { if (!(value >= 0 && value <= 1)) throw new IllegalArgumentException("Experience progress must be between 0.0 and 1.0 (" + value + ")"); change("exp", value); }
    @Override public int getLevel() { return (int) number("level", 0); }
    @Override public void setLevel(int value) { if (value < 0) throw new IllegalArgumentException("Experience level must not be negative (" + value + ")"); change("level", value); }
    @Override public int getTotalExperience() { return (int) number("total_exp", 0); }
    @Override public void setTotalExperience(int value) { change("total_exp", value); }
    @Override public void giveExp(int amount) { giveExp(amount, false); }
    @Override public void giveExp(int amount, boolean mending) {
        float progress = getExp() + (float) amount / needed(getLevel());
        int level = getLevel();
        setTotalExperience(Math.max(0, getTotalExperience() + amount));
        while (progress < 0) {
            float left = progress * needed(level);
            if (level == 0) { progress = 0; break; }
            progress = 1 + left / needed(--level);
        }
        while (progress >= 1) { progress = (progress - 1) * needed(level); progress /= needed(++level); }
        setLevel(level);
        setExp(Math.clamp(progress, 0f, 1f));
    }
    @Override public void giveExpLevels(int amount) { setLevel(Math.max(0, getLevel() + amount)); if (getLevel() == 0) setExp(0); }
    @Override public int getExperiencePointsNeededForNextLevel() { return needed(getLevel()); }
    @Override public int calculateTotalExperiencePoints() {
        int level = getLevel(), total = Math.round(getExp() * needed(level));
        for (int below = 0; below < level; below++) total += needed(below);
        return total;
    }

    // World and respawn.
    @Override public Location getRespawnLocation(boolean load) {
        JsonObject bed = state().getAsJsonObject("respawn");
        if (bed == null) return null;
        World world = server.getWorld(net.kyori.adventure.key.Key.key(bed.get("dimension").getAsString()));
        return world == null ? null : new Location(world, bed.get("x").getAsDouble(), bed.get("y").getAsDouble(), bed.get("z").getAsDouble());
    }
    @Override public Location getBedSpawnLocation() { return getRespawnLocation(true); }
    @Override public Location getPotentialRespawnLocation() { return getRespawnLocation(false); }
    @Override public Location getBedLocation() { Location bed = getBedSpawnLocation(); if (!isSleeping() || bed == null) throw new IllegalStateException("Not sleeping"); return bed; }
    @Override public void setRespawnLocation(Location location, boolean force) {
        if (location == null) { bridge().outbox().send("run_command", "command", "spawnpoint " + getName()); return; }
        bridge().outbox().send("run_command", "command", "spawnpoint " + getName() + " " + location.getBlockX() + " " + location.getBlockY() + " " + location.getBlockZ());
    }
    @Override public void setBedSpawnLocation(Location location) { setRespawnLocation(location, false); }
    @Override public void setBedSpawnLocation(Location location, boolean force) { setRespawnLocation(location, force); }
    @Override public Location getCompassTarget() { return compass == null ? getWorld().getSpawnLocation() : compass.clone(); }
    @Override public void setCompassTarget(Location location) { compass = location.clone(); send("compass", "x", location.getBlockX(), "y", location.getBlockY(), "z", location.getBlockZ()); }
    @Override public long getPlayerTime() { return getWorld().getFullTime() + getPlayerTimeOffset(); }
    @Override public long getPlayerTimeOffset() { return (long) number("time_offset", 0); }
    @Override public boolean isPlayerTimeRelative() { return !flag("time_fixed"); }
    @Override public void setPlayerTime(long time, boolean relative) { change("time_fixed", !relative); change("time_offset", time); send("player_time", "time", time, "relative", relative); }
    @Override public void resetPlayerTime() { change("time_fixed", false); change("time_offset", 0); send("player_time", "time", 0, "relative", true); }
    private org.bukkit.WeatherType weather;
    @Override public org.bukkit.WeatherType getPlayerWeather() { return weather; }
    @Override public void setPlayerWeather(org.bukkit.WeatherType type) { weather = type; send("player_weather", "rain", type == org.bukkit.WeatherType.DOWNFALL); }
    @Override public void resetPlayerWeather() { weather = null; send("player_weather", "rain", getWorld().hasStorm()); }
    @Override public void sendBlockChange(Location location, BlockData data) { send("fake_block", "x", location.getBlockX(), "y", location.getBlockY(), "z", location.getBlockZ(), "block", data.getAsString()); }
    @Override public void sendBlockChanges(Collection<org.bukkit.block.BlockState> blocks) { for (org.bukkit.block.BlockState block : blocks) sendBlockChange(block.getLocation(), block.getBlockData()); }

    // Sound.
    private void sound(String sound, SoundCategory category, Location at, float volume, float pitch) {
        send("sound", "sound", sound, "source", category.name().toLowerCase(Locale.ROOT), "x", at.getX(), "y", at.getY(), "z", at.getZ(), "volume", volume, "pitch", pitch);
    }
    @Override public void playSound(Location at, org.bukkit.Sound sound, float volume, float pitch) { playSound(at, sound, SoundCategory.MASTER, volume, pitch); }
    @Override public void playSound(Location at, String sound, float volume, float pitch) { playSound(at, sound, SoundCategory.MASTER, volume, pitch); }
    @Override public void playSound(Location at, org.bukkit.Sound sound, SoundCategory category, float volume, float pitch) { if (at != null && sound != null) sound(org.bukkit.Registry.SOUND_EVENT.getKeyOrThrow(sound).toString(), category, at, volume, pitch); }
    @Override public void playSound(Location at, String sound, SoundCategory category, float volume, float pitch) { if (at != null && sound != null) sound(sound, category, at, volume, pitch); }
    @Override public void playSound(Location at, org.bukkit.Sound sound, SoundCategory category, float volume, float pitch, long seed) { playSound(at, sound, category, volume, pitch); }
    @Override public void playSound(Location at, String sound, SoundCategory category, float volume, float pitch, long seed) { playSound(at, sound, category, volume, pitch); }
    @Override public void playSound(Entity at, org.bukkit.Sound sound, float volume, float pitch) { playSound(at.getLocation(), sound, volume, pitch); }
    @Override public void playSound(Entity at, String sound, float volume, float pitch) { playSound(at.getLocation(), sound, volume, pitch); }
    @Override public void playSound(Entity at, org.bukkit.Sound sound, SoundCategory category, float volume, float pitch) { playSound(at.getLocation(), sound, category, volume, pitch); }
    @Override public void playSound(Entity at, String sound, SoundCategory category, float volume, float pitch) { playSound(at.getLocation(), sound, category, volume, pitch); }
    @Override public void playSound(Entity at, org.bukkit.Sound sound, SoundCategory category, float volume, float pitch, long seed) { playSound(at, sound, category, volume, pitch); }
    @Override public void playSound(Entity at, String sound, SoundCategory category, float volume, float pitch, long seed) { playSound(at, sound, category, volume, pitch); }
    @Override public void playSound(Sound sound) { Location at = getLocation(); playSound(sound, at.getX(), at.getY(), at.getZ()); }
    @Override public void playSound(Sound sound, double x, double y, double z) { send("sound", "sound", sound.name().asString(), "source", Sound.Source.NAMES.key(sound.source()), "x", x, "y", y, "z", z, "volume", sound.volume(), "pitch", sound.pitch()); }
    @Override public void stopSound(SoundStop stop) { send("stop_sound", "sound", stop.sound() == null ? null : stop.sound().asString(), "source", stop.source() == null ? null : Sound.Source.NAMES.key(stop.source())); }
    @Override public void stopSound(org.bukkit.Sound sound) { stopSound(sound, null); }
    @Override public void stopSound(String sound) { stopSound(sound, null); }
    @Override public void stopSound(org.bukkit.Sound sound, SoundCategory category) { stopSound(org.bukkit.Registry.SOUND_EVENT.getKeyOrThrow(sound).toString(), category); }
    @Override public void stopSound(String sound, SoundCategory category) { send("stop_sound", "sound", sound, "source", category == null ? null : category.name().toLowerCase(Locale.ROOT)); }
    @Override public void stopSound(SoundCategory category) { stopSound((String) null, category); }
    @Override public void stopAllSounds() { send("stop_sound"); }

    // Who sees whom.
    @Override public void hidePlayer(Player player) { if (!player.equals(this) && hidden.add(player.getUniqueId())) send("hide_player", "other", player.getUniqueId(), "hidden", true); }
    @Override public void hidePlayer(Plugin plugin, Player player) { hidePlayer(player); }
    @Override public void showPlayer(Player player) { if (hidden.remove(player.getUniqueId())) send("hide_player", "other", player.getUniqueId(), "hidden", false); }
    @Override public void showPlayer(Plugin plugin, Player player) { showPlayer(player); }
    @Override public boolean canSee(Player player) { return !hidden.contains(player.getUniqueId()); }
    @Override public boolean canSee(Entity entity) { return !(entity instanceof Player player) || canSee(player); }
    @Override public boolean isListed(Player player) { return canSee(player); }

    // Statistics, recipes and advancements.
    @Override public int getStatistic(Statistic statistic) { return journal.statistic(statistic, null); }
    @Override public int getStatistic(Statistic statistic, org.bukkit.Material part) { return journal.statistic(statistic, part); }
    @Override public int getStatistic(Statistic statistic, EntityType part) { return journal.statistic(statistic, part); }
    @Override public void setStatistic(Statistic statistic, int value) { journal.statistic(statistic, null, value); }
    @Override public void setStatistic(Statistic statistic, org.bukkit.Material part, int value) { journal.statistic(statistic, part, value); }
    @Override public void setStatistic(Statistic statistic, EntityType part, int value) { journal.statistic(statistic, part, value); }
    @Override public void incrementStatistic(Statistic statistic) { incrementStatistic(statistic, 1); }
    @Override public void incrementStatistic(Statistic statistic, int amount) { journal.add(statistic, null, PlayerJournal.positive(amount)); }
    @Override public void incrementStatistic(Statistic statistic, org.bukkit.Material part) { incrementStatistic(statistic, part, 1); }
    @Override public void incrementStatistic(Statistic statistic, org.bukkit.Material part, int amount) { journal.add(statistic, part, PlayerJournal.positive(amount)); }
    @Override public void incrementStatistic(Statistic statistic, EntityType part) { incrementStatistic(statistic, part, 1); }
    @Override public void incrementStatistic(Statistic statistic, EntityType part, int amount) { journal.add(statistic, part, PlayerJournal.positive(amount)); }
    @Override public void decrementStatistic(Statistic statistic) { decrementStatistic(statistic, 1); }
    @Override public void decrementStatistic(Statistic statistic, int amount) { journal.add(statistic, null, -PlayerJournal.positive(amount)); }
    @Override public void decrementStatistic(Statistic statistic, org.bukkit.Material part) { decrementStatistic(statistic, part, 1); }
    @Override public void decrementStatistic(Statistic statistic, org.bukkit.Material part, int amount) { journal.add(statistic, part, -PlayerJournal.positive(amount)); }
    @Override public void decrementStatistic(Statistic statistic, EntityType part) { decrementStatistic(statistic, part, 1); }
    @Override public void decrementStatistic(Statistic statistic, EntityType part, int amount) { journal.add(statistic, part, -PlayerJournal.positive(amount)); }
    @Override public boolean discoverRecipe(NamespacedKey recipe) { return discoverRecipes(List.of(recipe)) != 0; }
    @Override public int discoverRecipes(Collection<NamespacedKey> recipes) { return journal.learn(recipes, true); }
    @Override public boolean undiscoverRecipe(NamespacedKey recipe) { return undiscoverRecipes(List.of(recipe)) != 0; }
    @Override public int undiscoverRecipes(Collection<NamespacedKey> recipes) { return journal.learn(recipes, false); }
    @Override public boolean hasDiscoveredRecipe(NamespacedKey recipe) { return journal.knows(recipe); }
    @Override public Set<NamespacedKey> getDiscoveredRecipes() { return journal.known(); }
    @Override public org.bukkit.advancement.AdvancementProgress getAdvancementProgress(org.bukkit.advancement.Advancement advancement) {
        return new org.bukkit.craftbukkit.advancement.CraftAdvancementProgress(journal, (org.bukkit.craftbukkit.advancement.CraftAdvancement) advancement);
    }

    // Inventory.
    @Override public CraftInventoryPlayer getInventory() { return inventory; }
    @Override public Inventory getEnderChest() { return Menus.of(this).enderChest(); }
    @Override public ItemStack getItemOnCursor() { return Menus.of(this).cursor(); }
    @Override public void setItemOnCursor(ItemStack item) { Menus.of(this).cursor(item); }
    @Override public void updateInventory() { send("update_inventory"); }
    @Override public InventoryView getOpenInventory() { return Menus.of(this).view(); }
    /** Real working stations of the server, not a window with loose slots. */
    private InventoryView station(String kind, org.bukkit.event.inventory.InventoryType type, Location at, boolean force) {
        if (!force && (at == null ? getLocation() : at).getBlock().getType() == Material.AIR) return null;
        send("open_station", "kind", kind);
        return Stubs.create(org.bukkit.craftbukkit.inventory.CraftInventoryView.class, this, (org.bukkit.craftbukkit.inventory.CraftInventory) server.createInventory(this, type), 0);
    }
    @Override public InventoryView openWorkbench(Location at, boolean force) { return station("crafting_table", org.bukkit.event.inventory.InventoryType.WORKBENCH, at, force); }
    @Override public InventoryView openAnvil(Location at, boolean force) { return station("anvil", org.bukkit.event.inventory.InventoryType.ANVIL, at, force); }
    @Override public InventoryView openCartographyTable(Location at, boolean force) { return station("cartography_table", org.bukkit.event.inventory.InventoryType.CARTOGRAPHY, at, force); }
    @Override public InventoryView openGrindstone(Location at, boolean force) { return station("grindstone", org.bukkit.event.inventory.InventoryType.GRINDSTONE, at, force); }
    @Override public InventoryView openLoom(Location at, boolean force) { return station("loom", org.bukkit.event.inventory.InventoryType.LOOM, at, force); }
    @Override public InventoryView openSmithingTable(Location at, boolean force) { return station("smithing_table", org.bukkit.event.inventory.InventoryType.SMITHING, at, force); }
    @Override public InventoryView openStonecutter(Location at, boolean force) { return station("stonecutter", org.bukkit.event.inventory.InventoryType.STONECUTTER, at, force); }
    private boolean sleepingIgnored;
    @Override public boolean isSleepingIgnored() { return sleepingIgnored; }
    @Override public void setSleepingIgnored(boolean value) { sleepingIgnored = value; change("sleeping_ignored", value); }
    @Override public org.bukkit.WorldBorder getWorldBorder() { return null; }
    @SuppressWarnings("unchecked")
    @Override public <T> T getClientOption(com.destroystokyo.paper.ClientOption<T> option) {
        Object value = option == com.destroystokyo.paper.ClientOption.LOCALE ? getLocale() : option == com.destroystokyo.paper.ClientOption.VIEW_DISTANCE ? getClientViewDistance() : option == com.destroystokyo.paper.ClientOption.MAIN_HAND ? getMainHand()
                : option == com.destroystokyo.paper.ClientOption.CHAT_COLORS_ENABLED || option == com.destroystokyo.paper.ClientOption.ALLOW_SERVER_LISTINGS ? true
                : option == com.destroystokyo.paper.ClientOption.TEXT_FILTERING_ENABLED ? false : option == com.destroystokyo.paper.ClientOption.CHAT_VISIBILITY ? com.destroystokyo.paper.ClientOption.ChatVisibility.FULL : null;
        if (value == null) throw Stubs.unsupported("Player.getClientOption(" + option.getType().getSimpleName() + ")");
        return (T) value;
    }
    @Override public void sendTitle(com.destroystokyo.paper.Title title) { sendTitle(net.md_5.bungee.api.chat.TextComponent.toLegacyText(title.getTitle()), title.getSubtitle() == null ? "" : net.md_5.bungee.api.chat.TextComponent.toLegacyText(title.getSubtitle()), title.getFadeIn(), title.getStay(), title.getFadeOut()); }
    @Override public void sendBlockChange(Location at, Material type, byte data) { sendBlockChange(at, org.bukkit.Bukkit.getUnsafe().fromLegacy(type, data)); }
    @Override public void playEffect(Location at, org.bukkit.Effect effect, int data) { send("world_event", "x", at.getBlockX(), "y", at.getBlockY(), "z", at.getBlockZ(), "event", effect.getId(), "data", data); }
    @Override public <T> void playEffect(Location at, org.bukkit.Effect effect, T data) {
        if (data instanceof BlockData block) { send("world_event", "x", at.getBlockX(), "y", at.getBlockY(), "z", at.getBlockZ(), "event", effect.getId(), "block", block.getAsString()); return; }
        int number = switch (data) { case null -> 0; case Integer value -> value; case org.bukkit.block.BlockFace face -> switch (face) { case DOWN -> 0; case UP -> 1; case NORTH -> 2; case SOUTH -> 3; case WEST -> 4; default -> 5; }; case org.bukkit.Color color -> color.asRGB(); case Boolean flag -> flag ? 1 : 0; default -> 0; };
        playEffect(at, effect, number);
    }
    @Override public boolean dropItem(boolean all) { ItemStack held = getInventory().getItemInMainHand(); return held != null && !held.isEmpty() && dropItem(getInventory().getHeldItemSlot(), all ? held.getAmount() : 1, false, null) != null; }
    @Override public org.bukkit.entity.Item dropItem(EquipmentSlot slot, int amount, boolean scatter, java.util.function.Consumer<org.bukkit.entity.Item> change) {
        ItemStack item = getInventory().getItem(slot);
        if (item == null || item.isEmpty() || amount <= 0) return null;
        ItemStack part = item.asQuantity(Math.min(amount, item.getAmount()));
        getInventory().setItem(slot, item.asQuantity(item.getAmount() - part.getAmount()));
        return dropItem(part, scatter, change);
    }
    @Override public org.bukkit.entity.Item dropItem(int slot, int amount, boolean scatter, java.util.function.Consumer<org.bukkit.entity.Item> change) {
        ItemStack item = getInventory().getItem(slot);
        if (item == null || item.isEmpty() || amount <= 0) return null;
        ItemStack part = item.asQuantity(Math.min(amount, item.getAmount()));
        getInventory().setItem(slot, item.asQuantity(item.getAmount() - part.getAmount()));
        return dropItem(part, scatter, change);
    }
    @Override public org.bukkit.entity.Item dropItem(ItemStack item, boolean scatter, java.util.function.Consumer<org.bukkit.entity.Item> change) {
        if (item == null || item.isEmpty()) return null;
        send("throw_item", "item", org.bukkit.craftbukkit.inventory.CraftItemStack.json(item), "scatter", scatter);
        org.bukkit.entity.Item dropped = CraftMob.dropped((CraftWorld) getWorld(), getEyeLocation(), item);
        if (change != null) change.accept(dropped);
        return dropped;
    }
    @Override public InventoryView openInventory(Inventory target) { return Menus.of(this).open(target); }
    @Override public void openInventory(InventoryView view) { Menus.of(this).open(((CraftInventoryView) view).getTopInventory()); }
    @Override public void closeInventory() { closeInventory(InventoryCloseEvent.Reason.PLUGIN); }
    @Override public void closeInventory(InventoryCloseEvent.Reason reason) { Menus.of(this).close(reason); }
    @Override public void openSign(org.bukkit.block.Sign sign, org.bukkit.block.sign.Side side) {
        if (!sign.getWorld().equals(getWorld())) throw new IllegalArgumentException("Sign must be in the world of the player");
        send("open_sign", "x", sign.getX(), "y", sign.getY(), "z", sign.getZ(), "front", side == org.bukkit.block.sign.Side.FRONT);
    }
    @Override public void sendSignChange(Location at, java.util.List<? extends Component> lines, org.bukkit.DyeColor color, boolean glowing) {
        com.google.gson.JsonArray texts = new com.google.gson.JsonArray();
        for (int index = 0; index < 4; index++) texts.add(net.kyori.adventure.text.serializer.gson.GsonComponentSerializer.gson().serializeToTree(lines != null && index < lines.size() && lines.get(index) != null ? lines.get(index) : Component.empty()));
        send("show_sign", "x", at.getBlockX(), "y", at.getBlockY(), "z", at.getBlockZ(), "lines", texts, "color", color.name().toLowerCase(java.util.Locale.ROOT), "glowing", glowing);
    }
    @Override public void sendSignChange(Location at, String[] lines, org.bukkit.DyeColor color, boolean glowing) {
        java.util.List<Component> texts = new java.util.ArrayList<>();
        if (lines != null) for (String line : lines) texts.add(net.kyori.adventure.text.serializer.legacy.LegacyComponentSerializer.legacySection().deserialize(line == null ? "" : line));
        sendSignChange(at, texts, color, glowing);
    }
    @Override public void openBook(ItemStack book) { send("open_book", "item", org.bukkit.craftbukkit.inventory.CraftItemStack.json(book)); }

    @Override public boolean isWhitelisted() { return server.getWhitelistedPlayers().stream().anyMatch(player -> player.getUniqueId().equals(getUniqueId())); }
    @Override public void setWhitelisted(boolean value) { bridge().outbox().send("run_command", "command", "whitelist " + (value ? "add " : "remove ") + getName()); }
    @Override public boolean isBanned() { return server.getBannedPlayers().stream().anyMatch(player -> player.getUniqueId().equals(getUniqueId())); }
    @Override public boolean hasPlayedBefore() { long first = getFirstPlayed(); return first != 0 && first < joined; }
    @Override public long getFirstPlayed() { return seen(false); }
    @Override public long getLastPlayed() { return seen(true); }
    @Override public long getLastLogin() { return joined; }
    @Override public long getLastSeen() { return System.currentTimeMillis(); }
    private long seen(boolean latest) { return firstPlayed == 0 ? joined : latest ? lastPlayed : firstPlayed; }
    private long firstPlayed;
    private long lastPlayed;
    public void history(long first, long latest) { firstPlayed = first; lastPlayed = latest; }
    @Override public Map<String, Object> serialize() { Map<String, Object> result = new LinkedHashMap<>(); result.put("name", getName()); return result; }

    @Override public boolean equals(Object value) { return value instanceof org.bukkit.OfflinePlayer other && other.getUniqueId().equals(getUniqueId()); }
    @Override public int hashCode() { return 485 + getUniqueId().hashCode(); }
    @Override public String toString() { return "CraftPlayer{name=" + getName() + "}"; }
    static InetAddress local() { try { return InetAddress.getByAddress(new byte[]{127, 0, 0, 1}); } catch (UnknownHostException impossible) { throw new IllegalStateException(impossible); } }
    static NamespacedKey key(String value) { return NamespacedKey.fromString(value); }
    static <T> T missing(String member) { throw Stubs.unsupported(member); }
}
