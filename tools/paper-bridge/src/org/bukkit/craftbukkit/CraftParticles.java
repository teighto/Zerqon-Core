package org.bukkit.craftbukkit;

import com.google.gson.JsonObject;
import org.bukkit.Color;
import org.bukkit.Location;
import org.bukkit.Particle;
import org.bukkit.block.data.BlockData;
import org.bukkit.craftbukkit.entity.CraftPlayer;
import org.bukkit.craftbukkit.inventory.CraftItemStack;
import org.bukkit.entity.Player;
import org.bukkit.inventory.ItemStack;

/** Particle options as the server's action expects them. */
public final class CraftParticles {
    private CraftParticles() {}
    public static void send(Player player, Particle particle, Location at, int count, double dx, double dy, double dz, double speed, Object value, boolean force) {
        JsonObject data = new JsonObject();
        switch (value) {
            case null -> { }
            case BlockData block -> data.addProperty("block", block.getAsString());
            case ItemStack item -> data.add("item", CraftItemStack.json(item));
            case Particle.DustTransition dust -> { data.addProperty("color", dust.getColor().asRGB()); data.addProperty("to_color", dust.getToColor().asRGB()); data.addProperty("scale", dust.getSize()); }
            case Particle.DustOptions dust -> { data.addProperty("color", dust.getColor().asRGB()); data.addProperty("scale", dust.getSize()); }
            case Color color -> data.addProperty("color", color.asARGB());
            case Number number -> data.addProperty("value", number);
            default -> throw io.github.teighto.zerqon.paper.Stubs.unsupported("particle data " + value.getClass().getSimpleName());
        }
        ((CraftPlayer) player).send("particle", "particle", particle.getKey().toString(), "x", at.getX(), "y", at.getY(), "z", at.getZ(),
                "count", count, "dx", dx, "dy", dy, "dz", dz, "speed", speed, "force", force, "data", data);
    }
}
