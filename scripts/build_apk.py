#!/usr/bin/env python3
"""Build the Android APK without Gradle: aapt + javac + dx + zipalign + apksigner.

Needs (Debian/Ubuntu): aapt apksigner zipalign dalvik-exchange android-sdk-platform-23 openjdk-17-jdk-headless
Run `npm install && python3 scripts/export_static.py` first (the APK bundles static/).
Output: android/build/mask.mk-<version>.apk   (signed with android/signing/calamytryx.jks)
"""
import os, re, shutil, subprocess, sys
from pathlib import Path
from PIL import Image

ROOT = Path(__file__).resolve().parent.parent
AND = ROOT / "android"
B = AND / "build"
VER, CODE = "1.3.0", "130"
# API 34 stubs (e.g. github.com/Sable/android-platforms) are needed for networkSecurityConfig / configChanges=density;
# set ANDROID_JAR. The Debian android-23 jar is the fallback (then drop those two attributes).
JAR = Path(os.environ.get("ANDROID_JAR", "/usr/lib/android-sdk/platforms/android-23/android.jar"))
KS = AND / "signing" / "calamytryx.jks"
KS_PASS = "calamytryx"

def run(*a, **k):
    r = subprocess.run([str(x) for x in a], capture_output=True, text=True, **k)
    if r.returncode:
        sys.exit(f"FAILED: {' '.join(map(str, a))}\n{r.stdout}{r.stderr}")
    return r.stdout

if not (ROOT / "static/index.html").exists():
    sys.exit("run scripts/export_static.py first")
shutil.rmtree(B, ignore_errors=True)
(B / "assets").mkdir(parents=True)

# 1) assets: the static app, minus the service worker / manifest (the APK serves its own files), plus the start screen
web = B / "assets/web"
shutil.copytree(ROOT / "static", web, ignore=shutil.ignore_patterns("sw.js", "manifest.webmanifest", "README*"))
idx = (web / "index.html").read_text()
idx = re.sub(r'\s*<link rel="manifest"[^>]*>', "", idx)
idx = re.sub(r"\s*<script>if \('serviceWorker'.*?</script>", "", idx, flags=re.S)
(web / "index.html").write_text(idx)
shutil.copy(AND / "launcher.html", web / "launcher.html")

# 2) resources + launcher icons (pixel art: nearest-neighbour)
shutil.copytree(AND / "res", B / "res")
icon = Image.open(ROOT / "icon.png").convert("RGBA")
for d, px in (("mdpi", 48), ("hdpi", 72), ("xhdpi", 96), ("xxhdpi", 144), ("xxxhdpi", 192)):
    out = B / "res" / f"mipmap-{d}"; out.mkdir(parents=True)
    icon.resize((px, px), Image.NEAREST).save(out / "ic_launcher.png")

# 3) package resources + assets
unsigned = B / "app.unsigned.apk"
run("aapt", "package", "-f", "-M", AND / "AndroidManifest.xml", "-S", B / "res", "-A", B / "assets", "-I", JAR,
    "--min-sdk-version", "24", "--target-sdk-version", "34", "--version-code", CODE, "--version-name", VER, "-F", unsigned)

# 4) java -> classes -> dex
classes = B / "classes"; classes.mkdir()
srcs = [str(p) for p in (AND / "java").rglob("*.java")]
run("javac", "-source", "8", "-target", "8", "-Xlint:-options", "-bootclasspath", JAR, "-d", classes, *srcs)
run("dalvik-exchange", "--dex", "--min-sdk-version=24", f"--output={B / 'classes.dex'}", classes)
run("aapt", "add", "-f", unsigned.name, "classes.dex", cwd=B)

# 5) align + sign
if not KS.exists():
    KS.parent.mkdir(exist_ok=True)
    run("keytool", "-genkeypair", "-keystore", KS, "-alias", "calamytryx", "-keyalg", "RSA", "-keysize", "2048", "-validity", "10000",
        "-storepass", KS_PASS, "-keypass", KS_PASS, "-dname", "CN=calamytryx, O=calamytryx, C=PH")
aligned = B / "app.aligned.apk"
run("zipalign", "-f", "-p", "4", unsigned, aligned)
final = B / f"mask.mk-{VER}.apk"
run("apksigner", "sign", "--ks", KS, "--ks-pass", f"pass:{KS_PASS}", "--key-pass", f"pass:{KS_PASS}", "--out", final, aligned)
print(run("apksigner", "verify", "--verbose", "--print-certs", final).strip().splitlines()[0])
print(f"{final.name}: {final.stat().st_size/1e6:.1f} MB")
