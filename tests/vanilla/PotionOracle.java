import com.google.gson.Gson;
import com.google.gson.JsonArray;
import com.google.gson.JsonObject;
import io.netty.buffer.Unpooled;
import java.nio.file.Files;
import java.nio.file.Path;
import java.util.HexFormat;
import java.util.ArrayList;
import java.util.List;
import java.util.Optional;
import net.minecraft.SharedConstants;
import net.minecraft.core.RegistryAccess;
import net.minecraft.core.component.DataComponentInitializers;
import net.minecraft.core.component.DataComponents;
import net.minecraft.core.registries.BuiltInRegistries;
import net.minecraft.data.registries.VanillaRegistries;
import net.minecraft.network.RegistryFriendlyByteBuf;
import net.minecraft.network.codec.StreamCodec;
import net.minecraft.network.protocol.game.ClientboundRemoveMobEffectPacket;
import net.minecraft.network.protocol.game.ClientboundUpdateAttributesPacket;
import net.minecraft.network.protocol.game.ClientboundUpdateMobEffectPacket;
import net.minecraft.network.protocol.game.ServerboundSetCreativeModeSlotPacket;
import net.minecraft.server.Bootstrap;
import net.minecraft.world.effect.MobEffectInstance;
import net.minecraft.world.effect.MobEffects;
import net.minecraft.world.entity.ai.attributes.AttributeModifier;
import net.minecraft.world.entity.ai.attributes.Attributes;
import net.minecraft.world.entity.player.Player;
import net.minecraft.world.item.Items;
import net.minecraft.world.item.alchemy.PotionContents;
import net.minecraft.world.item.alchemy.Potions;

/** Public Java 26.3 registry facts and interoperability checks for the Rust component codec. */
public final class PotionOracle {
    private static <T> T packet(RegistryAccess registries, String hex, StreamCodec<? super RegistryFriendlyByteBuf, T> codec) {
        var buffer = new RegistryFriendlyByteBuf(Unpooled.wrappedBuffer(HexFormat.of().parseHex(hex)), registries);
        try {
            T packet = codec.decode(buffer);
            if (buffer.isReadable()) throw new AssertionError("Trailing bytes");
            return packet;
        } finally { buffer.release(); }
    }

    private static void speed(RegistryAccess registries, String hex, int id, boolean active) {
        var packet = packet(registries, hex, ClientboundUpdateAttributesPacket.STREAM_CODEC);
        var attribute = packet.getValues().getFirst();
        var base = Player.createAttributes().build().getBaseValue(Attributes.MOVEMENT_SPEED);
        var modifiers = new ArrayList<AttributeModifier>();
        if (active) {
            MobEffects.SPEED.value().createModifiers(1, (type, modifier) -> {
                if (!type.equals(Attributes.MOVEMENT_SPEED)) throw new AssertionError("Unexpected speed modifier");
                modifiers.add(modifier);
            });
        }
        if (packet.getEntityId() != id || packet.getValues().size() != 1
                || !attribute.attribute().equals(Attributes.MOVEMENT_SPEED) || attribute.base() != base
                || !List.copyOf(attribute.modifiers()).equals(modifiers)) {
            throw new AssertionError("Expected player speed " + base + " with " + modifiers + ", got " + attribute);
        }
    }

    private static void session(RegistryAccess registries, String[] args) {
        var source = VanillaRegistries.createWorldLookup();
        BuiltInRegistries.DATA_COMPONENT_INITIALIZERS.build(source)
                .forEach(DataComponentInitializers.PendingComponents::apply);
        var slot = packet(registries, args[1], ServerboundSetCreativeModeSlotPacket.STREAM_CODEC);
        if (slot.slotNum() != 36 || !slot.itemStack().is(Items.POTION)
                || !slot.itemStack().get(DataComponents.POTION_CONTENTS).is(Potions.STRONG_SWIFTNESS)) {
            throw new AssertionError("Wrong potion in creative slot");
        }
        int ticks = Integer.MAX_VALUE;
        int id = 0;
        for (int i : new int[]{2, 4}) {
            var effect = packet(registries, args[i], ClientboundUpdateMobEffectPacket.STREAM_CODEC);
            if (!effect.getEffect().equals(MobEffects.SPEED) || effect.getEffectAmplifier() != 1
                    || effect.getEffectDurationTicks() <= 0 || effect.getEffectDurationTicks() >= ticks
                    || !effect.isEffectVisible() || !effect.effectShowsIcon() || effect.isEffectAmbient()) {
                throw new AssertionError("Incorrect potion update");
            }
            ticks = effect.getEffectDurationTicks();
            id = effect.getEntityId();
            speed(registries, args[i + 1], id, true);
        }
        var clear = packet(registries, args[6], ClientboundRemoveMobEffectPacket.STREAM_CODEC);
        if (clear.entityId() != id || !clear.effect().equals(MobEffects.SPEED)) {
            throw new AssertionError("Wrong effect removed");
        }
        speed(registries, args[7], id, false);
    }

    private static String wire(RegistryAccess registries, PotionContents potion, String rust) {
        var buffer = new RegistryFriendlyByteBuf(Unpooled.buffer(), registries);
        try {
            PotionContents.STREAM_CODEC.encode(buffer, potion);
            byte[] encoded = new byte[buffer.readableBytes()];
            buffer.readBytes(encoded);
            String hex = HexFormat.of().formatHex(encoded);
            if (rust != null) {
                if (!hex.equals(rust)) throw new AssertionError("Java encoded " + hex + ", Rust encoded " + rust);
                buffer.clear().writeBytes(HexFormat.of().parseHex(rust));
                var decoded = PotionContents.STREAM_CODEC.decode(buffer);
                if (buffer.isReadable() || !decoded.equals(potion)) throw new AssertionError("Potion mismatch " + rust);
            }
            return hex;
        } finally {
            buffer.release();
        }
    }

    public static void main(String[] args) throws Exception {
        SharedConstants.tryDetectVersion();
        Bootstrap.bootStrap();
        var access = RegistryAccess.fromRegistryOfRegistries(BuiltInRegistries.REGISTRY);
        if (args[0].equals("--session")) {
            session(access, args);
            return;
        }
        var potions = BuiltInRegistries.POTION;
        var effects = BuiltInRegistries.MOB_EFFECT;
        var rust = args.length == 2 ? Files.readAllLines(Path.of(args[1])) : null;
        if (rust != null && rust.size() != potions.size() + 2) throw new AssertionError("Sample count");
        var report = new JsonObject();
        var registry = new JsonObject();
        for (var effect : effects) registry.addProperty(effects.getKey(effect).toString(), effects.getId(effect));
        report.add("effects", registry);
        var rows = new JsonArray();
        for (var potion : potions) {
            var row = new JsonObject();
            int id = potions.getId(potion);
            row.addProperty("id", id);
            row.addProperty("key", potions.getKey(potion).toString());
            var contents = new PotionContents(potions.wrapAsHolder(potion));
            row.addProperty("wire", wire(access, contents, rust == null ? null : rust.get(id)));
            var values = new JsonArray();
            for (var effect : contents.getAllEffects()) {
                var value = new JsonArray();
                value.add(effects.getId(effect.getEffect().value()));
                value.add(effect.getAmplifier());
                value.add(effect.getDuration());
                values.add(value);
            }
            row.add("effects", values);
            rows.add(row);
        }
        report.add("potions", rows);
        var effect = new MobEffectInstance(MobEffects.POISON, 40, 1, false, true, false);
        var custom = new PotionContents(Optional.empty(), Optional.of(0x123456), List.of(effect), Optional.of("custom"));
        report.addProperty("custom", wire(access, custom, rust == null ? null : rust.get(potions.size())));
        if (rust != null) {
            var in = new RegistryFriendlyByteBuf(Unpooled.wrappedBuffer(HexFormat.of().parseHex(rust.getLast())), access);
            try {
                var decoded = PotionContents.STREAM_CODEC.decode(in);
                if (in.isReadable()) throw new AssertionError("Trailing bytes in hidden effect");
                report.addProperty("hidden", wire(access, decoded, null));
            } finally { in.release(); }
        }
        Files.writeString(Path.of(args[0]), new Gson().toJson(report));
    }
}
