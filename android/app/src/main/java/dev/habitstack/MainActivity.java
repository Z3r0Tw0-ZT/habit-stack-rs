package dev.habitstack;

import android.Manifest;
import android.annotation.TargetApi;
import android.app.NativeActivity;
import android.content.ActivityNotFoundException;
import android.content.Intent;
import android.content.pm.PackageManager;
import android.graphics.Bitmap;
import android.graphics.ImageDecoder;
import android.graphics.Insets;
import android.net.Uri;
import android.os.Build;
import android.os.Bundle;
import android.provider.MediaStore;
import android.util.Log;
import android.util.Size;
import android.view.View;
import android.view.WindowInsets;
import android.view.WindowManager;
import android.widget.Toast;

import java.io.ByteArrayOutputStream;
import java.io.File;
import java.io.FileInputStream;
import java.io.FileOutputStream;
import java.io.IOException;
import java.io.InputStream;
import java.io.OutputStream;
import java.nio.charset.StandardCharsets;
import java.util.Arrays;

/**
 * Slint draws into the NativeActivity; this subclass asks for the notification
 * permission, keeps the rolling alarm armed whenever the app is opened (which is
 * also when reminders may have been edited), saves and opens backup files, and
 * picks photos for the journal.
 */
public class MainActivity extends NativeActivity {
    private static final int REQUEST_NOTIFICATIONS = 2001;
    private static final int REQUEST_BACKUP_FILE = 2002;
    private static final int REQUEST_RESTORE_FILE = 2003;
    private static final int REQUEST_PHOTO = 2004;
    /** What every encrypted backup starts with. */
    private static final byte[] BACKUP_MAGIC =
            "age-encryption.org/".getBytes(StandardCharsets.US_ASCII);
    /**
     * Anything else can only be an old plain backup. This is far above any real
     * one, and stops a wrongly picked video filling the storage.
     */
    private static final int MAX_PLAIN_BYTES = 50 * 1024 * 1024;
    /** Photos larger than this are shrunk anyway; see {@code photos::prepare}. */
    private static final int PHOTO_SIDE = 1600;
    private static final int MAX_PHOTO_BYTES = 50 * 1024 * 1024;

    @Override
    protected void onCreate(Bundle savedInstanceState) {
        super.onCreate(savedInstanceState);
        Reminders.ensureChannel(this);

        if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.TIRAMISU
                && checkSelfPermission(Manifest.permission.POST_NOTIFICATIONS)
                        != PackageManager.PERMISSION_GRANTED) {
            requestPermissions(
                    new String[] {Manifest.permission.POST_NOTIFICATIONS},
                    REQUEST_NOTIFICATIONS);
        }

        // Left over if the app was closed half-way through a restore.
        restoreTempFile().delete();

        forwardInsets();
    }

    /**
     * Android 15+ enforces edge-to-edge, and Slint 1.15 has no inset API, so the
     * bars' sizes are pushed into the layout as padding instead. Reported in
     * logical pixels, which is what Slint lengths are.
     */
    private void forwardInsets() {
        final View root = getWindow().getDecorView();
        root.setOnApplyWindowInsetsListener((view, insets) -> {
            float density = getResources().getDisplayMetrics().density;
            int top;
            int bottom;
            if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.R) {
                Insets bars = insets.getInsets(WindowInsets.Type.statusBars()
                        | WindowInsets.Type.navigationBars()
                        | WindowInsets.Type.displayCutout());
                top = bars.top;
                bottom = bars.bottom;
            } else {
                // The typed insets above do not exist before Android 11. The
                // stable ones also leave the keyboard out.
                top = insets.getStableInsetTop();
                bottom = insets.getStableInsetBottom();
            }
            Reminders.nativeSetInsets(top / density, bottom / density);
            return view.onApplyWindowInsets(insets);
        });
        root.requestApplyInsets();
    }

    /** Rust leaves the finished backup here; see {@code backup_temp_file}. */
    private File backupTempFile() {
        return new File(getFilesDir(), "backup.tmp");
    }

    private File restoreTempFile() {
        return new File(getFilesDir(), "restore.tmp");
    }

    /**
     * Called from Rust, off the UI thread. Lets the user pick where the backup
     * goes, which needs no storage permission.
     */
    public void openBackupPicker(String fileName) {
        runOnUiThread(() -> {
            Intent intent = new Intent(Intent.ACTION_CREATE_DOCUMENT)
                    .addCategory(Intent.CATEGORY_OPENABLE)
                    .setType("application/octet-stream")
                    .putExtra(Intent.EXTRA_TITLE, fileName);
            startPicker(intent, REQUEST_BACKUP_FILE);
        });
    }

    /** Called from Rust, off the UI thread. Lets the user pick a backup file. */
    public void openRestorePicker() {
        runOnUiThread(() -> {
            // No type filter: file providers disagree on what .age and .json
            // are, and a wrong guess would grey out the user's own backup.
            Intent intent = new Intent(Intent.ACTION_OPEN_DOCUMENT)
                    .addCategory(Intent.CATEGORY_OPENABLE)
                    .setType("*/*");
            startPicker(intent, REQUEST_RESTORE_FILE);
        });
    }

    /**
     * Called from Rust, off the UI thread. Neither screen needs a permission:
     * the app only ever sees the one picture that was picked.
     */
    public void openPhotoPicker() {
        runOnUiThread(() -> {
            if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.TIRAMISU) {
                Intent photos = new Intent(MediaStore.ACTION_PICK_IMAGES).setType("image/*");
                try {
                    startActivityForResult(photos, REQUEST_PHOTO);
                    return;
                } catch (ActivityNotFoundException e) {
                    Log.w("HabitStack", "No photo picker", e);
                }
            }
            Intent files = new Intent(Intent.ACTION_OPEN_DOCUMENT)
                    .addCategory(Intent.CATEGORY_OPENABLE)
                    .setType("image/*");
            startPicker(files, REQUEST_PHOTO);
        });
    }

    /**
     * Called from Rust. Keeps what is on screen out of the list of recent apps,
     * and out of screenshots, while the journal has a passcode.
     */
    public void hideFromRecents(boolean hide) {
        runOnUiThread(() -> {
            if (hide) {
                getWindow().addFlags(WindowManager.LayoutParams.FLAG_SECURE);
            } else {
                getWindow().clearFlags(WindowManager.LayoutParams.FLAG_SECURE);
            }
        });
    }

    /** Called from Rust, like the three below. */
    public boolean isFingerprintAvailable() {
        return Fingerprint.isAvailable(this);
    }

    public void sealWithFingerprint(byte[] journalKey) {
        runOnUiThread(() -> Fingerprint.seal(this, journalKey));
    }

    public void openWithFingerprint(byte[] sealedKey) {
        runOnUiThread(() -> Fingerprint.open(this, sealedKey));
    }

    public void forgetFingerprint() {
        Fingerprint.forget();
    }

    private void startPicker(Intent intent, int request) {
        try {
            startActivityForResult(intent, request);
        } catch (ActivityNotFoundException e) {
            Toast.makeText(this, "No file app available", Toast.LENGTH_LONG).show();
        }
    }

    @Override
    protected void onActivityResult(int requestCode, int resultCode, Intent data) {
        super.onActivityResult(requestCode, resultCode, data);
        Uri file = resultCode == RESULT_OK && data != null ? data.getData() : null;
        // Off the UI thread: the chosen place may be a slow cloud folder.
        if (requestCode == REQUEST_BACKUP_FILE) {
            new Thread(() -> {
                if (file != null) {
                    showMessage(writeBackup(file) ? "Backup saved" : "Backup failed");
                }
                backupTempFile().delete();
            }).start();
        } else if (requestCode == REQUEST_RESTORE_FILE && file != null) {
            new Thread(() -> {
                File copy = copyBackup(file);
                if (copy == null) {
                    showMessage("Could not read the file");
                } else {
                    Reminders.nativeRestoreFilePicked(copy.getAbsolutePath());
                }
            }).start();
        } else if (requestCode == REQUEST_PHOTO && file != null) {
            new Thread(() -> {
                byte[] photo = readPhoto(file);
                if (photo == null) {
                    showMessage("Could not open the photo");
                } else {
                    Reminders.nativePhotoPicked(photo);
                }
            }).start();
        }
    }

    private void showMessage(String text) {
        runOnUiThread(() -> Toast.makeText(this, text, Toast.LENGTH_LONG).show());
    }

    /**
     * Copies a picked backup into the app's own folder, because Rust reads it
     * twice and not every provider allows that. Null when it cannot be read or
     * is clearly not a backup.
     */
    private File copyBackup(Uri source) {
        File copy = restoreTempFile();
        try (InputStream in = getContentResolver().openInputStream(source);
                OutputStream out = new FileOutputStream(copy)) {
            if (in == null) {
                throw new IOException("No data");
            }
            byte[] start = new byte[BACKUP_MAGIC.length];
            int length = 0;
            int count;
            while (length < start.length
                    && (count = in.read(start, length, start.length - length)) != -1) {
                length += count;
            }
            out.write(start, 0, length);
            long limit = Arrays.equals(start, BACKUP_MAGIC) ? Long.MAX_VALUE : MAX_PLAIN_BYTES;
            if (copy(in, out, limit)) {
                return copy;
            }
        } catch (IOException | RuntimeException e) {
            Log.e("HabitStack", "Failed to read backup", e);
        }
        copy.delete();
        return null;
    }

    /** A picked picture in a format Rust can read, or null when that fails. */
    private byte[] readPhoto(Uri source) {
        try {
            return Build.VERSION.SDK_INT >= Build.VERSION_CODES.P
                    ? decodePhoto(source)
                    : readPhotoFile(source);
        } catch (IOException | RuntimeException | OutOfMemoryError e) {
            Log.e("HabitStack", "Failed to read photo", e);
            return null;
        }
    }

    /**
     * Lets Android open the picture, because it knows formats that Rust does
     * not, such as the HEIC many phones take photos in. Turns it upright too.
     */
    @TargetApi(Build.VERSION_CODES.P)
    private byte[] decodePhoto(Uri source) throws IOException {
        Bitmap photo = ImageDecoder.decodeBitmap(
                ImageDecoder.createSource(getContentResolver(), source),
                (decoder, info, unused) -> {
                    // Pictures in graphics memory cannot be written out again.
                    decoder.setAllocator(ImageDecoder.ALLOCATOR_SOFTWARE);
                    Size size = info.getSize();
                    float scale = (float) PHOTO_SIDE
                            / Math.max(size.getWidth(), size.getHeight());
                    if (scale < 1) {
                        decoder.setTargetSize(
                                Math.max(1, Math.round(size.getWidth() * scale)),
                                Math.max(1, Math.round(size.getHeight() * scale)));
                    }
                });
        ByteArrayOutputStream out = new ByteArrayOutputStream();
        // JPEG would turn see-through parts black.
        Bitmap.CompressFormat format = photo.hasAlpha()
                ? Bitmap.CompressFormat.PNG
                : Bitmap.CompressFormat.JPEG;
        photo.compress(format, 95, out);
        photo.recycle();
        return out.toByteArray();
    }

    private byte[] readPhotoFile(Uri source) throws IOException {
        ByteArrayOutputStream out = new ByteArrayOutputStream();
        try (InputStream in = getContentResolver().openInputStream(source)) {
            return in != null && copy(in, out, MAX_PHOTO_BYTES) ? out.toByteArray() : null;
        }
    }

    private boolean writeBackup(Uri target) {
        // Opened first, so a missing backup never empties a file being
        // replaced. "wt" cuts off leftovers when that file was longer.
        try (InputStream in = new FileInputStream(backupTempFile());
                OutputStream out = getContentResolver().openOutputStream(target, "wt")) {
            return out != null && copy(in, out, Long.MAX_VALUE);
        } catch (IOException | RuntimeException e) {
            Log.e("HabitStack", "Failed to write backup", e);
            return false;
        }
    }

    /** Returns false, having stopped early, when there is more than the limit. */
    private static boolean copy(InputStream in, OutputStream out, long limit)
            throws IOException {
        byte[] chunk = new byte[64 * 1024];
        long total = 0;
        int count;
        while ((count = in.read(chunk)) != -1) {
            total += count;
            if (total > limit) {
                return false;
            }
            out.write(chunk, 0, count);
        }
        return true;
    }

    @Override
    protected void onResume() {
        super.onResume();
        Reminders.nativeResumed();
    }

    @Override
    protected void onPause() {
        super.onPause();
        Reminders.nativePaused();
        // Reminders may have been changed in the UI; re-arm on the way out.
        Reminders.scheduleNext(this);
    }
}
