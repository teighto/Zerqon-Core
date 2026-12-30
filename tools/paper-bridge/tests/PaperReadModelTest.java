package io.github.teighto.zerqon.paper;

import com.google.gson.JsonObject;
import com.google.gson.JsonParser;
import java.nio.file.Path;
import java.util.List;
import java.util.UUID;
import org.bukkit.Bukkit;
import org.bukkit.Location;
import org.bukkit.Material;
import org.bukkit.NamespacedKey;
import org.bukkit.Statistic;
import org.bukkit.attribute.Attribute;
import org.bukkit.attribute.AttributeModifier;
import org.bukkit.entity.Player;
import org.bukkit.inventory.EquipmentSlot;
import org.bukkit.inventory.EquipmentSlotGroup;

/** Players, worlds and events as plugins see them, and what plugins change through them. */
public final class PaperReadModelTest {
    private static int checks;
    private PaperReadModelTest() {}

    public static void main(String[] args) throws Exception {
        FakeServer server = new FakeServer();
        try (PaperBridge bridge = new PaperBridge(Path.of(args[0]), plugin -> () -> {}, server)) {
            Path jar = Path.of(args[1]);
            bridge.begin();
            var started = bridge.start(java.util.Map.of(jar, PaperBridge.description(jar))).getFirst();
            check(started.failure() == null && started.plugin().isEnabled(), "plugin starts");
            var first = bridge.drain();
            check(names(first, "register_command").contains("probe") && names(first, "register_command").contains("paperprobe:p"), "commands reach the server");
            check(first.stream().filter(action -> action.get("action").getAsString().equals("subscribe")).findFirst().orElseThrow()
                    .get("events").toString().equals("[\"player_chat\",\"block_break\"]"), "only wanted events are subscribed");

            UUID id = new UUID(1, 1);
            var data = server.join(FakeServer.player(id, 1, "Alex", 1.5, false));
            bridge.begin(); bridge.events().joined(data); bridge.drain();
            Player player = java.util.Objects.requireNonNull(Bukkit.getPlayer(id));
            check(Bukkit.getPlayer(id) == player && Bukkit.getPlayerExact("alex") == player, "a player is one object");
            check(player.getPlayer() == player && player.isOnline() && player.getEntityId() == 1, "player identity");
            check(player.getWorld() == Bukkit.getWorld(FakeServer.WORLD) && player.getWorld() == Bukkit.getWorld("world"), "a world is one object");
            Location copy = player.getLocation();
            copy.setX(500);
            check(player.getLocation().getX() == 1.5, "changing a location copy moves nobody");
            boolean immutable = false;
            try { Bukkit.getOnlinePlayers().clear(); } catch (UnsupportedOperationException expected) { immutable = true; }
            check(immutable, "the player list cannot be changed");
            boolean blocks = System.getProperty("zerqon.data") != null;
            if (blocks) check(player.getWorld().getBlockAt(0, 63, 0).getType() == Material.STONE && player.getWorld().getBlockAt(0, 64, 0).getType() == Material.AIR, "blocks are read");

            bridge.begin();
            player.sendMessage("hello");
            if (blocks) player.getWorld().getBlockAt(3, 70, 3).setType(Material.GOLD_BLOCK);
            if (blocks) check(player.getWorld().getBlockAt(3, 70, 3).getType() == Material.GOLD_BLOCK, "a changed block is seen at once");
            check(player.teleport(new Location(player.getWorld(), 9.5, 80, 9.5)) && player.getLocation().getX() == 9.5, "a teleport is seen at once");
            String changes = bridge.drain().toString();
            check(changes.contains("hello") && changes.contains("minecraft:gold_block") == blocks && changes.contains("9.5"), "changes are sent: " + changes);

            bridge.begin();
            constants();
            attributes(player);
            changes = bridge.drain().toString();
            check(changes.contains("update_attribute") && changes.contains("add_transient") && changes.contains("test:more"), "attributes are sent: " + changes);

            bridge.begin();
            journal(player, blocks);
            changes = bridge.drain().toString();
            check(changes.contains("award_criterion") && changes.contains("change_recipes") && changes.contains("change_statistic"), "the journal is sent: " + changes);
            journalEvents(bridge, data, started.plugin(), blocks);

            check(event(bridge, data, "{event:'block_break',dimension:'minecraft:overworld',x:0,y:63,z:0}").contains("\"cancel\""), "a plugin protects a block");
            check(!event(bridge, data, "{event:'block_break',dimension:'minecraft:overworld',x:1,y:63,z:0}").contains("\"cancel\""), "other blocks can be broken");
            String chat = event(bridge, data, "{event:'player_chat',message:'loud words'}");
            check(chat.contains("\"cancel\"") && chat.contains("LOUD WORDS"), "a plugin rewrites chat: " + chat);

            server.online.clear();
            bridge.begin(); bridge.events().left(data); bridge.drain();
            bridge.begin();
            check(Bukkit.getPlayer(id) == null && Bukkit.getOnlinePlayers().isEmpty() && !player.isOnline(), "a player who left is offline");
            var again = server.join(FakeServer.player(id, 2, "Alex", 20.5, false));
            bridge.begin(); bridge.events().joined(again); bridge.drain();
            Player next = java.util.Objects.requireNonNull(Bukkit.getPlayer(id));
            check(next != player && next.equals(player) && next.getEntityId() == 2 && next.getLocation().getX() == 20.5, "a new session is a new, equal player");
            for (int index = 10; index < 3000; index++) {
                var guest = server.join(FakeServer.player(new UUID(1, index), index, "User" + index, index, false));
                bridge.begin(); bridge.events().joined(guest);
                server.online.remove(guest.uuid());
                bridge.begin(); bridge.events().left(guest); bridge.drain();
            }
            bridge.begin();
            check(Bukkit.getOnlinePlayers().size() == 1 && Bukkit.getPlayer(id) == next, "thousands of short visits leave the others alone");
            bridge.begin();
        }
        System.out.println("Paper read model checks: " + checks + " passed");
    }

    private static String event(PaperBridge bridge, ServerView.PlayerData actor, String json) {
        bridge.begin();
        bridge.events().handle(JsonParser.parseString(json).getAsJsonObject(), actor);
        return bridge.drain().toString();
    }
    private static List<String> names(List<JsonObject> actions, String kind) {
        return actions.stream().filter(action -> action.get("action").getAsString().equals(kind)).map(action -> action.get("name").getAsString()).toList();
    }
    /** Constants of the API ask the server for things while their class loads. */
    @SuppressWarnings({"deprecation", "removal"})
    private static void constants() throws ReflectiveOperationException {
        for (var field : io.papermc.paper.registry.RegistryKey.class.getFields()) {
            if (!(field.getGenericType() instanceof java.lang.reflect.ParameterizedType generic)) continue;
            var element = generic.getActualTypeArguments()[0];
            if (element instanceof java.lang.reflect.ParameterizedType raw) element = raw.getRawType();
            Class.forName(((Class<?>) element).getName(), true, PaperReadModelTest.class.getClassLoader());
        }
        check(org.bukkit.block.Biome.PLAINS.getKey().getKey().equals("plains"), "biome constant");
        check(org.bukkit.block.Biome.CUSTOM.name().equals("CUSTOM"), "custom biome constant");
        check(!java.util.List.of(org.bukkit.block.Biome.values()).contains(org.bukkit.block.Biome.CUSTOM), "custom biome is in no registry");
    }

    @SuppressWarnings("deprecation")
    private static void attributes(Player player) {
        var health = java.util.Objects.requireNonNull(player.getAttribute(Attribute.MAX_HEALTH));
        check(health.getValue() == 20 && health.getModifiers().isEmpty() && player.getMaxHealth() == 20, "an ordinary player has 20 health");
        check(player.getAttribute(Attribute.FOLLOW_RANGE) == null, "players have no follow range");
        var more = new AttributeModifier(new NamespacedKey("test", "more"), 0.5, AttributeModifier.Operation.MULTIPLY_SCALAR_1);
        health.setBaseValue(40);
        health.addTransientModifier(more);
        check(health.getValue() == 60 && player.getMaxHealth() == 60 && more.equals(health.getModifier(more.getKey())), "attributes change at once: " + health.getValue());
        boolean twice = false;
        try { health.addModifier(more); } catch (IllegalArgumentException expected) { twice = true; }
        check(twice, "a modifier is added once");
        health.removeModifier(more);
        check(health.getValue() == 40, "a modifier is removed");

        var item = new org.bukkit.inventory.ItemStack(Material.STICK);
        var meta = item.getItemMeta();
        check(!meta.hasAttributeModifiers() && meta.getAttributeModifiers() == null, "an ordinary item has no own modifiers");
        var hand = new AttributeModifier(new NamespacedKey("test", "hand"), 3, AttributeModifier.Operation.ADD_NUMBER, EquipmentSlotGroup.MAINHAND);
        check(meta.addAttributeModifier(Attribute.ATTACK_DAMAGE, hand), "an item takes a modifier");
        item.setItemMeta(meta);
        var read = item.getItemMeta();
        check(read.getAttributeModifiers(Attribute.ATTACK_DAMAGE).contains(hand) && read.getAttributeModifiers(EquipmentSlot.HAND).size() == 1 && read.getAttributeModifiers(EquipmentSlot.OFF_HAND).isEmpty(), "an item keeps its modifiers");
        check(read.removeAttributeModifier(Attribute.ATTACK_DAMAGE) && !read.hasAttributeModifiers(), "an item loses its modifiers");
    }
    private static void journal(Player player, boolean items) {
        var root = java.util.Objects.requireNonNull(Bukkit.getAdvancement(new NamespacedKey("test", "root")));
        var child = java.util.Objects.requireNonNull(Bukkit.getAdvancement(new NamespacedKey("test", "child")));
        check(Bukkit.getAdvancement(new NamespacedKey("test", "none")) == null, "an unknown advancement is null");
        check(root.equals(child.getParent()) && root.equals(child.getRoot()) && root.getChildren().contains(child) && root.getDisplay() == null, "advancements form a tree");
        var display = java.util.Objects.requireNonNull(child.getDisplay());
        check(display.isHidden() && !display.doesAnnounceToChat() && display.frame() == io.papermc.paper.advancement.AdvancementDisplay.Frame.GOAL, "an advancement is described");
        if (items) check(display.icon().getType() == Material.STICK, "an advancement has an icon");
        check(player.getAdvancementProgress(root).isDone(), "one criterion of a group is enough");
        var progress = player.getAdvancementProgress(child);
        check(!progress.isDone() && progress.getRemainingCriteria().equals(java.util.Set.of("b")) && java.util.Objects.requireNonNull(progress.getDateAwarded("a")).getTime() == 1000, "progress is read");
        check(progress.awardCriteria("b") && !progress.awardCriteria("b") && !progress.awardCriteria("c") && progress.isDone(), "a criterion is given once");
        check(progress.revokeCriteria("a") && !progress.isDone(), "a criterion is taken away");

        NamespacedKey bread = NamespacedKey.minecraft("bread");
        NamespacedKey stick = NamespacedKey.minecraft("stick");
        check(player.hasDiscoveredRecipe(stick) && !player.hasDiscoveredRecipe(bread), "known recipes are read");
        check(player.discoverRecipes(List.of(bread, stick, NamespacedKey.minecraft("none"))) == 1 && player.hasDiscoveredRecipe(bread), "only new recipes count");
        check(player.undiscoverRecipe(stick) && player.getDiscoveredRecipes().equals(java.util.Set.of(bread)), "a recipe is forgotten");

        check(player.getStatistic(Statistic.PLAY_ONE_MINUTE) == 40 && player.getStatistic(Statistic.JUMP) == 0, "statistics are read");
        player.incrementStatistic(Statistic.JUMP, 3);
        player.decrementStatistic(Statistic.JUMP);
        check(player.getStatistic(Statistic.JUMP) == 2, "statistics change at once");
        boolean refused = false;
        try { player.getStatistic(Statistic.MINE_BLOCK); } catch (IllegalArgumentException expected) { refused = true; }
        check(refused, "a statistic about blocks needs a block");
        if (items) check(player.getStatistic(Statistic.MINE_BLOCK, Material.STONE) == 7, "statistics about blocks are read");
    }
    private static final class Judge implements org.bukkit.event.Listener {
        @org.bukkit.event.EventHandler void done(org.bukkit.event.player.PlayerAdvancementDoneEvent event) { event.message(net.kyori.adventure.text.Component.text("other line")); }
        @org.bukkit.event.EventHandler void criterion(com.destroystokyo.paper.event.player.PlayerAdvancementCriterionGrantEvent event) { event.setCancelled(event.getCriterion().equals("b")); }
        @org.bukkit.event.EventHandler void recipe(org.bukkit.event.player.PlayerRecipeDiscoverEvent event) { event.setCancelled(event.getRecipe().getKey().equals("bread")); }
        @org.bukkit.event.EventHandler void statistic(org.bukkit.event.player.PlayerStatisticIncrementEvent event) { event.setCancelled(event.getStatistic() == Statistic.JUMP && event.getNewValue() == 5); }
    }
    private static void journalEvents(PaperBridge bridge, ServerView.PlayerData data, org.bukkit.plugin.Plugin plugin, boolean items) {
        Judge judge = new Judge();
        bridge.begin();
        Bukkit.getPluginManager().registerEvents(judge, plugin);
        bridge.drain();
        check(event(bridge, data, "{event:'player_advancement',advancement:'test:child',message:'line'}").contains("other line"), "a plugin rewrites an announcement");
        check(event(bridge, data, "{event:'player_criterion',advancement:'test:child',criterion:'b'}").contains("\"cancel\""), "a plugin refuses a criterion");
        check(!event(bridge, data, "{event:'player_criterion',advancement:'test:child',criterion:'a'}").contains("\"cancel\""), "other criteria are given");
        check(event(bridge, data, "{event:'player_recipes',recipes:['minecraft:stick','minecraft:bread']}").contains("\"list\":[1]"), "a plugin keeps one recipe back");
        check(event(bridge, data, "{event:'player_statistic',kind:'minecraft:custom',name:'minecraft:jump',before:4,after:5}").contains("\"cancel\""), "a plugin stops a statistic");
        if (items) check(!event(bridge, data, "{event:'player_statistic',kind:'minecraft:mined',name:'minecraft:stone',before:4,after:5}").contains("\"cancel\""), "other statistics grow");
        bridge.begin();
        org.bukkit.event.HandlerList.unregisterAll(judge);
        bridge.drain();
    }
    private static void check(boolean result, String message) {
        if (!result) throw new AssertionError(message);
        checks++;
    }
}
