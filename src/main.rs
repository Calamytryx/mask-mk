#![cfg_attr(all(windows, not(debug_assertions)), windows_subsystem = "windows")]
//! mask.mk — local server.
//!
//! Serves the app (embedded in the binary), stores shared state, and relays live tracking from
//! the control page to OBS overlay pages:
//!
//!   http://localhost:8417/          control page (webcam, mic, settings)
//!   http://localhost:8417/overlay   OBS Browser Source (just the model, transparent)
//!
//! Same HTTP/WebSocket contract as the original Node server, so the web UI is unchanged.

use axum::{
    body::Body,
    extract::{
        ws::{Message, WebSocket, WebSocketUpgrade},
        State,
    },
    http::{header, HeaderMap, HeaderValue, Method, Request, StatusCode, Uri},
    middleware::{self, Next},
    response::{IntoResponse, Response},
    routing::{any, get},
    Router,
};
use http_body_util::BodyExt;
use rust_embed::RustEmbed;
use serde::Deserialize;
use serde_json::value::RawValue;
use std::{
    collections::HashMap,
    io::{Read, Write},
    net::{IpAddr, Ipv4Addr, SocketAddr, TcpStream, UdpSocket},
    path::{Path, PathBuf},
    process::Stdio,
    sync::{
        atomic::{AtomicU64, Ordering},
        Arc, Mutex,
    },
    time::{Duration, Instant},
};
use tokio::{io::AsyncWriteExt, sync::mpsc};
use tokio_util::io::ReaderStream;
use tokio_rustls::TlsAcceptor;

const APP_NAME: &str = "mask.mk";
const SLUG: &str = "mask-mk";
const LEGACY_SLUGS: &[&str] = &["calamytryx-vtuber-studio", "mc-skin-vtuber-studio"];

/// First set variable among several names (the new MASKMK_* name first, older names still work).
fn env_any(keys: &[&str]) -> Option<String> {
    keys.iter().find_map(|k| std::env::var(k).ok())
}
const DEFAULT_PORT: u16 = 8417;
const MAX_BACKGROUND: u64 = 200_000_000;
const MAX_WS_MESSAGE: usize = 32_000_000;

#[derive(RustEmbed)]
#[folder = "web/"]
struct Assets;

// ---------------------------------------------------------------- shared state

#[derive(Clone, Copy, PartialEq, Eq)]
enum Role {
    Unknown,
    Control,
    Overlay,
    /// A phone (or other device) streaming tracking data to the control page.
    Tracker,
}

struct Client {
    role: Role,
    tx: mpsc::Sender<Message>,
    /// Connected through the Wi-Fi (HTTPS) listener: must pair with the token, can only ever be a Tracker.
    lan: bool,
}

#[derive(Clone)]
struct LanInfo {
    port: u16,
}

struct Shared {
    port: u16,
    lan_port: u16,
    data: PathBuf,
    clients: Mutex<HashMap<u64, Client>>,
    next_id: AtomicU64,
    state_write: tokio::sync::Mutex<()>,
    token: Mutex<String>,
    lan: tokio::sync::Mutex<Option<LanInfo>>,
    lan_ip_override: Option<IpAddr>,
}
type App = Arc<Shared>;

impl Shared {
    fn state_file(&self) -> PathBuf {
        self.data.join("state.json")
    }
    fn bg_file(&self) -> PathBuf {
        self.data.join("background.bin")
    }
    fn bg_meta(&self) -> PathBuf {
        self.data.join("background.json")
    }

    /// Queue `text` for every matching client. Live tracking is realtime, so a client that has
    /// fallen far behind just misses messages instead of making the queue grow.
    fn broadcast(&self, text: &str, except: Option<u64>, only: Option<Role>) {
        let clients = self.clients.lock().unwrap();
        for (id, c) in clients.iter() {
            if Some(*id) == except || only.is_some_and(|r| c.role != r) {
                continue;
            }
            let _ = c.tx.try_send(Message::Text(text.to_owned().into()));
        }
    }

    fn announce_overlays(&self) {
        let n = self.clients.lock().unwrap().values().filter(|c| c.role == Role::Overlay).count();
        self.broadcast(&format!(r#"{{"type":"overlays","count":{n}}}"#), None, Some(Role::Control));
    }

    /// Control pages learn how many phones are streaming; phones learn whether a control page is open.
    fn announce_peers(&self) {
        let clients = self.clients.lock().unwrap();
        let controls = clients.values().filter(|c| c.role == Role::Control).count();
        let trackers = clients.values().filter(|c| c.role == Role::Tracker).count();
        let to_control = format!(r#"{{"type":"trackers","count":{trackers}}}"#);
        let to_tracker = format!(r#"{{"type":"controls","count":{controls}}}"#);
        for c in clients.values() {
            match c.role {
                Role::Control => { let _ = c.tx.try_send(Message::Text(to_control.clone().into())); }
                Role::Tracker => { let _ = c.tx.try_send(Message::Text(to_tracker.clone().into())); }
                _ => {}
            }
        }
    }
}

// ---------------------------------------------------------------- security helpers

fn host_is_local(host: &str) -> bool {
    matches!(host, "localhost" | "127.0.0.1" | "[::1]")
}

/// `host[:port]` -> (hostname, port or default)
fn split_host_port(s: &str, default: u16) -> Option<(&str, u16)> {
    if let Some(rest) = s.strip_prefix('[') {
        let (h, tail) = rest.split_once(']')?;
        let port = match tail.strip_prefix(':') {
            Some(p) => p.parse().ok()?,
            None => default,
        };
        return Some((&s[..h.len() + 2], port));
    }
    match s.rsplit_once(':') {
        Some((h, p)) => Some((h, p.parse().ok()?)),
        None => Some((s, default)),
    }
}

/// OBS and same-page requests may omit Origin (unless `require_present`); otherwise it has to be us.
fn allowed_origin(origin: Option<&HeaderValue>, require_present: bool, port: u16) -> bool {
    let Some(o) = origin else { return !require_present };
    let Ok(o) = o.to_str() else { return false };
    let (rest, default) = if let Some(r) = o.strip_prefix("http://") {
        (r, 80)
    } else if let Some(r) = o.strip_prefix("https://") {
        (r, 443)
    } else {
        return false;
    };
    split_host_port(rest.trim_end_matches('/'), default).is_some_and(|(h, p)| host_is_local(h) && p == port)
}

/// Host header must be a loopback name on our port (blocks DNS-rebinding), writes must come from our own pages.
async fn guard(State(app): State<App>, req: Request<Body>, next: Next) -> Response {
    let host_ok = req
        .headers()
        .get(header::HOST)
        .and_then(|h| h.to_str().ok())
        .and_then(|h| split_host_port(h, 80))
        .is_some_and(|(h, p)| host_is_local(h) && p == app.port);
    if !host_ok {
        return (StatusCode::FORBIDDEN, "Forbidden").into_response();
    }
    if !matches!(*req.method(), Method::GET | Method::HEAD)
        && !allowed_origin(req.headers().get(header::ORIGIN), true, app.port)
    {
        return (StatusCode::FORBIDDEN, "Forbidden").into_response();
    }
    let host = req.headers().get(header::HOST).and_then(|h| h.to_str().ok()).unwrap_or("").to_owned();
    let mut res = next.run(req).await;
    add_csp(&mut res, &host);
    let h = res.headers_mut();
    h.insert(header::SERVER, HeaderValue::from_static("maskmk"));
    h.insert("x-content-type-options", HeaderValue::from_static("nosniff"));
    res
}

/// Pages may only talk to this app. This keeps the app offline: it also stops MediaPipe's built-in
/// usage-logging beacon (odml.pa.googleapis.com), which would otherwise leave the machine.
fn csp_for(host: &str) -> HeaderValue {
    let host: String = host.chars().filter(|c| c.is_ascii_alphanumeric() || matches!(c, '.' | ':' | '[' | ']' | '-')).collect();
    HeaderValue::from_str(&format!(
        "default-src 'self'; script-src 'self' 'unsafe-inline' 'wasm-unsafe-eval' blob:; style-src 'self' 'unsafe-inline'; \
         img-src 'self' data: blob:; media-src 'self' data: blob:; font-src 'self' data:; \
         connect-src 'self' ws://{host} wss://{host} blob: data:; worker-src 'self' blob:; \
         object-src 'none'; base-uri 'self'; form-action 'self'; frame-ancestors 'none'"
    ))
    .unwrap_or_else(|_| HeaderValue::from_static("default-src 'self'"))
}

fn add_csp(res: &mut Response, host: &str) {
    let is_html = res.headers().get(header::CONTENT_TYPE).and_then(|v| v.to_str().ok()).is_some_and(|t| t.starts_with("text/html"));
    if is_html {
        res.headers_mut().insert(header::CONTENT_SECURITY_POLICY, csp_for(host));
    }
}

fn plain(code: StatusCode, msg: &'static str) -> Response {
    (code, [(header::CACHE_CONTROL, "no-store")], msg).into_response()
}

// ---------------------------------------------------------------- static files

fn mime(path: &str) -> &'static str {
    match path.rsplit('.').next().unwrap_or("") {
        "html" => "text/html; charset=utf-8",
        "js" | "mjs" => "text/javascript; charset=utf-8",
        "css" => "text/css; charset=utf-8",
        "json" => "application/json",
        "png" => "image/png",
        "svg" => "image/svg+xml",
        "wasm" => "application/wasm",
        "woff2" => "font/woff2",
        "woff" => "font/woff",
        "ttf" => "font/ttf",
        "otf" => "font/otf",
        "task" => "application/octet-stream",
        "txt" => "text/plain; charset=utf-8",
        _ => "application/octet-stream",
    }
}

fn percent_decode(s: &str) -> String {
    let b = s.as_bytes();
    let mut out = Vec::with_capacity(b.len());
    let mut i = 0;
    while i < b.len() {
        if b[i] == b'%' && i + 2 < b.len() {
            let h = |c: u8| (c as char).to_digit(16);
            if let (Some(hi), Some(lo)) = (h(b[i + 1]), h(b[i + 2])) {
                out.push((hi * 16 + lo) as u8);
                i += 3;
                continue;
            }
        }
        out.push(b[i]);
        i += 1;
    }
    String::from_utf8_lossy(&out).into_owned()
}

fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|b| format!("{b:02x}")).collect()
}

async fn static_files(State(app): State<App>, method: Method, uri: Uri, headers: HeaderMap) -> Response {
    if !matches!(method, Method::GET | Method::HEAD) {
        return plain(StatusCode::METHOD_NOT_ALLOWED, "Method not allowed");
    }
    let mut path = percent_decode(uri.path()).trim_start_matches('/').to_string();
    if path.is_empty() || path == "overlay" || path == "overlay/" {
        path = "index.html".into();
    } else if path == "phone" || path == "phone/" {
        path = "phone.html".into();
    }
    // Never serve stored data or dotfiles.
    if path.starts_with("data/") || path.split('/').any(|s| s.is_empty() || s.starts_with('.')) {
        return plain(StatusCode::NOT_FOUND, "Not found");
    }

    // Re-skin without rebuilding: <data dir>/theme.css and <data dir>/assets/** (fonts, cursors) win.
    if path == "theme.css" || path.starts_with("assets/") {
        let user = app.data.join(&path);
        if !path.contains("..") && !path.contains('\\') {
            if let Ok(f) = tokio::fs::File::open(&user).await {
                if let Ok(meta) = f.metadata().await {
                    if meta.is_file() {
                        return file_response(f, meta.len(), mime(&path));
                    }
                }
            }
        }
    }

    // Models: a copy in <data dir>/models/ wins (e.g. the optional "full" pose model).
    // Asking for the full pose model without having it quietly falls back to the bundled lite one.
    if let Some(name) = path.strip_prefix("models/") {
        if name.ends_with(".task") && !name.contains('/') && !name.contains('\\') {
            let user = app.data.join("models").join(name);
            if let Ok(f) = tokio::fs::File::open(&user).await {
                if let Ok(meta) = f.metadata().await {
                    return file_response(f, meta.len(), "application/octet-stream");
                }
            }
            if name == "pose_landmarker_full.task" {
                path = "models/pose_landmarker_lite.task".into();
            }
        }
    }

    let (file, gz) = match Assets::get(&format!("{path}.gz")) {
        Some(f) => (f, true),
        None => match Assets::get(&path) {
            Some(f) => (f, false),
            None => return plain(StatusCode::NOT_FOUND, "Not found"),
        },
    };
    let etag = format!("\"{}\"", hex(&file.metadata.sha256_hash()[..8]));
    let mut b = Response::builder()
        .header(header::CONTENT_TYPE, mime(&path))
        .header(header::CACHE_CONTROL, "no-cache")
        .header(header::ETAG, &etag)
        .header(header::VARY, "Accept-Encoding");
    if headers.get(header::IF_NONE_MATCH).and_then(|v| v.to_str().ok()).is_some_and(|v| v.contains(&etag)) {
        return b.status(StatusCode::NOT_MODIFIED).body(Body::empty()).unwrap();
    }
    let accepts_gzip = headers
        .get(header::ACCEPT_ENCODING)
        .and_then(|v| v.to_str().ok())
        .is_some_and(|v| v.contains("gzip"));
    let body: Vec<u8> = if gz && !accepts_gzip {
        let mut out = Vec::new();
        if flate2::read::GzDecoder::new(&file.data[..]).read_to_end(&mut out).is_err() {
            return plain(StatusCode::INTERNAL_SERVER_ERROR, "Corrupt asset");
        }
        out
    } else {
        if gz {
            b = b.header(header::CONTENT_ENCODING, "gzip");
        }
        file.data.into_owned()
    };
    b.body(Body::from(body)).unwrap()
}

fn file_response(f: tokio::fs::File, len: u64, ctype: &str) -> Response {
    Response::builder()
        .header(header::CONTENT_TYPE, ctype)
        .header(header::CONTENT_LENGTH, len)
        .header(header::CACHE_CONTROL, "no-cache")
        .body(Body::from_stream(ReaderStream::new(f)))
        .unwrap()
}

// ---------------------------------------------------------------- /api

async fn api_state(State(app): State<App>, method: Method) -> Response {
    if !matches!(method, Method::GET | Method::HEAD) {
        return plain(StatusCode::METHOD_NOT_ALLOWED, "");
    }
    match tokio::fs::File::open(app.state_file()).await {
        Ok(f) => match f.metadata().await {
            Ok(m) if m.is_file() => file_response(f, m.len(), "application/json"),
            _ => plain(StatusCode::NOT_FOUND, "Not found"),
        },
        Err(_) => plain(StatusCode::NOT_FOUND, "Not found"),
    }
}

fn valid_media_type(t: &str) -> bool {
    let Some((kind, sub)) = t.split_once('/') else { return false };
    matches!(kind, "image" | "video")
        && !sub.is_empty()
        && sub.chars().all(|c| c.is_ascii_alphanumeric() || matches!(c, '_' | '.' | '+' | '-'))
}

/// Shared background image/video (raw bytes + content type).
async fn api_background(State(app): State<App>, method: Method, headers: HeaderMap, body: Body) -> Response {
    match method {
        Method::GET | Method::HEAD => {
            let ctype = tokio::fs::read(app.bg_meta())
                .await
                .ok()
                .and_then(|b| serde_json::from_slice::<serde_json::Value>(&b).ok())
                .and_then(|v| v.get("type").and_then(|t| t.as_str()).map(str::to_owned));
            let Some(ctype) = ctype else { return plain(StatusCode::NOT_FOUND, "No background") };
            let Ok(f) = tokio::fs::File::open(app.bg_file()).await else {
                return plain(StatusCode::NOT_FOUND, "Not found");
            };
            let len = f.metadata().await.map(|m| m.len()).unwrap_or(0);
            file_response(f, len, &ctype)
        }
        Method::PUT => {
            let ctype = headers.get(header::CONTENT_TYPE).and_then(|v| v.to_str().ok()).unwrap_or("").to_owned();
            if !valid_media_type(&ctype) {
                return plain(StatusCode::UNSUPPORTED_MEDIA_TYPE, "Only images and videos");
            }
            let tmp = app.data.join("background.bin.tmp");
            let Ok(mut out) = tokio::fs::File::create(&tmp).await else {
                return plain(StatusCode::INTERNAL_SERVER_ERROR, "Could not write");
            };
            let mut body = body;
            let mut size: u64 = 0;
            while let Some(frame) = body.frame().await {
                let Ok(frame) = frame else {
                    let _ = tokio::fs::remove_file(&tmp).await;
                    return plain(StatusCode::BAD_REQUEST, "Upload interrupted");
                };
                if let Ok(data) = frame.into_data() {
                    size += data.len() as u64;
                    if size > MAX_BACKGROUND {
                        drop(out);
                        let _ = tokio::fs::remove_file(&tmp).await;
                        return plain(StatusCode::PAYLOAD_TOO_LARGE, "Too large");
                    }
                    if out.write_all(&data).await.is_err() {
                        let _ = tokio::fs::remove_file(&tmp).await;
                        return plain(StatusCode::INTERNAL_SERVER_ERROR, "Could not write");
                    }
                }
            }
            if out.flush().await.is_err() || tokio::fs::rename(&tmp, app.bg_file()).await.is_err() {
                return plain(StatusCode::INTERNAL_SERVER_ERROR, "Could not write");
            }
            let updated = std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map(|d| d.as_millis() as u64)
                .unwrap_or(0);
            let meta = serde_json::json!({ "type": ctype, "size": size, "updated": updated });
            let _ = tokio::fs::write(app.bg_meta(), meta.to_string()).await;
            app.broadcast(r#"{"type":"background"}"#, None, None);
            StatusCode::NO_CONTENT.into_response()
        }
        Method::DELETE => {
            let _ = tokio::fs::remove_file(app.bg_file()).await;
            let _ = tokio::fs::remove_file(app.bg_meta()).await;
            app.broadcast(r#"{"type":"background"}"#, None, None);
            StatusCode::NO_CONTENT.into_response()
        }
        _ => plain(StatusCode::METHOD_NOT_ALLOWED, "Method not allowed"),
    }
}

async fn config_js() -> Response {
    // The app is offline: no cloud settings, so src/cloud.js never connects. The page shows the version.
    (
        [(header::CONTENT_TYPE, "text/javascript; charset=utf-8"), (header::CACHE_CONTROL, "no-store")],
        format!("export default {{ version: \"{}\" }};\n", env!("CARGO_PKG_VERSION")),
    )
        .into_response()
}

// ---------------------------------------------------------------- live relay

#[derive(Deserialize)]
struct Head<'a> {
    #[serde(borrow, default)]
    r#type: Option<&'a str>,
    #[serde(borrow, default)]
    role: Option<&'a str>,
    #[serde(borrow, default)]
    token: Option<&'a str>,
}

#[derive(Deserialize)]
struct StateMsg<'a> {
    #[serde(borrow, default)]
    state: Option<&'a RawValue>,
}

async fn ws_upgrade(State(app): State<App>, headers: HeaderMap, ws: WebSocketUpgrade) -> Response {
    if !allowed_origin(headers.get(header::ORIGIN), false, app.port) {
        return plain(StatusCode::FORBIDDEN, "Forbidden");
    }
    ws.max_message_size(MAX_WS_MESSAGE).on_upgrade(move |s| ws_client(app, s, false))
}

/// Wi-Fi side: same-origin pages only, small messages, pairing token required (checked in `on_message`).
async fn ws_upgrade_lan(State(app): State<App>, headers: HeaderMap, ws: WebSocketUpgrade) -> Response {
    let host = headers.get(header::HOST).and_then(|h| h.to_str().ok()).unwrap_or("");
    if let Some(o) = headers.get(header::ORIGIN) {
        if o.to_str().ok() != Some(&format!("https://{host}")) {
            return plain(StatusCode::FORBIDDEN, "Forbidden");
        }
    }
    ws.max_message_size(1_000_000).on_upgrade(move |s| ws_client(app, s, true))
}

async fn ws_client(app: App, mut socket: WebSocket, lan: bool) {
    let id = app.next_id.fetch_add(1, Ordering::Relaxed);
    let (tx, mut rx) = mpsc::channel::<Message>(256);
    app.clients.lock().unwrap().insert(id, Client { role: Role::Unknown, tx, lan });
    // A Wi-Fi connection that hasn't paired within a few seconds is dropped.
    let deadline = tokio::time::sleep(Duration::from_secs(5));
    tokio::pin!(deadline);
    let mut authed = !lan;

    loop {
        tokio::select! {
            incoming = socket.recv() => {
                let text = match incoming {
                    Some(Ok(Message::Text(t))) => t.as_str().to_owned(),
                    Some(Ok(Message::Binary(b))) => match String::from_utf8(b.to_vec()) { Ok(s) => s, Err(_) => continue },
                    Some(Ok(Message::Close(_))) | Some(Err(_)) | None => break,
                    Some(Ok(_)) => continue,
                };
                if !on_message(&app, id, &text).await { break; }
                if lan && !authed {
                    authed = app.clients.lock().unwrap().get(&id).is_some_and(|c| c.role != Role::Unknown);
                }
            }
            outgoing = rx.recv() => match outgoing {
                Some(m) => if socket.send(m).await.is_err() { break },
                None => break,
            },
            _ = &mut deadline, if !authed => break,
        }
    }

    let role = app.clients.lock().unwrap().remove(&id).map(|c| c.role);
    match role {
        Some(Role::Overlay) => app.announce_overlays(),
        Some(Role::Control) | Some(Role::Tracker) => app.announce_peers(),
        _ => {}
    }
}

fn token_ok(app: &App, given: Option<&str>) -> bool {
    let want = app.token.lock().unwrap().clone();
    given.is_some_and(|g| {
        let g = g.trim().to_ascii_uppercase().replace('-', "");
        g.len() == want.len() && g.bytes().zip(want.bytes()).fold(0u8, |a, (x, y)| a | (x ^ y)) == 0
    })
}

/// Returns false to drop the connection.
async fn on_message(app: &App, id: u64, raw: &str) -> bool {
    let (role, lan) = app.clients.lock().unwrap().get(&id).map_or((Role::Unknown, false), |c| (c.role, c.lan));
    let Ok(head) = serde_json::from_str::<Head>(raw) else { return !lan };
    match head.r#type {
        Some("hello") => {
            let r = if lan {
                if head.role != Some("tracker") || !token_ok(app, head.token) {
                    tokio::time::sleep(Duration::from_millis(400)).await;   // slow down guessing
                    return false;
                }
                Role::Tracker
            } else {
                match head.role {
                    Some("overlay") => Role::Overlay,
                    Some("tracker") => Role::Tracker,
                    _ => Role::Control,
                }
            };
            if let Some(c) = app.clients.lock().unwrap().get_mut(&id) {
                c.role = r;
            }
            // Every hello, not just overlays': a control page that starts after OBS must still learn the overlay is there.
            app.announce_overlays();
            app.announce_peers();
            true
        }
        _ if lan && role == Role::Unknown => false,
        // A phone's tracking data goes to the control page, which drives the avatar and OBS from it.
        Some("track") => {
            if role == Role::Tracker {
                app.broadcast(raw, Some(id), Some(Role::Control));
            }
            true
        }
        // Full settings + skin from the control page: save, and pass on to overlays.
        Some("state") => {
            if role != Role::Control {
                return true;
            }
            let Ok(StateMsg { state: Some(state) }) = serde_json::from_str::<StateMsg>(raw) else { return true };
            if matches!(state.get(), "null" | "false" | "0" | "\"\"") {
                return true;
            }
            let bytes = state.get().as_bytes().to_vec();
            let app2 = app.clone();
            tokio::spawn(async move {
                let _g = app2.state_write.lock().await;
                let tmp = app2.data.join("state.json.tmp");
                if tokio::fs::write(&tmp, bytes).await.is_ok() {
                    let _ = tokio::fs::rename(&tmp, app2.state_file()).await;
                }
            });
            app.broadcast(raw, Some(id), Some(Role::Overlay));
            true
        }
        // Live tracking, many times a second: just pass on.
        Some("pose") | Some("camera") => {
            if role == Role::Control {
                app.broadcast(raw, Some(id), Some(Role::Overlay));
            }
            true
        }
        _ => true,
    }
}

// ---------------------------------------------------------------- phone pairing (Wi-Fi HTTPS + USB)

const TOKEN_ALPHABET: &[u8] = b"ABCDEFGHJKMNPQRSTUVWXYZ23456789";

fn new_token() -> String {
    let mut b = [0u8; 8];
    let _ = getrandom::getrandom(&mut b);
    b.iter().map(|x| TOKEN_ALPHABET[*x as usize % TOKEN_ALPHABET.len()] as char).collect()
}

fn load_token(data: &Path) -> String {
    let f = data.join("pair.token");
    if let Ok(t) = std::fs::read_to_string(&f) {
        let t = t.trim().to_owned();
        if t.len() == 8 {
            return t;
        }
    }
    let t = new_token();
    let _ = std::fs::write(&f, &t);
    t
}

/// The address phones on this Wi-Fi can reach us at (no packet is sent: connecting a UDP socket just picks a route).
fn lan_ip() -> Option<IpAddr> {
    for probe in ["8.8.8.8:80", "192.168.1.1:80", "10.0.0.1:80", "172.16.0.1:80"] {
        if let Ok(sock) = UdpSocket::bind("0.0.0.0:0") {
            if sock.connect(probe).is_ok() {
                if let Ok(addr) = sock.local_addr() {
                    if !addr.ip().is_unspecified() && !addr.ip().is_loopback() {
                        return Some(addr.ip());
                    }
                }
            }
        }
    }
    None
}

type TlsParts = (Vec<rustls::pki_types::CertificateDer<'static>>, rustls::pki_types::PrivateKeyDer<'static>);

/// Self-signed certificate, kept in the data folder so the phone's "proceed anyway" sticks; regenerated if the Wi-Fi address isn't covered.
fn tls_material(data: &Path, ip: Option<IpAddr>) -> Result<TlsParts, Box<dyn std::error::Error>> {
    use rustls::pki_types::{pem::PemObject, CertificateDer, PrivateKeyDer};
    let dir = data.join("tls");
    std::fs::create_dir_all(&dir)?;
    let mut want: Vec<String> = vec!["localhost".into(), "127.0.0.1".into()];
    if let Some(ip) = ip {
        want.push(ip.to_string());
    }
    let (cert_p, key_p, sans_p) = (dir.join("cert.pem"), dir.join("key.pem"), dir.join("sans.txt"));
    let have = std::fs::read_to_string(&sans_p).unwrap_or_default();
    if !(cert_p.exists() && key_p.exists() && want.iter().all(|w| have.lines().any(|l| l == w))) {
        let key = rcgen::KeyPair::generate()?;
        let mut params = rcgen::CertificateParams::new(Vec::<String>::new())?;
        params.subject_alt_names = want
            .iter()
            .map(|w| match w.parse::<IpAddr>() {
                Ok(ip) => Ok(rcgen::SanType::IpAddress(ip)),
                Err(_) => rcgen::Ia5String::try_from(w.clone()).map(rcgen::SanType::DnsName),
            })
            .collect::<Result<_, _>>()?;
        params.distinguished_name.push(rcgen::DnType::CommonName, APP_NAME);
        params.not_before = rcgen::date_time_ymd(2024, 1, 1);
        params.not_after = rcgen::date_time_ymd(2044, 1, 1);
        let cert = params.self_signed(&key)?;
        std::fs::write(&cert_p, cert.pem())?;
        std::fs::write(&key_p, key.serialize_pem())?;
        std::fs::write(&sans_p, want.join("\n"))?;
    }
    let certs = CertificateDer::pem_file_iter(&cert_p)?.collect::<Result<Vec<_>, _>>()?;
    let key = PrivateKeyDer::from_pem_file(&key_p)?;
    Ok((certs, key))
}

/// What phones may fetch over Wi-Fi: only the tracker page and what it loads. No settings, no API.
async fn lan_static(State(app): State<App>, method: Method, uri: Uri, headers: HeaderMap) -> Response {
    let p = percent_decode(uri.path());
    let t = p.trim_start_matches('/');
    if t.is_empty() {
        return Response::builder().status(StatusCode::FOUND).header(header::LOCATION, "/phone").body(Body::empty()).unwrap();
    }
    let ok = matches!(t, "phone" | "phone.html" | "theme.css" | "app.css")
        || ["src/", "vendor/", "models/", "assets/"].iter().any(|x| t.starts_with(x));
    if !ok {
        return plain(StatusCode::NOT_FOUND, "Not found");
    }
    let host = headers.get(header::HOST).and_then(|h| h.to_str().ok()).unwrap_or("").to_owned();
    let mut res = static_files(State(app), method, uri, headers).await;
    add_csp(&mut res, &host);
    res.headers_mut().insert("x-content-type-options", HeaderValue::from_static("nosniff"));
    res
}

fn lan_router(app: App) -> Router {
    Router::new().route("/ws", get(ws_upgrade_lan)).fallback(lan_static).with_state(app)
}

async fn serve_lan(listener: tokio::net::TcpListener, acceptor: TlsAcceptor, router: Router) {
    loop {
        let Ok((tcp, _)) = listener.accept().await else { continue };
        let (acceptor, router) = (acceptor.clone(), router.clone());
        tokio::spawn(async move {
            let Ok(Ok(tls)) = tokio::time::timeout(Duration::from_secs(10), acceptor.accept(tcp)).await else { return };
            let io = hyper_util::rt::TokioIo::new(tls);
            let svc = hyper_util::service::TowerToHyperService::new(router);
            let _ = hyper::server::conn::http1::Builder::new().serve_connection(io, svc).with_upgrades().await;
        });
    }
}

/// Starts the Wi-Fi listener the first time someone asks to pair (so nothing is exposed, and no firewall prompt, until then).
async fn ensure_lan(app: &App) -> Result<LanInfo, String> {
    let mut guard = app.lan.lock().await;
    if let Some(i) = guard.as_ref() {
        return Ok(i.clone());
    }
    let ip = app.lan_ip_override.or_else(lan_ip);
    let (certs, key) = tls_material(&app.data, ip).map_err(|e| format!("Could not set up HTTPS: {e}"))?;
    let provider = Arc::new(rustls::crypto::ring::default_provider());
    let mut cfg = rustls::ServerConfig::builder_with_provider(provider)
        .with_safe_default_protocol_versions()
        .map_err(|e| e.to_string())?
        .with_no_client_auth()
        .with_single_cert(certs, key)
        .map_err(|e| e.to_string())?;
    cfg.alpn_protocols = vec![b"http/1.1".to_vec()];
    let listener = tokio::net::TcpListener::bind((Ipv4Addr::UNSPECIFIED, app.lan_port))
        .await
        .map_err(|e| format!("Could not listen on port {} for phones: {e}. Pick another with --lan-port.", app.lan_port))?;
    tokio::spawn(serve_lan(listener, TlsAcceptor::from(Arc::new(cfg)), lan_router(app.clone())));
    let info = LanInfo { port: app.lan_port };
    *guard = Some(info.clone());
    Ok(info)
}

fn qr_svg(text: &str) -> Option<String> {
    let code = qrcode::QrCode::new(text.as_bytes()).ok()?;
    Some(
        code.render::<qrcode::render::svg::Color>()
            .min_dimensions(230, 230)
            .quiet_zone(true)
            .dark_color(qrcode::render::svg::Color("#0a0a0c"))
            .light_color(qrcode::render::svg::Color("#cdcdd2"))
            .build(),
    )
}

fn json_response(v: serde_json::Value) -> Response {
    ([(header::CONTENT_TYPE, "application/json"), (header::CACHE_CONTROL, "no-store")], v.to_string()).into_response()
}

async fn pair_info(app: &App) -> Response {
    let token = app.token.lock().unwrap().clone();
    let usb_url = format!("http://localhost:{}/phone", app.port);
    match ensure_lan(app).await {
        Ok(info) => {
            let ip = app.lan_ip_override.or_else(lan_ip);
            match ip {
                Some(ip) => {
                    let url = format!("https://{ip}:{}/phone", info.port);
                    let qr = qr_svg(&format!("{url}#{token}"));
                    json_response(serde_json::json!({ "ok": true, "url": url, "token": token, "qr": qr, "usb_url": usb_url }))
                }
                None => json_response(serde_json::json!({ "ok": false, "token": token, "usb_url": usb_url,
                    "error": "Could not work out this computer's Wi-Fi address. Connect to a network, or start with --lan-ip <address>." })),
            }
        }
        Err(e) => json_response(serde_json::json!({ "ok": false, "token": token, "usb_url": usb_url, "error": e })),
    }
}

fn find_adb() -> Option<PathBuf> {
    if let Some(p) = env_any(&["MASKMK_ADB", "CALAMYTRYX_ADB"]).and_then(|p| which(&p)) {
        return Some(p);
    }
    let name = if cfg!(windows) { "adb.exe" } else { "adb" };
    which(name).or_else(|| {
        // platform-tools unzipped next to the app
        let exe = std::env::current_exe().ok()?;
        let dir = exe.parent()?;
        [dir.join(name), dir.join("platform-tools").join(name)].into_iter().find(|p| p.is_file())
    })
}

async fn run_adb(adb: &Path, args: &[&str]) -> Result<String, String> {
    let mut cmd = tokio::process::Command::new(adb);
    cmd.args(args).stdin(Stdio::null()).kill_on_drop(true);
    #[cfg(windows)]
    cmd.creation_flags(0x0800_0000);
    match tokio::time::timeout(Duration::from_secs(12), cmd.output()).await {
        Err(_) => Err("adb did not answer. Is the phone unlocked?".into()),
        Ok(Err(e)) => Err(format!("could not run adb: {e}")),
        Ok(Ok(o)) if o.status.success() => Ok(String::from_utf8_lossy(&o.stdout).trim().to_owned()),
        Ok(Ok(o)) => {
            let e = String::from_utf8_lossy(&o.stderr);
            let e = e.trim();
            Err(if e.is_empty() { "adb failed".into() } else { e.replace("error: ", "") })
        }
    }
}

/// USB (Android): adb reverse makes the phone's localhost:<port> reach this app, and localhost counts as a secure context, so the camera works without certificates.
async fn pair_usb(app: &App) -> Response {
    let Some(adb) = find_adb() else {
        return json_response(serde_json::json!({ "ok": false,
            "error": "adb not found. Install Android platform-tools, put adb on your PATH (or unzip it next to this app), and enable USB debugging on the phone." }));
    };
    let port = app.port.to_string();
    let fwd = format!("tcp:{port}");
    if let Err(e) = run_adb(&adb, &["reverse", &fwd, &fwd]).await {
        return json_response(serde_json::json!({ "ok": false, "error": format!("{e}. Check the USB cable, USB debugging, and that you allowed this computer on the phone.") }));
    }
    let url = format!("http://localhost:{port}/phone");
    let opened = run_adb(&adb, &["shell", "am", "start", "-a", "android.intent.action.VIEW", "-d", &url]).await.is_ok();
    json_response(serde_json::json!({ "ok": true, "opened": opened, "usb_url": url,
        "message": if opened { "Opened the tracker page on your phone." } else { "USB link is up. Open this in Chrome on the phone:" } }))
}

async fn api_pair(State(app): State<App>, method: Method, uri: Uri) -> Response {
    if method != Method::POST {
        return plain(StatusCode::METHOD_NOT_ALLOWED, "Method not allowed");
    }
    match uri.path() {
        "/api/pair/usb" => pair_usb(&app).await,
        "/api/pair/reset" => {
            let t = new_token();
            let _ = std::fs::write(app.data.join("pair.token"), &t);
            *app.token.lock().unwrap() = t;
            // everyone already connected over Wi-Fi was paired with the old PIN
            app.clients.lock().unwrap().retain(|_, c| !c.lan);
            pair_info(&app).await
        }
        _ => pair_info(&app).await,
    }
}

// ---------------------------------------------------------------- window

#[cfg(not(windows))]
const BROWSERS: &[&str] = &[
    "chromium", "chromium-browser", "google-chrome-stable", "google-chrome", "brave", "brave-browser",
    "brave-browser-stable", "microsoft-edge-stable", "vivaldi-stable", "vivaldi", "thorium-browser",
];

fn which(name: &str) -> Option<PathBuf> {
    if name.contains('/') || name.contains('\\') {
        return Path::new(name).is_file().then(|| PathBuf::from(name));
    }
    let paths = std::env::var_os("PATH")?;
    std::env::split_paths(&paths).map(|d| d.join(name)).find(|p| p.is_file())
}

/// Chromium-family browsers on Windows: Edge ships with the OS, so it comes first.
#[cfg(windows)]
fn windows_browsers() -> Vec<PathBuf> {
    let var = |k: &str| std::env::var_os(k).map(PathBuf::from);
    let (pf, pf86, local) = (var("ProgramFiles"), var("ProgramFiles(x86)"), var("LOCALAPPDATA"));
    let mut v = Vec::new();
    for base in [&pf86, &pf].into_iter().flatten() {
        v.push(base.join(r"Microsoft\Edge\Application\msedge.exe"));
    }
    for base in [&pf, &pf86, &local].into_iter().flatten() {
        v.push(base.join(r"Google\Chrome\Application\chrome.exe"));
    }
    for base in [&pf, &pf86, &local].into_iter().flatten() {
        v.push(base.join(r"BraveSoftware\Brave-Browser\Application\brave.exe"));
    }
    if let Some(l) = &local {
        v.push(l.join(r"Vivaldi\Application\vivaldi.exe"));
        v.push(l.join(r"Chromium\Application\chrome.exe"));
    }
    v.into_iter().filter(|p| p.is_file()).collect()
}

fn find_browser() -> Option<PathBuf> {
    let forced = env_any(&["MASKMK_BROWSER", "CALAMYTRYX_BROWSER", "MCVT_BROWSER"]);
    if let Some(b) = forced.and_then(|b| which(&b)) {
        return Some(b);
    }
    #[cfg(windows)]
    return windows_browsers().into_iter().next();
    #[cfg(not(windows))]
    return BROWSERS.iter().find_map(|b| which(b));
}

/// Open the app in its own chromeless window (Chromium-family `--app` mode, separate profile so
/// the keep-tracking-while-minimised flags always apply). Falls back to the default browser.
/// Returns the child to wait on, if there is one worth waiting on.
fn open_window(url: &str, data: &Path) -> Option<tokio::process::Child> {
    if let Some(bin) = find_browser() {
        let profile = data.join("browser-profile");
        let mut cmd = tokio::process::Command::new(bin);
        cmd.arg(format!("--app={url}"))
            .arg(format!("--user-data-dir={}", profile.display()))
            .args([
                "--window-size=1600,900",
                "--no-first-run",
                "--no-default-browser-check",
                // A minimised or covered window must keep tracking at full speed and keep sending to OBS.
                "--disable-renderer-backgrounding",
                "--disable-background-timer-throttling",
                "--disable-backgrounding-occluded-windows",
                "--disable-features=CalculateNativeWinOcclusion,IntensiveWakeUpThrottling,LazyFrameLoading",
                "--autoplay-policy=no-user-gesture-required",
            ]);
        #[cfg(not(windows))]
        cmd.args([format!("--class={SLUG}"), "--ozone-platform-hint=auto".to_string()]);
        cmd.stdin(Stdio::null()).stdout(Stdio::null()).stderr(Stdio::null());
        match cmd.spawn() {
            Ok(c) => return Some(c),
            Err(e) => eprintln!("  Could not start the browser window: {e}"),
        }
    }
    eprintln!("  No Chromium-based browser found (Edge, Chrome, Brave, Chromium, Vivaldi); using the default browser.");
    eprintln!("  Webcam tracking works best in a Chromium-based browser.");
    #[cfg(windows)]
    {
        let mut c = tokio::process::Command::new("cmd");
        c.args(["/C", "start", "", url]).creation_flags(0x0800_0000); // CREATE_NO_WINDOW
        let _ = c.stdin(Stdio::null()).stdout(Stdio::null()).stderr(Stdio::null()).spawn();
    }
    #[cfg(not(windows))]
    {
        let _ = std::process::Command::new("xdg-open").arg(url).stdin(Stdio::null()).stdout(Stdio::null()).stderr(Stdio::null()).spawn();
    }
    None
}

/// Is whatever holds the port one of ours? (so a second launch can just open another window)
fn is_ours(port: u16) -> bool {
    let addr = SocketAddr::from((Ipv4Addr::LOCALHOST, port));
    let Ok(mut s) = TcpStream::connect_timeout(&addr, Duration::from_millis(500)) else { return false };
    let _ = s.set_read_timeout(Some(Duration::from_millis(800)));
    let req = format!("GET /config.js HTTP/1.1\r\nHost: localhost:{port}\r\nConnection: close\r\n\r\n");
    if s.write_all(req.as_bytes()).is_err() {
        return false;
    }
    let mut buf = String::new();
    let _ = s.read_to_string(&mut buf);
    buf.to_ascii_lowercase().contains("server: maskmk")
}

// ---------------------------------------------------------------- main

struct Args {
    port: u16,
    window: bool,
    data: PathBuf,
    lan_port: Option<u16>,
    lan_ip: Option<IpAddr>,
}

fn data_base() -> PathBuf {
    #[cfg(windows)]
    {
        return std::env::var_os("APPDATA")
            .or_else(|| std::env::var_os("LOCALAPPDATA"))
            .map(PathBuf::from)
            .unwrap_or_else(|| PathBuf::from("."));
    }
    #[cfg(not(windows))]
    {
        std::env::var_os("XDG_DATA_HOME")
            .map(PathBuf::from)
            .or_else(|| std::env::var_os("HOME").map(|h| PathBuf::from(h).join(".local/share")))
            .unwrap_or_else(|| PathBuf::from("."))
    }
}

fn default_data_dir() -> PathBuf {
    if let Some(p) = std::env::var_os("MASKMK_DATA").or_else(|| std::env::var_os("CALAMYTRYX_DATA")).or_else(|| std::env::var_os("MCVT_DATA")) {
        return p.into();
    }
    let base = data_base();
    let dir = base.join(SLUG);
    // Pick up settings from the pre-rebrand folder once.
    if !dir.exists() {
        for legacy in LEGACY_SLUGS {
            let old = base.join(legacy);
            if old.is_dir() {
                let _ = std::fs::rename(&old, &dir);
                break;
            }
        }
    }
    dir
}

fn parse_args() -> Args {
    let mut a = Args {
        port: std::env::var("PORT").ok().and_then(|p| p.parse().ok()).unwrap_or(DEFAULT_PORT),
        window: true,
        data: default_data_dir(),
        lan_port: env_any(&["MASKMK_LAN_PORT", "CALAMYTRYX_LAN_PORT"]).and_then(|p| p.parse().ok()),
        lan_ip: env_any(&["MASKMK_LAN_IP", "CALAMYTRYX_LAN_IP"]).and_then(|p| p.parse().ok()),
    };
    let mut it = std::env::args().skip(1);
    while let Some(arg) = it.next() {
        let (key, inline) = match arg.split_once('=') {
            Some((k, v)) => (k.to_owned(), Some(v.to_owned())),
            None => (arg.clone(), None),
        };
        let mut val = |name: &str| -> String {
            inline.clone().or_else(|| it.next()).unwrap_or_else(|| {
                eprintln!("{name} needs a value");
                std::process::exit(2)
            })
        };
        match key.as_str() {
            "--port" | "-p" => {
                a.port = val("--port").parse().unwrap_or_else(|_| {
                    eprintln!("--port must be a number from 1 to 65535");
                    std::process::exit(2)
                })
            }
            "--data-dir" => a.data = val("--data-dir").into(),
            "--lan-port" => a.lan_port = val("--lan-port").parse().ok(),
            "--lan-ip" => a.lan_ip = val("--lan-ip").parse().ok(),
            "--no-window" | "--no-browser" => a.window = false,
            "--version" | "-V" => {
                println!("{APP_NAME} {}", env!("CARGO_PKG_VERSION"));
                std::process::exit(0)
            }
            "--help" | "-h" => {
                println!(
                    "{APP_NAME} {}\n\nUSAGE: mask-mk [OPTIONS]\n\n  -p, --port <N>      port to listen on (default {DEFAULT_PORT}, or $PORT)\n      --no-window     just run the server (open http://localhost:<port>/ yourself)\n      --lan-port <N>  port for phones on Wi-Fi (default: port + 1)
      --lan-ip <IP>   Wi-Fi address to put in the pairing QR (auto-detected by default)
      --data-dir <D>  where settings and the background are kept\n                      (default: your user data folder, or $MASKMK_DATA)\n  -V, --version\n\nEnv: MASKMK_BROWSER=<path|name> picks the browser used for the app window.\nRe-skin: put theme.css and an assets/ folder (fonts) in the data folder.\nOBS Browser Source URL: http://localhost:<port>/overlay",
                    env!("CARGO_PKG_VERSION")
                );
                std::process::exit(0)
            }
            other => {
                eprintln!("Unknown option: {other} (try --help)");
                std::process::exit(2)
            }
        }
    }
    a
}

#[tokio::main(flavor = "current_thread")]
async fn main() {
    let args = parse_args();
    let url = format!("http://localhost:{}", args.port);

    if let Err(e) = std::fs::create_dir_all(&args.data) {
        eprintln!("Cannot create {}: {e}", args.data.display());
        std::process::exit(1);
    }

    let addr = SocketAddr::from((Ipv4Addr::LOCALHOST, args.port));
    let listener = match tokio::net::TcpListener::bind(addr).await {
        Ok(l) => l,
        Err(e) if e.kind() == std::io::ErrorKind::AddrInUse => {
            if is_ours(args.port) {
                // A second launch just brings up another window on the running one.
                println!("{APP_NAME} is already running at {url}");
                if args.window {
                    if let Some(mut c) = open_window(&url, &args.data) {
                        let _ = c.wait().await;
                    }
                }
                return;
            }
            eprintln!(
                "{APP_NAME} could not start: port {} is already in use by something else.\nClose it, or pick another port with --port.",
                args.port
            );
            std::process::exit(1);
        }
        Err(e) => {
            eprintln!("{APP_NAME} could not start: {e}");
            std::process::exit(1);
        }
    };

    let app: App = Arc::new(Shared {
        port: args.port,
        data: args.data.clone(),
        clients: Mutex::new(HashMap::new()),
        next_id: AtomicU64::new(1),
        state_write: tokio::sync::Mutex::new(()),
        token: Mutex::new(load_token(&args.data)),
        lan: tokio::sync::Mutex::new(None),
        lan_port: args.lan_port.unwrap_or(args.port.wrapping_add(1)),
        lan_ip_override: args.lan_ip,
    });

    let router = Router::new()
        .route("/ws", get(ws_upgrade))
        .route("/api/state", any(api_state))
        .route("/api/background", any(api_background))
        .route("/config.js", get(config_js))
        .route("/api/pair", any(api_pair))
        .route("/api/pair/reset", any(api_pair))
        .route("/api/pair/usb", any(api_pair))
        .fallback(static_files)
        .layer(middleware::from_fn_with_state(app.clone(), guard))
        .with_state(app.clone());

    println!("\n  {APP_NAME} running. OBS Browser Source URL: {url}/overlay\n");

    let server = axum::serve(listener, router);
    let window_closed = async {
        if !args.window {
            return std::future::pending::<()>().await;
        }
        let started = Instant::now();
        match open_window(&url, &args.data) {
            Some(mut child) => {
                let _ = child.wait().await;
                // A browser that hands off to an already-running instance exits at once; keep serving then.
                if started.elapsed() < Duration::from_secs(3) {
                    eprintln!("  (browser handed the window to another process; still serving. Ctrl+C to quit)");
                    std::future::pending::<()>().await;
                }
            }
            None => std::future::pending::<()>().await,
        }
    };
    #[cfg(unix)]
    let mut term = tokio::signal::unix::signal(tokio::signal::unix::SignalKind::terminate()).expect("signal");
    #[cfg(unix)]
    let terminated = async { term.recv().await; };
    #[cfg(not(unix))]
    let terminated = std::future::pending::<()>();

    tokio::select! {
        r = server => { if let Err(e) = r { eprintln!("server error: {e}"); std::process::exit(1) } }
        _ = window_closed => {}                       // window closed -> quit, like the old app
        _ = tokio::signal::ctrl_c() => {}
        _ = terminated => {}
    }
}
