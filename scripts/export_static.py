#!/usr/bin/env python3
"""Static, installable (PWA) build of the app: for hosting on GitHub Pages or any static host.

Opened on a phone it runs everything by itself (camera, tracking, 3D), works offline after the first
visit, and can be added to the home screen. It has no PC link, so no OBS overlay. Works in a sub-folder
(e.g. https://calamytryx.github.io/mask/). Output: static/   (run `npm install` first)
"""
import hashlib, json, re, shutil, subprocess, sys
from pathlib import Path
from PIL import Image

ROOT = Path(__file__).resolve().parent.parent
OUT = ROOT / "static"
NM = ROOT / "node_modules"
ESB = NM / ".bin" / "esbuild"
if not ESB.exists():
    sys.exit("run `npm install` first")
shutil.rmtree(OUT, ignore_errors=True)
files = []

def put(rel, data):
    dst = OUT / rel
    dst.parent.mkdir(parents=True, exist_ok=True)
    dst.write_bytes(data if isinstance(data, bytes) else data.encode())
    files.append(rel)

# absolute /vendor/... style references -> relative, so the app also works in a sub-folder
REL = re.compile(r"""(?<=['"`(])/(vendor|models|src|assets)/|(?<=['"`])/(theme\.css|app\.css|config\.js)(?=['"`])""")
def relative(text):
    return REL.sub(lambda m: "./" + (m.group(1) + "/" if m.group(1) else m.group(2)), text)

def minify(src):
    return subprocess.run([str(ESB), str(src), "--minify", "--legal-comments=none", "--target=es2022", "--format=esm"], check=True, capture_output=True).stdout

fe = ROOT / "frontend"
html = relative((fe / "index.html").read_text())
csp = ("default-src 'self'; script-src 'self' 'unsafe-inline' 'wasm-unsafe-eval' blob:; style-src 'self' 'unsafe-inline'; img-src 'self' data: blob:; "
       "media-src 'self' data: blob:; font-src 'self' data:; connect-src 'self' blob: data:; worker-src 'self' blob:; object-src 'none'; base-uri 'self'")
html = html.replace("<head>", f"""<head>
  <meta http-equiv="Content-Security-Policy" content="{csp}">
  <link rel="manifest" href="./manifest.webmanifest">
  <meta name="theme-color" content="#0a0a0c">
  <meta name="mobile-web-app-capable" content="yes">
  <meta name="apple-mobile-web-app-capable" content="yes">
  <meta name="apple-mobile-web-app-status-bar-style" content="black">
  <link rel="apple-touch-icon" href="./icon-192.png">""", 1)
html = html.replace("</body>", "  <script>if ('serviceWorker' in navigator) addEventListener('load', () => navigator.serviceWorker.register('./sw.js').catch(() => {}));</script>\n</body>", 1)
put("index.html", html)
VERSION = re.search(r'^version = "([^"]+)"', (ROOT / "Cargo.toml").read_text(), re.M).group(1)
put("config.js", f'export default {{ version: "{VERSION}" }};\n')
put("theme.css", (fe / "theme.css").read_text())
put("app.css", relative((fe / "app.css").read_text()))
for f in (fe / "assets/fonts").iterdir():
    put(f"assets/fonts/{f.name}", f.read_bytes())
for f in (fe / "src").rglob("*"):
    if f.is_file():
        # module imports are relative to the module (src/), unlike fetch()/CSS urls, which are relative to the page
        js = lambda t: relative(re.sub(r"""(['"`])/config\.js\1""", r"\1../config.js\1", t))
        put(f"src/{f.relative_to(fe / 'src').as_posix()}", js(f.read_text()) if f.suffix == ".js" else f.read_bytes())

tb = NM / "three/build"
for n in ("three.module.js", "three.core.js"):
    put(f"vendor/three/build/{n}", minify(tb / n))
put("vendor/three/examples/jsm/controls/OrbitControls.js", minify(NM / "three/examples/jsm/controls/OrbitControls.js"))
lg = NM / "lil-gui/dist"
put("vendor/lil-gui/dist/lil-gui.esm.js", (lg / "lil-gui.esm.min.js").read_bytes())
put("vendor/lil-gui/dist/lil-gui.min.css", (lg / "lil-gui.min.css").read_bytes())
mp = NM / "@mediapipe/tasks-vision"
put("vendor/@mediapipe/tasks-vision/vision_bundle.mjs", re.sub(rb"\n?//# sourceMappingURL=.*\s*$", b"\n", (mp / "vision_bundle.mjs").read_bytes()))
for n in ("vision_wasm_internal.js", "vision_wasm_internal.wasm"):
    put(f"vendor/@mediapipe/tasks-vision/wasm/{n}", (mp / "wasm" / n).read_bytes())
for n in ("face_landmarker.task", "pose_landmarker_lite.task"):
    put(f"models/{n}", (ROOT / "models" / n).read_bytes())

icon = Image.open(ROOT / "icon.png").convert("RGBA")
for sz in (192, 512):
    icon.resize((sz, sz), Image.NEAREST).save(OUT / f"icon-{sz}.png"); files.append(f"icon-{sz}.png")
put("manifest.webmanifest", json.dumps({
    "name": "mask.mk", "short_name": "mask.mk", "start_url": "./", "scope": "./", "display": "standalone",
    "background_color": "#0a0a0c", "theme_color": "#0a0a0c", "orientation": "any",
    "description": "Webcam face tracking for a 3D Minecraft skin VTuber model. Runs fully offline.",
    "icons": [{"src": "icon-192.png", "sizes": "192x192", "type": "image/png"}, {"src": "icon-512.png", "sizes": "512x512", "type": "image/png", "purpose": "any maskable"}],
}, indent=2))

ver = hashlib.sha256(b"".join((OUT / f).read_bytes() for f in sorted(files))).hexdigest()[:10]
put("sw.js", f"""// Offline cache: everything is fetched once, then served from the device.
const CACHE = 'mask-mk-{ver}';
const FILES = {json.dumps(['./'] + sorted(files))};
self.addEventListener('install', (e) => {{
  e.waitUntil((async () => {{
    const c = await caches.open(CACHE);
    await Promise.all(FILES.map((f) => c.add(f).catch(() => {{}})));
    self.skipWaiting();
  }})());
}});
self.addEventListener('activate', (e) => {{
  e.waitUntil((async () => {{
    for (const k of await caches.keys()) if (k !== CACHE) await caches.delete(k);
    await self.clients.claim();
  }})());
}});
self.addEventListener('fetch', (e) => {{
  const r = e.request;
  if (r.method !== 'GET' || new URL(r.url).origin !== location.origin) return;
  e.respondWith(caches.match(r, {{ ignoreSearch: true }}).then((hit) => hit || fetch(r).catch(() => (r.mode === 'navigate' ? caches.match('./index.html') : Response.error()))));
}});
""")
total = sum(f.stat().st_size for f in OUT.rglob("*") if f.is_file())
print(f"static/ ready: {len(files)} files, {total/1e6:.1f} MB (hosts gzip it: ~{total/1e6*0.45:.0f} MB on the wire), cache {ver}")
