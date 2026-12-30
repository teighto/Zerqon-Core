package io.github.teighto.zerqon.paper;

import java.nio.file.Files;
import java.nio.file.Path;
import java.util.List;
import java.util.concurrent.CompletableFuture;
import java.util.concurrent.TimeUnit;
import io.papermc.paper.threadedregions.scheduler.ScheduledTask;
import org.bukkit.Bukkit;
import org.bukkit.event.HandlerList;
import org.bukkit.plugin.java.JavaPlugin;

public final class PaperBridgeTest {
    private static int checks;
    private PaperBridgeTest() {}

    public static void main(String[] args) throws Exception {
        Path output = Path.of(args[0]);
        FakeServer server = new FakeServer();
        var guestData = server.join(FakeServer.player(new java.util.UUID(1, 1), 1, "CONSOLE", 0.5, false));
        server.join(FakeServer.player(new java.util.UUID(1, 2), 2, "Operator", 0.5, true));
        try (PaperBridge bridge = new PaperBridge(output, owner -> () -> {}, server)) {
            bridge.begin();
            bridge.start(java.util.Map.of());
            JavaPlugin plugin = bridge.load(Path.of(args[1]));
            check("true".equals(System.getProperty("zerqon.probe.loaded")), "onLoad invoked");
            bridge.enable(plugin);
            check(plugin.isEnabled(), "plugin enabled");
            var console = Bukkit.getConsoleSender();
            check(console == Bukkit.getConsoleSender() && console.isOp() && console.getName().equals("CONSOLE"), "console identity");
            var logMessages = new java.util.ArrayList<String>();
            var listener = new java.util.logging.Handler() {
                @Override public void publish(java.util.logging.LogRecord record) { logMessages.add(record.getMessage()); }
                @Override public void flush() {}
                @Override public void close() {}
            };
            Bukkit.getLogger().addHandler(listener);
            try {
                console.sendMessage("console output");
                console.sendMessage(net.kyori.adventure.text.Component.text("component output"));
            } finally { Bukkit.getLogger().removeHandler(listener); }
            check(logMessages.equals(List.of("console output", "component output")), "console messages reach the logger");
            check(Files.readString(plugin.getDataFolder().toPath().resolve("config.yml")).contains("enabled: true"), "real configuration persisted");
            same(run(bridge, "CONSOLE", false, "probe"), List.of("I'm sorry, but you do not have permission to perform this command. Please contact the server administrators if you believe that this is in error."), "player named CONSOLE is not privileged");
            same(run(bridge, "Operator", true, "probe"), List.of("hello:0:0:Operator:probe"), "command executed with config");
            check(!java.util.Objects.requireNonNull(Bukkit.getPlayer(guestData.uuid())).hasPermission("zerqon.inherited"), "non-op does not inherit from op-only root");
            check(console.hasPermission("zerqon.inherited") && console.isPermissionSet("ZERQON.inherited"), "nested permission granted");
            check(!console.hasPermission("zerqon.denied") && console.isPermissionSet("zerqon.denied"), "negative edge overrides default op permission");
            var global = Bukkit.getGlobalRegionScheduler();
            var async = Bukkit.getAsyncScheduler();
            int[] callbacks = {0};
            var timer = global.runAtFixedRate(plugin, task -> {
                if (++callbacks[0] == 2) task.cancel();
            }, 1, 1);
            check(timer.isRepeatingTask() && timer.getOwningPlugin() == plugin, "global task ownership");
            var delayed = global.runDelayed(plugin, task -> callbacks[0] += 100, 4);
            check(delayed.cancel() == ScheduledTask.CancelledState.CANCELLED_BY_CALLER &&
                    delayed.cancel() == ScheduledTask.CancelledState.CANCELLED_ALREADY, "delayed cancellation is idempotent");
            var completed = new CompletableFuture<ScheduledTask>();
            async.runNow(plugin, task -> {
                try {
                    if (Bukkit.isPrimaryThread() || Thread.currentThread().getContextClassLoader() != plugin.getClass().getClassLoader()) {
                        throw new AssertionError("incorrect async callback context");
                    }
                    if (Bukkit.getWorlds().size() != 1) throw new AssertionError("worlds are readable from other threads");
                    completed.complete(Bukkit.getGlobalRegionScheduler().run(plugin,
                            sync -> plugin.getConfig().set("async-back-on-host", Bukkit.isPrimaryThread())));
                } catch (Throwable failure) { completed.completeExceptionally(failure); }
            });
            ScheduledTask returned = completed.get(5, TimeUnit.SECONDS);
            check(returned.getExecutionState() == ScheduledTask.ExecutionState.IDLE, "async submission is queued");
            Bukkit.getScheduler().runTask(plugin, () -> global.run(plugin,
                    task -> plugin.getConfig().set("cross-scheduled", true)));
            bridge.tick(1);
            check(plugin.getConfig().getBoolean("async-back-on-host") && returned.cancel() == ScheduledTask.CancelledState.ALREADY_EXECUTED,
                    "async continuation runs exactly once in synchronous context");
            check(!plugin.getConfig().getBoolean("cross-scheduled"), "scheduling inside a tick defers to the next tick");
            bridge.tick(2);
            check(plugin.getConfig().getBoolean("cross-scheduled"), "deferred task executes");
            bridge.tick(3);
            check(callbacks[0] == 2 && timer.isCancelled(), "repeating task cancels from callback");
            same(run(bridge, "Operator", true, "p"), List.of("hello:2:1:Operator:p"), "scheduler and command alias work");
            java.util.concurrent.Future<String> cancelled = Bukkit.getScheduler().callSyncMethod(plugin, () -> "unexpected");
            Bukkit.getScheduler().cancelTasks(plugin);
            check(cancelled.isCancelled(), "cancelTasks cancels Future returned by callSyncMethod");
            Bukkit.getScheduler().runTaskTimer(plugin, () -> plugin.getConfig().set("tick-probe", true), 1, 2);
            bridge.tick(4);
            check(plugin.getConfig().getBoolean("tick-probe"), "new tasks execute after cancellation");
            same(run(bridge, "Operator", true, "probe event"), List.of("lowmonitor:true"), "event priority and cancellation honored");
            same(bridge.execute(console, "paperprobe:probe"), List.of("hello:2:1:CONSOLE:paperprobe:probe"), "trusted console and namespaced command supported");
            boolean duplicate = false;
            try { bridge.load(Path.of(args[1])); } catch (IllegalArgumentException expected) { duplicate = true; }
            check(duplicate, "duplicate plugin is rejected");
            check(JavaPlugin.getProvidingPlugin(plugin.getClass()) == plugin, "configured classloader identifies owner");
            java.util.concurrent.atomic.AtomicReference<Throwable> threadFailure = new java.util.concurrent.atomic.AtomicReference<>();
            java.util.concurrent.atomic.AtomicBoolean correctlyReportsThread = new java.util.concurrent.atomic.AtomicBoolean();
            Thread thread = Thread.ofPlatform().start(() -> {
                try { correctlyReportsThread.set(!Bukkit.isPrimaryThread()); Bukkit.getScheduler().runTask(plugin, () -> plugin.getConfig().set("from-thread", Bukkit.isPrimaryThread())); }
                catch (Throwable failure) { threadFailure.set(failure); }
            });
            thread.join();
            check(correctlyReportsThread.get(), "isPrimaryThread reports false on other threads");
            check(threadFailure.get() == null, "tasks can be scheduled from other threads");
            var background = new CompletableFuture<Boolean>();
            Bukkit.getScheduler().runTaskAsynchronously(plugin, () -> background.complete(!Bukkit.isPrimaryThread()));
            bridge.tick(5);
            check(plugin.getConfig().getBoolean("from-thread"), "such tasks run on the main thread");
            check(background.get(5, TimeUnit.SECONDS), "asynchronous tasks run beside the main thread");
            boolean lifecycleUnsupported = false;
            try { plugin.getLifecycleManager().registerEventHandler(new io.papermc.paper.plugin.lifecycle.event.handler.configuration.LifecycleEventHandlerConfiguration<org.bukkit.plugin.Plugin>() {}); }
            catch (UnsupportedOperationException expected) { lifecycleUnsupported = true; }
            check(lifecycleUnsupported, "unsupported Paper lifecycle registration fails explicitly");
            check(Bukkit.getWorlds().size() == 1 && Bukkit.getWorlds().getFirst().getName().equals("world"), "worlds are readable");
            var queued = async.runDelayed(plugin, task -> callbacks[0] += 100, 1, TimeUnit.DAYS);
            var pending = global.run(plugin, task -> callbacks[0] += 100);
            bridge.disable(plugin);
            check(queued.isCancelled() && pending.isCancelled(), "disable cancels all Paper task types");
            check(!console.isPermissionSet("zerqon.inherited"), "permission defaults removed on disable");
            boolean retired = false;
            try { global.run(plugin, task -> callbacks[0]++); }
            catch (IllegalStateException expected) { retired = true; }
            check(retired, "retired plugin cannot submit more Paper tasks");
            check(!plugin.isEnabled() && "true".equals(System.getProperty("zerqon.probe.disabled")), "onDisable invoked");
            check(Bukkit.getScheduler().getPendingTasks().isEmpty(), "disabled plugin tasks removed");
            check(HandlerList.getRegisteredListeners(plugin).isEmpty(), "disabled plugin listeners removed");
            same(run(bridge, "Operator", true, "probe"), List.of("Unknown command. Type \"/help\" for help."), "disabled plugin commands removed");

            System.setProperty("zerqon.probe.badConstructor", "true");
            try {
                bridge.load(Path.of(args[2]));
                throw new AssertionError("Expected constructor failure");
            } catch (IllegalStateException failure) {
                check(failure.getMessage().contains("getStructureManager") && failure.getCause() instanceof java.lang.reflect.InvocationTargetException,
                        "loader reports the unsupported API and preserves the constructor error");
            } finally { System.clearProperty("zerqon.probe.badConstructor"); }
            JavaPlugin failing = bridge.load(Path.of(args[2]));
            boolean failed = false;
            try { bridge.enable(failing); } catch (RuntimeException expected) { failed = true; }
            check(failed && !failing.isEnabled(), "enable failure rolls back enabled state");
            bridge.tick(6);
            check(System.getProperty("zerqon.failed.task") == null, "failed enable tasks cancelled");
            check(Bukkit.getScheduler().getPendingTasks().isEmpty(), "failed plugin cleanup complete");
            boolean missingDependency = false;
            try { bridge.load(Path.of(args[4])); } catch (IllegalStateException expected) { missingDependency = expected.getMessage().contains("BaseProbe"); }
            check(missingDependency, "missing hard dependency is named and rejected");
            JavaPlugin base = bridge.load(Path.of(args[3]));
            bridge.enable(base);
            JavaPlugin dependent = bridge.load(Path.of(args[4]));
            bridge.enable(dependent);
            check("dependency-loaded".equals(System.getProperty("zerqon.dependency")), "dependency classes resolve from their actual owner JAR");
        }
        System.out.println("Paper bridge checks: " + checks + " passed");
    }

    private static void same(List<String> found, List<String> wanted, String message) { check(found.equals(wanted), message + ": " + found); }
    /** What a sender of this name is told. */
    private static List<String> run(PaperBridge bridge, String name, boolean operator, String line) {
        var told = new java.util.ArrayList<String>();
        var sender = org.bukkit.craftbukkit.command.CraftConsoleCommandSender.listening(Bukkit.getServer(), name, operator,
                text -> told.add(net.kyori.adventure.text.serializer.plain.PlainTextComponentSerializer.plainText().serialize(text)));
        bridge.execute(sender, line);
        return told;
    }
    private static void check(boolean result, String message) {
        if (!result) { throw new AssertionError(message); }
        checks++;
    }
}
