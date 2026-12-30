package io.github.haritejakoduri.godl;

import android.Manifest;
import android.app.Activity;
import android.app.AlertDialog;
import android.app.PictureInPictureParams;
import android.content.ActivityNotFoundException;
import android.content.ClipData;
import android.content.ClipboardManager;
import android.content.Intent;
import android.content.SharedPreferences;
import android.content.pm.ActivityInfo;
import android.content.pm.PackageManager;
import android.content.res.Configuration;
import android.database.Cursor;
import android.graphics.Bitmap;
import android.graphics.Color;
import android.graphics.Insets;
import android.media.AudioAttributes;
import android.media.AudioFocusRequest;
import android.media.AudioManager;
import android.media.MediaScannerConnection;
import android.net.Uri;
import android.net.http.SslError;
import android.os.Build;
import android.os.Bundle;
import android.os.Environment;
import android.provider.OpenableColumns;
import android.provider.Settings;
import android.text.TextUtils;
import android.util.Base64;
import android.util.Rational;
import android.view.DisplayCutout;
import android.view.View;
import android.view.ViewGroup;
import android.view.WindowInsets;
import android.view.WindowInsetsController;
import android.view.WindowManager;
import android.webkit.HttpAuthHandler;
import android.webkit.RenderProcessGoneDetail;
import android.webkit.SslErrorHandler;
import android.webkit.ValueCallback;
import android.webkit.WebChromeClient;
import android.webkit.WebResourceRequest;
import android.webkit.WebSettings;
import android.webkit.WebView;
import android.webkit.WebViewClient;
import android.widget.FrameLayout;
import java.io.ByteArrayOutputStream;
import java.io.File;
import java.io.IOException;
import java.io.InputStream;
import java.util.ArrayList;
import java.util.List;
import java.util.Locale;
import org.json.JSONException;
import org.json.JSONObject;

/** A window on godl's web interface, from edge to edge: the page's sky is behind the clock and its sea behind the phone's buttons. */
public final class MainActivity extends Activity {
    /** What a message asks of the page, and of which download. */
    static final String ADD = "godlAdd", WATCH = "godlWatch", OPEN = "godlOpen", SHOW = "godlShow", UPDATE = "godlUpdate", JOB = "job";

    private static final int PICK_FILE = 1, ALLOW = 2, ALLOW_AND_UPDATE = 3, ALLOW_FILES = 4;
    /** As much of a .torrent as godl takes. */
    private static final int MAX_TORRENT = 16 << 20;

    private FrameLayout root;
    private WebView web;
    private View fullscreen;
    private WebChromeClient.CustomViewCallback fullscreenDone;
    private ValueCallback<Uri[]> picking;
    /** "http://127.0.0.1:8787", say. */
    private String origin = "";
    private String username, password;
    /** Whether what's shown is the page with the downloads, or going to be, rather than the guide or the licences. */
    private boolean main = true;
    /** Whether it's all there. */
    private boolean ready;
    /** What to ask of the page, in its own words, once it is: what another app shared, or a message's button. */
    private String wish;
    /** How far the clock, the phone's buttons and the camera reach into the window, and the keyboard into the bottom of it. */
    private int top, right, bottom, left, keyboard;
    /** Whether the page is dark even by day, as it is around a film. */
    private boolean dark;
    private boolean asked;
    /** What the page's player is at, or null if there's nothing playing. */
    private JSONObject playing;
    /** While other apps are silent for it. */
    private AudioFocusRequest heard;
    private boolean onScreen;

    @Override
    protected void onCreate(Bundle state) {
        super.onCreate(state);
        root = new FrameLayout(this);
        setVolumeControlStream(AudioManager.STREAM_MUSIC);
        root.setOnApplyWindowInsetsListener((v, in) -> {
            measure(in);
            fit();
            return Build.VERSION.SDK_INT >= 30 ? WindowInsets.CONSUMED : in.consumeSystemWindowInsets();
        });
        try {
            addPage();
        } catch (RuntimeException e) {
            // It's what shows the page, and Android may be putting a newer one in its place just now.
            new AlertDialog.Builder(this).setMessage("godl can’t be shown: Android System WebView is missing or being updated. Try again in a minute.")
                    .setPositiveButton("Close", null).setOnDismissListener(d -> finish()).show();
            return;
        }
        setContentView(root);
        if (Build.VERSION.SDK_INT >= 30) {
            getWindow().setDecorFitsSystemWindows(false);
            // The theme can only ask for this where the camera is at the top.
            WindowManager.LayoutParams p = getWindow().getAttributes();
            p.layoutInDisplayCutoutMode = WindowManager.LayoutParams.LAYOUT_IN_DISPLAY_CUTOUT_MODE_ALWAYS;
            getWindow().setAttributes(p);
        }
        dress();
        if (Build.VERSION.SDK_INT <= 29) {
            ask(Manifest.permission.WRITE_EXTERNAL_STORAGE);
        }
        if (state == null) {
            take(getIntent());
        }
        open();
    }

    private void addPage() {
        web = new WebView(this);
        WebSettings s = web.getSettings();
        s.setJavaScriptEnabled(true);
        s.setDomStorageEnabled(true);
        s.setMediaPlaybackRequiresUserGesture(false);
        s.setAllowFileAccess(false);
        s.setAllowContentAccess(false);
        web.setWebViewClient(new Page());
        web.setWebChromeClient(new Chrome());
        // Until it's there, the water behind it shows.
        web.setBackgroundColor(Color.TRANSPARENT);
        root.addView(web, 0);
        colour();
    }

    /** Has the page take on the phone's light or dark colours. */
    private void colour() {
        // Later versions go by the app's theme.
        if (web != null && Build.VERSION.SDK_INT >= 29 && Build.VERSION.SDK_INT < 33) {
            web.getSettings().setForceDark(getResources().getBoolean(R.bool.night) ? WebSettings.FORCE_DARK_ON : WebSettings.FORCE_DARK_OFF);
        }
    }

    /** Has the clock be readable on what's behind it, and the bars go for a film that fills the screen. */
    private void dress() {
        Configuration c = getResources().getConfiguration();
        boolean light = !dark && !getResources().getBoolean(R.bool.night);
        boolean film = fullscreen != null || (dark && c.orientation == Configuration.ORIENTATION_LANDSCAPE);
        int flags = light ? View.SYSTEM_UI_FLAG_LIGHT_STATUS_BAR : 0;
        if (Build.VERSION.SDK_INT < 30) {
            getWindow().getDecorView().setSystemUiVisibility(flags | View.SYSTEM_UI_FLAG_LAYOUT_FULLSCREEN | View.SYSTEM_UI_FLAG_LAYOUT_HIDE_NAVIGATION
                    | (film ? View.SYSTEM_UI_FLAG_FULLSCREEN | View.SYSTEM_UI_FLAG_HIDE_NAVIGATION | View.SYSTEM_UI_FLAG_IMMERSIVE_STICKY : 0));
            return;
        }
        // Android 11 goes by this one as well, which the theme sets.
        getWindow().getDecorView().setSystemUiVisibility(flags);
        WindowInsetsController bars = getWindow().getInsetsController();
        int status = WindowInsetsController.APPEARANCE_LIGHT_STATUS_BARS;
        // The phone's buttons are always on deep water.
        bars.setSystemBarsAppearance(light ? status : 0, status | WindowInsetsController.APPEARANCE_LIGHT_NAVIGATION_BARS);
        bars.setSystemBarsBehavior(WindowInsetsController.BEHAVIOR_SHOW_TRANSIENT_BARS_BY_SWIPE);
        if (film) {
            bars.hide(WindowInsets.Type.systemBars());
        } else {
            bars.show(WindowInsets.Type.systemBars());
        }
    }

    @Override
    public void onConfigurationChanged(Configuration c) {
        super.onConfigurationChanged(c);
        getWindow().setBackgroundDrawable(getDrawable(R.drawable.water));
        colour();
        dress();
    }

    private void measure(WindowInsets in) {
        if (Build.VERSION.SDK_INT >= 30) {
            Insets i = in.getInsets(WindowInsets.Type.systemBars() | WindowInsets.Type.displayCutout());
            set(i.left, i.top, i.right, i.bottom);
            keyboard = in.getInsets(WindowInsets.Type.ime()).bottom;
            return;
        }
        set(in.getSystemWindowInsetLeft(), in.getSystemWindowInsetTop(), in.getSystemWindowInsetRight(), in.getStableInsetBottom());
        keyboard = in.getSystemWindowInsetBottom() > bottom ? in.getSystemWindowInsetBottom() : 0;
        DisplayCutout c = Build.VERSION.SDK_INT >= 28 ? in.getDisplayCutout() : null;
        if (c != null) {
            set(Math.max(left, c.getSafeInsetLeft()), Math.max(top, c.getSafeInsetTop()), Math.max(right, c.getSafeInsetRight()),
                    Math.max(bottom, c.getSafeInsetBottom()));
        }
    }

    private void set(int l, int t, int r, int b) {
        left = l;
        top = t;
        right = r;
        bottom = b;
    }

    /** Keeps what's on the page clear of those. godl's own page sees to that itself, others are put between them. */
    private void fit() {
        if (!main) {
            root.setPadding(left, top, right, Math.max(bottom, keyboard));
            return;
        }
        root.setPadding(0, 0, 0, keyboard);
        float px = getResources().getDisplayMetrics().density;
        // It may only just have begun to load.
        web.evaluateJavascript(String.format(Locale.ROOT, "(function f(){var r=document.documentElement;if(!r)return setTimeout(f,5);"
                + "[['t',%.2f],['r',%.2f],['b',%.2f],['l',%.2f]].forEach(function(e){r.style.setProperty('--safe-'+e[0],e[1]+'px')})})()",
                top / px, right / px, (keyboard > 0 ? 0 : bottom) / px, left / px), null);
    }

    private boolean isOurs(Uri u) {
        return origin.equals(u.getScheme() + "://" + u.getAuthority());
    }

    private void ask(String permission) {
        if (checkSelfPermission(permission) != PackageManager.PERMISSION_GRANTED) {
            requestPermissions(new String[] {permission}, 0);
        }
    }

    /** Called whenever there's something to tell of: the first time, it asks whether it may. */
    void mayTell() {
        if (Build.VERSION.SDK_INT < 33 || asked) {
            return;
        }
        asked = true;
        SharedPreferences p = getPreferences(MODE_PRIVATE);
        if (!p.getBoolean("asked", false)) {
            p.edit().putBoolean("asked", true).apply();
            ask(Manifest.permission.POST_NOTIFICATIONS);
        }
    }

    @Override
    protected void onStart() {
        super.onStart();
        onScreen = true;
        if (!isInPictureInPictureMode()) {
            DaemonService.seen(this, this);
        }
        Updates.opened(getApplicationContext());
        folders(false);   // It may have been changed in Android's settings.
    }

    @Override
    protected void onStop() {
        onScreen = false;
        DaemonService.seen(this, null);
        super.onStop();
    }

    @Override
    protected void onDestroy() {
        PlayService.over(this);
        takeSound(false);
        root.removeAllViews();
        if (web != null) {
            web.destroy();
        }
        super.onDestroy();
    }

    private void open() {
        new Thread(() -> {
            String address, error;
            try {
                address = Native.open(this);
                error = null;
            } catch (Exception | UnsatisfiedLinkError e) {
                address = null;
                error = e.getMessage();
            }
            String a = address, e = error;
            runOnUiThread(() -> {
                if (isDestroyed()) {
                    return;
                }
                if (a == null) {
                    web.loadDataWithBaseURL(null, "<!doctype html><meta name=viewport content='width=device-width'><style>:root{color-scheme:light dark}"
                            + "body{margin:32px 24px;font:16px/1.5 sans-serif;color:#05234d;background:#ebf7ff}"
                            + "@media(prefers-color-scheme:dark){body{color:#f2f8ff;background:#0b2146}}</style>"
                            + "<h1>godl couldn’t start</h1><p>" + TextUtils.htmlEncode(String.valueOf(e)), "text/html", "utf-8", null);
                    return;
                }
                String[] lines = a.split("\n");
                Uri u = Uri.parse(lines[0]);
                origin = u.getScheme() + "://" + u.getAuthority();
                username = lines.length > 2 ? lines[1] : null;
                password = lines.length > 2 ? lines[2] : null;
                web.loadUrl(lines[0]);
            });
        }, "open").start();
    }

    @Override
    protected void onNewIntent(Intent intent) {
        super.onNewIntent(intent);
        take(intent);
        hand();
    }

    /** Something said in the page's own words. */
    private static String words(String what, String... of) {
        List<String> all = new ArrayList<>();
        for (String s : of) {
            all.add(s == null ? "null" : JSONObject.quote(s));
        }
        return what + "(" + String.join(",", all) + ")";
    }

    private void take(Intent i) {
        if ((i.getFlags() & Intent.FLAG_ACTIVITY_LAUNCHED_FROM_HISTORY) != 0) {
            return;   // The app's only being opened again. That's been done.
        }
        String action = String.valueOf(i.getAction());
        switch (action) {
            case ADD:
            case WATCH:
            case OPEN:
            case SHOW:
            case UPDATE:
                wish = words(action, i.getStringExtra(JOB));
                break;
            // These only fill in the page's form. Starting the download is left to the user.
            case Intent.ACTION_SEND:
                Uri sent = i.getParcelableExtra(Intent.EXTRA_STREAM);
                CharSequence text = i.getCharSequenceExtra(Intent.EXTRA_TEXT);
                if (sent != null) {
                    torrent(sent);
                } else if (text != null) {
                    wish = words("godlShare", text.toString());
                }
                break;
            case Intent.ACTION_VIEW:
                if (i.getData() != null && "content".equals(i.getScheme())) {
                    torrent(i.getData());
                } else if (i.getData() != null) {
                    wish = words("godlShare", i.getDataString());
                }
                break;
            default:
        }
    }

    /** Hands the page a .torrent that another app opened or shared. */
    private void torrent(Uri u) {
        new Thread(() -> {
            String found;
            try (InputStream in = getContentResolver().openInputStream(u)) {
                ByteArrayOutputStream all = new ByteArrayOutputStream();
                byte[] some = new byte[1 << 16];
                for (int n; (n = in.read(some)) > 0;) {
                    all.write(some, 0, n);
                    if (all.size() > MAX_TORRENT) {
                        throw new IOException("that's no .torrent");
                    }
                }
                found = words("godlTorrent", name(u), Base64.encodeToString(all.toByteArray(), Base64.NO_WRAP));
            } catch (IOException | RuntimeException e) {
                found = words("godlSay", "That file can’t be read");
            }
            String w = found;
            runOnUiThread(() -> {
                wish = w;
                hand();
            });
        }, "torrent").start();
    }

    private String name(Uri u) {
        try (Cursor c = getContentResolver().query(u, new String[] {OpenableColumns.DISPLAY_NAME}, null, null, null)) {
            if (c != null && c.moveToFirst() && c.getString(0) != null) {
                return c.getString(0);
            }
        }
        return "file.torrent";
    }

    /** Asks the page for what's wanted of it, once it's there. */
    private void hand() {
        if (wish == null || !ready) {
            return;
        }
        if (!main) {
            web.loadUrl(origin + "/");   // and then
            return;
        }
        web.evaluateJavascript(wish, null);
        wish = null;
    }

    /** Has the page say something, unless another app is about to be in front of it. */
    private void say(String text) {
        web.evaluateJavascript(words("godlSay", text), null);
    }

    /** What the page can't do itself: it goes to an address that begins with one of these. */
    private void act(String what, String with) {
        switch (what) {
            case "godl-paste":
                ClipData held = getSystemService(ClipboardManager.class).getPrimaryClip();
                CharSequence text = held == null || held.getItemCount() == 0 ? "" : held.getItemAt(0).coerceToText(this);
                if (TextUtils.isEmpty(text)) {
                    say("There’s nothing to paste");
                } else {
                    web.evaluateJavascript(words("godlShare", text.toString()), null);
                }
                break;
            case "godl-open":
                openElsewhere(Uri.decode(with));
                break;
            case "godl-small":
                shrink();
                break;
            case "godl-playing":
                try {
                    plays(new JSONObject(Uri.decode(with)));
                } catch (JSONException e) {
                    plays(null);
                }
                break;
            case "godl-update":
                Updates.wish(this, with);
                break;
            case "godl-folders":
                allowFiles();
                break;
            case "godl-share":
                List<File> files = new ArrayList<>();
                for (String path : with.split(",")) {
                    File f = Files.at(Uri.decode(path));
                    if (f != null && files.size() < Files.MOST) {
                        files.add(f);
                    }
                }
                if (files.isEmpty()) {
                    say("That file isn’t there any more");
                } else {
                    startActivity(Files.share(this, files));
                }
                break;
            default:
        }
    }

    /** Hears from the page how it stands with what it plays. */
    private void plays(JSONObject what) {
        playing = what == null || what.length() == 0 ? null : what;
        PlayService.tell(this, playing);
        // For a video the web view does both of these. When the page draws and sounds a film by itself, it's for the app to do.
        boolean own = playing != null && playing.optBoolean("own");
        if (own && filmRuns()) {
            getWindow().addFlags(WindowManager.LayoutParams.FLAG_KEEP_SCREEN_ON);
        } else {
            getWindow().clearFlags(WindowManager.LayoutParams.FLAG_KEEP_SCREEN_ON);
        }
        takeSound(own && !playing.optBoolean("paused"));
        if (shrinks()) {
            try {
                setPictureInPictureParams(small());
            } catch (IllegalStateException e) {
                // This phone has none after all.
            }
        }
    }

    /** Has other apps be silent meanwhile, and pauses when one of them, or a call, is to be heard. */
    private void takeSound(boolean take) {
        AudioManager sound = getSystemService(AudioManager.class);
        if (take && heard == null) {
            heard = new AudioFocusRequest.Builder(AudioManager.AUDIOFOCUS_GAIN)
                    .setAudioAttributes(new AudioAttributes.Builder().setUsage(AudioAttributes.USAGE_MEDIA)
                            .setContentType(AudioAttributes.CONTENT_TYPE_MOVIE).build())
                    .setOnAudioFocusChangeListener(change -> {
                        if (change == AudioManager.AUDIOFOCUS_LOSS || change == AudioManager.AUDIOFOCUS_LOSS_TRANSIENT) {
                            play("pause", 0);
                        }
                    })
                    .build();
            sound.requestAudioFocus(heard);
        } else if (!take && heard != null) {
            sound.abandonAudioFocusRequest(heard);
            heard = null;
        }
    }

    /** Has the page's player do something. */
    void play(String what, double at) {
        if (web != null && main && ready) {
            web.evaluateJavascript("godlPlay(" + JSONObject.quote(what) + "," + at + ")", null);
        }
    }

    private boolean shrinks() {
        return getPackageManager().hasSystemFeature(PackageManager.FEATURE_PICTURE_IN_PICTURE);
    }

    private boolean filmRuns() {
        return playing != null && playing.optBoolean("film") && !playing.optBoolean("paused");
    }

    /** What the small window is like: as wide as the film, as far as Android goes along with that. */
    private PictureInPictureParams small() {
        PictureInPictureParams.Builder b = new PictureInPictureParams.Builder();
        int wide = playing == null ? 0 : playing.optInt("wide"), high = playing == null ? 0 : playing.optInt("high");
        if (wide > 0 && high > 0) {
            double shape = Math.max(1 / 2.35, Math.min(2.35, (double) wide / high));
            b.setAspectRatio(new Rational((int) (shape * 1000), 1000));
        }
        b.setActions(PlayService.buttons(this, playing != null && playing.optBoolean("paused")));
        if (Build.VERSION.SDK_INT >= 31) {
            b.setAutoEnterEnabled(filmRuns());
        }
        return b.build();
    }

    /** Goes on in a small window over whatever else the user does. */
    private void shrink() {
        boolean done = false;
        try {
            done = shrinks() && enterPictureInPictureMode(small());
        } catch (IllegalStateException e) {
            // As below.
        }
        if (!done) {
            say("This phone doesn’t let godl have a small window");
        }
    }

    @Override
    protected void onUserLeaveHint() {
        super.onUserLeaveHint();
        // Later versions do it by themselves.
        if (Build.VERSION.SDK_INT < 31 && filmRuns() && shrinks()) {
            try {
                enterPictureInPictureMode(small());
            } catch (IllegalStateException e) {
                // It's heard all the same.
            }
        }
    }

    @Override
    public void onPictureInPictureModeChanged(boolean in, Configuration c) {
        super.onPictureInPictureModeChanged(in, c);
        web.evaluateJavascript("window.godlSmall&&godlSmall(" + in + ")", null);
        // It shows a film then, and not how the downloads are.
        DaemonService.seen(this, in || !onScreen ? null : this);
        if (!in && !onScreen) {
            play("pause", 0);   // The small window was closed.
        }
    }

    /** Has the page say how it is with a new version of godl. */
    void version() {
        if (main && ready) {
            web.evaluateJavascript("godlVersion(" + Updates.state(this) + ")", null);
        }
    }

    /** Goes to where the user can let godl install apps, which is all that Android offers for it. */
    void allow(boolean andUpdate) {
        try {
            startActivityForResult(new Intent(Settings.ACTION_MANAGE_UNKNOWN_APP_SOURCES, Uri.fromParts("package", getPackageName(), null)),
                    andUpdate ? ALLOW_AND_UPDATE : ALLOW);
        } catch (ActivityNotFoundException e) {
            if (andUpdate) {
                Updates.wanted(getApplicationContext());   // Android asks for it then, or says no.
            }
        }
    }

    /**
     * Goes to where the user can let godl use every folder. It has explained why by then: the page asks only for a folder that
     * needs it. Until Android 11 what's asked for at the start is enough.
     */
    private void allowFiles() {
        if (Build.VERSION.SDK_INT < 30) {
            folders(true);
            return;
        }
        Uri us = Uri.fromParts("package", getPackageName(), null);
        for (Intent i : new Intent[] {new Intent(Settings.ACTION_MANAGE_APP_ALL_FILES_ACCESS_PERMISSION, us),
                new Intent(Settings.ACTION_MANAGE_ALL_FILES_ACCESS_PERMISSION)}) {
            try {
                startActivityForResult(i, ALLOW_FILES);
                return;
            } catch (ActivityNotFoundException | SecurityException e) {
                // Some phones have only the list of all apps, and some TVs neither.
            }
        }
        say("This device has no setting for that");
        folders(true);
    }

    /** Has the page know which folders godl may use, and whether that's the answer to what it asked. */
    private void folders(boolean asked) {
        if (main && ready) {
            boolean asks = Build.VERSION.SDK_INT >= 30;
            web.evaluateJavascript("window.godlFolders&&godlFolders({asks:" + asks + ",allowed:" + (!asks || Environment.isExternalStorageManager()) + "},"
                    + asked + ")", null);
        }
    }

    /** Hands a finished file, or an address of godl's to play something from, to whichever app the phone has for it. */
    private void openElsewhere(String what) {
        if (!what.startsWith("/")) {
            Uri u = Uri.parse(what);
            if (isOurs(u)) {
                view(u, u.getPath(), "video/*");
            }
            return;
        }
        File f = Files.at(what);
        if (f == null) {
            say("That file isn’t there any more");
            return;
        }
        // Other apps do more with what's in Android's own index: a gallery goes on to the next photo.
        MediaScannerConnection.scanFile(this, new String[] {f.getPath()}, null,
                (path, u) -> runOnUiThread(() -> view(u == null ? Files.address(this, f) : u, f.getName(), "*/*")));
    }

    void view(Uri u, String name, String otherwise) {
        Intent i = new Intent(Intent.ACTION_VIEW).setDataAndType(u, Files.type(name, otherwise)).addFlags(Intent.FLAG_GRANT_READ_URI_PERMISSION);
        if (!"content".equals(u.getScheme())) {
            i = Intent.createChooser(i, null);
        }
        try {
            startActivity(i);
        } catch (ActivityNotFoundException e) {
            say("No app on this phone opens that");
        }
    }

    @Override
    public void onBackPressed() {
        if (fullscreen != null) {
            fullscreenDone.onCustomViewHidden();
        } else if (web.canGoBack()) {
            web.goBack();
        } else {
            moveTaskToBack(true);
        }
    }

    @Override
    protected void onActivityResult(int request, int result, Intent data) {
        if (request == ALLOW_FILES) {
            folders(true);   // Whatever the result says: it's about the screen, and not the answer.
        } else if (request == PICK_FILE && picking != null) {
            ClipData several = result == RESULT_OK && data != null ? data.getClipData() : null;
            Uri[] all = several == null ? WebChromeClient.FileChooserParams.parseResult(result, data) : new Uri[several.getItemCount()];
            for (int i = 0; several != null && i < all.length; i++) {
                all[i] = several.getItemAt(i).getUri();
            }
            picking.onReceiveValue(all);
            picking = null;
        } else if (request == ALLOW_AND_UPDATE && Updates.allowed(this)) {
            Updates.wanted(getApplicationContext());
        } else if (request == ALLOW_AND_UPDATE) {
            Updates.denied();
        }
    }

    private final class Page extends WebViewClient {
        private boolean tried;

        @Override
        public boolean shouldOverrideUrlLoading(WebView v, WebResourceRequest r) {
            Uri u = r.getUrl();
            if (isOurs(u)) {
                return false;
            }
            if (String.valueOf(u.getScheme()).startsWith("godl-")) {
                if (r.isForMainFrame() && main) {
                    act(u.getScheme(), u.getEncodedSchemeSpecificPart());
                }
                return true;
            }
            try {
                startActivity(new Intent(Intent.ACTION_VIEW, u));
            } catch (ActivityNotFoundException e) {
                say("No app on this phone opens that");
            }
            return true;
        }

        @Override
        public void onPageStarted(WebView v, String url, Bitmap icon) {
            Uri u = Uri.parse(url);
            main = isOurs(u) && "/".equals(u.getPath());
            ready = false;
            plays(null);
            fit();
        }

        @Override
        public void onPageFinished(WebView v, String url) {
            tried = false;
            ready = isOurs(Uri.parse(url));
            fit();
            version();
            if (main) {
                v.evaluateJavascript("window.godlShrinks&&godlShrinks(" + shrinks() + ")", null);
            }
            folders(false);
            hand();
        }

        /** Something has been opened or closed, if only within the page. */
        @Override
        public void doUpdateVisitedHistory(WebView v, String url, boolean again) {
            v.postDelayed(() -> v.evaluateJavascript("!!window.godlDark&&godlDark()", is -> {
                if (dark != "true".equals(is)) {
                    dark = !dark;
                    dress();
                }
            }), 50);
        }

        @Override
        public void onReceivedHttpAuthRequest(WebView v, HttpAuthHandler h, String host, String realm) {
            if (username != null && !tried) {
                tried = true;
                h.proceed(username, password);
                return;
            }
            h.cancel();
            // The settings changed since: find out what it wants now.
            if (!tried) {
                tried = true;
                open();
            }
        }

        @Override
        public void onReceivedSslError(WebView v, SslErrorHandler h, SslError e) {
            // godl makes its own certificate, and nothing leaves the phone on the way to it.
            Uri u = Uri.parse(e.getUrl());
            if (isOurs(u) && "127.0.0.1".equals(u.getHost())) {
                h.proceed();
            } else {
                h.cancel();
            }
        }

        /** The phone was short of memory. Without this the whole app would go, and the downloads with it. */
        @Override
        public boolean onRenderProcessGone(WebView v, RenderProcessGoneDetail d) {
            if (v == web) {
                root.removeAllViews();
                fullscreen = null;
                main = true;
                ready = dark = false;
                plays(null);
                v.destroy();
                addPage();
                dress();
                open();
            }
            return true;
        }
    }

    private final class Chrome extends WebChromeClient {
        /** In place of a grey play button, until a video is there. */
        @Override
        public Bitmap getDefaultVideoPoster() {
            return Bitmap.createBitmap(1, 1, Bitmap.Config.ARGB_8888);
        }

        @Override
        public boolean onShowFileChooser(WebView v, ValueCallback<Uri[]> done, FileChooserParams p) {
            if (picking != null) {
                picking.onReceiveValue(null);
            }
            picking = done;
            // By type, .torrent files are often not recognised.
            Intent i = new Intent(Intent.ACTION_GET_CONTENT).addCategory(Intent.CATEGORY_OPENABLE).setType("*/*");
            i.putExtra(Intent.EXTRA_ALLOW_MULTIPLE, p.getMode() == FileChooserParams.MODE_OPEN_MULTIPLE);
            try {
                startActivityForResult(i, PICK_FILE);
            } catch (ActivityNotFoundException e) {
                picking = null;
                return false;
            }
            return true;
        }

        @Override
        public void onShowCustomView(View view, CustomViewCallback done) {
            fullscreen = view;
            fullscreenDone = done;
            root.addView(view, ViewGroup.LayoutParams.MATCH_PARENT, ViewGroup.LayoutParams.MATCH_PARENT);
            web.setVisibility(View.GONE);
            // A film is wider than it's high, but not all that's filmed with a phone.
            web.evaluateJavascript("godlWide()", is -> {
                if ("true".equals(is) && fullscreen != null) {
                    setRequestedOrientation(ActivityInfo.SCREEN_ORIENTATION_SENSOR_LANDSCAPE);
                }
            });
            dress();
        }

        @Override
        public void onHideCustomView() {
            if (fullscreen != null) {
                root.removeView(fullscreen);
                fullscreen = null;
                web.setVisibility(View.VISIBLE);
                setRequestedOrientation(ActivityInfo.SCREEN_ORIENTATION_UNSPECIFIED);
                dress();
            }
        }
    }
}
