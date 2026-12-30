package org.bukkit.craftbukkit.entity;

import java.util.Locale;
import org.bukkit.GameMode;
import org.bukkit.Location;
import org.bukkit.craftbukkit.CraftServer;
import org.bukkit.entity.HumanEntity;
import org.bukkit.inventory.ItemStack;
import org.bukkit.permissions.PermissibleBase;

@SuppressWarnings({"deprecation", "removal", "this-escape"})
public abstract class CraftHumanEntity extends CraftLivingEntity implements HumanEntity {
    /** Permission plugins replace this field by its name: keep the name and the type. The subclass sets it once it knows who it is. */
    protected PermissibleBase perm;

    protected CraftHumanEntity(CraftServer server) { super(server); }
    @Override protected PermissibleBase permissible() { return perm; }

    @Override public GameMode getGameMode() { String mode = text("gamemode"); return mode == null ? GameMode.SURVIVAL : GameMode.valueOf(mode.toUpperCase(Locale.ROOT)); }
    @Override public int getFoodLevel() { return (int) number("food", 20); }
    @Override public void setFoodLevel(int level) { change("food", level); }
    @Override public float getSaturation() { return (float) number("saturation", 5); }
    @Override public void setSaturation(float value) { change("saturation", value); }
    @Override public float getExhaustion() { return (float) number("exhaustion", 0); }
    @Override public void setExhaustion(float value) { change("exhaustion", value); }
    @Override public int getSaturatedRegenRate() { return 10; }
    @Override public int getUnsaturatedRegenRate() { return 80; }
    @Override public int getStarvationRate() { return 80; }
    @Override public boolean isBlocking() { return flag("blocking"); }
    @Override public int getSleepTicks() { return isSleeping() ? 1 : 0; }
    @Override public Location getLastDeathLocation() { return null; }
    @Override public ItemStack getItemInHand() { return getInventory().getItemInMainHand(); }
    @Override public void setItemInHand(ItemStack item) { getInventory().setItemInMainHand(item); }
    @Override public org.bukkit.inventory.EntityEquipment getEquipment() { return (org.bukkit.inventory.EntityEquipment) getInventory(); }
    @Override public org.bukkit.inventory.MainHand getMainHand() { return "left".equals(text("main_hand")) ? org.bukkit.inventory.MainHand.LEFT : org.bukkit.inventory.MainHand.RIGHT; }
    @Override public int getExpToLevel() { return needed((int) number("level", 0)); }
    protected static int needed(int level) { return level >= 30 ? 112 + (level - 30) * 9 : level >= 15 ? 37 + (level - 15) * 5 : 7 + level * 2; }
}
