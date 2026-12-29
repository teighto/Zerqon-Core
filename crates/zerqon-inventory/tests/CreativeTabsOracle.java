import io.netty.buffer.Unpooled;
import it.unimi.dsi.fastutil.ints.IntList;
import java.nio.file.Files;
import java.nio.file.Path;
import java.util.HexFormat;
import java.util.LinkedHashMap;
import java.util.List;
import java.util.Map;
import net.minecraft.core.RegistryAccess;
import net.minecraft.core.component.DataComponents;
import net.minecraft.core.registries.BuiltInRegistries;
import net.minecraft.network.RegistryFriendlyByteBuf;
import net.minecraft.network.protocol.game.ServerboundSetCreativeModeSlotPacket;
import net.minecraft.world.flag.FeatureFlags;
import net.minecraft.world.item.CreativeModeTabs;
import net.minecraft.world.item.ItemStack;
import net.minecraft.world.item.Items;
import net.minecraft.world.item.component.FireworkExplosion;
import net.minecraft.world.item.component.Fireworks;

public final class CreativeTabsOracle {
    private static void add(RegistryAccess registries, Map<String, String> packets, ItemStack stack) {
        var buffer = new RegistryFriendlyByteBuf(Unpooled.buffer(), registries);
        try {
            var packet = new ServerboundSetCreativeModeSlotPacket(36, stack);
            ServerboundSetCreativeModeSlotPacket.STREAM_CODEC.encode(buffer, packet);
            var wire = new byte[buffer.readableBytes()];
            buffer.readBytes(wire);
            String name = BuiltInRegistries.ITEM.getKey(stack.getItem()).toString();
            packets.put(HexFormat.of().formatHex(wire), name);
        } finally {
            buffer.release();
        }
    }

    private static ItemStack decode(RegistryAccess registries, String hex, boolean creative) {
        var buffer = new RegistryFriendlyByteBuf(Unpooled.wrappedBuffer(HexFormat.of().parseHex(hex)), registries);
        try {
            var stack = creative ? ServerboundSetCreativeModeSlotPacket.STREAM_CODEC.decode(buffer).itemStack()
                                 : ItemStack.OPTIONAL_STREAM_CODEC.decode(buffer);
            if (buffer.isReadable()) throw new AssertionError("Trailing stack bytes");
            return stack;
        } finally {
            buffer.release();
        }
    }

    public static void main(String[] args) throws Exception {
        var registries = PacketDecoder.registries(Path.of(args[0]));
        if (args.length == 3 && args[2].equals("verify")) {
            int count = 0;
            for (var row : Files.readAllLines(Path.of(args[1]))) {
                var cells = row.split("\t");
                var expected = decode(registries, cells[0], true);
                if (!ItemStack.matches(expected, decode(registries, cells[1], true))
                        || !ItemStack.matches(expected, decode(registries, cells[2], false))) {
                    throw new AssertionError("Changed stack " + expected);
                }
                count++;
            }
            if (count != 2028) throw new AssertionError("Unexpected returned count " + count);
            System.out.println("Vanilla verified 2026 creative variants and 2 custom fireworks in both directions");
            return;
        }
        CreativeModeTabs.tryRebuildTabContents(FeatureFlags.DEFAULT_FLAGS, true, registries);
        var packets = new LinkedHashMap<String, String>();
        for (var tab : CreativeModeTabs.allTabs()) {
            for (var contents : List.of(tab.getDisplayItems(), tab.getSearchTabDisplayItems())) {
                for (var stack : contents) add(registries, packets, stack);
            }
        }
        if (packets.size() != 2026) throw new AssertionError("Unexpected tab count " + packets.size());
        var explosion = new FireworkExplosion(FireworkExplosion.Shape.CREEPER, IntList.of(0x1397FF, 0xFFA500),
                IntList.of(0xFFFFFF), true, false);
        var star = new ItemStack(Items.FIREWORK_STAR);
        star.set(DataComponents.FIREWORK_EXPLOSION, explosion);
        var rocket = new ItemStack(Items.FIREWORK_ROCKET);
        rocket.set(DataComponents.FIREWORKS, new Fireworks(3, List.of(explosion, FireworkExplosion.DEFAULT)));
        add(registries, packets, star);
        add(registries, packets, rocket);
        try (var writer = Files.newBufferedWriter(Path.of(args[1]))) {
            for (var row : packets.entrySet()) {
                writer.write(row.getValue() + "\t" + row.getKey() + "\n");
            }
        }
    }
}
