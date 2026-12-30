package org.bukkit.craftbukkit.inventory;

import java.util.ArrayList;
import java.util.HashMap;
import java.util.Iterator;
import java.util.List;
import java.util.ListIterator;
import java.util.Map;
import java.util.NoSuchElementException;
import net.kyori.adventure.text.Component;
import org.bukkit.Location;
import org.bukkit.Material;
import org.bukkit.entity.HumanEntity;
import org.bukkit.event.inventory.InventoryType;
import org.bukkit.inventory.Inventory;
import org.bukkit.inventory.InventoryHolder;
import org.bukkit.inventory.ItemStack;

/**
 * Slots kept in the bridge. Items handed out are the stored ones, so a plugin may change them in
 * place; whoever shows the inventory compares it with what was sent last.
 */
@SuppressWarnings({"deprecation", "removal"})
public class CraftInventory implements Inventory {
    protected final CraftItemStack[] slots;
    private final InventoryHolder holder;
    private final InventoryType type;
    private final Component title;
    private final List<HumanEntity> viewers = new ArrayList<>();
    private int stack = 99;

    public CraftInventory(InventoryHolder holder, InventoryType type, int size, Component title) { this.holder = holder; this.type = type; this.title = title; slots = new CraftItemStack[size]; }

    /** Brings the slots up to date before a read. */
    protected void load() {}
    public Component title() { return title; }
    private int check(int slot) { if (slot < 0 || slot >= slots.length) throw new ArrayIndexOutOfBoundsException("Slot " + slot + " is outside an inventory of " + slots.length); return slot; }
    @Override public int getSize() { return slots.length; }
    @Override public int getMaxStackSize() { return stack; }
    @Override public void setMaxStackSize(int size) { stack = size; }
    @Override public ItemStack getItem(int slot) { load(); CraftItemStack item = slots[check(slot)]; return item == null || item.isEmpty() ? null : item; }
    @Override public void setItem(int slot, ItemStack item) { load(); slots[check(slot)] = item == null || item.isEmpty() ? null : CraftItemStack.asCraftCopy(item); }
    protected int storage() { return slots.length; }
    @Override public ItemStack[] getContents() { ItemStack[] items = new ItemStack[slots.length]; for (int slot = 0; slot < items.length; slot++) items[slot] = getItem(slot); return items; }
    @Override public void setContents(ItemStack[] items) {
        if (items.length > slots.length) throw new IllegalArgumentException("Invalid inventory size (" + items.length + "); expected " + slots.length + " or less");
        for (int slot = 0; slot < slots.length; slot++) setItem(slot, slot < items.length ? items[slot] : null);
    }
    @Override public ItemStack[] getStorageContents() { return java.util.Arrays.copyOf(getContents(), storage()); }
    @Override public void setStorageContents(ItemStack[] items) {
        if (items.length > storage()) throw new IllegalArgumentException("Invalid inventory size (" + items.length + "); expected " + storage() + " or less");
        for (int slot = 0; slot < storage(); slot++) setItem(slot, slot < items.length ? items[slot] : null);
    }
    private int limit(ItemStack item) { return Math.min(getMaxStackSize(), Math.max(1, item.getMaxStackSize())); }
    @Override public HashMap<Integer, ItemStack> addItem(ItemStack... items) {
        HashMap<Integer, ItemStack> left = new HashMap<>();
        for (int index = 0; index < items.length; index++) {
            ItemStack item = java.util.Objects.requireNonNull(items[index], "ItemStack cannot be null");
            int rest = item.getAmount(), limit = limit(item);
            for (int slot = 0; slot < storage() && rest > 0; slot++) {
                ItemStack present = getItem(slot);
                if (present == null || !present.isSimilar(item) || present.getAmount() >= limit) continue;
                int moved = Math.min(rest, limit - present.getAmount());
                present.setAmount(present.getAmount() + moved);
                rest -= moved;
            }
            for (int slot = 0; slot < storage() && rest > 0; slot++) {
                if (getItem(slot) != null) continue;
                ItemStack placed = item.clone();
                placed.setAmount(Math.min(rest, limit));
                setItem(slot, placed);
                rest -= placed.getAmount();
            }
            if (rest > 0) { ItemStack over = item.clone(); over.setAmount(rest); left.put(index, over); }
        }
        return left;
    }
    private HashMap<Integer, ItemStack> take(int size, ItemStack... items) {
        HashMap<Integer, ItemStack> left = new HashMap<>();
        for (int index = 0; index < items.length; index++) {
            ItemStack item = java.util.Objects.requireNonNull(items[index], "ItemStack cannot be null");
            int rest = item.getAmount();
            for (int slot = 0; slot < size && rest > 0; slot++) {
                ItemStack present = getItem(slot);
                if (present == null || !present.isSimilar(item)) continue;
                int moved = Math.min(rest, present.getAmount());
                rest -= moved;
                if (moved == present.getAmount()) setItem(slot, null); else present.setAmount(present.getAmount() - moved);
            }
            if (rest > 0) { ItemStack over = item.clone(); over.setAmount(rest); left.put(index, over); }
        }
        return left;
    }
    @Override public HashMap<Integer, ItemStack> removeItem(ItemStack... items) { return take(storage(), items); }
    @Override public HashMap<Integer, ItemStack> removeItemAnySlot(ItemStack... items) { return take(slots.length, items); }
    private int count(java.util.function.Predicate<ItemStack> filter) { int total = 0; for (int slot = 0; slot < storage(); slot++) { ItemStack item = getItem(slot); if (item != null && filter.test(item)) total += item.getAmount(); } return total; }
    @Override public boolean contains(Material type) { return first(type) >= 0; }
    @Override public boolean contains(ItemStack item) { return first(item) >= 0; }
    @Override public boolean contains(Material type, int amount) { return amount <= 0 || count(item -> item.getType() == type) >= amount; }
    @Override public boolean contains(ItemStack item, int amount) { if (item == null) return false; if (amount <= 0) return true; int found = 0; for (ItemStack present : getStorageContents()) if (item.equals(present) && ++found >= amount) return true; return false; }
    @Override public boolean containsAtLeast(ItemStack item, int amount) { return item != null && (amount <= 0 || count(item::isSimilar) >= amount); }
    @Override public HashMap<Integer, ItemStack> all(Material type) { HashMap<Integer, ItemStack> found = new HashMap<>(); for (int slot = 0; slot < storage(); slot++) if (getItem(slot) != null && getItem(slot).getType() == type) found.put(slot, getItem(slot)); return found; }
    @Override public HashMap<Integer, ItemStack> all(ItemStack item) { HashMap<Integer, ItemStack> found = new HashMap<>(); if (item != null) for (int slot = 0; slot < storage(); slot++) if (item.equals(getItem(slot))) found.put(slot, getItem(slot)); return found; }
    @Override public int first(Material type) { for (int slot = 0; slot < storage(); slot++) if (getItem(slot) != null && getItem(slot).getType() == type) return slot; return -1; }
    @Override public int first(ItemStack item) { if (item != null) for (int slot = 0; slot < storage(); slot++) if (item.equals(getItem(slot))) return slot; return -1; }
    @Override public int firstEmpty() { for (int slot = 0; slot < storage(); slot++) if (getItem(slot) == null) return slot; return -1; }
    @Override public boolean isEmpty() { for (int slot = 0; slot < slots.length; slot++) if (getItem(slot) != null) return false; return true; }
    @Override public void remove(Material type) { for (int slot = 0; slot < storage(); slot++) if (getItem(slot) != null && getItem(slot).getType() == type) clear(slot); }
    @Override public void remove(ItemStack item) { for (int slot = 0; slot < storage(); slot++) if (item != null && item.equals(getItem(slot))) clear(slot); }
    @Override public void clear(int slot) { setItem(slot, null); }
    @Override public void clear() { for (int slot = 0; slot < slots.length; slot++) clear(slot); }
    @Override public int close() { List<HumanEntity> all = List.copyOf(viewers); all.forEach(HumanEntity::closeInventory); return all.size(); }
    List<HumanEntity> watching() { return viewers; }
    @Override public List<HumanEntity> getViewers() { return new ArrayList<>(viewers); }
    @Override public InventoryType getType() { return type; }
    @Override public InventoryHolder getHolder() { return holder; }
    @Override public InventoryHolder getHolder(boolean snapshot) { return holder; }
    @Override public Location getLocation() { return null; }
    @Override public ListIterator<ItemStack> iterator() { return iterator(0); }
    @Override public ListIterator<ItemStack> iterator(int start) {
        return new ListIterator<>() {
            private int next = start < 0 ? start + getSize() + 1 : start;
            private int last = -1;
            @Override public boolean hasNext() { return next < getSize(); }
            @Override public ItemStack next() { if (!hasNext()) throw new NoSuchElementException(); return getItem(last = next++); }
            @Override public boolean hasPrevious() { return next > 0; }
            @Override public ItemStack previous() { if (!hasPrevious()) throw new NoSuchElementException(); return getItem(last = --next); }
            @Override public int nextIndex() { return next; }
            @Override public int previousIndex() { return next - 1; }
            @Override public void set(ItemStack item) { if (last < 0) throw new IllegalStateException(); setItem(last, item); }
            @Override public void add(ItemStack item) { throw new UnsupportedOperationException("Can't change the size of an inventory!"); }
            @Override public void remove() { throw new UnsupportedOperationException("Can't change the size of an inventory!"); }
        };
    }
    static Map<Integer, ItemStack> none() { return Map.of(); }
    static Iterator<ItemStack> empty() { return List.<ItemStack>of().iterator(); }
}
