package org.bukkit.craftbukkit.inventory;

import io.github.teighto.zerqon.paper.Stubs;
import java.util.List;
import net.kyori.adventure.text.Component;
import net.kyori.adventure.text.serializer.legacy.LegacyComponentSerializer;
import org.bukkit.Bukkit;
import org.bukkit.NamespacedKey;
import org.bukkit.craftbukkit.entity.CraftPlayer;
import org.bukkit.entity.HumanEntity;
import org.bukkit.event.inventory.InventoryType;
import org.bukkit.inventory.InventoryView;
import org.bukkit.inventory.MenuType;
import org.bukkit.inventory.view.builder.InventoryViewBuilder;
import org.bukkit.inventory.view.builder.LocationInventoryViewBuilder;
import org.bukkit.inventory.view.builder.MerchantInventoryViewBuilder;

/** A kind of window. */
@SuppressWarnings("deprecation")
public abstract class CraftMenuType implements MenuType.Typed<InventoryView, InventoryViewBuilder<InventoryView>> {
    private final NamespacedKey key;
    protected CraftMenuType(NamespacedKey key) { this.key = key; }
    public static MenuType of(NamespacedKey key) { return Stubs.create(CraftMenuType.class, key); }

    @Override public NamespacedKey getKey() { return key; }
    @Override public InventoryView create(HumanEntity player, String title) { return create(player, title == null ? null : LegacyComponentSerializer.legacySection().deserialize(title)); }
    @Override public InventoryView create(HumanEntity player, Component title) {
        String name = key.getKey();
        CraftInventory inventory = (CraftInventory) (name.startsWith("generic_9x")
                ? Bukkit.createInventory(player, 9 * Integer.parseInt(name.substring(10)), title == null ? InventoryType.CHEST.defaultTitle() : title)
                : title == null ? Bukkit.createInventory(player, kind(name)) : Bukkit.createInventory(player, kind(name), title));
        return Stubs.create(CraftInventoryView.class, (CraftPlayer) player, inventory, 0);
    }
    private static InventoryType kind(String name) {
        return switch (name) {
            case "generic_3x3" -> InventoryType.DISPENSER; case "crafter_3x3" -> InventoryType.CRAFTER; case "brewing_stand" -> InventoryType.BREWING; case "crafting" -> InventoryType.WORKBENCH;
            case "enchantment" -> InventoryType.ENCHANTING; case "cartography_table" -> InventoryType.CARTOGRAPHY;
            default -> InventoryType.valueOf(name.toUpperCase(java.util.Locale.ROOT));
        };
    }
    @Override public InventoryViewBuilder<InventoryView> builder() {
        // Every special builder adds only settings about the block behind the window, which has no block here.
        return Stubs.create(Builder.class, List.of(key.getKey().equals("merchant") ? MerchantInventoryViewBuilder.class : LocationInventoryViewBuilder.class), this, null);
    }
    @Override public MenuType.Typed<InventoryView, InventoryViewBuilder<InventoryView>> typed() { return this; }
    @SuppressWarnings("unchecked")
    @Override public <V extends InventoryView, B extends InventoryViewBuilder<V>> MenuType.Typed<V, B> typed(Class<V> view) { return (MenuType.Typed<V, B>) (Object) this; }
    @Override public Class<? extends InventoryView> getInventoryViewClass() { return InventoryView.class; }
    protected Object dispatch(String method, Object[] arguments) { if (method.equals("requiredFeatures")) return java.util.Set.of(); throw Stubs.unsupported("MenuType." + method); }

    public abstract static class Builder implements InventoryViewBuilder<InventoryView> {
        private final CraftMenuType type;
        private Component title;
        protected Builder(CraftMenuType type, Component title) { this.type = type; this.title = title; }
        protected Object dispatch(String method, Object[] arguments) {
            return switch (method) {
                case "copy" -> { Builder copy = (Builder) type.builder(); copy.title = title; yield copy; }
                case "title" -> { title = (Component) arguments[0]; yield this; }
                case "build" -> type.create((HumanEntity) arguments[0], title);
                case "checkReachable", "location", "merchant" -> this;
                default -> throw Stubs.unsupported("InventoryViewBuilder." + method);
            };
        }
    }
}
