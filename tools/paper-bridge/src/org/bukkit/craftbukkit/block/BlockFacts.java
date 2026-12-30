package org.bukkit.craftbukkit.block;

import java.util.List;
import java.util.Map;

/** What the server knows about a block kind. Filled once, before plugins load. */
public record BlockFacts(boolean solid, boolean collision, boolean occluding, boolean flammable, float hardness, float resistance) {
    static final List<String> INTERACTIVE = List.of("_button", "_door", "_trapdoor", "_fence_gate", "_bed", "chest", "shulker_box", "anvil", "crafting_table", "furnace",
            "smoker", "lever", "hopper", "dispenser", "dropper", "barrel", "beacon", "brewing_stand", "cake", "cauldron", "comparator", "repeater", "daylight_detector",
            "enchanting_table", "jukebox", "lectern", "loom", "note_block", "stonecutter", "smithing_table", "grindstone", "cartography_table", "bell", "respawn_anchor",
            "_sign", "crafter", "decorated_pot", "flower_pot", "campfire", "composter", "command_block", "structure_block", "sweet_berry_bush", "dragon_egg");
    private static final BlockFacts UNKNOWN = new BlockFacts(true, true, true, false, 1.5f, 6);
    private static volatile Map<String, BlockFacts> known = Map.of();

    public static void load(Map<String, BlockFacts> facts) { known = Map.copyOf(facts); }
    static BlockFacts of(String block) { return known.getOrDefault(block, UNKNOWN); }
}
