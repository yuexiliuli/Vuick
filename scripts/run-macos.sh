#!/usr/bin/env bash
# =============================================================================
# scripts/run-macos.sh —— macOS 版供给/装配脚本（2026-12 macos 适配，对位
# scripts/run.sh 的 Linux 版 + scripts/run.ps1）。
#
# 唯一入口：源码 → 自动备齐 FFmpeg/pdfium/libclang → env 就位 → cargo build →
# 运行库就位（装配 target/<profile>）→ 就绪提示（**不自动运行**，用户自行 cargo run）。
#
# 职责：
#   1. 编译期供给：FFMPEG_DIR — 默认 = resources/ffmpeg/（slim 两层 include/lib 包，
#      **编译/运行同源**），在即用、缺则下载（`ffmpeg-slim-macos-x64.tar.gz`），
#      下载失败**报错 exit 1**；并把 `~/.zprofile` 与 `~/.zshrc` 两处的「标记块」
#      幂等指向它（macOS 登录 shell 是 zsh：新登录 shell 经 ~/.zprofile 生效，交互
#       shell 经 ~/.zshrc 也能读到——裸 cargo build/run 在任何 shell 形态下同源；
#      逃生口 `VUICK_USE_ENV_FFMPEG_DIR=1` 且全局 FFMPEG_DIR 有效时不写、不覆盖）。
#   2. LIBCLANG_PATH（bindgen 的 libclang.dylib）：env 优先 → 探测
#      /Library/Developer/CommandLineTools/usr/lib → `xcrun --show-sdk-path` 关联
#      SDK usr/lib → 仍无 → 报错提示装 Xcode CLT（xcode-select --install）exit 1
#      （macOS 无 apt 免 sudo 装配逻辑，Linux 那整段删除）。
#   3. pdfium 首次下载到 resources/pdfium/libpdfium.dylib（失败**只警告**，PDF
#      缺库提示，不 exit；gitee 资产 `pdfium-macos-x64.tgz` 失败回退
#      bblanchon/pdfium-binaries `chromium/8035` mac x64 资产）。
#   4. cargo build（default-members：vuick 与 libmedia_ffmpeg.dylib 都产出）。
#   5. 运行库就位（add_runtime_layout）：对每个 target/<profile> 建 bin/pdf（镜像
#      libpdfium.dylib）与 bin/ffmpeg（发行镜像，放 libmedia_ffmpeg.dylib 一份并装入
#      av*.dylib 运行库族）；av*.dylib 与 libmedia_ffmpeg.dylib **同目录**，由
#      libmedia 的 LC_RPATH@loader_path（crates/media_ffmpeg/build.rs 注入）自解析——
#      开发态与分发布局完全一致，不再需要 DYLD_LIBRARY_PATH。
#   6. 不自动运行：装配完成打印就绪提示后退出，应用由用户自行 cargo run。
#
# macOS 平台差异（相对 run.sh Linux 版）：
#   ① 无 altered-search 概念 → av*.dylib 随 bin/ffmpeg 进包、由 libmedia_ffmpeg.dylib
#      的 @loader_path rpath 自解析（对位 Linux RUNPATH=$ORIGIN），不装/不持久化
#      DYLD_LIBRARY_PATH；
#   ② FFMPEG_DIR 编译期消费（ffmpeg-sys-next 的 FFMPEG_DIR 分支含 include+lib），
#      同时 export 两 env（FFMPEG_DIR/PKG_CONFIG_PATH），持久化同 Linux（只两句）；
#   ③ pdfium 命名 = libpdfium.dylib（crates/pdf_core/src/parser/pdfium.rs:41-42），
#      定位候选 [exe_dir/bin/pdf/libpdfium.dylib, exe_dir/libpdfium.dylib,
#      resources/pdfium/libpdfium.dylib]（pdfium.rs:104-116）；装配 = 确保
#      target/<profile>/bin/pdf/libpdfium.dylib 存在；
#   ④ 资产名 = ffmpeg-slim-macos-x64.tar.gz + pdfium-macos-x64.tgz（对位
#      win64/linux64 命名；gitee Vuick-bins/assets）；
#   ⑤ 持久化目的地 = ~/.zprofile 与 ~/.zshrc 两处（macOS 登录 shell 是 zsh；
#      仅 FFMPEG_DIR/PKG_CONFIG_PATH 编译期 env 持久化）；
#   ⑥ LIBCLANG 探测 = env → /Library/Developer/CommandLineTools/usr/lib →
#      xcrun SDK，缺失提示 `xcode-select --install`（无 apt 免 sudo 装配）；
#   ⑦ 下载两链：curl 直连（macOS 借 ~/.curlrc 全局代理）→ git http.proxy 显式 -x
#      兜底；**无 wget**（Linux 三链删 wget 那档）。
#
# 用法：
#   bash scripts/run-macos.sh                    # 供给 + cargo build + 装配 debug+release + 就绪提示（不自动运行）
#   bash scripts/run-macos.sh --release          # 只装配 release（--profile X 同理），build 也走 release
#   bash scripts/run-macos.sh -SkipCargo         # 只做供给与 env 检查打印，不跑 cargo（测试/排查）
#   bash scripts/run-macos.sh -- <cargo args>    # `--` 之后全部原样透传给 cargo
#
# 幂等：
#   - resources/ffmpeg/lib/libavcodec.dylib 已存在 → 默认直接用（不下载）；
#   - VUICK_USE_ENV_FFMPEG_DIR=1 且全局 FFMPEG_DIR 有效 → 逃生口（尊重全局 env，不改持久化）；
#   - resources/pdfium/libpdfium.dylib 已存在 → 不下载；
#   - LIBCLANG_PATH 已设且内含 libclang → 不动；已设但找不到 → 按未设重新探测；
#   - 装配幂等：bin/pdf / bin/ffmpeg 缺才拷，重复跑不重复搬。
# =============================================================================
set -euo pipefail

# ---------- 可配置顶部 ----------
MARKER_BEGIN='# >>> vuick run.sh env (auto-managed) begin'
MARKER_END='# >>> vuick run.sh env (auto-managed) end'

# ---------- 日志 ----------
log()  { printf '[run-macos.sh] %s\n' "$*"; }
die()  { printf '[run-macos.sh][错误] %s\n' "$*" >&2; exit 1; }

# ---------- 参数解析（位置循环；支持 -SkipCargo / --skip-cargo、--release、--profile X、-- 透传） ----------
skip_cargo=0
cargo_args=()
i=1
while [ "$i" -le "$#" ]; do
  arg="${!i}"
  case "$arg" in
    -SkipCargo|--skip-cargo)
      skip_cargo=1
      ;;
    --release|--profile)
      cargo_args+=("$arg")
      if [ "$arg" = "--profile" ]; then
        i=$((i + 1))
        if [ "$i" -le "$#" ]; then cargo_args+=("${!i}"); fi
      fi
      ;;
    --)
      # `--` 之后全部原样透传给 cargo
      while [ "$i" -le "$#" ]; do cargo_args+=("${!i}"); i=$((i + 1)); done
      break
      ;;
    *)
      cargo_args+=("$arg")
      ;;
  esac
  i=$((i + 1))
done

# ---------- 路径基座 ----------
root="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
ffmpeg_res="$root/resources/ffmpeg"
pdfium_res="$root/resources/pdfium"
pdfium_dylib="$pdfium_res/libpdfium.dylib"

# ---------- 必需工具（下载/解包所需；缺失直接报错；macOS 无 wget，删 wget 兜底） ----------
command -v curl   >/dev/null 2>&1 || die "缺少 curl（下载需要；macOS 原生自带）"
command -v tar    >/dev/null 2>&1 || die "缺少 tar"
command -v mktemp >/dev/null 2>&1 || die "缺少 mktemp"
command -v grep   >/dev/null 2>&1 || die "缺少 grep"
command -v shasum >/dev/null 2>&1 || die "缺少 shasum（下载资产 SHA-256 校验需要；macOS 原生自带）"

# ---------- 资产 SHA-256 pin（供应链完整性；2026-12-15 评审加固） ----------
# gitee 资产发布后把实际十六进制填入下方（取值：shasum -a 256 <下载的 tarball>，与发布
# 时同一字节集）。已填 = 下载后强制校验、不匹配即 die；未填 = 仅提示（维持可走通）。
FFMPEG_SLIM_MACOS_SHA256="${FFMPEG_SLIM_MACOS_SHA256:-}"
PDFIUM_MACOS_X64_SHA256="${PDFIUM_MACOS_X64_SHA256:-}"
verify_sha256() {
  # $1=file $2=expected-hex（空 = 表明资产尚未 pin，仅提示跳过校验）
  local f="$1" exp="${2:-}" real
  [ -n "$f" ] && [ -f "$f" ] || die "verify_sha256: 文件不存在: $f"
  if [ -z "$exp" ]; then
    log "[sha] 资产未 pin SHA256（$f）——发布后请填入 FFMPEG_SLIM_MACOS_SHA256/PDFIUM_MACOS_X64_SHA256"
    return 0
  fi
  real="$(shasum -a 256 "$f" 2>/dev/null | awk '{print $1}')"
  if [ "$real" != "$exp" ]; then
    die "[sha] $f SHA-256 校验失败：期望 $exp 实得 ${real:-<不可读>}——资产被替换或下载损坏，中止"
  fi
  log "[sha] 通过 SHA-256: $f"
}

# ---------- 下载来源（gitee 默认源；三 env 可覆盖） ----------
runtime_base_url() {
  # 输出资产基址：VUICK_RUNTIME_BASE_URL 全量覆盖，否则 https://gitee.com/<repo>/raw/<branch>/assets
  if [ -n "${VUICK_RUNTIME_BASE_URL:-}" ]; then
    printf '%s' "$VUICK_RUNTIME_BASE_URL"
    return
  fi
  local repo="${VUICK_RUNTIME_REPO:-yuexiliuli/Vuick-bins}"
  local branch="${VUICK_RUNTIME_BRANCH:-main}"
  printf 'https://gitee.com/%s/raw/%s/assets' "$repo" "$branch"
}

# ---------- 下载两链（对位 run.sh 三链，删 wget 档） ----------
runtime_archive_download() {
  # 下载单档到 $2；任一链「退出码 0 且产物非空」即算数，全败返回 1。
  # set -euo pipefail 下 curl -f 失败即非零，全部用 if/|| 显式判断、不裸跑。
  local url="$1" out="$2"

  # ① 直连 curl：-fL 跟随 gitee raw 的 302→200；macOS curl 无 --ssl-no-revoke
  #   （schannel 专属），不用。macOS 有 ~/.curlrc 全局代理（本机已配）——直连即走代理；
  #   产物非空（[ -s ] 非空文件）才算数。
  if curl -fL --retry 6 --retry-delay 2 --retry-all-errors --connect-timeout 20 \
      -o "$out" "$url" 2>/dev/null && [ -s "$out" ]; then
    return 0
  fi

  # ② 自动复用 git http.proxy（显式 -x；防 ~/.curlrc 缺代理时仍直连被墙）。
  #    有效性校验：非空 + 无空白 + 以 http(s)/socks 协议开头才算有效（防脏值送进 -x）。
  local proxy=""
  proxy="$(git config --get http.proxy 2>/dev/null || true)"
  proxy="${proxy#"${proxy%%[![:space:]]*}"}"   # 去前导空白
  proxy="${proxy%"${proxy##*[![:space:]]}"}"   # 去尾随空白
  if [ -n "$proxy" ] \
      && ! printf '%s' "$proxy" | grep -q '[[:space:]]' \
      && printf '%s' "$proxy" | grep -qE '^(https?|socks[45])://'; then
    if curl -fL --retry 6 --retry-delay 2 --retry-all-errors --connect-timeout 20 \
        -x "$proxy" -o "$out" "$url" 2>/dev/null && [ -s "$out" ]; then
      return 0
    fi
  fi

  return 1
}

# ---------- FFmpeg 缓存下载 + 解压（返回 0=就位 / 1=失败） ----------
ensure_ffmpeg_cache() {
  # 下载 ffmpeg-slim-macos-x64.tar.gz 到指定缓存目录（resources/ffmpeg/，include/lib 两层）。
  local target="$1"
  local base tmp tarball inner d
  base="$(runtime_base_url)"
  tmp="$(mktemp -d)"
  tarball="$tmp/ffmpeg-slim-macos-x64.tar.gz"
  log "[FFmpeg 缓存] 下载 $base/ffmpeg-slim-macos-x64.tar.gz → $target ..."
  if ! runtime_archive_download "$base/ffmpeg-slim-macos-x64.tar.gz" "$tarball"; then
    rm -rf "$tmp"
    return 1
  fi
  verify_sha256 "$tarball" "$FFMPEG_SLIM_MACOS_SHA256"
  if ! tar -xzf "$tarball" -C "$tmp"; then
    rm -rf "$tmp"
    return 1
  fi
  rm -f "$tarball"
  # 找含 lib/libavcodec.dylib 的内容根（解出可能顶层直接是 include/lib，也可能套一层目录）
  inner="$tmp"
  if [ ! -f "$inner/lib/libavcodec.dylib" ]; then
    inner=""
    for d in "$tmp"/*/; do
      if [ -f "${d}lib/libavcodec.dylib" ]; then inner="${d%/}"; break; fi
    done
  fi
  if [ -z "$inner" ]; then
    rm -rf "$tmp"
    return 1
  fi
  mkdir -p "$target"
  cp -a "$inner"/. "$target"/
  rm -rf "$tmp"
  # 就绪判据真检验：解压后 lib/libavcodec.dylib 必须在
  if [ -f "$target/lib/libavcodec.dylib" ]; then return 0; fi
  return 1
}

# ---------- env 持久化（对位 run.sh，目标文件换 ~/.zprofile + ~/.zshrc） ----------
persist_env_to_profile() {
  # 非逃生路径：把两句 env（FFMPEG_DIR/PKG_CONFIG_PATH）以「标记块」幂等写入目标文件
  # （第 2 参 = 目标文件路径，默认 ~/.zprofile；调用方对 ~/.zprofile 与 ~/.zshrc 各调一次——
  # macOS 登录 shell 是 zsh：登录 shell 读 ~/.zprofile、交互 shell 读 ~/.zshrc，两边都持久化
  # 才能让任何 shell 形态下裸 cargo build/run 读到同一 FFMPEG_DIR，防
  # `rerun-if-env-changed=FFMPEG_DIR` 每次翻转重编）：
  #   已存在且 FFMPEG_DIR 指向同一路径、且块内不含旧 LD_LIBRARY_PATH 行 → 不写（幂等）；
  #   FFMPEG_DIR 路径不同、或块内仍残留 LD_LIBRARY_PATH → 覆盖整个 marker 块（重写清掉旧行）；
  #   无块 → 追加。逃生口路径不调用本函数。
  local target="$1"
  local prof="${2:-${HOME}/.zprofile}"
  local block cur tmp
  # 路径一律单引号包裹（防仓库根含空格/`$` 裂写；单引号在 unquoted heredoc 里是字面量，
  # $target 仍按脚本期展开）。仅持久化编译期 env（FFMPEG_DIR/PKG_CONFIG_PATH）；
  # 运行库 av*.dylib 随 bin/ffmpeg 由 @loader_path rpath 自解析，不持久化任何 DYLD_*。
  block="$(cat <<EOF
${MARKER_BEGIN}
export FFMPEG_DIR='$target'
export PKG_CONFIG_PATH='$target/lib/pkgconfig'
${MARKER_END}
EOF
)"
  touch "$prof"

  if grep -qF "$MARKER_BEGIN" "$prof"; then
    # 提取块内当前 FFMPEG_DIR= 值（块范围由 marker 界定；管道任一环 SIGPIPE 都兜底；
    # 剥掉单引号后再比对，兼容旧版无引号块）。FFMPEG_DIR 相同但块内仍含旧 LD_LIBRARY_PATH
    # 行（须清除）时，也走整块重写分支，把旧 LD 行一并清掉。
    cur="$( (sed -n "/${MARKER_BEGIN}/,/${MARKER_END}/p" "$prof" 2>/dev/null \
          | sed -n 's/^export FFMPEG_DIR=//p' | head -n 1) || true )"
    cur="${cur#\'}"; cur="${cur%\'}"
    if [ -n "$cur" ] \
       && [ "$cur" = "$target" ] \
       && ! { sed -n "/${MARKER_BEGIN}/,/${MARKER_END}/p" "$prof" 2>/dev/null | grep -q 'LD_LIBRARY_PATH'; }; then
      log "[ok] $prof 的 FFMPEG_DIR 已指向缓存（未改写）：$target"
      return 0
    fi
    # FFMPEG_DIR 路径不同 / 块内残留旧 LD_LIBRARY_PATH → 覆盖整个 marker 块（awk 拼接：
    # 删原块、插新块）
    # 撕裂块防护：块有 BEGIN 但缺 END（此前写入被中断/截断）→ 先补闭合 END 行，防 awk
    # 把 BEGIN 之后所有用户行当块内内容整段丢弃（覆盖命中即丢用户 shell 配置）。
    if ! grep -qF "$MARKER_END" "$prof"; then
      printf '\n%s\n' "$MARKER_END" >> "$prof"
      log "[env] $prof 发现撕裂 marker 块（缺 $MARKER_END），已补闭合行"
    fi
    tmp="$(mktemp)"
    if ! awk -v begin="$MARKER_BEGIN" -v end="$MARKER_END" -v blk="$block" '
        index($0, begin) > 0 { inside = 1; print blk; next }
        index($0, end)   > 0 { inside = 0; next }
        inside == 0 { print }
    ' "$prof" > "$tmp"; then
      rm -f "$tmp"
      die "改写 $prof 失败"
    fi
    # 用 cat 写穿（目标文件可能是符号链接，mv 会替换链接本身；cat 重定向写穿到目标并保留
    # 原文件权限/inode）
    if ! cat "$tmp" > "$prof"; then
      rm -f "$tmp"
      die "写穿 $prof 失败"
    fi
    rm -f "$tmp"
    log "[env] $prof 的 FFMPEG_DIR 改为：$target（原：${cur:-<未设置>}；新登录 shell 或新开交互 shell 生效）"
  else
    {
      printf '\n%s\n' "$block"
    } >> "$prof"
    log "[env] $prof 已写入 FFMPEG_DIR=$target（含 PKG_CONFIG_PATH；新登录 shell 或新开交互 shell 生效）"
  fi
}

# ---------- 1) FFMPEG_DIR：默认 = resources/ffmpeg（slim 两层包，编译/运行同源） ----------
ffmpeg_ready() { [ -f "$ffmpeg_res/lib/libavcodec.dylib" ]; }

if [ "${VUICK_USE_ENV_FFMPEG_DIR:-}" = "1" ] && [ -n "${FFMPEG_DIR:-}" ] && [ -d "${FFMPEG_DIR:-}" ]; then
  # 逃生口：尊重全局 env 编译/运行；仍 best-effort 补 slim 缓存（与 resources/pdfium 对称，
  # 供全新机器复用；失败只警告不阻断——本机构建不依赖它）。
  if ffmpeg_ready; then
    log "[ok] FFmpeg 缓存已就位：$ffmpeg_res"
  elif ensure_ffmpeg_cache "$ffmpeg_res"; then
    log "[ok] FFmpeg 缓存已就位：$ffmpeg_res"
  else
    log "[警告] FFmpeg 缓存下载失败（编译/运行仍走全局 FFMPEG_DIR，不影响本机构建；全新机器需网络可用）。"
  fi
  log "[逃生口] 尊重全局 FFMPEG_DIR：$FFMPEG_DIR"
else
  if ffmpeg_ready; then
    FFMPEG_DIR="$ffmpeg_res"
    log "[ok] 使用缓存 FFmpeg 两层包（编译/运行同源）：$ffmpeg_res"
  else
    # 缓存缺 → 下载 + 解压（失败必须报错退出：编译没 FFMPEG_DIR 过不了）
    if ! ensure_ffmpeg_cache "$ffmpeg_res"; then
      log "[错误] FFmpeg 缓存下载失败（直连 curl / git http.proxy curl 均失败）："
      log "       请检查网络/代理（可 `git config --global http.proxy <http://host:port>` 配好后重跑；"
      log "       macOS 亦可在 ~/.curlrc 配 --proxy），或设 VUICK_RUNTIME_BASE_URL 换源；并确认资产是"
      log "       build-slim-ffmpeg-macos.sh 的完整 PREFIX（include/lib 两层，含 lib/libavcodec.dylib）。"
      log "       编译需要 FFMPEG_DIR，无法继续。"
      exit 1
    fi
    FFMPEG_DIR="$ffmpeg_res"
    log "[ok] FFmpeg 编译期供给完成（默认缓存）：$ffmpeg_res"
  fi
fi

# 当前进程两 env 立即就位（编译 tipbin 同源；运行库 av*.dylib 随 bin/ffmpeg 由
# @loader_path rpath 自解析，不 export DYLD_LIBRARY_PATH、不覆盖用户其它运行库依赖）
export FFMPEG_DIR
export PKG_CONFIG_PATH="$FFMPEG_DIR/lib/pkgconfig"

# 非逃生路径 → 持久化到 ~/.zprofile 与 ~/.zshrc 两处（逃生口不写、不覆盖，尊重全局 env；
# macOS 登录 shell 是 zsh：登录 shell 读 ~/.zprofile、交互 shell 读 ~/.zshrc——两边都写
# 才能让裸 cargo build/run 在任何 shell 形态下读到同一 FFMPEG_DIR，防
# `rerun-if-env-changed=FFMPEG_DIR` 每次翻转重编）
if ! { [ "${VUICK_USE_ENV_FFMPEG_DIR:-}" = "1" ] && [ -n "${FFMPEG_DIR:-}" ] && [ -d "${FFMPEG_DIR:-}" ]; }; then
  persist_env_to_profile "$FFMPEG_DIR" "${HOME}/.zprofile"
  persist_env_to_profile "$FFMPEG_DIR" "${HOME}/.zshrc"
fi

# ---------- libclang 工具函数（macOS：libclang.dylib；无 apt 免 sudo 装配） ----------
libclang_found_in() {
  # 目录内含「可解析」的 libclang.dylib（macOS 形态：libclang.dylib，无版本名）。
  # 判据 = `-f`（跟随符号链接：readlink 可达且是文件才成；悬空/断链为否）。
  local d="$1" f
  [ -n "$d" ] || return 1
  for f in "$d"/libclang.dylib* "$d"/libclang-*.dylib*; do
    [ -f "$f" ] && return 0
  done
  return 1
}

probe_libclang_dir() {
  # 探测顺序（对位 Linux 的 llvm-*/lib 探测，mac 无该布局）：
  #   ① /Library/Developer/CommandLineTools/usr/lib —— Xcode CLT 默认 libclang.dylib 所在；
  #   ② `xcrun --show-sdk-path` 关联的 SDK usr/lib（CLT 在别处/多版本时兜底）。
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

# ---------- 2) LIBCLANG_PATH（bindgen 必需） ----------
if libclang_found_in "${LIBCLANG_PATH:-}"; then
  log "[ok] LIBCLANG_PATH 就位：$LIBCLANG_PATH"
else
  # 已设但找不到文件 → 按未设处理重新探测（run.ps1 同口径）
  lc_probe_hit="$(probe_libclang_dir || true)"
  if [ -n "$lc_probe_hit" ]; then
    export LIBCLANG_PATH="$lc_probe_hit"
    log "[ok] 探测到 libclang：$LIBCLANG_PATH"
  else
    printf '\n'
    log "[错误] 未找到 libclang，bindgen 无法生成 FFmpeg 绑定。"
    log "       macOS 的 libclang 由 Xcode Command Line Tools 提供。请安装 CLT："
    log "         xcode-select --install"
    log "       （装好后 libclang.dylib 位于 /Library/Developer/CommandLineTools/usr/lib；"
    log "       或 export LIBCLANG_PATH=<含可解析 libclang.dylib 的目录> 后重跑本脚本自动探测）"
    exit 1
  fi
fi

# ---------- 2.5) pdfium 运行库（首次下载兜底；失败只警告，PDF 缺库提示） ----------
if [ ! -f "$pdfium_dylib" ]; then
  base="$(runtime_base_url)"
  tmp="$(mktemp -d)"
  tarball="$tmp/pdfium-macos-x64.tgz"
  log "[pdfium 供给] 下载 $base/pdfium-macos-x64.tgz → resources/pdfium/（libpdfium.dylib）..."
  pdf_ok=0
  # ① gitee 资产（对位 run.sh 519-545；最终名 libpdfium.dylib，对应 pdfium.rs:41-42）
  stage="$tmp/x"
  if runtime_archive_download "$base/pdfium-macos-x64.tgz" "$tarball"; then
    verify_sha256 "$tarball" "$PDFIUM_MACOS_X64_SHA256"
    mkdir -p "$stage"
    if tar -xzf "$tarball" -C "$stage"; then
      # 接受真实文件或符号链接（-type f 会漏掉 symlink 形态的 libpdfium.dylib）
      found="$(find "$stage" -name 'libpdfium.dylib' -print -quit 2>/dev/null || true)"
      if [ -n "$found" ] && [ -f "$found" ]; then
        mkdir -p "$pdfium_res"
        cp -a "$found" "$pdfium_dylib"
        pdf_ok=1
      fi
    fi
  fi
  # ② bblanchon/pdfium-binaries chromium/8035 回退（对位 package.ps1 的 bins→bblanchon 骨架；
  #    mac 资产名形如 pdfium-mac-x64.tgz）
  if [ "$pdf_ok" != 1 ]; then
    log "[pdfium 供给] gitee 资产失败，回退 bblanchon/pdfium-binaries chromium/8035 mac x64 资产 ..."
    bl_url=""
    bl_url="$(curl -sfL --retry 3 --max-time 60 \
      'https://api.github.com/repos/bblanchon/pdfium-binaries/releases/tags/chromium/8035' 2>/dev/null \
      | grep -oE '"browser_download_url"[[:space:]]*:[[:space:]]*"[^"]*"' \
      | sed -E 's/^"browser_download_url"[[:space:]]*:[[:space:]]*"//; s/"$//' \
      | grep -i 'mac' | grep -i 'x64' | head -n1 || true)"
    if [ -n "$bl_url" ] && runtime_archive_download "$bl_url" "$tarball"; then
      rm -rf "$stage"
      mkdir -p "$stage"
      if tar -xzf "$tarball" -C "$stage"; then
        found="$(find "$stage" -name 'libpdfium.dylib' -print -quit 2>/dev/null || true)"
        if [ -n "$found" ] && [ -f "$found" ]; then
          mkdir -p "$pdfium_res"
          cp -a "$found" "$pdfium_dylib"
          pdf_ok=1
        fi
      fi
    fi
  fi
  rm -rf "$tmp"
  if [ "$pdf_ok" != 1 ]; then
    log "[警告] pdfium 下载失败（gitee/bblanchon 均失败）——PDF 预览缺库，exe 照常启动、打开 PDF 时窗口内提示缺库。"
    log "       可手动放 resources/pdfium/libpdfium.dylib 后重跑，或用 VUICK_RUNTIME_BASE_URL 换源。"
  else
    log "[ok] pdfium 已供给：$pdfium_dylib"
  fi
fi

# ---------- 3) 发行布局装配 + 透传（或 -SkipCargo） ----------
add_runtime_layout() {
  # 运行库就位（macOS 版）：对每个 target/<profile> 建 bin/pdf（镜像 libpdfium.dylib）与
  # bin/ffmpeg（发行镜像，放 libmedia_ffmpeg.dylib 一份 + av*.dylib 运行库族）；av*.dylib
  # 与 libmedia_ffmpeg.dylib **同目录**，由 libmedia 的 LC_RPATH@loader_path
  # （crates/media_ffmpeg/build.rs 48-51 注入）自解析——开发态与分发布局完全一致，
  # 不再需要 DYLD_LIBRARY_PATH。libmedia_ffmpeg.dylib 留在 target 根（cargo 产物原位
  # 不挪），仅镜像一份进 bin/ffmpeg。缺才拷，重复跑不重复搬。
  local target_profile="$1"
  local ffdir="$target_profile/bin/ffmpeg"
  local pdfdir="$target_profile/bin/pdf"
  mkdir -p "$ffdir" "$pdfdir"

  # ① media 内核：根有则镜像一份进 bin/ffmpeg（缺才拷 + 源较新即刷新——防「已重建但
  #    镜像仍旧 rpath/旧内核」残留致视频缺库；根无则跳过，镜像缺件由下次 run-macos.sh 补）
  if [ -f "$target_profile/libmedia_ffmpeg.dylib" ] && { [ ! -f "$ffdir/libmedia_ffmpeg.dylib" ] \
      || [ "$target_profile/libmedia_ffmpeg.dylib" -nt "$ffdir/libmedia_ffmpeg.dylib" ]; }; then
    cp "$target_profile/libmedia_ffmpeg.dylib" "$ffdir/libmedia_ffmpeg.dylib"
  fi

  # ② pdfium：resources/pdfium/libpdfium.dylib → bin/pdf/libpdfium.dylib（缺才拷，幂等）
  if [ -f "$pdfium_dylib" ] && [ ! -f "$pdfdir/libpdfium.dylib" ]; then
    cp "$pdfium_dylib" "$pdfdir/libpdfium.dylib"
  fi

  # ③ av*.dylib 运行库族：resources/ffmpeg/lib → bin/ffmpeg（与 libmedia_ffmpeg.dylib
  #    同目录 → @loader_path rpath 自解析，不再靠 DYLD_LIBRARY_PATH；库源在即整族拷贝，
  #    先清旧族防残留，重复跑幂等重拷无害——版本化 dylib + 未版本软链（保符号链接））
  if [ -f "$ffmpeg_res/lib/libavcodec.dylib" ]; then
    rm -f "$ffdir"/lib{avcodec,avformat,avutil,swresample,swscale}*.dylib
    cp -a "$ffmpeg_res/lib"/lib{avcodec,avformat,avutil,swresample,swscale}*.dylib "$ffdir"/
  fi

  # ④ 打印装配清单（bin 发行镜像）
  printf '\n[布局] %s 运行库就位：\n' "$(basename "$target_profile")"
  printf '  bin/ffmpeg（发行镜像）\n'
  for f in "$ffdir"/*; do [ -e "$f" ] && printf '    %s\n' "$(basename "$f")"; done
  printf '  bin/pdf（发行镜像）\n'
  for f in "$pdfdir"/*; do [ -e "$f" ] && printf '    %s\n' "$(basename "$f")"; done
}

printf '\n'
if [ "$skip_cargo" = 1 ]; then
  log '[SkipCargo] 供给完成，未跑 cargo。'
  printf '  FFMPEG_DIR    = %s\n' "$FFMPEG_DIR"
  printf '  LIBCLANG_PATH = %s\n' "${LIBCLANG_PATH:-<未设置>}"
  printf '  装配所需：新登录 shell / source ~/.zprofile 或新开交互 shell（~/.zshrc）后可裸 cargo build/run 同源生效。\n'
  exit 0
fi

# 解析装配 profiles：显式 --release / --profile X → 单装配；否则默认 debug + release 全装配
# （与 run.sh/run.ps1 同口径——不显式传 --release 时默认全部复制）。
profiles=()
has_release=0
has_profile_arg=0
n="${#cargo_args[@]}"
for ((k = 0; k < n; k++)); do
  a="${cargo_args[$k]}"
  if [ "$a" = "--release" ]; then
    has_release=1
  elif [ "$a" = "--profile" ] && [ $((k + 1)) -lt "$n" ]; then
    profiles+=("${cargo_args[$((k + 1))]}")
    has_profile_arg=1
  fi
done
if [ "$has_profile_arg" = 0 ] && [ "$has_release" = 1 ]; then profiles=(release); fi
if [ "${#profiles[@]}" -eq 0 ]; then profiles=(debug release); fi

# build（default-members：vuick 与 libmedia_ffmpeg.dylib 都要产出；勿用 --bin vuick）
if ! cargo build ${cargo_args[@]+"${cargo_args[@]}"}; then
  rc=$?
  log "[错误] cargo build 失败（exit $rc）。"
  exit "$rc"
fi

# 逐个 profile 装配（失败只警告、缺件由下次 run-macos.sh 补）
for p in "${profiles[@]}"; do
  pdir="$root/target/$p"
  add_runtime_layout "$pdir"
  # release 若尚未 cargo build --release：根无 libmedia_ffmpeg.dylib → bin/ffmpeg 镜像缺 media
  # 即跳过（幂等已支持）；提示补法。
  if [ "$p" = "release" ] && [ ! -f "$pdir/libmedia_ffmpeg.dylib" ]; then
    printf '  [提示] %s 尚未 cargo build --release：bin/ffmpeg 的 libmedia_ffmpeg.dylib 镜像缺失；\n' "$p"
    printf '        跑 cargo build --release 后重跑本脚本可补齐镜像（依赖由 @loader_path rpath 从 bin/ffmpeg 自解析）。\n'
  fi
done

# **不自动运行**——交由用户自行 cargo run。
printf '\n[就绪] 供给 + 构建 + 装配完成；运行库已就位，请自行运行：\n'
for p in "${profiles[@]}"; do
  case "$p" in
    debug)   printf '         cargo run\n' ;;
    release) printf '         cargo run --release\n' ;;
    *)       printf '         cargo run --profile %s\n' "$p" ;;
  esac
done
printf '\n  运行环境（两句 env，~/.zprofile 与 ~/.zshrc 均已持久化；新登录 shell / source
  ~/.zprofile 或新开交互 shell 均生效）：\n'
printf '    export FFMPEG_DIR=%s\n' "$FFMPEG_DIR"
printf '    export PKG_CONFIG_PATH=%s/lib/pkgconfig\n' "$FFMPEG_DIR"
exit 0
