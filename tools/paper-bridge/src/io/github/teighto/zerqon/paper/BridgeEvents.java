package io.github.teighto.zerqon.paper;

import com.google.gson.JsonArray;
import com.google.gson.JsonElement;
import com.google.gson.JsonObject;
import io.papermc.paper.chat.ChatRenderer;
import io.papermc.paper.event.player.AsyncChatEvent;
import java.net.InetAddress;
import java.util.ArrayList;
import java.util.HashMap;
import java.util.HashSet;
import java.util.LinkedHashMap;
import java.util.LinkedHashSet;
import java.util.List;
import java.util.Locale;
import java.util.Map;
import java.util.Set;
import java.util.UUID;
import java.util.concurrent.TimeUnit;
import net.kyori.adventure.audience.Audience;
import net.kyori.adventure.chat.SignedMessage;
import net.kyori.adventure.text.Component;
import net.kyori.adventure.text.serializer.gson.GsonComponentSerializer;
import net.kyori.adventure.text.serializer.legacy.LegacyComponentSerializer;
import org.bukkit.Bukkit;
import org.bukkit.GameMode;
import org.bukkit.ExplosionResult;
import org.bukkit.Location;
import org.bukkit.Material;
import org.bukkit.Tag;
import org.bukkit.TreeType;
import org.bukkit.World;
import org.bukkit.block.Block;
import org.bukkit.block.BlockFace;
import org.bukkit.block.BlockState;
import org.bukkit.block.data.BlockData;
import org.bukkit.craftbukkit.CraftServer;
import org.bukkit.craftbukkit.CraftWorld;
import org.bukkit.craftbukkit.entity.CraftPlayer;
import org.bukkit.craftbukkit.inventory.CraftItemStack;
import org.bukkit.entity.Entity;
import org.bukkit.entity.Player;
import org.bukkit.event.Cancellable;
import org.bukkit.event.Event;
import org.bukkit.event.block.Action;
import org.bukkit.event.block.BlockBreakEvent;
import org.bukkit.event.block.BlockBurnEvent;
import org.bukkit.event.block.BlockExplodeEvent;
import org.bukkit.event.block.BlockFadeEvent;
import org.bukkit.event.block.BlockFormEvent;
import org.bukkit.event.block.BlockGrowEvent;
import org.bukkit.event.block.BlockIgniteEvent;
import org.bukkit.event.block.BlockPlaceEvent;
import org.bukkit.event.block.BlockSpreadEvent;
import org.bukkit.event.block.CauldronLevelChangeEvent;
import org.bukkit.event.block.LeavesDecayEvent;
import org.bukkit.event.block.MoistureChangeEvent;
import org.bukkit.event.block.SignChangeEvent;
import org.bukkit.event.entity.EntityDamageByEntityEvent;
import org.bukkit.event.entity.EntityDamageEvent;
import org.bukkit.event.entity.EntityDeathEvent;
import org.bukkit.event.entity.EntityExplodeEvent;
import org.bukkit.event.entity.ExplosionPrimeEvent;
import org.bukkit.event.entity.PlayerDeathEvent;
import org.bukkit.event.inventory.InventoryCloseEvent;
import org.bukkit.event.player.*;
import org.bukkit.event.server.ServerCommandEvent;
import org.bukkit.event.server.TabCompleteEvent;
import org.bukkit.event.world.StructureGrowEvent;
import org.bukkit.inventory.EquipmentSlot;
import org.bukkit.inventory.ItemStack;

/** Turns what the server reports into Bukkit events, and what plugins decided back into actions. */
@SuppressWarnings({"deprecation", "removal"})
public final class BridgeEvents {
    private static final LegacyComponentSerializer LEGACY = LegacyComponentSerializer.legacySection();
    private static final String FORMAT = "<%1$s> %2$s";
    /** Which server events are needed for which Bukkit events. The server sends nothing that nobody listens to. */
    private static final Map<String, List<Class<? extends Event>>> SOURCES = new LinkedHashMap<>();
    static {
        SOURCES.put("player_chat", List.of(AsyncPlayerChatEvent.class, PlayerChatEvent.class, AsyncChatEvent.class));
        SOURCES.put("player_command", List.of(PlayerCommandPreprocessEvent.class));
        SOURCES.put("server_command", List.of(ServerCommandEvent.class));
        SOURCES.put("block_break", List.of(BlockBreakEvent.class));
        SOURCES.put("block_place", List.of(BlockPlaceEvent.class));
        SOURCES.put("sign_change", List.of(SignChangeEvent.class));
        SOURCES.put("block_interact", List.of(PlayerInteractEvent.class));
        SOURCES.put("entity_damage", List.of(EntityDamageEvent.class));
        SOURCES.put("explosion", List.of(EntityExplodeEvent.class, BlockExplodeEvent.class));
        SOURCES.put("explosion_prime", List.of(ExplosionPrimeEvent.class));
        SOURCES.put("nature", List.of(BlockBurnEvent.class, BlockFadeEvent.class, BlockFormEvent.class, BlockGrowEvent.class, BlockIgniteEvent.class, CauldronLevelChangeEvent.class, LeavesDecayEvent.class, MoistureChangeEvent.class, StructureGrowEvent.class));
        SOURCES.put("player_death", List.of(EntityDeathEvent.class));
        SOURCES.put("player_respawn", List.of(PlayerRespawnEvent.class));
        SOURCES.put("player_drop", List.of(PlayerDropItemEvent.class));
        SOURCES.put("player_gamemode", List.of(PlayerGameModeChangeEvent.class));
        SOURCES.put("player_criterion", List.of(com.destroystokyo.paper.event.player.PlayerAdvancementCriterionGrantEvent.class));
        SOURCES.put("player_advancement", List.of(PlayerAdvancementDoneEvent.class));
        SOURCES.put("player_recipes", List.of(PlayerRecipeDiscoverEvent.class));
        SOURCES.put("player_statistic", List.of(PlayerStatisticIncrementEvent.class));
    }
    private final PaperBridge bridge;
    private final CraftServer server;
    private final Map<UUID, Location> places = new HashMap<>();
    private final Set<UUID> moved = new HashSet<>();
    private Set<String> announced = Set.of();

    BridgeEvents(PaperBridge bridge, CraftServer server) { this.bridge = bridge; this.server = server; }

    /** Asks for the events plugins listen to now, if that changed. */
    void subscribe(List<JsonObject> actions) {
        Set<String> wanted = new LinkedHashSet<>();
        SOURCES.forEach((source, types) -> { if (types.stream().anyMatch(bridge::listening)) wanted.add(source); });
        if (wanted.equals(announced)) return;
        announced = wanted;
        JsonArray names = new JsonArray();
        wanted.forEach(names::add);
        actions.add(Outbox.action("subscribe", "events", names));
    }

    // Joining and leaving.
    public void joined(ServerView.PlayerData data) {
        CraftPlayer player = server.players().observe(data);
        player.joining(true);
        try {
            InetAddress address = player.getAddress() == null ? InetAddress.getLoopbackAddress() : player.getAddress().getAddress();
            AsyncPlayerPreLoginEvent early = new AsyncPlayerPreLoginEvent(data.name(), address, address, data.uuid(), false, server.createProfile(data.uuid(), data.name()));
            if (bridge.listening(AsyncPlayerPreLoginEvent.class)) await(early);
            if (early.getLoginResult() != AsyncPlayerPreLoginEvent.Result.ALLOWED) { player.kick(early.kickMessage()); return; }
            PlayerLoginEvent login = new PlayerLoginEvent(player, "", address, address);
            if (!player.isOp() && banned(data.uuid())) login.disallow(PlayerLoginEvent.Result.KICK_BANNED, Component.text("You are banned from this server."));
            bridge.fire(login);
            if (login.getResult() != PlayerLoginEvent.Result.ALLOWED) { player.kick(login.kickMessage()); return; }
            server.players().joined(player);
            Component standard = Component.translatable("multiplayer.player.joined", net.kyori.adventure.text.format.NamedTextColor.YELLOW, player.displayName());
            PlayerJoinEvent join = new PlayerJoinEvent(player, standard);
            bridge.fire(join);
            announce("join", player, standard, join.joinMessage());
        } finally { player.joining(false); }
        places.put(data.uuid(), player.getLocation());
    }

    private boolean banned(UUID id) {
        JsonArray banned = bridge.serverInfo().getAsJsonArray("banned");
        if (banned != null) for (JsonElement entry : banned) if (entry.getAsJsonObject().get("uuid").getAsString().equals(id.toString())) return true;
        return false;
    }
    /** The server has already said "joined" or "left" its own way; a changed text replaces that. */
    private void announce(String what, CraftPlayer player, Component standard, Component chosen) {
        if (standard.equals(chosen)) return;
        bridge.outbox().send("replace_announcement", "what", what, "player", player.getUniqueId(), "text", chosen);
    }
    private void await(Event event) {
        // Handlers of this event may wait for the main thread, so its queue keeps running meanwhile.
        var done = java.util.concurrent.CompletableFuture.runAsync(() -> bridge.fire(event), bridge.regions().background());
        long deadline = System.nanoTime() + TimeUnit.SECONDS.toNanos(8);
        while (!done.isDone() && System.nanoTime() < deadline) {
            bridge.runWaiting();
            try { done.get(2, TimeUnit.MILLISECONDS); }
            catch (java.util.concurrent.TimeoutException next) { continue; }
            catch (java.util.concurrent.ExecutionException failure) { PaperBridge.log().log(java.util.logging.Level.SEVERE, "Could not pass " + event.getEventName(), failure.getCause()); }
            catch (InterruptedException interrupted) { Thread.currentThread().interrupt(); return; }
        }
        if (!done.isDone()) PaperBridge.log().warning("Plugins need more than 8 seconds for " + event.getEventName() + "; joining goes on without them");
    }
    public void left(ServerView.PlayerData data) {
        CraftPlayer player = server.players().observe(data);
        Component standard = Component.translatable("multiplayer.player.left", net.kyori.adventure.text.format.NamedTextColor.YELLOW, player.displayName());
        player.menus.closed(InventoryCloseEvent.Reason.DISCONNECT);
        PlayerQuitEvent quit = new PlayerQuitEvent(player, standard, PlayerQuitEvent.QuitReason.DISCONNECTED);
        bridge.fire(quit);
        announce("quit", player, standard, quit.quitMessage());
        places.remove(data.uuid());
        server.players().left(player);
    }

    // Chat.
    /** What a chat line became. Null text means that nobody changed it. */
    private record Chat(boolean cancelled, boolean changed, Map<Audience, Component> lines) {}
    private Chat process(CraftPlayer player, String message) {
        Set<Player> everybody = new LinkedHashSet<>(server.getOnlinePlayers());
        AsyncPlayerChatEvent old = new AsyncPlayerChatEvent(false, player, message, new LinkedHashSet<>(everybody));
        bridge.fire(old);
        if (bridge.listening(PlayerChatEvent.class)) {
            PlayerChatEvent oldest = new PlayerChatEvent(player, old.getMessage(), old.getFormat(), old.getRecipients());
            oldest.setCancelled(old.isCancelled());
            bridge.fire(oldest);
            old.setCancelled(oldest.isCancelled()); old.setMessage(oldest.getMessage()); old.setFormat(oldest.getFormat());
        }
        boolean formatted = !old.getFormat().equals(FORMAT) || !old.getMessage().equals(message);
        ChatRenderer renderer = formatted ? ChatRenderer.viewerUnaware((source, name, text) -> LEGACY.deserialize(String.format(old.getFormat(), source.getDisplayName(), LEGACY.serialize(text)))) : ChatRenderer.defaultRenderer();
        Component original = LEGACY.deserialize(old.getMessage());
        Set<Audience> viewers = new LinkedHashSet<>(old.getRecipients());
        viewers.add(server.getConsoleSender());
        int expected = everybody.size() + 1;
        AsyncChatEvent chat = new AsyncChatEvent(false, player, viewers, renderer, original, original, SignedMessage.system(message, original));
        chat.setCancelled(old.isCancelled());
        bridge.fire(chat);
        if (chat.isCancelled()) return new Chat(true, true, Map.of());
        boolean changed = formatted || chat.renderer() != renderer || !chat.message().equals(original) || chat.viewers().size() != expected || !player.getDisplayName().equals(player.getName());
        Map<Audience, Component> lines = new LinkedHashMap<>();
        if (changed) for (Audience viewer : chat.viewers()) lines.put(viewer, chat.renderer().render(player, player.displayName(), chat.message(), viewer));
        return new Chat(false, changed, lines);
    }
    /** A line typed by a player. Returns whether the server's own handling must be cancelled. */
    private boolean typed(CraftPlayer player, String message) {
        Chat chat = process(player, message);
        chat.lines.forEach(Audience::sendMessage);
        return chat.changed;
    }
    /** Player#chat. True if the plain line is still to be sent. */
    boolean chat(CraftPlayer player, String message) {
        if (message.startsWith("/")) { player.performCommand(message.substring(1)); return false; }
        return !typed(player, message);
    }
    void broadcastChat(CraftPlayer player, String message) {
        Component line = Component.text("<").append(player.displayName()).append(Component.text("> " + message));
        server.getOnlinePlayers().forEach(viewer -> viewer.sendMessage(line));
        server.getConsoleSender().sendMessage(line);
    }

    // Everything else. The answer goes back through the outbox; "cancel" stops what the server was about to do.
    public void handle(JsonObject event, ServerView.PlayerData actor) {
        CraftPlayer player = actor == null ? null : server.players().observe(actor);
        switch (event.get("event").getAsString()) {
            case "player_chat" -> { if (typed(player, event.get("message").getAsString())) cancel(); }
            case "player_command" -> command(player, event.get("command").getAsString());
            case "server_command" -> {
                String line = event.get("command").getAsString();
                ServerCommandEvent command = new ServerCommandEvent(server.getConsoleSender(), line);
                bridge.fire(command);
                rewritten(command.isCancelled(), line, command.getCommand());
            }
            case "block_break" -> {
                BlockBreakEvent broken = new BlockBreakEvent(block(event), player);
                bridge.fire(broken);
                if (broken.isCancelled()) cancel(); else if (!broken.isDropItems()) bridge.outbox().send("no_drops");
            }
            case "block_place" -> place(player, event);
            case "explosion" -> explosion(event);
            case "nature" -> nature(event);
            case "explosion_prime" -> {
                Entity entity = entity(event, "entity");
                if (entity == null) return;
                float power = event.get("power").getAsFloat();
                boolean fire = event.get("fire").getAsBoolean();
                ExplosionPrimeEvent prime = new ExplosionPrimeEvent(entity, power, fire);
                bridge.fire(prime);
                if (prime.isCancelled()) cancel();
                else if (prime.getRadius() != power || prime.getFire() != fire) bridge.outbox().send("replace_explosion", "power", prime.getRadius(), "fire", prime.getFire());
            }
            case "sign_change" -> {
                var texts = net.kyori.adventure.text.serializer.gson.GsonComponentSerializer.gson();
                List<Component> lines = new ArrayList<>();
                for (var line : event.getAsJsonArray("lines")) lines.add(texts.deserializeFromTree(line));
                SignChangeEvent change = new SignChangeEvent(block(event), player, new ArrayList<>(lines), event.get("front").getAsBoolean() ? org.bukkit.block.sign.Side.FRONT : org.bukkit.block.sign.Side.BACK);
                bridge.fire(change);
                if (change.isCancelled()) cancel();
                else if (!change.lines().equals(lines)) {
                    JsonArray changed = new JsonArray();
                    for (Component line : change.lines()) changed.add(texts.serializeToTree(line == null ? Component.empty() : line));
                    bridge.outbox().send("replace_lines", "lines", changed);
                }
            }
            case "block_interact" -> interact(player, event);
            case "entity_damage" -> damage(event);
            case "player_death" -> death(player, event);
            case "player_respawn" -> {
                Location at = location(event);
                PlayerRespawnEvent respawn = new PlayerRespawnEvent(player, at, event.has("bed") && event.get("bed").getAsBoolean());
                bridge.fire(respawn);
                Location chosen = respawn.getRespawnLocation();
                if (!chosen.equals(at)) player.teleport(chosen);
                places.put(player.getUniqueId(), chosen);
            }
            case "player_drop" -> {
                ItemStack item = CraftItemStack.read(event.get("item"));
                PlayerDropItemEvent drop = new PlayerDropItemEvent(player, org.bukkit.craftbukkit.entity.CraftMob.dropped((CraftWorld) player.getWorld(), player.getEyeLocation(), item));
                bridge.fire(drop);
                if (drop.isCancelled()) cancel();
            }
            case "player_gamemode" -> {
                PlayerGameModeChangeEvent change = new PlayerGameModeChangeEvent(player, GameMode.valueOf(event.get("gamemode").getAsString().toUpperCase(Locale.ROOT)), PlayerGameModeChangeEvent.Cause.UNKNOWN, null);
                bridge.fire(change);
                if (change.isCancelled()) cancel();
            }
            case "player_criterion" -> {
                var advancement = server.advancements().get(event.get("advancement").getAsString());
                if (advancement == null) return;
                var grant = new com.destroystokyo.paper.event.player.PlayerAdvancementCriterionGrantEvent(player, advancement, event.get("criterion").getAsString());
                bridge.fire(grant);
                if (grant.isCancelled()) cancel();
            }
            case "player_advancement" -> {
                var advancement = server.advancements().get(event.get("advancement").getAsString());
                if (advancement == null) return;
                var texts = net.kyori.adventure.text.serializer.gson.GsonComponentSerializer.gson();
                Component line = event.has("message") && !event.get("message").isJsonNull() ? texts.deserializeFromTree(event.get("message")) : null;
                PlayerAdvancementDoneEvent done = new PlayerAdvancementDoneEvent(player, advancement, line);
                bridge.fire(done);
                if (!java.util.Objects.equals(line, done.message())) bridge.outbox().send("replace_announcement", "text", done.message() == null ? com.google.gson.JsonNull.INSTANCE : texts.serializeToTree(done.message()));
            }
            case "player_recipes" -> {
                JsonArray kept = new JsonArray();
                int place = 0;
                for (JsonElement name : event.getAsJsonArray("recipes")) {
                    PlayerRecipeDiscoverEvent discover = new PlayerRecipeDiscoverEvent(player, org.bukkit.NamespacedKey.fromString(name.getAsString()), true);
                    bridge.fire(discover);
                    if (discover.isCancelled()) kept.add(place);
                    place++;
                }
                if (!kept.isEmpty()) bridge.outbox().send("keep_blocks", "list", kept);
            }
            case "player_statistic" -> statistic(player, event);
            case "menu_click" -> { if (player.menus.showing(event.get("menu").getAsInt())) player.menus.click(event.get("slot").getAsInt(), event.get("button").getAsInt(), event.get("mode").getAsInt()); }
            case "menu_close" -> { if (player.menus.showing(event.get("menu").getAsInt())) player.menus.closed(InventoryCloseEvent.Reason.PLAYER); }
            case "plugin_message" -> server.getMessenger().dispatchIncomingMessage(player, event.get("channel").getAsString(), java.util.Base64.getDecoder().decode(event.get("data").getAsString()));
            default -> throw new IllegalArgumentException("Unknown server event " + event.get("event"));
        }
    }
    private void statistic(CraftPlayer player, JsonObject event) {
        String name = event.get("name").getAsString();
        org.bukkit.Statistic statistic = org.bukkit.craftbukkit.entity.PlayerJournal.find(event.get("kind").getAsString(), name);
        if (statistic == null) return;
        int before = event.get("before").getAsInt();
        int after = event.get("after").getAsInt();
        org.bukkit.NamespacedKey key = org.bukkit.NamespacedKey.fromString(name);
        PlayerStatisticIncrementEvent grown = switch (statistic.getType()) {
            case UNTYPED -> new PlayerStatisticIncrementEvent(player, statistic, before, after);
            case ENTITY -> { var type = org.bukkit.Registry.ENTITY_TYPE.get(key); yield type == null ? null : new PlayerStatisticIncrementEvent(player, statistic, before, after, type); }
            default -> { var material = org.bukkit.Registry.MATERIAL.get(key); yield material == null ? null : new PlayerStatisticIncrementEvent(player, statistic, before, after, material); }
        };
        if (grown == null) return;
        bridge.fire(grown);
        if (grown.isCancelled()) cancel();
    }
    private void cancel() { bridge.outbox().send("cancel"); }

    private void command(CraftPlayer player, String line) {
        PlayerCommandPreprocessEvent command = new PlayerCommandPreprocessEvent(player, "/" + line, new LinkedHashSet<>(server.getOnlinePlayers()));
        bridge.fire(command);
        String message = command.getMessage();
        rewritten(command.isCancelled(), line, message.startsWith("/") ? message.substring(1) : message);
    }
    private void rewritten(boolean cancelled, String before, String after) {
        if (cancelled) cancel(); else if (!after.equals(before)) bridge.outbox().send("replace_command", "command", after);
    }
    /** A plugin command. The names of players and the console differ only in what they may do. */
    public List<String> run(ServerView.PlayerData actor, String line) {
        if (actor == null) return bridge.execute(server.getConsoleSender(), line);
        bridge.execute(server.players().observe(actor), line);
        return List.of();
    }
    public List<String> complete(ServerView.PlayerData actor, String line) {
        var sender = actor == null ? server.getConsoleSender() : server.players().observe(actor);
        List<String> found = bridge.complete(sender, line);
        TabCompleteEvent event = new TabCompleteEvent(sender, "/" + line, new ArrayList<>(found), true, null);
        bridge.fire(event);
        return event.isCancelled() ? List.of() : event.getCompletions();
    }

    private World world(JsonObject event) { return server.worlds().dimension(event.get("dimension").getAsString()); }
    private Block block(JsonObject event) { return world(event).getBlockAt(event.get("x").getAsInt(), event.get("y").getAsInt(), event.get("z").getAsInt()); }
    private Location location(JsonObject event) {
        return new Location(world(event), event.get("x").getAsDouble(), event.get("y").getAsDouble(), event.get("z").getAsDouble(), event.has("yaw") ? event.get("yaw").getAsFloat() : 0, event.has("pitch") ? event.get("pitch").getAsFloat() : 0);
    }
    private static EquipmentSlot hand(JsonObject event) { return event.has("offhand") && event.get("offhand").getAsBoolean() ? EquipmentSlot.OFF_HAND : EquipmentSlot.HAND; }

    private void place(CraftPlayer player, JsonObject event) {
        Block block = block(event);
        BlockData placed = Bukkit.createBlockData(event.get("block").getAsString());
        var before = block.getState();
        // Listeners look at the block as if it already stood there.
        CraftWorld world = (CraftWorld) block.getWorld();
        String old = bridge.blocks().block(world.dimension(), block.getX(), block.getY(), block.getZ());
        bridge.blocks().preview(world.dimension(), block.getX(), block.getY(), block.getZ(), placed.getAsString());
        try {
            Block against = event.has("against") ? world.getBlockAt(at(event, 0), at(event, 1), at(event, 2)) : block;
            EquipmentSlot hand = hand(event);
            BlockPlaceEvent place = new BlockPlaceEvent(block, before, against, player.getInventory().getItem(hand), player, true, hand);
            bridge.fire(place);
            if (place.isCancelled() || !place.canBuild()) cancel();
        } finally { bridge.blocks().preview(world.dimension(), block.getX(), block.getY(), block.getZ(), old); }
    }
    private static int at(JsonObject event, int axis) { return event.getAsJsonArray("against").get(axis).getAsInt(); }

    private void interact(CraftPlayer player, JsonObject event) {
        String kind = event.has("action") ? event.get("action").getAsString() : "right_click_block";
        Action action = Action.valueOf(kind.toUpperCase(Locale.ROOT));
        boolean air = action == Action.LEFT_CLICK_AIR || action == Action.RIGHT_CLICK_AIR;
        EquipmentSlot hand = hand(event);
        ItemStack item = player.getInventory().getItem(hand);
        BlockFace face = event.has("face") ? BlockFace.valueOf(event.get("face").getAsString().toUpperCase(Locale.ROOT)) : BlockFace.UP;
        PlayerInteractEvent interact = new PlayerInteractEvent(player, action, item == null || item.isEmpty() ? null : item, air ? null : block(event), air ? BlockFace.SELF : face, action == Action.PHYSICAL ? null : hand);
        bridge.fire(interact);
        boolean noBlock = interact.useInteractedBlock() == Event.Result.DENY, noItem = interact.useItemInHand() == Event.Result.DENY;
        if (air ? noItem : noBlock && noItem || noBlock) cancel(); else if (noItem) bridge.outbox().send("deny_item");
    }

    private Entity entity(JsonObject event, String field) { return !event.has(field) || event.get(field).isJsonNull() ? null : entity(event.getAsJsonObject(field)); }
    /** A player as {uuid} or any other entity as the server lists it. */
    private Entity entity(JsonObject value) {
        UUID id = UUID.fromString(value.get("uuid").getAsString());
        CraftPlayer player = server.players().get(id);
        return player != null ? player : org.bukkit.craftbukkit.entity.CraftMob.of((CraftWorld) world(value), value);
    }
    private void damage(JsonObject event) {
        Entity victim = entity(event, "entity"), attacker = entity(event, "attacker"), direct = entity(event, "direct");
        if (victim == null) return;
        EntityDamageEvent.DamageCause cause = EntityDamageEvent.DamageCause.valueOf(event.get("cause").getAsString().toUpperCase(Locale.ROOT));
        double amount = event.get("amount").getAsDouble();
        Entity damager = direct != null ? direct : attacker;
        EntityDamageEvent damage = damager == null ? new EntityDamageEvent(victim, cause, amount) : new EntityDamageByEntityEvent(victim, damager, cause, amount);
        bridge.fire(damage);
        if (damage.isCancelled()) cancel(); else if (damage.getFinalDamage() != amount) bridge.outbox().send("replace_damage", "amount", Math.max(0, damage.getFinalDamage()));
    }

    /** Blocks that changed by themselves. The answer names those that must stay. */
    private void nature(JsonObject event) {
        World world = world(event);
        JsonArray list = event.getAsJsonArray("list"), kept = new JsonArray();
        for (int index = 0; index < list.size(); index++) if (!allowed(world, list.get(index).getAsJsonObject())) kept.add(index);
        if (!kept.isEmpty()) bridge.outbox().send("keep_blocks", "list", kept);
    }

    private static Block place(World world, JsonElement at) { JsonArray place = at.getAsJsonArray(); return world.getBlockAt(place.get(0).getAsInt(), place.get(1).getAsInt(), place.get(2).getAsInt()); }
    private static boolean fire(Material type) { return type == Material.FIRE || type == Material.SOUL_FIRE; }

    private boolean allowed(World world, JsonObject happening) {
        Block source = place(world, happening.get("at"));
        BlockData cause = server.createBlockData(happening.get("source").getAsString());
        List<BlockState> states = new ArrayList<>();
        boolean allowed = true, sapling = Tag.SAPLINGS.isTagged(cause.getMaterial());
        for (JsonElement entry : happening.getAsJsonArray("changes")) {
            JsonObject change = entry.getAsJsonObject();
            Block block = place(world, change.get("at"));
            BlockData from = server.createBlockData(change.get("from").getAsString()), to = server.createBlockData(change.get("to").getAsString());
            BlockState next = block.getState();
            next.setBlockData(to);
            if (sapling) { states.add(next); continue; }
            Event told = event(source, cause, block, from, to, next);
            if (told == null) continue;
            bridge.fire(told);
            if (((Cancellable) told).isCancelled()) allowed = false;
        }
        // A sapling that only gets older stays what it is.
        if (!states.isEmpty() && states.stream().noneMatch(state -> state.getBlock().equals(source) && state.getType() == cause.getMaterial())) {
            StructureGrowEvent grow = new StructureGrowEvent(source.getLocation(), tree(cause.getMaterial(), states), false, null, states);
            bridge.fire(grow);
            allowed = !grow.isCancelled();
        }
        return allowed;
    }

    private static Event event(Block source, BlockData cause, Block block, BlockData from, BlockData to, BlockState next) {
        Material before = from.getMaterial(), after = to.getMaterial(), by = cause.getMaterial();
        boolean here = block.equals(source);
        if (fire(by) || by == Material.LAVA) {
            if (fire(before) && fire(after)) return null;
            if (fire(before)) return new BlockFadeEvent(block, next);
            if (!from.getMaterial().isAir()) return new BlockBurnEvent(block, source);
            return new BlockIgniteEvent(block, by == Material.LAVA ? BlockIgniteEvent.IgniteCause.LAVA : BlockIgniteEvent.IgniteCause.SPREAD, source);
        }
        if (Tag.LEAVES.isTagged(by)) return here ? new LeavesDecayEvent(block) : null;
        if (Tag.CAULDRONS.isTagged(before) && Tag.CAULDRONS.isTagged(after)) return new CauldronLevelChangeEvent(block, null, CauldronLevelChangeEvent.ChangeReason.NATURAL_FILL, next);
        if (before == Material.FARMLAND) return after == Material.FARMLAND ? new MoistureChangeEvent(block, next) : new BlockFadeEvent(block, next);
        if (here && (before == Material.ICE || before == Material.SNOW && after != Material.SNOW || after == Material.DIRT || after == Material.NETHERRACK || before == Material.REDSTONE_ORE || before == Material.DEEPSLATE_REDSTONE_ORE)) return new BlockFadeEvent(block, next);
        if (after == Material.ICE || after == Material.SNOW || before.name().contains("COPPER") || before.name().contains("LIGHTNING_ROD") || after == Material.CLAY) return new BlockFormEvent(block, next);
        if (!here && (before.isAir() || before == Material.DIRT) && by != Material.CACTUS && by != Material.SUGAR_CANE && by != Material.MELON_STEM && by != Material.PUMPKIN_STEM) return new BlockSpreadEvent(block, source, next);
        return new BlockGrowEvent(block, next);
    }

    private static TreeType tree(Material sapling, List<BlockState> states) {
        boolean wide = states.stream().filter(state -> Tag.LOGS.isTagged(state.getType())).anyMatch(state -> states.stream().anyMatch(other -> Tag.LOGS.isTagged(other.getType()) && other.getY() == state.getY() && other.getX() == state.getX() + 1 && other.getZ() == state.getZ()));
        return switch (sapling) {
            case SPRUCE_SAPLING -> wide ? TreeType.MEGA_REDWOOD : TreeType.REDWOOD;
            case BIRCH_SAPLING -> TreeType.BIRCH;
            case JUNGLE_SAPLING -> wide ? TreeType.JUNGLE : TreeType.SMALL_JUNGLE;
            case ACACIA_SAPLING -> TreeType.ACACIA;
            case DARK_OAK_SAPLING -> TreeType.DARK_OAK;
            case PALE_OAK_SAPLING -> TreeType.PALE_OAK;
            case CHERRY_SAPLING -> TreeType.CHERRY;
            case MANGROVE_PROPAGULE -> TreeType.MANGROVE;
            case AZALEA, FLOWERING_AZALEA -> TreeType.AZALEA;
            default -> TreeType.TREE;
        };
    }

    /** The list and the yield can be changed; the server breaks what is left in the list. */
    private void explosion(JsonObject event) {
        World world = world(event);
        List<Block> blocks = new ArrayList<>();
        for (JsonElement at : event.getAsJsonArray("blocks")) { JsonArray place = at.getAsJsonArray(); blocks.add(world.getBlockAt(place.get(0).getAsInt(), place.get(1).getAsInt(), place.get(2).getAsInt())); }
        List<Block> before = List.copyOf(blocks);
        float yield = event.get("yield").getAsFloat(), chosen;
        ExplosionResult result = event.get("decay").getAsBoolean() ? ExplosionResult.DESTROY_WITH_DECAY : ExplosionResult.DESTROY;
        Location center = new Location(world, event.get("x").getAsDouble(), event.get("y").getAsDouble(), event.get("z").getAsDouble());
        Entity source = entity(event, "entity");
        if (source != null) {
            EntityExplodeEvent explode = new EntityExplodeEvent(source, center, blocks, yield, result);
            bridge.fire(explode);
            if (explode.isCancelled()) { cancel(); return; }
            chosen = explode.getYield();
        } else {
            Block block = center.getBlock();
            BlockExplodeEvent explode = new BlockExplodeEvent(block, block.getState(), blocks, yield, result);
            bridge.fire(explode);
            if (explode.isCancelled()) { cancel(); return; }
            chosen = explode.getYield();
        }
        if (chosen == yield && before.equals(blocks)) return;
        JsonArray left = new JsonArray();
        for (Block block : blocks) { JsonArray place = new JsonArray(); place.add(block.getX()); place.add(block.getY()); place.add(block.getZ()); left.add(place); }
        bridge.outbox().send("replace_explosion", "blocks", left, "yield", chosen);
    }

    private void death(CraftPlayer player, JsonObject event) {
        List<ItemStack> drops = new ArrayList<>();
        if (event.has("drops")) for (JsonElement drop : event.getAsJsonArray("drops")) { ItemStack item = CraftItemStack.read(drop); if (item != null && !item.isEmpty()) drops.add(item); }
        List<ItemStack> before = drops.stream().map(ItemStack::clone).toList();
        Component message = event.has("text") ? GsonComponentSerializer.gson().deserializeFromTree(event.get("text")) : Component.text(player.getName() + " died");
        int experience = event.has("experience") ? event.get("experience").getAsInt() : 0;
        boolean kept = event.has("keep_inventory") && event.get("keep_inventory").getAsBoolean();
        PlayerDeathEvent death = new PlayerDeathEvent(player, org.bukkit.damage.DamageSource.builder(org.bukkit.damage.DamageType.GENERIC).build(), drops, experience, 0, 0, 0, message, true);
        death.setKeepInventory(kept); death.setKeepLevel(kept);
        bridge.fire(death);
        JsonObject answer = new JsonObject();
        if (death.deathMessage() == null) answer.addProperty("silent", true); else if (!death.deathMessage().equals(message)) answer.add("text", GsonComponentSerializer.gson().serializeToTree(death.deathMessage()));
        if (death.getKeepInventory() != kept) answer.addProperty("keep_inventory", death.getKeepInventory());
        if (death.getKeepLevel() != kept) answer.addProperty("keep_level", death.getKeepLevel());
        if (death.getDroppedExp() != experience) answer.addProperty("experience", death.getDroppedExp());
        if (!before.equals(death.getDrops())) { JsonArray changed = new JsonArray(); death.getDrops().forEach(item -> { if (item != null && !item.isEmpty()) changed.add(CraftItemStack.json(item)); }); answer.add("drops", changed); }
        if (answer.size() > 0) bridge.outbox().send("replace_death", "death", answer);
    }

    // Movement is compared once a tick, which is as often as the server applies it.
    void tick() {
        boolean moves = bridge.listening(PlayerMoveEvent.class), worlds = bridge.listening(PlayerChangedWorldEvent.class), teleports = bridge.listening(PlayerTeleportEvent.class);
        if (!moves && !worlds && !teleports) { places.clear(); return; }
        moved.clear();
        for (CraftPlayer player : server.players().online()) {
            Location now = player.getLocation(), before = places.put(player.getUniqueId(), now);
            if (before == null || before.equals(now)) continue;
            if (before.getWorld() != now.getWorld()) { if (worlds) bridge.fire(new PlayerChangedWorldEvent(player, before.getWorld())); continue; }
            // Further than a player can move in a tick: a teleport, which has its own event.
            if (before.distanceSquared(now) > 100) continue;
            if (!moves) continue;
            PlayerMoveEvent move = new PlayerMoveEvent(player, before.clone(), now.clone());
            bridge.fire(move);
            Location target = move.isCancelled() ? move.getFrom() : move.getTo();
            if (!move.isCancelled() && target.equals(now)) continue;
            player.teleport(target);
            places.put(player.getUniqueId(), target.clone());
        }
    }
    /** A plugin or the server moved the player; the next comparison starts there. */
    public void teleported(Player player, Location to) { places.put(player.getUniqueId(), to.clone()); }
}
