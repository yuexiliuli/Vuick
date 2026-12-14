#!/usr/bin/env bash
# =============================================================================
# scripts/run.sh —— Linux 版供给/装配脚本（scripts/run.ps1 的 bash 翻译 + Linux 平台差异）。
#
# 唯一入口：源码 → 自动备齐 FFmpeg/pdfium/libclang → env 就位 → cargo build →
# 运行库就位（装配 target/<profile>）→ 就绪提示（**不自动运行**，用户自行 cargo run）。
#
# 职责：
#   1. 编译期供给：FFMPEG_DIR — 默认 = resources/ffmpeg/（slim 两层 include/lib 包，
#      **编译/运行同源**，不依赖机器全局 env），在即用、缺则下载（`ffmpeg-slim-linux64.tar.gz`），
#      下载失败**报错 exit 1**（编译没它过不了）；并把 `~/.profile` 与 `~/.bashrc` 中的
#      「标记块」幂等指向它（新登录 shell / source ~/.profile 生效，交互 shell 经 ~/.bashrc
#      也能读到——裸 cargo build/run 在任何 shell 形态下同源；逃生口
#      `VUICK_USE_ENV_FFMPEG_DIR=1` 且全局 FFMPEG_DIR 有效时不写、不覆盖）。
#   2. LIBCLANG_PATH（bindgen 的 libclang）：env 优先 → 探测 Linux 常见路径
#      （/usr/lib/llvm-*/lib、/usr/lib/x86_64-linux-gnu 内找 libclang.so* / libclang-*.so*）
#      → 仍无 → **免 sudo 自动装配**（apt-get download + dpkg-deb -x 到本地前缀，不 touch 系统）
#      → 还不行才打印 apt 指引 + exit 1。
#   3. pdfium 首次下载到 resources/pdfium/libpdfium.so（失败**只警告**，PDF 缺库提示，不 exit）。
#   4. cargo build（default-members：vuick 与 libmedia_ffmpeg.so 都产出）。
#   5. 运行库就位（add_runtime_layout）：对每个 target/<profile> 建 bin/pdf（镜像 libpdfium.so）
#      与 bin/ffmpeg（发行镜像，放 libmedia_ffmpeg.so 一份并装入 av*.so 运行库族）；
#      av*.so 与 libmedia_ffmpeg.so 同目录，由 RUNPATH=$ORIGIN 自解析（crates/media_ffmpeg/
#      build.rs 注入）——开发态与分发布局完全一致，不再需要 LD_LIBRARY_PATH。
#   6. 不自动运行：装配完成打印就绪提示后退出，应用由用户自行 cargo run。
#
# Linux 平台差异（相对 run.ps1）：
#   ① 无 altered-search → av*.so 随 bin/ffmpeg 进包、由 libmedia_ffmpeg.so 的 RUNPATH=$ORIGIN
#      自解析（与 Windows altered-search 等位），不再 export/persist LD_LIBRARY_PATH；
#   ② FFMPEG_DIR 编译期消费（ffmpeg-sys-next 的 FFMPEG_DIR 分支含 include+lib，不用 .pc；
#      未设才走 pkg-config），仍同时 export 两 env（FFMPEG_DIR/PKG_CONFIG_PATH）；
#   ③ pdfium 命名 = libpdfium.so（无版本号；crates/pdf_core/src/parser/pdfium.rs:40），
#      定位候选 [exe_dir/bin/pdf/libpdfium.so, exe_dir/libpdfium.so, resources/pdfium/libpdfium.so]
#      （pdfium.rs:104-116）；装配 = 确保 target/<profile>/bin/pdf/libpdfium.so 存在；
#   ④ 资产名 = ffmpeg-slim-linux64.tar.gz + pdfium-linux64.tgz（Vuick-bins 的 Linux 资产）；
#   ⑤ av*.so 随 bin/ffmpeg 进包，RUNPATH=$ORIGIN 自解析，不再需要 LD_LIBRARY_PATH；
#   ⑥ 持久化目的地 = ~/.profile 与 ~/.bashrc 两处（交互 shell 不 source ~/.profile 却
#      source ~/.bashrc，两边都写才能让裸 cargo build/run 在任何 shell 形态下同源读到；
#      仅 FFMPEG_DIR/PKG_CONFIG_PATH 编译期 env 持久化，运行库不再持久化）；
#   ⑦ libclang 免 sudo 装配（对应 run.ps1 的 winget 指引，新增）；
#   ⑧ 下载三链沿用 curl 直连 / git http.proxy / wget 兜底（不依赖 curl 的 env 代理）。
#
# 用法：
#   bash scripts/run.sh                    # 供给 + cargo build + 装配 debug+release 两 profile + 就绪提示（不自动运行）
#   bash scripts/run.sh --release          # 只装配 release（--profile X 同理），build 也走 release
#   bash scripts/run.sh -SkipCargo         # 只做供给与 env 检查打印，不跑 cargo（测试/排查）
#   bash scripts/run.sh -- <cargo args>    # `--` 之后全部原样透传给 cargo
#
# 幂等：
#   - resources/ffmpeg/lib/libavcodec.so 已存在 → 默认直接用（不下载）；
#   - VUICK_USE_ENV_FFMPEG_DIR=1 且全局 FFMPEG_DIR 有效 → 逃生口（尊重全局 env，不改持久化）；
#   - resources/pdfium/libpdfium.so 已存在 → 不下载；
#   - LIBCLANG_PATH 已设且内含 libclang → 不动；已设但找不到 → 按未设重新探测；
#   - 装配幂等：bin/pdf / bin/ffmpeg 缺才拷，重复跑不重复搬。
# =============================================================================
set -euo pipefail

# ---------- 可配置顶部 ----------
MARKER_BEGIN='# >>> vuick run.sh env (auto-managed) begin'
MARKER_END='# >>> vuick run.sh env (auto-managed) end'
# libclang 免 sudo 装配固定后备版本（每版本装配 = libclang-${v}-dev + libclang1-${v} +
# libclang-common-${v}-dev 三包：dev 只是符号链接、真实 .so.1 在 libclang1-${v}，clang 内置头
# （lib/clang/<ver>/include/*.h，bindgen 解析标准库必需，缺则报 limits.h not found）在
# libclang-common-${v}-dev；三包须合树才可解析；22.04 → 15；探测到「apt 源里最高
# libclang-N-dev」则优先于本清单）
LIBCLANG_FALLBACK_VER=(15 14 13)

# ---------- 日志 ----------
log()  { printf '[run.sh] %s\n' "$*"; }
die()  { printf '[run.sh][错误] %s\n' "$*" >&2; exit 1; }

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
pdfium_so="$pdfium_res/libpdfium.so"

# ---------- 必需工具（下载/解包所需；缺失直接报错） ----------
command -v curl   >/dev/null 2>&1 || command -v wget >/dev/null 2>&1 || die "缺少 curl/wget（下载需要其一）"
command -v tar    >/dev/null 2>&1 || die "缺少 tar"
command -v mktemp >/dev/null 2>&1 || die "缺少 mktemp"
command -v grep   >/dev/null 2>&1 || die "缺少 grep"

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

# ---------- 下载三链（bash 翻译 run.ps1 的 curl 三链） ----------
runtime_archive_download() {
  # 下载单档到 $2；任一链「退出码 0 且产物非空」即算数，全败返回 1。
  # set -euo pipefail 下 curl -f 失败即非零，全部用 if/|| 显式判断、不裸跑。
  local url="$1" out="$2"

  # ① 直连 curl：-fL 跟随 gitee raw 的 302→200；Linux curl 无 --ssl-no-revoke（schannel 专属），
  #    不用。产物非空（[ -s ] 非空文件）才算数。
  if curl -fL --retry 6 --retry-delay 2 --retry-all-errors --connect-timeout 20 \
      -o "$out" "$url" 2>/dev/null && [ -s "$out" ]; then
    return 0
  fi

  # ② 自动复用 git http.proxy（显式 -x；Linux 不依赖 curl 的 env 代理，须显式 -x）。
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

  # ③ 兜底 wget（跟随重定向、走系统/环境代理）
  if wget --tries=6 --timeout=20 -O "$out" "$url" >/dev/null 2>&1 && [ -s "$out" ]; then
    return 0
  fi

  return 1
}

# ---------- FFmpeg 缓存下载 + 解压（返回 0=就位 / 1=失败） ----------
ensure_ffmpeg_cache() {
  # 下载 ffmpeg-slim-linux64.tar.gz 到指定缓存目录（resources/ffmpeg/，include/lib 两层）。
  local target="$1"
  local base tmp tarball inner d
  base="$(runtime_base_url)"
  tmp="$(mktemp -d)"
  tarball="$tmp/ffmpeg-slim-linux64.tar.gz"
  log "[FFmpeg 缓存] 下载 $base/ffmpeg-slim-linux64.tar.gz → $target ..."
  if ! runtime_archive_download "$base/ffmpeg-slim-linux64.tar.gz" "$tarball"; then
    rm -rf "$tmp"
    return 1
  fi
  if ! tar -xzf "$tarball" -C "$tmp"; then
    rm -rf "$tmp"
    return 1
  fi
  rm -f "$tarball"
  # 找含 lib/libavcodec.so 的内容根（解出可能顶层直接是 include/lib，也可能套一层目录）
  inner="$tmp"
  if [ ! -f "$inner/lib/libavcodec.so" ]; then
    inner=""
    for d in "$tmp"/*/; do
      if [ -f "${d}lib/libavcodec.so" ]; then inner="${d%/}"; break; fi
    done
  fi
  if [ -z "$inner" ]; then
    rm -rf "$tmp"
    return 1
  fi
  mkdir -p "$target"
  cp -a "$inner"/. "$target"/
  rm -rf "$tmp"
  # 就绪判据真检验：解压后 lib/libavcodec.so 必须在
  if [ -f "$target/lib/libavcodec.so" ]; then return 0; fi
  return 1
}

# ---------- env 持久化（Linux 翻译）：标记块幂等写入目标 shell 文件（~/.profile + ~/.bashrc） ----------
persist_env_to_profile() {
  # 非逃生路径：把两句 env（FFMPEG_DIR/PKG_CONFIG_PATH）以「标记块」幂等写入目标文件
  # （第 2 参 = 目标文件路径，默认 ~/.profile；调用方对 ~/.profile 与 ~/.bashrc 各调一次——
  # 交互 shell 不 source ~/.profile 却 source ~/.bashrc，两边都持久化才能让任何 shell 形态
  # 下裸 cargo build/run 读到同一 FFMPEG_DIR，防 `rerun-if-env-changed=FFMPEG_DIR` 每次翻转重编）：
  #   已存在且 FFMPEG_DIR 指向同一路径、且块内不含旧 LD_LIBRARY_PATH 行 → 不写（幂等）；
  #   FFMPEG_DIR 路径不同、或块内仍残留 LD_LIBRARY_PATH → 覆盖整个 marker 块（重写清掉旧行）；
  #   无块 → 追加。逃生口路径不调用本函数。
  local target="$1"
  local prof="${2:-${HOME}/.profile}"
  local block cur tmp
  # 路径一律单引号包裹（防仓库根含空格/`$` 裂写；单引号在 unquoted heredoc 里是字面量，
  # $target 仍按脚本期展开）。仅持久化编译期 env（FFMPEG_DIR/PKG_CONFIG_PATH）；
  # 运行库 av*.so 随 bin/ffmpeg 由 RUNPATH=$ORIGIN 自解析，不再持久化 LD_LIBRARY_PATH。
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
ffmpeg_ready() { [ -f "$ffmpeg_res/lib/libavcodec.so" ]; }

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
      log "[错误] FFmpeg 缓存下载失败（直连 curl / git http.proxy curl / wget 均失败）："
      log "       请检查网络/代理（可 `git config --global http.proxy <http://host:port>` 配好后重跑），"
      log "       或设 VUICK_RUNTIME_BASE_URL 换源；并确认资产是 build-slim-ffmpeg-linux.sh 的"
      log "       完整 PREFIX（include/lib 两层，含 lib/libavcodec.so）。编译需要 FFMPEG_DIR，无法继续。"
      exit 1
    fi
    FFMPEG_DIR="$ffmpeg_res"
    log "[ok] FFmpeg 编译期供给完成（默认缓存）：$ffmpeg_res"
  fi
fi

# 当前进程两 env 立即就位（编译 tipbin 同源；运行库 av*.so 随 bin/ffmpeg 由 RUNPATH=$ORIGIN
# 自解析，不再 export LD_LIBRARY_PATH、不覆盖用户其它运行库依赖）
export FFMPEG_DIR
export PKG_CONFIG_PATH="$FFMPEG_DIR/lib/pkgconfig"

# 非逃生路径 → 持久化到 ~/.profile 与 ~/.bashrc 两处（逃生口不写、不覆盖，尊重全局 env；
# 交互 shell 不 source ~/.profile 却 source ~/.bashrc——两边都写才能让裸 cargo build/run
# 在任何 shell 形态下读到同一 FFMPEG_DIR，防 `rerun-if-env-changed=FFMPEG_DIR` 每次翻转重编）
if ! { [ "${VUICK_USE_ENV_FFMPEG_DIR:-}" = "1" ] && [ -n "${FFMPEG_DIR:-}" ] && [ -d "${FFMPEG_DIR:-}" ]; }; then
  persist_env_to_profile "$FFMPEG_DIR" "${HOME}/.profile"
  persist_env_to_profile "$FFMPEG_DIR" "${HOME}/.bashrc"
fi

# ---------- libclang 工具函数 ----------
libclang_found_in() {
  # 目录内含「可解析」的 libclang.so* / libclang-*.so* → 0。判据 = `-f`（跟随符号链接：
  # readlink 可达且是文件才成；悬空/断链为否——防按文件名命中坏链接的假绿）。
  # glob 无匹配时保持字面量、[ -f ] 判否。
  local d="$1" f
  [ -n "$d" ] || return 1
  for f in "$d"/libclang.so* "$d"/libclang-*.so*; do
    [ -f "$f" ] && return 0
  done
  return 1
}

probe_libclang_dir() {
  # 探测 Linux 常见路径，输出含 libclang 的目录（首个命中）
  local d
  for d in /usr/lib/llvm-*/lib /usr/lib/x86_64-linux-gnu /usr/lib /usr/local/lib; do
    if [ -d "$d" ] && libclang_found_in "$d" && clang_builtin_headers_in "$d"; then
      printf '%s' "$d"
      return 0
    fi
  done
  return 1
}

find_libclang_under() {
  # 在解出树/前缀内递归找「可解析」的 libclang：优先真 `libclang.so`（dev 符号链接，bindgen
  # 首选），退化版本名（libclang-*.so*）。**解析判据 = `-f`**（跟随符号链接：readlink 可达、
  # 实为文件才成；悬空链接为否——防按文件名命中悬空链接的假绿）。回显所在目录。
  local base="$1" f
  while IFS= read -r -d '' f; do
    if [ "$(basename "$f")" = "libclang.so" ] && [ -f "$f" ]; then
      printf '%s\n' "$(dirname "$f")"
      return 0
    fi
  done < <(find "$base" -name 'libclang.so' -print0 2>/dev/null)
  while IFS= read -r -d '' f; do
    if [ -f "$f" ]; then
      printf '%s\n' "$(dirname "$f")"
      return 0
    fi
  done < <(find "$base" \( -name 'libclang.so*' -o -name 'libclang-*.so*' \) -print0 2>/dev/null)
  return 1
}

clang_builtin_headers_in() {
  # 树内是否含 clang 内置头（*/lib/clang/<ver>/include/stddef.h 等）——bindgen 解析标准库必需，
  # 缺则报「limits.h not found」；libclang-common-N-dev 未合参会命中此判据判失败。兼容
  # llvm-*/lib 与 /usr/lib 两种资源目录布局。
  local base="$1"
  [ -n "$base" ] || return 1
  find "$base" \( -path '*/lib/clang/*/include/stddef.h' -o -path '*/clang/*/include/stddef.h' \) \
      -print -quit 2>/dev/null | grep -q .
}

hint_libclang_llvm() {
  # 交付提示（不阻塞、不改判据/退出码）：对 LIBCLANG_PATH 目录里最终真实 libclang 文件跑一次
  # ldd，探测传递依赖是否缺 libLLVM（裸机 bindgen dlopen libclang 时 `libLLVM-*.so.1: cannot
  # open shared object file`）。检出含 libLLVM 的 not found → 只打印提示（版本号取装配目录名
  # llvm-<N>，如 15）；无 not found / ldd 不可用 / 文件不可解析 → 静默跳过，绝不阻塞。
  local dir="${LIBCLANG_PATH:-}"
  local real="" det="" num=""
  [ -n "$dir" ] || return 0
  real="$(readlink -f "$dir/libclang.so" 2>/dev/null || true)"
  if [ -z "$real" ] || [ ! -f "$real" ]; then
    # 兜底：目录内只有版本名（无 libclang.so 链接）时取第一个 libclang-*.so*
    real="$(find "$dir" -maxdepth 1 \( -name 'libclang.so*' -o -name 'libclang-*.so*' \) \
        -type f -print -quit 2>/dev/null | head -n1 || true)"
  fi
  [ -n "$real" ] && [ -f "$real" ] || return 0
  det="$(ldd "$real" 2>&1 || true)"
  if printf '%s\n' "$det" | grep -qE 'libLLVM.*not found'; then
    num="$(printf '%s' "$dir" | sed -n 's#.*/llvm-\([0-9][0-9]*\)/.*#\1#p')"
    log "[提示] 本机未安装 libllvm 运行库：bindgen 加载 libclang 需 sudo apt-get install libllvm${num:-15}；安装后再 cargo build 即可。"
  fi
  return 0
}

assemble_libclang() {
  # 免 sudo 装配：对每个候选版本 N，同时 apt-get download libclang-N-dev + libclang1-N +
  # libclang-common-N-dev（真实 .so.1 在 libclang1-N、clang 内置头在 common 包），dpkg-deb -x
  # 解到同一前缀树，把「可解析」libclang.so* 的目录设为 LIBCLANG_PATH。dev 的 libclang.so 是
  # 符号链接，真实 .so.1 在 libclang1-N：必须合树，链接才可解析；libclang1/common 下载失败、
  # 合树不可解析或缺内置头 → 整候选判失败 → 继续下一候选；全败 → 返回 1（调用方打印动态
  # 候选 apt 指引）。
  local prefix="${VUICK_DEV_DIR:-$HOME/.vuick-dev}/libclang"
  local dir=""
  # 幂等 skip 也走「可解析」判据（find_libclang_under 用 -f 跟随符号链接）：坏产物（悬空链接）
  # 不会命中，二跑不会指向坏产物。
  dir="$(find_libclang_under "$prefix" || true)"
  if [ -n "$dir" ] && clang_builtin_headers_in "$prefix"; then
    export LIBCLANG_PATH="$dir"
    log "[ok] 免 sudo 装配的 libclang 已就位：$LIBCLANG_PATH"
    hint_libclang_llvm
    return 0
  fi

  # 候选版本：探测到的本发行版 apt 源里最高 libclang-N-dev（精确匹配包名 + sort -V 取最高；
  # 22.04 → 15，24.04 → 18）优先，再加固定后备版本；去重。
  local top="" tt=""
  top="$(apt-cache search '^libclang-[0-9]+-dev$' 2>/dev/null \
      | awk '{print $1}' | grep -E '^libclang-[0-9]+-dev$' | sort -V | tail -n 1 || true)"
  local -a vers=()
  if [ -n "$top" ]; then
    tt="${top#libclang-}"; tt="${tt%-dev}"
    vers+=("$tt")
    lc_suggest_dev="$top"; lc_suggest_clang="clang-$tt"; lc_suggest_num="$tt"
    lc_suggest_lib1="libclang1-$tt"; lc_suggest_common="libclang-common-$tt"
  else
    log "[libclang 装配] 未在 apt 源探测到 libclang-N-dev，走固定后备版本"
    vers+=("${LIBCLANG_FALLBACK_VER[@]}")
    lc_suggest_dev="libclang-15-dev"; lc_suggest_clang="clang-15"; lc_suggest_num="15"
    lc_suggest_lib1="libclang1-15"; lc_suggest_common="libclang-common-15-dev"
  fi
  local -a cand_vers=() tried=()
  local seen="" v=""
  for v in "${vers[@]}"; do
    case " $seen " in *" $v "*) continue ;; esac
    seen="$seen $v"; cand_vers+=("$v")
  done
  for v in "${cand_vers[@]}"; do tried+=("libclang-${v}-dev+libclang1-${v}+common"); done
  lc_tried_all="${tried[*]}"

  local dev_pkg lib_pkg work extracted deb
  for v in "${cand_vers[@]}"; do
    dev_pkg="libclang-${v}-dev"; lib_pkg="libclang1-${v}"; common_pkg="libclang-common-${v}-dev"
    log "[libclang 装配] 尝试 ${dev_pkg} + ${lib_pkg} + ${common_pkg} → $prefix"
    # 三包都必须在 apt 缓存、都下载成功；common 缺 = 无 clang 内置头（bindgen 报 limits.h not
    # found），整候选判失败
    if ! apt-cache show "$dev_pkg" >/dev/null 2>&1 || ! apt-cache show "$lib_pkg" >/dev/null 2>&1 \
        || ! apt-cache show "$common_pkg" >/dev/null 2>&1; then
      log "  ${dev_pkg}/${lib_pkg}/${common_pkg} 不在 apt 缓存，候选 $v 判失败"
      continue
    fi
    work="$(mktemp -d)"
    if ! (cd "$work" && apt-get download "$dev_pkg" "$lib_pkg" "$common_pkg" >/dev/null 2>&1); then
      log "  ${dev_pkg}/${lib_pkg}/${common_pkg} 下载失败，候选 $v 判失败"
      rm -rf "$work"
      continue
    fi
    extracted="$work/x"
    mkdir -p "$extracted"
    for deb in "$work"/*.deb; do
      [ -f "$deb" ] || continue
      if ! dpkg-deb -x "$deb" "$extracted" >/dev/null 2>&1; then
        log "  $(basename "$deb") 解包失败，候选 $v 判失败"
        rm -rf "$work"
        continue 2
      fi
    done

    # 成功判据 = 「可解析」（find_libclang_under 用 -f 跟随符号链接）：悬空链接 / 缺真实
    # .so.1 → 判失败，不打印 [ok]
    dir="$(find_libclang_under "$extracted" || true)"
    if [ -z "$dir" ]; then
      log "  ${dev_pkg} 合树后 libclang 不可解析（缺真实 .so.1），候选 $v 判失败"
      rm -rf "$work"
      continue
    fi
    if ! clang_builtin_headers_in "$extracted"; then
      log "  ${dev_pkg} 合树缺 clang 内置头（libclang-common-${v}-dev 未生效），候选 $v 判失败"
      rm -rf "$work"
      continue
    fi

    # 装配：合树整份拷入持久前缀（保留 usr/... 相对布局，dev 的跨树符号链接才保持可达），
    # 再在 prefix 内复核可解析并定位 LIBCLANG_PATH 目录
    mkdir -p "$prefix"
    cp -a "$extracted"/. "$prefix"/
    rm -rf "$work"
    dir="$(find_libclang_under "$prefix" || true)"
    if [ -z "$dir" ]; then
      log "  $v 装配到 $prefix 后仍不可解析，候选判失败"
      continue
    fi
    if ! clang_builtin_headers_in "$prefix"; then
      log "  $v 装配到 $prefix 后缺 clang 内置头，候选判失败"
      continue
    fi
    export LIBCLANG_PATH="$dir"
    log "[ok] 免 sudo 装配 libclang：$LIBCLANG_PATH"
    hint_libclang_llvm
    return 0
  done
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
  elif assemble_libclang; then
    : # 已装配并 export（函数内已打日志）
  else
    printf '\n'
    log "[错误] 未找到 libclang，bindgen 无法生成 FFmpeg 绑定。"
    log "       已尝试免 sudo 装配（${lc_tried_all:-libclang-15-dev+libclang1-15}）仍失败。请安装 LLVM："
    log "         sudo apt-get install ${lc_suggest_dev:-libclang-15-dev} ${lc_suggest_lib1:-libclang1-15} ${lc_suggest_common:-libclang-common-15-dev}"
    log "         （dev 只是符号链接，真实 .so.1 在 ${lc_suggest_lib1:-libclang1-15}、clang 内置头在 ${lc_suggest_common:-libclang-common-15-dev}；或 ${lc_suggest_clang:-clang-15}，按发行版选择）"
    log "       安装后设 LIBCLANG_PATH（或重跑本脚本自动探测）："
    log "         export LIBCLANG_PATH=/usr/lib/llvm-${lc_suggest_num:-15}/lib   （含可解析 libclang.so 的目录）"
    exit 1
  fi
fi

# ---------- 2.5) pdfium 运行库（首次下载兜底；失败只警告，PDF 缺库提示） ----------
if [ ! -f "$pdfium_so" ]; then
  base="$(runtime_base_url)"
  tmp="$(mktemp -d)"
  tarball="$tmp/pdfium-linux64.tgz"
  log "[pdfium 供给] 下载 $base/pdfium-linux64.tgz → resources/pdfium/ ..."
  pdf_ok=0
  if runtime_archive_download "$base/pdfium-linux64.tgz" "$tarball"; then
    stage="$tmp/x"
    mkdir -p "$stage"
    if tar -xzf "$tarball" -C "$stage"; then
      # 接受真实文件或符号链接（-type f 会漏掉 symlink 形态的 libpdfium.so）
      found="$(find "$stage" -name 'libpdfium.so' -print -quit 2>/dev/null || true)"
      if [ -n "$found" ] && [ -f "$found" ]; then
        mkdir -p "$pdfium_res"
        cp -a "$found" "$pdfium_so"
        pdf_ok=1
      fi
    fi
  fi
  rm -rf "$tmp"
  if [ "$pdf_ok" != 1 ]; then
    log "[警告] pdfium 下载失败：$base/pdfium-linux64.tgz——PDF 预览缺库，exe 照常启动、打开 PDF 时窗口内提示缺库。"
    log "       可手动放 resources/pdfium/libpdfium.so 后重跑，或用 VUICK_RUNTIME_BASE_URL 换源。"
  else
    log "[ok] pdfium 已供给：$pdfium_so"
  fi
fi

# ---------- 3) 发行布局装配 + 透传（或 -SkipCargo） ----------
add_runtime_layout() {
  # 运行库就位（Linux 版）：对每个 target/<profile> 建 bin/pdf（镜像 libpdfium.so）与
  # bin/ffmpeg（发行镜像，放 libmedia_ffmpeg.so 一份 + av*.so 运行库族）；av*.so 与
  # libmedia_ffmpeg.so 同目录，由 RUNPATH=$ORIGIN 自解析（crates/media_ffmpeg/build.rs
  # 注入），不再需要 LD_LIBRARY_PATH——开发态与分发布局完全一致。libmedia_ffmpeg.so 留在
  # target 根（cargo 产物原位不挪），仅镜像一份进 bin/ffmpeg。缺才拷，重复跑不重复搬。
  local target_profile="$1"
  local ffdir="$target_profile/bin/ffmpeg"
  local pdfdir="$target_profile/bin/pdf"
  mkdir -p "$ffdir" "$pdfdir"

  # ① media 内核：根有则镜像一份进 bin/ffmpeg（缺才拷 + 源较新即刷新——防「已重建但
  #    镜像仍旧 rpath/旧内核」残留致视频缺库；根无则跳过，镜像缺件由下次 run.sh 补）
  if [ -f "$target_profile/libmedia_ffmpeg.so" ] && { [ ! -f "$ffdir/libmedia_ffmpeg.so" ] \
      || [ "$target_profile/libmedia_ffmpeg.so" -nt "$ffdir/libmedia_ffmpeg.so" ]; }; then
    cp "$target_profile/libmedia_ffmpeg.so" "$ffdir/libmedia_ffmpeg.so"
  fi

  # ② pdfium：resources/pdfium/libpdfium.so → bin/pdf/libpdfium.so（缺才拷，幂等）
  if [ -f "$pdfium_so" ] && [ ! -f "$pdfdir/libpdfium.so" ]; then
    cp "$pdfium_so" "$pdfdir/libpdfium.so"
  fi

  # ③ av*.so 运行库族：resources/ffmpeg/lib → bin/ffmpeg（与 libmedia_ffmpeg.so 同目录 →
  #     RUNPATH=$ORIGIN 自解析，不再靠 LD_LIBRARY_PATH；库源在即整族拷贝，重复跑幂等重拷无害）
  if [ -f "$ffmpeg_res/lib/libavcodec.so" ]; then
    # 先清旧族（含历史未版本链 lib*.so），保证目录只留「SONAME 软链 + 真实文件」这组去冗余产物
    rm -f "$ffdir"/lib{avcodec,avformat,avutil,swresample,swscale}.so*
    cp -a "$ffmpeg_res/lib"/lib{avcodec,avformat,avutil,swresample,swscale}.so.* "$ffdir"/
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
  printf '  装配所需：新登录 shell / source ~/.profile 或新开交互 shell（~/.bashrc）后可裸 cargo build/run 同源生效。\n'
  exit 0
fi

# 解析装配 profiles：显式 --release / --profile X → 单装配；否则默认 debug + release 全装配
# （与 run.ps1 同口径——不显式传 --release 时默认全部复制）。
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

# build（default-members：vuick 与 libmedia_ffmpeg.so 都要产出；勿用 --bin vuick）
if ! cargo build ${cargo_args[@]+"${cargo_args[@]}"}; then
  rc=$?
  log "[错误] cargo build 失败（exit $rc）。"
  exit "$rc"
fi

# 逐个 profile 装配（失败只警告、缺件由下次 run.sh 补）
for p in "${profiles[@]}"; do
  pdir="$root/target/$p"
  add_runtime_layout "$pdir"
  # release 若尚未 cargo build --release：根无 libmedia_ffmpeg.so → bin/ffmpeg 镜像缺 media
  # 即跳过（幂等已支持）；提示补法。
  if [ "$p" = "release" ] && [ ! -f "$pdir/libmedia_ffmpeg.so" ]; then
    printf '  [提示] %s 尚未 cargo build --release：bin/ffmpeg 的 libmedia_ffmpeg.so 镜像缺失；\n' "$p"
    printf '        跑 cargo build --release 后重跑本脚本可补齐镜像（依赖由 RUNPATH=$ORIGIN 从 bin/ffmpeg 自解析）。\n'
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
printf '\n  运行环境（两句 env，~/.profile 与 ~/.bashrc 均已持久化；新登录 shell / source
  ~/.profile 或新开交互 shell 均生效）：\n'
printf '    export FFMPEG_DIR=%s\n' "$FFMPEG_DIR"
printf '    export PKG_CONFIG_PATH=%s/lib/pkgconfig\n' "$FFMPEG_DIR"
exit 0
