package fun.askit.openrig.midi;

import android.app.Notification;
import android.app.NotificationChannel;
import android.app.NotificationManager;
import android.app.PendingIntent;
import android.app.Service;
import android.content.Context;
import android.content.Intent;
import android.content.pm.ServiceInfo;
import android.os.Build;
import android.os.IBinder;

/**
 * Keeps the app's process (and with it {@link OpenRigBlePeripheral}'s Bluetooth link) alive while
 * the app is in the background, with a small ongoing notification. Tapping it opens the app; its
 * Stop action ends the link. Removing the app from the recent apps ends it too.
 *
 * <p>The app's manifest declares it (only apps that want this):
 * <pre>
 * &lt;uses-permission android:name="android.permission.FOREGROUND_SERVICE" /&gt;
 * &lt;uses-permission android:name="android.permission.FOREGROUND_SERVICE_CONNECTED_DEVICE" /&gt;
 * &lt;service android:name="fun.askit.openrig.midi.OpenRigBleService"
 *     android:exported="false" android:foregroundServiceType="connectedDevice" /&gt;
 * </pre>
 * Without the declaration {@link #start} does nothing and the link lasts while the app is shown.
 */
public final class OpenRigBleService extends Service {
    private static final String CHANNEL = "openrig-ble-midi";
    private static final String ACTION_STOP = "fun.askit.openrig.midi.STOP_BLE";
    private static final int ID = 0x0B1E;

    static void start(Context ctx) {
        try {
            Intent i = new Intent(ctx, OpenRigBleService.class);
            if (ctx.getPackageManager().queryIntentServices(i, 0).isEmpty()) return;
            if (Build.VERSION.SDK_INT >= 26) ctx.startForegroundService(i);
            else ctx.startService(i);
        } catch (Exception ignored) {
            // Not declared, or Android refused a background start: the link lasts while the app is shown.
        }
    }

    static void stop(Context ctx) {
        try {
            ctx.stopService(new Intent(ctx, OpenRigBleService.class));
        } catch (Exception ignored) {
        }
    }

    @Override
    public int onStartCommand(Intent intent, int flags, int startId) {
        if (intent != null && ACTION_STOP.equals(intent.getAction())) {
            OpenRigBlePeripheral.stop();
            stopSelf();
            return START_NOT_STICKY;
        }
        Notification n = notification();
        try {
            if (Build.VERSION.SDK_INT >= 29) {
                startForeground(ID, n, ServiceInfo.FOREGROUND_SERVICE_TYPE_CONNECTED_DEVICE);
            } else {
                startForeground(ID, n);
            }
        } catch (Exception e) {
            stopSelf();
        }
        return START_NOT_STICKY;
    }

    private Notification notification() {
        CharSequence label = getApplicationInfo().loadLabel(getPackageManager());
        Notification.Builder b;
        if (Build.VERSION.SDK_INT >= 26) {
            NotificationManager nm = (NotificationManager) getSystemService(NOTIFICATION_SERVICE);
            if (nm.getNotificationChannel(CHANNEL) == null) {
                NotificationChannel ch = new NotificationChannel(CHANNEL, "Bluetooth MIDI link", NotificationManager.IMPORTANCE_LOW);
                ch.setShowBadge(false);
                nm.createNotificationChannel(ch);
            }
            b = new Notification.Builder(this, CHANNEL);
        } else {
            b = new Notification.Builder(this);
        }
        int pi = Build.VERSION.SDK_INT >= 23 ? PendingIntent.FLAG_IMMUTABLE : 0;
        Intent open = getPackageManager().getLaunchIntentForPackage(getPackageName());
        if (open != null) {
            open.setFlags(Intent.FLAG_ACTIVITY_NEW_TASK | Intent.FLAG_ACTIVITY_RESET_TASK_IF_NEEDED);
            b.setContentIntent(PendingIntent.getActivity(this, 0, open, pi));
        }
        PendingIntent stop = PendingIntent.getService(this, 1, new Intent(this, OpenRigBleService.class).setAction(ACTION_STOP), pi);
        b.setSmallIcon(android.R.drawable.stat_sys_data_bluetooth)
                .setContentTitle(label + " is on Bluetooth")
                .setContentText("Hosts stay connected while it's in the background")
                .setOngoing(true)
                .setShowWhen(false)
                .addAction(new Notification.Action.Builder(null, "Stop", stop).build());
        return b.build();
    }

    @Override
    public void onTaskRemoved(Intent rootIntent) {
        OpenRigBlePeripheral.stop();
        stopSelf();
    }

    @Override
    public IBinder onBind(Intent intent) {
        return null;
    }
}
