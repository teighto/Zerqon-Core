import java.io.PrintWriter;
import java.lang.reflect.Modifier;
import java.lang.reflect.ParameterizedType;
import java.util.IdentityHashMap;
import java.util.LinkedHashSet;
import java.util.List;
import net.minecraft.SharedConstants;
import net.minecraft.core.registries.BuiltInRegistries;
import net.minecraft.network.syncher.EntityDataAccessor;
import net.minecraft.network.syncher.EntityDataSerializers;
import net.minecraft.server.Bootstrap;
import net.minecraft.world.entity.EntityType;
import net.minecraft.world.entity.EntityTypes;
import net.minecraft.world.entity.LivingEntity;
import net.minecraft.world.entity.Mob;
import net.minecraft.world.entity.ai.attributes.Attributes;
import net.minecraft.world.entity.ai.attributes.DefaultAttributes;

/// Writes what the official server knows about every kind of mob and the
/// numbers of the synchronized fields of all entity classes.
public final class MobFacts {
    public static void main(String[] args) throws Exception {
        SharedConstants.tryDetectVersion();
        Bootstrap.bootStrap();
        var classes = new IdentityHashMap<Object, Class<?>>();
        for (var field : EntityTypes.class.getDeclaredFields()) {
            if (Modifier.isStatic(field.getModifiers())
                    && field.getGenericType() instanceof ParameterizedType type
                    && type.getActualTypeArguments()[0] instanceof Class<?> entity) {
                field.setAccessible(true);
                classes.put(field.get(null), entity);
            }
        }
        try (var out = new PrintWriter(args[0], "UTF-8")) {
            var ancestry = new LinkedHashSet<Class<?>>();
            for (var type : BuiltInRegistries.ENTITY_TYPE) {
                var entity = classes.get(type);
                for (Class<?> at = entity; at != null && at != Object.class; at = at.getSuperclass()) {
                    ancestry.add(at);
                }
                if (entity != null && Mob.class.isAssignableFrom(entity)) {
                    out.println(mob(type));
                }
            }
            for (var entity : ancestry) {
                for (var field : entity.getDeclaredFields()) {
                    if (field.getType() == EntityDataAccessor.class) {
                        field.setAccessible(true);
                        var accessor = (EntityDataAccessor<?>) field.get(null);
                        out.println(String.join(" ", "field", entity.getSimpleName(), field.getName(),
                                "" + accessor.id(), "" + EntityDataSerializers.getSerializedId(accessor.serializer())));
                    }
                }
            }
        }
    }

    @SuppressWarnings("unchecked")
    private static String mob(EntityType<?> type) {
        var line = new StringBuilder("mob ").append(BuiltInRegistries.ENTITY_TYPE.getKey(type).getPath());
        var size = type.getDimensions();
        line.append(' ').append(type.getCategory().getName()).append(' ').append(type.fireImmune());
        line.append(' ').append(size.width()).append(' ').append(size.height()).append(' ').append(size.eyeHeight());
        var values = DefaultAttributes.getSupplier((EntityType<? extends LivingEntity>) type);
        for (var attribute : List.of(Attributes.MAX_HEALTH, Attributes.MOVEMENT_SPEED,
                Attributes.FOLLOW_RANGE, Attributes.ATTACK_DAMAGE, Attributes.ARMOR,
                Attributes.KNOCKBACK_RESISTANCE, Attributes.STEP_HEIGHT, Attributes.SAFE_FALL_DISTANCE,
                Attributes.ATTACK_KNOCKBACK)) {
            line.append(' ').append(values.hasAttribute(attribute) ? (float) values.getBaseValue(attribute) : 0.0F);
        }
        return line.toString();
    }
}
