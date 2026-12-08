#!/usr/bin/env bash
# 构建 Windows x64 版本（Linux 主机交叉编译），并把 exe + WebView2Loader.dll 一起打包
set -euo pipefail
cd "$(dirname "$0")/.."
source scripts/env.sh
cd src-tauri
MODE="${1:-release}"
if [ "$MODE" = "debug" ]; then
  cargo build --target x86_64-pc-windows-gnu
else
  # LTO 会让本地构建很慢（~10min），发布版再打开；日常构建用环境变量覆盖
  cargo build --release --target x86_64-pc-windows-gnu
fi
DIR="$CARGO_TARGET_DIR/x86_64-pc-windows-gnu/$MODE"
OUT="$DIR/keybridge.exe"
ls -la "$OUT" "$DIR/WebView2Loader.dll"
mkdir -p ../share
cp -f "$OUT" ../share/keybridge.exe
cp -f "$DIR/WebView2Loader.dll" ../share/WebView2Loader.dll
echo "已复制到 share/：keybridge.exe + WebView2Loader.dll"
