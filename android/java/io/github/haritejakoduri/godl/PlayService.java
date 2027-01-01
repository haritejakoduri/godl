package io.github.haritejakoduri.godl;

import android.app.Notification;
import android.app.NotificationChannel;
import android.app.NotificationManager;
import android.app.PendingIntent;
import android.app.RemoteAction;
import android.app.Service;
import android.content.BroadcastReceiver;
import android.content.Context;
import android.content.Intent;
import android.content.IntentFilter;
import android.content.pm.ServiceInfo;
import android.graphics.drawable.Icon;
import android.media.AudioManager;
import android.media.MediaMetadata;
import android.media.session.MediaSession;
import android.media.session.PlaybackState;
import android.os.Build;
import android.os.Bundle;
import android.os.Handler;
import android.os.IBinder;
import android.os.Looper;
import android.os.PowerManager;
import java.util.ArrayList;
import java.util.List;
import org.json.JSONObject;

/**
 * There while the page's player has something open. It keeps Android from stopping the app when that's left or the screen goes off, and
 * has the lock screen, headsets and a message with buttons control the player. The playing itself is done by the page.
 */
public final class PlayService extends Service {
    private static final String CHANNEL = "playing", PLAY = "play", PAUSE = "pause", BACK = "back", FORWARD = "forward", GONE = "gone";
    private static final int MESSAGE = 5;
    /** How long it stays when paused. */
    private static final long PAUSED_MS = 10 * 60_000;
    private static final int STEP_S = 10;

    /** The window with the player, and what that's at; null when there's nothing open. */
    private static MainActivity window;
    private static JSONObject playing;
    private static PlayService running;

    private final Handler later = new Handler(Looper.getMainLooper());
    private MediaSession session;
    private PowerManager.WakeLock awake;
    private BroadcastReceiver unplugged;
    private boolean inFront;

    /** Called whenever that changes, by the window, with null when there's nothing open any more. */
    static void tell(MainActivity w, JSONObject what) {
        window = w;
        playing = what;
        if (running != null) {
            running.show();
        } else if (what != null && !what.optBoolean("paused")) {
            try {
                w.startForegroundService(new Intent(w, PlayService.class));
            } catch (IllegalStateException e) {
                // The app isn't on screen, and Android doesn't allow it then. It plays for as long as it's let.
            }
        }
    }

    /** Called when a window goes. */
    static void over(MainActivity w) {
        if (window == w) {
            tell(w, null);
            window = null;
        }
    }

    @Override
    public void onCreate() {
        running = this;
        getSystemService(NotificationManager.class).createNotificationChannel(
                new NotificationChannel(CHANNEL, "What’s playing", NotificationManager.IMPORTANCE_LOW));
        awake = getSystemService(PowerManager.class).newWakeLock(PowerManager.PARTIAL_WAKE_LOCK, "godl:playing");
        session = new MediaSession(this, "godl");
        session.setCallback(new MediaSession.Callback() {
            @Override
            public void onPlay() {
                ask(PLAY, 0);
            }

            @Override
            public void onPause() {
                ask(PAUSE, 0);
            }

            @Override
            public void onStop() {
                ask(PAUSE, 0);
            }

            @Override
            public void onRewind() {
                ask(BACK, STEP_S);
            }

            @Override
            public void onFastForward() {
                ask(FORWARD, STEP_S);
            }

            @Override
            public void onSkipToNext() {
                ask("next", 0);
            }

            @Override
            public void onSkipToPrevious() {
                ask("previous", 0);
            }

            @Override
            public void onSeekTo(long ms) {
                ask("to", ms / 1000.0);
            }

            @Override
            public void onCustomAction(String what, Bundle extras) {
                ask(what, STEP_S);
            }
        });
        session.setSessionActivity(DaemonService.app(this, MESSAGE, null, null));
        unplugged = new BroadcastReceiver() {
            @Override
            public void onReceive(Context c, Intent i) {
                ask(PAUSE, 0);   // or everyone around would hear it
            }
        };
        registerReceiver(unplugged, new IntentFilter(AudioManager.ACTION_AUDIO_BECOMING_NOISY));
    }

    private static void ask(String what, double at) {
        if (window != null) {
            window.play(what, at);
        }
    }

    @Override
    public int onStartCommand(Intent intent, int flags, int id) {
        String action = intent == null ? null : intent.getAction();
        show();
        if (GONE.equals(action)) {
            stopSelf();
        } else if (action != null) {
            ask(action, STEP_S);
        }
        return START_NOT_STICKY;
    }

    /** Tells Android how it stands. */
    private void show() {
        JSONObject p = playing;
        boolean paused = p == null || p.optBoolean("paused");
        if (p != null) {
            session.setMetadata(new MediaMetadata.Builder()
                    .putString(MediaMetadata.METADATA_KEY_TITLE, p.optString("title"))
                    .putString(MediaMetadata.METADATA_KEY_ARTIST, "godl")
                    .putLong(MediaMetadata.METADATA_KEY_DURATION, p.optLong("length") > 0 ? p.optLong("length") : -1)
                    .build());
            session.setPlaybackState(state(p, paused));
            session.setActive(true);
        }
        Notification n = message(p, paused);
        // Whoever starts it has five seconds for this, also when it's over by then.
        try {
            if (Build.VERSION.SDK_INT >= 29) {
                startForeground(MESSAGE, n, ServiceInfo.FOREGROUND_SERVICE_TYPE_MEDIA_PLAYBACK);
            } else {
                startForeground(MESSAGE, n);
            }
            inFront = true;
        } catch (IllegalStateException e) {
            // It was paused for long, and the app isn't on screen.
        }
        later.removeCallbacksAndMessages(null);
        if (paused) {
            if (awake.isHeld()) {
                awake.release();
            }
            later.postDelayed(this::stopSelf, PAUSED_MS);
        } else if (!awake.isHeld()) {
            awake.acquire();
        }
        if (p == null) {
            stopSelf();
        }
    }

    private static PlaybackState state(JSONObject p, boolean paused) {
        long can = PlaybackState.ACTION_PLAY | PlaybackState.ACTION_PAUSE | PlaybackState.ACTION_PLAY_PAUSE | PlaybackState.ACTION_REWIND
                | PlaybackState.ACTION_FAST_FORWARD | (p.optLong("length") > 0 ? PlaybackState.ACTION_SEEK_TO : 0)
                | (p.optBoolean("next") ? PlaybackState.ACTION_SKIP_TO_NEXT : 0)
                | (p.optBoolean("previous") ? PlaybackState.ACTION_SKIP_TO_PREVIOUS : 0);
        return new PlaybackState.Builder()
                .setActions(can)
                // From Android 13 on its message has the buttons that this names.
                .addCustomAction(BACK, "Back 10 seconds", R.drawable.rewind)
                .addCustomAction(FORWARD, "Forward 10 seconds", R.drawable.forward)
                .setState(paused ? PlaybackState.STATE_PAUSED : PlaybackState.STATE_PLAYING, p.optLong("at"), paused ? 0 : (float) p.optDouble("speed", 1))
                .build();
    }

    private Notification message(JSONObject p, boolean paused) {
        Notification.Builder b = DaemonService.message(this, CHANNEL, p == null ? "godl" : p.optString("title"), null)
                .setContentIntent(DaemonService.app(this, MESSAGE, null, null))
                .setDeleteIntent(does(this, GONE))
                .setCategory(Notification.CATEGORY_TRANSPORT)
                .setVisibility(Notification.VISIBILITY_PUBLIC)
                .setShowWhen(false)
                .setOnlyAlertOnce(true)
                .setStyle(new Notification.MediaStyle().setMediaSession(session.getSessionToken()).setShowActionsInCompactView(0, 1, 2));
        for (RemoteAction a : buttons(this, paused)) {
            b.addAction(new Notification.Action.Builder(a.getIcon(), a.getTitle(), a.getActionIntent()).build());
        }
        if (Build.VERSION.SDK_INT >= 31) {
            b.setForegroundServiceBehavior(Notification.FOREGROUND_SERVICE_IMMEDIATE);
        }
        return b.build();
    }

    /** Those of the message, which the small window has as well. */
    static List<RemoteAction> buttons(Context c, boolean paused) {
        List<RemoteAction> all = new ArrayList<>();
        all.add(button(c, BACK, "Back 10 seconds", R.drawable.rewind));
        all.add(paused ? button(c, PLAY, "Play", R.drawable.play) : button(c, PAUSE, "Pause", R.drawable.pause));
        all.add(button(c, FORWARD, "Forward 10 seconds", R.drawable.forward));
        return all;
    }

    private static RemoteAction button(Context c, String what, String label, int icon) {
        return new RemoteAction(Icon.createWithResource(c, icon), label, label, does(c, what));
    }

    private static PendingIntent does(Context c, String what) {
        return PendingIntent.getForegroundService(c, 0, new Intent(c, PlayService.class).setAction(what), PendingIntent.FLAG_IMMUTABLE);
    }

    @Override
    public void onDestroy() {
        running = null;
        later.removeCallbacksAndMessages(null);
        unregisterReceiver(unplugged);
        session.release();
        if (awake.isHeld()) {
            awake.release();
        }
        if (inFront) {
            stopForeground(STOP_FOREGROUND_REMOVE);
        }
    }

    @Override
    public IBinder onBind(Intent intent) {
        return null;
    }
}
