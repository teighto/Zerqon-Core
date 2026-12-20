import com.google.gson.JsonArray;
import com.google.gson.JsonObject;
import com.google.gson.JsonParser;
import java.io.ByteArrayOutputStream;
import java.io.DataOutputStream;
import java.io.IOException;
import java.nio.file.Files;
import java.nio.file.Path;
import java.util.Map;
import java.util.stream.Collectors;
import net.minecraft.SharedConstants;
import net.minecraft.core.HolderLookup;
import net.minecraft.core.component.DataComponentInitializers;
import net.minecraft.core.registries.BuiltInRegistries;
import net.minecraft.data.registries.VanillaRegistries;
import net.minecraft.nbt.NbtIo;
import net.minecraft.nbt.NbtOps;
import net.minecraft.resources.Identifier;
import net.minecraft.resources.RegistryDataLoader;
import net.minecraft.resources.ResourceKey;
import net.minecraft.server.Bootstrap;

/** Export local, typed network data for clients which do not share the server's core pack. */
public final class NetworkRegistries {
    private static <T> JsonArray encode(HolderLookup.Provider lookup,
                                        RegistryDataLoader.RegistryData<T> registry,
                                        String id) throws IOException {
        var key = ResourceKey.create(registry.key(), Identifier.parse(id));
        var value = lookup.lookupOrThrow(registry.key()).getOrThrow(key).value();
        var ops = lookup.createSerializationContext(NbtOps.INSTANCE);
        var tag = registry.elementCodec().encodeStart(ops, value).getOrThrow();
        var bytes = new ByteArrayOutputStream();
        try (var stream = new DataOutputStream(bytes)) {
            NbtIo.writeAnyTag(tag, stream);
        }
        JsonArray result = new JsonArray();
        for (byte b : bytes.toByteArray()) result.add(Byte.toUnsignedInt(b));
        return result;
    }

    public static void main(String[] args) throws IOException {
        SharedConstants.tryDetectVersion();
        Bootstrap.bootStrap();
        var lookup = VanillaRegistries.createWorldLookup();
        BuiltInRegistries.DATA_COMPONENT_INITIALIZERS.build(lookup)
            .forEach(DataComponentInitializers.PendingComponents::apply);
        Map<String, RegistryDataLoader.RegistryData<?>> codecs =
            RegistryDataLoader.SYNCHRONIZED_REGISTRIES.stream()
                .collect(Collectors.toMap(r -> r.key().identifier().toString(), r -> r));
        var source = JsonParser.parseString(Files.readString(Path.of(args[0]))).getAsJsonObject();
        var registries = new JsonObject();
        for (var definition : source.getAsJsonArray("registries")) {
            var registry = definition.getAsJsonObject();
            var name = registry.get("name").getAsString();
            var codec = codecs.get(name);
            if (codec == null) throw new IllegalArgumentException("No network codec for " + name);
            var entries = new JsonObject();
            for (var element : registry.getAsJsonArray("entries")) {
                var id = element.getAsJsonObject().get("id").getAsString();
                entries.add(id, encode(lookup, codec, id));
            }
            registries.add(name, entries);
        }
        var result = new JsonObject();
        result.addProperty("version", SharedConstants.getCurrentVersion().name());
        result.addProperty("protocol", SharedConstants.getCurrentVersion().protocolVersion());
        result.add("registries", registries);
        Files.writeString(Path.of(args[1]), result.toString());
    }
}
