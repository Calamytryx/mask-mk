package mk.mask.app;

import android.Manifest;
import android.app.Activity;
import android.content.Intent;
import android.content.SharedPreferences;
import android.content.pm.PackageManager;
import android.net.Uri;
import android.net.http.SslError;
import android.os.Bundle;
import android.view.WindowManager;
import android.webkit.JavascriptInterface;
import android.webkit.PermissionRequest;
import android.webkit.SslErrorHandler;
import android.webkit.ValueCallback;
import android.webkit.WebChromeClient;
import android.webkit.WebResourceError;
import android.webkit.WebResourceRequest;
import android.webkit.WebResourceResponse;
import android.webkit.WebSettings;
import android.webkit.WebView;
import android.webkit.WebViewClient;

import java.io.ByteArrayInputStream;
import java.io.FileNotFoundException;
import java.io.IOException;
import java.io.InputStream;
import java.util.ArrayList;
import java.util.HashMap;
import java.util.Locale;
import java.util.Map;

/**
 * mask.mk for Android: a thin shell around a WebView.
 *
 *  - Standalone: the whole app is bundled in assets/web and served from a virtual https origin
 *    (a secure context, so the camera works), fully offline.
 *  - Pair with PC: loads the tracker page served by the PC app (Wi-Fi https, or USB through adb reverse).
 *    The PC's self-signed certificate is accepted only for the private address the user chose.
 *  - Nothing else may leave the phone: every other host is blocked here (this also stops MediaPipe's
 *    built-in usage-logging beacon).
 */
public class MainActivity extends Activity {
    static final String ASSET_HOST = "appassets.androidplatform.net";
    static final String ASSET_BASE = "https://" + ASSET_HOST + "/";
    static final int REQ_PERMS = 41;
    static final int REQ_FILE = 42;
    static final int DEFAULT_LAN_PORT = 8418;
    static final int USB_PORT = 8417;

    WebView web;
    /** The one non-bundled host the page may talk to: the paired PC, or localhost for USB. */
    volatile String trustedHost = null;
    volatile int trustedPort = -1;
    volatile boolean onLauncher = true;

    PermissionRequest pendingWeb = null;
    ValueCallback<Uri[]> pendingFile = null;

    // ------------------------------------------------------------------ lifecycle

    @Override
    protected void onCreate(Bundle state) {
        super.onCreate(state);
        getWindow().addFlags(WindowManager.LayoutParams.FLAG_KEEP_SCREEN_ON);
        web = new WebView(this);
        web.setBackgroundColor(0xFF0A0A0C);
        WebSettings s = web.getSettings();
        s.setJavaScriptEnabled(true);
        s.setDomStorageEnabled(true);
        s.setMediaPlaybackRequiresUserGesture(false);
        s.setAllowFileAccess(false);
        s.setAllowContentAccess(false);
        s.setAllowFileAccessFromFileURLs(false);
        s.setAllowUniversalAccessFromFileURLs(false);
        s.setMixedContentMode(WebSettings.MIXED_CONTENT_NEVER_ALLOW);
        s.setGeolocationEnabled(false);
        s.setSupportMultipleWindows(false);
        web.addJavascriptInterface(new Bridge(), "AndroidBridge");
        web.setWebViewClient(new Client());
        web.setWebChromeClient(new Chrome());
        setContentView(web);
        if (!openFromIntent(getIntent())) {
            showLauncher(null);
        }
    }

    @Override
    protected void onNewIntent(Intent intent) {
        super.onNewIntent(intent);
        setIntent(intent);
        openFromIntent(intent);
    }

    @Override
    public void onBackPressed() {
        if (!onLauncher) {
            showLauncher(null);   // leaves the tracker / app, back to the start screen
        } else {
            super.onBackPressed();
        }
    }

    @Override
    protected void onDestroy() {
        if (web != null) {
            web.destroy();
        }
        super.onDestroy();
    }

    // ------------------------------------------------------------------ navigation

    void showLauncher(String error) {
        String url = ASSET_BASE + "launcher.html";
        if (error != null) {
            url += "?err=" + Uri.encode(error);
        }
        trustedHost = null;
        trustedPort = -1;
        web.loadUrl(url);
    }

    /** Opened from the PC's QR code or its USB button. */
    boolean openFromIntent(Intent intent) {
        Uri d = intent == null ? null : intent.getData();
        if (d == null || d.getPath() == null || !d.getPath().startsWith("/phone")) {
            return false;
        }
        String host = d.getHost();
        if ("http".equals(d.getScheme()) && "localhost".equals(host)) {
            openUsb();
            return true;
        }
        if ("https".equals(d.getScheme()) && host != null && isPrivateHost(host)) {
            int port = d.getPort() > 0 ? d.getPort() : DEFAULT_LAN_PORT;
            trust(host, port);
            web.loadUrl("https://" + host + ":" + port + "/phone" + (d.getFragment() != null ? "#" + d.getFragment() : ""));
            return true;
        }
        showLauncher("That link is not a mask.mk PC address on your network.");
        return true;
    }

    void trust(String host, int port) {
        trustedHost = host.toLowerCase(Locale.ROOT);
        trustedPort = port;
    }

    void openUsb() {
        trust("localhost", USB_PORT);
        web.loadUrl("http://localhost:" + USB_PORT + "/phone");
    }

    /** Only addresses on the local network (or this phone) may ever be trusted with a self-signed certificate. */
    static boolean isPrivateHost(String h) {
        if (h == null) {
            return false;
        }
        h = h.toLowerCase(Locale.ROOT);
        if (h.equals("localhost") || h.endsWith(".local")) {
            return true;
        }
        String[] p = h.split("\\.");
        if (p.length != 4) {
            return false;
        }
        int[] n = new int[4];
        try {
            for (int i = 0; i < 4; i++) {
                n[i] = Integer.parseInt(p[i]);
                if (n[i] < 0 || n[i] > 255) {
                    return false;
                }
            }
        } catch (NumberFormatException e) {
            return false;
        }
        return n[0] == 10 || n[0] == 127 || (n[0] == 192 && n[1] == 168) || (n[0] == 172 && n[1] >= 16 && n[1] <= 31) || (n[0] == 169 && n[1] == 254);
    }

    boolean hostAllowed(Uri u) {
        String h = u.getHost();
        if (h == null) {
            return false;
        }
        if (ASSET_HOST.equals(h)) {
            return true;
        }
        String t = trustedHost;
        return t != null && t.equalsIgnoreCase(h);
    }

    // ------------------------------------------------------------------ bundled files

    static final Map<String, String> MIME = new HashMap<String, String>();
    static {
        MIME.put("html", "text/html");
        MIME.put("js", "text/javascript");
        MIME.put("mjs", "text/javascript");
        MIME.put("css", "text/css");
        MIME.put("json", "application/json");
        MIME.put("wasm", "application/wasm");
        MIME.put("png", "image/png");
        MIME.put("svg", "image/svg+xml");
        MIME.put("woff2", "font/woff2");
        MIME.put("ttf", "font/ttf");
        MIME.put("task", "application/octet-stream");
    }

    WebResourceResponse text(int code, String reason, String body) {
        Map<String, String> h = new HashMap<String, String>();
        h.put("Cache-Control", "no-store");
        return new WebResourceResponse("text/plain", "utf-8", code, reason, h, new ByteArrayInputStream(body.getBytes()));
    }

    WebResourceResponse asset(Uri u) {
        String path = u.getPath();
        if (path == null || path.equals("/") || path.length() == 0) {
            path = "/launcher.html";
        }
        if (path.contains("..")) {
            return text(400, "Bad Request", "bad path");
        }
        String name = path.substring(1);
        try {
            InputStream in = getAssets().open("web/" + name);
            String ext = name.substring(name.lastIndexOf('.') + 1).toLowerCase(Locale.ROOT);
            String mime = MIME.containsKey(ext) ? MIME.get(ext) : "application/octet-stream";
            Map<String, String> h = new HashMap<String, String>();
            h.put("Cache-Control", "no-cache");
            return new WebResourceResponse(mime, mime.startsWith("text/") || mime.equals("application/json") ? "utf-8" : null, 200, "OK", h, in);
        } catch (FileNotFoundException e) {
            return text(404, "Not Found", "not found");
        } catch (IOException e) {
            return text(500, "Server Error", "read error");
        }
    }

    // ------------------------------------------------------------------ WebView client

    class Client extends WebViewClient {
        @Override
        public WebResourceResponse shouldInterceptRequest(WebView v, WebResourceRequest r) {
            Uri u = r.getUrl();
            if (ASSET_HOST.equals(u.getHost())) {
                return asset(u);
            }
            if (hostAllowed(u)) {
                return null;                       // the paired PC / localhost: normal network request
            }
            return text(403, "Forbidden", "blocked: this app only talks to your own PC");
        }

        @Override
        public boolean shouldOverrideUrlLoading(WebView v, String url) {
            return !hostAllowed(Uri.parse(url));   // never navigate away to some other site
        }

        @Override
        public void onPageStarted(WebView v, String url, android.graphics.Bitmap icon) {
            onLauncher = url != null && url.startsWith(ASSET_BASE + "launcher.html");
        }

        @Override
        public void onReceivedSslError(WebView v, SslErrorHandler handler, SslError error) {
            // The PC app's own self-signed certificate, for the private address the user picked. Nothing else.
            Uri u = Uri.parse(error.getUrl());
            String h = u.getHost();
            if (h != null && isPrivateHost(h) && h.equalsIgnoreCase(trustedHost)) {
                handler.proceed();
            } else {
                handler.cancel();
            }
        }

        @Override
        public void onReceivedError(WebView v, WebResourceRequest r, WebResourceError e) {
            if (r.isForMainFrame() && !onLauncher) {
                showLauncher("Could not reach your PC (" + e.getDescription() + "). Is mask.mk running, on the same Wi-Fi, with the Phone panel open?");
            }
        }
    }

    // ------------------------------------------------------------------ camera, microphone, file picker

    class Chrome extends WebChromeClient {
        @Override
        public void onPermissionRequest(final PermissionRequest req) {
            runOnUiThread(new Runnable() {
                @Override
                public void run() {
                    handlePermission(req);
                }
            });
        }

        @Override
        public boolean onShowFileChooser(WebView v, ValueCallback<Uri[]> cb, FileChooserParams params) {
            if (pendingFile != null) {
                pendingFile.onReceiveValue(null);
            }
            pendingFile = cb;
            try {
                startActivityForResult(params.createIntent(), REQ_FILE);
            } catch (Exception e) {
                pendingFile = null;
                cb.onReceiveValue(null);
                return false;
            }
            return true;
        }
    }

    void handlePermission(PermissionRequest req) {
        if (!hostAllowed(req.getOrigin())) {
            req.deny();
            return;
        }
        ArrayList<String> needed = new ArrayList<String>();
        for (String r : req.getResources()) {
            if (PermissionRequest.RESOURCE_VIDEO_CAPTURE.equals(r) && checkSelfPermission(Manifest.permission.CAMERA) != PackageManager.PERMISSION_GRANTED) {
                needed.add(Manifest.permission.CAMERA);
            }
            if (PermissionRequest.RESOURCE_AUDIO_CAPTURE.equals(r) && checkSelfPermission(Manifest.permission.RECORD_AUDIO) != PackageManager.PERMISSION_GRANTED) {
                needed.add(Manifest.permission.RECORD_AUDIO);
            }
        }
        if (needed.isEmpty()) {
            grantAllowed(req);
            return;
        }
        if (pendingWeb != null) {
            pendingWeb.deny();
        }
        pendingWeb = req;
        requestPermissions(needed.toArray(new String[0]), REQ_PERMS);
    }

    /** Grants what the page asked for, limited to what the user has allowed Android-side. */
    void grantAllowed(PermissionRequest req) {
        ArrayList<String> ok = new ArrayList<String>();
        for (String r : req.getResources()) {
            if (PermissionRequest.RESOURCE_VIDEO_CAPTURE.equals(r) && checkSelfPermission(Manifest.permission.CAMERA) == PackageManager.PERMISSION_GRANTED) {
                ok.add(r);
            } else if (PermissionRequest.RESOURCE_AUDIO_CAPTURE.equals(r) && checkSelfPermission(Manifest.permission.RECORD_AUDIO) == PackageManager.PERMISSION_GRANTED) {
                ok.add(r);
            }
        }
        if (ok.isEmpty()) {
            req.deny();
        } else {
            req.grant(ok.toArray(new String[0]));
        }
    }

    @Override
    public void onRequestPermissionsResult(int code, String[] perms, int[] results) {
        if (code == REQ_PERMS && pendingWeb != null) {
            PermissionRequest req = pendingWeb;
            pendingWeb = null;
            grantAllowed(req);
        }
    }

    @Override
    protected void onActivityResult(int code, int result, Intent data) {
        if (code == REQ_FILE && pendingFile != null) {
            pendingFile.onReceiveValue(WebChromeClient.FileChooserParams.parseResult(result, data));
            pendingFile = null;
        }
    }

    // ------------------------------------------------------------------ start screen <-> native

    class Bridge {
        private boolean fromLauncher() {
            return onLauncher;
        }

        @JavascriptInterface
        public String version() {
            return "1.3.0";
        }

        /** {"host": "...", "pin": "..."} from the last successful pairing, for the form. */
        @JavascriptInterface
        public String saved() {
            if (!fromLauncher()) {
                return "{}";
            }
            SharedPreferences p = getSharedPreferences("calvt", MODE_PRIVATE);
            String host = p.getString("host", "").replace("\\", "").replace("\"", "");
            String pin = p.getString("pin", "").replace("\\", "").replace("\"", "");
            return "{\"host\":\"" + host + "\",\"pin\":\"" + pin + "\"}";
        }

        @JavascriptInterface
        public void standalone() {
            if (!fromLauncher()) {
                return;
            }
            runOnUiThread(new Runnable() {
                @Override
                public void run() {
                    web.loadUrl(ASSET_BASE + "index.html");
                }
            });
        }

        @JavascriptInterface
        public void pairUsb() {
            if (!fromLauncher()) {
                return;
            }
            runOnUiThread(new Runnable() {
                @Override
                public void run() {
                    openUsb();
                }
            });
        }

        @JavascriptInterface
        public void pairWifi(String address, String pinIn) {
            if (!fromLauncher()) {
                return;
            }
            String a = address == null ? "" : address.trim().toLowerCase(Locale.ROOT).replace("https://", "").replace("http://", "");
            int slash = a.indexOf('/');
            if (slash >= 0) {
                a = a.substring(0, slash);
            }
            int port = DEFAULT_LAN_PORT;
            int colon = a.lastIndexOf(':');
            if (colon > 0) {
                try {
                    port = Integer.parseInt(a.substring(colon + 1));
                } catch (NumberFormatException e) {
                    port = -1;
                }
                a = a.substring(0, colon);
            }
            final String host = a;
            final int fport = port;
            final String pin = (pinIn == null ? "" : pinIn).replaceAll("[^A-Za-z0-9]", "").toUpperCase(Locale.ROOT);
            if (!isPrivateHost(host) || fport < 1 || fport > 65535) {
                fail("Use your PC's address on this Wi-Fi, like 192.168.1.20 (shown in the PC app's Phone panel).");
                return;
            }
            if (pin.length() != 8) {
                fail("The PIN has 8 characters (shown in the PC app's Phone panel).");
                return;
            }
            getSharedPreferences("calvt", MODE_PRIVATE).edit().putString("host", host + (fport == DEFAULT_LAN_PORT ? "" : ":" + fport)).putString("pin", pin).apply();
            runOnUiThread(new Runnable() {
                @Override
                public void run() {
                    trust(host, fport);
                    web.loadUrl("https://" + host + ":" + fport + "/phone#" + pin);
                }
            });
        }

        private void fail(final String msg) {
            runOnUiThread(new Runnable() {
                @Override
                public void run() {
                    web.evaluateJavascript("window.showError && window.showError(" + org.json.JSONObject.quote(msg) + ")", null);
                }
            });
        }
    }
}
