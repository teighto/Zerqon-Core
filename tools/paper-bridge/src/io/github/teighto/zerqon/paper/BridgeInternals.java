package io.github.teighto.zerqon.paper;

@SuppressWarnings({"deprecation", "removal"})
public final class BridgeInternals implements io.papermc.paper.InternalAPIBridge {
    public BridgeInternals() {}
    @Override public <C> io.papermc.paper.persistence.PersistentDataKey<C> createPersistentDataKey(net.kyori.adventure.key.Key arg0, org.bukkit.persistence.PersistentDataType<?, C> arg1) { throw new UnsupportedOperationException("Zerqon Paper API is not implemented: InternalAPIBridge.createPersistentDataKey"); }
    @Override public <MODERN, LEGACY> org.bukkit.GameRule<LEGACY> legacyGameRuleBridge(org.bukkit.GameRule<MODERN> arg0, java.util.function.Function<LEGACY, MODERN> arg1, java.util.function.Function<MODERN, LEGACY> arg2, java.lang.Class<LEGACY> arg3) { return new LegacyRule<>(arg0, arg1, arg2, arg3); }
    @Override public boolean hasDefaultEntityAttributes(org.bukkit.NamespacedKey arg0) { throw new UnsupportedOperationException("Zerqon Paper API is not implemented: InternalAPIBridge.hasDefaultEntityAttributes"); }
    @Override public com.destroystokyo.paper.SkinParts.Mutable allSkinParts() { throw new UnsupportedOperationException("Zerqon Paper API is not implemented: InternalAPIBridge.allSkinParts"); }
    @Override public io.papermc.paper.datacomponent.item.ResolvableProfile defaultMannequinProfile() { throw new UnsupportedOperationException("Zerqon Paper API is not implemented: InternalAPIBridge.defaultMannequinProfile"); }
    @Override public io.papermc.paper.entity.poi.PoiType.Occupancy createOccupancy(java.lang.String arg0) { throw new UnsupportedOperationException("Zerqon Paper API is not implemented: InternalAPIBridge.createOccupancy"); }
    @Override public io.papermc.paper.plugin.lifecycle.event.LifecycleEventManager<org.bukkit.plugin.Plugin> createPluginLifecycleEventManager(org.bukkit.plugin.java.JavaPlugin arg0, java.util.function.BooleanSupplier arg1) { return configuration -> { throw new UnsupportedOperationException("Paper lifecycle registration is not implemented: " + configuration.getClass().getName()); }; }
    @Override public io.papermc.paper.world.damagesource.CombatEntry createCombatEntry(org.bukkit.damage.DamageSource arg0, float arg1, io.papermc.paper.world.damagesource.FallLocationType arg2, float arg3) { throw new UnsupportedOperationException("Zerqon Paper API is not implemented: InternalAPIBridge.createCombatEntry"); }
    @Override public io.papermc.paper.world.damagesource.CombatEntry createCombatEntry(org.bukkit.entity.LivingEntity arg0, org.bukkit.damage.DamageSource arg1, float arg2) { throw new UnsupportedOperationException("Zerqon Paper API is not implemented: InternalAPIBridge.createCombatEntry"); }
    @Override public java.lang.String getStatisticCriteriaKey(org.bukkit.Statistic arg0) { throw new UnsupportedOperationException("Zerqon Paper API is not implemented: InternalAPIBridge.getStatisticCriteriaKey"); }
    @Override public java.lang.String getTranslationKey(org.bukkit.entity.EntityType arg0) { return "entity.minecraft." + arg0.getKey().getKey(); }
    @Override public java.util.Set<org.bukkit.entity.Pose> validMannequinPoses() { throw new UnsupportedOperationException("Zerqon Paper API is not implemented: InternalAPIBridge.validMannequinPoses"); }
    @Override public java.util.function.Predicate<io.papermc.paper.command.brigadier.CommandSourceStack> restricted(java.util.function.Predicate<io.papermc.paper.command.brigadier.CommandSourceStack> arg0, boolean arg1) { return arg0; }
    @Override public net.kyori.adventure.text.Component defaultMannequinDescription() { return net.kyori.adventure.text.Component.translatable("entity.minecraft.mannequin.label"); }
    @Override public net.kyori.adventure.text.Component resolveWithContext(net.kyori.adventure.text.Component arg0, org.bukkit.command.CommandSender arg1, org.bukkit.entity.Entity arg2, boolean arg3) { return arg0; }
    @Override public net.kyori.adventure.text.flattener.ComponentFlattener componentFlattener() { return net.kyori.adventure.text.flattener.ComponentFlattener.basic(); }
    @Override public org.bukkit.attribute.Attributable getDefaultEntityAttributes(org.bukkit.NamespacedKey arg0) { throw new UnsupportedOperationException("Zerqon Paper API is not implemented: InternalAPIBridge.getDefaultEntityAttributes"); }
    @Override public org.bukkit.block.Biome constructLegacyCustomBiome() { return (org.bukkit.block.Biome) Stubs.create(org.bukkit.craftbukkit.CraftRegistryItem.class, java.util.List.of(org.bukkit.block.Biome.class), org.bukkit.NamespacedKey.minecraft("custom"), -1); }
    @Override public org.bukkit.damage.DamageEffect getDamageEffect(java.lang.String arg0) { return Stubs.create(DamageEffect.class, arg0); }
    @Override public org.bukkit.damage.DamageSource.Builder createDamageSourceBuilder(org.bukkit.damage.DamageType arg0) { return new Damage(arg0); }
    @Override public org.bukkit.enchantments.EnchantmentOffer[] rollEnchantmentOffers(org.bukkit.inventory.ItemStack arg0, int arg1, int arg2, int arg3) { throw new UnsupportedOperationException("Zerqon Paper API is not implemented: InternalAPIBridge.rollEnchantmentOffers"); }
    @Override public org.bukkit.entity.SpawnCategory getSpawnCategory(org.bukkit.entity.EntityType arg0) { Class<?> type = arg0.getEntityClass();
        if (type == null) return org.bukkit.entity.SpawnCategory.MISC;
        if (org.bukkit.entity.Enemy.class.isAssignableFrom(type)) return org.bukkit.entity.SpawnCategory.MONSTER;
        if (org.bukkit.entity.Ambient.class.isAssignableFrom(type)) return org.bukkit.entity.SpawnCategory.AMBIENT;
        if (org.bukkit.entity.Fish.class.isAssignableFrom(type)) return org.bukkit.entity.SpawnCategory.WATER_AMBIENT;
        if (org.bukkit.entity.WaterMob.class.isAssignableFrom(type)) return org.bukkit.entity.SpawnCategory.WATER_ANIMAL;
        return org.bukkit.entity.Animals.class.isAssignableFrom(type) ? org.bukkit.entity.SpawnCategory.ANIMAL : org.bukkit.entity.SpawnCategory.MISC; }
    @Override public org.bukkit.inventory.ItemStack createEmptyStack() { return org.bukkit.craftbukkit.inventory.CraftItemStack.nothing(); }
    @Override public org.bukkit.inventory.ItemStack deserializeItem(byte[] arg0) { return org.bukkit.craftbukkit.util.CraftMagicNumbers.read(arg0); }

    /** An old rule name on top of a new rule, sometimes with the opposite meaning. */
    public static final class LegacyRule<L, M> extends org.bukkit.GameRule<L> {
        private final org.bukkit.GameRule<M> rule;
        private final java.util.function.Function<L, M> toModern;
        private final java.util.function.Function<M, L> toLegacy;
        private final Class<L> type;
        LegacyRule(org.bukkit.GameRule<M> rule, java.util.function.Function<L, M> toModern, java.util.function.Function<M, L> toLegacy, Class<L> type) { this.rule = rule; this.toModern = toModern; this.toLegacy = toLegacy; this.type = type; }
        public org.bukkit.GameRule<M> modern() { return rule; }
        public M toModern(L value) { return toModern.apply(value); }
        public L toLegacy(M value) { return toLegacy.apply(value); }
        @Override public String getName() { return rule.getName(); }
        @Override public Class<L> getType() { return type; }
        @Override public L getDefaultValue() { return toLegacy.apply(rule.getDefaultValue()); }
        @Override public org.bukkit.NamespacedKey getKey() { return rule.getKey(); }
        @Override public String translationKey() { return rule.translationKey(); }
        @Override public java.util.Set<org.bukkit.FeatureFlag> requiredFeatures() { return rule.requiredFeatures(); }
    }

    public abstract static class DamageEffect implements org.bukkit.damage.DamageEffect {
        private final String name;
        protected DamageEffect(String name) { this.name = name; }
        @Override public org.bukkit.Sound getSound() { return switch (name) { case "thorns" -> org.bukkit.Sound.ENCHANT_THORNS_HIT; case "drowning" -> org.bukkit.Sound.ENTITY_PLAYER_HURT_DROWN; case "burning" -> org.bukkit.Sound.ENTITY_PLAYER_HURT_ON_FIRE; case "poking" -> org.bukkit.Sound.ENTITY_PLAYER_HURT_SWEET_BERRY_BUSH; case "freezing" -> org.bukkit.Sound.ENTITY_PLAYER_HURT_FREEZE; default -> org.bukkit.Sound.ENTITY_PLAYER_HURT; }; }
    }

    private static final class Damage implements org.bukkit.damage.DamageSource.Builder {
        private final org.bukkit.damage.DamageType type;
        private org.bukkit.entity.Entity causing;
        private org.bukkit.entity.Entity direct;
        private org.bukkit.Location location;
        private final net.kyori.adventure.pointer.Pointers.Builder context = net.kyori.adventure.pointer.Pointers.builder();
        Damage(org.bukkit.damage.DamageType type) { this.type = type; }
        @Override public org.bukkit.damage.DamageSource.Builder withCausingEntity(org.bukkit.entity.Entity value) { causing = value; return this; }
        @Override public org.bukkit.damage.DamageSource.Builder withDirectEntity(org.bukkit.entity.Entity value) { direct = value; return this; }
        @Override public org.bukkit.damage.DamageSource.Builder withDamageLocation(org.bukkit.Location value) { location = value == null ? null : value.clone(); return this; }
        @Override public org.bukkit.damage.DamageSource.Builder withDamageContext(java.util.function.Consumer<net.kyori.adventure.pointer.Pointers.Builder> value) { value.accept(context); return this; }
        @Override public org.bukkit.damage.DamageSource build() { return new Source(type, causing, direct == null ? causing : direct, location, context.build()); }
    }
    private record Source(org.bukkit.damage.DamageType getDamageType, org.bukkit.entity.Entity getCausingEntity, org.bukkit.entity.Entity getDirectEntity, org.bukkit.Location getDamageLocation, net.kyori.adventure.pointer.Pointers getDamageContext) implements org.bukkit.damage.DamageSource {
        @Override public org.bukkit.Location getSourceLocation() { return getDamageLocation != null ? getDamageLocation.clone() : getDirectEntity != null ? getDirectEntity.getLocation() : null; }
        @Override public boolean isIndirect() { return getCausingEntity != getDirectEntity; }
        @Override public float getFoodExhaustion() { return getDamageType.getExhaustion(); }
        @Override public boolean scalesWithDifficulty() { return getDamageType.getDamageScaling() == org.bukkit.damage.DamageScaling.ALWAYS || getDamageType.getDamageScaling() == org.bukkit.damage.DamageScaling.WHEN_CAUSED_BY_LIVING_NON_PLAYER && getCausingEntity instanceof org.bukkit.entity.LivingEntity && !(getCausingEntity instanceof org.bukkit.entity.Player); }
    }
}
