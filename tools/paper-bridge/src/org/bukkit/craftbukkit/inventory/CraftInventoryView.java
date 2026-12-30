package org.bukkit.craftbukkit.inventory;

import io.github.teighto.zerqon.paper.Stubs;
import net.kyori.adventure.text.Component;
import net.kyori.adventure.text.serializer.legacy.LegacyComponentSerializer;
import org.bukkit.craftbukkit.entity.CraftPlayer;
import org.bukkit.entity.HumanEntity;
import org.bukkit.event.inventory.InventoryType;
import org.bukkit.inventory.Inventory;
import org.bukkit.inventory.InventoryView;
import org.bukkit.inventory.ItemStack;

/** An open window: a menu above, the player's own slots below. */
@SuppressWarnings({"deprecation", "removal"})
public abstract class CraftInventoryView implements InventoryView {
    private final CraftPlayer player;
    private final CraftInventory top;
    final int id;
    private Component title;

    protected CraftInventoryView(CraftPlayer player, CraftInventory top, int id) { this.player = player; this.top = top; this.id = id; title = top.title(); }
    @Override public Inventory getTopInventory() { return top; }
    @Override public Inventory getBottomInventory() { return player.getInventory(); }
    @Override public HumanEntity getPlayer() { return player; }
    @Override public InventoryType getType() { return top.getType(); }
    private boolean own() { return getType() == InventoryType.CRAFTING; }
    @Override public Inventory getInventory(int raw) { if (raw < 0) return null; if (raw >= countSlots()) throw new IllegalArgumentException("Slot " + raw + " is outside the window"); return raw < top.getSize() ? top : getBottomInventory(); }
    @Override public int convertSlot(int raw) {
        if (raw < top.getSize()) return raw;
        int slot = raw - top.getSize();
        if (own()) { if (slot < 4) return 39 - slot; slot -= 4; if (slot >= 36) return 40; }
        return slot >= 27 ? slot - 27 : slot + 9;
    }
    @Override public int countSlots() { return top.getSize() + (own() ? 41 : 36); }
    @Override public ItemStack getItem(int raw) { Inventory inventory = getInventory(raw); return inventory == null ? null : inventory.getItem(convertSlot(raw)); }
    @Override public void setItem(int raw, ItemStack item) { Inventory inventory = getInventory(raw); if (inventory != null) inventory.setItem(convertSlot(raw), item); else if (item != null) player.getWorld().dropItemNaturally(player.getLocation(), item); }
    @Override public ItemStack getCursor() { return player.menus.cursor(); }
    @Override public void setCursor(ItemStack item) { player.menus.cursor(item); }
    @Override public InventoryType.SlotType getSlotType(int raw) {
        if (raw < 0) return InventoryType.SlotType.OUTSIDE;
        if (raw < top.getSize()) return own() ? raw == 0 ? InventoryType.SlotType.RESULT : InventoryType.SlotType.CRAFTING : InventoryType.SlotType.CONTAINER;
        int slot = convertSlot(raw);
        return slot < 9 ? InventoryType.SlotType.QUICKBAR : slot >= 36 && slot < 40 ? InventoryType.SlotType.ARMOR : InventoryType.SlotType.CONTAINER;
    }
    @Override public void open() { player.openInventory(this); }
    @Override public void close() { player.closeInventory(); }
    @Override public boolean setProperty(Property property, int value) { player.send("menu_property", "menu", id, "property", property.getId(), "value", value); return true; }
    @Override public Component title() { return title; }
    @Override public String getTitle() { return LegacyComponentSerializer.legacySection().serialize(title); }
    @Override public String getOriginalTitle() { return LegacyComponentSerializer.legacySection().serialize(top.title()); }
    @Override public void setTitle(String text) { title = LegacyComponentSerializer.legacySection().deserialize(text); player.menus.retitle(); }
    protected Object dispatch(String method, Object[] arguments) { throw Stubs.unsupported("InventoryView." + method); }
}
