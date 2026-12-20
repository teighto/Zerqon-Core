package io.github.teighto.zerqon.fixtures;

import io.github.teighto.zerqon.api.Action;
import io.github.teighto.zerqon.api.AnvilListener;
import io.github.teighto.zerqon.api.Event;
import io.github.teighto.zerqon.api.Plugin;
import java.util.List;

public final class AnvilPlugin implements Plugin, AnvilListener {
    @Override public List<Action> onEvent(Event event) { return List.of(); }

    @Override public long reviewAnvil(Offer offer) {
        if (offer.enchantments() == 99) return offer.take() ? offer.cost() : 7;
        if (offer.enchantments() != 100) return offer.cost();
        return offer.take() ? 0 : 42;
    }
}
