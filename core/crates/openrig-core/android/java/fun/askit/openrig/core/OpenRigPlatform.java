package fun.askit.openrig.core;

import android.app.Activity;
import android.content.ActivityNotFoundException;
import android.content.Context;
import android.content.Intent;
import android.content.IntentFilter;
import android.net.Uri;
import android.os.BatteryManager;
import android.os.Handler;
import android.os.Looper;
import android.util.Log;

/**
 * Small OS services for {@code openrig_core::platform} on Android. Anything that starts an
 * activity is posted to Android's main thread, so the Rust caller (often the UI thread) never
 * waits on the system.
 */
public final class OpenRigPlatform {
    private static final String TAG = "OpenRig";
    private static final Handler MAIN = new Handler(Looper.getMainLooper());

    private OpenRigPlatform() {}

    /** The app's cache folder ({@code Context.getCacheDir()}). */
    public static String cacheDir(Context c) {
        return c.getCacheDir().getAbsolutePath();
    }

    /**
     * Device battery percentage and charging flag packed as {@code (charging ? 0x100 : 0) | pct},
     * or {@code -1} if this device has no battery. Needs no permissions.
     */
    public static int batteryStatus(Context c) {
        try {
            Intent i = c.registerReceiver(null, new IntentFilter(Intent.ACTION_BATTERY_CHANGED));
            if (i == null) return -1;
            if (!i.getBooleanExtra(BatteryManager.EXTRA_PRESENT, true)) return -1;
            int level = i.getIntExtra(BatteryManager.EXTRA_LEVEL, -1);
            int scale = i.getIntExtra(BatteryManager.EXTRA_SCALE, 100);
            if (level < 0 || scale <= 0) return -1;
            int pct = Math.max(0, Math.min(100, (level * 100) / scale));
            int status = i.getIntExtra(BatteryManager.EXTRA_STATUS, -1);
            boolean charging = status == BatteryManager.BATTERY_STATUS_CHARGING
                    || status == BatteryManager.BATTERY_STATUS_FULL;
            return (charging ? 0x100 : 0) | pct;
        } catch (Throwable ignored) {
            return -1;
        }
    }

    /** Opens {@code url} in the browser ({@code ACTION_VIEW}). */
    public static void openUrl(final Context c, final String url) {
        MAIN.post(() -> {
            Intent i = new Intent(Intent.ACTION_VIEW, Uri.parse(url));
            // Scheme and host only: a query can carry keys.
            Uri u = i.getData();
            start(c, i, "open " + (u != null ? u.getScheme() + "://" + u.getHost() : "a link"));
        });
    }

    /**
     * Shows Android's runtime permission prompt on the UI thread (safe from any native thread).
     * Returns {@code false} when {@code c} isn't an {@link Activity}.
     */
    public static boolean requestPermissions(final Context c, final String[] permissions, final int requestCode) {
        if (!(c instanceof Activity)) return false;
        final Activity a = (Activity) c;
        a.runOnUiThread(() -> {
            try {
                a.requestPermissions(permissions, requestCode);
            } catch (Throwable e) {
                Log.w(TAG, "requestPermissions: " + e);
            }
        });
        return true;
    }

    /** Opens Android's App Info / Permissions screen for this package on the main thread. */
    public static void openAppSettings(final Context c) {
        MAIN.post(() -> {
            Intent i = new Intent(
                    android.provider.Settings.ACTION_APPLICATION_DETAILS_SETTINGS,
                    Uri.fromParts("package", c.getPackageName(), null));
            start(c, i, "open app settings");
        });
    }

    /** Starts {@code i} from {@code c} (a new task when {@code c} isn't an activity); false if nothing handles it. */
    static boolean start(Context c, Intent i, String what) {
        if (!(c instanceof Activity)) i.addFlags(Intent.FLAG_ACTIVITY_NEW_TASK);
        try {
            c.startActivity(i);
            return true;
        } catch (ActivityNotFoundException | SecurityException e) {
            Log.w(TAG, what + ": " + e);
            return false;
        }
    }
}
