package dev.habitstack;

import android.annotation.TargetApi;
import android.app.Activity;
import android.content.Context;
import android.hardware.biometrics.BiometricManager;
import android.hardware.biometrics.BiometricPrompt;
import android.hardware.fingerprint.FingerprintManager;
import android.os.Build;
import android.os.CancellationSignal;
import android.security.keystore.KeyGenParameterSpec;
import android.security.keystore.KeyPermanentlyInvalidatedException;
import android.security.keystore.KeyProperties;
import android.util.Log;

import java.io.IOException;
import java.security.GeneralSecurityException;
import java.security.KeyStore;
import java.security.UnrecoverableKeyException;
import java.util.Arrays;
import java.util.concurrent.Executor;

import javax.crypto.Cipher;
import javax.crypto.KeyGenerator;
import javax.crypto.SecretKey;
import javax.crypto.spec.GCMParameterSpec;

/**
 * Opens the journal with a fingerprint.
 *
 * The phone keeps a key in its secure hardware that it only uses right after a
 * strong biometric check. That key seals the journal's own key, so without the
 * fingerprint there is nothing to open the journal with: this is not a yes/no
 * question that a modified app could skip.
 *
 * Answers go to Rust through the natives in {@link Reminders}.
 */
final class Fingerprint {
    private static final String TAG = "HabitStack";
    private static final String KEY_NAME = "journal";
    private static final String CIPHER = "AES/GCM/NoPadding";
    private static final int IV_BYTES = 12;
    private static final int TAG_BITS = 128;

    private Fingerprint() {}

    /** Whether the phone has a strong enough sensor with a finger on record. */
    static boolean isAvailable(Context context) {
        if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.R) {
            BiometricManager manager = context.getSystemService(BiometricManager.class);
            return manager != null
                    && manager.canAuthenticate(BiometricManager.Authenticators.BIOMETRIC_STRONG)
                            == BiometricManager.BIOMETRIC_SUCCESS;
        }
        return Build.VERSION.SDK_INT >= Build.VERSION_CODES.P && hasFingerprints(context);
    }

    /** The only way to ask on Android 9 and 10. */
    @SuppressWarnings("deprecation")
    private static boolean hasFingerprints(Context context) {
        FingerprintManager manager = context.getSystemService(FingerprintManager.class);
        return manager != null && manager.isHardwareDetected() && manager.hasEnrolledFingerprints();
    }

    /** Asks for a fingerprint, then hands Rust the sealed key to store. */
    @TargetApi(Build.VERSION_CODES.P)
    static void seal(Activity activity, byte[] journalKey) {
        try {
            Cipher cipher = Cipher.getInstance(CIPHER);
            cipher.init(Cipher.ENCRYPT_MODE, createKey());
            ask(activity, "Turn on fingerprint unlock", "Cancel", cipher, ready -> {
                byte[] sealed = ready.doFinal(journalKey);
                byte[] iv = ready.getIV();
                byte[] both = Arrays.copyOf(iv, iv.length + sealed.length);
                System.arraycopy(sealed, 0, both, iv.length, sealed.length);
                Reminders.nativeFingerprintSealed(both);
            }, journalKey);
        } catch (GeneralSecurityException | RuntimeException e) {
            Arrays.fill(journalKey, (byte) 0);
            fail("Could not turn on fingerprint unlock", e);
        }
    }

    /** Asks for a fingerprint, then hands Rust the journal's key. */
    @TargetApi(Build.VERSION_CODES.P)
    static void open(Activity activity, byte[] both) {
        try {
            KeyStore store = keyStore();
            SecretKey key = (SecretKey) store.getKey(KEY_NAME, null);
            if (key == null || both.length <= IV_BYTES) {
                Reminders.nativeFingerprintGone();
                return;
            }
            Cipher cipher = Cipher.getInstance(CIPHER);
            cipher.init(Cipher.DECRYPT_MODE, key,
                    new GCMParameterSpec(TAG_BITS, both, 0, IV_BYTES));
            ask(activity, "Open your journal", "Use passcode", cipher, ready -> {
                byte[] journalKey = ready.doFinal(both, IV_BYTES, both.length - IV_BYTES);
                Reminders.nativeFingerprintOpened(journalKey);
                Arrays.fill(journalKey, (byte) 0);
            }, null);
        } catch (KeyPermanentlyInvalidatedException | UnrecoverableKeyException e) {
            // A fingerprint was added, or the screen lock was removed.
            Log.w(TAG, "The fingerprint key is gone", e);
            Reminders.nativeFingerprintGone();
        } catch (GeneralSecurityException | IOException | RuntimeException e) {
            fail("Could not read the fingerprint", e);
        }
    }

    /** Throws the phone's key away, and with it whatever it sealed. */
    static void forget() {
        try {
            keyStore().deleteEntry(KEY_NAME);
        } catch (GeneralSecurityException | IOException | RuntimeException e) {
            // Nothing is sealed with it any more, so it is only clutter.
            Log.w(TAG, "Could not delete the fingerprint key", e);
        }
    }

    private static KeyStore keyStore() throws GeneralSecurityException, IOException {
        KeyStore store = KeyStore.getInstance("AndroidKeyStore");
        store.load(null);
        return store;
    }

    /** A new key each time, so a sealed key from before can't be opened. */
    private static SecretKey createKey() throws GeneralSecurityException {
        KeyGenParameterSpec.Builder spec = new KeyGenParameterSpec.Builder(
                KEY_NAME, KeyProperties.PURPOSE_ENCRYPT | KeyProperties.PURPOSE_DECRYPT)
                .setBlockModes(KeyProperties.BLOCK_MODE_GCM)
                .setEncryptionPaddings(KeyProperties.ENCRYPTION_PADDING_NONE)
                .setKeySize(256)
                .setUserAuthenticationRequired(true)
                // Someone who can add a finger must not get into the journal.
                .setInvalidatedByBiometricEnrollment(true);
        if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.R) {
            // Zero seconds: every use takes a fingerprint of its own.
            spec.setUserAuthenticationParameters(0, KeyProperties.AUTH_BIOMETRIC_STRONG);
        }
        KeyGenerator generator = KeyGenerator.getInstance(
                KeyProperties.KEY_ALGORITHM_AES, "AndroidKeyStore");
        generator.init(spec.build());
        return generator.generateKey();
    }

    /** What to do with the cipher once the phone lets it be used. */
    private interface Step {
        void run(Cipher ready) throws GeneralSecurityException;
    }

    /** {@code secret} is wiped as soon as the window is done with it. */
    @TargetApi(Build.VERSION_CODES.P)
    private static void ask(Activity activity, String title, String cancel, Cipher cipher,
            Step step, byte[] secret) {
        Executor executor = activity.getMainExecutor();
        BiometricPrompt.Builder window = new BiometricPrompt.Builder(activity)
                .setTitle(title)
                .setNegativeButton(cancel, executor, (dialog, which) -> {
                    wipe(secret);
                    Reminders.nativeFingerprintFailed("");
                });
        if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.R) {
            window.setAllowedAuthenticators(BiometricManager.Authenticators.BIOMETRIC_STRONG);
        }
        window.build().authenticate(
                new BiometricPrompt.CryptoObject(cipher),
                new CancellationSignal(),
                executor,
                new BiometricPrompt.AuthenticationCallback() {
                    @Override
                    public void onAuthenticationSucceeded(
                            BiometricPrompt.AuthenticationResult result) {
                        try {
                            step.run(result.getCryptoObject().getCipher());
                        } catch (GeneralSecurityException | RuntimeException e) {
                            fail("Could not use the fingerprint", e);
                        } finally {
                            wipe(secret);
                        }
                    }

                    // Also when the user backs out. A finger that is merely not
                    // recognised is handled by the window itself.
                    @Override
                    public void onAuthenticationError(int code, CharSequence reason) {
                        wipe(secret);
                        boolean cancelled = code == BiometricPrompt.BIOMETRIC_ERROR_USER_CANCELED
                                || code == BiometricPrompt.BIOMETRIC_ERROR_CANCELED;
                        Reminders.nativeFingerprintFailed(
                                cancelled || reason == null ? "" : reason.toString());
                    }
                });
    }

    private static void wipe(byte[] secret) {
        if (secret != null) {
            Arrays.fill(secret, (byte) 0);
        }
    }

    private static void fail(String message, Exception e) {
        Log.e(TAG, message, e);
        Reminders.nativeFingerprintFailed(message + ".");
    }
}
