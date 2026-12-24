package dev.unifiedinbox.app;

import android.os.Build;
import android.security.keystore.KeyGenParameterSpec;
import android.security.keystore.KeyProperties;
import android.security.keystore.StrongBoxUnavailableException;

import java.security.Key;
import java.security.KeyStore;

import javax.crypto.Cipher;
import javax.crypto.KeyGenerator;
import javax.crypto.spec.GCMParameterSpec;

/**
 * The one piece of this app that has to be Java: Android Keystore has no stable C surface.
 *
 * The vault key is 32 random bytes that seal everything else on the device. Until this class
 * existed it sat in a file beside the vault, so a copy of the app's data directory was enough to
 * open it. Here the vault key is wrapped by an AES-256-GCM key that never leaves the Keystore,
 * and the Keystore will not hand that key to anyone: it only performs the encrypt and decrypt,
 * in the platform's own process where possible.
 *
 * Hardware-backed where the phone has it. StrongBox is a separate security chip, and a device that
 * has one refuses the key generation with StrongBoxUnavailableException rather than falling back
 * silently, so the attempt is made once and retried without it. The flag that says which happened
 * is written into the blob, so the app can say honestly what protects the key on this device
 * instead of claiming hardware backing it may not have.
 *
 * The blob layout, which the Rust side parses:
 *
 *   byte 0      format version, 1
 *   byte 1      flags: bit 0 set when the key lives in StrongBox
 *   byte 2      IV length in bytes
 *   byte 3..    the IV
 *   then        the ciphertext, GCM tag included
 *
 * Nothing here is a credential: the Keystore key is never exported, and this class never returns
 * it, only ciphertext.
 */
public final class KeystoreBox {
    private static final String ALIAS = "unified-inbox-vault-v1";
    private static final String PROVIDER = "AndroidKeyStore";
    private static final String TRANSFORMATION = "AES/GCM/NoPadding";
    private static final int TAG_BITS = 128;
    private static final byte FORMAT_VERSION = 1;
    private static final byte FLAG_STRONGBOX = 1;

    private KeystoreBox() {}

    /** Wrap `plaintext` under the Keystore key, creating that key on first use. */
    public static byte[] wrap(byte[] plaintext) throws Exception {
        KeyStore store = KeyStore.getInstance(PROVIDER);
        store.load(null);
        if (!store.containsAlias(ALIAS)) {
            generate();
        }
        Key key = store.getKey(ALIAS, null);
        if (key == null) {
            throw new IllegalStateException("the keystore key is missing after generation");
        }
        Cipher cipher = Cipher.getInstance(TRANSFORMATION);
        cipher.init(Cipher.ENCRYPT_MODE, key);
        byte[] ciphertext = cipher.doFinal(plaintext);
        byte[] iv = cipher.getIV();

        byte[] blob = new byte[3 + iv.length + ciphertext.length];
        blob[0] = FORMAT_VERSION;
        blob[1] = (byte) (strongBoxGenerated ? FLAG_STRONGBOX : 0);
        blob[2] = (byte) iv.length;
        System.arraycopy(iv, 0, blob, 3, iv.length);
        System.arraycopy(ciphertext, 0, blob, 3 + iv.length, ciphertext.length);
        return blob;
    }

    /** Unwrap a blob produced by {@link #wrap}. Throws when the key is gone or the blob is wrong. */
    public static byte[] unwrap(byte[] blob) throws Exception {
        if (blob.length < 3) {
            throw new IllegalArgumentException("the wrapped key is too short to be one");
        }
        if (blob[0] != FORMAT_VERSION) {
            throw new IllegalArgumentException("wrapped key format " + blob[0] + " is not supported");
        }
        int ivLength = blob[2] & 0xff;
        if (ivLength < 12 || ivLength > 16 || blob.length < 3 + ivLength + TAG_BITS / 8) {
            throw new IllegalArgumentException("the wrapped key has an impossible IV length");
        }
        KeyStore store = KeyStore.getInstance(PROVIDER);
        store.load(null);
        Key key = store.getKey(ALIAS, null);
        if (key == null) {
            throw new IllegalStateException("the keystore key this vault was wrapped with is gone");
        }
        byte[] iv = new byte[ivLength];
        System.arraycopy(blob, 3, iv, 0, ivLength);
        byte[] ciphertext = new byte[blob.length - 3 - ivLength];
        System.arraycopy(blob, 3 + ivLength, ciphertext, 0, ciphertext.length);

        Cipher cipher = Cipher.getInstance(TRANSFORMATION);
        cipher.init(Cipher.DECRYPT_MODE, key, new GCMParameterSpec(TAG_BITS, iv));
        return cipher.doFinal(ciphertext);
    }

    /**
     * True once a key generation asked for StrongBox and the device agreed.
     *
     * Static because the Keystore exposes no way to ask an existing key where it lives: the answer
     * is known only at the moment the key is made, and lost on process death. That is why it is
     * also written into the blob. The blob is what the app reads on the next start, so Settings can
     * say what protects the key instead of guessing.
     */
    private static volatile boolean strongBoxGenerated = false;

    private static void generate() throws Exception {
        if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.P) {
            try {
                generateKey(true);
                strongBoxGenerated = true;
                return;
            } catch (StrongBoxUnavailableException unavailable) {
                // The phone has no StrongBox, or it is full. Fall through to the ordinary key.
            }
        }
        generateKey(false);
    }

    private static void generateKey(boolean strongBox) throws Exception {
        KeyGenerator generator = KeyGenerator.getInstance(KeyProperties.KEY_ALGORITHM_AES, PROVIDER);
        KeyGenParameterSpec.Builder builder = new KeyGenParameterSpec.Builder(
                ALIAS, KeyProperties.PURPOSE_ENCRYPT | KeyProperties.PURPOSE_DECRYPT)
                .setBlockModes(KeyProperties.BLOCK_MODE_GCM)
                .setEncryptionPaddings(KeyProperties.ENCRYPTION_PADDING_NONE)
                .setKeySize(256)
                // No user authentication: the app has to open its vault on a cold start, before
                // anyone has touched the screen, and a lock screen prompt per sync would be worse
                // than the threat it stops.
                .setUserAuthenticationRequired(false);
        if (strongBox) {
            builder.setIsStrongBoxBacked(true);
        }
        generator.init(builder.build());
        generator.generateKey();
    }
}
