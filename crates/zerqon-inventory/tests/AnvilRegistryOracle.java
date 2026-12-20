import java.io.ByteArrayInputStream;
import java.io.DataInputStream;
import java.util.HexFormat;
import net.minecraft.SharedConstants;
import net.minecraft.data.registries.VanillaRegistries;
import net.minecraft.nbt.NbtAccounter;
import net.minecraft.nbt.NbtIo;
import net.minecraft.nbt.NbtOps;
import net.minecraft.resources.RegistryDataLoader;
import net.minecraft.server.Bootstrap;
import net.minecraft.world.item.enchantment.Enchantment;

/** Decode Rust's custom entry with the server's actual network registry codec. */
public final class AnvilRegistryOracle {
    public static void main(String[] args) throws Exception {
        SharedConstants.tryDetectVersion();
        Bootstrap.bootStrap();
        var context = VanillaRegistries.createWorldLookup().createSerializationContext(NbtOps.INSTANCE);
        var codec = RegistryDataLoader.SYNCHRONIZED_REGISTRIES.stream()
                .filter(r -> r.key().identifier().toString().equals("minecraft:enchantment"))
                .findFirst().orElseThrow().elementCodec();
        byte[] raw = HexFormat.of().parseHex(args[0]);
        try (var stream = new DataInputStream(new ByteArrayInputStream(raw))) {
            var nbt = NbtIo.readAnyTag(stream, NbtAccounter.defaultQuota());
            var value = codec.parse(context, nbt).getOrThrow();
            if (!(value instanceof Enchantment e)
                    || e.getAnvilCost() != 6
                    || e.getMaxLevel() != 255
                    || !e.description().getString().equals("Свет 💎")
                    || stream.read() != -1) {
                throw new AssertionError("Invalid custom enchantment " + value);
            }
        }
    }
}
