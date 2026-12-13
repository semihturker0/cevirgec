package io.github.semihturker0.cevirgec;

import android.app.NativeActivity;
import android.content.Intent;
import android.database.Cursor;
import android.net.Uri;
import android.os.Bundle;
import android.provider.OpenableColumns;

import java.io.File;
import java.io.FileOutputStream;
import java.io.InputStream;
import java.io.OutputStream;

/**
 * Android's NativeActivity (which runs the Rust app), plus the two things it
 * cannot do alone: the system file picker and "Share → çevirgeç". Both hand
 * their result to Rust through a native method.
 */
public class MainActivity extends NativeActivity {
    static {
        // NativeActivity loads the library too, but only this registers its
        // native methods (Java_..._MainActivity_*) with Java.
        System.loadLibrary("cevirgec_android");
    }

    private static final int PICK_TEXT = 1;
    /** A little over the app's text limit (import::MAX_TEXT_BYTES), so a
     * larger file is still reported as too large, not cut silently. */
    private static final int MAX_BYTES = 400_000 + 4;

    /** A copy of the picked file, or "" when it could not be read. */
    private static native void nativeTextFile(String path);

    private static native void nativeSharedText(String title, String text);

    @Override
    protected void onCreate(Bundle state) {
        super.onCreate(state);
        if (state == null) {
            shared(getIntent());
        }
    }

    /** Sharing while the app is open (launchMode singleTask). */
    @Override
    protected void onNewIntent(Intent intent) {
        super.onNewIntent(intent);
        setIntent(intent);
        shared(intent);
    }

    private void shared(Intent intent) {
        if (intent == null || !Intent.ACTION_SEND.equals(intent.getAction())) {
            return;
        }
        String text = intent.getStringExtra(Intent.EXTRA_TEXT);
        if (text == null || text.trim().isEmpty()) {
            return;
        }
        String title = intent.getStringExtra(Intent.EXTRA_SUBJECT);
        nativeSharedText(title == null ? "" : title, text);
    }

    /** Called from Rust, on its own thread. */
    public void openTextFile() {
        runOnUiThread(new Runnable() {
            @Override
            public void run() {
                Intent pick = new Intent(Intent.ACTION_OPEN_DOCUMENT);
                pick.addCategory(Intent.CATEGORY_OPENABLE);
                // Subtitle files have no MIME type Android knows reliably;
                // the app checks what it got.
                pick.setType("*/*");
                try {
                    startActivityForResult(pick, PICK_TEXT);
                } catch (RuntimeException e) {
                    nativeTextFile("");
                }
            }
        });
    }

    @Override
    protected void onActivityResult(int request, int result, Intent data) {
        super.onActivityResult(request, result, data);
        if (request != PICK_TEXT || result != RESULT_OK || data == null || data.getData() == null) {
            return;
        }
        final Uri uri = data.getData();
        // A document can live in the cloud: read it off the UI thread.
        new Thread(new Runnable() {
            @Override
            public void run() {
                String path = copy(uri);
                nativeTextFile(path == null ? "" : path);
            }
        }).start();
    }

    /** Copies the document into the cache, keeping its name (the app reads
     * the format from it), and returns the copy's path. */
    private String copy(Uri uri) {
        File dir = new File(getCacheDir(), "import");
        if (!dir.isDirectory() && !dir.mkdirs()) {
            return null;
        }
        File[] old = dir.listFiles();
        if (old != null) {
            for (File f : old) {
                f.delete();
            }
        }
        File out = new File(dir, displayName(uri));
        try (InputStream in = getContentResolver().openInputStream(uri);
             OutputStream os = new FileOutputStream(out)) {
            if (in == null) {
                return null;
            }
            byte[] buffer = new byte[16 * 1024];
            int total = 0;
            int n;
            while (total < MAX_BYTES && (n = in.read(buffer, 0, Math.min(buffer.length, MAX_BYTES - total))) > 0) {
                os.write(buffer, 0, n);
                total += n;
            }
            return out.getPath();
        } catch (Exception e) {
            return null;
        }
    }

    private String displayName(Uri uri) {
        String name = null;
        try (Cursor c = getContentResolver().query(uri, new String[] {OpenableColumns.DISPLAY_NAME}, null, null, null)) {
            if (c != null && c.moveToFirst()) {
                name = c.getString(0);
            }
        } catch (Exception e) {
            // No name: fall back below.
        }
        if (name == null || name.isEmpty()) {
            name = "text.txt";
        }
        // A file name, never a path (nor "..").
        name = name.replace('/', '_').replace('\\', '_');
        return name.startsWith(".") ? "_" + name : name;
    }
}
