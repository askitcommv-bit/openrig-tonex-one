package fun.askit.adbkeeper;

import android.app.Notification;
import android.app.NotificationChannel;
import android.app.NotificationManager;
import android.app.Service;
import android.content.ContentResolver;
import android.content.Intent;
import android.os.Handler;
import android.os.IBinder;
import android.os.Looper;
import android.os.PowerManager;
import android.provider.Settings;
import java.io.File;
import java.io.FileWriter;
import java.lang.reflect.Method;
import java.text.SimpleDateFormat;
import java.util.Date;
import java.util.Locale;

/**
 * Restarts adbd whenever the system stops it, by switching wireless debugging off and on (and, if
 * that isn't enough, adb itself). adbd then listens again on service.adb.tcp.port, which survives.
 * Needs: adb shell pm grant fun.askit.adbkeeper android.permission.WRITE_SECURE_SETTINGS
 * Start:  adb shell am start-foreground-service -n fun.askit.adbkeeper/.Keeper
 * Log:    /sdcard/Android/data/fun.askit.adbkeeper/files/keeper.log
 */
public class Keeper extends Service {
    private static final long TICK_MS = 1000;
    private final Handler handler = new Handler(Looper.getMainLooper());
    private PowerManager.WakeLock wake;
    private String lastState = "";
    private long downSince = 0;
    private int kicks = 0;

    @Override public IBinder onBind(Intent intent) { return null; }

    @Override public int onStartCommand(Intent intent, int flags, int startId) {
        NotificationManager nm = getSystemService(NotificationManager.class);
        nm.createNotificationChannel(new NotificationChannel("keeper", "adb keeper", NotificationManager.IMPORTANCE_LOW));
        Notification n = new Notification.Builder(this, "keeper").setContentTitle("adb keeper")
                .setContentText("Keeps adb over Wi-Fi alive").setSmallIcon(android.R.drawable.stat_notify_sync).build();
        startForeground(1, n);
        if (wake == null) {
            wake = getSystemService(PowerManager.class).newWakeLock(PowerManager.PARTIAL_WAKE_LOCK, "adbkeeper:tick");
            wake.acquire();
            log("started, Wi-Fi BSSID " + bssid());
            handler.post(this::tick);
        }
        return START_STICKY;
    }

    private void tick() {
        try {
            String adbd = prop("init.svc.adbd");
            String state = "adbd=" + adbd + " usb=" + prop("sys.usb.config") + " tcp=" + prop("service.adb.tcp.port")
                    + " wifi_dbg=" + global("adb_wifi_enabled") + " adb=" + global("adb_enabled");
            if (!state.equals(lastState)) { log(state); lastState = state; }
            long now = System.currentTimeMillis();
            if ("running".equals(adbd)) {
                downSince = 0; kicks = 0;
            } else {
                if (downSince == 0) downSince = now;
                long down = now - downSince;
                if (kicks == 0 || (down > 4000L * kicks && kicks < 6)) kick();
            }
        } catch (Throwable t) {
            log("tick failed: " + t);
        }
        handler.postDelayed(this::tick, TICK_MS);
    }

    private void kick() {
        ContentResolver cr = getContentResolver();
        kicks++;
        if (kicks % 2 == 1) {
            log("adbd is down: switching wireless debugging off and on (kick " + kicks + ")");
            Settings.Global.putInt(cr, "adb_wifi_enabled", 0);
            handler.postDelayed(() -> Settings.Global.putInt(cr, "adb_wifi_enabled", 1), 300);
        } else {
            log("adbd still down: switching adb off and on (kick " + kicks + ")");
            Settings.Global.putInt(cr, "adb_enabled", 0);
            handler.postDelayed(() -> Settings.Global.putInt(cr, "adb_enabled", 1), 500);
        }
    }

    @SuppressWarnings("deprecation")
    private String bssid() {
        try {
            return getSystemService(android.net.wifi.WifiManager.class).getConnectionInfo().getBSSID();
        } catch (Exception e) {
            return "? (" + e + ")";
        }
    }

    private String global(String key) {
        return String.valueOf(Settings.Global.getInt(getContentResolver(), key, -1));
    }

    private static String prop(String key) {
        try {
            Class<?> c = Class.forName("android.os.SystemProperties");
            Method get = c.getMethod("get", String.class);
            return (String) get.invoke(null, key);
        } catch (Exception e) {
            return "?";
        }
    }

    private void log(String line) {
        try {
            File dir = getExternalFilesDir(null);
            try (FileWriter w = new FileWriter(new File(dir, "keeper.log"), true)) {
                w.write(new SimpleDateFormat("HH:mm:ss.SSS", Locale.ROOT).format(new Date()) + " " + line + "\n");
            }
        } catch (Exception ignored) {
        }
    }
}
