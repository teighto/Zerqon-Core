package org.bukkit.craftbukkit.help;

import java.util.ArrayList;
import java.util.Collection;
import java.util.HashMap;
import java.util.List;
import java.util.Map;
import java.util.TreeMap;
import org.bukkit.help.HelpMap;
import org.bukkit.help.HelpTopic;
import org.bukkit.help.HelpTopicFactory;

/** Topics that plugins add. The server's own /help lists commands itself. */
public final class SimpleHelpMap implements HelpMap {
    private final Map<String, HelpTopic> topics = new TreeMap<>();
    private final Map<Class<?>, HelpTopicFactory<?>> factories = new HashMap<>();
    @Override public synchronized HelpTopic getHelpTopic(String name) { return topics.get(name); }
    @Override public synchronized Collection<HelpTopic> getHelpTopics() { return new ArrayList<>(topics.values()); }
    @Override public synchronized void addTopic(HelpTopic topic) { topics.putIfAbsent(topic.getName(), topic); }
    @Override public synchronized void clear() { topics.clear(); }
    @Override public synchronized void registerHelpTopicFactory(Class<?> type, HelpTopicFactory<?> factory) { factories.put(type, factory); }
    @Override public List<String> getIgnoredPlugins() { return List.of(); }
}
