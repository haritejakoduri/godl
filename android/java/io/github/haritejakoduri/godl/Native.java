package io.github.haritejakoduri.godl;

import android.content.Context;
import android.graphics.Bitmap;
import android.net.ConnectivityManager;
import android.os.Environment;
import android.system.ErrnoException;
import android.system.Os;
import java.io.File;
import java.io.FileOutputStream;
import java.io.IOException;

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
            Thread frames = new Thread(Native::frames, "frames");
            frames.setPriority(Thread.MIN_PRIORITY);
            frames.start();
            // Before anything starts that mustn't on mobile data.
            network(app.getSystemService(ConnectivityManager.class).isActiveNetworkMetered());
        }
        return start(app);
    }

    /** Makes the pictures of films that the library shows, one after another. */
    private static void frames() {
        while (true) {
            // Where it goes, which has no line break in it, and the film.
            String[] next = nextFrame().split("\n", 2);
            try {
                Bitmap picture = DaemonService.picture(next[1]);
                if (picture != null) {
                    try (FileOutputStream out = new FileOutputStream(next[0])) {
                        picture.compress(Bitmap.CompressFormat.JPEG, 80, out);
                    }
                }
            } catch (IOException | RuntimeException | OutOfMemoryError e) {
                // It has none, then.
            }
            frameMade(next[0]);
        }
    }

    /** Waits for something to make a picture of. */
    private static native String nextFrame();

    private static native void frameMade(String out);

    private static native String start(Context app);

    /** What the message says that stays while there's something to do, as JSON. Empty if godl can't say. */
    static native String status();

    /** Resumes, or pauses, every download. */
    static native void all(boolean go);

    /** Tries again one that failed. */
    static native void again(String job);

    /** Says whether the network is one that costs, as mobile data does. */
    static native void network(boolean metered);

    /** Has it start what's due by now. */
    static native void look();

    /** Ends the sharing of a folder. */
    static native void unshare();

    /** The downloads that have come to an end since the last call, as JSON. */
    static native String ended();

    /** When to look for new videos of those that are followed, in Unix time, or 0. */
    static native long followDue();

    /** Looks for them if it's time to. Takes as long as that takes. */
    static native void follow();
}
