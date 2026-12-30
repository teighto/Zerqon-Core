package org.bukkit.craftbukkit.inventory;

import io.github.teighto.zerqon.paper.Stubs;
import java.util.function.UnaryOperator;
import net.kyori.adventure.key.Key;
import net.kyori.adventure.text.Component;
import net.kyori.adventure.text.event.HoverEvent;
import net.kyori.adventure.text.format.NamedTextColor;
import net.kyori.adventure.text.format.TextDecoration;
import org.bukkit.Color;
import org.bukkit.Material;
import org.bukkit.entity.EntityType;
import org.bukkit.inventory.ItemFactory;
import org.bukkit.inventory.ItemStack;
import org.bukkit.inventory.meta.ItemMeta;

@SuppressWarnings({"deprecation", "removal"})
public abstract class CraftItemFactory implements ItemFactory {
    static final Color LEATHER = Color.fromRGB(0xA06540);
    @Override public ItemMeta getItemMeta(Material type) { return type.isAir() ? null : CraftMetaItem.create(type, new CraftItemStack(type.getKey().toString(), 1)); }
    @Override public boolean isApplicable(ItemMeta meta, ItemStack item) { return isApplicable(meta, item.getType()); }
    @Override public boolean isApplicable(ItemMeta meta, Material type) { return meta != null && !type.isAir(); }
    @Override public boolean equals(ItemMeta left, ItemMeta right) { return left == right || (left == null ? isPlain(right) : right == null ? isPlain(left) : left.equals(right)); }
    private static boolean isPlain(ItemMeta meta) { return !((CraftMetaItem) meta).stored().hasItemMeta(); }
    @Override public ItemMeta asMetaFor(ItemMeta meta, ItemStack item) { return asMetaFor(meta, item.getType()); }
    @Override public ItemMeta asMetaFor(ItemMeta meta, Material type) {
        CraftItemStack stored = ((CraftMetaItem) meta).stored();
        return stored.getType() == type ? meta : CraftMetaItem.create(type, (CraftItemStack) stored.withType(type));
    }
    @Override public Color getDefaultLeatherColor() { return LEATHER; }
    @Override public ItemStack createItemStack(String input) {
        if (input.indexOf('[') >= 0) throw Stubs.unsupported("ItemFactory.createItemStack with components");
        Material type = Material.matchMaterial(input);
        if (type == null) throw new IllegalArgumentException("Unknown item " + input);
        return ItemStack.of(type);
    }
    @Override public Material getSpawnEgg(EntityType type) { return type == EntityType.UNKNOWN ? null : Material.matchMaterial(type.getKey().getKey() + "_spawn_egg"); }
    @Override public HoverEvent<HoverEvent.ShowItem> asHoverEvent(ItemStack item, UnaryOperator<HoverEvent.ShowItem> change) { return HoverEvent.showItem(change.apply(HoverEvent.ShowItem.showItem(Key.key(item.getType().getKey().toString()), item.getAmount()))); }
    @Override public Component displayName(ItemStack item) {
        ItemMeta meta = item.getItemMeta();
        Component name = meta != null && meta.hasCustomName() ? meta.customName().decorationIfAbsent(TextDecoration.ITALIC, TextDecoration.State.TRUE) : item.effectiveName();
        return Component.text("[").append(name).append(Component.text("]")).colorIfAbsent(meta != null && meta.hasEnchants() ? NamedTextColor.AQUA : NamedTextColor.WHITE);
    }
    @Override public String getI18NDisplayName(ItemStack item) { return item == null ? null : net.kyori.adventure.text.serializer.plain.PlainTextComponentSerializer.plainText().serialize(item.effectiveName()); }
    @Override public ItemStack ensureServerConversions(ItemStack item) { return item; }
}
