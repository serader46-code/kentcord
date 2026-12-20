package kz.kentcord;

import android.Manifest;
import android.app.Notification;
import android.app.NotificationChannel;
import android.app.NotificationManager;
import android.app.PendingIntent;
import android.content.Intent;
import android.content.pm.PackageManager;
import android.database.Cursor;
import android.net.Uri;
import android.os.Build;
import android.os.Bundle;
import android.provider.OpenableColumns;
import android.view.View;
import android.webkit.MimeTypeMap;
import androidx.core.content.FileProvider;
import androidx.core.graphics.Insets;
import androidx.core.view.ViewCompat;
import androidx.core.view.WindowCompat;
import androidx.core.view.WindowInsetsCompat;
import com.google.androidgamesdk.GameActivity;
import java.io.File;
import java.io.FileOutputStream;
import java.io.InputStream;
import java.io.OutputStream;
import java.util.ArrayList;

public class MainActivity extends GameActivity {
    static {
        System.loadLibrary("kentcord_core");
    }

    private static final int REQ_PICK = 42;
    private static final String CH_MSG = "messages";
    private static final String CH_CALL = "calls";
    private volatile String picked = null;

    @Override
    protected void onCreate(Bundle savedInstanceState) {
        super.onCreate(savedInstanceState);
        // Keep the app between the status bar and the keyboard: shrink the view by system bar + IME insets.
        WindowCompat.setDecorFitsSystemWindows(getWindow(), false);
        View root = getWindow().getDecorView();
        ViewCompat.setOnApplyWindowInsetsListener(root, (v, insets) -> {
            Insets bars = insets.getInsets(WindowInsetsCompat.Type.systemBars() | WindowInsetsCompat.Type.ime());
            v.setPadding(bars.left, bars.top, bars.right, bars.bottom);
            return WindowInsetsCompat.CONSUMED;
        });
        createChannels();
    }

    @Override
    protected void onResume() {
        super.onResume();
        // Ask for microphone + notifications every time the app opens until they're allowed.
        ArrayList<String> need = new ArrayList<>();
        if (checkSelfPermission(Manifest.permission.RECORD_AUDIO) != PackageManager.PERMISSION_GRANTED) {
            need.add(Manifest.permission.RECORD_AUDIO);
        }
        if (Build.VERSION.SDK_INT >= 33 && checkSelfPermission("android.permission.POST_NOTIFICATIONS") != PackageManager.PERMISSION_GRANTED) {
            need.add("android.permission.POST_NOTIFICATIONS");
        }
        if (!need.isEmpty()) {
            requestPermissions(need.toArray(new String[0]), 1);
        }
    }

    @Override
    public void onBackPressed() {
        // Don't kill the app (and the voice call) on the system back button — just go to background.
        moveTaskToBack(true);
    }

    // ---------------- notifications (called from Rust) ----------------
    private void createChannels() {
        if (Build.VERSION.SDK_INT < 26) return;
        NotificationManager nm = getSystemService(NotificationManager.class);
        NotificationChannel msg = new NotificationChannel(CH_MSG, "Сообщения", NotificationManager.IMPORTANCE_HIGH);
        msg.setDescription("Сообщения от друзей и с серверов");
        nm.createNotificationChannel(msg);
        NotificationChannel call = new NotificationChannel(CH_CALL, "Звонки", NotificationManager.IMPORTANCE_HIGH);
        call.setDescription("Входящие звонки");
        call.setSound(null, null); // the app plays its own ringtone
        call.enableVibration(true);
        call.setVibrationPattern(new long[] {0, 600, 400, 600, 400, 600});
        nm.createNotificationChannel(call);
    }

    public void notifyMsg(String title, String text, int id, boolean isCall) {
        try {
            Intent open = new Intent(this, MainActivity.class);
            open.addFlags(Intent.FLAG_ACTIVITY_SINGLE_TOP | Intent.FLAG_ACTIVITY_REORDER_TO_FRONT);
            PendingIntent pi = PendingIntent.getActivity(this, id, open, PendingIntent.FLAG_IMMUTABLE | PendingIntent.FLAG_UPDATE_CURRENT);
            Notification.Builder b = Build.VERSION.SDK_INT >= 26
                    ? new Notification.Builder(this, isCall ? CH_CALL : CH_MSG)
                    : new Notification.Builder(this);
            b.setContentTitle(title)
                    .setContentText(text)
                    .setSmallIcon(isCall ? android.R.drawable.sym_call_incoming : android.R.drawable.sym_action_chat)
                    .setContentIntent(pi)
                    .setAutoCancel(true)
                    .setStyle(new Notification.BigTextStyle().bigText(text));
            if (isCall) {
                b.setCategory(Notification.CATEGORY_CALL).setOngoing(true).setFullScreenIntent(pi, true);
            } else {
                b.setCategory(Notification.CATEGORY_MESSAGE);
            }
            getSystemService(NotificationManager.class).notify(id, b.build());
        } catch (Exception ignored) {
        }
    }

    public void cancelNotify(int id) {
        try {
            getSystemService(NotificationManager.class).cancel(id);
        } catch (Exception ignored) {
        }
    }

    // ---------------- file picking (called from Rust) ----------------
    public void pickFile(boolean imagesOnly) {
        runOnUiThread(() -> {
            try {
                Intent i = new Intent(Intent.ACTION_GET_CONTENT);
                i.addCategory(Intent.CATEGORY_OPENABLE);
                i.setType(imagesOnly ? "image/*" : "*/*");
                if (!imagesOnly) {
                    i.putExtra(Intent.EXTRA_MIME_TYPES, new String[] {"image/*", "video/*", "audio/*", "application/*", "text/*"});
                }
                startActivityForResult(Intent.createChooser(i, imagesOnly ? "Выбери картинку" : "Выбери фото, видео или файл"), REQ_PICK);
            } catch (Exception ignored) {
            }
        });
    }

    public String takePicked() {
        String p = picked;
        picked = null;
        return p;
    }

    @Override
    protected void onActivityResult(int requestCode, int resultCode, Intent data) {
        super.onActivityResult(requestCode, resultCode, data);
        if (requestCode != REQ_PICK || resultCode != RESULT_OK || data == null || data.getData() == null) return;
        final Uri uri = data.getData();
        new Thread(() -> {
            try {
                String name = displayName(uri);
                File dir = new File(getFilesDir(), "picked");
                dir.mkdirs();
                File out = new File(dir, name);
                try (InputStream in = getContentResolver().openInputStream(uri); OutputStream os = new FileOutputStream(out)) {
                    byte[] buf = new byte[64 * 1024];
                    int n;
                    long total = 0;
                    while ((n = in.read(buf)) > 0) {
                        os.write(buf, 0, n);
                        total += n;
                        if (total > 60L * 1024 * 1024) break; // way over the limit anyway
                    }
                }
                picked = out.getAbsolutePath();
            } catch (Exception ignored) {
            }
        }).start();
    }

    private String displayName(Uri uri) {
        String name = null;
        try (Cursor c = getContentResolver().query(uri, null, null, null, null)) {
            if (c != null && c.moveToFirst()) {
                int idx = c.getColumnIndex(OpenableColumns.DISPLAY_NAME);
                if (idx >= 0) name = c.getString(idx);
            }
        } catch (Exception ignored) {
        }
        if (name == null || name.isEmpty()) {
            String ext = MimeTypeMap.getSingleton().getExtensionFromMimeType(getContentResolver().getType(uri));
            name = "file_" + System.currentTimeMillis() + (ext != null ? "." + ext : "");
        }
        return name.replace('/', '_');
    }

    // ---------------- opening downloaded files (called from Rust) ----------------
    public void openFile(String path, String mime) {
        runOnUiThread(() -> {
            try {
                File f = new File(path);
                Uri uri = FileProvider.getUriForFile(this, getPackageName() + ".files", f);
                Intent i = new Intent(Intent.ACTION_VIEW);
                i.setDataAndType(uri, (mime == null || mime.isEmpty()) ? "*/*" : mime);
                i.addFlags(Intent.FLAG_GRANT_READ_URI_PERMISSION | Intent.FLAG_ACTIVITY_NEW_TASK);
                startActivity(Intent.createChooser(i, "Открыть"));
            } catch (Exception ignored) {
            }
        });
    }
}
