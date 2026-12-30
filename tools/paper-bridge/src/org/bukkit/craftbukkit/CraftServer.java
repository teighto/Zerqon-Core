package org.bukkit.craftbukkit;

import com.google.gson.JsonObject;
import io.github.teighto.zerqon.paper.GameData;
import io.github.teighto.zerqon.paper.PaperBridge;
import io.github.teighto.zerqon.paper.Stubs;
import io.papermc.paper.threadedregions.scheduler.AsyncScheduler;
import io.papermc.paper.threadedregions.scheduler.GlobalRegionScheduler;
import io.papermc.paper.threadedregions.scheduler.RegionScheduler;
import java.io.File;
import java.util.ArrayList;
import java.util.Collection;
import java.util.HashSet;
import java.util.List;
import java.util.Locale;
import java.util.Set;
import java.util.UUID;
import java.util.function.Consumer;
import java.util.logging.Logger;
import net.kyori.adventure.audience.Audience;
import net.kyori.adventure.text.Component;
import org.bukkit.GameMode;
import org.bukkit.Keyed;
import org.bukkit.Location;
import org.bukkit.Material;
import org.bukkit.NamespacedKey;
import org.bukkit.OfflinePlayer;
import org.bukkit.Registry;
import org.bukkit.Server;
import org.bukkit.Tag;
import org.bukkit.UnsafeValues;
import org.bukkit.World;
import org.bukkit.block.data.BlockData;
import org.bukkit.command.Command;
import org.bukkit.command.CommandSender;
import org.bukkit.command.ConsoleCommandSender;
import org.bukkit.command.PluginCommand;
import org.bukkit.craftbukkit.block.data.CraftBlockData;
import org.bukkit.craftbukkit.command.CraftCommandMap;
import org.bukkit.craftbukkit.command.CraftConsoleCommandSender;
import org.bukkit.craftbukkit.entity.CraftPlayer;
import org.bukkit.craftbukkit.help.SimpleHelpMap;
import org.bukkit.craftbukkit.util.CraftMagicNumbers;
import org.bukkit.entity.Entity;
import org.bukkit.entity.Player;
import org.bukkit.help.HelpMap;
import org.bukkit.permissions.Permissible;
import org.bukkit.permissions.Permission;
import org.bukkit.plugin.ServicesManager;
import org.bukkit.plugin.SimplePluginManager;
import org.bukkit.plugin.SimpleServicesManager;
import org.bukkit.plugin.messaging.Messenger;
import org.bukkit.plugin.messaging.StandardMessenger;
import org.bukkit.scheduler.BukkitScheduler;

/** The server object plugins see. Everything a plugin may ask from any thread is answered from what the host already knows. */
@SuppressWarnings({"deprecation", "removal", "this-escape"})
public abstract class CraftServer implements Server {
    public static final String MINECRAFT = "26.3";
    private final PaperBridge bridge;
    private final Logger logger = Logger.getLogger("Minecraft");
    private final CraftCommandMap commandMap = new CraftCommandMap(this);
    private final SimplePluginManager pluginManager = new SimplePluginManager(this, commandMap);
    private final ServicesManager services = new SimpleServicesManager();
    private final Messenger messenger = new StandardMessenger();
    private final HelpMap help = new SimpleHelpMap();
    private final UnsafeValues unsafe = Stubs.create(CraftMagicNumbers.class);
    private final Players players;
    private final Worlds worlds;
    private final org.bukkit.craftbukkit.advancement.Advancements advancements;
    private volatile Set<String> recipeNames = Set.of();
    private ConsoleCommandSender console;

    protected CraftServer(PaperBridge bridge) {
        this.bridge = bridge;
        players = new Players(this, bridge);
        worlds = new Worlds(this, bridge);
        advancements = new org.bukkit.craftbukkit.advancement.Advancements(bridge);
    }

    public PaperBridge bridge() { return bridge; }
    public Players players() { return players; }
    public Worlds worlds() { return worlds; }
    private JsonObject info() { return bridge.serverInfo(); }
    private int number(String name, int fallback) { return info().has(name) ? info().get(name).getAsInt() : fallback; }
    private boolean flag(String name, boolean fallback) { return info().has(name) ? info().get(name).getAsBoolean() : fallback; }
    private String text(String name, String fallback) { return info().has(name) ? info().get(name).getAsString() : fallback; }

    @Override public String getName() { return "Zerqon"; }
    @Override public String getVersion() { return "Zerqon 0.0.1 (MC: " + MINECRAFT + ")"; }
    @Override public String getBukkitVersion() { return MINECRAFT + "-R0.1-SNAPSHOT"; }
    @Override public String getMinecraftVersion() { return MINECRAFT; }
    @Override public Logger getLogger() { return logger; }
    @Override public File getPluginsFolder() { return bridge.pluginsDirectory().toFile(); }
    @Override public File getWorldContainer() { return bridge.directory().toFile(); }
    @Override public String getUpdateFolder() { return "update"; }
    @Override public File getUpdateFolderFile() { return new File(getPluginsFolder(), "update"); }

    @Override public Collection<? extends Player> getOnlinePlayers() { return players.online(); }
    @Override public Player getPlayer(UUID id) { return players.get(id); }
    @Override public Player getPlayerExact(String name) { return players.named(name, true); }
    @Override public Player getPlayer(String name) { return players.named(name, false); }
    @Override public List<Player> matchPlayer(String partial) {
        Player exact = getPlayerExact(partial);
        if (exact != null) return List.of(exact);
        List<Player> found = new ArrayList<>();
        for (Player player : getOnlinePlayers()) if (player.getName().toLowerCase(Locale.ROOT).contains(partial.toLowerCase(Locale.ROOT))) found.add(player);
        return found;
    }
    @Override public UUID getPlayerUniqueId(String name) { OfflinePlayer player = getOfflinePlayerIfCached(name); return player == null ? null : player.getUniqueId(); }
    @Override public OfflinePlayer getOfflinePlayer(UUID id) { return players.offline(id, null); }
    @Override public OfflinePlayer getOfflinePlayer(String name) { return players.offline(name); }
    @Override public OfflinePlayer getOfflinePlayerIfCached(String name) { return players.cached(name); }
    @Override public OfflinePlayer[] getOfflinePlayers() { return players.seen().toArray(OfflinePlayer[]::new); }
    @Override public Set<OfflinePlayer> getOperators() { return players.listed("operators"); }
    @Override public Set<OfflinePlayer> getWhitelistedPlayers() { return players.listed("whitelisted"); }
    @Override public Set<OfflinePlayer> getBannedPlayers() { return players.listed("banned"); }
    @Override public int getMaxPlayers() { return number("max_players", 20); }
    @Override public int getPort() { return number("port", 25565); }
    @Override public String getIp() { return text("ip", ""); }
    @Override public int getViewDistance() { return number("view_distance", 10); }
    @Override public int getSimulationDistance() { return number("simulation_distance", getViewDistance()); }
    @Override public boolean getOnlineMode() { return flag("online_mode", true); }
    @Override public boolean hasWhitelist() { return flag("whitelist", false); }
    @Override public boolean isWhitelistEnforced() { return hasWhitelist(); }
    @Override public void setWhitelist(boolean value) { command("whitelist " + (value ? "on" : "off")); }
    @Override public void reloadWhitelist() { command("whitelist reload"); }
    @Override public boolean getAllowNether() { return worlds.all().stream().anyMatch(world -> world.getEnvironment() == World.Environment.NETHER); }
    @Override public boolean getAllowEnd() { return worlds.all().stream().anyMatch(world -> world.getEnvironment() == World.Environment.THE_END); }
    @Override public boolean getAllowFlight() { return flag("allow_flight", false); }
    @Override public boolean isHardcore() { return flag("hardcore", false); }
    @Override public boolean getGenerateStructures() { return flag("generate_structures", true); }
    @Override public int getSpawnRadius() { return number("spawn_protection", 16); }
    @Override public void setSpawnRadius(int radius) {
        if (radius < 0) throw new IllegalArgumentException("The spawn radius cannot be negative");
        bridge.outbox().send("set_spawn_radius", "radius", radius);
        if (bridge.isMainThread()) bridge.serverInfo().addProperty("spawn_protection", radius);
    }
    @Override public GameMode getDefaultGameMode() { return GameMode.valueOf(text("default_gamemode", "survival").toUpperCase(Locale.ROOT)); }
    @Override public void setDefaultGameMode(GameMode mode) { command("defaultgamemode " + mode.name().toLowerCase(Locale.ROOT)); }
    @Override public String getMotd() { return text("motd", "A Minecraft Server"); }
    @Override public Component motd() { return net.kyori.adventure.text.serializer.legacy.LegacyComponentSerializer.legacySection().deserialize(getMotd()); }
    @Override public String getShutdownMessage() { return "Server closed"; }
    @Override public Component shutdownMessage() { return Component.text(getShutdownMessage()); }
    @Override public double[] getTPS() {
        var values = info().getAsJsonArray("tps");
        if (values == null) return new double[]{20, 20, 20};
        double[] result = new double[values.size()];
        for (int index = 0; index < result.length; index++) result[index] = values.get(index).getAsDouble();
        return result;
    }
    @Override public double getAverageTickTime() { return info().has("mspt") ? info().get("mspt").getAsDouble() : 0; }
    @Override public int getCurrentTick() { return Math.toIntExact(bridge.currentTick()); }
    @Override public boolean isStopping() { return bridge.stopping(); }

    @Override public List<World> getWorlds() { return worlds.all(); }
    @Override public World getWorld(String name) { return worlds.named(name); }
    @Override public World getWorld(UUID id) { return worlds.get(id); }
    @Override public World getWorld(net.kyori.adventure.key.Key key) { return worlds.keyed(key); }
    @Override public World getRespawnWorld() { return getWorlds().getFirst(); }
    @Override public boolean isTickingWorlds() { return false; }
    @Override public Entity getEntity(UUID id) { Player player = getPlayer(id); return player != null ? player : worlds.entity(id); }

    @Override public SimplePluginManager getPluginManager() { return pluginManager; }
    @Override public BukkitScheduler getScheduler() { return bridge.scheduler(); }
    @Override public ServicesManager getServicesManager() { return services; }
    @Override public Messenger getMessenger() { return messenger; }
    @Override public HelpMap getHelpMap() { return help; }
    @Override public UnsafeValues getUnsafe() { return unsafe; }
    @Override public GlobalRegionScheduler getGlobalRegionScheduler() { return bridge.regions(); }
    @Override public RegionScheduler getRegionScheduler() { return bridge.regions(); }
    @Override public AsyncScheduler getAsyncScheduler() { return bridge.asynchronous(); }
    @Override public boolean isPrimaryThread() { return bridge.isMainThread(); }
    @Override public boolean isGlobalTickThread() { return bridge.isMainThread(); }

    @Override public CraftCommandMap getCommandMap() { return commandMap; }
    @Override public PluginCommand getPluginCommand(String name) { return commandMap.getCommand(name) instanceof PluginCommand command ? command : null; }
    @Override public ConsoleCommandSender getConsoleSender() {
        if (console == null) console = new CraftConsoleCommandSender(this);
        return console;
    }
    @Override public CommandSender createCommandSender(Consumer<? super Component> feedback) { return CraftConsoleCommandSender.listening(this, "CommandSender", true, feedback); }
    @Override public boolean dispatchCommand(CommandSender sender, String line) {
        bridge.checkThread();
        String text = line.startsWith("/") ? line.substring(1) : line;
        if (commandMap.owns(text.split(" ", 2)[0])) return commandMap.dispatch(sender, text);
        return bridge.serverCommand(sender, text);
    }
    private void command(String line) { bridge.outbox().send("run_command", "command", line); }
    @Override public void shutdown() { command("stop"); }
    @Override public void savePlayers() { command("save-all"); }
    @Override public int broadcastMessage(String message) { return broadcast(message, BROADCAST_CHANNEL_USERS); }
    @Override public int broadcast(String message, String permission) { return broadcast(net.kyori.adventure.text.serializer.legacy.LegacyComponentSerializer.legacySection().deserialize(message), permission); }
    @Override public int broadcast(Component message) { return broadcast(message, BROADCAST_CHANNEL_USERS); }
    @Override public int broadcast(Component message, String permission) {
        Set<CommandSender> recipients = new HashSet<>();
        for (Permissible permissible : pluginManager.getPermissionSubscriptions(permission)) if (permissible instanceof CommandSender sender && permissible.hasPermission(permission)) recipients.add(sender);
        // The broadcast permissions are granted to everybody, and nobody has to subscribe to them.
        for (Player player : getOnlinePlayers()) if (permission.startsWith("bukkit.broadcast") || player.hasPermission(permission)) recipients.add(player);
        recipients.add(getConsoleSender());
        recipients.forEach(recipient -> recipient.sendMessage(message));
        return recipients.size();
    }
    @Override public Iterable<? extends Audience> audiences() {
        List<Audience> all = new ArrayList<>(getOnlinePlayers());
        all.add(getConsoleSender());
        return all;
    }
    @Override public String getPermissionMessage() { return "§cI'm sorry, but you do not have permission to perform this command. Please contact the server administrators if you believe that this is in error."; }
    @Override public Component permissionMessage() { return net.kyori.adventure.text.serializer.legacy.LegacyComponentSerializer.legacySection().deserialize(getPermissionMessage()); }
    @Override public boolean suggestPlayerNamesWhenNullTabCompletions() { return true; }
    @Override public Server.Spigot spigot() {
        return new Server.Spigot() {
            @Override public org.bukkit.configuration.file.YamlConfiguration getConfig() { return new org.bukkit.configuration.file.YamlConfiguration(); }
            @Override public org.bukkit.configuration.file.YamlConfiguration getPaperConfig() { return getConfig(); }
            @Override public void broadcast(net.md_5.bungee.api.chat.BaseComponent component) { broadcast(new net.md_5.bungee.api.chat.BaseComponent[]{component}); }
            @Override public void broadcast(net.md_5.bungee.api.chat.BaseComponent... components) { CraftServer.this.broadcast(bungee(components)); }
            @Override public void restart() { shutdown(); }
        };
    }
    public static Component bungee(net.md_5.bungee.api.chat.BaseComponent... components) {
        return net.kyori.adventure.text.serializer.gson.GsonComponentSerializer.gson().deserialize(net.md_5.bungee.chat.ComponentSerializer.toString(components));
    }

    private final org.bukkit.inventory.ItemFactory items = Stubs.create(org.bukkit.craftbukkit.inventory.CraftItemFactory.class);
    @Override public org.bukkit.inventory.ItemFactory getItemFactory() { return items; }
    private static org.bukkit.inventory.Inventory inventory(org.bukkit.inventory.InventoryHolder owner, org.bukkit.event.inventory.InventoryType type, int size, Component title) {
        return new org.bukkit.craftbukkit.inventory.CraftInventory(owner, type, size, title);
    }
    private static Component legacy(String text) { return net.kyori.adventure.text.serializer.legacy.LegacyComponentSerializer.legacySection().deserialize(text); }
    @Override public org.bukkit.inventory.Inventory createInventory(org.bukkit.inventory.InventoryHolder owner, org.bukkit.event.inventory.InventoryType type) { return createInventory(owner, type, type.defaultTitle()); }
    @Override public org.bukkit.inventory.Inventory createInventory(org.bukkit.inventory.InventoryHolder owner, org.bukkit.event.inventory.InventoryType type, Component title) {
        if (!type.isCreatable()) throw new IllegalArgumentException("InventoryType." + type + " cannot be used to create an inventory");
        return inventory(owner, type, type.getDefaultSize(), title);
    }
    @Override public org.bukkit.inventory.Inventory createInventory(org.bukkit.inventory.InventoryHolder owner, org.bukkit.event.inventory.InventoryType type, String title) { return createInventory(owner, type, legacy(title)); }
    @Override public org.bukkit.inventory.Inventory createInventory(org.bukkit.inventory.InventoryHolder owner, int size) { return createInventory(owner, size, Component.translatable("container.chest")); }
    @Override public org.bukkit.inventory.Inventory createInventory(org.bukkit.inventory.InventoryHolder owner, int size, String title) { return createInventory(owner, size, legacy(title)); }
    @Override public org.bukkit.inventory.Inventory createInventory(org.bukkit.inventory.InventoryHolder owner, int size, Component title) {
        if (size <= 0 || size % 9 != 0 || size > 54) throw new IllegalArgumentException("Size for custom inventory must be a multiple of 9 between 9 and 54 slots (got " + size + ")");
        return inventory(owner, org.bukkit.event.inventory.InventoryType.CHEST, size, title);
    }
    @Override public org.bukkit.boss.BossBar createBossBar(String title, org.bukkit.boss.BarColor color, org.bukkit.boss.BarStyle style, org.bukkit.boss.BarFlag... flags) { return new org.bukkit.craftbukkit.boss.CraftBossBar(title, color, style, flags); }
    @Override public com.destroystokyo.paper.profile.PlayerProfile createProfile(UUID id) { return createProfile(id, null); }
    @Override public com.destroystokyo.paper.profile.PlayerProfile createProfile(String name) { return createProfile(null, name); }
    @Override public com.destroystokyo.paper.profile.PlayerProfile createProfile(UUID id, String name) {
        if (id == null && (name == null || name.isBlank())) throw new IllegalArgumentException("Must have a name or a UUID");
        Player player = id != null ? getPlayer(id) : getPlayerExact(name);
        return new org.bukkit.craftbukkit.profile.CraftPlayerProfile(id == null && player != null ? player.getUniqueId() : id, name == null && player != null ? player.getName() : name);
    }
    @Override public com.destroystokyo.paper.profile.PlayerProfile createProfileExact(UUID id, String name) { return new org.bukkit.craftbukkit.profile.CraftPlayerProfile(id, name); }
    @Override public org.bukkit.profile.PlayerProfile createPlayerProfile(UUID id) { return createProfile(id, null); }
    @Override public org.bukkit.profile.PlayerProfile createPlayerProfile(String name) { return createProfile(null, name); }
    @Override public org.bukkit.profile.PlayerProfile createPlayerProfile(UUID id, String name) { return createProfile(id, name); }
    @Override public BlockData createBlockData(Material material) { return createBlockData(material, (String) null); }
    @Override public BlockData createBlockData(String data) { return CraftBlockData.parse(null, data); }
    @Override public BlockData createBlockData(Material material, String data) {
        if (!material.isBlock()) throw new IllegalArgumentException(material + " is not a block");
        return CraftBlockData.parse(material, data);
    }
    @Override public BlockData createBlockData(Material material, Consumer<? super BlockData> change) {
        BlockData data = createBlockData(material);
        if (change != null) change.accept(data);
        return data;
    }
    @Override public <T extends Keyed> Registry<T> getRegistry(Class<T> type) { return io.papermc.paper.registry.RegistryAccess.registryAccess().getRegistry(type); }
    private static String folder(String registry) {
        return switch (registry) { case "blocks" -> "block"; case "items" -> "item"; case "fluids" -> "fluid"; case "entity_types" -> "entity_type"; case "game_events" -> "game_event"; default -> registry; };
    }
    @Override public <T extends Keyed> Tag<T> getTag(String registry, NamespacedKey key, Class<T> type) { return CraftTag.find(folder(registry), key, type); }
    @Override public <T extends Keyed> Iterable<Tag<T>> getTags(String registry, Class<T> type) {
        List<Tag<T>> all = new ArrayList<>();
        for (String name : GameData.get().tags(folder(registry))) all.add(getTag(registry, NamespacedKey.minecraft(name), type));
        return all;
    }

    public org.bukkit.craftbukkit.advancement.Advancements advancements() { return advancements; }
    @Override public org.bukkit.advancement.Advancement getAdvancement(NamespacedKey key) { return advancements.get(key.toString()); }
    @Override public java.util.Iterator<org.bukkit.advancement.Advancement> advancementIterator() { return List.<org.bukkit.advancement.Advancement>copyOf(advancements.list()).iterator(); }
    /** The names of all recipes that players can discover. */
    public Set<String> recipeNames() {
        if (recipeNames.isEmpty() && bridge.isMainThread()) {
            JsonObject query = new JsonObject();
            query.addProperty("query", "recipes");
            Set<String> names = new HashSet<>();
            bridge.view().ask(query).getAsJsonArray("recipes").forEach(name -> names.add(name.getAsString()));
            recipeNames = names;
        }
        return recipeNames;
    }

    /** Settings that only have one answer here, and region checks, which are all the same question on one main thread. */
    protected Object dispatch(String method, Object[] arguments) {
        return switch (method) {
            case "isOwnedByCurrentRegion" -> bridge.isMainThread();
            case "getSpawnLimit" -> switch ((org.bukkit.entity.SpawnCategory) arguments[0]) { case MONSTER -> 70; case ANIMAL -> 10; case WATER_ANIMAL -> 5; case WATER_AMBIENT -> 20; case AMBIENT -> 15; default -> 5; };
            case "getMonsterSpawnLimit" -> 70;
            case "getAnimalSpawnLimit" -> 10;
            case "getWaterAnimalSpawnLimit", "getWaterUndergroundCreatureSpawnLimit" -> 5;
            case "getWaterAmbientSpawnLimit" -> 20;
            case "getAmbientSpawnLimit" -> 15;
            case "getTicksPerSpawns" -> arguments[0] == org.bukkit.entity.SpawnCategory.ANIMAL ? 400 : 1;
            case "getTicksPerAnimalSpawns" -> 400;
            case "getTicksPerMonsterSpawns", "getTicksPerWaterSpawns", "getTicksPerWaterAmbientSpawns", "getTicksPerWaterUndergroundCreatureSpawns", "getTicksPerAmbientSpawns" -> 1;
            case "getWorldType" -> "minecraft:normal";
            case "getMaxWorldSize" -> 29_999_984;
            case "getConnectionThrottle" -> 4000L;
            case "getIdleTimeout", "getPauseWhenEmptyTime" -> 0;
            case "getMaxChainedNeighborUpdates" -> 1_000_000;
            case "isLoggingIPs" -> true;
            case "isResourcePackRequired", "isEnforcingSecureProfiles", "isAcceptingTransfers", "getHideOnlinePlayers", "forcesDefaultGameMode", "isPaused" -> false;
            case "getResourcePack", "getResourcePackHash", "getResourcePackPrompt" -> "";
            case "getInitialEnabledPacks" -> List.of("vanilla");
            case "getInitialDisabledPacks" -> List.of();
            case "getWarningState" -> org.bukkit.Warning.WarningState.DEFAULT;
            case "getCommandAliases" -> java.util.Map.of();
            case "getBanList" -> CraftBanList.of(this, arguments[0] instanceof org.bukkit.BanList.Type kind ? kind : arguments[0] == io.papermc.paper.ban.BanListType.IP ? org.bukkit.BanList.Type.IP : org.bukkit.BanList.Type.PROFILE);
            case "banIP" -> { bridge.outbox().send("ban", "address", arguments[0] instanceof java.net.InetAddress address ? address.getHostAddress() : arguments[0]); yield null; }
            case "unbanIP" -> { bridge.outbox().send("pardon", "address", arguments[0] instanceof java.net.InetAddress address ? address.getHostAddress() : arguments[0]); yield null; }
            case "getRecipe" -> null;
            case "reloadData" -> { bridge.outbox().send("run_command", "command", "reload"); yield null; }
            case "updateRecipes" -> null;
            case "sendPluginMessage" -> { for (Player player : getOnlinePlayers()) player.sendPluginMessage((org.bukkit.plugin.Plugin) arguments[0], (String) arguments[1], (byte[]) arguments[2]); yield null; }
            case "getListeningPluginChannels" -> { java.util.Set<String> channels = new java.util.LinkedHashSet<>(); for (Player player : getOnlinePlayers()) channels.addAll(player.getListeningPluginChannels()); yield channels; }
            case "selectEntities" -> Selector.select((org.bukkit.command.CommandSender) arguments[0], (String) arguments[1]);
            case "getIPBans" -> players.addresses();
            default -> throw Stubs.unsupported("Server." + method);
        };
    }
    @Override public String toString() { return "CraftServer{serverName=Zerqon,serverVersion=" + getVersion() + ",minecraftVersion=" + MINECRAFT + "}"; }

    public static CraftPlayer craft(Player player) { return (CraftPlayer) player; }
    static Location copy(Location location) { return location == null ? null : location.clone(); }
    static Permission permission(Object value) { return value instanceof Permission permission ? permission : null; }
    public static Command known(Server server, String name) { return server.getCommandMap().getCommand(name); }
}
