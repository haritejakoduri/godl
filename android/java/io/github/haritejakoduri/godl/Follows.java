package io.github.haritejakoduri.godl;

import android.app.job.JobInfo;
import android.app.job.JobParameters;
import android.app.job.JobScheduler;
import android.app.job.JobService;
import android.content.ComponentName;
import android.content.Context;
import android.content.Intent;
import android.content.ServiceConnection;
import android.os.IBinder;
import android.os.PersistableBundle;
import org.json.JSONException;
import org.json.JSONObject;

/**
 * Has godl look for new videos of the channels that are followed while the app isn't open. Android wakes it when it's time to and there's
 * a network; in between nothing runs.
 */
public final class Follows extends JobService {
    private static final int LOOK = 20;
    private static final String DUE = "due";
    private static final long EVERY_MS = 3000;

    /** Whether it's at it, or was stopped at it and is to go on: then it's not planned anew, which would end it. */
    private static volatile boolean on;
    private volatile JobParameters now;

    /** Has it run when godl next wants to look, if it does. Costs next to nothing if that's planned already. */
    static void plan(Context c) {
        if (on) {
            return;
        }
        long due = Native.followDue();
        JobScheduler all = c.getSystemService(JobScheduler.class);
        JobInfo planned = all.getPendingJob(LOOK);
        if (due == 0) {
            if (planned != null) {
                all.cancel(LOOK);
            }
            return;
        }
        if (planned != null && planned.getExtras().getLong(DUE) == due) {
            return;
        }
        PersistableBundle when = new PersistableBundle();
        when.putLong(DUE, due);
        all.schedule(new JobInfo.Builder(LOOK, new ComponentName(c, Follows.class))
                .setPersisted(true)
                .setExtras(when)
                .setRequiredNetworkType(JobInfo.NETWORK_TYPE_ANY)
                .setMinimumLatency(Math.max(0, due * 1000 - System.currentTimeMillis()))
                .build());
    }

    @Override
    public boolean onStartJob(JobParameters job) {
        on = true;
        now = job;
        new Thread(() -> work(job), "follow").start();
        return true;
    }

    /** @return whether to go on with it later: Android ends it after some minutes, or when the network goes */
    @Override
    public boolean onStopJob(JobParameters job) {
        now = null;
        return true;
    }

    private void work(JobParameters job) {
        ServiceConnection there = new ServiceConnection() {
            @Override
            public void onServiceConnected(ComponentName name, IBinder service) {}

            @Override
            public void onServiceDisconnected(ComponentName name) {}
        };
        boolean bound = false;
        try {
            Native.open(this);
            Native.follow();
            // It tells of what's new, and of what's here. Not started but bound, as that's allowed at any time.
            bound = now == job && bindService(new Intent(this, DaemonService.class), there, BIND_AUTO_CREATE);
            do {
                Thread.sleep(EVERY_MS);
            } while (now == job && busy());
        } catch (Exception | UnsatisfiedLinkError e) {
            // It's tried again when the app is opened, or in a while.
        } finally {
            if (bound) {
                unbindService(there);
            }
        }
        if (now == job) {
            now = null;
            on = false;
            jobFinished(job, false);
            try {
                plan(this);
            } catch (UnsatisfiedLinkError e) {
                // Nor is there anything to plan then.
            }
        }
    }

    private static boolean busy() {
        try {
            return new JSONObject(Native.status()).optInt("busy") > 0;
        } catch (JSONException e) {
            return false;
        }
    }
}
