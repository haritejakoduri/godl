package io.github.haritejakoduri.godl;

import android.Manifest;
import android.app.Activity;
import android.content.ActivityNotFoundException;
import android.content.Intent;
import android.content.pm.PackageManager;
import android.graphics.Insets;
import android.net.Uri;
import android.net.http.SslError;
import android.os.Build;
import android.os.Bundle;
import android.view.View;
import android.view.ViewGroup;
import android.view.WindowInsets;
import android.webkit.HttpAuthHandler;
import android.webkit.SslErrorHandler;
import android.webkit.ValueCallback;
import android.webkit.WebChromeClient;
import android.webkit.WebResourceRequest;
import android.webkit.WebSettings;
import android.webkit.WebView;
import android.webkit.WebViewClient;
import android.widget.FrameLayout;
import org.json.JSONObject;

/** A window on godl's web interface. */
public final class MainActivity extends Activity {
    private static final int PICK_FILE = 1;

    private FrameLayout root;
    private WebView web;
    private View fullscreen;
    private WebChromeClient.CustomViewCallback fullscreenDone;
    private ValueCallback<Uri[]> picking;
    /** "http://127.0.0.1:8787", say. */
    private String origin = "";
    private String username, password;
    /** What another app shared, until the page is there to take it. */
    private String shared;

    @Override
    protected void onCreate(Bundle state) {
        super.onCreate(state);
        root = new FrameLayout(this);
        root.setBackgroundColor(getColor(R.color.background));
        web = new WebView(this);
        web.setBackgroundColor(getColor(R.color.background));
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

    private void ask(String permission) {
        if (checkSelfPermission(permission) != PackageManager.PERMISSION_GRANTED) {
            requestPermissions(new String[] {permission}, 0);
        }
    }

    @Override
    protected void onStart() {
        super.onStart();
        DaemonService.visible = true;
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
        String text = Intent.ACTION_SEND.equals(i.getAction())
                ? i.getStringExtra(Intent.EXTRA_TEXT)
                : Intent.ACTION_VIEW.equals(i.getAction()) ? i.getDataString() : null;
        if (text == null) {
            return;
        }
        // Apps like to put a title in front of the link.
        for (String word : text.split("\\s+")) {
            if (word.matches("(?i)(https?://|magnet:\\?).+")) {
                shared = word;
                return;
            }
        }
    }

    /** Fills in the page's form. Starting the download is left to the user. */
    private void hand() {
        if (shared != null && isOurs(Uri.parse(String.valueOf(web.getUrl())))) {
            web.evaluateJavascript("window.godlShare && godlShare(" + JSONObject.quote(shared) + ")", null);
            shared = null;
        }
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
            if (Build.VERSION.SDK_INT >= 30) {
                if (on) {
                    root.getWindowInsetsController().show(WindowInsets.Type.systemBars());
                } else {
                    root.getWindowInsetsController().hide(WindowInsets.Type.systemBars());
                }
            }
        }
    }
}
