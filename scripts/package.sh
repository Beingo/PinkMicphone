#!/usr/bin/env bash
# 打包 Windows 发布版：dist/KeyBridge-<version>-win64.zip
set -euo pipefail
cd "$(dirname "$0")/.."
source scripts/env.sh

VER=$(grep -m1 '^version' src-tauri/Cargo.toml | sed 's/.*"\(.*\)".*/\1/')
STAGE=".toolchain/stage"
rm -rf "$STAGE"; mkdir -p "$STAGE/KeyBridge"
cp -f share/keybridge.exe "$STAGE/KeyBridge/"
cp -f share/WebView2Loader.dll "$STAGE/KeyBridge/"
cp -f docs/使用说明.txt "$STAGE/KeyBridge/"
mkdir -p dist
python3 - "$STAGE" "dist/KeyBridge-${VER}-win64.zip" <<'PY'
import os, sys, zipfile
stage, out = sys.argv[1], sys.argv[2]
with zipfile.ZipFile(out, 'w', zipfile.ZIP_DEFLATED, compresslevel=9) as z:
    for root, _, files in os.walk(stage):
        for f in sorted(files):
            full = os.path.join(root, f)
            rel = os.path.relpath(full, stage)
            z.write(full, rel)
print(out, os.path.getsize(out), "bytes")
PY
ls -la dist/
