package fun.askit.openrig.core;

import android.Manifest;
import android.app.Activity;
import android.app.PendingIntent;
import android.content.ActivityNotFoundException;
import android.content.ComponentName;
import android.content.Context;
import android.content.Intent;
import android.content.pm.PackageInfo;
import android.content.pm.PackageInstaller;
import android.content.pm.PackageManager;
import android.content.pm.Signature;
import android.content.pm.SigningInfo;
import android.net.Uri;
import android.os.Build;
import android.os.Handler;
import android.os.Looper;
import android.provider.Settings;
import android.util.Log;

import java.io.File;
import java.io.FileInputStream;
import java.io.InputStream;
import java.io.OutputStream;
import java.security.MessageDigest;
import java.util.ArrayList;
import java.util.List;

/**
 * App updates for {@code openrig_core}'s updater on Android ({@code src/android/installer.rs},
 * {@code src/updater/android.rs}): the "Install unknown apps" permission, reading a downloaded APK
 * before installing it, and installing it through a {@link PackageInstaller} session (no
 * FileProvider: the APK is streamed into the session).
 *
 * <p>The installer's answer comes back as an intent to the app's activity
 * ({@link #ACTION_STATUS}, handled by {@link OpenRigActivity} through {@link #onIntent}); when it
 * asks for the user's confirmation, its screen is started from there. Answers that arrive before
 * Rust registered the natives (the activity re-created by the answer) are kept until then.
 *
 * <p>Rust calls {@link #canInstall}, {@link #installedVersionCode}, {@link #inspect} and
 * {@link #install} from worker threads (they block briefly, {@code install} while it copies the
 * APK); {@link #openSettings} posts to the main thread and returns at once. Generic: nothing here
 * knows any app.
 */
public final class OpenRigInstaller {
    private static final String TAG = "OpenRig";
    /** The action of the installer's status intent to the activity. */
    static final String ACTION_STATUS = "fun.askit.openrig.core.action.INSTALL_STATUS";
    /** {@link ApkInfo#signer}. */
    static final int SIGNER_UNKNOWN = 0, SIGNER_SAME = 1, SIGNER_DIFFERENT = 2;
    private static final int CHUNK = 64 * 1024;
    private static final Handler MAIN = new Handler(Looper.getMainLooper());

    /** Registered by Rust: an installer answer ({@code PackageInstaller.STATUS_*}, -1 = asking the user). */
    static native void nativeInstallStatus(int status, String message);
    /** Registered by Rust: the activity came back to the foreground. */
    static native void nativeResumed();

    private static final Object LOCK = new Object();
    private static boolean ready;
    private static final List<Object[]> queued = new ArrayList<>();

    private OpenRigInstaller() {}

    /** Called by Rust once the natives are registered; hands over answers that came before. */
    static void nativesReady() {
        List<Object[]> early;
        synchronized (LOCK) {
            ready = true;
            early = new ArrayList<>(queued);
            queued.clear();
        }
        for (Object[] e : early) nativeInstallStatus((Integer) e[0], (String) e[1]);
    }

    private static void deliver(int status, String message) {
        synchronized (LOCK) {
            if (!ready) {
                queued.add(new Object[] {status, message});
                return;
            }
        }
        nativeInstallStatus(status, message);
    }

    /** The activity's onResume. */
    static void onResumed() {
        boolean r;
        synchronized (LOCK) {
            r = ready;
        }
        if (r) nativeResumed();
    }

    /** 1: the app may install packages; 0: the user hasn't allowed it; 2: the manifest lacks the permission. */
    public static int canInstall(Context c) {
        if (!declares(c, Manifest.permission.REQUEST_INSTALL_PACKAGES)) return 2;
        if (Build.VERSION.SDK_INT < 26) return 1;
        return c.getPackageManager().canRequestPackageInstalls() ? 1 : 0;
    }

    private static boolean declares(Context c, String permission) {
        try {
            PackageInfo p = c.getPackageManager().getPackageInfo(c.getPackageName(), PackageManager.GET_PERMISSIONS);
            if (p.requestedPermissions != null) {
                for (String s : p.requestedPermissions) {
                    if (permission.equals(s)) return true;
                }
            }
            return false;
        } catch (Exception e) {
            Log.w(TAG, "permissions: " + e);
            return true; // let Android decide
        }
    }

    /** Opens "Install unknown apps" for this app (the security settings where that screen is missing). */
    public static void openSettings(final Context c) {
        MAIN.post(() -> {
            Intent i = new Intent(Settings.ACTION_MANAGE_UNKNOWN_APP_SOURCES, Uri.parse("package:" + c.getPackageName()));
            if (!OpenRigPlatform.start(c, i, "install settings")) {
                OpenRigPlatform.start(c, new Intent(Settings.ACTION_SECURITY_SETTINGS), "security settings");
            }
        });
    }

    public static String packageName(Context c) {
        return c.getPackageName();
    }

    /** The installed app's versionCode, -1 if Android won't say. */
    @SuppressWarnings("deprecation")
    public static long installedVersionCode(Context c) {
        try {
            PackageInfo p = c.getPackageManager().getPackageInfo(c.getPackageName(), 0);
            return Build.VERSION.SDK_INT >= 28 ? p.getLongVersionCode() : p.versionCode;
        } catch (Exception e) {
            Log.w(TAG, "versionCode: " + e);
            return -1;
        }
    }

    /** What {@link #inspect} reads. {@code error} set means it couldn't. */
    public static final class ApkInfo {
        public String error;
        public String packageName;
        public boolean samePackage;
        public long versionCode;
        public int signer;
        public String sha256;
    }

    /** Hashes the APK at {@code path} (SHA-256, streamed) and reads its package, versionCode and signer. */
    @SuppressWarnings("deprecation")
    public static ApkInfo inspect(Context c, String path) {
        ApkInfo r = new ApkInfo();
        try {
            r.sha256 = sha256(new File(path));
            PackageManager pm = c.getPackageManager();
            int flags = Build.VERSION.SDK_INT >= 28 ? PackageManager.GET_SIGNING_CERTIFICATES : 0;
            PackageInfo apk = pm.getPackageArchiveInfo(path, flags);
            if (apk == null) {
                r.error = "Android can't read it as an app package";
                return r;
            }
            r.packageName = apk.packageName;
            r.samePackage = c.getPackageName().equals(apk.packageName);
            r.versionCode = Build.VERSION.SDK_INT >= 28 ? apk.getLongVersionCode() : apk.versionCode;
            r.signer = SIGNER_UNKNOWN;
            if (r.samePackage && Build.VERSION.SDK_INT >= 28) {
                PackageInfo me = pm.getPackageInfo(c.getPackageName(), PackageManager.GET_SIGNING_CERTIFICATES);
                r.signer = compareSigners(apk.signingInfo, me.signingInfo);
            }
        } catch (Exception e) {
            r.error = message(e);
        }
        return r;
    }

    /**
     * Whether the APK may update the installed app as far as keys go: every certificate the
     * installed app is signed with now is among the APK's signers or its signing history (key
     * rotation). Unknown when Android gives no signing information (it checks at install anyway).
     */
    private static int compareSigners(SigningInfo apk, SigningInfo installed) {
        if (Build.VERSION.SDK_INT < 28 || apk == null || installed == null) return SIGNER_UNKNOWN;
        Signature[] mine = installed.getApkContentsSigners();
        List<Signature> theirs = new ArrayList<>();
        add(theirs, apk.getApkContentsSigners());
        if (!apk.hasMultipleSigners()) add(theirs, apk.getSigningCertificateHistory());
        if (mine == null || mine.length == 0 || theirs.isEmpty()) return SIGNER_UNKNOWN;
        for (Signature m : mine) {
            if (!theirs.contains(m)) return SIGNER_DIFFERENT;
        }
        return SIGNER_SAME;
    }

    private static void add(List<Signature> to, Signature[] from) {
        if (from == null) return;
        for (Signature s : from) {
            if (s != null) to.add(s);
        }
    }

    private static String sha256(File f) throws Exception {
        MessageDigest md = MessageDigest.getInstance("SHA-256");
        try (InputStream in = new FileInputStream(f)) {
            byte[] buf = new byte[CHUNK];
            int n;
            while ((n = in.read(buf)) > 0) md.update(buf, 0, n);
        }
        StringBuilder sb = new StringBuilder();
        for (byte b : md.digest()) sb.append(String.format("%02x", b & 0xff));
        return sb.toString();
    }

    /**
     * Installs the APK at {@code path} over this app: a {@link PackageInstaller} session the APK is
     * copied into, committed with a status intent to the app's activity. On Android 12+ it asks for
     * no confirmation once this app installed itself before (and declares
     * {@code UPDATE_PACKAGES_WITHOUT_USER_ACTION} on Android 13+); otherwise Android's dialog asks.
     * Returns null once committed (the answer comes through the activity), else why not.
     */
    public static String install(Context c, String path) {
        PackageInstaller installer = c.getPackageManager().getPackageInstaller();
        File apk = new File(path);
        int id = -1;
        PackageInstaller.Session session = null;
        try {
            PackageInstaller.SessionParams params = new PackageInstaller.SessionParams(PackageInstaller.SessionParams.MODE_FULL_INSTALL);
            params.setAppPackageName(c.getPackageName());
            params.setSize(apk.length());
            if (Build.VERSION.SDK_INT >= 26) params.setInstallReason(PackageManager.INSTALL_REASON_USER);
            if (Build.VERSION.SDK_INT >= 31) params.setRequireUserAction(PackageInstaller.SessionParams.USER_ACTION_NOT_REQUIRED);
            id = installer.createSession(params);
            session = installer.openSession(id);
            try (InputStream in = new FileInputStream(apk); OutputStream out = session.openWrite("base.apk", 0, apk.length())) {
                byte[] buf = new byte[CHUNK];
                int n;
                while ((n = in.read(buf)) > 0) out.write(buf, 0, n);
                session.fsync(out);
            }
            Intent status = new Intent(ACTION_STATUS)
                    .setComponent(activity(c))
                    .addFlags(Intent.FLAG_ACTIVITY_NEW_TASK | Intent.FLAG_ACTIVITY_SINGLE_TOP);
            int flags = PendingIntent.FLAG_UPDATE_CURRENT | (Build.VERSION.SDK_INT >= 31 ? PendingIntent.FLAG_MUTABLE : 0);
            PendingIntent answer = PendingIntent.getActivity(c, id, status, flags);
            session.commit(answer.getIntentSender());
            session.close();
            return null;
        } catch (Exception e) {
            Log.w(TAG, "install", e);
            try {
                if (session != null) session.abandon();
                else if (id >= 0) installer.abandonSession(id);
            } catch (Exception ignored) {
                // nothing more to undo
            }
            return message(e);
        }
    }

    /** The app's launcher activity (an {@link OpenRigActivity}), which receives the installer's answer. */
    private static ComponentName activity(Context c) {
        Intent launch = c.getPackageManager().getLaunchIntentForPackage(c.getPackageName());
        if (launch != null && launch.getComponent() != null) return launch.getComponent();
        return new ComponentName(c, OpenRigActivity.class);
    }

    /**
     * The activity got {@code i} (onCreate or onNewIntent): if it's the installer's answer, starts
     * Android's confirmation screen when it asks for one, and hands the answer to Rust. Returns
     * whether it was one.
     */
    static boolean onIntent(Activity a, Intent i) {
        if (i == null || !ACTION_STATUS.equals(i.getAction())) return false;
        int status = i.getIntExtra(PackageInstaller.EXTRA_STATUS, PackageInstaller.STATUS_FAILURE);
        String message = i.getStringExtra(PackageInstaller.EXTRA_STATUS_MESSAGE);
        // Handled once, also if the activity is re-created with this as its intent.
        i.setAction(Intent.ACTION_MAIN);
        if (status == PackageInstaller.STATUS_PENDING_USER_ACTION) {
            Intent confirm = confirmIntent(i);
            if (confirm == null) {
                deliver(PackageInstaller.STATUS_FAILURE, "Android gave no confirmation screen.");
                return true;
            }
            try {
                a.startActivity(confirm);
                deliver(PackageInstaller.STATUS_PENDING_USER_ACTION, null);
            } catch (ActivityNotFoundException | SecurityException e) {
                deliver(PackageInstaller.STATUS_FAILURE, "Couldn't show Android's install confirmation: " + e.getMessage());
            }
            return true;
        }
        deliver(status, message);
        return true;
    }

    @SuppressWarnings("deprecation")
    private static Intent confirmIntent(Intent i) {
        if (Build.VERSION.SDK_INT >= 33) return i.getParcelableExtra(Intent.EXTRA_INTENT, Intent.class);
        return i.getParcelableExtra(Intent.EXTRA_INTENT);
    }

    private static String message(Exception e) {
        String m = e.getMessage();
        return e.getClass().getSimpleName() + (m != null ? ": " + m : "");
    }
}
