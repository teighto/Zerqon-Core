package org.bukkit.craftbukkit.inventory;

import com.google.gson.JsonArray;
import com.google.gson.JsonElement;
import com.google.gson.JsonNull;
import com.google.gson.JsonObject;
import io.github.teighto.zerqon.paper.PaperBridge;
import io.github.teighto.zerqon.paper.Stubs;
import java.util.ArrayList;
import java.util.HashMap;
import java.util.LinkedHashSet;
import java.util.List;
import java.util.Map;
import java.util.Set;
import net.kyori.adventure.text.Component;
import org.bukkit.craftbukkit.entity.CraftPlayer;
import org.bukkit.event.Event;
import org.bukkit.event.inventory.ClickType;
import org.bukkit.event.inventory.InventoryAction;
import org.bukkit.event.inventory.InventoryClickEvent;
import org.bukkit.event.inventory.InventoryCloseEvent;
import org.bukkit.event.inventory.InventoryDragEvent;
import org.bukkit.event.inventory.InventoryOpenEvent;
import org.bukkit.event.inventory.InventoryType;
import org.bukkit.inventory.Inventory;
import org.bukkit.inventory.InventoryView;
import org.bukkit.inventory.ItemStack;

/**
 * The window a plugin opened for one player. The bridge decides what a click does and the server
 * shows the result, so a cancelled click never moves an item.
 */
@SuppressWarnings({"deprecation", "removal"})
public final class Menus {
    private static int next;
    private final CraftPlayer player;
    private final CraftInventoryView own;
    private CraftInventoryView view;
    private CraftItemStack cursor;
    private JsonArray shown = new JsonArray();
    private JsonElement shownCursor = JsonNull.INSTANCE;
    private CraftInventory ender;
    private JsonArray enderSent;
    private Set<Integer> dragged;
    private int dragButton;

    public Menus(CraftPlayer player) {
        this.player = player;
        own = Stubs.create(CraftInventoryView.class, player, new CraftInventory(player, InventoryType.CRAFTING, 5, Component.translatable("container.crafting")), 0);
    }
    public static Menus of(CraftPlayer player) { return player.menus; }
    public InventoryView view() { return view == null ? own : view; }
    public ItemStack cursor() { return cursor == null ? ItemStack.empty() : cursor; }
    public void cursor(ItemStack item) { cursor = item == null || item.isEmpty() ? null : CraftItemStack.asCraftCopy(item); }
    private PaperBridge bridge() { return player.getServer().bridge(); }

    /** What the client calls this kind of window. */
    private static String kind(Inventory inventory) {
        return switch (inventory.getType()) {
            case HOPPER -> "hopper"; case DISPENSER, DROPPER, CRAFTER -> "generic_3x3"; case SHULKER_BOX -> "shulker_box"; case ANVIL -> "anvil"; case BEACON -> "beacon";
            case BREWING -> "brewing_stand"; case FURNACE -> "furnace"; case BLAST_FURNACE -> "blast_furnace"; case SMOKER -> "smoker"; case WORKBENCH -> "crafting";
            case ENCHANTING -> "enchantment"; case GRINDSTONE -> "grindstone"; case LOOM -> "loom"; case STONECUTTER -> "stonecutter"; case CARTOGRAPHY -> "cartography_table";
            case SMITHING, SMITHING_NEW -> "smithing"; case LECTERN -> "lectern"; case MERCHANT -> "merchant";
            default -> { if (inventory.getSize() % 9 != 0 || inventory.getSize() > 54) throw new IllegalArgumentException("Cannot show an inventory of " + inventory.getSize() + " slots"); yield "generic_9x" + inventory.getSize() / 9; }
        };
    }
    public InventoryView open(Inventory target) {
        bridge().checkThread();
        if (!(target instanceof CraftInventory top)) throw new IllegalArgumentException("Unknown inventory " + target);
        String kind = kind(target);
        CraftInventoryView opened = Stubs.create(CraftInventoryView.class, player, top, next = next % 100 + 1);
        InventoryOpenEvent event = new InventoryOpenEvent(opened);
        bridge().fire(event);
        if (event.isCancelled()) return null;
        if (view != null) closed(InventoryCloseEvent.Reason.OPEN_NEW);
        view = opened;
        top.watching().add(player);
        shown = items(top);
        player.send("open_menu", "menu", view.id, "kind", kind, "title", event.titleOverride() != null ? event.titleOverride() : view.title(), "items", shown);
        return view;
    }
    void retitle() { if (view != null) player.send("open_menu", "menu", view.id, "kind", kind(view.getTopInventory()), "title", view.title(), "items", shown = items((CraftInventory) view.getTopInventory())); }
    private static JsonArray items(CraftInventory inventory) { JsonArray items = new JsonArray(); for (ItemStack item : inventory.getContents()) items.add(CraftItemStack.json(item)); return items; }
    public void close(InventoryCloseEvent.Reason reason) {
        bridge().checkThread();
        player.send("close_menu");
        if (view != null) closed(reason);
    }
    /** The window is gone, by the player's or the plugin's will. */
    public void closed(InventoryCloseEvent.Reason reason) {
        CraftInventoryView gone = view;
        if (gone == null) return;
        bridge().fire(new InventoryCloseEvent(gone, reason));
        ((CraftInventory) gone.getTopInventory()).watching().remove(player);
        if (view == gone) view = null;
        if (cursor != null) { for (ItemStack rest : player.getInventory().addItem(cursor).values()) player.getWorld().dropItemNaturally(player.getLocation(), rest); cursor = null; shownCursor = JsonNull.INSTANCE; }
    }
    public boolean showing(int id) { return view != null && view.id == id; }

    public Inventory enderChest() {
        if (ender == null) ender = new CraftInventory(player, InventoryType.ENDER_CHEST, 27, Component.translatable("container.enderchest"));
        if (enderSent == null) {
            JsonObject query = new JsonObject();
            query.addProperty("query", "ender_chest"); query.addProperty("uuid", player.getUniqueId().toString());
            JsonArray items = bridge().view().ask(query).getAsJsonArray("items");
            for (int slot = 0; slot < 27; slot++) ender.setItem(slot, CraftItemStack.read(items.get(slot)));
            enderSent = items(ender);
        }
        return ender;
    }
    /** Sends slots that changed since they were shown. */
    public void flush() {
        if (enderSent != null) {
            JsonArray now = items(ender);
            for (int slot = 0; slot < now.size(); slot++) if (!now.get(slot).equals(enderSent.get(slot))) player.send("set_ender_slot", "slot", slot, "item", now.get(slot));
            enderSent = view != null && view.getTopInventory() == ender ? now : null;
        }
        if (view == null) return;
        JsonArray now = items((CraftInventory) view.getTopInventory());
        JsonElement held = CraftItemStack.json(cursor);
        if (now.equals(shown) && held.equals(shownCursor)) return;
        shown = now; shownCursor = held;
        player.send("menu_items", "menu", view.id, "items", now, "cursor", held);
    }
    private void refresh() { shownCursor = new com.google.gson.JsonPrimitive(false); }

    public void click(int raw, int button, int mode) {
        if (view == null) return;
        refresh();
        if (mode == 5) { drag(raw, button); return; }
        if (raw >= view.countSlots()) return;
        ClickType click = switch (mode) {
            case 0 -> raw < 0 ? button == 0 ? ClickType.WINDOW_BORDER_LEFT : ClickType.WINDOW_BORDER_RIGHT : button == 0 ? ClickType.LEFT : ClickType.RIGHT;
            case 1 -> button == 0 ? ClickType.SHIFT_LEFT : ClickType.SHIFT_RIGHT;
            case 2 -> button == 40 ? ClickType.SWAP_OFFHAND : ClickType.NUMBER_KEY;
            case 3 -> ClickType.MIDDLE;
            case 4 -> button == 0 ? ClickType.DROP : ClickType.CONTROL_DROP;
            case 6 -> ClickType.DOUBLE_CLICK;
            default -> ClickType.UNKNOWN;
        };
        if (raw < 0 && raw != -999) return;
        CraftInventoryView current = view;
        ItemStack target = raw < 0 ? null : current.getItem(raw);
        InventoryAction action = action(click, target);
        InventoryClickEvent event = new InventoryClickEvent(current, current.getSlotType(raw), raw, click, action, click == ClickType.NUMBER_KEY ? button : -1);
        bridge().fire(event);
        if (event.getResult() == Event.Result.DENY || view != current) return;
        apply(current, raw, click, button);
    }
    private InventoryAction action(ClickType click, ItemStack target) {
        boolean empty = target == null, held = cursor != null;
        return switch (click) {
            case LEFT -> !held ? empty ? InventoryAction.NOTHING : InventoryAction.PICKUP_ALL : empty || target.isSimilar(cursor) ? InventoryAction.PLACE_ALL : InventoryAction.SWAP_WITH_CURSOR;
            case RIGHT -> !held ? empty ? InventoryAction.NOTHING : InventoryAction.PICKUP_HALF : empty || target.isSimilar(cursor) ? InventoryAction.PLACE_ONE : InventoryAction.SWAP_WITH_CURSOR;
            case SHIFT_LEFT, SHIFT_RIGHT -> empty ? InventoryAction.NOTHING : InventoryAction.MOVE_TO_OTHER_INVENTORY;
            case NUMBER_KEY, SWAP_OFFHAND -> InventoryAction.HOTBAR_SWAP;
            case DROP -> empty ? InventoryAction.NOTHING : InventoryAction.DROP_ONE_SLOT;
            case CONTROL_DROP -> empty ? InventoryAction.NOTHING : InventoryAction.DROP_ALL_SLOT;
            case WINDOW_BORDER_LEFT -> held ? InventoryAction.DROP_ALL_CURSOR : InventoryAction.NOTHING;
            case WINDOW_BORDER_RIGHT -> held ? InventoryAction.DROP_ONE_CURSOR : InventoryAction.NOTHING;
            case DOUBLE_CLICK -> held ? InventoryAction.COLLECT_TO_CURSOR : InventoryAction.NOTHING;
            case MIDDLE -> player.getGameMode() == org.bukkit.GameMode.CREATIVE && !empty ? InventoryAction.CLONE_STACK : InventoryAction.NOTHING;
            default -> InventoryAction.UNKNOWN;
        };
    }
    private static ItemStack amount(ItemStack item, int amount) { ItemStack copy = item.clone(); copy.setAmount(amount); return copy; }
    private void drop(ItemStack item) { player.getWorld().dropItem(player.getEyeLocation(), item); }
    private void apply(CraftInventoryView current, int raw, ClickType click, int button) {
        ItemStack target = raw < 0 ? null : current.getItem(raw);
        ItemStack held = cursor;
        switch (click) {
            case LEFT, RIGHT -> {
                boolean one = click == ClickType.RIGHT;
                if (held == null) {
                    if (target == null) return;
                    int taken = one ? (target.getAmount() + 1) / 2 : target.getAmount();
                    cursor(amount(target, taken));
                    current.setItem(raw, amount(target, target.getAmount() - taken));
                } else if (target == null || target.isSimilar(held)) {
                    int present = target == null ? 0 : target.getAmount();
                    int moved = Math.clamp(held.getMaxStackSize() - present, 0, one ? 1 : held.getAmount());
                    if (moved == 0) return;
                    current.setItem(raw, amount(held, present + moved));
                    cursor(amount(held, held.getAmount() - moved));
                } else { ItemStack taken = target.clone(); current.setItem(raw, held); cursor(taken); }
            }
            case SHIFT_LEFT, SHIFT_RIGHT -> {
                if (target == null) return;
                Inventory other = raw < current.getTopInventory().getSize() ? current.getBottomInventory() : current.getTopInventory();
                Map<Integer, ItemStack> rest = other.addItem(target.clone());
                current.setItem(raw, rest.isEmpty() ? null : rest.get(0));
            }
            case NUMBER_KEY, SWAP_OFFHAND -> {
                int slot = click == ClickType.SWAP_OFFHAND ? 40 : button;
                if (slot < 0 || slot > 8 && slot != 40) return;
                ItemStack other = player.getInventory().getItem(slot);
                ItemStack moved = other == null ? null : other.clone();
                player.getInventory().setItem(slot, target);
                current.setItem(raw, moved);
            }
            case DROP -> { if (target != null) { drop(amount(target, 1)); current.setItem(raw, amount(target, target.getAmount() - 1)); } }
            case CONTROL_DROP -> { if (target != null) { drop(target.clone()); current.setItem(raw, null); } }
            case WINDOW_BORDER_LEFT -> { if (held != null) { drop(held); cursor(null); } }
            case WINDOW_BORDER_RIGHT -> { if (held != null) { drop(amount(held, 1)); cursor(amount(held, held.getAmount() - 1)); } }
            case MIDDLE -> { if (target != null && player.getGameMode() == org.bukkit.GameMode.CREATIVE) cursor(amount(target, target.getMaxStackSize())); }
            case DOUBLE_CLICK -> {
                if (held == null) return;
                int total = held.getAmount();
                for (int slot = 0; slot < current.countSlots() && total < held.getMaxStackSize(); slot++) {
                    ItemStack item = current.getItem(slot);
                    if (item == null || !item.isSimilar(held)) continue;
                    int moved = Math.min(item.getAmount(), held.getMaxStackSize() - total);
                    total += moved;
                    current.setItem(slot, amount(item, item.getAmount() - moved));
                }
                cursor(amount(held, total));
            }
            default -> { }
        }
    }
    private void drag(int raw, int button) {
        int stage = button & 3;
        if (stage == 0) { dragged = new LinkedHashSet<>(); dragButton = button >> 2; return; }
        if (dragged == null) return;
        if (stage == 1) { if (raw >= 0 && raw < view.countSlots()) dragged.add(raw); return; }
        List<Integer> targets = new ArrayList<>(dragged);
        dragged = null;
        if (cursor == null || targets.isEmpty()) return;
        ItemStack held = cursor.clone();
        int share = dragButton == 1 ? 1 : dragButton == 2 ? held.getMaxStackSize() : Math.max(1, held.getAmount() / targets.size());
        int left = held.getAmount();
        Map<Integer, ItemStack> added = new HashMap<>();
        for (int slot : targets) {
            ItemStack present = view.getItem(slot);
            if (present != null && !present.isSimilar(held)) continue;
            int before = present == null ? 0 : present.getAmount();
            int moved = Math.min(Math.min(share, left), held.getMaxStackSize() - before);
            if (dragButton == 2) moved = held.getMaxStackSize() - before;
            if (moved <= 0) continue;
            if (dragButton != 2) left -= moved;
            added.put(slot, amount(held, before + moved));
        }
        CraftInventoryView current = view;
        InventoryDragEvent event = new InventoryDragEvent(current, left == 0 ? null : amount(held, left), held, dragButton == 1, added);
        bridge().fire(event);
        if (event.isCancelled() || view != current) return;
        event.getNewItems().forEach(current::setItem);
        cursor(event.getCursor());
    }
}
