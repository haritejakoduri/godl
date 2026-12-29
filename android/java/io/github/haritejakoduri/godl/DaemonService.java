package io.github.haritejakoduri.godl;

import android.app.AlarmManager;
import android.app.Notification;
import android.app.NotificationChannel;
import android.app.NotificationManager;
import android.app.PendingIntent;
import android.app.Service;
import android.content.Context;
import android.content.Intent;
import android.content.pm.ServiceInfo;
import android.graphics.Bitmap;
import android.graphics.BitmapFactory;
import android.media.MediaMetadataRetriever;
import android.media.MediaScannerConnection;
import android.net.ConnectivityManager;
import android.net.Network;
import android.net.NetworkCapabilities;
import android.net.wifi.WifiManager;
import android.os.Build;
import android.os.IBinder;
import android.os.PowerManager;
import android.service.notification.StatusBarNotification;
import java.io.File;
import java.util.ArrayList;
import java.util.LinkedHashMap;
import java.util.List;
import java.util.Map;
import java.util.concurrent.ExecutorService;
import java.util.concurrent.Executors;
import org.json.JSONArray;
import org.json.JSONException;
import org.json.JSONObject;

/**
 * Keeps downloads going while the app isn't on screen, and tells of them. Goes away by itself once there are none and the app has
 * been left; the phone is kept awake only while there are some.
 */
public final class DaemonService extends Service {
    /** The kinds of messages: of what's on the way, of what's here, and of what isn't going to be. */
    private static final String GOING = "downloads", READY = "ready", FAILED = "failed";
    /** The message that stays while there's something to do. Of the others there's one for each download, and a heading for several. */
    private static final int ONGOING = 1, ONE = 2, HEADING = 3;
    private static final String PAUSE = "pause", RESUME = "resume", AGAIN = "again", UNSHARE = "unshare", DUE = "due";
    private static final long EVERY_MS = 3000, WATCHED_MS = 1000;
    /** How many times in a row there has to be nothing to do. */
    private static final int IDLE = 3;
    /** How long the phone is kept awake for something that's due to start. */
    private static final long DUE_MS = 30_000;
    private static final int PICTURE_PX = 512;

    private static final ExecutorService PICTURES = Executors.newSingleThreadExecutor();
    /** Is notified when there may be something new to say. */
    private static final Object TURN = new Object();
    /** The app's window, while it's on screen. */
    static volatile MainActivity window;
    /** Whether this is there. A new version of godl waits until it isn't. */
    static volatile boolean running;

    private volatile boolean stopped;
    /** Whether it was here that everything was paused: then it's here that it can be resumed. */
    private volatile boolean pausedHere;
    /** Whether Android has been told that this mustn't be stopped, which takes a message. */
    private boolean inFront;
    /** When the phone is to wake up for a download that waits, in Unix time, or 0. */
    private long alarm;
    private ConnectivityManager.NetworkCallback network;
    private volatile JSONObject last = new JSONObject();
    private PowerManager.WakeLock awake;
    private WifiManager.WifiLock wifi;
    /** Lets through what TVs answer, which is only looked for from the app's window. */
    private WifiManager.MulticastLock nearby;
    private NotificationManager messages;

    /** Called when the app comes on screen, and with null when it goes. */
    static void seen(Context c, MainActivity w) {
        window = w;
        if (w != null) {
            // The app shows it all now.
            c.getSystemService(NotificationManager.class).cancelAll();
            Intent i = new Intent(c, DaemonService.class);
            try {
                c.startService(i);
            } catch (IllegalStateException e) {
                // Not quite on screen yet, going by Android.
                c.startForegroundService(i.setAction(""));
            }
        }
        synchronized (TURN) {
            TURN.notifyAll();
        }
    }

    @Override
    public void onCreate() {
        running = true;
        messages = getSystemService(NotificationManager.class);
        messages.createNotificationChannel(new NotificationChannel(GOING, "On the way", NotificationManager.IMPORTANCE_LOW));
        messages.createNotificationChannel(new NotificationChannel(READY, "Ready to open", NotificationManager.IMPORTANCE_DEFAULT));
        messages.createNotificationChannel(new NotificationChannel(FAILED, "Didn’t arrive", NotificationManager.IMPORTANCE_DEFAULT));
        awake = getSystemService(PowerManager.class).newWakeLock(PowerManager.PARTIAL_WAKE_LOCK, "godl:downloads");
        WifiManager wlan = (WifiManager) getApplicationContext().getSystemService(Context.WIFI_SERVICE);
        wifi = wlan.createWifiLock(WifiManager.WIFI_MODE_FULL_HIGH_PERF, "godl:downloads");
        nearby = wlan.createMulticastLock("godl:tv");
        nearby.setReferenceCounted(false);
        new Thread(this::watch, "watch").start();
    }

    /** @param intent has an action when it comes from a message, and is null if Android had to kill the app: godl then picks up where it was. */
    @Override
    public int onStartCommand(Intent intent, int flags, int id) {
        String action = intent == null ? "" : intent.getAction();
        if (action != null) {
            front();   // Android gives it five seconds for that
        }
        if (action != null && !action.isEmpty()) {
            String job = intent.getStringExtra(MainActivity.JOB);
            pausedHere = PAUSE.equals(action);
            if (DUE.equals(action)) {
                getSystemService(PowerManager.class).newWakeLock(PowerManager.PARTIAL_WAKE_LOCK, "godl:due").acquire(DUE_MS);
            }
            if (job != null) {
                messages.cancel(job, ONE);
            }
            new Thread(() -> {
                try {
                    Native.open(this);
                    switch (action) {
                        case AGAIN: Native.again(job); break;
                        case DUE: Native.look(); break;
                        case UNSHARE: Native.unshare(); break;
                        default: Native.all(RESUME.equals(action));
                    }
                } catch (Exception | UnsatisfiedLinkError e) {
                    // The message goes on saying what's true.
                }
                synchronized (TURN) {
                    TURN.notifyAll();
                }
            }, action).start();
        }
        return START_STICKY;
    }

    private void watch() {
        try {
            Native.open(this);
        } catch (Exception | UnsatisfiedLinkError e) {
            // The app shows why, when it's opened.
            stopSelf();
            return;
        }
        network = new ConnectivityManager.NetworkCallback() {
            @Override
            public void onCapabilitiesChanged(Network n, NetworkCapabilities c) {
                Native.network(!c.hasCapability(NetworkCapabilities.NET_CAPABILITY_NOT_METERED));
            }
        };
        getSystemService(ConnectivityManager.class).registerDefaultNetworkCallback(network);
        String said = "";
        int was = -1;
        for (int idle = 0; !stopped && idle <= IDLE;) {
            MainActivity w = window;
            String now = Native.status();
            JSONObject status = parse(now);
            // -1 if godl can't say, as while it stops.
            int busy = status.optInt("busy", -1);
            // While all there is waits for its time, the phone may sleep.
            long waits = status.optLong("waits");
            hold(busy > 0 && waits == 0);
            wake(busy > 0 ? Math.max(waits, 0) : 0);
            hear(w != null);
            if (busy > 0 && !now.equals(said)) {
                said = now;
                last = status;
                front();
            } else if (busy == 0) {
                said = "";
                last = status;
                back();
            }
            if (busy >= 0 && was != Math.min(busy, 1)) {
                was = Math.min(busy, 1);
                Updates.busy(this, busy > 0);
            }
            news(Native.ended());
            Follows.plan(this);
            if (busy > 0 && w != null) {
                w.runOnUiThread(w::mayTell);
            }
            idle = busy > 0 || w != null ? 0 : idle + 1;
            synchronized (TURN) {
                try {
                    TURN.wait(w != null && !inFront ? WATCHED_MS : EVERY_MS);
                } catch (InterruptedException e) {
                    return;
                }
            }
        }
        stopSelf();
    }

    /** Has Android wake the phone at a time, about, or no more if it's 0. */
    private void wake(long at) {
        if (at == alarm) {
            return;
        }
        alarm = at;
        AlarmManager alarms = getSystemService(AlarmManager.class);
        if (at > 0) {
            alarms.setAndAllowWhileIdle(AlarmManager.RTC_WAKEUP, at * 1000, does(DUE, null));
        } else {
            alarms.cancel(does(DUE, null));
        }
    }

    private static JSONObject parse(String json) {
        try {
            return new JSONObject(json);
        } catch (JSONException e) {
            return new JSONObject();
        }
    }

    private synchronized void hold(boolean on) {
        if (on && !stopped && !awake.isHeld()) {
            awake.acquire();
            wifi.acquire();
        } else if ((!on || stopped) && awake.isHeld()) {
            awake.release();
            wifi.release();
        }
    }

    private synchronized void hear(boolean on) {
        if (on && !stopped) {
            nearby.acquire();
        } else {
            nearby.release();
        }
    }

    /** Shows what's going on, by which Android knows not to stop it. */
    private synchronized void front() {
        if (stopped) {
            return;
        }
        Notification n = ongoing(true);
        if (inFront) {
            messages.notify(ONGOING, n);
            return;
        }
        try {
            if (Build.VERSION.SDK_INT >= 34) {
                startForeground(ONGOING, n, ServiceInfo.FOREGROUND_SERVICE_TYPE_SPECIAL_USE);
            } else {
                startForeground(ONGOING, n);
            }
            inFront = true;
        } catch (IllegalStateException e) {
            // Newer versions don't allow it once the app has been left for a while. It goes on for as long as they let it.
        }
    }

    /** Takes that away when there's nothing to do any more. */
    private synchronized void back() {
        if (!inFront) {
            return;
        }
        inFront = false;
        boolean stay = pausedHere && window == null && last.optBoolean("can_resume");
        stopForeground(stay ? STOP_FOREGROUND_DETACH : STOP_FOREGROUND_REMOVE);
        if (stay) {
            messages.notify(ONGOING, ongoing(false));
        }
    }

    /** @param on whether it's there to stay, or can be swiped away */
    private Notification ongoing(boolean on) {
        JSONObject s = last;
        Notification.Builder b = message(this, GOING, s.optString("title", "Starting…"), s.optString("text"))
                .setContentIntent(app(this, ONGOING, null, null))
                .setCategory(Notification.CATEGORY_PROGRESS)
                .setShowWhen(false)
                .setOnlyAlertOnce(true)
                .setOngoing(on);
        if (Build.VERSION.SDK_INT >= 31) {
            b.setForegroundServiceBehavior(Notification.FOREGROUND_SERVICE_IMMEDIATE);
        }
        if (s.optBoolean("moving")) {
            int part = s.optInt("part", -1);
            b.setProgress(1000, Math.max(part, 0), part < 0);
        }
        if (s.has("again") && !s.isNull("again")) {
            button(b, "Try now", does(AGAIN, s.optString("again")));
        } else if (s.optBoolean("can_pause")) {
            button(b, "Pause all", does(PAUSE, null));
        } else if (s.optBoolean("can_resume")) {
            button(b, "Resume all", does(RESUME, null));
        }
        if (s.optBoolean("sharing")) {
            button(b, "Stop sharing", does(UNSHARE, null));
        }
        if (s.length() > 0) {
            button(b, "Add", app(this, ONGOING, MainActivity.ADD, null));
        }
        return b.build();
    }

    static Notification.Builder message(Context c, String kind, String title, String text) {
        return new Notification.Builder(c, kind).setSmallIcon(R.drawable.status).setColor(c.getColor(R.color.water))
                .setContentTitle(title).setContentText(text);
    }

    private static void button(Notification.Builder b, String label, PendingIntent does) {
        b.addAction(new Notification.Action.Builder(null, label, does).build());
    }

    /** Has this do something, even if it has stopped since. */
    private PendingIntent does(String what, String job) {
        Intent i = new Intent(this, DaemonService.class).setAction(what).putExtra(MainActivity.JOB, job);
        return PendingIntent.getForegroundService(this, number(job), i, PendingIntent.FLAG_IMMUTABLE | PendingIntent.FLAG_UPDATE_CURRENT);
    }

    /** Opens the app, for one of the things it does there with a download. */
    static PendingIntent app(Context c, int n, String does, String job) {
        Intent i = new Intent(c, MainActivity.class).setAction(does).putExtra(MainActivity.JOB, job);
        return PendingIntent.getActivity(c, n, i, PendingIntent.FLAG_IMMUTABLE | PendingIntent.FLAG_UPDATE_CURRENT);
    }

    /** What a message does needs a number of its own, or it'd be the same for all of them. */
    private static int number(String job) {
        return job == null ? 0 : job.hashCode();
    }

    /** Tells of each download that has come to an end: the gallery of its files, and the user. */
    private void news(String json) {
        JSONArray all;
        try {
            all = new JSONArray(json);
        } catch (JSONException e) {
            return;
        }
        for (int n = 0; n < all.length(); n++) {
            JSONObject d = all.optJSONObject(n);
            JSONArray paths = d.optJSONArray("files");
            List<File> files = new ArrayList<>();
            for (int f = 0; f < paths.length(); f++) {
                files.add(new File(paths.optString(f)));
            }
            if (!files.isEmpty()) {
                MediaScannerConnection.scanFile(this, files.stream().map(File::getPath).toArray(String[]::new), null, null);
            }
            // While the app is on screen, that shows it.
            if (d.optBoolean("tell") && window == null) {
                boolean failed = d.optBoolean("failed");
                messages.notify(d.optString("id"), ONE, failed ? gone(d) : here(d, files, null));
                gather(failed ? FAILED : READY, d);
                if (!failed) {
                    PICTURES.execute(() -> illustrate(d, files));
                }
            }
        }
    }

    /** Adds a picture to a message that's still there. To find one in a long film may take a while. */
    private void illustrate(JSONObject d, List<File> files) {
        Bitmap found = picture(d.optString("main"));
        for (StatusBarNotification s : found == null ? new StatusBarNotification[0] : messages.getActiveNotifications()) {
            if (s.getId() == ONE && d.optString("id").equals(s.getTag())) {
                messages.notify(s.getTag(), ONE, here(d, files, found));
            }
        }
    }

    private Notification here(JSONObject d, List<File> files, Bitmap picture) {
        String id = d.optString("id");
        boolean plays = d.optBoolean("plays");
        // Of a video that's only listed there's nothing to open yet.
        boolean listed = d.optBoolean("listed");
        PendingIntent open = listed ? app(this, number(id), null, null) : app(this, number(id), plays ? MainActivity.WATCH : MainActivity.SHOW, id);
        Notification.Builder b = message(this, READY, d.optString("title"), d.optString("text"))
                .setLargeIcon(picture)
                .setContentIntent(open)
                .setOnlyAlertOnce(true)
                .setGroup(READY)
                .setAutoCancel(true);
        if (!listed) {
            button(b, plays ? "Watch" : "Open", plays ? open : app(this, number(id), MainActivity.OPEN, id));
        }
        if (!files.isEmpty() && files.size() <= Files.MOST) {
            button(b, "Share", PendingIntent.getActivity(this, number(id), Files.share(this, files),
                    PendingIntent.FLAG_IMMUTABLE | PendingIntent.FLAG_UPDATE_CURRENT));
        }
        return b.build();
    }

    private Notification gone(JSONObject d) {
        String id = d.optString("id");
        Notification.Builder b = message(this, FAILED, d.optString("title"), d.optString("text"))
                .setStyle(new Notification.BigTextStyle().bigText(d.optString("text")))
                .setContentIntent(app(this, number(id), MainActivity.SHOW, id))
                .setGroup(FAILED)
                .setAutoCancel(true);
        button(b, "Try again", does(AGAIN, id));
        return b.build();
    }

    /** Puts several of a kind under one heading. */
    private void gather(String kind, JSONObject latest) {
        Map<String, CharSequence> titles = new LinkedHashMap<>();
        for (StatusBarNotification s : messages.getActiveNotifications()) {
            if (s.getId() == ONE && kind.equals(s.getNotification().getChannelId())) {
                titles.put(s.getTag(), s.getNotification().extras.getCharSequence(Notification.EXTRA_TITLE));
            }
        }
        titles.put(latest.optString("id"), latest.optString("title"));   // which may take a moment to be there
        if (titles.size() < 2) {
            return;
        }
        Notification.InboxStyle list = new Notification.InboxStyle();
        titles.values().forEach(list::addLine);
        messages.notify(kind, HEADING, message(this, kind, titles.size() + (kind.equals(READY) ? " downloads are here" : " didn’t arrive"), null)
                .setStyle(list)
                .setContentIntent(app(this, HEADING, null, null))
                .setGroup(kind)
                .setGroupSummary(true)
                .setGroupAlertBehavior(Notification.GROUP_ALERT_CHILDREN)
                .setAutoCancel(true)
                .build());
    }

    /** Something to know a file by: a frame of a film, a record's sleeve, or a photo itself. Null if there's none. */
    private static Bitmap picture(String path) {
        MediaMetadataRetriever r = new MediaMetadataRetriever();
        try {
            r.setDataSource(path);
            byte[] sleeve = r.getEmbeddedPicture();
            if (sleeve != null) {
                return BitmapFactory.decodeByteArray(sleeve, 0, sleeve.length);
            }
            String length = r.extractMetadata(MediaMetadataRetriever.METADATA_KEY_DURATION);
            // Films tend to begin in the dark.
            long at = length == null ? 0 : Long.parseLong(length) * 1000 / 5;
            Bitmap frame = Build.VERSION.SDK_INT >= 27
                    ? r.getScaledFrameAtTime(at, MediaMetadataRetriever.OPTION_CLOSEST_SYNC, PICTURE_PX, PICTURE_PX)
                    : r.getFrameAtTime(at, MediaMetadataRetriever.OPTION_CLOSEST_SYNC);
            if (frame != null) {
                return frame;
            }
        } catch (RuntimeException e) {
            // Not something it knows.
        } finally {
            try {
                r.release();
            } catch (Exception e) {
                // It's gone either way.
            }
        }
        BitmapFactory.Options o = new BitmapFactory.Options();
        o.inJustDecodeBounds = true;
        BitmapFactory.decodeFile(path, o);
        if (o.outWidth <= 0) {
            return null;
        }
        o.inJustDecodeBounds = false;
        o.inSampleSize = Math.max(1, Math.min(o.outWidth, o.outHeight) / PICTURE_PX);
        return BitmapFactory.decodeFile(path, o);
    }

    @Override
    public void onDestroy() {
        stopped = true;
        running = false;
        hold(false);
        hear(false);
        if (network != null) {
            getSystemService(ConnectivityManager.class).unregisterNetworkCallback(network);
        }
        Updates.left(this);
        synchronized (TURN) {
            TURN.notifyAll();
        }
    }

    @Override
    public IBinder onBind(Intent intent) {
        return null;
    }
}
