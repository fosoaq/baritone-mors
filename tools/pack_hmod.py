#!/usr/bin/env python3
"""Packs a native mod folder into DIST/<id>-<version>.hmod: the files the launcher builds from (the manifest, icon,
Cargo files, README/LICENSE/NOTICE, assets/, data/, src/**/*.rs|toml). The archive is reproducible: fixed dates and modes.

Usage: pack_hmod.py MOD_FOLDER [DIST]   (DIST defaults to MOD_FOLDER/dist; prints the archive's path last)"""
import re
import sys
import zipfile
from pathlib import Path

ROOT_FILES = {"horizon-mod.toml", "icon.png", "Cargo.toml", "Cargo.lock"}
ROOT_TEXT = ("README", "LICENSE", "LICENCE", "COPYING", "NOTICE", "CREDITS")
SKIP = {".horizon", "target", ".git", ".github", "dist"}

root = Path(sys.argv[1]).resolve()
dist = Path(sys.argv[2]).resolve() if len(sys.argv) > 2 else root / "dist"
manifest = (root / "horizon-mod.toml").read_text()
mid = re.search(r'^id = "(.*)"', manifest, re.M).group(1)
ver = re.search(r'^version = "(.*)"', manifest, re.M).group(1)
files = []
for p in sorted(root.rglob("*")):
    rel = p.relative_to(root)
    if not p.is_file() or rel.parts[0] in SKIP or "target" in rel.parts:
        continue
    top = rel.parts[0]
    if len(rel.parts) == 1:
        if top in ROOT_FILES or top.upper().startswith(ROOT_TEXT):
            files.append(rel)
    elif top in ("assets", "data") or (top == "src" and p.suffix in (".rs", ".toml")):
        files.append(rel)
for required in ("horizon-mod.toml", "Cargo.toml"):
    if Path(required) not in files:
        sys.exit(f"{required} is missing from {root}")
out = dist / f"{mid}-{ver}.hmod"
dist.mkdir(parents=True, exist_ok=True)
with zipfile.ZipFile(out, "w", zipfile.ZIP_DEFLATED) as z:
    for rel in files:
        info = zipfile.ZipInfo(rel.as_posix(), date_time=(2026, 1, 1, 0, 0, 0))
        info.compress_type = zipfile.ZIP_DEFLATED
        info.external_attr = 0o644 << 16
        z.writestr(info, (root / rel).read_bytes())
print(f"{len(files)} files, {out.stat().st_size // 1024} KB", file=sys.stderr)
print(out)
