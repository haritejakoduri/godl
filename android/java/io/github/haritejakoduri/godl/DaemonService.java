package io.github.haritejakoduri.godl;

import android.app.Notification;
import android.app.NotificationChannel;
import android.app.NotificationManager;
import android.app.PendingIntent;
import android.app.Service;
import android.content.Context;
import android.content.Intent;
import android.content.pm.ServiceInfo;
import android.media.MediaScannerConnection;
import android.net.wifi.WifiManager;
import android.os.Build;
import android.os.IBinder;
import android.os.PowerManager;

/**
 * Keeps downloads going while the app isn't on screen. Goes away by itself once there are none and the app has been left; the
 * phone is kept awake only while there are some.
 */
public final class DaemonService extends Service {
    private static final String CHANNEL = "downloads";
    private static final int NOTIFICATION = 1;
    private static final long EVERY_MS = 5000;

    /** Whether the app is on screen. */
    static volatile boolean visible;

    private volatile boolean stopped;
    private PowerManager.WakeLock awake;
    private WifiManager.WifiLock wifi;
    private int shown = -1;

    @Override
    public void onCreate() {
        getSystemService(NotificationManager.class)
                .createNotificationChannel(new NotificationChannel(CHANNEL, "Downloads", NotificationManager.IMPORTANCE_LOW));
        awake = getSystemService(PowerManager.class).newWakeLock(PowerManager.PARTIAL_WAKE_LOCK, "godl:downloads");
        wifi = ((WifiManager) getApplicationContext().getSystemService(Context.WIFI_SERVICE))
                .createWifiLock(WifiManager.WIFI_MODE_FULL_HIGH_PERF, "godl:downloads");
        if (Build.VERSION.SDK_INT >= 34) {
            startForeground(NOTIFICATION, notification(0), ServiceInfo.FOREGROUND_SERVICE_TYPE_SPECIAL_USE);
        } else {
            startForeground(NOTIFICATION, notification(0));
        }
        new Thread(this::watch, "watch").start();
    }

    @Override
    public int onStartCommand(Intent intent, int flags, int id) {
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
            int n = Native.active();
            hold(n > 0);
            String files = Native.finished();
            if (!files.isEmpty()) {
                // The gallery only knows of files it's told about.
                MediaScannerConnection.scanFile(this, files.split("\n"), null, null);
            }
            if (n >= 0 && n != shown) {
                shown = n;
                getSystemService(NotificationManager.class).notify(NOTIFICATION, notification(n));
            }
            idle = n > 0 || visible ? 0 : idle + 1;
            if (idle > 2) {
                stopSelf();
                return;
            }
            try {
                Thread.sleep(EVERY_MS);
            } catch (InterruptedException e) {
                return;
            }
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

    private Notification notification(int n) {
        PendingIntent open = PendingIntent.getActivity(this, 0, new Intent(this, MainActivity.class), PendingIntent.FLAG_IMMUTABLE);
        return new Notification.Builder(this, CHANNEL)
                .setSmallIcon(R.drawable.arrow)
                .setContentTitle("godl")
                .setContentText(n == 0 ? "Ready" : n == 1 ? "1 download" : n + " downloads")
                .setContentIntent(open)
                .setOngoing(true)
                .build();
    }

    @Override
    public void onDestroy() {
        stopped = true;
        hold(false);
    }

    @Override
    public IBinder onBind(Intent intent) {
        return null;
    }
}
