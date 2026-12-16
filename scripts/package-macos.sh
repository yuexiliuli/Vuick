#!/usr/bin/env bash
# =============================================================================
# scripts/package-macos.sh —— macOS 分发打包（2026-12 macos 适配，对位
# scripts/package-linux.sh 的 Linux 版 / scripts/package.ps1 的 Windows 版）
#
# 布局（与 Linux/Windows 版逐一对位，开箱即用、零 env）：
#   <out>/vuick
#   <out>/bin/ffmpeg/   libmedia_ffmpeg.dylib + libavcodec.63.dylib /
#                       libavformat.63.dylib / libavutil.61.dylib /
#                       libswresample.7.dylib / libswscale.10.dylib（含未版本软链）
#   <out>/bin/pdf/      libpdfium.dylib
#   <out>/third_party/  THIRD_PARTY_NOTICES.md + FFmpeg-LICENSE.md + LGPL + pdfium/
#
# 「开箱即用」机制：libmedia_ffmpeg.dylib 编译期带 LC_RPATH@loader_path +
#   install_name=@rpath/...（crates/media_ffmpeg/build.rs 48-51）；FFmpeg darwin 瘦包以
#   `--install-name-dir=@rpath` 构建，av*.dylib 的 install_name=@rpath/libavcodec.N.dylib…
#   → dlopen 时 dyld 以 @loader_path（=自身所在目录 bin/ffmpeg/）解析同目录 av*.dylib，
#   零 DYLD_LIBRARY_PATH（对位 Linux RUNPATH=$ORIGIN，见 build.rs 42-51）。
#   脚本侧只需把 av 族 dylib 与 libmedia_ffmpeg.dylib 拷进**同一** bin/ffmpeg 目录即可；
#   不要再装 DYLD_LIBRARY_PATH、不要 install_name_tool（§3 校验兜底会探出非 @rpath 产物）。
# PDF 走 pdf_core 的 exe 相对定位（bin/pdf/），同样零 env。
#
# 前置：不自动供给 FFmpeg/pdfium（macOS 端由 scripts/run-macos.sh 供给到 resources/）
# ——本脚本只消费。
# 用法：bash scripts/package-macos.sh [输出目录]     # 缺省 dist
# =============================================================================
set -euo pipefail

root="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
out="${1:-$root/dist}"

# 组装目录必须落在本仓库内（防下游 `rm -rf "$out/bin" "$out/third_party"` 清任意路径；
# 误传 `/`、$HOME 或仓库外绝对路径一律拒绝）。2026-12-15 评审加固。
case "$out" in
  "$root"/*) : ;;
  *) die "输出目录必须在仓库内（\$root=$root）：当前 out=$out" ;;
esac

log()  { printf '[package-macos.sh] %s\n' "$*"; }
die()  { printf '[package-macos.sh][错误] %s\n' "$*" >&2; exit 1; }

# ---------- 0) 前置：libclang + FFmpeg + pdfium + otool/codesign ----------
libclang_found_in() {
  # 目录内含「可解析」的 libclang.dylib（macOS 形态：libclang.dylib）。
  local d="$1" f
  [ -n "$d" ] || return 1
  for f in "$d"/libclang.dylib* "$d"/libclang-*.dylib*; do
    [ -f "$f" ] && return 0
  done
  return 1
}
probe_libclang_dir() {
  # 探测顺序：env → /Library/Developer/CommandLineTools/usr/lib → xcrun SDK usr/lib
  local d sdk
  d="/Library/Developer/CommandLineTools/usr/lib"
  if [ -d "$d" ] && libclang_found_in "$d"; then
    printf '%s' "$d"
    return 0
  fi
  if command -v xcrun >/dev/null 2>&1; then
    sdk="$(xcrun --show-sdk-path 2>/dev/null || true)"
    if [ -n "$sdk" ] && [ -d "$sdk/usr/lib" ] && libclang_found_in "$sdk/usr/lib"; then
      printf '%s' "$sdk/usr/lib"
      return 0
    fi
  fi
  return 1
}

if [ -z "${LIBCLANG_PATH:-}" ] || ! libclang_found_in "${LIBCLANG_PATH:-}"; then
    lc="$(probe_libclang_dir || true)"
    if [ -n "$lc" ]; then export LIBCLANG_PATH="$lc"; fi
fi
if [ -z "${LIBCLANG_PATH:-}" ] || ! libclang_found_in "${LIBCLANG_PATH:-}"; then
    die "未找到 libclang（bindgen 需要）。先跑 bash scripts/run-macos.sh，或装 Xcode CLT（xcode-select --install）/ 设 LIBCLANG_PATH"
fi
command -v cargo    >/dev/null 2>&1 || die "缺 cargo"
command -v otool    >/dev/null 2>&1 || die "缺 otool（Xcode CLT 自带；装 xcode-select --install 后重跑）"
command -v codesign >/dev/null 2>&1 || die "缺 codesign（Xcode CLT 自带；装 xcode-select --install 后重跑）"

ffDir="${FFMPEG_DIR:-$root/resources/ffmpeg}"
if [ ! -f "$ffDir/lib/libavcodec.dylib" ]; then
    die "FFmpeg 运行库缺失：$ffDir（先跑 bash scripts/run-macos.sh 供给；须含 lib/libavcodec.dylib）"
fi
pdfium_src="$root/resources/pdfium/libpdfium.dylib"
if [ ! -f "$pdfium_src" ]; then
    die "pdfium 缺失：$pdfium_src（先跑 bash scripts/run-macos.sh 供给）"
fi

# ---------- 1) release 构建（exe + media_ffmpeg 分开，确保 cdylib 产出） ----------
log "[1/3] cargo build --release -p vuick + -p media_ffmpeg ..."
export FFMPEG_DIR="$ffDir"
export PKG_CONFIG_PATH="$ffDir/lib/pkgconfig"
cargo build --release -p vuick
cargo build --release -p media_ffmpeg

exe="$root/target/release/vuick"
kernel="$root/target/release/libmedia_ffmpeg.dylib"
[ -f "$exe" ]    || die "产物缺失：$exe"
[ -f "$kernel" ] || die "产物缺失：$kernel"

# ---------- 2) 组装 ----------
ffdir="$out/bin/ffmpeg"
pdfdir="$out/bin/pdf"
tpdir="$out/third_party"
rm -rf "$out/bin" "$out/third_party"
mkdir -p "$ffdir" "$pdfdir" "$tpdir"

cp "$exe" "$out/vuick"
chmod +x "$out/vuick"
cp "$kernel" "$ffdir/libmedia_ffmpeg.dylib"

log "[2/3] FFmpeg 运行库（5 件族的版本化 dylib + 未版本软链，保符号链接）-> bin/ffmpeg/"
cp -a "$ffDir"/lib/libavcodec*.dylib    "$ffdir"/
cp -a "$ffDir"/lib/libavformat*.dylib   "$ffdir"/
cp -a "$ffDir"/lib/libavutil*.dylib     "$ffdir"/
cp -a "$ffDir"/lib/libswresample*.dylib "$ffdir"/
cp -a "$ffDir"/lib/libswscale*.dylib    "$ffdir"/

log "      pdfium -> bin/pdf/"
cp "$pdfium_src" "$pdfdir/libpdfium.dylib"

log "      third_party/（合规声明 + FFmpeg LGPL 原文 + pdfium 许可）"
cp "$root/THIRD_PARTY_NOTICES.md" "$tpdir/"
if [ -d "$root/third_party" ]; then cp -a "$root"/third_party/. "$tpdir"/; fi

# 断言：不得混入静态归档
if [ "$(find "$out" -name '*.a' | wc -l)" -gt 0 ]; then
    die "分发含 *.a 静态归档，不应分发"
fi

# ---------- 3) 校验：av*.dylib 的 install_name 均以 @rpath/ 开头、无绝对 PREFIX/lib 残留 ----------
log "[3/3] 校验：bin/ffmpeg 各 FFmpeg dylib 的 install_name 均以 @rpath/ 开头、无绝对路径残留（--install-name-dir=@rpath 生效性）..."
bad=0
for f in "$ffdir"/libav{codec,format,util}*.dylib "$ffdir"/libsw{resample,scale}*.dylib; do
    [ -e "$f" ] || continue
    # 软链跳过：install_name 只存在于真实 dylib（otool -L 首行 = LC_ID_DYLIB）
    [ -L "$f" ] && continue

    # 判据一：install_name 必须以 @rpath/ 开头（否则构建未带 --install-name-dir=@rpath，
    #   分发无法被 @loader_path rpath 解析，报错提示重跑 build-slim-ffmpeg-macos.sh）
    id="$(otool -L "$f" 2>/dev/null | sed -n '2p' | awk '{print $1}')"
    case "$id" in
      @rpath/*) ;;
      *)
        log "[错误] $f 的 install_name 非 @rpath（${id:-<不可读>}）——构建未带 --install-name-dir=@rpath，bin/ffmpeg 分发无法开箱即用；重跑 scripts/build-slim-ffmpeg-macos.sh"
        bad=1
        ;;
    esac

    # 判据二：依赖行不得引用 FFmpeg 库的绝对路径（任何 libav*/libsw* 依赖都必须 @rpath/ 形式）
    while IFS= read -r line; do
      [ -n "$line" ] || continue
      dep="$(printf '%s' "$line" | awk '{print $1}')"
      case "$dep" in
        @rpath/libav*|@rpath/libsw*) : ;;
        *libav*|*libsw*)
          log "[错误] $f 的依赖 $dep 非 @rpath 形式（绝对 PREFIX/lib 残留）——安装名含构建前缀绝对路径，分发到别的路径会断链"
          bad=1
          ;;
        *) : ;;  # /usr/lib 系统库等合法项
      esac
    done < <(otool -L "$f" 2>/dev/null | sed '1d')
done
if [ "$bad" = 1 ]; then
    die "bin/ffmpeg 存在非 @rpath / 绝对路径残留，打包未通过校验"
fi
log "      通过：所有 FFmpeg dylib 引用均为 @rpath 形式，bin/ffmpeg/ 零 DYLD 自解析成功。"

# ---------- 4) 签名：ad-hoc（--force --deep --sign -）exe 与全部 dylib ----------
log "[4/4] codesign --force --deep --sign -（ad-hoc）exe 与全部 dylib ..."
for f in "$ffdir"/*.dylib "$pdfdir"/*.dylib; do
    [ -e "$f" ] || continue
    [ -L "$f" ] && continue
    if codesign --force --sign - "$f" >/dev/null 2>&1; then
      log "  已符号（ad-hoc）: $f"
    else
      log "[提示] codesign 失败（可忽略；未签名仍能运行，仅 Gatekeeper/公证相关）：$f"
    fi
done
if codesign --force --deep --sign - "$out/vuick" >/dev/null 2>&1; then
  log "  已符号（--deep ad-hoc）: $out/vuick"
else
  log "[提示] codesign 失败（可忽略；未签名仍能运行）：$out/vuick"
fi

mb="$(du -sm "$out" | awk '{print $1}')"
printf '\n完成。可分发目录：%s（约 %s MB）\n' "$out" "$mb"
printf '  - %s/vuick            （release；系统图形库由目标机提供）\n' "$out"
printf '  - %s/bin/ffmpeg/      （libmedia_ffmpeg.dylib + FFmpeg 运行库）\n' "$out"
printf '  - %s/bin/pdf/         （libpdfium.dylib）\n' "$out"
printf '  - %s/third_party/     （合规声明与许可原文）\n' "$out"
printf '直接运行：%s/vuick [文件...]     （无需 DYLD_LIBRARY_PATH）\n' "$out"
exit 0
