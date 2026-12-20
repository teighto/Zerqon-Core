package local.zerqon;

import java.util.Collections;
import net.lenni0451.lambdaevents.EventHandler;
import net.raphimc.viaproxy.ViaProxy;
import net.raphimc.viaproxy.plugins.ViaProxyPlugin;
import net.raphimc.viaproxy.plugins.events.ConnectEvent;
import net.raphimc.viaproxy.proxy.packethandler.CompressionPacketHandler;
import net.raphimc.viaproxy.proxy.packethandler.ConfigurationPacketHandler;
import net.raphimc.viaproxy.proxy.packethandler.LoginPacketHandler;

/** Optional for the SHA-256 pinned ViaProxy 3.5.1 loopback adapter only. */
public final class LoginOrder extends ViaProxyPlugin {
    @Override
    public void onEnable() {
        ViaProxy.EVENT_MANAGER.register(this);
    }

    @Override
    public void onDisable() {
        ViaProxy.EVENT_MANAGER.unregister(this);
    }

    @EventHandler
    public void onConnect(ConnectEvent event) {
        var connection = event.getProxyConnection();
        if (connection.getClientVersion().getVersion() != 774) return;
        var handlers = connection.getPacketHandlers();
        int compression = handlers.indexOf(connection.getPacketHandler(CompressionPacketHandler.class));
        int login = handlers.indexOf(connection.getPacketHandler(LoginPacketHandler.class));
        int config = handlers.indexOf(connection.getPacketHandler(ConfigurationPacketHandler.class));
        if (compression < 0 || login != compression + 1 || config <= login) {
            throw new IllegalStateException("Unexpected ViaProxy login handler sequence");
        }
        // Establish the login read pause before compression schedules its own
        // asynchronous write. Both native handlers still receive every packet.
        Collections.swap(handlers, login, compression);
    }
}
