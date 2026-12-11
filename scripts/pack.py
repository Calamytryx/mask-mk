#!/usr/bin/env python3
"""Build web/ (the folder embedded in the Rust binary).

  frontend/*        our UI code (copied as-is)
  node_modules/*    vendor libs from npm, minified with esbuild; unused builds dropped
  models/*.task     MediaPipe models (already compressed, stored raw)

Compressible files are stored pre-gzipped as <name>.gz and served with Content-Encoding: gzip.
Run `npm install` first. Output is deterministic (gzip mtime = 0).
"""
import gzip, os, re, shutil, subprocess, sys
from pathlib import Path

ROOT = Path(__file__).resolve().parent.parent
WEB = ROOT / "web"
NM = ROOT / "node_modules"
ESB = NM / ".bin" / "esbuild"
COMPRESS = {".html", ".js", ".mjs", ".css", ".wasm", ".json", ".svg", ".txt", ".ttf"}

def put(rel: str, data: bytes):
    dst = WEB / rel
    dst.parent.mkdir(parents=True, exist_ok=True)
    if dst.suffix in COMPRESS:
        # tiny files aren't worth the extra header round trip
        dst = dst.with_name(dst.name + ".gz")
        data = gzip.compress(data, 9, mtime=0)
    dst.write_bytes(data)

def minify(src: Path) -> bytes:
    return subprocess.run([str(ESB), str(src), "--minify", "--legal-comments=none", "--target=es2022", "--format=esm"],
                          check=True, capture_output=True).stdout

def strip_map(b: bytes) -> bytes:
    return re.sub(rb"\n?//# sourceMappingURL=.*\s*$", b"\n", b)

if not ESB.exists():
    sys.exit("run `npm install` first")
shutil.rmtree(WEB, ignore_errors=True)

# our code
for n in ("index.html", "phone.html", "theme.css", "app.css"):
    put(n, (ROOT / "frontend" / n).read_bytes())
for f in (ROOT / "frontend/assets/fonts").iterdir():
    put(f"assets/fonts/{f.name}", f.read_bytes())
for f in (ROOT / "frontend/src").rglob("*"):
    if f.is_file():
        put(f"src/{f.relative_to(ROOT / 'frontend/src').as_posix()}", f.read_bytes())

# three.js: only the core module build + OrbitControls (webgpu/tsl/cjs builds are unused)
tb = NM / "three/build"
for n in ("three.module.js", "three.core.js"):
    put(f"vendor/three/build/{n}", minify(tb / n))
put("vendor/three/examples/jsm/controls/OrbitControls.js", minify(NM / "three/examples/jsm/controls/OrbitControls.js"))

# lil-gui (page asks for the non-.min names, we serve the minified bytes under them)
lg = NM / "lil-gui/dist"
put("vendor/lil-gui/dist/lil-gui.esm.js", (lg / "lil-gui.esm.min.js").read_bytes())
put("vendor/lil-gui/dist/lil-gui.min.css", (lg / "lil-gui.min.css").read_bytes())

# MediaPipe: loader bundle + the ONE wasm build the app uses (forVisionTasks without module mode).
mp = NM / "@mediapipe/tasks-vision"
put("vendor/@mediapipe/tasks-vision/vision_bundle.mjs", strip_map((mp / "vision_bundle.mjs").read_bytes()))
for n in ("vision_wasm_internal.js", "vision_wasm_internal.wasm"):
    put(f"vendor/@mediapipe/tasks-vision/wasm/{n}", (mp / "wasm" / n).read_bytes())

# models (the "full" pose model is an optional extra, see README)
for n in ("face_landmarker.task", "pose_landmarker_lite.task"):
    put(f"models/{n}", (ROOT / "models" / n).read_bytes())

total = sum(f.stat().st_size for f in WEB.rglob("*") if f.is_file())
print(f"web/ ready: {total/1e6:.1f} MB")
