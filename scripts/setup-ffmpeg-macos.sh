#!/usr/bin/env bash
# -----------------------------------------------------------------------------
# 幂等供给脚本：macOS FFmpeg n9 供给——2026-12 macos 适配，对位
# scripts/setup-ffmpeg-linux.sh。两句 env 供 media_ffmpeg（ffmpeg-sys-next
# v9.0.0）构建（pkg-config 定位头文件/库）。
#
#   - 默认（无参数）：自建 **LGPL** 瘦共享包（scripts/build-slim-ffmpeg-macos.sh，
#     `--disable-everything` + 白名单，无 --enable-gpl）——可分发，macOS 默认供给。
#   - 显式 --remote-gpl：**macOS 不支持**（BtbN/FFmpeg-Builds 无 darwin shared 资产）——
#     仅打印提示后仍走默认 LGPL 瘦包（LGPL 本就可分发，无需 GPL dev 兜底）。
#
# 用法:
#   bash scripts/setup-ffmpeg-macos.sh [目标前缀]
#     默认前缀 = ${VUICK_DEV_DIR:-$HOME/.vuick-dev}/ffmpeg-macos-slim
#     幂等     = 前缀已就位（lib/libavcodec.dylib + lib/pkgconfig/libavcodec.pc）
#                则跳过构建
#
# 产物: <前缀>/{include,lib(含 pkgconfig)} 层（瘦自建无 bin），配合两句 export 直接构建：
#   export FFMPEG_DIR=...
#   export PKG_CONFIG_PATH=$FFMPEG_DIR/lib/pkgconfig
# （macOS 不设 DYLD_LIBRARY_PATH：av*.dylib 由 libmedia_ffmpeg.dylib 的
#   @loader_path rpath 从自身所在目录自解析——对位 Linux RUNPATH=$ORIGIN，
#   见 crates/media_ffmpeg/build.rs 48-51。）
# -----------------------------------------------------------------------------
set -euo pipefail

# ---------- 模式与前缀 ----------
REMOTE_GPL=0
PREFIX=""
for arg in "$@"; do
  case "$arg" in
    --remote-gpl) REMOTE_GPL=1 ;;
    *) PREFIX="$arg" ;;
  esac
done
if [ -z "$PREFIX" ]; then
  PREFIX="${VUICK_DEV_DIR:-$HOME/.vuick-dev}/ffmpeg-macos-slim"
fi

log() { printf '[setup-ffmpeg-macos] %s\n' "$*"; }
die() { printf '[setup-ffmpeg-macos][错误] %s\n' "$*" >&2; exit 1; }

print_env() {
  cat <<EOF

export FFMPEG_DIR=${PREFIX}
export PKG_CONFIG_PATH=${PREFIX}/lib/pkgconfig
EOF
}

# ---------- 默认路径：自建 LGPL 瘦包（build-slim-ffmpeg-macos.sh 自含幂等） ----------
if [ "$REMOTE_GPL" = 1 ]; then
  log "⚠️ --remote-gpl 在 macOS 不支持（BtbN/FFmpeg-Builds 无 darwin shared 资产）；"
  log "   LGPL 瘦包本就可分发，继续走默认自建。"
fi
SCRIPT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
log "默认供给: 自建 LGPL 瘦包 -> $PREFIX"
bash "$SCRIPT_DIR/build-slim-ffmpeg-macos.sh" "$PREFIX"
print_env
exit 0
