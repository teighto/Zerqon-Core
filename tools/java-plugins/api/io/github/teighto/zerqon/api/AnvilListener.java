package io.github.teighto.zerqon.api;

import java.util.UUID;

/** Optional extension for a Zerqon Plugin. Called on the host thread with a snapshot.
 * The server can discard a decision when the player, menu or inputs change.
 * Listeners must have no side effects and cannot make native queries here.
 */
@FunctionalInterface
public interface AnvilListener {
    record Offer(UUID player, String item, int enchantments, long cost, boolean creative, boolean take) {}

    /** Return zero to cancel, or the positive cost in levels.
     * Only a preview can change the price. A take must confirm the displayed offer.
     */
    long reviewAnvil(Offer offer) throws Exception;
}
