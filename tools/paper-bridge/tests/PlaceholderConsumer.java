package io.github.teighto.zerqon.fixtures;

import me.clip.placeholderapi.PlaceholderAPI;
import me.clip.placeholderapi.expansion.PlaceholderExpansion;
import org.bukkit.Bukkit;
import org.bukkit.OfflinePlayer;
import org.bukkit.command.Command;
import org.bukkit.command.CommandSender;
import org.bukkit.plugin.java.JavaPlugin;

/** Compiled against the standalone 1.21.11 API and the pinned public PlaceholderAPI release. */
public final class PlaceholderConsumer extends JavaPlugin {
    private final PlaceholderExpansion expansion = new PlaceholderExpansion() {
        @Override public String getIdentifier() { return "zerqon"; }
        @Override public String getAuthor() { return "Zerqon"; }
        @Override public String getVersion() { return "1"; }
        @Override public boolean persist() { return true; }
        @Override public String onRequest(OfflinePlayer player, String params) {
            return switch (params) {
                case "server" -> Bukkit.getName();
                case "online" -> Integer.toString(Bukkit.getOnlinePlayers().size());
                default -> null;
            };
        }
    };

    @Override public void onEnable() {
        if (!expansion.register()) throw new IllegalStateException("Could not register expansion");
    }

    @Override public boolean onCommand(CommandSender sender, Command command, String label, String[] args) {
        sender.sendMessage(PlaceholderAPI.setPlaceholders((OfflinePlayer) null, String.join(" ", args)));
        return true;
    }

    @Override public void onDisable() {
        if (expansion.isRegistered() && !expansion.unregister()) throw new IllegalStateException("Could not unregister expansion");
    }
}
