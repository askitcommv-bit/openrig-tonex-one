package fun.askit.openrig.core;

import android.app.Activity;
import android.app.NativeActivity;
import android.content.ActivityNotFoundException;
import android.content.ClipData;
import android.content.ContentResolver;
import android.content.Context;
import android.content.Intent;
import android.net.Uri;
import android.os.Build;
import android.os.Bundle;
import android.util.Log;
import android.view.KeyEvent;
import android.view.View;
import android.view.ViewGroup;
import android.widget.FrameLayout;
import android.window.OnBackInvokedDispatcher;

import java.io.File;
import java.util.ArrayList;
import java.util.HashSet;
import java.util.List;
import java.util.Set;

/**
 * The activity of an OpenRig app on Android: {@link NativeActivity} (the whole UI is Rust, eframe
 * on android-activity) plus the two things NativeActivity can't do, for {@code openrig-core}
 * ({@code src/android/}):
 *
 * <ul>
 *   <li><b>File dialogs.</b> NativeActivity has no way to get an activity result. Rust calls
 *       {@link #pick}; the Storage Access Framework's answer comes back in
 *       {@link #onActivityResult}, opened documents are copied into the app's cache under their
 *       own names (off the main thread), and Rust gets ordinary paths ({@link #nativeFileResult}).
 *   <li><b>Back.</b> The native side takes every key and swallows Back. This activity catches it
 *       first (before the IME stage, where native code would; and through
 *       {@code OnBackInvokedCallback} where the system routes Back that way) and hands it to Rust
 *       ({@link #nativeBack}), which closes a dialog or sends the app to the background. Back
 *       never finishes the activity: that would drop the app's device link.
 *   <li><b>App updates.</b> Android's installer answers through an intent to this activity
 *       ({@link #onNewIntent}, or {@link #onCreate} if it re-created it), handed to
 *       {@link OpenRigInstaller}; {@link #onResume} tells the updater the app is back in front
 *       (from the "Install unknown apps" screen, say).
 *   <li><b>Links and opened files.</b> A {@code VIEW} of the app's own scheme (its package name,
 *       e.g. a sign-in page's "Back to the app" link) goes to {@link OpenRigLinks}; any other
 *       {@code VIEW} / {@code SEND} is a file for {@link OpenRigShare}.
 * </ul>
 *
 * <p>Generic: nothing here knows any app. The manifest names this class as the activity (see
 * {@code openrig_core::android}).
 *
 * <p>The native content view is wrapped in {@link RootLayout}, the place for an IME bridge later
 * (a hidden input view feeding egui text events) without touching NativeActivity's own view.
 */
public class OpenRigActivity extends NativeActivity {
    private static final String TAG = "OpenRig";
    /** Our one request code for file dialogs. */
    static final int REQUEST_FILES = 0x4F52;
    static final int MODE_OPEN = 0;
    static final int MODE_SAVE = 1;
    /** {@link #nativeFileResult} codes. */
    static final int RESULT_PICKED = 0, RESULT_CANCELLED = 1, RESULT_FAILED = 2;

    /** Registered by Rust (RegisterNatives); call only once {@link #nativesReady} said so. */
    static native void nativeBack();
    static native void nativeFileResult(long id, int code, String[] items, String error);

    private static volatile boolean nativesReady;
    private static volatile boolean filesNativeReady;

    /** The file dialog that's up (static: one at a time, and it outlives a view rebuild). */
    private static long pendingId = -1;
    private static int pendingMode;
    private static String pendingDir;
    private static String pendingName;

    private RootLayout root;

    /** Called by Rust once the natives are registered. */
    static void nativesReady(boolean files) {
        filesNativeReady = files;
        nativesReady = true;
    }

    @Override
    protected void onCreate(Bundle savedInstanceState) {
        super.onCreate(savedInstanceState);
        wrapContentView();
        if (Build.VERSION.SDK_INT >= 33) {
            BackApi33.register(this);
        }
        OpenRigWindow.watchInsets(this);
        OpenRigInstaller.onIntent(this, getIntent());
        onViewIntent(getIntent());
    }

    @Override
    protected void onNewIntent(Intent intent) {
        super.onNewIntent(intent);
        setIntent(intent);
        OpenRigInstaller.onIntent(this, intent);
        onViewIntent(intent);
    }

    /** A link into the app ({@link OpenRigLinks}) or a file opened or shared with it ({@link OpenRigShare}). */
    private void onViewIntent(Intent intent) {
        if (OpenRigLinks.isLink(this, intent)) {
            OpenRigLinks.onIntent(this, intent);
        } else {
            OpenRigShare.onIntent(this, intent);
        }
    }

    @Override
    protected void onResume() {
        super.onResume();
        OpenRigInstaller.onResumed();
    }

    /**
     * Puts NativeActivity's content view inside {@link RootLayout}, which sees keys before the
     * native side does. Done in onCreate, before the view is attached, so NativeActivity's layout
     * listener (the content rectangle Rust reads) moves along with the view.
     */
    private void wrapContentView() {
        ViewGroup content = findViewById(android.R.id.content);
        if (content == null || content.getChildCount() != 1) {
            Log.w(TAG, "OpenRigActivity: unexpected content view; Back goes through onBackPressed only");
            return;
        }
        View nativeView = content.getChildAt(0);
        content.removeView(nativeView);
        root = new RootLayout(this);
        root.addView(nativeView, new FrameLayout.LayoutParams(ViewGroup.LayoutParams.MATCH_PARENT, ViewGroup.LayoutParams.MATCH_PARENT));
        content.addView(root, new FrameLayout.LayoutParams(ViewGroup.LayoutParams.MATCH_PARENT, ViewGroup.LayoutParams.MATCH_PARENT));
        nativeView.requestFocus();
    }

    /** Sees key events ahead of the native input queue (pre-IME stage) and takes Back. */
    static final class RootLayout extends FrameLayout {
        RootLayout(Context c) {
            super(c);
        }

        @Override
        public boolean dispatchKeyEventPreIme(KeyEvent event) {
            if (event.getKeyCode() == KeyEvent.KEYCODE_BACK) {
                if (event.getAction() == KeyEvent.ACTION_UP && !event.isCanceled()) {
                    onBack((Activity) getContext());
                }
                return true;
            }
            return super.dispatchKeyEventPreIme(event);
        }
    }

    /** Android 13+: Back as a callback, when the system routes it that way. */
    static final class BackApi33 {
        static void register(final OpenRigActivity a) {
            a.getOnBackInvokedDispatcher().registerOnBackInvokedCallback(OnBackInvokedDispatcher.PRIORITY_DEFAULT, () -> onBack(a));
        }
    }

    /** Older routing (Back not caught above): the same, never the default finish(). */
    @Override
    @SuppressWarnings("deprecation")
    public void onBackPressed() {
        onBack(this);
    }

    /** When Back last went through, so one press seen on two paths counts once. */
    private static long lastBackMs;

    /**
     * One Back press, from whichever path saw it: {@code OnBackInvokedCallback} (Android 13+ with
     * {@code android:enableOnBackInvokedCallback="true"} in the manifest), else the pre-IME key
     * catch, else {@code onBackPressed}. Never {@code finish()}.
     */
    static void onBack(Activity a) {
        long now = android.os.SystemClock.uptimeMillis();
        if (now - lastBackMs < 150) {
            return;
        }
        lastBackMs = now;
        if (nativesReady) {
            nativeBack();
        } else {
            a.moveTaskToBack(true);
        }
    }

    /** Rust: Back wasn't used by the app; go to the background as Home would. */
    static void toBackground(final Activity a) {
        a.runOnUiThread(() -> a.moveTaskToBack(true));
    }

    /**
     * Rust: shows a file dialog. Returns at once (false when {@code a} isn't this activity); the
     * answer comes through {@link #nativeFileResult}.
     *
     * @param mimes      MIME types to offer (Open)
     * @param name       suggested file name (Save)
     * @param saveMime   MIME type to create the document with (Save)
     * @param dir        cache folder for this dialog's files
     */
    static boolean pick(Activity a, final long id, final int mode, final boolean multiple, final String[] mimes,
                        final String name, final String saveMime, final String dir) {
        if (!(a instanceof OpenRigActivity)) {
            return false;
        }
        final OpenRigActivity act = (OpenRigActivity) a;
        act.runOnUiThread(() -> act.startPick(id, mode, multiple, mimes, name, saveMime, dir));
        return true;
    }

    private void startPick(long id, int mode, boolean multiple, String[] mimes, String name, String saveMime, String dir) {
        Intent intent = mode == MODE_SAVE ? OpenRigFiles.createIntent(name, saveMime) : OpenRigFiles.openIntent(mimes, multiple);
        synchronized (OpenRigActivity.class) {
            pendingId = id;
            pendingMode = mode;
            pendingDir = dir;
            pendingName = name;
        }
        try {
            startActivityForResult(intent, REQUEST_FILES);
        } catch (ActivityNotFoundException | SecurityException e) {
            synchronized (OpenRigActivity.class) {
                pendingId = -1;
            }
            deliver(id, RESULT_FAILED, null, "No file picker on this device (" + e.getMessage() + ")");
        }
    }

    @Override
    protected void onActivityResult(int requestCode, int resultCode, final Intent data) {
        if (requestCode != REQUEST_FILES) {
            super.onActivityResult(requestCode, resultCode, data);
            return;
        }
        final long id;
        final int mode;
        final String dir, name;
        synchronized (OpenRigActivity.class) {
            id = pendingId;
            mode = pendingMode;
            dir = pendingDir;
            name = pendingName;
            pendingId = -1;
        }
        if (id < 0) {
            return;
        }
        if (resultCode != Activity.RESULT_OK || data == null) {
            deliver(id, RESULT_CANCELLED, null, null);
            return;
        }
        final ContentResolver resolver = getContentResolver();
        // Copies and provider queries can be slow (cloud documents): never on the main thread.
        new Thread(() -> {
            try {
                File folder = new File(dir);
                if (mode == MODE_SAVE) {
                    Uri uri = data.getData();
                    if (uri == null) {
                        deliver(id, RESULT_FAILED, null, "The save dialog gave no document.");
                        return;
                    }
                    if (!folder.isDirectory() && !folder.mkdirs()) {
                        throw new java.io.IOException("can't create " + folder);
                    }
                    String display = OpenRigFiles.safeName(OpenRigFiles.displayName(resolver, uri, name));
                    File target = new File(folder, display);
                    deliver(id, RESULT_PICKED, new String[] {target.getAbsolutePath(), uri.toString()}, null);
                } else {
                    List<Uri> uris = new ArrayList<>();
                    ClipData clip = data.getClipData();
                    if (clip != null) {
                        for (int i = 0; i < clip.getItemCount(); i++) {
                            Uri u = clip.getItemAt(i).getUri();
                            if (u != null) uris.add(u);
                        }
                    } else if (data.getData() != null) {
                        uris.add(data.getData());
                    }
                    Set<String> used = new HashSet<>();
                    String[] paths = new String[uris.size()];
                    for (int i = 0; i < uris.size(); i++) {
                        paths[i] = OpenRigFiles.copyToCache(resolver, uris.get(i), folder, used);
                    }
                    deliver(id, paths.length == 0 ? RESULT_CANCELLED : RESULT_PICKED, paths, null);
                }
            } catch (Exception e) {
                Log.w(TAG, "file dialog result", e);
                deliver(id, RESULT_FAILED, null, "Couldn't read the file: " + e.getMessage());
            }
        }, "openrig-file-result").start();
    }

    private static void deliver(long id, int code, String[] items, String error) {
        if (nativesReady && filesNativeReady) {
            nativeFileResult(id, code, items, error);
        }
    }
}
