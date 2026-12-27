package io.github.haritejakoduri.godl;

import android.content.Context;
import android.os.Environment;
import android.system.ErrnoException;
import android.system.Os;
import java.io.File;

/** godl itself: src/android.rs. */
final class Native {
    private static boolean loaded;

    /** Starts the daemon if need be. Returns its page's address; a username and password may follow, on lines of their own. */
    static synchronized String open(Context context) throws ErrnoException {
        Context app = context.getApplicationContext();
        if (!loaded) {
            File downloads = Environment.getExternalStoragePublicDirectory(Environment.DIRECTORY_DOWNLOADS);
            Os.setenv("HOME", app.getFilesDir().getPath(), true);
            Os.setenv("TMPDIR", app.getCacheDir().getPath(), true);
            Os.setenv("GODL_DATA_DIR", new File(app.getFilesDir(), "godl").getPath(), true);
            Os.setenv("GODL_DOWNLOADS_DIR", new File(downloads, "godl").getPath(), true);
            Os.setenv("GODL_SOCKET_PATH", new File(app.getCacheDir(), "godl.sock").getPath(), true);
            Os.setenv("GODL_NO_TRAY", "1", true);
            // yt-dlp and what it needs: scripts/android-parts.sh.
            Os.setenv("GODL_APK", app.getApplicationInfo().sourceDir, true);
            Os.setenv("GODL_NATIVE_DIR", app.getApplicationInfo().nativeLibraryDir, true);
            Os.setenv("LD_LIBRARY_PATH", app.getApplicationInfo().nativeLibraryDir, true);
            System.loadLibrary("godl");
            loaded = true;
        }
        return start(app);
    }

    private static native String start(Context app);

    /** How many downloads aren't finished, or -1 if that's unknown. */
    static native int active();

    /** The files finished since the last call, each on a line of its own. */
    static native String finished();
}
