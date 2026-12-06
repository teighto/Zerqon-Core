import com.google.gson.GsonBuilder;
import com.google.gson.JsonObject;
import com.mojang.serialization.JsonOps;
import java.nio.charset.StandardCharsets;
import java.nio.file.Files;
import java.nio.file.Path;
import java.util.Comparator;
import net.minecraft.core.component.DataComponents;
import net.minecraft.core.registries.BuiltInRegistries;

public final class FuelExporter {
    public static void main(String[] args) throws Exception {
        if (args.length != 1) throw new IllegalArgumentException("Expected output path");
        var lookup = CraftingDataExporter.bootstrap();
        var ops = lookup.createSerializationContext(JsonOps.INSTANCE);
        var rows = new JsonObject();
        for (var item : BuiltInRegistries.ITEM.stream()
                .sorted(Comparator.comparing(item -> BuiltInRegistries.ITEM.getKey(item).toString())).toList()) {
            var fuel = item.components().get(DataComponents.COOKING_FUEL);
            if (fuel != null) {
                rows.add(BuiltInRegistries.ITEM.getKey(item).toString(),
                        DataComponents.COOKING_FUEL.codec().encodeStart(ops, fuel).getOrThrow());
            }
        }
        Files.writeString(Path.of(args[0]), new GsonBuilder().create().toJson(rows), StandardCharsets.UTF_8);
    }
}
