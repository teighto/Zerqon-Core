package io.github.teighto.zerqon.api;

/** Events that a plugin receives only after it returns {@link Action.Subscribe} from {@link Event.Enable}. */
public enum Subscription { PLAYER_CHAT, BLOCK_BREAK, BLOCK_INTERACT, PLAYER_DEATH }
