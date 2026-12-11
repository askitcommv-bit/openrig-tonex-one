package fun.askit.openrig.core;

import android.app.Activity;
import android.content.Context;
import android.content.Intent;
import android.net.Uri;
import android.util.Log;

import java.io.File;
import java.util.ArrayList;
import java.util.HashSet;
import java.util.List;

/**
 * Sharing out (Android's share sheet) and files shared or opened with the app from elsewhere
 * ({@code ACTION_VIEW} / {@code ACTION_SEND} with a stream, if the app's manifest has an intent
 * filter for them: opt-in). Opened files are copied into the app's cache and handed to
 * openrig-core's {@code files::take_opened} through {@link #nativeOpened}.
 */
public final class OpenRigShare {
    static native void nativeOpened(String path, String error);

    private static final List<Uri> pending = new ArrayList<>();
    private static Context appContext;
    private static String dir;

    private OpenRigShare() {
    }

    /** OpenRigActivity.onCreate / onNewIntent. */
    @SuppressWarnings("deprecation")
    static void onIntent(Activity a, Intent intent) {
        if (intent == null) return;
        Uri uri = null;
        if (Intent.ACTION_VIEW.equals(intent.getAction())) {
            uri = intent.getData();
        } else if (Intent.ACTION_SEND.equals(intent.getAction())) {
            uri = intent.getParcelableExtra(Intent.EXTRA_STREAM);
        }
        if (uri == null) return;
        synchronized (OpenRigShare.class) {
            if (dir == null) {
                pending.add(uri);
                return;
            }
        }
        copy(a.getApplicationContext(), uri);
    }

    /** Rust: natives registered, copies go under {@code cacheDir}. Hands over what came first. */
    static void ready(Context c, String cacheDir) {
        List<Uri> todo;
        synchronized (OpenRigShare.class) {
            appContext = c.getApplicationContext();
            dir = cacheDir;
            todo = new ArrayList<>(pending);
            pending.clear();
        }
        for (Uri u : todo) copy(appContext, u);
    }

    private static void copy(final Context c, final Uri uri) {
        final String folder = dir + File.separator + "opened-" + System.currentTimeMillis();
        new Thread(() -> {
            try {
                nativeOpened(OpenRigFiles.copyToCache(c.getContentResolver(), uri, new File(folder), new HashSet<>()), null);
            } catch (Exception e) {
                Log.w("OpenRig", "opened file", e);
                nativeOpened(null, "Couldn't open the file: " + e.getMessage());
            }
        }, "openrig-opened").start();
    }

    /** Shares plain text through Android's share sheet ({@code subject} as its title). */
    static void shareText(final Activity a, final String subject, final String text) {
        a.runOnUiThread(() -> {
            Intent i = new Intent(Intent.ACTION_SEND);
            i.setType("text/plain");
            i.putExtra(Intent.EXTRA_SUBJECT, subject);
            i.putExtra(Intent.EXTRA_TEXT, text);
            try {
                a.startActivity(Intent.createChooser(i, subject));
            } catch (Exception e) {
                Log.w("OpenRig", "share", e);
            }
        });
    }
}
