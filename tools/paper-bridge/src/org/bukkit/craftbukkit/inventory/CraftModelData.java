package org.bukkit.craftbukkit.inventory;

import com.google.gson.JsonArray;
import com.google.gson.JsonElement;
import com.google.gson.JsonObject;
import java.util.ArrayList;
import java.util.LinkedHashMap;
import java.util.List;
import java.util.Map;
import org.bukkit.Color;
import org.bukkit.inventory.meta.components.CustomModelDataComponent;

/** Values a resource pack picks an item model by. */
final class CraftModelData implements CustomModelDataComponent {
    private List<Float> floats = List.of();
    private List<Boolean> flags = List.of();
    private List<String> strings = List.of();
    private List<Color> colors = List.of();

    CraftModelData() {}
    CraftModelData(JsonObject value) {
        floats = list(value, "floats", JsonElement::getAsFloat); flags = list(value, "flags", JsonElement::getAsBoolean);
        strings = list(value, "strings", JsonElement::getAsString); colors = list(value, "colors", color -> Color.fromRGB(color.getAsInt() & 0xffffff));
    }
    private static <T> List<T> list(JsonObject value, String name, java.util.function.Function<JsonElement, T> read) { List<T> result = new ArrayList<>(); JsonArray stored = value.getAsJsonArray(name); if (stored != null) stored.forEach(entry -> result.add(read.apply(entry))); return result; }
    static JsonObject json(CustomModelDataComponent data) {
        JsonArray floats = new JsonArray(), flags = new JsonArray(), strings = new JsonArray(), colors = new JsonArray();
        data.getFloats().forEach(floats::add); data.getFlags().forEach(flags::add); data.getStrings().forEach(strings::add); data.getColors().forEach(color -> colors.add(color.asRGB()));
        JsonObject result = new JsonObject();
        result.add("floats", floats); result.add("flags", flags); result.add("strings", strings); result.add("colors", colors);
        return result;
    }
    @Override public List<Float> getFloats() { return List.copyOf(floats); }
    @Override public void setFloats(List<Float> values) { floats = List.copyOf(values); }
    @Override public List<Boolean> getFlags() { return List.copyOf(flags); }
    @Override public void setFlags(List<Boolean> values) { flags = List.copyOf(values); }
    @Override public List<String> getStrings() { return List.copyOf(strings); }
    @Override public void setStrings(List<String> values) { strings = List.copyOf(values); }
    @Override public List<Color> getColors() { return List.copyOf(colors); }
    @Override public void setColors(List<Color> values) { colors = List.copyOf(values); }
    @Override public Map<String, Object> serialize() { Map<String, Object> result = new LinkedHashMap<>(); result.put("floats", floats); result.put("flags", flags); result.put("strings", strings); result.put("colors", colors); return result; }
}
