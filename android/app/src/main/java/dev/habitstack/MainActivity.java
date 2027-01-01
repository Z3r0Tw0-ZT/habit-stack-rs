package dev.habitstack;

import android.Manifest;
import android.app.NativeActivity;
import android.content.ActivityNotFoundException;
import android.content.Intent;
import android.content.pm.PackageManager;
import android.graphics.Insets;
import android.net.Uri;
import android.os.Build;
import android.os.Bundle;
import android.util.Log;
import android.view.View;
import android.view.WindowInsets;
import android.widget.Toast;

import java.io.ByteArrayOutputStream;
import java.io.IOException;
import java.io.InputStream;
import java.io.OutputStream;
import java.nio.charset.StandardCharsets;

/**
 * Slint draws into the NativeActivity; this subclass asks for the notification
 * permission, keeps the rolling alarm armed whenever the app is opened (which is
 * also when reminders may have been edited), and saves and opens backup files.
 */
public class MainActivity extends NativeActivity {
    private static final int REQUEST_NOTIFICATIONS = 2001;
    private static final int REQUEST_BACKUP_FILE = 2002;
    private static final int REQUEST_RESTORE_FILE = 2003;
    /** Far above any real backup; stops a wrongly picked video filling memory. */
    private static final int MAX_RESTORE_BYTES = 50 * 1024 * 1024;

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

    /**
     * Called from Rust, off the UI thread. Lets the user pick where the backup
     * goes, which needs no storage permission.
     */
    public void openBackupPicker(String fileName) {
        runOnUiThread(() -> {
            Intent intent = new Intent(Intent.ACTION_CREATE_DOCUMENT)
                    .addCategory(Intent.CATEGORY_OPENABLE)
                    .setType("application/json")
                    .putExtra(Intent.EXTRA_TITLE, fileName);
            startPicker(intent, REQUEST_BACKUP_FILE);
        });
    }

    /** Called from Rust, off the UI thread. Lets the user pick a backup file. */
    public void openRestorePicker() {
        runOnUiThread(() -> {
            // Some file providers do not know .json and report a general type.
            Intent intent = new Intent(Intent.ACTION_OPEN_DOCUMENT)
                    .addCategory(Intent.CATEGORY_OPENABLE)
                    .setType("*/*")
                    .putExtra(Intent.EXTRA_MIME_TYPES, new String[] {
                            "application/json", "text/plain", "application/octet-stream"});
            startPicker(intent, REQUEST_RESTORE_FILE);
        });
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
        if (resultCode != RESULT_OK || data == null || data.getData() == null) {
            return;
        }
        Uri file = data.getData();
        // Off the UI thread: the chosen place may be a slow cloud folder.
        if (requestCode == REQUEST_BACKUP_FILE) {
            new Thread(() -> showMessage(
                    writeBackup(file) ? "Backup saved" : "Backup failed")).start();
        } else if (requestCode == REQUEST_RESTORE_FILE) {
            new Thread(() -> {
                String text = readBackup(file);
                if (text == null) {
                    showMessage("Could not read the file");
                } else {
                    Reminders.nativeRestoreFileLoaded(text);
                }
            }).start();
        }
    }

    private void showMessage(String text) {
        runOnUiThread(() -> Toast.makeText(this, text, Toast.LENGTH_LONG).show());
    }

    /** The file's text, or null when it cannot be read or is far too large. */
    private String readBackup(Uri source) {
        try (InputStream in = getContentResolver().openInputStream(source)) {
            if (in == null) {
                return null;
            }
            ByteArrayOutputStream bytes = new ByteArrayOutputStream();
            byte[] chunk = new byte[64 * 1024];
            int count;
            while ((count = in.read(chunk)) != -1) {
                if (bytes.size() + count > MAX_RESTORE_BYTES) {
                    return null;
                }
                bytes.write(chunk, 0, count);
            }
            return new String(bytes.toByteArray(), StandardCharsets.UTF_8);
        } catch (IOException | RuntimeException e) {
            Log.e("HabitStack", "Failed to read backup", e);
            return null;
        }
    }

    private boolean writeBackup(Uri target) {
        // Read first, so a failure here never empties a file being replaced.
        String json = Reminders.nativeBackupJson(Reminders.filesDir(this));
        if (json == null) {
            return false;
        }
        // "wt" cuts off leftovers when the user picks an existing, longer file.
        try (OutputStream out = getContentResolver().openOutputStream(target, "wt")) {
            if (out == null) {
                return false;
            }
            out.write(json.getBytes(StandardCharsets.UTF_8));
            return true;
        } catch (IOException | RuntimeException e) {
            Log.e("HabitStack", "Failed to write backup", e);
            return false;
        }
    }

    @Override
    protected void onPause() {
        super.onPause();
        // Reminders may have been changed in the UI; re-arm on the way out.
        Reminders.scheduleNext(this);
    }
}
