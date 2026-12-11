package fun.askit.openrig.core;

import android.app.Activity;
import android.content.Context;
import android.content.pm.ActivityInfo;
import android.os.Build;
import android.os.VibrationEffect;
import android.os.Vibrator;
import android.view.DisplayCutout;
import android.view.View;
import android.view.WindowInsets;
import android.view.WindowInsetsController;
import android.view.WindowManager;

/**
 * The window extras an app can ask for through openrig-core ({@code platform::window},
 * {@code platform::haptic}): screen orientation, immersive mode, keep-screen-on, haptics. Nothing
 * changes until the app calls them. Also reports the window's insets (visible system bars, the
 * display cutout, the soft keyboard) to core, which keeps the UI inside them.
 */
public final class OpenRigWindow {
    /** Registered by Rust; called only once {@link #nativesReady} said so. */
    static native void nativeInsets(int left, int top, int right, int bottom);

    private static volatile boolean nativesReady;
    private static volatile int[] last;
    private static Vibrator vibrator;

    private OpenRigWindow() {
    }

    /** Rust registered {@link #nativeInsets}: hand it what's known already. */
    static void nativesReady() {
        nativesReady = true;
        int[] i = last;
        if (i != null) nativeInsets(i[0], i[1], i[2], i[3]);
    }

    /** OpenRigActivity.onCreate: follow the window's insets (Android's default handling stays). */
    static void watchInsets(Activity a) {
        View decor = a.getWindow().getDecorView();
        decor.setOnApplyWindowInsetsListener((v, wi) -> {
            report(wi);
            return v.onApplyWindowInsets(wi);
        });
    }

    private static void report(WindowInsets wi) {
        int l, t, r, b;
        if (Build.VERSION.SDK_INT >= 30) {
            android.graphics.Insets i = wi.getInsets(WindowInsets.Type.systemBars() | WindowInsets.Type.displayCutout());
            android.graphics.Insets ime = wi.getInsets(WindowInsets.Type.ime());
            l = i.left;
            t = i.top;
            r = i.right;
            b = Math.max(i.bottom, ime.bottom);
        } else {
            l = wi.getSystemWindowInsetLeft();
            t = wi.getSystemWindowInsetTop();
            r = wi.getSystemWindowInsetRight();
            b = wi.getSystemWindowInsetBottom();
            if (Build.VERSION.SDK_INT >= 28) {
                DisplayCutout c = wi.getDisplayCutout();
                if (c != null) {
                    l = Math.max(l, c.getSafeInsetLeft());
                    t = Math.max(t, c.getSafeInsetTop());
                    r = Math.max(r, c.getSafeInsetRight());
                    b = Math.max(b, c.getSafeInsetBottom());
                }
            }
        }
        int[] now = {l, t, r, b};
        int[] was = last;
        if (was != null && was[0] == l && was[1] == t && was[2] == r && was[3] == b) return;
        last = now;
        if (nativesReady) nativeInsets(l, t, r, b);
    }

    /** 0 any (the user's rotation setting), 1 landscape, 2 portrait (either way up). */
    static void setOrientation(final Activity a, final int which) {
        a.runOnUiThread(() -> {
            int o = which == 1 ? ActivityInfo.SCREEN_ORIENTATION_SENSOR_LANDSCAPE
                    : which == 2 ? ActivityInfo.SCREEN_ORIENTATION_SENSOR_PORTRAIT
                    : ActivityInfo.SCREEN_ORIENTATION_UNSPECIFIED;
            if (a.getRequestedOrientation() != o) a.setRequestedOrientation(o);
        });
    }

    /** Hides the status and navigation bars; a swipe from the edge shows them for a moment. */
    @SuppressWarnings("deprecation")
    static void setImmersive(final Activity a, final boolean on) {
        a.runOnUiThread(() -> {
            View decor = a.getWindow().getDecorView();
            if (Build.VERSION.SDK_INT >= 30) {
                WindowInsetsController c = decor.getWindowInsetsController();
                if (c == null) return;
                if (on) {
                    c.setSystemBarsBehavior(WindowInsetsController.BEHAVIOR_SHOW_TRANSIENT_BARS_BY_SWIPE);
                    c.hide(WindowInsets.Type.systemBars());
                } else {
                    c.show(WindowInsets.Type.systemBars());
                }
            } else {
                decor.setSystemUiVisibility(on ? (View.SYSTEM_UI_FLAG_IMMERSIVE_STICKY | View.SYSTEM_UI_FLAG_FULLSCREEN
                        | View.SYSTEM_UI_FLAG_HIDE_NAVIGATION | View.SYSTEM_UI_FLAG_LAYOUT_STABLE) : View.SYSTEM_UI_FLAG_LAYOUT_STABLE);
            }
        });
    }

    static void setKeepScreenOn(final Activity a, final boolean on) {
        a.runOnUiThread(() -> {
            if (on) a.getWindow().addFlags(WindowManager.LayoutParams.FLAG_KEEP_SCREEN_ON);
            else a.getWindow().clearFlags(WindowManager.LayoutParams.FLAG_KEEP_SCREEN_ON);
        });
    }

    /** A light tick (0) or a firmer click (1). Any thread, never waits; needs VIBRATE. */
    @SuppressWarnings("deprecation")
    static void haptic(Context c, int kind) {
        try {
            if (vibrator == null) vibrator = (Vibrator) c.getApplicationContext().getSystemService(Context.VIBRATOR_SERVICE);
            if (vibrator == null || !vibrator.hasVibrator()) return;
            if (Build.VERSION.SDK_INT >= 29) {
                vibrator.vibrate(VibrationEffect.createPredefined(kind == 0 ? VibrationEffect.EFFECT_TICK : VibrationEffect.EFFECT_CLICK));
            } else {
                vibrator.vibrate(VibrationEffect.createOneShot(kind == 0 ? 8 : 18, VibrationEffect.DEFAULT_AMPLITUDE));
            }
        } catch (Exception ignored) {
            // No VIBRATE permission or no motor: haptics are a nicety.
        }
    }
}
