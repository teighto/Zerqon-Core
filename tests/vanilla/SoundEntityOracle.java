import io.netty.buffer.Unpooled;
import java.util.HexFormat;
import net.minecraft.SharedConstants;
import net.minecraft.core.RegistryAccess;
import net.minecraft.core.component.DataComponentInitializers;
import net.minecraft.core.component.DataComponents;
import net.minecraft.core.registries.BuiltInRegistries;
import net.minecraft.data.registries.VanillaRegistries;
import net.minecraft.network.RegistryFriendlyByteBuf;
import net.minecraft.network.protocol.game.ClientboundSoundEntityPacket;
import net.minecraft.network.protocol.game.ClientboundSetEquipmentPacket;
import net.minecraft.network.protocol.game.ClientboundSwingAnimationPacket;
import net.minecraft.network.syncher.EntityDataAccessor;
import net.minecraft.network.syncher.EntityDataSerializers;
import net.minecraft.server.Bootstrap;
import net.minecraft.world.entity.monster.Creeper;
import net.minecraft.world.entity.monster.cubemob.AbstractCubeMob;
import net.minecraft.world.entity.monster.cubemob.SulfurCube;
import net.minecraft.world.item.Items;
import net.minecraft.world.item.component.SwingAnimation;

/** Decode captured 26.3 play packets with the local game's public stream codec. */
public final class SoundEntityOracle {
    private static void accessor(Class<?> owner, String name, int index, int type) throws Exception {
        var field = owner.getDeclaredField(name);
        field.setAccessible(true);
        var accessor = (EntityDataAccessor<?>)field.get(null);
        if (accessor.id() != index || EntityDataSerializers.getSerializedId(accessor.serializer()) != type) {
            throw new AssertionError("Unexpected accessor " + name);
        }
    }

    public static void main(String[] args) throws Exception {
        SharedConstants.tryDetectVersion();
        Bootstrap.bootStrap();
        if (java.util.Arrays.asList(args).contains("bucket")) {
            var source = VanillaRegistries.createWorldLookup();
            BuiltInRegistries.DATA_COMPONENT_INITIALIZERS.build(source)
                    .forEach(DataComponentInitializers.PendingComponents::apply);
        }
        accessor(Creeper.class, "DATA_IS_IGNITED", 18, 8);
        accessor(AbstractCubeMob.class, "ID_SIZE", 18, 1);
        accessor(SulfurCube.class, "FROM_BUCKET", 20, 8);
        var registries = RegistryAccess.fromRegistryOfRegistries(BuiltInRegistries.REGISTRY);
        if (args.length == 0 || args.length % 4 != 0) throw new IllegalArgumentException("Expected sound samples");
        for (int i = 0; i < args.length; i += 4) {
            byte[] data = HexFormat.of().parseHex(args[i + 3]);
            var input = new RegistryFriendlyByteBuf(Unpooled.wrappedBuffer(data), registries);
            var encoded = new RegistryFriendlyByteBuf(Unpooled.buffer(), registries);
            try {
                int packet = input.readVarInt();
                if (args[i].equals("swing")) {
                    var swing = ClientboundSwingAnimationPacket.STREAM_CODEC.decode(input);
                    if (packet != 123 || input.isReadable() || swing.entityId() != Integer.parseInt(args[i + 2])
                            || !swing.hand().name().equals(args[i+1]) || !swing.animation().equals(SwingAnimation.DEFAULT)) {
                        throw new AssertionError("Invalid hand animation");
                    }
                    continue;
                }
                if (args[i].equals("bucket")) {
                    var equipment = ClientboundSetEquipmentPacket.STREAM_CODEC.decode(input);
                    var hand = equipment.getSlots().getFirst();
                    var stack = hand.getSecond();
                    if (packet != 104 || input.isReadable() || equipment.getEntity() != Integer.parseInt(args[i+2])
                            || !hand.getFirst().name().equals(args[i+1]) || !stack.is(Items.SULFUR_CUBE_BUCKET)
                            || stack.getCount() != 1 || stack.get(DataComponents.BUCKET_ENTITY_DATA).copyTag().getFloatOr("Health", -1.0f) != 8.0f) {
                        throw new AssertionError("Invalid captured mob");
                    }
                    continue;
                }
                if (packet != 118) throw new AssertionError("Unexpected sound entity ID");
                var sound = ClientboundSoundEntityPacket.STREAM_CODEC.decode(input);
                boolean validPitch = args[i].endsWith(".primed") ? sound.getPitch() == .5f
                        : sound.getPitch() >= .8f && sound.getPitch() <= 1.2f;
                if (input.isReadable() || !sound.getSound().value().location().toString().equals(args[i])
                        || !sound.getSource().name().equals(args[i + 1])
                        || sound.getId() != Integer.parseInt(args[i + 2])
                        || sound.getVolume() != 1.0f || !validPitch) {
                    throw new AssertionError("Invalid sound " + args[i]);
                }
                encoded.writeVarInt(118);
                ClientboundSoundEntityPacket.STREAM_CODEC.encode(encoded, sound);
                byte[] roundTrip = new byte[encoded.readableBytes()];
                encoded.readBytes(roundTrip);
                if (!java.util.Arrays.equals(data, roundTrip)) {
                    throw new AssertionError("Different round-trip bytes for " + args[i]);
                }
            } finally {
                input.release();
                encoded.release();
            }
        }
    }
}
