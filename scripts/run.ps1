<#
scripts/run.ps1 —— **唯一入口**：源码 → 自动备齐 PDF/FFmpeg 能力 → 运行库就位 → 就绪提示（自行 cargo run）。

用途：拿源码即可跑（全新机器 `pwsh scripts/run.ps1`），编译期（FFMPEG_DIR / LIBCLANG_PATH /
pdfium 首次下载）与运行期 dll（装配 target\<profile> 运行库）都由本脚本供给，运行库从
**gitee** 下载（github 在本网络/部分内网不通）。**纯 `cargo run`/`cargo build` 不再带任何
自动下载/复制**（根 build.rs 已移除）——dll 只由本脚本装配；首次 / `cargo clean` 后先跑一次
本脚本。

职责：
  1. 编译期供给：`FFMPEG_DIR` — **默认 = `resources\ffmpeg/` slim 三层包（编译/运行同源，
     不依赖机器全局 env）**，在即用、缺则下载，下载失败**报错 exit 1**（编译没它过不了）；
     **并自动把用户级（User 作用域）`FFMPEG_DIR` 持久化指向它**——新起的 terminal/进程
     裸 `cargo build/run` 也同源读到 slim（逃生口路径不写、不覆盖）；
     `VUICK_USE_ENV_FFMPEG_DIR=1` 且全局 env 有效时为逃生口（保留旧行为尊重全局 env）、
     `LIBCLANG_PATH`（bindgen 的 libclang.dll；探测常见路径，仍无 → 打印 winget 指引并报错，
     不做自动拉取）、pdfium 首次下载到 `resources\pdfium\`（失败**只警告**，PDF 功能缺库提示）。
     **恒确保 `resources\ffmpeg` + `resources\pdfium` 两缓存都在**（逃生口模式下也 best-effort
     补 `resources\ffmpeg\`，失败仅警告）——对齐 release 的 bin\ffmpeg + bin\pdf。
  2. `cargo build`（default-members：vuick.exe **和** media_ffmpeg.dll 都产出）。
  3. 运行库就位（Add-RuntimeLayout）：**根工作集（可运行）**——av* 复制到 target\<profile> 根
     （用户随后自行 `cargo run` 时 cargo 把 media_ffmpeg.dll 放根，根配 av* 候选①直接可用）；
     **bin\ 发行镜像**——av*/media_ffmpeg.dll → bin\ffmpeg、pdfium → bin\pdf（release 布局展示）。
     media_ffmpeg.dll 留在根（cargo 产物原位不挪），仅镜像进 bin\ffmpeg。
  4. **不自动运行**：打印就绪提示后退出，应用由用户自行 `cargo run` / `cargo run --release`。

供给来源（gitee 默认源）：
  - `assets/ffmpeg-slim-win64.tar.gz`（include/lib/bin 三层，解压到 `resources/ffmpeg/`，
    gitignore 已含 `/resources/`，抗 `cargo clean`）、`assets/pdfium-win64.tgz`（改名
    `resources/pdfium/pdfium-154.0.8035.0.dll`）；
    `VUICK_RUNTIME_BASE_URL` 全量覆盖基址。
  - 本机网络怪癖（已实测）：直连 gitee 不通，唯一可靠链路 = git http.proxy +
    curl `--ssl-no-revoke`（curl.exe 无视 env 代理、须显式 `-x`）；本脚本自动复用
    git http.proxy。

幂等：
  - `resources/ffmpeg/bin/avcodec-*.dll` 已存在 → 默认直接用 FFMPEG_DIR=它，不下载；
  - `$env:VUICK_USE_ENV_FFMPEG_DIR=1` 且全局 `FFMPEG_DIR` 有效 → 逃生口：尊重全局 env（不覆盖、不改用户级持久化值）；
  - `resources/pdfium/<版本名>.dll` 已存在 → 不下载；
  - `$env:LIBCLANG_PATH` 已设且 `libclang.dll` 在 → 不动；已设但找不到文件 → 按未设处理重新探测。
  - 装配幂等：根工作集与 bin\ 镜像缺才拷，重复跑不重复搬。

用法：
  pwsh scripts/run.ps1                  # 供给 + cargo build（default-members）+ 装配 debug+release 两 profile + 就绪提示（不自动运行）
  pwsh scripts/run.ps1 -Build           # 同默认（供给 + build + 双 profile 装配 + 就绪提示；保留兼容）
  pwsh scripts/run.ps1 --release        # 只装配 release（显式单 profile；--profile X 同理），build 也走 release
  pwsh scripts/run.ps1 -SkipCargo       # 只做供给与 env 检查打印，不跑 cargo（测试/排查）
#>
param(
    [switch]$Build,      # 与默认一致（供给 + cargo build + 装配 + 就绪提示；保留兼容）
    [switch]$SkipCargo,  # 只做供给 + env 检查打印，不跑 cargo（测试/故障排查）
    [Parameter(ValueFromRemainingArguments = $true)]
    [string[]]$CargoArgs # 原样透传给 cargo（含 `--` 之后的参数；--release / --profile X 决定装配 profile）
)

$ErrorActionPreference = 'Stop'

$root = Split-Path $PSScriptRoot -Parent
# resources\ffmpeg（与 resources\pdfium 对称）：缓存瘦包 include/lib/bin 三层，供全新机器
# 复用做编译期 FFMPEG_DIR；对齐 release 的 bin\ffmpeg + bin\pdf 两缓存。
$ffmpegRes = Join-Path $root 'resources\ffmpeg'
$ffmpegBinOk = Test-Path (Join-Path $ffmpegRes 'bin\avcodec-*.dll')

function Invoke-EnsureFfmpegCache {
    # 下载 ffmpeg-slim-win64.tar.gz 并解压到指定缓存目录（resources\ffmpeg\，三层）。
    # 返回 $true=就位 / $false=失败（调用方决定失败强度：无既有 FFMPEG_DIR 时须 exit 1）。
    param([string]$Target)
    $base = $env:VUICK_RUNTIME_BASE_URL
    if (-not $base) {
        $repo  = if ($env:VUICK_RUNTIME_REPO) { $env:VUICK_RUNTIME_REPO } else { 'yuexiliuli/Vuick-bins' }
        $branch = if ($env:VUICK_RUNTIME_BRANCH) { $env:VUICK_RUNTIME_BRANCH } else { 'main' }
        $base = "https://gitee.com/$repo/raw/$branch/assets"
    }
    $tmpTgz = Join-Path $env:TEMP ('vuick-ffmpeg-' + [guid]::NewGuid().ToString('N') + '.tar.gz')
    Write-Host "[FFmpeg 缓存] 下载 $base/ffmpeg-slim-win64.tar.gz → $Target ..."
    if (-not (Invoke-RuntimeArchiveDownload -Url "$base/ffmpeg-slim-win64.tar.gz" -OutFile $tmpTgz)) {
        Remove-Item $tmpTgz -Force -ErrorAction SilentlyContinue
        return $false
    }
    New-Item -ItemType Directory -Force -Path $Target | Out-Null
    tar -xzf $tmpTgz -C $Target
    Remove-Item $tmpTgz -Force -ErrorAction SilentlyContinue
    if ($LASTEXITCODE -ne 0 -or -not (Test-Path (Join-Path $Target 'bin\avcodec-*.dll'))) {
        return $false
    }
    return $true
}

# ---------- 下载策略（下载三链） ----------
function Invoke-RuntimeArchiveDownload {
    # 下载单档到 OutFile；任一链「退出码 0 且产物存在」即算数，全败返回 false。
    param([string]$Url, [string]$OutFile)

    # LOW-4：局部作用域固化原生命令非零退出不抛错（PS 7.3+ 的
    # $PSNativeCommandUseErrorActionPreference 若未来默认翻转为 $true，
    # curl 失败会按 $ErrorActionPreference='Stop' 抛错阻断 ②/③ 兜底链——这里钉死关掉）。
    $PSNativeCommandUseErrorActionPreference = $false

    # ① 直连 curl：-fL 跟随 gitee raw 的 302→200；--ssl-no-revoke 规避 schannel 吊销离线。
    & curl.exe -fL --ssl-no-revoke --retry 6 --retry-delay 2 --retry-all-errors `
        --connect-timeout 20 -o $OutFile $Url 2>$null
    if ($LASTEXITCODE -eq 0 -and (Test-Path $OutFile)) { return $true }

    # ② 自动复用 git http.proxy（本机唯一可靠链路：显式 -x + --ssl-no-revoke）。
    #    有效性校验口径：非空 + 无空白 + 以 http(s)/socks 协议开头才算有效，否则当无代理
    #    （防脏值送进 curl -x）。
    $gitProxy = ''
    $gpOut = (& git config --get http.proxy 2>$null)
    if ($gpOut) {
        $cand = "$gpOut".Trim()
        if ($cand -and $cand -notmatch '\s' -and $cand -match '^(https?|socks[45])://') {
            $gitProxy = $cand
        }
    }
    if ($gitProxy) {
        & curl.exe -fL --ssl-no-revoke --retry 6 --retry-delay 2 --retry-all-errors `
            --connect-timeout 20 -x $gitProxy -o $OutFile $Url 2>$null
        if ($LASTEXITCODE -eq 0 -and (Test-Path $OutFile)) { return $true }
    }

    # ③ 兜底：Invoke-WebRequest（默认跟重定向、走系统代理）。
    try {
        Invoke-WebRequest -UseBasicParsing -TimeoutSec 600 -Uri $Url -OutFile $OutFile -ErrorAction Stop | Out-Null
        return $true
    } catch {
        return $false
    }
}

# ---------- 1) FFMPEG_DIR：默认 = resources\ffmpeg（slim 三层包，编译/运行同源） ----------
# 逃生口：VUICK_USE_ENV_FFMPEG_DIR=1 且全局 $env:FFMPEG_DIR 有效 → 保留旧行为尊重全局 env
# （供有意用自定义/完整构建的用户）。默认**不再读全局 env**——编译==运行同源（slim 缓存，不依赖
# 机器全局环境），并把**用户级（User 作用域）FFMPEG_DIR 自动指向 resources\ffmpeg**（新起的
# terminal/进程裸 cargo build/run 也读到 slim，全同源；User 作用域勿需管理员，不动 HKLM）。
# 逃生口路径不做持久化/覆盖（尊重全局 env）。
if ($env:VUICK_USE_ENV_FFMPEG_DIR -eq '1' -and $env:FFMPEG_DIR -and (Test-Path $env:FFMPEG_DIR)) {
    # 逃生口：尊重全局 env 编译/运行；仍 best-effort 补 slim 缓存（与 resources\pdfium 对称，
    # 供全新机器复用；失败只警告不阻断——本机构建不依赖它）。
    if (-not $ffmpegBinOk) {
        if (Invoke-EnsureFfmpegCache -Target $ffmpegRes) {
            Write-Host "[ok] FFmpeg 缓存已就位：$ffmpegRes"
        } else {
            Write-Host "[警告] FFmpeg 缓存下载失败（编译/运行仍走全局 FFMPEG_DIR，不影响本机构建；全新机器需网络可用）。"
        }
    } else {
        Write-Host "[ok] FFmpeg 缓存已就位：$ffmpegRes"
    }
    Write-Host "[逃生口] 尊重全局 FFMPEG_DIR：$env:FFMPEG_DIR"
} elseif ($ffmpegBinOk) {
    # 默认：缓存（slim 三层包）就绪 → 用之（编译==运行同源）。
    $env:FFMPEG_DIR = $ffmpegRes
    Write-Host "[ok] 使用缓存 FFmpeg 三层包（编译/运行同源）：$ffmpegRes"
} else {
    # 缓存缺 → 下载 + 解压（失败必须报错退出：编译没 FFMPEG_DIR 过不了）。
    if (-not (Invoke-EnsureFfmpegCache -Target $ffmpegRes)) {
        Write-Host "[错误] FFmpeg 缓存下载失败（直连 curl / git http.proxy curl / Invoke-WebRequest 均失败）："
        Write-Host "       请检查网络/代理（本机可 `git config --global http.proxy <http://host:port>` 配好后重跑），"
        Write-Host "       或设 VUICK_RUNTIME_BASE_URL 换源；并确认资产是 build-slim-ffmpeg.sh 的完整 PREFIX（include/lib/bin 三层）。"
        Write-Host "       编译需要 FFMPEG_DIR，无法继续。"
        exit 1
    }
    $env:FFMPEG_DIR = $ffmpegRes
    Write-Host "[ok] FFmpeg 编译期供给完成（默认缓存）：$ffmpegRes"
}

# 非逃生路径（本脚本确定的 FFMPEG_DIR = slim 缓存）→ **持久化到用户级环境变量**：让 run.ps1
# 之外新起的 terminal / 进程裸 cargo build/run 也读到 slim（本机用户级原为 bag 完整构建 → 换 slim）。
if (-not ($env:VUICK_USE_ENV_FFMPEG_DIR -eq '1' -and $env:FFMPEG_DIR -and (Test-Path $env:FFMPEG_DIR))) {
    $persist = [Environment]::GetEnvironmentVariable('FFMPEG_DIR', 'User')
    $persistText = if ([string]::IsNullOrEmpty($persist)) { '<未设置>' } else { $persist }
    if ($persist -and $persist.TrimEnd('\') -eq $ffmpegRes.TrimEnd('\')) {
        Write-Host "[ok] 用户级 FFMPEG_DIR 已指向 slim（未改写）：$ffmpegRes"
    } else {
        [Environment]::SetEnvironmentVariable('FFMPEG_DIR', $ffmpegRes, 'User')
        Write-Host "[env] 用户级 FFMPEG_DIR 已设为：$ffmpegRes（原：$persistText）"
    }
}

# ---------- 2) LIBCLANG_PATH（bindgen 必需） ----------
$lcOk = $env:LIBCLANG_PATH -and (Test-Path (Join-Path $env:LIBCLANG_PATH 'libclang.dll'))
if ($lcOk) {
    Write-Host "[ok] LIBCLANG_PATH 就位：$env:LIBCLANG_PATH"
} else {
    # 用环境变量派生的「标准安装根」探测（不写死盘符/用户目录；LLVM 只在 env 未设时兜底）。
    $candidates = @(
        (Join-Path $env:ProgramFiles 'LLVM\bin\libclang.dll')
    )
    if (-not [string]::IsNullOrEmpty(${env:ProgramFiles(x86)})) {
        $candidates += (Join-Path ${env:ProgramFiles(x86)} 'LLVM\bin\libclang.dll')
    }
    if ($env:MSYS2_ROOT) { $candidates += (Join-Path $env:MSYS2_ROOT 'clang64\bin\libclang.dll') }
    $hit = $candidates | Where-Object { Test-Path $_ } | Select-Object -First 1
    if ($hit) {
        $env:LIBCLANG_PATH = Split-Path $hit
        Write-Host "[ok] 探测到 libclang.dll：$env:LIBCLANG_PATH"
    } else {
        Write-Host ''
        Write-Host '[错误] 未找到 libclang.dll，bindgen 无法生成 FFmpeg 绑定。'
        Write-Host '       安装 LLVM（bin 里带 libclang.dll）：'
        Write-Host '         winget install -e --id LLVM.LLVM'
        Write-Host '       安装后设 LIBCLANG_PATH（或重跑本脚本自动探测；示例按 $env:ProgramFiles 推导，不写死盘符）：'
        Write-Host "         `$env:LIBCLANG_PATH = `"$(Join-Path $env:ProgramFiles 'LLVM\bin')`""
        Write-Host ''
        exit 1
    }
}

# ---------- 2.5) pdfium 运行库（首次下载兜底；失败只警告，PDF 缺库提示） ----------
$pdfName = 'pdfium-154.0.8035.0.dll'
$resPdfium = Join-Path $root "resources\pdfium\$pdfName"
if (-not (Test-Path $resPdfium)) {
    $base = $env:VUICK_RUNTIME_BASE_URL
    if (-not $base) {
        $repo  = if ($env:VUICK_RUNTIME_REPO) { $env:VUICK_RUNTIME_REPO } else { 'yuexiliuli/Vuick-bins' }
        $branch = if ($env:VUICK_RUNTIME_BRANCH) { $env:VUICK_RUNTIME_BRANCH } else { 'main' }
        $base = "https://gitee.com/$repo/raw/$branch/assets"
    }
    $tmpTgz = Join-Path $env:TEMP ('vuick-pdfium-' + [guid]::NewGuid().ToString('N') + '.tgz')
    $tmpX = Join-Path $env:TEMP ('vuick-pdfium-x-' + [guid]::NewGuid().ToString('N'))
    Write-Host "[pdfium 供给] 下载 $base/pdfium-win64.tgz → resources\pdfium\ ..."
    $pdfOk = $false
    if (Invoke-RuntimeArchiveDownload -Url "$base/pdfium-win64.tgz" -OutFile $tmpTgz) {
        New-Item -ItemType Directory -Force -Path $tmpX | Out-Null
        tar -xzf $tmpTgz -C $tmpX
        $dll = Get-ChildItem $tmpX -Recurse -Filter 'pdfium*.dll' -File -ErrorAction SilentlyContinue | Select-Object -First 1
        if ($dll) {
            New-Item -ItemType Directory -Force -Path (Split-Path $resPdfium) | Out-Null
            Copy-Item $dll.FullName $resPdfium -Force
            $pdfOk = $true
        }
    }
    Remove-Item $tmpTgz -Force -ErrorAction SilentlyContinue
    Remove-Item $tmpX -Recurse -Force -ErrorAction SilentlyContinue
    if (-not $pdfOk) {
        Write-Host "[警告] pdfium 下载失败：$base/pdfium-win64.tgz——PDF 预览缺库，exe 照常启动、打开 PDF 时窗口内提示缺库。"
        Write-Host "       可手动放 `resources\pdfium\$pdfName` 后重跑，或用 VUICK_RUNTIME_BASE_URL 换源。"
    } else {
        Write-Host "[ok] pdfium 已供给：$resPdfium"
    }
}

# ---------- 3) 发行布局装配 + 透传（或 -SkipCargo） ----------
function Add-RuntimeLayout {
    # 运行库就位：**根工作集（可运行）+ bin\ 发行镜像**。关键：用户随后自行 `cargo run` 时
    # cargo 会把 media_ffmpeg.dll 放到 target 根，根必须同时有 av* → 复制 av* 到根（候选①
    # 配 root av* 即可用）；bin\ffmpeg/bin\pdf 为发行镜像（release 布局展示）。
    # media_ffmpeg.dll **留在根**（cargo 产物原位不挪），仅镜像一份进 bin\ffmpeg。
    # 全部缺才拷（幂等）；失败只警告不阻断（缺件由下次 run.ps1 补）。
    param(
        [string]$TargetProfile,  # e.g. target\debug
        [string]$FfDir,          # target\debug\bin\ffmpeg
        [string]$PdfDir          # target\debug\bin\pdf
    )
    New-Item -ItemType Directory -Force -Path $FfDir, $PdfDir | Out-Null

    # ① av*.dll 源优先级：FFMPEG_DIR\bin（编译同源）→ resources\ffmpeg\bin（缓存）；
    #    缺才拷 → 根（工作集）+ bin\ffmpeg（镜像）两处。
    $avSrc = $null
    if ($env:FFMPEG_DIR -and (Test-Path (Join-Path $env:FFMPEG_DIR 'bin\avcodec-*.dll'))) {
        $avSrc = Join-Path $env:FFMPEG_DIR 'bin'
    } elseif (Test-Path (Join-Path $ffmpegRes 'bin\avcodec-*.dll')) {
        $avSrc = Join-Path $ffmpegRes 'bin'
    }
    if ($avSrc) {
        Get-ChildItem $avSrc -Filter '*.dll' -File -ErrorAction SilentlyContinue | Where-Object {
            $_.Name -match '^(avcodec|avformat|avutil|swresample|swscale)-'
        } | ForEach-Object {
            $destRoot = Join-Path $TargetProfile $_.Name
            if (-not (Test-Path $destRoot)) { Copy-Item $_.FullName $destRoot -Force }
            $destMirror = Join-Path $FfDir $_.Name
            if (-not (Test-Path $destMirror)) { Copy-Item $_.FullName $destMirror -Force }
        }
    }

    # ② media_ffmpeg.dll：留在根（cargo 产物）；根有则复制一份进 bin\ffmpeg 镜像（缺才拷，
    #    根无则跳过——镜像缺件由下次 run.ps1 补）。
    if (Test-Path (Join-Path $TargetProfile 'media_ffmpeg.dll')) {
        $ffKernel = Join-Path $FfDir 'media_ffmpeg.dll'
        if (-not (Test-Path $ffKernel)) {
            Copy-Item (Join-Path $TargetProfile 'media_ffmpeg.dll') $ffKernel -Force
        }
    }

    # ③ pdfium：resources\pdfium\ 缓存（2.5 供给） → bin\pdf\（缺才拷，幂等）。
    if ((Test-Path (Join-Path $root "resources\pdfium\$pdfName")) -and -not (Test-Path (Join-Path $PdfDir $pdfName))) {
        Copy-Item (Join-Path $root "resources\pdfium\$pdfName") (Join-Path $PdfDir $pdfName) -Force
    }

    # ④ 打印装配清单（根工作集 + bin 发行镜像）。
    Write-Host "`n[布局] $([IO.Path]::GetFileName($TargetProfile)) 运行库就位："
    Write-Host "  根工作集（可运行；供用户自行 cargo run）"
    Get-ChildItem $TargetProfile -Filter '*.dll' -File -ErrorAction SilentlyContinue | ForEach-Object { Write-Host "    $($_.Name)" }
    Write-Host "  $FfDir（发行镜像）"
    Get-ChildItem $FfDir -File -ErrorAction SilentlyContinue | ForEach-Object { Write-Host "    $($_.Name)" }
    Write-Host "  $PdfDir（发行镜像）"
    Get-ChildItem $PdfDir -File -ErrorAction SilentlyContinue | ForEach-Object { Write-Host "    $($_.Name)" }
}

Write-Host ''
if ($SkipCargo) {
    Write-Host '[SkipCargo] 供给完成，未跑 cargo。'
    Write-Host "  FFMPEG_DIR    = $env:FFMPEG_DIR"
    Write-Host "  LIBCLANG_PATH = $env:LIBCLANG_PATH"
    exit 0
}

# target profile：默认 debug；--release / --profile X 对应解析（决定装配目录与 exe 路径）。
# 解析装配目标 profiles：显式 --release / --profile X → 单装配；否则默认 debug + release **全装配**
# （用户诉求「不要显式传 --release，默认全部复制过去」）。
$profiles = @()
$hasRelease = $false
$hasProfileArg = $false
for ($i = 0; $i -lt $CargoArgs.Count; $i++) {
    $a = $CargoArgs[$i]
    if ($a -eq '--release') { $hasRelease = $true }
    elseif ($a -eq '--profile' -and ($i + 1) -lt $CargoArgs.Count) { $profiles += $CargoArgs[$i + 1]; $hasProfileArg = $true }
}
if (-not $hasProfileArg -and $hasRelease) { $profiles = @('release') }
if ($profiles.Count -eq 0) { $profiles = @('debug', 'release') }

# build（default-members：vuick.exe 与 media_ffmpeg.dll 都要产出；勿用 --bin vuick）。
& cargo build @CargoArgs
if ($LASTEXITCODE -ne 0) {
    Write-Host "[错误] cargo build 失败（exit $LASTEXITCODE）。"
    exit $LASTEXITCODE
}

# 逐个 profile 装配（根工作集 + bin 发行镜像；失败只警告，缺件由下次 run.ps1 补）。
foreach ($p in $profiles) {
    $pDir = Join-Path (Join-Path $root 'target') $p
    Add-RuntimeLayout -TargetProfile $pDir -FfDir (Join-Path $pDir 'bin\ffmpeg') -PdfDir (Join-Path $pDir 'bin\pdf')
    # release 若尚未 cargo build --release：release 根无 media_ffmpeg.dll → bin\ffmpeg 镜像缺 media
    # 即跳过（幂等已支持）；提示补法。
    if ($p -eq 'release' -and -not (Test-Path (Join-Path $pDir 'media_ffmpeg.dll'))) {
        Write-Host "  [提示] $p 尚未 cargo build --release：bin\ffmpeg 的 media_ffmpeg.dll 镜像缺失；"
        Write-Host "        跑 cargo build --release 后重跑本脚本可补齐镜像（根工作集 av* 已就位，功能不受影响）。"
    }
}

# **不自动运行**——交由用户自行 `cargo run`：根已备 av* 工作集、cargo 的 media_ffmpeg.dll 在根
# （候选①配 root av* 即可用）；bin\ffmpeg/bin\pdf 为发行镜像。用户自行 cargo run 不会删根 av*。
Write-Host ''
Write-Host '[就绪] 供给 + 构建 + 装配完成；运行库已就位，请自行运行：'
foreach ($p in $profiles) {
    if ($p -eq 'debug') { Write-Host '         cargo run' }
    elseif ($p -eq 'release') { Write-Host '         cargo run --release' }
    else { Write-Host "         cargo run --profile $p" }
}
exit 0
