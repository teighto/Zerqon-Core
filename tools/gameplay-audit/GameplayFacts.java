import com.google.gson.Gson;
import java.nio.file.Files;
import java.nio.file.Path;
import java.util.Map;
import java.util.TreeSet;
import net.minecraft.SharedConstants;
import net.minecraft.commands.Commands;
import net.minecraft.core.registries.BuiltInRegistries;
import net.minecraft.data.registries.VanillaRegistries;
import net.minecraft.server.Bootstrap;
import net.minecraft.world.entity.ai.attributes.DefaultAttributes;

public final class GameplayFacts {
    public static void main(String[] args) throws Exception {
        SharedConstants.tryDetectVersion();
        Bootstrap.bootStrap();
        var context = Commands.createValidationContext(VanillaRegistries.createWorldLookup());
        var roots = new java.util.TreeMap<String, TreeSet<String>>();
        for (var selection : Commands.CommandSelection.values()) {
            var names = new TreeSet<String>();
            var commands = new Commands(selection, context);
            for (var command : commands.getDispatcher().getRoot().getChildren()) {
                names.add(command.getName());
            }
            roots.put(selection.name(), names);
        }
        var types = new TreeSet<String>();
        var summonable = new TreeSet<String>();
        var withAttributes = new TreeSet<String>();
        for (var type : BuiltInRegistries.ENTITY_TYPE) {
            String name = BuiltInRegistries.ENTITY_TYPE.getKey(type).toString();
            types.add(name);
            if (type.canSummon()) {
                summonable.add(name);
                if (DefaultAttributes.hasSupplier(type)) withAttributes.add(name);
            }
        }
        Files.writeString(Path.of(args[0]), new Gson().toJson(Map.of(
            "commands", roots, "types", types, "summonable", summonable, "attributes", withAttributes)));
    }
}
