package org.bukkit.craftbukkit.inventory;

import com.google.gson.JsonArray;
import com.google.gson.JsonElement;
import com.google.gson.JsonObject;
import org.bukkit.craftbukkit.entity.CraftPlayer;
import org.bukkit.entity.HumanEntity;
import org.bukkit.event.inventory.InventoryType;
import org.bukkit.inventory.EntityEquipment;
import org.bukkit.inventory.EquipmentSlot;
import org.bukkit.inventory.ItemStack;
import org.bukkit.inventory.PlayerInventory;

/** The player's 41 slots in Bukkit's order: hotbar, storage, boots to helmet, off hand. */
@SuppressWarnings({"deprecation", "removal"})
public final class CraftInventoryPlayer extends CraftInventory implements PlayerInventory, EntityEquipment {
    private final CraftPlayer player;
    private JsonElement[] sent = new JsonElement[41];
    private boolean fresh;
    private int held;
    private int heldSent;

    public CraftInventoryPlayer(CraftPlayer player) { super(player, InventoryType.PLAYER, 41, net.kyori.adventure.text.Component.translatable("container.inventory")); this.player = player; }
    public void expire() { fresh = false; }

    @Override protected void load() {
        if (fresh) return;
        if (!player.getServer().bridge().isMainThread() || player.retired()) return;
        fresh = true;
        JsonObject query = new JsonObject();
        query.addProperty("query", "inventory");
        query.addProperty("uuid", player.getUniqueId().toString());
        JsonObject answer = player.getServer().bridge().view().ask(query);
        JsonArray items = answer.getAsJsonArray("items");
        for (int slot = 0; slot < slots.length; slot++) {
            JsonElement value = slot < items.size() ? items.get(slot) : com.google.gson.JsonNull.INSTANCE;
            sent[slot] = CraftItemStack.json(CraftItemStack.read(value));
            slots[slot] = CraftItemStack.read(value);
        }
        held = heldSent = answer.get("held").getAsInt();
    }
    /** Sends what changed since the slots were read. */
    public void flush() {
        if (!fresh) return;
        for (int slot = 0; slot < slots.length; slot++) {
            JsonElement now = CraftItemStack.json(slots[slot]);
            if (now.equals(sent[slot])) continue;
            player.send("set_slot", "slot", slot, "item", now);
            sent[slot] = now;
        }
        if (held != heldSent) { player.send("held_slot", "slot", held); heldSent = held; }
    }

    @Override protected int storage() { return 36; }
    @Override public HumanEntity getHolder() { return player; }
    @Override public int getHeldItemSlot() { load(); return held; }
    @Override public void setHeldItemSlot(int slot) { if (slot < 0 || slot > 8) throw new IllegalArgumentException("Slot (" + slot + ") is not between 0 and 8 inclusive"); load(); held = slot; }
    private static ItemStack some(ItemStack item) { return item == null ? ItemStack.empty() : item; }
    private int index(EquipmentSlot slot) {
        return switch (slot) { case HAND -> getHeldItemSlot(); case OFF_HAND -> 40; case FEET -> 36; case LEGS -> 37; case CHEST -> 38; case HEAD -> 39; default -> throw new IllegalArgumentException("Players have no slot " + slot); };
    }
    @Override public ItemStack getItem(EquipmentSlot slot) { ItemStack item = getItem(index(slot)); return slot == EquipmentSlot.HAND || slot == EquipmentSlot.OFF_HAND ? some(item) : item == null ? ItemStack.empty() : item; }
    @Override public void setItem(EquipmentSlot slot, ItemStack item) { setItem(index(slot), item); }
    @Override public void setItem(EquipmentSlot slot, ItemStack item, boolean silent) { setItem(slot, item); }
    @Override public ItemStack getItemInMainHand() { return some(getItem(getHeldItemSlot())); }
    @Override public void setItemInMainHand(ItemStack item) { setItem(getHeldItemSlot(), item); }
    @Override public void setItemInMainHand(ItemStack item, boolean silent) { setItemInMainHand(item); }
    @Override public ItemStack getItemInOffHand() { return some(getItem(40)); }
    @Override public void setItemInOffHand(ItemStack item) { setItem(40, item); }
    @Override public void setItemInOffHand(ItemStack item, boolean silent) { setItemInOffHand(item); }
    @Override public ItemStack getItemInHand() { return getItemInMainHand(); }
    @Override public void setItemInHand(ItemStack item) { setItemInMainHand(item); }
    @Override public ItemStack getHelmet() { return getItem(39); }
    @Override public ItemStack getChestplate() { return getItem(38); }
    @Override public ItemStack getLeggings() { return getItem(37); }
    @Override public ItemStack getBoots() { return getItem(36); }
    @Override public void setHelmet(ItemStack item) { setItem(39, item); }
    @Override public void setChestplate(ItemStack item) { setItem(38, item); }
    @Override public void setLeggings(ItemStack item) { setItem(37, item); }
    @Override public void setBoots(ItemStack item) { setItem(36, item); }
    @Override public void setHelmet(ItemStack item, boolean silent) { setHelmet(item); }
    @Override public void setChestplate(ItemStack item, boolean silent) { setChestplate(item); }
    @Override public void setLeggings(ItemStack item, boolean silent) { setLeggings(item); }
    @Override public void setBoots(ItemStack item, boolean silent) { setBoots(item); }
    @Override public ItemStack[] getArmorContents() { return new ItemStack[]{getBoots(), getLeggings(), getChestplate(), getHelmet()}; }
    @Override public void setArmorContents(ItemStack[] items) { for (int index = 0; index < 4; index++) setItem(36 + index, items != null && index < items.length ? items[index] : null); }
    @Override public ItemStack[] getExtraContents() { return new ItemStack[]{getItem(40)}; }
    @Override public void setExtraContents(ItemStack[] items) { setItem(40, items != null && items.length > 0 ? items[0] : null); }
    private static float always() { return 1; }
    private static void fixed() { throw new UnsupportedOperationException("Cannot set drop chance for PlayerInventory"); }
    @Override public float getItemInHandDropChance() { return always(); }
    @Override public float getItemInMainHandDropChance() { return always(); }
    @Override public float getItemInOffHandDropChance() { return always(); }
    @Override public float getHelmetDropChance() { return always(); }
    @Override public float getChestplateDropChance() { return always(); }
    @Override public float getLeggingsDropChance() { return always(); }
    @Override public float getBootsDropChance() { return always(); }
    @Override public float getDropChance(EquipmentSlot slot) { return always(); }
    @Override public void setItemInHandDropChance(float chance) { fixed(); }
    @Override public void setItemInMainHandDropChance(float chance) { fixed(); }
    @Override public void setItemInOffHandDropChance(float chance) { fixed(); }
    @Override public void setHelmetDropChance(float chance) { fixed(); }
    @Override public void setChestplateDropChance(float chance) { fixed(); }
    @Override public void setLeggingsDropChance(float chance) { fixed(); }
    @Override public void setBootsDropChance(float chance) { fixed(); }
    @Override public void setDropChance(EquipmentSlot slot, float chance) { fixed(); }
}
