package fun.askit.openrig.core;

import android.app.Activity;
import android.content.Intent;
import android.net.Uri;

import java.util.ArrayList;
import java.util.List;

/**
 * Links into the app for {@code openrig_core::platform::take_links}: an {@code ACTION_VIEW} whose
 * scheme is the app's package name ({@code fun.askit.openrig.tonexone://tone3000}), as a web page
 * sends to bring the app back (only if the manifest has that intent filter). Links that come
 * before Rust is ready wait here.
 */
public final class OpenRigLinks {
    static native void nativeLink(String uri);

    private static final List<String> pending = new ArrayList<>();
    private static boolean ready;

    private OpenRigLinks() {}

    /** Whether {@code intent} is a link into this app (and not a file to open). */
    static boolean isLink(Activity a, Intent intent) {
        if (intent == null || !Intent.ACTION_VIEW.equals(intent.getAction())) return false;
        Uri u = intent.getData();
        return u != null && u.getScheme() != null && u.getScheme().equalsIgnoreCase(a.getPackageName());
    }

    /** OpenRigActivity.onCreate / onNewIntent. */
    static void onIntent(Activity a, Intent intent) {
        if (!isLink(a, intent)) return;
        String uri = intent.getData().toString();
        synchronized (OpenRigLinks.class) {
            if (!ready) {
                pending.add(uri);
                return;
            }
        }
        nativeLink(uri);
    }

    /** Rust: {@link #nativeLink} is registered. Hands over what came first. */
    static void nativesReady() {
        List<String> todo;
        synchronized (OpenRigLinks.class) {
            ready = true;
            todo = new ArrayList<>(pending);
            pending.clear();
        }
        for (String u : todo) nativeLink(u);
    }
}
