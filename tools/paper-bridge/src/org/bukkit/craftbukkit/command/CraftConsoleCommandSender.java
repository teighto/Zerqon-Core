package org.bukkit.craftbukkit.command;

import java.util.Set;
import java.util.UUID;
import java.util.function.Consumer;
import net.kyori.adventure.text.Component;
import net.kyori.adventure.text.serializer.legacy.LegacyComponentSerializer;
import org.bukkit.Server;
import org.bukkit.command.CommandSender;
import org.bukkit.command.ConsoleCommandSender;
import org.bukkit.conversations.Conversation;
import org.bukkit.conversations.ConversationAbandonedEvent;
import org.bukkit.craftbukkit.CraftServer;
import org.bukkit.permissions.PermissibleBase;
import org.bukkit.permissions.Permission;
import org.bukkit.permissions.PermissionAttachment;
import org.bukkit.permissions.PermissionAttachmentInfo;
import org.bukkit.plugin.Plugin;

/** The console, and other senders without a body. Lines written while a command runs become its answer. */
@SuppressWarnings({"deprecation", "removal"})
public final class CraftConsoleCommandSender implements ConsoleCommandSender {
    private static final LegacyComponentSerializer TEXT = LegacyComponentSerializer.legacySection();
    private final Server server;
    private final String name;
    private final boolean operator;
    private final Consumer<? super Component> feedback;
    private final PermissibleBase perm;
    private volatile Consumer<String> answer;

    public CraftConsoleCommandSender(Server server) { this(server, "CONSOLE", true, null); }
    private CraftConsoleCommandSender(Server server, String name, boolean operator, Consumer<? super Component> feedback) {
        this.server = server; this.name = name; this.operator = operator; this.feedback = feedback;
        perm = new PermissibleBase(this);
    }
    public static CraftConsoleCommandSender listening(Server server, String name, boolean operator, Consumer<? super Component> feedback) { return new CraftConsoleCommandSender(server, name, operator, feedback); }

    /** Collects output on the calling thread's behalf until the returned handle is closed. */
    public AutoCloseable capture(Consumer<String> target) {
        Consumer<String> previous = answer;
        Thread owner = Thread.currentThread();
        answer = line -> { if (Thread.currentThread() == owner) target.accept(line); else log(line); };
        return () -> answer = previous;
    }
    private void log(String line) { ((CraftServer) server).bridge().console(line); }
    private void write(String line) {
        if (feedback != null) { feedback.accept(TEXT.deserialize(line)); return; }
        Consumer<String> target = answer;
        for (String part : line.split("\n", -1)) if (target != null) target.accept(part); else log(part);
    }

    @Override public void sendMessage(String message) { if (message != null) write(message); }
    @Override public void sendMessage(String... messages) { for (String message : messages) sendMessage(message); }
    @Override public void sendMessage(UUID sender, String message) { sendMessage(message); }
    @Override public void sendMessage(UUID sender, String... messages) { sendMessage(messages); }
    @Override public void sendRawMessage(String message) { sendMessage(message); }
    @Override public void sendRawMessage(UUID sender, String message) { sendMessage(message); }
    @Override public CommandSender.Spigot spigot() {
        return new CommandSender.Spigot() {
            @Override public void sendMessage(net.md_5.bungee.api.chat.BaseComponent component) { CraftConsoleCommandSender.this.sendMessage(CraftServer.bungee(component)); }
            @Override public void sendMessage(net.md_5.bungee.api.chat.BaseComponent... components) { CraftConsoleCommandSender.this.sendMessage(CraftServer.bungee(components)); }
            @Override public void sendMessage(UUID sender, net.md_5.bungee.api.chat.BaseComponent component) { sendMessage(component); }
            @Override public void sendMessage(UUID sender, net.md_5.bungee.api.chat.BaseComponent... components) { sendMessage(components); }
        };
    }
    @Override public Server getServer() { return server; }
    @Override public String getName() { return name; }
    @Override public Component name() { return Component.text(name); }
    @Override public boolean isOp() { return operator; }
    @Override public void setOp(boolean value) { throw new UnsupportedOperationException("Cannot change operator status of server console"); }
    @Override public boolean isPermissionSet(String permission) { return perm.isPermissionSet(permission); }
    @Override public boolean isPermissionSet(Permission permission) { return perm.isPermissionSet(permission); }
    @Override public boolean hasPermission(String permission) { return perm.hasPermission(permission); }
    @Override public boolean hasPermission(Permission permission) { return perm.hasPermission(permission); }
    @Override public PermissionAttachment addAttachment(Plugin plugin, String permission, boolean value) { return perm.addAttachment(plugin, permission, value); }
    @Override public PermissionAttachment addAttachment(Plugin plugin) { return perm.addAttachment(plugin); }
    @Override public PermissionAttachment addAttachment(Plugin plugin, String permission, boolean value, int ticks) { return perm.addAttachment(plugin, permission, value, ticks); }
    @Override public PermissionAttachment addAttachment(Plugin plugin, int ticks) { return perm.addAttachment(plugin, ticks); }
    @Override public void removeAttachment(PermissionAttachment attachment) { perm.removeAttachment(attachment); }
    @Override public void recalculatePermissions() { perm.recalculatePermissions(); }
    @Override public Set<PermissionAttachmentInfo> getEffectivePermissions() { return perm.getEffectivePermissions(); }
    @Override public boolean isConversing() { return false; }
    @Override public void acceptConversationInput(String input) {}
    @Override public boolean beginConversation(Conversation conversation) { return false; }
    @Override public void abandonConversation(Conversation conversation) {}
    @Override public void abandonConversation(Conversation conversation, ConversationAbandonedEvent details) {}
}
