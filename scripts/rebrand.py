#!/usr/bin/env python3
"""Rename the app everywhere (window title, binary, installer, Android package, README...).

    python3 scripts/rebrand.py --name "live.mk" --slug live-mk --pkg mk.live.app

It replaces the values recorded in brand.json with the new ones in every text file of the project (not node_modules,
target, build outputs), renames the Android package folder, and updates brand.json. Then rebuild.
  name  shown to people (window title, wordmark, installer, APK label)
  slug  file/folder/binary name, data folder, Linux window class
  pkg   Android application id (reverse domain, e.g. mk.live.app)
"""
import argparse, json, shutil
from pathlib import Path

ROOT = Path(__file__).resolve().parent.parent
SKIP = {"node_modules", "target", "web", "static", "build", ".git", "signing"}
TEXT = {".rs", ".toml", ".py", ".js", ".html", ".css", ".xml", ".java", ".json", ".md", ".nsi", ".txt", ".desktop", ".sh", ".webmanifest"}

ap = argparse.ArgumentParser()
for k in ("name", "slug", "pkg"):
    ap.add_argument(f"--{k}", required=True)
new = vars(ap.parse_args())
brand = json.loads((ROOT / "brand.json").read_text())

pairs = [(brand["pkg"], new["pkg"]), (brand["slug"], new["slug"]), (brand["name"], new["name"])]
pairs.sort(key=lambda p: -len(p[0]))          # longest first so a short value never eats part of a longer one
changed = 0
for f in ROOT.rglob("*"):
    if not f.is_file() or f.suffix not in TEXT or SKIP & set(f.relative_to(ROOT).parts) or f.name in ("package-lock.json", "Cargo.lock", "rebrand.py"):
        continue
    t = f.read_text()
    u = t
    for a, b in pairs:
        u = u.replace(a, b)
    if u != t:
        f.write_text(u); changed += 1

old_dir = ROOT / "android/java" / Path(*brand["pkg"].split("."))
new_dir = ROOT / "android/java" / Path(*new["pkg"].split("."))
if old_dir != new_dir and old_dir.exists():
    new_dir.parent.mkdir(parents=True, exist_ok=True)
    shutil.move(str(old_dir), str(new_dir))
    p = old_dir.parent
    while p != ROOT / "android/java" and not any(p.iterdir()):   # tidy empty parents
        p.rmdir(); p = p.parent
brand.update(new)
(ROOT / "brand.json").write_text(json.dumps(brand, indent=2) + "\n")
print(f"updated {changed} files; now: {brand['name']} / {brand['slug']} / {brand['pkg']}")
