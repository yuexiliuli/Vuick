#!/usr/bin/env bash
# =============================================================================
# scripts/package-linux.sh —— Linux 分发打包（对位 scripts/package.ps1 的 Windows 版）
#
# 布局（与 Windows 版逐一对位，开箱即用、零 env）：
#   <out>/vuick
#   <out>/bin/ffmpeg/   libmedia_ffmpeg.so + libavcodec.so.63 / libavformat.so.63
#                       / libavutil.so.61 / libswresample.so.7 / libswscale.so.10
#   <out>/bin/pdf/      libpdfium.so
#   <out>/third_party/  THIRD_PARTY_NOTICES.md + FFmpeg-LICENSE.md + LGPL-2.1.txt + pdfium/
#
# 「开箱即用」机制：libmedia_ffmpeg.so 编译期带 RUNPATH=$ORIGIN（crates/media_ffmpeg/
# build.rs 注入）→ 从自身所在目录（bin/ffmpeg/）解析 av*.so，无需 LD_LIBRARY_PATH；
# 这是对 package.ps1 在 Windows 用 LOAD_WITH_ALTERED_SEARCH_PATH 的等位置。
# 开发态（scripts/run.sh add_runtime_layout）与分发态现为同一套「bin/ffmpeg 自含 +
# RUNPATH」布局：run.sh 装配出的 target/<profile>/bin/ffmpeg 与本分发目录完全一致。
# PDF 走 pdf_core 的 exe 相对定位（bin/pdf/），同样零 env。
#
# 前置：不自动供给 FFmpeg/pdfium（Linux 端由 scripts/run.sh 供给到 resources/）
# ——本脚本只消费。
# 用法：bash scripts/package-linux.sh [输出目录]     # 缺省 dist
# =============================================================================
set -euo pipefail

root="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
out="${1:-$root/dist}"

# ---------- 0) 前置：libclang + FFmpeg + pdfium ----------
if [ -z "${LIBCLANG_PATH:-}" ] || ! ls "${LIBCLANG_PATH:-}"/libclang.so* "${LIBCLANG_PATH:-}"/libclang-*.so* >/dev/null 2>&1; then
    for d in /usr/lib/llvm-*/lib /usr/lib/x86_64-linux-gnu /usr/lib /usr/local/lib; do
        if ls "$d"/libclang.so* "$d"/libclang-*.so* >/dev/null 2>&1; then
            export LIBCLANG_PATH="$d"
            break
        fi
    done
fi
if [ -z "${LIBCLANG_PATH:-}" ]; then
    echo "[错误] 未找到 libclang（bindgen 需要），先跑 bash scripts/run.sh 或设 LIBCLANG_PATH" >&2
    exit 1
fi
command -v cargo >/dev/null 2>&1 || { echo "[错误] 缺 cargo" >&2; exit 1; }

ffDir="${FFMPEG_DIR:-$root/resources/ffmpeg}"
if [ ! -f "$ffDir/lib/libavcodec.so.63" ]; then
    echo "[错误] FFmpeg 运行库缺失：$ffDir（先跑 bash scripts/run.sh 供给；须含 lib/libavcodec.so.63）" >&2
    exit 1
fi
pdfium_src="$root/resources/pdfium/libpdfium.so"
if [ ! -f "$pdfium_src" ]; then
    echo "[错误] pdfium 缺失：$pdfium_src（先跑 bash scripts/run.sh 供给）" >&2
    exit 1
fi

# ---------- 1) release 构建（exe + media_ffmpeg 分开，确保 cdylib 产出） ----------
echo "[1/3] cargo build --release -p vuick + -p media_ffmpeg ..."
export FFMPEG_DIR="$ffDir"
export PKG_CONFIG_PATH="$ffDir/lib/pkgconfig"
cargo build --release -p vuick
cargo build --release -p media_ffmpeg

exe="$root/target/release/vuick"
kernel="$root/target/release/libmedia_ffmpeg.so"
[ -f "$exe" ]    || { echo "[错误] 产物缺失：$exe" >&2; exit 1; }
[ -f "$kernel" ] || { echo "[错误] 产物缺失：$kernel" >&2; exit 1; }

# ---------- 2) 组装 ----------
ffdir="$out/bin/ffmpeg"
pdfdir="$out/bin/pdf"
tpdir="$out/third_party"
rm -rf "$out/bin" "$out/third_party"
mkdir -p "$ffdir" "$pdfdir" "$tpdir"

cp "$exe" "$out/vuick"
chmod +x "$out/vuick"
cp "$kernel" "$ffdir/libmedia_ffmpeg.so"

echo "[2/3] FFmpeg 运行库（实际依赖的 5 件族，保符号链接）-> bin/ffmpeg/"
cp -a "$ffDir"/lib/libavcodec.so.*   "$ffdir"/
cp -a "$ffDir"/lib/libavformat.so.*  "$ffdir"/
cp -a "$ffDir"/lib/libavutil.so.*    "$ffdir"/
cp -a "$ffDir"/lib/libswresample.so.* "$ffdir"/
cp -a "$ffDir"/lib/libswscale.so.*   "$ffdir"/

echo "      pdfium -> bin/pdf/"
cp "$pdfium_src" "$pdfdir/libpdfium.so"

echo "      third_party/（合规声明 + FFmpeg LGPL 原文 + pdfium 许可）"
cp "$root/THIRD_PARTY_NOTICES.md" "$tpdir/"
if [ -d "$root/third_party" ]; then cp -a "$root"/third_party/. "$tpdir"/; fi

# 断言：不得混入静态归档
if [ "$(find "$out" -name '*.a' | wc -l)" -gt 0 ]; then
    echo "[错误] 分发含 *.a 静态归档，不应分发" >&2
    exit 1
fi

# ---------- 3) 校验：开箱即用核心 → libmedia_ffmpeg.so 清空 LD_LIBRARY_PATH 仍全解析 ----------
echo "[3/3] 校验：清空 LD_LIBRARY_PATH 下 libmedia_ffmpeg.so 依赖仍全解析（RUNPATH=\$ORIGIN 生效性）..."
det="$(env -u LD_LIBRARY_PATH -u LD_PRELOAD ldd "$ffdir/libmedia_ffmpeg.so" 2>&1 || true)"
if printf '%s\n' "$det" | grep -q 'not found'; then
    echo "[错误] 校验失败——仍有未解析依赖（RUNPATH 未生效？）：" >&2
    printf '%s\n' "$det" | grep 'not found' >&2
    exit 1
fi
echo "      通过：bin/ffmpeg/ 内零 env 自解析成功。"

mb="$(du -sm "$out" | awk '{print $1}')"
printf '\n完成。可分发目录：%s（约 %s MB）\n' "$out" "$mb"
printf '  - %s/vuick            （release；系统图形库由目标机提供）\n' "$out"
printf '  - %s/bin/ffmpeg/      （libmedia_ffmpeg.so + FFmpeg 运行库）\n' "$out"
printf '  - %s/bin/pdf/         （libpdfium.so）\n' "$out"
printf '  - %s/third_party/     （合规声明与许可原文）\n' "$out"
printf '直接运行：%s/vuick [文件...]     （无需 LD_LIBRARY_PATH；X/Wayland 会话内）\n' "$out"
exit 0
