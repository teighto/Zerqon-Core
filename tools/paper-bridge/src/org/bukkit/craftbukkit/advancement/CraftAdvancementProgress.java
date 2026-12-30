package org.bukkit.craftbukkit.advancement;

import java.util.Collection;
import java.util.Date;
import java.util.LinkedHashSet;
import java.util.List;
import java.util.Map;
import java.util.Set;
import org.bukkit.advancement.Advancement;
import org.bukkit.advancement.AdvancementProgress;
import org.bukkit.craftbukkit.entity.PlayerJournal;

/** How far a player is with one advancement. */
public final class CraftAdvancementProgress implements AdvancementProgress {
    private final PlayerJournal journal;
    private final CraftAdvancement advancement;

    public CraftAdvancementProgress(PlayerJournal journal, CraftAdvancement advancement) { this.journal = journal; this.advancement = advancement; }
    private Map<String, Long> reached() { return journal.reached(advancement.getKey().toString()); }
    private boolean change(String criterion, boolean grant) {
        if (!advancement.getCriteria().contains(criterion) || reached().containsKey(criterion) == grant) return false;
        journal.criterion(advancement.getKey().toString(), criterion, grant);
        return true;
    }

    @Override public Advancement getAdvancement() { return advancement; }
    @Override public boolean isDone() { return advancement.done(reached().keySet()); }
    @Override public boolean awardCriteria(String criterion) { return change(criterion, true); }
    @Override public boolean revokeCriteria(String criterion) { return change(criterion, false); }
    @Override public Date getDateAwarded(String criterion) { Long time = reached().get(criterion); return time == null ? null : new Date(time); }
    @Override public Collection<String> getRemainingCriteria() {
        Set<String> left = new LinkedHashSet<>(advancement.getCriteria());
        left.removeAll(reached().keySet());
        return left;
    }
    @Override public Collection<String> getAwardedCriteria() { return List.copyOf(reached().keySet()); }
}
