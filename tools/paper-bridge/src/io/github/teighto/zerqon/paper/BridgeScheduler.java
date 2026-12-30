package io.github.teighto.zerqon.paper;

import java.util.ArrayList;
import java.util.LinkedHashMap;
import java.util.List;
import java.util.Map;
import java.util.concurrent.Callable;
import java.util.concurrent.ExecutorService;
import java.util.concurrent.Executors;
import java.util.concurrent.FutureTask;
import java.util.concurrent.TimeUnit;
import java.util.function.Consumer;
import java.util.logging.Level;
import org.bukkit.plugin.Plugin;
import org.bukkit.scheduler.BukkitRunnable;
import org.bukkit.scheduler.BukkitScheduler;
import org.bukkit.scheduler.BukkitTask;
import org.bukkit.scheduler.BukkitWorker;

/** Bukkit's scheduler. Synchronous tasks run on the host thread at their tick, asynchronous ones on a pool. */
@SuppressWarnings({"deprecation", "removal"})
public abstract class BridgeScheduler implements BukkitScheduler {
    private final PaperBridge bridge;
    private final Map<Integer, Task> tasks = new LinkedHashMap<>();
    private final Map<Integer, Worker> workers = new LinkedHashMap<>();
    private final ExecutorService pool = Executors.newCachedThreadPool(Thread.ofPlatform().name("Craft Scheduler Thread - ", 1).daemon(true).factory());
    private long tick;
    private int sequence;
    private int running = -1;

    protected BridgeScheduler(PaperBridge bridge) { this.bridge = bridge; }
    synchronized long currentTick() { return tick; }

    void tick(long value) {
        List<Task> due;
        synchronized (this) {
            if (value <= tick) throw new IllegalArgumentException("Ticks must increase");
            tick = value;
            due = tasks.values().stream().filter(task -> task.due <= tick).toList();
        }
        for (Task task : due) {
            synchronized (this) {
                if (task.cancelled) continue;
                if (task.period <= 0) tasks.remove(task.id); else task.due = Math.addExact(tick, task.period);
                running = task.async ? running : task.id;
            }
            if (task.async) { pool.execute(task::work); continue; }
            try { task.run(); }
            catch (Throwable failure) { report(task, failure); }
            finally { synchronized (this) { running = -1; } }
        }
    }

    private static void report(Task task, Throwable failure) {
        // As on Bukkit, a repeating task keeps its schedule after an error.
        task.owner.getLogger().log(Level.WARNING, "Task #" + task.id + " for " + task.owner.getName() + " generated an exception", failure);
    }

    private synchronized Task schedule(Plugin owner, Object work, long delay, long period, boolean async) {
        java.util.Objects.requireNonNull(work, "Task cannot be null");
        if (!owner.isEnabled()) throw new org.bukkit.plugin.IllegalPluginAccessException("Plugin attempted to register task while disabled");
        if (tasks.size() >= 65_536) throw new IllegalStateException("Pending task limit is 65536");
        Task task = new Task(++sequence, owner, work, Math.addExact(tick, Math.max(1, delay)), period > 0 ? period : period == 0 ? 1 : 0, async);
        if (async && delay <= 0 && task.period == 0) pool.execute(task::work); else tasks.put(task.id, task);
        return task;
    }

    @Override public int scheduleSyncDelayedTask(Plugin plugin, Runnable task, long delay) { return schedule(plugin, task, delay, -1, false).id; }
    @Override public int scheduleSyncDelayedTask(Plugin plugin, Runnable task) { return schedule(plugin, task, 0, -1, false).id; }
    @Override public int scheduleSyncDelayedTask(Plugin plugin, BukkitRunnable task, long delay) { return task.runTaskLater(plugin, delay).getTaskId(); }
    @Override public int scheduleSyncDelayedTask(Plugin plugin, BukkitRunnable task) { return task.runTask(plugin).getTaskId(); }
    @Override public int scheduleSyncRepeatingTask(Plugin plugin, Runnable task, long delay, long period) { return schedule(plugin, task, delay, Math.max(period, -1), false).id; }
    @Override public int scheduleSyncRepeatingTask(Plugin plugin, BukkitRunnable task, long delay, long period) { return task.runTaskTimer(plugin, delay, period).getTaskId(); }
    @Override public int scheduleAsyncDelayedTask(Plugin plugin, Runnable task, long delay) { return schedule(plugin, task, delay, -1, true).id; }
    @Override public int scheduleAsyncDelayedTask(Plugin plugin, Runnable task) { return schedule(plugin, task, 0, -1, true).id; }
    @Override public int scheduleAsyncRepeatingTask(Plugin plugin, Runnable task, long delay, long period) { return schedule(plugin, task, delay, Math.max(period, -1), true).id; }
    @Override public BukkitTask runTask(Plugin plugin, Runnable task) { return schedule(plugin, task, 0, -1, false); }
    @Override public void runTask(Plugin plugin, Consumer<? super BukkitTask> task) { schedule(plugin, task, 0, -1, false); }
    @Override public BukkitTask runTaskAsynchronously(Plugin plugin, Runnable task) { return schedule(plugin, task, 0, -1, true); }
    @Override public void runTaskAsynchronously(Plugin plugin, Consumer<? super BukkitTask> task) { schedule(plugin, task, 0, -1, true); }
    @Override public BukkitTask runTaskLater(Plugin plugin, Runnable task, long delay) { return schedule(plugin, task, delay, -1, false); }
    @Override public void runTaskLater(Plugin plugin, Consumer<? super BukkitTask> task, long delay) { schedule(plugin, task, delay, -1, false); }
    @Override public BukkitTask runTaskLaterAsynchronously(Plugin plugin, Runnable task, long delay) { return schedule(plugin, task, delay, -1, true); }
    @Override public void runTaskLaterAsynchronously(Plugin plugin, Consumer<? super BukkitTask> task, long delay) { schedule(plugin, task, delay, -1, true); }
    @Override public BukkitTask runTaskTimer(Plugin plugin, Runnable task, long delay, long period) { return schedule(plugin, task, delay, Math.max(period, 0), false); }
    @Override public void runTaskTimer(Plugin plugin, Consumer<? super BukkitTask> task, long delay, long period) { schedule(plugin, task, delay, Math.max(period, 0), false); }
    @Override public BukkitTask runTaskTimerAsynchronously(Plugin plugin, Runnable task, long delay, long period) { return schedule(plugin, task, delay, Math.max(period, 0), true); }
    @Override public void runTaskTimerAsynchronously(Plugin plugin, Consumer<? super BukkitTask> task, long delay, long period) { schedule(plugin, task, delay, Math.max(period, 0), true); }

    /** BukkitRunnable goes through its own methods; these overloads only exist to reject direct use, as Bukkit does. */
    protected Object dispatch(String method, Object[] arguments) { throw new UnsupportedOperationException("Use BukkitRunnable#" + method + "(Plugin)"); }

    @Override public <T> java.util.concurrent.Future<T> callSyncMethod(Plugin plugin, Callable<T> work) {
        FutureTask<T> task = new FutureTask<>(work);
        schedule(plugin, task, 0, -1, false);
        return task;
    }
    @Override public void cancelTask(int id) {
        Task task;
        synchronized (this) { task = tasks.get(id); }
        if (task != null) task.cancel();
    }
    @Override public void cancelTasks(Plugin plugin) {
        List<Task> owned;
        synchronized (this) { owned = tasks.values().stream().filter(task -> task.owner == plugin).toList(); }
        owned.forEach(Task::cancel);
    }
    @Override public synchronized boolean isCurrentlyRunning(int id) { return running == id || workers.containsKey(id); }
    @Override public synchronized boolean isQueued(int id) { return tasks.containsKey(id); }
    @Override public synchronized List<BukkitWorker> getActiveWorkers() { return List.copyOf(workers.values()); }
    @Override public synchronized List<BukkitTask> getPendingTasks() { return new ArrayList<>(tasks.values()); }
    @Override public java.util.concurrent.Executor getMainThreadExecutor(Plugin plugin) { return work -> schedule(plugin, work, 0, -1, false); }

    void close() {
        pool.shutdown();
        try { if (!pool.awaitTermination(2, TimeUnit.SECONDS)) pool.shutdownNow(); }
        catch (InterruptedException interrupted) { pool.shutdownNow(); Thread.currentThread().interrupt(); }
    }

    private record Worker(int getTaskId, Plugin getOwner, Thread getThread) implements BukkitWorker {}

    private final class Task implements BukkitTask {
        private final int id;
        private final Plugin owner;
        private final Object work;
        private final long period;
        private final boolean async;
        private long due;
        private volatile boolean cancelled;
        Task(int id, Plugin owner, Object work, long due, long period, boolean async) { this.id = id; this.owner = owner; this.work = work; this.due = due; this.period = period; this.async = async; }

        void run() { bridge.context(owner, () -> { call(); return null; }); }
        @SuppressWarnings("unchecked")
        private void call() { if (work instanceof Runnable runnable) runnable.run(); else ((Consumer<BukkitTask>) work).accept(this); }
        void work() {
            Thread thread = Thread.currentThread();
            synchronized (BridgeScheduler.this) { if (cancelled) return; workers.put(id, new Worker(id, owner, thread)); }
            try { thread.setContextClassLoader(owner.getClass().getClassLoader()); call(); }
            catch (Throwable failure) { report(this, failure); }
            finally {
                thread.setContextClassLoader(BridgeScheduler.class.getClassLoader());
                synchronized (BridgeScheduler.this) { workers.remove(id); }
            }
        }
        @Override public int getTaskId() { return id; }
        @Override public Plugin getOwner() { return owner; }
        @Override public boolean isSync() { return !async; }
        @Override public boolean isCancelled() { return cancelled; }
        @Override public void cancel() {
            synchronized (BridgeScheduler.this) { cancelled = true; tasks.remove(id); }
            if (work instanceof FutureTask<?> future) future.cancel(false);
        }
    }
}
