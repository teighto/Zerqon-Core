package org.bukkit.craftbukkit.profile;

import com.destroystokyo.paper.profile.PlayerProfile;
import com.destroystokyo.paper.profile.ProfileProperty;
import com.google.gson.JsonArray;
import com.google.gson.JsonElement;
import com.google.gson.JsonObject;
import com.google.gson.JsonParser;
import java.net.URI;
import java.net.URL;
import java.nio.charset.StandardCharsets;
import java.util.Base64;
import java.util.Collection;
import java.util.LinkedHashMap;
import java.util.LinkedHashSet;
import java.util.Map;
import java.util.Objects;
import java.util.Set;
import java.util.UUID;
import java.util.concurrent.CompletableFuture;
import net.kyori.adventure.key.Key;
import org.bukkit.profile.PlayerTextures;

/** A name, an id and signed properties such as the skin. It never asks Mojang for more. */
@SuppressWarnings({"deprecation", "removal"})
public final class CraftPlayerProfile implements PlayerProfile {
    private UUID id;
    private String name;
    private final Map<String, ProfileProperty> properties = new LinkedHashMap<>();

    public CraftPlayerProfile(UUID id, String name) { this.id = id; this.name = name; }
    public static CraftPlayerProfile read(JsonObject value) {
        CraftPlayerProfile profile = new CraftPlayerProfile(value.has("id") && !value.get("id").isJsonNull() ? UUID.fromString(value.get("id").getAsString()) : null, value.has("name") && !value.get("name").isJsonNull() ? value.get("name").getAsString() : null);
        if (value.has("properties")) for (JsonElement entry : value.getAsJsonArray("properties")) {
            JsonObject property = entry.getAsJsonObject();
            profile.setProperty(new ProfileProperty(property.get("name").getAsString(), property.get("value").getAsString(), property.has("signature") && !property.get("signature").isJsonNull() ? property.get("signature").getAsString() : null));
        }
        return profile;
    }
    public JsonObject json() {
        JsonObject result = new JsonObject();
        if (id != null) result.addProperty("id", id.toString());
        if (name != null) result.addProperty("name", name);
        JsonArray stored = new JsonArray();
        for (ProfileProperty property : properties.values()) { JsonObject entry = new JsonObject(); entry.addProperty("name", property.getName()); entry.addProperty("value", property.getValue()); if (property.getSignature() != null) entry.addProperty("signature", property.getSignature()); stored.add(entry); }
        result.add("properties", stored);
        return result;
    }
    @Override public UUID getId() { return id; }
    @Override public UUID getUniqueId() { return id; }
    @Override public String getName() { return name; }
    @Override public String setName(String value) { String old = name; name = value; return old; }
    @Override public UUID setId(UUID value) { UUID old = id; id = value; return old; }
    public UUID uuid() { return id; }
    public String name() { return name; }
    @Override public Set<ProfileProperty> getProperties() { return new LinkedHashSet<>(properties.values()); }
    @Override public boolean hasProperty(String property) { return properties.containsKey(property); }
    @Override public void setProperty(ProfileProperty property) { properties.put(property.getName(), property); }
    @Override public void setProperties(Collection<ProfileProperty> values) { values.forEach(this::setProperty); }
    @Override public boolean removeProperty(String property) { return properties.remove(property) != null; }
    @Override public void clearProperties() { properties.clear(); }
    @Override public boolean isComplete() { return id != null && name != null && hasTextures(); }
    @Override public boolean completeFromCache() { return isComplete(); }
    @Override public boolean completeFromCache(boolean online) { return isComplete(); }
    @Override public boolean completeFromCache(boolean lookup, boolean online) { return isComplete(); }
    @Override public boolean complete(boolean textures) { return isComplete(); }
    @Override public boolean complete(boolean textures, boolean online) { return isComplete(); }
    @Override public CompletableFuture<PlayerProfile> update() { return CompletableFuture.completedFuture(clone()); }
    @Override public PlayerTextures getTextures() { return new Textures(); }
    @Override public void setTextures(PlayerTextures textures) { if (textures == null || textures.isEmpty()) properties.remove("textures"); else ((Textures) textures).store(this); }
    @Override public CraftPlayerProfile clone() { CraftPlayerProfile copy = new CraftPlayerProfile(id, name); copy.properties.putAll(properties); return copy; }
    @Override public Map<String, Object> serialize() { Map<String, Object> result = new LinkedHashMap<>(); if (id != null) result.put("uniqueId", id.toString()); if (name != null) result.put("name", name); return result; }
    @Override public boolean equals(Object value) { return value instanceof CraftPlayerProfile other && Objects.equals(id, other.id) && Objects.equals(name, other.name) && properties.equals(other.properties); }
    @Override public int hashCode() { return Objects.hash(id, name); }
    @Override public String toString() { return "CraftPlayerProfile [uniqueId=" + id + ", name=" + name + "]"; }
    protected Key unused() { return null; }

    private final class Textures implements PlayerTextures {
        private URL skin;
        private URL cape;
        private SkinModel model = SkinModel.CLASSIC;
        private Textures() {
            ProfileProperty stored = properties.get("textures");
            if (stored == null) return;
            try {
                JsonObject all = JsonParser.parseString(new String(Base64.getDecoder().decode(stored.getValue()), StandardCharsets.UTF_8)).getAsJsonObject().getAsJsonObject("textures");
                if (all.has("SKIN")) { JsonObject value = all.getAsJsonObject("SKIN"); skin = URI.create(value.get("url").getAsString()).toURL(); if (value.has("metadata")) model = SkinModel.SLIM; }
                if (all.has("CAPE")) cape = URI.create(all.getAsJsonObject("CAPE").get("url").getAsString()).toURL();
            } catch (RuntimeException | java.net.MalformedURLException unreadable) { skin = null; cape = null; }
        }
        private void store(CraftPlayerProfile target) {
            JsonObject all = new JsonObject(), value = new JsonObject(), root = new JsonObject();
            if (skin != null) { value.addProperty("url", skin.toString()); if (model == SkinModel.SLIM) { JsonObject metadata = new JsonObject(); metadata.addProperty("model", "slim"); value.add("metadata", metadata); } all.add("SKIN", value); }
            if (cape != null) { JsonObject back = new JsonObject(); back.addProperty("url", cape.toString()); all.add("CAPE", back); }
            root.add("textures", all);
            target.setProperty(new ProfileProperty("textures", Base64.getEncoder().encodeToString(root.toString().getBytes(StandardCharsets.UTF_8))));
        }
        @Override public boolean isEmpty() { return skin == null && cape == null; }
        @Override public void clear() { skin = null; cape = null; }
        @Override public URL getSkin() { return skin; }
        @Override public void setSkin(URL url) { setSkin(url, SkinModel.CLASSIC); }
        @Override public void setSkin(URL url, SkinModel kind) { skin = url; model = kind == null ? SkinModel.CLASSIC : kind; }
        @Override public SkinModel getSkinModel() { return model; }
        @Override public URL getCape() { return cape; }
        @Override public void setCape(URL url) { cape = url; }
        @Override public long getTimestamp() { return 0; }
        @Override public boolean isSigned() { ProfileProperty stored = properties.get("textures"); return stored != null && stored.isSigned(); }
    }
}
