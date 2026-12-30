package io.github.teighto.zerqon.paper;

import io.papermc.paper.threadedregions.scheduler.AsyncScheduler;
import io.papermc.paper.threadedregions.scheduler.EntityScheduler;
import io.papermc.paper.threadedregions.scheduler.GlobalRegionScheduler;
import io.papermc.paper.threadedregions.scheduler.RegionScheduler;
import io.papermc.paper.threadedregions.scheduler.ScheduledTask;
import java.util.Collections;
import java.util.IdentityHashMap;
import java.util.LinkedHashSet;
import java.util.List;
import java.util.Objects;
import java.util.Set;
import java.util.concurrent.Future;
import java.util.concurrent.ScheduledThreadPoolExecutor;
import java.util.concurrent.TimeUnit;
import java.util.function.Consumer;
import java.util.logging.Level;
import org.bukkit.World;
import org.bukkit.entity.Entity;
import org.bukkit.plugin.Plugin;

/** Paper's single synchronous execution domain and a bounded, isolated async pool. */
public final class PaperSchedulers implements GlobalRegionScheduler, RegionScheduler, AutoCloseable {
    private final PaperBridge bridge;
    private final Set<Task> tasks = new LinkedHashSet<>();
    private final Set<Plugin> enabled = Collections.newSetFromMap(new IdentityHashMap<>());
    private final ScheduledThreadPoolExecutor pool = new ScheduledThreadPoolExecutor(2,
            Thread.ofPlatform().name("zerqon-paper-async-", 1).daemon(true)
                    .inheritInheritableThreadLocals(false).factory());
    private long tick;

    PaperSchedulers(PaperBridge bridge) {
        this.bridge = bridge;
        pool.setRemoveOnCancelPolicy(true);
        pool.setExecuteExistingDelayedTasksAfterShutdownPolicy(false);
    }

    java.util.concurrent.Executor background() { return pool; }

    void enable(Plugin owner) {
        bridge.checkThread();
        synchronized (tasks) { enabled.add(owner); }
    }

    void retire(Plugin owner) {
        bridge.checkThread();
        synchronized (tasks) {
            enabled.remove(owner);
            for (Task task : List.copyOf(tasks)) {
                if (task.owner != owner) continue;
                task.cancel();
                if (task.async && tasks.contains(task)) task.future.cancel(true);
            }
        }
    }

    void beginTick(long current) {
        synchronized (tasks) {
            if (current <= tick) throw new IllegalArgumentException("Ticks must increase");
            tick = current;
        }
    }

    void runDue() {
        List<Task> ready;
        synchronized (tasks) {
            if (tasks.isEmpty()) return;
            ready = tasks.stream().filter(task -> !task.async && task.due <= tick).toList();
        }
        for (Task task : ready) task.run();
    }

    private Task submit(Plugin plugin, Consumer<ScheduledTask> action, long delay, long period, TimeUnit unit) {
        Objects.requireNonNull(action);
        if (delay < 0 || period < 0) throw new IllegalArgumentException("Invalid scheduling interval");
        Task task = new Task(plugin, action, period, unit != null);
        synchronized (tasks) {
            if (!enabled.contains(plugin)) throw new IllegalStateException("Cannot schedule an inactive plugin");
            if (tasks.size() >= 4096) throw new IllegalStateException("Pending Paper task limit is 4096");
            if (unit == null) {
                task.due = Math.addExact(tick, Math.max(delay, 1));
            } else {
                task.future = period == 0 ? pool.schedule(task, delay, unit)
                        : pool.scheduleAtFixedRate(task, delay, period, unit);
            }
            tasks.add(task);
        }
        return task;
    }

    private static long positive(long ticks) {
        if (ticks <= 0) throw new IllegalArgumentException("Delay and period must be positive");
        return ticks;
    }

    @Override public void execute(Plugin plugin, Runnable action) {
        Objects.requireNonNull(action);
        run(plugin, t -> action.run());
    }
    @Override public ScheduledTask run(Plugin plugin, Consumer<ScheduledTask> action) {
        return submit(plugin, action, 1, 0, null);
    }
    @Override public ScheduledTask runDelayed(Plugin plugin, Consumer<ScheduledTask> action, long delay) {
        return submit(plugin, action, positive(delay), 0, null);
    }
    @Override public ScheduledTask runAtFixedRate(Plugin plugin, Consumer<ScheduledTask> action, long delay, long period) {
        return submit(plugin, action, positive(delay), positive(period), null);
    }
    @Override public void cancelTasks(Plugin plugin) { cancel(plugin, false); }

    // On the non-Folia host all simulated columns are owned by the host thread.
    @Override public void execute(Plugin plugin, World world, int x, int z, Runnable action) {
        Objects.requireNonNull(world);
        execute(plugin, action);
    }
    @Override public ScheduledTask run(Plugin plugin, World world, int x, int z, Consumer<ScheduledTask> action) {
        Objects.requireNonNull(world);
        return run(plugin, action);
    }
    @Override public ScheduledTask runDelayed(Plugin plugin, World world, int x, int z,
                                               Consumer<ScheduledTask> action, long delay) {
        Objects.requireNonNull(world);
        return runDelayed(plugin, action, delay);
    }
    @Override public ScheduledTask runAtFixedRate(Plugin plugin, World world, int x, int z,
                                                   Consumer<ScheduledTask> action, long delay, long period) {
        Objects.requireNonNull(world);
        return runAtFixedRate(plugin, action, delay, period);
    }

    final AsyncScheduler async = new AsyncScheduler() {
        @Override public ScheduledTask runNow(Plugin plugin, Consumer<ScheduledTask> action) {
            return submit(plugin, action, 0, 0, TimeUnit.MILLISECONDS);
        }
        @Override public ScheduledTask runDelayed(Plugin plugin, Consumer<ScheduledTask> action, long delay, TimeUnit unit) {
            return submit(plugin, action, positive(delay), 0, Objects.requireNonNull(unit));
        }
        @Override public ScheduledTask runAtFixedRate(Plugin plugin, Consumer<ScheduledTask> action, long delay, long period, TimeUnit unit) {
            return submit(plugin, action, delay, positive(period), Objects.requireNonNull(unit));
        }
        @Override public void cancelTasks(Plugin plugin) { cancel(plugin, true); }
    };

    /** Tasks that follow an entity. They stop, and call the other action, once the entity is gone. */
    EntityScheduler entity(Entity entity) {
        return new EntityScheduler() {
            private Consumer<ScheduledTask> guard(Consumer<ScheduledTask> action, Runnable retired) {
                Objects.requireNonNull(action);
                return task -> {
                    if (entity.isValid()) { action.accept(task); return; }
                    task.cancel();
                    if (retired != null) retired.run();
                };
            }
            @Override public boolean execute(Plugin plugin, Runnable run, Runnable retired, long delay) { return runDelayed(plugin, task -> run.run(), retired, Math.max(1, delay)) != null; }
            @Override public ScheduledTask run(Plugin plugin, Consumer<ScheduledTask> action, Runnable retired) { return runDelayed(plugin, action, retired, 1); }
            @Override public ScheduledTask runDelayed(Plugin plugin, Consumer<ScheduledTask> action, Runnable retired, long delay) { return submit(plugin, guard(action, retired), positive(delay), 0, null); }
            @Override public ScheduledTask runAtFixedRate(Plugin plugin, Consumer<ScheduledTask> action, Runnable retired, long delay, long period) { return submit(plugin, guard(action, retired), positive(delay), positive(period), null); }
        };
    }

    private void cancel(Plugin plugin, boolean async) {
        Objects.requireNonNull(plugin);
        synchronized (tasks) {
            for (Task task : List.copyOf(tasks)) {
                if (task.owner == plugin && task.async == async) task.cancel();
            }
        }
    }

    private final class Task implements ScheduledTask, Runnable {
        private final Plugin owner;
        private final Consumer<ScheduledTask> action;
        private final long period;
        private final boolean async;
        private long due;
        private Future<?> future;
        private volatile ExecutionState state = ExecutionState.IDLE;

        Task(Plugin owner, Consumer<ScheduledTask> action, long period, boolean async) {
            this.owner = owner;
            this.action = action;
            this.period = period;
            this.async = async;
        }
        @Override public Plugin getOwningPlugin() { return owner; }
        @Override public boolean isRepeatingTask() { return period > 0; }
        @Override public ExecutionState getExecutionState() { return state; }
        @Override public CancelledState cancel() {
            synchronized (tasks) {
                switch (state) {
                    case CANCELLED: return CancelledState.CANCELLED_ALREADY;
                    case FINISHED: return CancelledState.ALREADY_EXECUTED;
                    case CANCELLED_RUNNING: return CancelledState.NEXT_RUNS_CANCELLED_ALREADY;
                    case RUNNING:
                        if (!isRepeatingTask()) return CancelledState.RUNNING;
                        state = ExecutionState.CANCELLED_RUNNING;
                        if (future != null) future.cancel(false);
                        return CancelledState.NEXT_RUNS_CANCELLED;
                    case IDLE:
                        state = ExecutionState.CANCELLED;
                        tasks.remove(this);
                        if (future != null) future.cancel(false);
                        return CancelledState.CANCELLED_BY_CALLER;
                    default: throw new IllegalStateException("Unknown task state");
                }
            }
        }
        @Override public void run() {
            synchronized (tasks) {
                if (state != ExecutionState.IDLE) return;
                state = ExecutionState.RUNNING;
            }
            boolean success = false;
            try {
                if (async) {
                    // Never bind the host's native RPC context on a pool thread.
                    Thread thread = Thread.currentThread();
                    try {
                        thread.setContextClassLoader(owner.getClass().getClassLoader());
                        action.accept(this);
                    } finally { thread.setContextClassLoader(PaperSchedulers.class.getClassLoader()); }
                } else {
                    bridge.context(owner, () -> { action.accept(this); return null; });
                    if (isRepeatingTask()) due = Math.addExact(tick, period);
                }
                success = true;
            } catch (RuntimeException | LinkageError | AssertionError failure) {
                owner.getLogger().log(Level.SEVERE, "Paper task failed", failure);
            } finally {
                synchronized (tasks) {
                    if (!success || state == ExecutionState.CANCELLED_RUNNING) {
                        state = ExecutionState.CANCELLED;
                        if (future != null) future.cancel(false);
                    } else {
                        state = isRepeatingTask() ? ExecutionState.IDLE : ExecutionState.FINISHED;
                    }
                    if (state != ExecutionState.IDLE) tasks.remove(this);
                }
            }
        }
    }

    @Override public void close() {
        pool.shutdownNow();
        try {
            if (!pool.awaitTermination(2, TimeUnit.SECONDS)) throw new IllegalStateException("Paper async tasks failed to stop");
        } catch (InterruptedException interrupted) {
            Thread.currentThread().interrupt();
            throw new IllegalStateException("Interrupted waiting for Paper tasks", interrupted);
        }
    }
}
