package fun.askit.openrig.core;

import android.app.Activity;
import android.content.ActivityNotFoundException;
import android.content.Context;
import android.content.Intent;
import android.net.Uri;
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

    /** Opens {@code url} in the browser ({@code ACTION_VIEW}). */
    public static void openUrl(final Context c, final String url) {
        MAIN.post(() -> {
            Intent i = new Intent(Intent.ACTION_VIEW, Uri.parse(url));
            // Scheme and host only: a query can carry keys.
            Uri u = i.getData();
            start(c, i, "open " + (u != null ? u.getScheme() + "://" + u.getHost() : "a link"));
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
