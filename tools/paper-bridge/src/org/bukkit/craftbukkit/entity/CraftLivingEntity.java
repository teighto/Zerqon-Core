package org.bukkit.craftbukkit.entity;

import java.util.ArrayList;
import java.util.Collection;
import java.util.List;
import java.util.Set;
import com.google.gson.JsonArray;
import com.google.gson.JsonElement;
import com.google.gson.JsonObject;
import org.bukkit.FluidCollisionMode;
import org.bukkit.Location;
import org.bukkit.Material;
import org.bukkit.NamespacedKey;
import org.bukkit.Registry;
import org.bukkit.attribute.Attribute;
import org.bukkit.attribute.AttributeInstance;
import org.bukkit.block.Block;
import org.bukkit.block.BlockFace;
import org.bukkit.craftbukkit.CraftServer;
import org.bukkit.entity.Entity;
import org.bukkit.entity.LivingEntity;
import org.bukkit.potion.PotionEffect;
import org.bukkit.potion.PotionEffectType;
import org.bukkit.util.BlockIterator;
import org.bukkit.util.RayTraceResult;
import org.bukkit.util.Vector;

@SuppressWarnings({"deprecation", "removal"})
public abstract class CraftLivingEntity extends CraftEntity implements LivingEntity {
    protected CraftLivingEntity(CraftServer server) { super(server); }

    @Override public double getHealth() { return Math.clamp(number("health", 20), 0, getMaxHealth()); }
    @Override public void setHealth(double health) {
        if (!(health >= 0 && health <= getMaxHealth())) throw new IllegalArgumentException("Health value (" + health + ") must be between 0 and " + getMaxHealth());
        change("health", health);
    }
    @Override public double getMaxHealth() { return number("max_health", 20); }
    @Override public void setMaxHealth(double health) { change("max_health", health); }
    @Override public void resetMaxHealth() { setMaxHealth(20); }
    @Override public double getAbsorptionAmount() { return number("absorption", 0); }
    @Override public void setAbsorptionAmount(double amount) { change("absorption", amount); }
    @Override public void damage(double amount) { damage(amount, (Entity) null); }
    @Override public void damage(double amount, Entity source) { bridge().outbox().send("damage", "entity", getEntityId(), "amount", amount, "source", source == null ? null : source.getEntityId()); }
    @Override public void heal(double amount, org.bukkit.event.entity.EntityRegainHealthEvent.RegainReason reason) { setHealth(Math.min(getMaxHealth(), getHealth() + amount)); }
    @Override public double getEyeHeight() { return getEyeHeight(false); }
    @Override public double getEyeHeight(boolean ignorePose) { return !ignorePose && isSneaking() ? 1.27 : getHeight() * 0.9; }
    @Override public Location getEyeLocation() { return getLocation().add(0, getEyeHeight(), 0); }
    @Override public int getRemainingAir() { return (int) number("air", 300); }
    @Override public void setRemainingAir(int ticks) { change("air", ticks); }
    @Override public int getMaximumAir() { return 300; }
    @Override public boolean isGliding() { return flag("gliding"); }
    @Override public boolean isSwimming() { return flag("swimming"); }
    @Override public boolean isRiptiding() { return false; }
    @Override public boolean isSleeping() { return flag("sleeping"); }
    @Override public boolean isClimbing() { return org.bukkit.Tag.CLIMBABLE.isTagged(getLocation().getBlock().getType()); }
    @Override public boolean isLeashed() { return false; }
    @Override public boolean isCollidable() { return true; }
    @Override public boolean hasAI() { return true; }
    @Override public int getNoDamageTicks() { return 0; }
    @Override public int getMaximumNoDamageTicks() { return 20; }
    @Override public org.bukkit.entity.Player getKiller() { return null; }

    @Override public Collection<PotionEffect> getActivePotionEffects() {
        List<PotionEffect> effects = new ArrayList<>();
        JsonArray known = state().getAsJsonArray("effects");
        if (known != null) for (JsonElement element : known) {
            JsonObject effect = element.getAsJsonObject();
            PotionEffectType type = Registry.MOB_EFFECT.get(NamespacedKey.fromString(effect.get("id").getAsString()));
            if (type != null) effects.add(new PotionEffect(type, effect.get("duration").getAsInt(), effect.get("amplifier").getAsInt(), false, effect.get("particles").getAsBoolean()));
        }
        return effects;
    }
    @Override public PotionEffect getPotionEffect(PotionEffectType type) { return getActivePotionEffects().stream().filter(effect -> effect.getType().equals(type)).findFirst().orElse(null); }
    @Override public boolean hasPotionEffect(PotionEffectType type) { return getPotionEffect(type) != null; }
    @Override public boolean addPotionEffect(PotionEffect effect) {
        bridge().outbox().send("add_effect", "entity", getEntityId(), "effect", effect.getType().getKey().toString(), "duration", effect.getDuration(), "amplifier", effect.getAmplifier(), "particles", effect.hasParticles());
        removeKnown(effect.getType());
        JsonObject added = new JsonObject();
        added.addProperty("id", effect.getType().getKey().toString()); added.addProperty("duration", effect.getDuration());
        added.addProperty("amplifier", effect.getAmplifier()); added.addProperty("particles", effect.hasParticles());
        if (!state().has("effects")) state().add("effects", new JsonArray());
        state().getAsJsonArray("effects").add(added);
        return true;
    }
    @Override public boolean addPotionEffect(PotionEffect effect, boolean force) { return addPotionEffect(effect); }
    @Override public boolean addPotionEffects(Collection<PotionEffect> effects) { effects.forEach(this::addPotionEffect); return true; }
    @Override public void removePotionEffect(PotionEffectType type) { bridge().outbox().send("remove_effect", "entity", getEntityId(), "effect", type.getKey().toString()); removeKnown(type); }
    @Override public boolean clearActivePotionEffects() { boolean any = !getActivePotionEffects().isEmpty(); for (PotionEffect effect : getActivePotionEffects()) removePotionEffect(effect.getType()); return any; }
    private void removeKnown(PotionEffectType type) {
        JsonArray known = state().getAsJsonArray("effects");
        if (known == null) return;
        JsonArray kept = new JsonArray();
        for (JsonElement effect : known) if (!effect.getAsJsonObject().get("id").getAsString().equals(type.getKey().toString())) kept.add(effect);
        state().add("effects", kept);
    }

    private List<Block> line(Set<Material> transparent, int distance, int keep) {
        List<Block> blocks = new ArrayList<>();
        for (BlockIterator path = new BlockIterator(getEyeLocation(), 0, Math.min(Math.max(distance, 1), 120)); path.hasNext();) {
            Block block = path.next();
            blocks.add(block);
            if (keep > 0 && blocks.size() > keep) blocks.removeFirst();
            Material type = block.getType();
            if (transparent == null ? !type.isAir() : !transparent.contains(type)) break;
        }
        return blocks;
    }
    @Override public List<Block> getLineOfSight(Set<Material> transparent, int distance) { return line(transparent, distance, 0); }
    @Override public Block getTargetBlock(Set<Material> transparent, int distance) { return line(transparent, distance, 1).getFirst(); }
    @Override public List<Block> getLastTwoTargetBlocks(Set<Material> transparent, int distance) { return line(transparent, distance, 2); }
    @Override public RayTraceResult rayTraceBlocks(double distance) { return rayTraceBlocks(distance, FluidCollisionMode.NEVER); }
    @Override public RayTraceResult rayTraceBlocks(double distance, FluidCollisionMode fluids) { Location eye = getEyeLocation(); return getWorld().rayTraceBlocks(eye, eye.getDirection(), distance, fluids, false); }
    @Override public void damage(double amount, org.bukkit.damage.DamageSource source) { damage(amount, source.getCausingEntity()); }
    @Override public Block getTargetBlock(int distance, com.destroystokyo.paper.block.TargetBlockInfo.FluidMode fluids) { return getTargetBlockExact(distance, fluids.bukkit); }
    @Override public Entity getTargetEntity(int distance, boolean ignoreBlocks) {
        RayTraceResult hit = getWorld().rayTraceEntities(getEyeLocation(), getEyeLocation().getDirection(), distance, entity -> entity != this);
        if (hit == null || ignoreBlocks) return hit == null ? null : hit.getHitEntity();
        RayTraceResult wall = rayTraceBlocks(distance);
        org.bukkit.util.Vector eye = getEyeLocation().toVector();
        return wall != null && wall.getHitPosition().distanceSquared(eye) < hit.getHitPosition().distanceSquared(eye) ? null : hit.getHitEntity();
    }
    @Override public Block getTargetBlockExact(int distance) { return getTargetBlockExact(distance, FluidCollisionMode.NEVER); }
    @Override public Block getTargetBlockExact(int distance, FluidCollisionMode fluids) { RayTraceResult hit = rayTraceBlocks(distance, fluids); return hit == null ? null : hit.getHitBlock(); }
    @Override public BlockFace getTargetBlockFace(int distance, FluidCollisionMode fluids) { RayTraceResult hit = rayTraceBlocks(distance, fluids); return hit == null ? null : hit.getHitBlockFace(); }
    @Override public boolean hasLineOfSight(Entity other) { return other.getWorld().equals(getWorld()) && hasLineOfSight(other.getLocation().add(0, other.getHeight() * 0.85, 0)); }
    @Override public boolean hasLineOfSight(Location target) {
        Location eye = getEyeLocation();
        Vector path = target.toVector().subtract(eye.toVector());
        return path.length() <= 128 && (path.length() < 0.01 || getWorld().rayTraceBlocks(eye, path.clone().normalize(), path.length(), FluidCollisionMode.NEVER, true) == null);
    }

    @Override public AttributeInstance getAttribute(Attribute attribute) {
        String key = attribute.getKey().getKey();
        return switch (key) {
            case "max_health" -> new CraftAttribute(attribute, 20, this::getMaxHealth, this::setMaxHealth);
            case "movement_speed", "attack_damage", "armor", "armor_toughness", "attack_speed", "knockback_resistance", "luck", "flying_speed", "block_interaction_range", "entity_interaction_range", "scale", "gravity", "step_height" ->
                    new CraftAttribute(attribute, fallback(key), () -> number("attribute_" + key, fallback(key)), value -> { throw unsupported("AttributeInstance.setBaseValue of " + key); });
            default -> null;
        };
    }
    private static double fallback(String key) {
        return switch (key) { case "movement_speed" -> 0.1; case "attack_damage", "scale" -> 1; case "attack_speed" -> 4; case "flying_speed" -> 0.4; case "block_interaction_range" -> 4.5; case "entity_interaction_range" -> 3; case "gravity" -> 0.08; case "step_height" -> 0.6; default -> 0; };
    }
    @Override public void registerAttribute(Attribute attribute) {}
}
