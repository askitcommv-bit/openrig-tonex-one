package fun.askit.openrig.core;

import android.security.keystore.KeyGenParameterSpec;
import android.security.keystore.KeyProperties;
import android.util.Log;

import java.security.KeyStore;

import javax.crypto.Cipher;
import javax.crypto.KeyGenerator;
import javax.crypto.SecretKey;
import javax.crypto.spec.GCMParameterSpec;

/**
 * Small secrets sealed with a key in the Android Keystore, for {@code openrig_core::platform::vault}.
 * Each name has its own AES-256-GCM key, made on first use; it never leaves the Keystore (backed by
 * secure hardware where the device has it), so a copied file can't be opened elsewhere. A sealed
 * blob is the 12-byte nonce followed by the ciphertext and its tag. Every failure returns null and
 * logs the exception's type only, never the data.
 */
public final class OpenRigVault {
    private static final String STORE = "AndroidKeyStore";
    private static final String PREFIX = "openrig.vault.";
    private static final int NONCE = 12;
    private static final int TAG_BITS = 128;

    private OpenRigVault() {}

    private static SecretKey key(String name, boolean create) throws Exception {
        KeyStore ks = KeyStore.getInstance(STORE);
        ks.load(null);
        String alias = PREFIX + name;
        KeyStore.Entry e = ks.getEntry(alias, null);
        if (e instanceof KeyStore.SecretKeyEntry) return ((KeyStore.SecretKeyEntry) e).getSecretKey();
        if (!create) return null;
        KeyGenerator g = KeyGenerator.getInstance(KeyProperties.KEY_ALGORITHM_AES, STORE);
        g.init(new KeyGenParameterSpec.Builder(alias, KeyProperties.PURPOSE_ENCRYPT | KeyProperties.PURPOSE_DECRYPT)
                .setBlockModes(KeyProperties.BLOCK_MODE_GCM)
                .setEncryptionPaddings(KeyProperties.ENCRYPTION_PADDING_NONE)
                .setKeySize(256)
                .build());
        return g.generateKey();
    }

    /** {@code data} sealed under {@code name}'s key (made if needed), or null. */
    public static byte[] seal(String name, byte[] data) {
        try {
            Cipher c = Cipher.getInstance("AES/GCM/NoPadding");
            c.init(Cipher.ENCRYPT_MODE, key(name, true));
            byte[] iv = c.getIV();
            byte[] ct = c.doFinal(data);
            if (iv == null || iv.length != NONCE) return null;
            byte[] out = new byte[NONCE + ct.length];
            System.arraycopy(iv, 0, out, 0, NONCE);
            System.arraycopy(ct, 0, out, NONCE, ct.length);
            return out;
        } catch (Exception e) {
            Log.w("OpenRig", "vault seal: " + e.getClass().getSimpleName());
            return null;
        }
    }

    /** What {@link #seal} sealed under {@code name}, or null (no key, or not ours / tampered). */
    public static byte[] open(String name, byte[] sealed) {
        try {
            if (sealed == null || sealed.length <= NONCE) return null;
            SecretKey k = key(name, false);
            if (k == null) return null;
            Cipher c = Cipher.getInstance("AES/GCM/NoPadding");
            c.init(Cipher.DECRYPT_MODE, k, new GCMParameterSpec(TAG_BITS, sealed, 0, NONCE));
            return c.doFinal(sealed, NONCE, sealed.length - NONCE);
        } catch (Exception e) {
            Log.w("OpenRig", "vault open: " + e.getClass().getSimpleName());
            return null;
        }
    }

    /** Deletes {@code name}'s key: whatever it sealed can't be opened any more. */
    public static void forget(String name) {
        try {
            KeyStore ks = KeyStore.getInstance(STORE);
            ks.load(null);
            ks.deleteEntry(PREFIX + name);
        } catch (Exception e) {
            Log.w("OpenRig", "vault forget: " + e.getClass().getSimpleName());
        }
    }
}
