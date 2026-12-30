package org.bukkit.craftbukkit;

import io.github.teighto.zerqon.paper.Stubs;
import java.util.LinkedHashMap;
import java.util.Map;
import java.util.UUID;
import org.bukkit.Location;
import org.bukkit.OfflinePlayer;
import org.bukkit.configuration.serialization.SerializableAs;
import org.bukkit.entity.Player;

/** A player who is not here now. */
@SerializableAs("Player")
@SuppressWarnings({"deprecation", "removal"})
public abstract class CraftOfflinePlayer implements OfflinePlayer {
    private final CraftServer server;
    private final UUID id;
    private final String name;

    protected CraftOfflinePlayer(CraftServer server, UUID id, String name) { this.server = server; this.id = id; this.name = name; }
    @Override public UUID getUniqueId() { return id; }
    @Override public String getName() { return name.isEmpty() ? null : name; }
    @Override public Player getPlayer() { return server.getPlayer(id); }
    @Override public boolean isOnline() { return getPlayer() != null; }
    @Override public boolean isConnected() { return isOnline(); }
    private boolean listed(java.util.Set<OfflinePlayer> players) { return players.stream().anyMatch(player -> player.getUniqueId().equals(id)); }
    @Override public boolean isOp() { return listed(server.getOperators()); }
    @Override public void setOp(boolean value) { if (getName() != null && value != isOp()) server.bridge().outbox().send("run_command", "command", (value ? "op " : "deop ") + name); }
    @Override public boolean isBanned() { return listed(server.getBannedPlayers()); }
    @Override public boolean isWhitelisted() { return listed(server.getWhitelistedPlayers()); }
    @Override public void setWhitelisted(boolean value) { if (getName() != null) server.bridge().outbox().send("run_command", "command", "whitelist " + (value ? "add " : "remove ") + name); }
    @Override public boolean hasPlayedBefore() { return server.players().record(id) != null; }
    @Override public long getFirstPlayed() { Players.Seen record = server.players().record(id); return record == null ? 0 : record.first(); }
    @Override public long getLastPlayed() { Players.Seen record = server.players().record(id); return record == null ? 0 : record.last(); }
    @Override public long getLastLogin() { return getLastPlayed(); }
    @Override public long getLastSeen() { return getLastPlayed(); }
    @Override public Location getLocation() { return null; }
    @Override public Location getRespawnLocation(boolean load) { return null; }
    @Override public Location getBedSpawnLocation() { return null; }
    @Override public Location getLastDeathLocation() { return null; }
    @Override public com.destroystokyo.paper.profile.PlayerProfile getPlayerProfile() { return server.createProfile(id, getName()); }
    @Override public Map<String, Object> serialize() { Map<String, Object> result = new LinkedHashMap<>(); result.put("UUID", id.toString()); return result; }
    private org.bukkit.craftbukkit.entity.PlayerJournal journal() { return new org.bukkit.craftbukkit.entity.PlayerJournal(server, id); }
    @Override public int getStatistic(org.bukkit.Statistic statistic) { return journal().statistic(statistic, null); }
    @Override public int getStatistic(org.bukkit.Statistic statistic, org.bukkit.Material part) { return journal().statistic(statistic, part); }
    @Override public int getStatistic(org.bukkit.Statistic statistic, org.bukkit.entity.EntityType part) { return journal().statistic(statistic, part); }
    protected Object dispatch(String method, Object[] arguments) { throw Stubs.unsupported("OfflinePlayer." + method + " while the player is offline"); }
    @Override public boolean equals(Object value) { return value instanceof OfflinePlayer other && other.getUniqueId().equals(id); }
    @Override public int hashCode() { return 485 + id.hashCode(); }
    @Override public String toString() { return "CraftOfflinePlayer[UUID=" + id + "]"; }
}
