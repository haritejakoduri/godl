package io.github.haritejakoduri.godl;

import android.app.Notification;
import android.app.NotificationChannel;
import android.app.NotificationManager;
import android.app.PendingIntent;
import android.app.Service;
import android.content.ClipData;
import android.content.Context;
import android.content.Intent;
import android.content.pm.ServiceInfo;
import android.graphics.Bitmap;
import android.graphics.BitmapFactory;
import android.media.MediaMetadataRetriever;
import android.media.MediaScannerConnection;
import android.net.Uri;
import android.net.wifi.WifiManager;
import android.os.Build;
import android.os.IBinder;
import android.os.PowerManager;
import android.service.notification.StatusBarNotification;
import java.util.ArrayList;
import java.util.Collections;
import java.util.List;
import org.json.JSONArray;
import org.json.JSONException;
import org.json.JSONObject;

/**
 * Keeps downloads going while the app isn't on screen, and tells of them. Goes away by itself once there are none and the app has
 * been left; the phone is kept awake only while there are some.
 */
public final class DaemonService extends Service {
    /** The message that stays while there's something to do, and those of what's here. */
    private static final String CHANNEL = "downloads", READY = "ready";
    private static final int ONGOING = 1;
    private static final long EVERY_MS = 3000;
    private static final String PAUSE = "pause", RESUME = "resume";
    /** More files than anyone means to share at once. */
    private static final int MOST_SHARED = 50;
    private static final int PICTURE_PX = 512;

    /** Whether the app is on screen. */
    static volatile boolean visible;

    private final Object turn = new Object();
    private volatile boolean stopped;
    private PowerManager.WakeLock awake;
    private WifiManager.WifiLock wifi;
    private String shown = "";

    @Override
    public void onCreate() {
        NotificationManager m = getSystemService(NotificationManager.class);
        m.createNotificationChannel(new NotificationChannel(CHANNEL, "On the way", NotificationManager.IMPORTANCE_LOW));
        m.createNotificationChannel(new NotificationChannel(READY, "Ready to open", NotificationManager.IMPORTANCE_DEFAULT));
        awake = getSystemService(PowerManager.class).newWakeLock(PowerManager.PARTIAL_WAKE_LOCK, "godl:downloads");
        wifi = ((WifiManager) getApplicationContext().getSystemService(Context.WIFI_SERVICE))
                .createWifiLock(WifiManager.WIFI_MODE_FULL_HIGH_PERF, "godl:downloads");
        if (Build.VERSION.SDK_INT >= 34) {
            startForeground(ONGOING, ongoing(new JSONObject()), ServiceInfo.FOREGROUND_SERVICE_TYPE_SPECIAL_USE);
        } else {
            startForeground(ONGOING, ongoing(new JSONObject()));
        }
        new Thread(this::watch, "watch").start();
    }

    @Override
    public int onStartCommand(Intent intent, int flags, int id) {
        String action = intent == null ? null : intent.getAction();
        if (PAUSE.equals(action) || RESUME.equals(action)) {
            new Thread(() -> {
                try {
                    Native.all(RESUME.equals(action));
                } catch (RuntimeException | UnsatisfiedLinkError e) {
                    // It's stopping, or only just starting. The message goes on saying what's true.
                }
                synchronized (turn) {
                    turn.notifyAll();
                }
            }, action).start();
        }
        // Restarted if Android had to kill it: the daemon then picks up where it was.
        return START_STICKY;
    }

    private void watch() {
        try {
            Native.open(this);
        } catch (Exception e) {
            // The app shows why, when it's opened.
            stopSelf();
            return;
        }
        int idle = 0;
        while (!stopped) {
            String said = Native.status();
            JSONObject status = parse(said);
            int busy = status.optInt("busy", -1);
            hold(busy > 0);
            if (busy >= 0 && !said.equals(shown)) {
                shown = said;
                getSystemService(NotificationManager.class).notify(ONGOING, ongoing(status));
            }
            arrivals(Native.finished());
            idle = busy > 0 || visible ? 0 : idle + 1;
            if (idle > 3) {
                stopSelf();
                return;
            }
            synchronized (turn) {
                try {
                    turn.wait(EVERY_MS);
                } catch (InterruptedException e) {
                    return;
                }
            }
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

    /** @param s as src/android.rs has it, or empty while godl is starting. */
    private Notification ongoing(JSONObject s) {
        Notification.Builder b = new Notification.Builder(this, CHANNEL)
                .setSmallIcon(R.drawable.arrow)
                .setColor(getColor(R.color.water))
                .setContentTitle(s.optString("title", "godl"))
                .setContentText(s.optString("text"))
                .setContentIntent(app(ONGOING, null, null))
                .setShowWhen(false)
                .setOnlyAlertOnce(true)
                .setOngoing(true);
        if (s.optBoolean("moving")) {
            int part = s.optInt("part", -1);
            b.setProgress(1000, Math.max(part, 0), part < 0);
        }
        if (s.optBoolean("can_pause") || s.optBoolean("can_resume")) {
            boolean pause = s.optBoolean("can_pause");
            Intent i = new Intent(this, DaemonService.class).setAction(pause ? PAUSE : RESUME);
            button(b, pause ? "Pause all" : "Resume all", PendingIntent.getService(this, 0, i, PendingIntent.FLAG_IMMUTABLE));
        }
        if (s.length() > 0) {
            button(b, "Add", app(ONGOING, MainActivity.ADD, null));
        }
        return b.build();
    }

    private static void button(Notification.Builder b, String label, PendingIntent does) {
        b.addAction(new Notification.Action.Builder(null, label, does).build());
    }

    /** Opens the app, for one of the things it does there with a download. */
    private PendingIntent app(int n, String does, String job) {
        Intent i = new Intent(this, MainActivity.class).setAction(does).putExtra(MainActivity.JOB, job);
        return PendingIntent.getActivity(this, n, i, PendingIntent.FLAG_IMMUTABLE | PendingIntent.FLAG_UPDATE_CURRENT);
    }

    /** Tells the gallery of each download that's here, and then the user. */
    private void arrivals(String json) {
        JSONArray all;
        try {
            all = new JSONArray(json);
        } catch (JSONException e) {
            return;
        }
        for (int n = 0; n < all.length(); n++) {
            JSONObject d = all.optJSONObject(n);
            JSONArray files = d.optJSONArray("files");
            if (files == null || files.length() == 0) {
                continue;
            }
            String[] paths = new String[files.length()];
            for (int f = 0; f < paths.length; f++) {
                paths[f] = files.optString(f);
            }
            // The app itself shows it arrive.
            boolean tell = d.optBoolean("tell") && !visible;
            List<Uri> found = Collections.synchronizedList(new ArrayList<>());
            int[] left = {paths.length};
            MediaScannerConnection.scanFile(this, paths, null, (path, uri) -> {
                if (uri != null) {
                    found.add(uri);
                }
                boolean last;
                synchronized (left) {
                    last = --left[0] == 0;
                }
                if (last && tell) {
                    getSystemService(NotificationManager.class).notify(d.optString("id"), 0, here(d, found));
                }
            });
        }
    }

    private Notification here(JSONObject d, List<Uri> files) {
        String id = d.optString("id");
        boolean plays = d.optBoolean("plays");
        // Each button needs a number of its own, or they'd all be the last one.
        int n = id.hashCode();
        PendingIntent open = app(n, plays ? MainActivity.WATCH : MainActivity.SHOW, id);
        Notification.Builder b = new Notification.Builder(this, READY)
                .setSmallIcon(R.drawable.arrow)
                .setColor(getColor(R.color.water))
                .setContentTitle(d.optString("title"))
                .setContentText(d.optString("text"))
                .setLargeIcon(picture(d.optString("main")))
                .setContentIntent(open)
                .setAutoCancel(true);
        button(b, plays ? "Watch" : "Open", plays ? open : app(n, MainActivity.OPEN, id));
        if (!files.isEmpty() && files.size() <= MOST_SHARED) {
            button(b, "Share", PendingIntent.getActivity(this, n, share(files), PendingIntent.FLAG_IMMUTABLE | PendingIntent.FLAG_UPDATE_CURRENT));
        }
        return b.build();
    }

    private Intent share(List<Uri> files) {
        Uri first = files.get(0);
        Intent i;
        if (files.size() == 1) {
            String type = getContentResolver().getType(first);
            i = new Intent(Intent.ACTION_SEND).setType(type == null ? "*/*" : type).putExtra(Intent.EXTRA_STREAM, first);
        } else {
            i = new Intent(Intent.ACTION_SEND_MULTIPLE).setType("*/*").putParcelableArrayListExtra(Intent.EXTRA_STREAM, new ArrayList<>(files));
        }
        // What the other app may read is taken from this.
        ClipData all = ClipData.newRawUri(null, first);
        for (Uri u : files.subList(1, files.size())) {
            all.addItem(new ClipData.Item(u));
        }
        i.setClipData(all);
        return Intent.createChooser(i.addFlags(Intent.FLAG_GRANT_READ_URI_PERMISSION), null);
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

    /** Takes away the messages of what's here: the app shows it now. */
    static void quiet(Context c) {
        NotificationManager m = c.getSystemService(NotificationManager.class);
        for (StatusBarNotification s : m.getActiveNotifications()) {
            if (READY.equals(s.getNotification().getChannelId())) {
                m.cancel(s.getTag(), s.getId());
            }
        }
    }

    @Override
    public void onDestroy() {
        stopped = true;
        hold(false);
        synchronized (turn) {
            turn.notifyAll();
        }
    }

    @Override
    public IBinder onBind(Intent intent) {
        return null;
    }
}
