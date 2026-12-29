import io.netty.buffer.Unpooled;
import java.nio.file.Files;
import java.nio.file.Path;
import java.util.HexFormat;
import net.minecraft.core.RegistryAccess;
import net.minecraft.network.RegistryFriendlyByteBuf;
import net.minecraft.network.codec.StreamCodec;
import net.minecraft.network.protocol.game.ClientboundContainerSetContentPacket;
import net.minecraft.network.protocol.game.ClientboundSetEquipmentPacket;
import net.minecraft.network.protocol.game.ClientboundSetHeldSlotPacket;
import net.minecraft.network.protocol.game.ServerboundSetCreativeModeSlotPacket;
import net.minecraft.world.entity.EquipmentSlot;
import net.minecraft.world.item.ItemStack;

public final class VerifyCreativeSlots {
    private static <T> T decode(RegistryAccess registries, String hex, StreamCodec<? super RegistryFriendlyByteBuf, T> codec) {
        var buffer = new RegistryFriendlyByteBuf(Unpooled.wrappedBuffer(HexFormat.of().parseHex(hex)), registries);
        try {
            var value = codec.decode(buffer);
            if (buffer.isReadable()) throw new AssertionError("Trailing packet bytes");
            return value;
        } finally {
            buffer.release();
        }
    }

    public static void main(String[] args) throws Exception {
        var registries = PacketDecoder.registries(Path.of(args[0]));
        int count = 0;
        for (var line : Files.readAllLines(Path.of(args[1]))) {
            var cells = line.split("\t");
            var input = decode(registries, cells[1], ServerboundSetCreativeModeSlotPacket.STREAM_CODEC);
            int player = Integer.parseInt(cells[2]);
            var content = decode(registries, cells[3], ClientboundContainerSetContentPacket.STREAM_CODEC);
            var held = decode(registries, cells[4], ClientboundSetHeldSlotPacket.STREAM_CODEC);
            var equipment = decode(registries, cells[5], ClientboundSetEquipmentPacket.STREAM_CODEC);
            var mainHand = equipment.getSlots().stream().filter(entry -> entry.getFirst() == EquipmentSlot.MAINHAND)
                    .findFirst().orElseThrow().getSecond();
            if (input.slotNum() != 36 || content.containerId() != 0 || content.items().size() != 46
                    || !content.carriedItem().isEmpty() || held.slot() != 0 || equipment.getEntity() != player
                    || !ItemStack.matches(input.itemStack(), content.items().get(36))
                    || !ItemStack.matches(input.itemStack(), mainHand)
                    || content.items().stream().filter(item -> !item.isEmpty()).count() != 1) {
                throw new AssertionError("Unexpected slot or equipment at " + (count + 1) + " for " + cells[0]);
            }
            count++;
        }
        if (count != 2029) throw new AssertionError("Unexpected number of inventory syncs: " + count);
        System.out.println("Vanilla verified slot 36 and main hand for 2026 creative variants, 2 custom fireworks and restart");
    }
}
