package org.bukkit.craftbukkit;

import com.google.gson.JsonArray;
import com.google.gson.JsonElement;
import com.google.gson.JsonObject;
import io.github.teighto.zerqon.paper.Stubs;
import java.net.InetAddress;
import java.time.Duration;
import java.time.Instant;
import java.util.Date;
import java.util.LinkedHashSet;
import java.util.List;
import java.util.Set;
import java.util.UUID;
import org.bukkit.BanEntry;
import org.bukkit.BanList;

/** Banned players or addresses. One class serves every form of the list; the interface differs. */
@SuppressWarnings({"deprecation", "removal", "rawtypes", "unchecked"})
public abstract class CraftBanList implements BanList {
    private final CraftServer server;
    private final BanList.Type kind;
    protected CraftBanList(CraftServer server, BanList.Type kind) { this.server = server; this.kind = kind; }
    static CraftBanList of(CraftServer server, BanList.Type kind) {
        return Stubs.create(CraftBanList.class, List.of(kind == BanList.Type.IP ? org.bukkit.ban.IpBanList.class : org.bukkit.ban.ProfileBanList.class), server, kind);
    }

    private static String target(Object target) {
        return switch (target) {
            case String text -> text;
            case InetAddress address -> address.getHostAddress();
            case org.bukkit.profile.PlayerProfile profile -> profile.getName() != null ? profile.getName() : String.valueOf(profile.getUniqueId());
            default -> throw new IllegalArgumentException("Cannot ban " + target);
        };
    }
    private Set<BanEntry> entries() {
        Set<BanEntry> result = new LinkedHashSet<>();
        JsonArray listed = server.bridge().serverInfo().getAsJsonArray(kind == BanList.Type.IP ? "address_bans" : "banned");
        if (listed != null) for (JsonElement entry : listed) result.add(new Entry(server, kind, entry.getAsJsonObject()));
        return result;
    }
    private BanEntry find(String target) {
        for (BanEntry entry : entries()) if (entry.getTarget().equalsIgnoreCase(target) || entry instanceof Entry own && target.equals(own.id())) return entry;
        return null;
    }
    protected Object dispatch(String method, Object[] arguments) {
        return switch (method) {
            case "getBanEntry" -> find(target(arguments[0]));
            case "isBanned" -> find(target(arguments[0])) != null;
            case "getBanEntries", "getEntries" -> entries();
            case "pardon" -> { server.bridge().outbox().send("pardon", kind == BanList.Type.IP ? "address" : "name", target(arguments[0])); yield null; }
            case "addBan" -> {
                Date until = switch (arguments[2]) { case null -> null; case Date date -> date; case Instant instant -> Date.from(instant); case Duration duration -> Date.from(Instant.now().plus(duration)); default -> throw new IllegalArgumentException(); };
                JsonObject entry = Stubs.fields("name", target(arguments[0]), "reason", arguments[1], "source", arguments[3], "created", System.currentTimeMillis(), "expires", until == null ? null : until.getTime());
                Entry added = new Entry(server, kind, entry);
                added.save();
                yield added;
            }
            default -> throw Stubs.unsupported("BanList." + method);
        };
    }

    private static final class Entry implements BanEntry {
        private final CraftServer server;
        private final BanList.Type kind;
        private final JsonObject value;
        Entry(CraftServer server, BanList.Type kind, JsonObject value) { this.server = server; this.kind = kind; this.value = value; }
        private String text(String field) { return value.has(field) && !value.get(field).isJsonNull() ? value.get(field).getAsString() : null; }
        private Date date(String field) { return value.has(field) && !value.get(field).isJsonNull() ? new Date(value.get(field).getAsLong()) : null; }
        String id() { return text("uuid"); }
        @Override public String getTarget() { return text("name"); }
        @Override public Object getBanTarget() {
            if (kind == BanList.Type.IP) try { return InetAddress.getByName(getTarget()); } catch (java.net.UnknownHostException failure) { throw new IllegalStateException(failure); }
            return server.createProfile(id() == null ? null : UUID.fromString(id()), getTarget());
        }
        @Override public Date getCreated() { Date created = date("created"); return created == null ? new Date(0) : created; }
        @Override public void setCreated(Date date) { value.addProperty("created", date.getTime()); }
        @Override public String getSource() { String source = text("source"); return source == null ? "(Unknown)" : source; }
        @Override public void setSource(String source) { value.addProperty("source", source); }
        @Override public Date getExpiration() { return date("expires"); }
        @Override public void setExpiration(Date date) { value.addProperty("expires", date == null ? null : date.getTime()); }
        @Override public String getReason() { return text("reason"); }
        @Override public void setReason(String reason) { value.addProperty("reason", reason); }
        @Override public void save() { server.bridge().outbox().send("ban", kind == BanList.Type.IP ? "address" : "name", getTarget(), "reason", getReason(), "source", getSource(), "expires", value.has("expires") ? value.get("expires") : null); }
        @Override public void remove() { server.bridge().outbox().send("pardon", kind == BanList.Type.IP ? "address" : "name", getTarget()); }
    }
}
