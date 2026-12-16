#!/usr/bin/env bash
# ============================================================
# FFmpeg macOS 瘦共享（shared）构建脚本 —— 2026-12 macos 适配，
# 对位 scripts/build-slim-ffmpeg-linux.sh
#
# 用途：与 Linux 版一致——只解码本地 file 协议的 FFmpeg shared 构建包（**LGPL**，
#   无 --enable-gpl），无 encode / mux / 网络 / 滤镜 / 设备 / bsf / 字幕解码器 /
#   图片解码器。版本 pin n9.0.2（bindgen 版本门控；换版 SOVERSION/名字变 + 门控失效）。
#   macOS 无 d3d11va/dxva2 硬解，纯软解 + swscale/swresample。
#   白名单（demuxer 12 / decoder 29 / parser 12 / protocol 仅 file）与 Linux/Windows
#   逐项一致，勿改（三平台同构，改其一须同改）；bsf 全禁、字幕解码器全删。
#
# macOS 平台差异（相对 Linux 版，仅平台层，白名单不变）：
#   - configure 追加 `--target-os=darwin --arch=x86_64 --cc=clang
#     --install-name-dir=@rpath --disable-x86asm`：
#     * av*.dylib 的 install_name 写成 @rpath/libavcodec.N.dylib…——与
#       crates/media_ffmpeg/build.rs 42-51 行注入的 `-Wl,-rpath,@loader_path` +
#       `-Wl,-install_name,@rpath/...` 配合，使 libmedia_ffmpeg.dylib dlopen 时以
#       @loader_path（=自身所在目录 bin/ffmpeg/）解析同目录 av*.dylib，零
#       DYLD_LIBRARY_PATH 开箱即用（对位 Linux RUNPATH=$ORIGIN）。
#     * `--disable-x86asm`：不依赖 nasm/yasm（mac 无 apt 免 sudo 装配路径）。
#   - `nproc` → `sysctl -n hw.ncpu`；`stat -c %s` → `stat -f %z`（BSD）。
#   - 不装/不持久化 DYLD_LIBRARY_PATH（@rpath 机制不需要；DYLD_* 会污染全局解析）。
#   - 工具链 = Xcode CLT（make/clang）：缺失给 `xcode-select --install` 提示，
#     无 apt 免 sudo 自动装配逻辑（Linux 那整段删除）。
#   - 源码获取：n9 优先 git clone github（可能走代理），失败退化下载
#     ffmpeg.org/releases/ffmpeg-9.0.2.tar.xz 解包（macOS 自带 tar/libarchive，
#     原生解 xz，无需独立 xz 命令）。
#
# 如何运行（macOS zsh/bash）：
#   bash scripts/build-slim-ffmpeg-macos.sh [PREFIX] [SRC]
#   默认 PREFIX=${VUICK_DEV_DIR:-$HOME/.vuick-dev}/ffmpeg-macos-slim
#   默认 SRC  =${VUICK_DEV_DIR:-$HOME/.vuick-dev}/ffmpeg-src
#   幂等：$PREFIX/lib/libavcodec.dylib 与 lib/pkgconfig/libavcodec.pc 已存在
#        → 跳过构建直接打印两句 env。
# ============================================================
set -euo pipefail

PREFIX="${1:-${VUICK_DEV_DIR:-$HOME/.vuick-dev}/ffmpeg-macos-slim}"
SRC="${2:-${VUICK_DEV_DIR:-$HOME/.vuick-dev}/ffmpeg-src}"

# ffmpeg-9.0.2.tar.xz 官方发布 SHA-256（2026-12-15 由 ffmpeg.org 官方 tar 实算 + 多源
# openembedded/KDOS/PrettyTv/Julia 公发布哈希交叉核对一致）。解包前强制校验，防
# tar 结构完整但内容被替换/投毒（供应链完整性加固）。
FFMPEG_902_SHA256="8c3850283eb25fa026482078a04051e0be17347b09ef81a0849bec15a96e002e"

log() { printf '[build-slim-ffmpeg-macos] %s\n' "$*"; }
die() { printf '[build-slim-ffmpeg-macos][错误] %s\n' "$*" >&2; exit 1; }

finish() {
  # 完成/幂等命中时打印两句 env + 产物清单（只打印真实 dylib；软链单独列出）。
  #   不在 macOS 打印 LD_LIBRARY_PATH/DYLD_LIBRARY_PATH——av*.dylib 由
  #   libmedia_ffmpeg.dylib 的 @loader_path rpath 从自身所在目录自解析。
  echo
  echo "export FFMPEG_DIR=${PREFIX}"
  echo "export PKG_CONFIG_PATH=${PREFIX}/lib/pkgconfig"
  echo
  local total=0 seen=0
  for pat in libavcodec libavformat libavutil libswresample libswscale; do
    for f in "$PREFIX"/lib/${pat}*.dylib; do
      [ -e "$f" ] || continue
      if [ -L "$f" ]; then
        printf '  %-40s -> %s\n' "$(basename "$f")" "$(readlink "$f")"
      elif [ -f "$f" ]; then
        local sz
        sz=$(stat -f %z "$f")
        total=$((total + sz)); seen=$((seen + 1))
        printf '  %-40s %10d B  (%s MB)\n' "$(basename "$f")" "$sz" \
          "$(awk -v n="$sz" 'BEGIN{printf "%.2f", n/1048576}')"
      fi
    done
  done
  printf '  合计: %d 件真实库, %d B (%s MB)\n' "$seen" "$total" \
    "$(awk -v n="$total" 'BEGIN{printf "%.2f", n/1048576}')"
  log "完成: $PREFIX"
}

# ---------- 幂等：产物已就位（libavcodec.dylib + pc）则直接给 env ----------
if [ -f "$PREFIX/lib/libavcodec.dylib" ] && [ -f "$PREFIX/lib/pkgconfig/libavcodec.pc" ]; then
  log "产物已就位，跳过构建: $PREFIX"
  finish
  exit 0
fi

# ---------- 构建前置：make/clang（Xcode CLT 自带；缺失给 xcode-select 指引） ----------
miss=""
command -v make   >/dev/null 2>&1 || miss="$miss make"
command -v clang  >/dev/null 2>&1 || miss="$miss clang"
command -v shasum >/dev/null 2>&1 || miss="$miss shasum"
if [ -n "$miss" ]; then
  die "缺失工具:$miss（Xcode Command Line Tools 提供）。请先安装：xcode-select --install
       装好后重跑本脚本（macOS 不做免 sudo 自动装配；--disable-x86asm 已免 nasm 依赖）。"
fi

# ---------- 源码获取（版本 pin n9.0.2） ----------
PARENT="$(dirname "$SRC")"
mkdir -p "$PARENT"
if [ ! -f "$SRC/configure" ]; then
  if [ -d "$SRC" ]; then log "清理不完整源码目录: $SRC"; rm -rf "$SRC"; fi
  if command -v git >/dev/null 2>&1; then
    log "git clone -b n9.0.2 -> $SRC"
    if git clone --depth 1 -b n9.0.2 https://github.com/FFmpeg/FFmpeg.git "$SRC" \
        >/tmp/build-slim-ffmpeg-macos.git.log 2>&1; then
      log "git clone 就绪"
    else
      log "git clone 失败（github 不可达？；代理见 ~/.gitconfig http.proxy / ~/.curlrc），退化下载 ffmpeg-9.0.2.tar.xz"
      rm -rf "$SRC"
    fi
  fi
fi
if [ ! -f "$SRC/configure" ]; then
  command -v curl >/dev/null 2>&1 || die "缺少 curl"
  command -v tar  >/dev/null 2>&1 || die "缺少 tar"
  TB="$PARENT/ffmpeg-9.0.2.tar.xz"
  # 结构 + 官方 SHA-256 双校验（防「结构完整但内容被替换」）：过期/损坏/不匹配一律重下。
  check_tar() {
    tar -tJf "$TB" >/dev/null 2>&1 \
      && [ "$(shasum -a 256 "$TB" 2>/dev/null | awk '{print $1}')" = "$FFMPEG_902_SHA256" ]
  }
  if ! check_tar; then
    rm -f "$TB"
    log "下载 https://ffmpeg.org/releases/ffmpeg-9.0.2.tar.xz"
    curl -fL --retry 5 --retry-all-errors --retry-delay 3 -C - --max-time 3600 \
      -o "$TB" https://ffmpeg.org/releases/ffmpeg-9.0.2.tar.xz \
      || die "下载失败(重试后仍失败): ffmpeg-9.0.2.tar.xz"
    check_tar \
      || die "SHA-256/结构校验失败（下载损坏或被替换）: $TB（期望 $FFMPEG_902_SHA256）"
  fi
  log "解包 $TB"
  tar -xJf "$TB" -C "$PARENT"
  [ -d "$PARENT/ffmpeg-9.0.2" ] || die "解包后未找到 ffmpeg-9.0.2 目录"
  mv "$PARENT/ffmpeg-9.0.2" "$SRC"
fi
[ -f "$SRC/configure" ] || die "源码不可用: $SRC"

# ---------- configure + make + install（前台阻塞到结束） ----------
log "configure + make + install: $SRC -> $PREFIX"
cd "$SRC"
./configure --prefix="$PREFIX" --target-os=darwin --arch=x86_64 --cc=clang \
  --install-name-dir=@rpath --disable-x86asm \
  --enable-shared --disable-static --disable-programs --disable-doc \
  --disable-network --disable-devices --disable-filters \
  --disable-avdevice --disable-avfilter \
  --disable-muxers --disable-encoders --disable-bsfs --disable-autodetect \
  --disable-everything --enable-small --disable-debug \
  --enable-demuxer=ogg,flac,mp3,mov,matroska,avi,mpegts,asf,flv,aac,wav,ape \
  --enable-decoder=vorbis,opus,flac,mp3,aac,ape,pcm_s16le,pcm_s24le,pcm_s32le,pcm_u8,pcm_s8,pcm_f32le,pcm_f64le,pcm_alaw,pcm_mulaw,adpcm_ms,wmav1,wmav2,wmapro,h264,hevc,vp8,vp9,mpeg4,mpeg2video,ac3,wmv1,wmv2,wmv3 \
  --enable-parser=aac,ac3,h264,hevc,vp8,vp9,mpeg4video,mpegvideo,mpegaudio,vorbis,opus,flac \
  --enable-protocol=file

JOBS="$(sysctl -n hw.ncpu)"
make -j"$JOBS"
make install

finish
