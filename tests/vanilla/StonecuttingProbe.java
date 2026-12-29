import com.google.gson.JsonParser;
import io.netty.buffer.Unpooled;
import java.nio.file.Files;
import java.nio.file.Path;
import java.util.ArrayList;
import java.util.Collections;
import net.minecraft.SharedConstants;
import net.minecraft.core.RegistryAccess;
import net.minecraft.core.component.DataComponentInitializers;
import net.minecraft.core.registries.BuiltInRegistries;
import net.minecraft.data.registries.VanillaRegistries;
import net.minecraft.network.RegistryFriendlyByteBuf;
import net.minecraft.network.protocol.game.ClientboundUpdateRecipesPacket;
import net.minecraft.world.item.crafting.display.SlotDisplay;
import net.minecraft.server.Bootstrap;

public class StonecuttingProbe {
    public static void main(String[] args) throws Exception {
        SharedConstants.tryDetectVersion();
        Bootstrap.bootStrap();
        BuiltInRegistries.DATA_COMPONENT_INITIALIZERS.build(VanillaRegistries.createWorldLookup())
            .forEach(DataComponentInitializers.PendingComponents::apply);
        var registries = RegistryAccess.fromRegistryOfRegistries(BuiltInRegistries.REGISTRY);
        var bytes = Files.readAllBytes(Path.of("stonecutting.bin"));
        var data = new RegistryFriendlyByteBuf(Unpooled.wrappedBuffer(bytes), registries);
        var actual = new ArrayList<String>();
        try {
            var packet = ClientboundUpdateRecipesPacket.STREAM_CODEC.decode(data);
            if (data.isReadable()) throw new AssertionError("Trailing recipe bytes");
            for (var entry : packet.stonecutterRecipes().entries()) {
                var input = entry.input().getSingleItem().orElseThrow().value();
                var display = (SlotDisplay.ItemStackSlotDisplay) entry.recipe().optionDisplay();
                var stack = display.stack();
                actual.add(BuiltInRegistries.ITEM.getKey(input) + " " +
                    BuiltInRegistries.ITEM.getKey(stack.item().value()) + " " + stack.count());
            }
        } finally {
            data.release();
        }
        var expected = new ArrayList<String>();
        try (var files = Files.walk(Path.of(args[0]))) {
            for (var file : files.filter(p -> p.toString().endsWith(".json")).toList()) {
                var recipe = JsonParser.parseString(Files.readString(file)).getAsJsonObject();
                if (!recipe.get("type").getAsString().equals("minecraft:stonecutting")) continue;
                var result = recipe.getAsJsonObject("result");
                int count = result.has("count") ? result.get("count").getAsInt() : 1;
                expected.add(recipe.get("ingredient").getAsString() + " " + result.get("id").getAsString() + " " + count);
            }
        }
        Collections.sort(actual);
        Collections.sort(expected);
        if (expected.isEmpty() || !expected.equals(actual)) throw new AssertionError("Wrong stonecutter options");
        System.out.println("Verified " + actual.size() + " stonecutting recipes");
    }
}
