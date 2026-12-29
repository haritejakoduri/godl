package io.github.haritejakoduri.godl;

import android.app.NotificationChannel;
import android.app.NotificationManager;
import android.app.PendingIntent;
import android.app.job.JobInfo;
import android.app.job.JobParameters;
import android.app.job.JobScheduler;
import android.app.job.JobService;
import android.content.BroadcastReceiver;
import android.content.ComponentName;
import android.content.Context;
import android.content.Intent;
import android.content.SharedPreferences;
import android.content.pm.PackageInstaller;
import android.content.pm.PackageManager;
import android.net.ConnectivityManager;
import android.os.Build;
import android.service.notification.StatusBarNotification;
import java.io.File;
import java.io.FileInputStream;
import java.io.FileNotFoundException;
import java.io.FileOutputStream;
import java.io.IOException;
import java.io.InputStream;
import java.io.OutputStream;
import java.net.HttpURLConnection;
import java.net.SocketException;
import java.net.SocketTimeoutException;
import java.net.URL;
import java.net.UnknownHostException;
import java.util.Map;
import java.util.concurrent.ConcurrentHashMap;
import java.util.concurrent.ExecutorService;
import java.util.concurrent.Executors;
import java.util.concurrent.Future;
import org.json.JSONException;
import org.json.JSONObject;

/**
 * Keeps the app itself up to date, as a shop would. Once a day it looks for a newer release, gets the app of that over Wi-Fi and
 * hands it to Android, which only takes one that's signed with the same key as this.
 *
 * From Android 12 on nobody is asked, once the user has let godl install apps: it goes in while godl isn't in use. Before that,
 * Android asks every time, so the user is told that it's there.
 */
public final class Updates extends JobService {
    /** "/latest" there leads to the newest. */
    private static final String RELEASES = "https://github.com/haritejakoduri/godl/releases";
    private static final long MINUTE_MS = 60 * 1000, DAY_MS = 24 * 60 * MINUTE_MS;
    /** To look for one every day, to get it once there's Wi-Fi, and to install it a while after the app was left. */
    private static final int LOOK = 1, GET = 2, INSTALL = 3;
    /** The kind of message that tells of one, and its number: those before it are the service's. */
    private static final String KIND = "updates";
    private static final int MESSAGE = 4;

    /** How far it is, as the page knows it. */
    private static final String NONE = "none", LOOKING = "looking", OUT = "out", GETTING = "getting", READY = "ready", INSTALLING = "installing";

    /** What's kept: whether to do all this unasked, when it last looked, and what it found. */
    private static final String AUTO = "auto", LOOKED = "looked", NEXT = "next", SIZE = "size";
    /** Which version the user has been told of, and which one didn't go in. */
    private static final String TOLD = "told", REFUSED = "refused";
    /** What the new version has to know: whether the user is waiting for it, and whether something is on the way. */
    private static final String WANTED = "wanted", BUSY = "busy";

    /** Does one thing after the other. */
    private static final ExecutorService WORK = Executors.newSingleThreadExecutor();
    /** What Android has started of it. */
    private static final Map<Integer, Future<?>> JOBS = new ConcurrentHashMap<>();
    /** What it's doing, or null, and since when. */
    private static volatile String doing;
    private static volatile long since;
    /** How much of the new version is here, in hundredths. */
    private static volatile int part;
    /** Whether the user is waiting for that, and why the last they wanted didn't work. */
    private static volatile boolean awaited;
    private static volatile String trouble;

    // ---------- how it is ----------

    private static void now(String what) {
        doing = what;
        since = System.currentTimeMillis();
        show();
    }

    private static void over(String wrong) {
        awaited = false;
        trouble = wrong;
        now(null);
    }

    /** Has the page say so, if it's on screen. */
    private static void show() {
        MainActivity w = DaemonService.window;
        if (w != null) {
            w.runOnUiThread(w::version);
        }
    }

    /** What the page shows of it. */
    static JSONObject state(Context c) {
        SharedPreferences p = kept(c);
        String next = next(c);
        boolean auto = p.getBoolean(AUTO, true);
        // Whether it's up to the user, or they're waiting for it.
        boolean ask = awaited || (doing == null && next != null && auto
                && (!silent(c) || next.equals(p.getString(TOLD, null)) || next.equals(p.getString(REFUSED, null))));
        try {
            return new JSONObject()
                    .put("step", doing != null ? doing : next == null ? NONE : app(c, next).isFile() ? READY : OUT)
                    .put("version", next)
                    .put("size", p.getLong(SIZE, 0))
                    .put("part", part)
                    .put("looked", p.getLong(LOOKED, 0) / 1000)
                    .put("auto", auto)
                    .put("allowed", allowed(c))
                    .put("silent", Build.VERSION.SDK_INT >= Build.VERSION_CODES.S)
                    .put("ask", ask)
                    .put("trouble", trouble);
        } catch (JSONException e) {
            throw new IllegalStateException(e);
        }
    }

    private static SharedPreferences kept(Context c) {
        return c.getSharedPreferences("updates", MODE_PRIVATE);
    }

    /** Whether the user has let godl install apps. */
    static boolean allowed(Context c) {
        return c.getPackageManager().canRequestPackageInstalls();
    }

    /** Whether Android will let it go in unasked. */
    private static boolean silent(Context c) {
        return Build.VERSION.SDK_INT >= Build.VERSION_CODES.S && allowed(c);
    }

    /** The version that was found, while it's newer than this. */
    private static String next(Context c) {
        String next = kept(c).getString(NEXT, "");
        return number(next) > number(version(c)) ? next : null;
    }

    private static String version(Context c) {
        try {
            return c.getPackageManager().getPackageInfo(c.getPackageName(), 0).versionName;
        } catch (PackageManager.NameNotFoundException e) {
            throw new IllegalStateException(e);
        }
    }

    /** By which Android knows the newer one: see build-android.sh. */
    private static int number(String version) {
        int all = 0;
        for (String n : version.matches("\\d{1,4}\\.\\d{1,2}\\.\\d{1,2}") ? version.split("\\.") : new String[0]) {
            all = all * 100 + Integer.parseInt(n);
        }
        return all;
    }

    /** Where it's put. The phone's own installer may be handed what's there. */
    private static File app(Context c, String version) {
        File there = c.getExternalCacheDir();
        return new File(there == null ? c.getCacheDir() : there, "godl-" + version + ".apk");
    }

    // ---------- when ----------

    private interface Task {
        /** @return whether it's Android's turn now: what becomes of it is said later */
        boolean run() throws IOException;
    }

    /** @param wanted whether the user is waiting for it, and wants to know what's wrong */
    private static void work(boolean wanted, Task t) {
        if (INSTALLING.equals(doing) && System.currentTimeMillis() - since < MINUTE_MS) {
            return;   // After that, Android is waiting for an answer that the user won't give.
        }
        awaited = wanted;
        String wrong = null;
        try {
            if (t.run()) {
                return;
            }
        } catch (IOException | RuntimeException e) {
            wrong = wanted ? why(e) : trouble;
        }
        over(wrong);
    }

    /** Called when the app comes on screen. Some phones let nothing happen while it isn't. */
    static void opened(Context c) {
        plan(c);
        if (kept(c).getBoolean(AUTO, true)) {
            WORK.execute(() -> work(false, () -> {
                if (Math.abs(System.currentTimeMillis() - kept(c).getLong(LOOKED, 0)) > DAY_MS / 2) {
                    look(c);
                }
                return get(c, false);
            }));
        }
    }

    /** Called when the app isn't on screen and nothing is on the way any more. The user may yet be back in a moment. */
    static void left(Context c) {
        String next = next(c);
        if (next != null && app(c, next).isFile() && silent(c) && kept(c).getBoolean(AUTO, true)) {
            c.getSystemService(JobScheduler.class).schedule(job(c, INSTALL).setMinimumLatency(10 * MINUTE_MS).build());
        }
    }

    /** Called when that changes. The new version goes on with it. */
    static void busy(Context c, boolean is) {
        kept(c).edit().putBoolean(BUSY, is).apply();
    }

    /** Has Android start this every day, whether or not the app is opened. */
    private static void plan(Context c) {
        JobScheduler all = c.getSystemService(JobScheduler.class);
        if (!kept(c).getBoolean(AUTO, true)) {
            for (int id : new int[] {LOOK, GET, INSTALL}) {
                all.cancel(id);
            }
        } else if (all.getPendingJob(LOOK) == null) {
            all.schedule(job(c, LOOK).setPeriodic(DAY_MS).setRequiredNetworkType(JobInfo.NETWORK_TYPE_ANY).build());
        }
    }

    private static JobInfo.Builder job(Context c, int id) {
        return new JobInfo.Builder(id, new ComponentName(c, Updates.class)).setPersisted(true);
    }

    @Override
    public boolean onStartJob(JobParameters job) {
        int id = job.getJobId();
        JOBS.put(id, WORK.submit(() -> {
            work(false, () -> {
                if (id == LOOK) {
                    look(this);
                }
                return get(this, id == GET);
            });
            jobFinished(job, false);   // If that didn't work, there's tomorrow.
        }));
        return true;
    }

    @Override
    public boolean onStopJob(JobParameters job) {
        JOBS.get(job.getJobId()).cancel(true);
        return true;
    }

    /** What the user wants, by way of the page. */
    static void wish(MainActivity w, String what) {
        Context c = w.getApplicationContext();
        switch (what) {
            case "on":
            case "off":
                kept(c).edit().putBoolean(AUTO, what.equals("on")).apply();
                opened(c);
                show();
                break;
            case "look":
                WORK.execute(() -> work(true, () -> {
                    look(c);
                    return kept(c).getBoolean(AUTO, true) && get(c, false);
                }));
                break;
            case "allow":
                w.allow(false);
                break;
            case "install":
                if (allowed(c)) {
                    wanted(c);
                } else {
                    w.allow(true);
                }
                break;
            default:
        }
    }

    /** Gets it over whatever there is, and installs it. */
    static void wanted(Context c) {
        WORK.execute(() -> work(true, () -> {
            String next = next(c);
            if (next == null) {
                return false;
            }
            fetch(c, next);
            install(c, next, true);
            return true;
        }));
    }

    /** Called when the user was asked to let godl install apps, and didn't. */
    static void denied() {
        // After what coming back to the app has started.
        WORK.execute(() -> over("Android needs your OK for that, so nothing has changed."));
    }

    // ---------- finding it, and getting it ----------

    private static void look(Context c) throws IOException {
        now(LOOKING);
        HttpURLConnection h = ask("HEAD", RELEASES + "/latest", null);
        // …/releases/tag/v0.13.0
        String latest = h.getURL().getPath().replaceAll(".*/tag/v", "");
        h.disconnect();
        long size = 0;
        if (number(latest) > number(version(c))) {
            try {
                // Where the files are, a mere HEAD isn't answered.
                h = ask("GET", address(latest), "bytes=0-0");
                String all = h.getHeaderField("Content-Range");
                size = all == null ? h.getContentLengthLong() : Long.parseLong(all.replaceAll(".*/", ""));
                h.disconnect();
            } catch (FileNotFoundException e) {
                latest = "";   // There's no app in that release, or not yet.
            }
        }
        kept(c).edit().putLong(LOOKED, System.currentTimeMillis()).putString(NEXT, latest).putLong(SIZE, size).apply();
    }

    private static String address(String version) {
        return RELEASES + "/download/v" + version + "/godl-" + version + "-android.apk";
    }

    private static HttpURLConnection ask(String method, String address, String range) throws IOException {
        HttpURLConnection h = (HttpURLConnection) new URL(address).openConnection();
        h.setRequestMethod(method);
        h.setRequestProperty("User-Agent", "godl");
        h.setRequestProperty("Accept-Encoding", "identity");   // or there'd be no telling how much is to come
        if (range != null) {
            h.setRequestProperty("Range", range);
        }
        h.setConnectTimeout(20_000);
        h.setReadTimeout(20_000);
        int code = h.getResponseCode();
        if (code == HttpURLConnection.HTTP_OK || code == HttpURLConnection.HTTP_PARTIAL) {
            return h;
        }
        h.disconnect();
        if (code == HttpURLConnection.HTTP_NOT_FOUND) {
            throw new FileNotFoundException("It isn’t there any more. Check again later.");
        }
        throw new IOException("GitHub’s answer was " + code + ". Try again later.");
    }

    /**
     * Goes on with the version that was found as far as that's possible without the user, and tells them if it takes them.
     *
     * @param late whether it has been waiting for Wi-Fi for long enough
     * @return whether it's being installed
     */
    private static boolean get(Context c, boolean late) throws IOException {
        String next = next(c);
        if (next == null || next.equals(kept(c).getString(REFUSED, null))) {
            return false;
        }
        if (!app(c, next).isFile() && c.getSystemService(ConnectivityManager.class).isActiveNetworkMetered()) {
            JobScheduler all = c.getSystemService(JobScheduler.class);
            if (late) {
                tell(c, next, false);
            } else if (all.getPendingJob(GET) == null) {
                all.schedule(job(c, GET).setRequiredNetworkType(JobInfo.NETWORK_TYPE_UNMETERED).setOverrideDeadline(2 * DAY_MS).build());
            }
            return false;
        }
        fetch(c, next);
        if (!silent(c)) {
            tell(c, next, false);
            return false;
        }
        if (inUse(c)) {
            return false;
        }
        install(c, next, false);
        return true;
    }

    private static void fetch(Context c, String version) throws IOException {
        File all = app(c, version), some = new File(all.getPath() + ".part");
        if (all.isFile()) {
            return;
        }
        clean(c);
        part = 0;
        now(GETTING);
        HttpURLConnection h = ask("GET", address(version), null);
        try (InputStream in = h.getInputStream(); FileOutputStream out = new FileOutputStream(some)) {
            long size = h.getContentLengthLong(), done = 0;
            byte[] piece = new byte[1 << 16];
            for (int n; (n = in.read(piece)) > 0;) {
                out.write(piece, 0, n);
                done += n;
                int now = size > 0 ? (int) (done * 100 / size) : 0;
                if (now != part) {
                    part = now;
                    show();
                }
                if (Thread.interrupted()) {
                    throw new IOException("Android stopped it.");
                }
            }
            out.getFD().sync();   // A phone that crashes now would have half of it under its final name.
        } finally {
            h.disconnect();
        }
        if (!some.renameTo(all)) {
            throw new IOException("It can’t be kept on this phone.");
        }
    }

    /** Removes what was got before. */
    private static void clean(Context c) {
        File[] old = app(c, "").getParentFile().listFiles((dir, name) -> name.matches("godl-.*\\.apk(\\.part)?"));
        for (File f : old == null ? new File[0] : old) {
            f.delete();
        }
    }

    // ---------- installing it ----------

    /** Whether the user would miss something: godl itself, or one of its messages, which Android takes away with the old version. */
    private static boolean inUse(Context c) {
        for (StatusBarNotification s : c.getSystemService(NotificationManager.class).getActiveNotifications()) {
            if (s.getId() != MESSAGE) {
                return true;
            }
        }
        return DaemonService.window != null || DaemonService.running;
    }

    private static void install(Context c, String version, boolean wanted) throws IOException {
        now(INSTALLING);
        kept(c).edit().putBoolean(WANTED, wanted).commit();   // before Android stops this app, which is what comes next
        PackageInstaller android = c.getPackageManager().getPackageInstaller();
        for (PackageInstaller.SessionInfo s : android.getMySessions()) {
            android.abandonSession(s.getSessionId());   // The user was asked, and didn't answer.
        }
        File app = app(c, version);
        PackageInstaller.SessionParams p = new PackageInstaller.SessionParams(PackageInstaller.SessionParams.MODE_FULL_INSTALL);
        p.setAppPackageName(c.getPackageName());
        p.setSize(app.length());
        if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.S) {
            p.setRequireUserAction(PackageInstaller.SessionParams.USER_ACTION_NOT_REQUIRED);
        }
        try (PackageInstaller.Session s = android.openSession(android.createSession(p))) {
            try (InputStream in = new FileInputStream(app); OutputStream out = s.openWrite("godl.apk", 0, app.length())) {
                byte[] piece = new byte[1 << 16];
                for (int n; (n = in.read(piece)) > 0;) {
                    out.write(piece, 0, n);
                }
                s.fsync(out);
            }
            // Android adds its answer to this.
            int flags = PendingIntent.FLAG_UPDATE_CURRENT | (Build.VERSION.SDK_INT >= Build.VERSION_CODES.S ? PendingIntent.FLAG_MUTABLE : 0);
            s.commit(PendingIntent.getBroadcast(c, 0, new Intent(c, Said.class), flags).getIntentSender());
        }
    }

    /** Hears what Android has to say to that, and that this is the new version now. */
    public static final class Said extends BroadcastReceiver {
        @Override
        public void onReceive(Context c, Intent i) {
            if (Intent.ACTION_MY_PACKAGE_REPLACED.equals(i.getAction())) {
                updated(c);
                return;
            }
            int status = i.getIntExtra(PackageInstaller.EXTRA_STATUS, PackageInstaller.STATUS_FAILURE);
            boolean wanted = kept(c).getBoolean(WANTED, false);
            if (status == PackageInstaller.STATUS_PENDING_USER_ACTION && wanted && DaemonService.window != null) {
                DaemonService.window.startActivity(i.getParcelableExtra(Intent.EXTRA_INTENT));
                return;
            }
            kept(c).edit().remove(WANTED).apply();
            if (status == PackageInstaller.STATUS_PENDING_USER_ACTION) {
                tell(c, next(c), wanted);
                over(null);
            } else if (status != PackageInstaller.STATUS_SUCCESS) {
                refused(c, wanted, status, i.getStringExtra(PackageInstaller.EXTRA_STATUS_MESSAGE));
            }
        }
    }

    private static void refused(Context c, boolean wanted, int status, String why) {
        String next = next(c);
        if (next == null || (wanted && status == PackageInstaller.STATUS_FAILURE_ABORTED)) {
            over(null);   // It was the user who didn't want it.
            return;
        }
        // It's up to them from now on.
        kept(c).edit().putString(REFUSED, next).apply();
        MainActivity w = DaemonService.window;
        String wrong = null;
        if (status == PackageInstaller.STATUS_FAILURE_STORAGE) {
            wrong = FULL;
        } else if (status == PackageInstaller.STATUS_FAILURE_CONFLICT) {
            wrong = "It’s signed with another key than this godl, so Android doesn’t let it take its place.";
        } else if (status == PackageInstaller.STATUS_FAILURE_INVALID) {
            wrong = "What arrived isn’t in order. Try again.";
            clean(c);
        } else if (wanted && w != null) {
            // Some makers' phones only take apps by way of their own installer.
            w.view(Files.address(c, app(c, next)), next + ".apk", null);
        } else {
            wrong = "Android didn’t take it: " + why;
        }
        over(wanted ? wrong : null);
    }

    /** Called when this is the new version, however it came here. */
    private static void updated(Context c) {
        SharedPreferences p = kept(c);
        boolean wanted = p.getBoolean(WANTED, false);
        p.edit().remove(WANTED).remove(NEXT).remove(TOLD).remove(REFUSED).apply();
        clean(c);
        plan(c);
        boolean stuck = false;
        if (p.getBoolean(BUSY, false)) {
            try {
                c.startForegroundService(new Intent(c, DaemonService.class).setAction(""));
            } catch (IllegalStateException e) {
                stuck = true;   // Android has its reasons, such as saving power.
            }
        }
        if (wanted && Build.VERSION.SDK_INT < Build.VERSION_CODES.Q) {
            c.startActivity(new Intent(c, MainActivity.class).addFlags(Intent.FLAG_ACTIVITY_NEW_TASK));
        } else if (wanted || stuck) {
            // Later versions leave opening it to the user.
            message(c, "godl " + version(c) + " is here", stuck ? "Open it and your downloads go on" : "Tap to open it", null);
        }
    }

    // ---------- telling of it ----------

    private static final String FULL = "There isn’t enough space for it on this phone.";

    /** Tells the user that it's up to them, once for each version unless it's to be again. */
    private static void tell(Context c, String version, boolean again) {
        SharedPreferences p = kept(c);
        if (version == null || (version.equals(p.getString(TOLD, null)) && !again)) {
            return;
        }
        p.edit().putString(TOLD, version).apply();
        // Otherwise the page does.
        if (DaemonService.window == null) {
            String size = app(c, version).isFile() ? "" : Math.round(p.getLong(SIZE, 0) / 1048576.0) + " MiB. ";
            message(c, "godl " + version + " is out", size + "Tap to update", MainActivity.UPDATE);
        }
    }

    private static void message(Context c, String title, String text, String does) {
        NotificationManager all = c.getSystemService(NotificationManager.class);
        all.createNotificationChannel(new NotificationChannel(KIND, "Updates", NotificationManager.IMPORTANCE_DEFAULT));
        all.notify(MESSAGE, DaemonService.message(c, KIND, title, text)
                .setContentIntent(DaemonService.app(c, MESSAGE, does, null))
                .setAutoCancel(true)
                .build());
    }

    private static String why(Exception e) {
        if (e instanceof UnknownHostException || e instanceof SocketException || e instanceof SocketTimeoutException) {
            return "GitHub can’t be reached. Is this phone online?";
        }
        String why = e.getMessage() == null ? e.toString() : e.getMessage();
        return why.contains("space") ? FULL : why;   // "No space left on device", and what Android says before that
    }
}
