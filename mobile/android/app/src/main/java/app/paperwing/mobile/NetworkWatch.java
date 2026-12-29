package app.paperwing.mobile;

import android.app.DownloadManager;
import android.content.Context;
import android.net.ConnectivityManager;
import android.net.Network;
import android.net.NetworkCapabilities;
import android.os.Build;
import android.os.Handler;

import static android.net.NetworkCapabilities.*;

/** Foreground-only observation of Android's default network. No probes or network requests. */
final class NetworkWatch extends ConnectivityManager.NetworkCallback {
    private final Context app;
    private final ConnectivityManager manager;
    private final Home home;
    private Network current;
    private Core.Connection last;
    private boolean listening;

    NetworkWatch(MainActivity activity, Handler main, Home home) {
        app = activity.getApplicationContext();
        manager = app.getSystemService(ConnectivityManager.class);
        this.home = home;
        try {
            manager.registerDefaultNetworkCallback(this, main);
            listening = true;
            // No availability callback is sent if the device is already offline.
            current = manager.getActiveNetwork();
            report(current == null ? Core.Connection.OFFLINE : status(manager.getNetworkCapabilities(current)));
        } catch (RuntimeException unavailable) {
            report(Core.Connection.UNKNOWN);
        }
    }

    @Override public void onCapabilitiesChanged(Network network, NetworkCapabilities caps) {
        if (!listening) return;
        current = network;
        report(status(caps));
    }

    @Override public void onLost(Network network) {
        if (!listening || !network.equals(current)) return;
        current = null;
        report(Core.Connection.OFFLINE);
    }

    private Core.Connection status(NetworkCapabilities caps) {
        if (caps == null) return Core.Connection.UNKNOWN;
        boolean cellular = caps.hasTransport(TRANSPORT_CELLULAR);
        boolean roaming = cellular && Build.VERSION.SDK_INT >= 28
                && !caps.hasCapability(NET_CAPABILITY_NOT_ROAMING);
        boolean metered = cellular && !caps.hasCapability(NET_CAPABILITY_NOT_METERED)
                && !(Build.VERSION.SDK_INT >= 30
                && caps.hasCapability(NET_CAPABILITY_TEMPORARILY_NOT_METERED));
        return Core.connection(caps.hasCapability(NET_CAPABILITY_INTERNET),
                caps.hasCapability(NET_CAPABILITY_CAPTIVE_PORTAL),
                caps.hasCapability(NET_CAPABILITY_VALIDATED), roaming, metered);
    }

    private void report(Core.Connection connection) {
        if (last == connection) return;
        last = connection;
        Long limit = null;
        if (connection == Core.Connection.CELLULAR) {
            try {
                limit = DownloadManager.getMaxBytesOverMobile(app);
            } catch (RuntimeException ignored) {
                // Still honor the provider's explicit PAUSED_QUEUED_FOR_WIFI reason.
            }
        }
        home.networkChanged(connection, limit == null ? -1 : limit);
    }

    void stop() {
        if (!listening) return;
        listening = false;
        try {
            manager.unregisterNetworkCallback(this);
        } catch (RuntimeException ignored) {
            // A restarting system service may already have dropped the registration.
        }
    }
}
