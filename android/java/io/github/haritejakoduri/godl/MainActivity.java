package io.github.haritejakoduri.godl;

import android.Manifest;
import android.app.Activity;
import android.app.DownloadManager;
import android.content.ActivityNotFoundException;
import android.content.Intent;
import android.content.pm.PackageManager;
import android.content.res.Configuration;
import android.graphics.Bitmap;
import android.graphics.Canvas;
import android.graphics.Insets;
import android.graphics.Paint;
import android.media.MediaScannerConnection;
import android.net.Uri;
import android.net.http.SslError;
import android.os.Build;
import android.os.Bundle;
import android.view.View;
import android.view.ViewGroup;
import android.view.WindowInsets;
import android.view.WindowInsetsController;
import android.webkit.HttpAuthHandler;
import android.webkit.MimeTypeMap;
import android.webkit.SslErrorHandler;
import android.webkit.ValueCallback;
import android.webkit.WebChromeClient;
import android.webkit.WebResourceRequest;
import android.webkit.WebSettings;
import android.webkit.WebView;
import android.webkit.WebViewClient;
import android.widget.FrameLayout;
import android.widget.Toast;
import java.util.Locale;
import org.json.JSONObject;

/** A window on godl's web interface. */
public final class MainActivity extends Activity {
    /** What a message's button asks of the page, and of which download. */
    static final String ADD = "godlAdd", WATCH = "godlWatch", OPEN = "godlOpen", SHOW = "godlShow", JOB = "job";

    private static final int PICK_FILE = 1;

    private Frame root;
    private WebView web;
    private View fullscreen;
    private WebChromeClient.CustomViewCallback fullscreenDone;
    private ValueCallback<Uri[]> picking;
    /** "http://127.0.0.1:8787", say. */
    private String origin = "";
    private String username, password;
    /** What to ask of the page, in its own words, once it's there: what another app shared, or a message's button. */
    private String wish;

    @Override
    protected void onCreate(Bundle state) {
        super.onCreate(state);
        root = new Frame();
        web = new WebView(this);
        WebSettings s = web.getSettings();
        s.setJavaScriptEnabled(true);
        s.setDomStorageEnabled(true);
        s.setMediaPlaybackRequiresUserGesture(false);
        s.setAllowFileAccess(false);
        s.setAllowContentAccess(false);
        web.setWebViewClient(new Page());
        web.setWebChromeClient(new Chrome());
        root.addView(web);
        setContentView(root);
        colour();
        if (Build.VERSION.SDK_INT >= 30) {
            // Newer versions put the app under the system's bars.
            getWindow().setDecorFitsSystemWindows(false);
            root.setOnApplyWindowInsetsListener((v, in) -> {
                Insets i = in.getInsets(WindowInsets.Type.systemBars() | WindowInsets.Type.displayCutout() | WindowInsets.Type.ime());
                v.setPadding(i.left, i.top, i.right, i.bottom);
                return WindowInsets.CONSUMED;
            });
        }
        if (Build.VERSION.SDK_INT >= 33) {
            ask(Manifest.permission.POST_NOTIFICATIONS);
        } else if (Build.VERSION.SDK_INT <= 29) {
            ask(Manifest.permission.WRITE_EXTERNAL_STORAGE);
        }
        if (state == null) {
            take(getIntent());
        }
        open();
    }

    /** What's behind the system's bars goes on from the page: its header at the top, its sections along the bottom. */
    private final class Frame extends FrameLayout {
        private final Paint header = new Paint(), bar = new Paint();

        Frame() {
            super(MainActivity.this);
            setWillNotDraw(false);
        }

        @Override
        protected void onDraw(Canvas c) {
            int w = getWidth(), h = getHeight(), top = getPaddingTop();
            c.drawRect(0, 0, w, top, header);
            c.drawRect(0, top, getPaddingLeft(), h, header);
            c.drawRect(w - getPaddingRight(), top, w, h, bar);
            c.drawRect(0, h - getPaddingBottom(), w, h, bar);
        }
    }

    /** Takes on the phone's light or dark colours, as the page does. */
    private void colour() {
        boolean dark = getResources().getBoolean(R.bool.dark);
        root.header.setColor(getColor(R.color.header));
        root.bar.setColor(getColor(R.color.bar));
        root.setBackgroundColor(getColor(R.color.page));
        web.setBackgroundColor(getColor(R.color.page));
        getWindow().setStatusBarColor(getColor(R.color.header));
        if (Build.VERSION.SDK_INT >= 27) {
            getWindow().setNavigationBarColor(getColor(R.color.bar));
            root.setSystemUiVisibility(dark ? 0 : View.SYSTEM_UI_FLAG_LIGHT_NAVIGATION_BAR);
        }
        // Later versions go by the app's theme.
        if (Build.VERSION.SDK_INT >= 29 && Build.VERSION.SDK_INT < 33) {
            web.getSettings().setForceDark(dark ? WebSettings.FORCE_DARK_ON : WebSettings.FORCE_DARK_OFF);
        }
    }

    @Override
    public void onConfigurationChanged(Configuration c) {
        super.onConfigurationChanged(c);
        colour();
    }

    private void ask(String permission) {
        if (checkSelfPermission(permission) != PackageManager.PERMISSION_GRANTED) {
            requestPermissions(new String[] {permission}, 0);
        }
    }

    @Override
    protected void onStart() {
        super.onStart();
        DaemonService.visible = true;
        DaemonService.quiet(this);
        startForegroundService(new Intent(this, DaemonService.class));
    }

    @Override
    protected void onStop() {
        DaemonService.visible = false;
        super.onStop();
    }

    @Override
    protected void onDestroy() {
        web.destroy();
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
                    web.loadData(Uri.encode("godl couldn't start.\n\n" + e), "text/plain", "utf-8");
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
        if (web.getProgress() == 100) {
            hand();
        }
    }

    private void take(Intent i) {
        String action = String.valueOf(i.getAction()), text = null;
        switch (action) {
            case ADD:
            case WATCH:
            case OPEN:
            case SHOW:
                wish = action + "(" + JSONObject.quote(i.getStringExtra(JOB)) + ")";
                break;
            case Intent.ACTION_SEND:
                text = i.getStringExtra(Intent.EXTRA_TEXT);
                break;
            case Intent.ACTION_VIEW:
                text = i.getDataString();
                break;
            default:
        }
        if (text == null) {
            return;
        }
        // Apps like to put a title in front of the link.
        for (String word : text.split("\\s+")) {
            if (word.matches("(?i)(https?://|magnet:\\?).+")) {
                // Only fills in the page's form. Starting the download is left to the user.
                wish = "godlShare(" + JSONObject.quote(word) + ")";
                return;
            }
        }
    }

    private void hand() {
        if (wish != null && isOurs(Uri.parse(String.valueOf(web.getUrl())))) {
            web.evaluateJavascript(wish, null);
            wish = null;
        }
    }

    /** Hands a finished file, or an address of godl's to play something from, to whichever app the phone has for it. */
    private void openElsewhere(String what) {
        if (!what.startsWith("/")) {
            Uri u = Uri.parse(what);
            view(u, u.getLastPathSegment(), "video/*");
            return;
        }
        // Another app can't be given a path, only what Android's index of files has it under.
        MediaScannerConnection.scanFile(this, new String[] {what}, null, (path, u) -> runOnUiThread(() -> {
            if (u == null) {
                tell("That file isn’t there any more");
            } else {
                view(u, path, "*/*");
            }
        }));
    }

    private void view(Uri u, String name, String otherwise) {
        String type = MimeTypeMap.getSingleton().getMimeTypeFromExtension(name.substring(name.lastIndexOf('.') + 1).toLowerCase(Locale.ROOT));
        Intent i = new Intent(Intent.ACTION_VIEW).setDataAndType(u, type == null ? otherwise : type).addFlags(Intent.FLAG_GRANT_READ_URI_PERMISSION);
        if ("application/vnd.android.package-archive".equals(type)) {
            // Installing takes a permission that's better left to the phone's own file app.
            i = new Intent(DownloadManager.ACTION_VIEW_DOWNLOADS);
            tell("Install it from here, in the folder “godl”");
        } else if (!"content".equals(u.getScheme())) {
            i = Intent.createChooser(i, null);
        }
        try {
            startActivity(i);
        } catch (ActivityNotFoundException e) {
            tell("No app on this phone opens that");
        }
    }

    private void tell(String text) {
        Toast.makeText(this, text, Toast.LENGTH_LONG).show();
    }

    private boolean isOurs(Uri u) {
        return origin.equals(u.getScheme() + "://" + u.getAuthority());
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
        if (request == PICK_FILE && picking != null) {
            picking.onReceiveValue(WebChromeClient.FileChooserParams.parseResult(result, data));
            picking = null;
        }
    }

    private final class Page extends WebViewClient {
        private boolean asked;

        @Override
        public boolean shouldOverrideUrlLoading(WebView v, WebResourceRequest r) {
            if (isOurs(r.getUrl())) {
                return false;
            }
            if ("godl-open".equals(r.getUrl().getScheme())) {
                openElsewhere(r.getUrl().getSchemeSpecificPart());
                return true;
            }
            try {
                startActivity(new Intent(Intent.ACTION_VIEW, r.getUrl()));
            } catch (ActivityNotFoundException e) {
                // Nothing on the phone opens such links.
            }
            return true;
        }

        @Override
        public void onPageFinished(WebView v, String url) {
            asked = false;
            hand();
        }

        @Override
        public void onReceivedHttpAuthRequest(WebView v, HttpAuthHandler h, String host, String realm) {
            if (username != null && !asked) {
                asked = true;
                h.proceed(username, password);
                return;
            }
            h.cancel();
            // The settings changed since: find out what it wants now.
            if (!asked) {
                asked = true;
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
            bars(false);
        }

        @Override
        public void onHideCustomView() {
            if (fullscreen != null) {
                root.removeView(fullscreen);
                fullscreen = null;
                web.setVisibility(View.VISIBLE);
                bars(true);
            }
        }

        private void bars(boolean on) {
            if (Build.VERSION.SDK_INT < 30) {
                getWindow().getDecorView().setSystemUiVisibility(on ? 0 : View.SYSTEM_UI_FLAG_FULLSCREEN | View.SYSTEM_UI_FLAG_HIDE_NAVIGATION
                        | View.SYSTEM_UI_FLAG_IMMERSIVE_STICKY);
                return;
            }
            WindowInsetsController c = root.getWindowInsetsController();
            c.setSystemBarsBehavior(WindowInsetsController.BEHAVIOR_SHOW_TRANSIENT_BARS_BY_SWIPE);
            if (on) {
                c.show(WindowInsets.Type.systemBars());
            } else {
                c.hide(WindowInsets.Type.systemBars());
            }
        }
    }
}
