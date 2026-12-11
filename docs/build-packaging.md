> 本文内容原属 README.md 说明书部分，重写后拆分至此。

# 构建、打包与分发

## 构建与运行

**视频功能依赖 FFmpeg 开发环境**（`ffmpeg-sys-next` 链接期需要）：
- `FFMPEG_DIR` → 指向含 `include/` `lib/` `bin/` 的 FFmpeg **win64 shared** 构建（gyan / BtbN，9.x）；
- `LIBCLANG_PATH` → 指向含 `libclang.dll` 的目录（bindgen 必需，装 LLVM 即得）。

一键装环境：`pwsh scripts/setup-ffmpeg.ps1`（下载 / 配置提示、写用户环境变量，新终端生效）。
跳过视频功能可 `cargo build --workspace --no-default-features --exclude media_ffmpeg`（不编译
`src/video/`，也不构建 `media_ffmpeg` cdylib——否则默认 workspace 构建仍需要 FFmpeg 环境）。

PDF 预览依赖 pdfium 动态库（**不再内嵌进 exe**）：运行时按磁盘候选路径加载，分发布局优先 exe 的 `bin\pdf\pdfium-154.0.8035.0.dll`，开发树可放 `resources/pdfium/pdfium-154.0.8035.0.dll`（候选顺序与加载逻辑见 `crates/pdf_core/src/parser/pdfium.rs`）。打包时 `scripts/package.ps1` 会自动拷入 `dist\bin\pdf\`（缺则先拷 `resources\pdfium\` 同名 dll，再依次从自有 bins 仓库 / bblanchon/pdfium-binaries 下载，见下节）。

```bash
# 运行（开发）
cargo run

# 发布（Release profile 已配 opt-level=z / LTO / strip / panic=abort）
cargo build --release

# 分发打包（release exe + media_ffmpeg.dll + FFmpeg 运行库 + pdfium → dist\）
# 自动供给默认开：FFMPEG_DIR 缺/不完整会自建 FFmpeg 瘦包、pdfium 缺会自动下载，可 -Skip* 关闭
pwsh scripts/package.ps1

# 全量测试
cargo test

# Lint
cargo clippy --workspace --all-targets
```

## 测试 fixture 说明

PDF / EPUB / 图片 / 大文档测试的 fixture **已提交至仓库**（`fixtures/`，不入 `target/`），fresh clone 后 `cargo test` 直接全绿，无需手动放置：

| fixture | 说明 |
| --- | --- |
| `fixtures/pdf测试.pdf` | 87 页文本型 PDF（长文档 / 遍历 / 搜索用例；长文遍历用例共用此份） |
| `fixtures/epub测试.epub` | 6 图 EPUB |
| `fixtures/img测试.png` | 实为 580x773 JPEG（magic 探测） |
| `fixtures/大文档测试.rs` / `fixtures/大文档测试2.md` | 6.4MB 大文档（编辑器 / 预览交互与 `BIGDOC_BENCH=1` 延迟基准） |

> 超大文档档位（`大文档测试.md` / `大文档测试23MB*` / `大文档测试116MB.txt` / `大文档测试126MB.txt` 等）体积过大不入库，仅供 `#[ignore]` 手动 / 基准用例按需放置至 `fixtures/`。`cargo test` 的回归护栏覆盖：滚动条拖动、WYSIWYG 实时滚动、Markdown 预览滚动、编辑器远跳 / 延迟滚动、CJK 字符边界点击、撤销 / 重做、全选替换等。

## 发布 / 打包分发

视频解码内核已拆成独立 cdylib（`media_ffmpeg` 工作区成员，产物 `media_ffmpeg.dll`）：
主 exe **不静态导入**任何 FFmpeg dll，只在打开视频时经 libloading **运行时**加载它。
所以：
- **exe 缺 `media_ffmpeg.dll` / FFmpeg 运行库也能正常启动**——不开视频照常使用全部其它功能，开视频时在窗口内提示「缺少视频运行库」；
- 要让视频功能可用，分发时必须把 `media_ffmpeg.dll` 与全部 FFmpeg dll 放进 exe 的 `bin\ffmpeg\` 子目录（运行时候选 = exe 旁 → `bin\ffmpeg\`，见 `crates/media_io/src/bridge.rs`）。一键打包：

```bash
# 构建 release 并导出「exe + bin\ffmpeg\（media_ffmpeg.dll + FFmpeg 运行库）+ bin\pdf\（pdfium）」到 dist\
# 自动供给默认开：FFMPEG_DIR 缺/不完整时从「运行时二进制仓库」下载预编译瘦包
#   （ffmpeg-slim-win64.tar.gz，见下节；下载失败才回退 scripts/build-slim-ffmpeg.sh 源码自建）；
#   bin\pdf\ 缺 pdfium 时先拷 resources\pdfium\、再依次 bins 仓库 / bblanchon/pdfium-binaries 下载。可
#   -SkipFfmpegProvision / -SkipPdfiumProvision / -SkipRuntimeDownload / -FfmpegFromSource 控制，
#   -PdfiumUrl / -FfmpegPrefix / -RuntimeRepo / -RuntimeTag 覆盖供给参数（VUICK_RUNTIME_REPO 环境变量同效）。
pwsh scripts/package.ps1
```

## 运行时二进制仓库（Vuick-bins，免每次发布重编译 FFmpeg）

FFmpeg 瘦包与 pdfium **不再每次从源码编译 / 从三方源拉取**：发布流水线（CI `release.yml` 或本地
`package.ps1`）默认从独立的「运行时二进制仓库」的 `assets/` 目录**直接下载**（`raw.githubusercontent.com/<repo>/<branch>/assets/<name>`，
等价于 clone 仓库后取该文件）。仓库根存两个归档（字节约 6.5MB 总量）：

```
assets\ffmpeg-slim-win64.tar.gz    = build-slim-ffmpeg.sh 的完整 PREFIX（include/lib/bin 三层，二进制+头+导入库存一体）
assets\pdfium-win64.tgz            = 解压根含 pdfium-154.0.8035.0.dll
```

- **播种 / 更新**：库本体是普通 git 仓库，把两个归档放进 `assets\` 提交并 push 即可（main 分支）。
  生成归档：`tar -czf ffmpeg-slim-win64.tar.gz -C <FFmpeg 编译树PREFIX> .`、
  `tar -czf pdfium-win64.tgz -C <目录> pdfium-*.dll`。升级 FFmpeg / pdfium 版本 = 重生成同名归档再
  commit + push；文件名不变，消费方无需改配置。
- **消费**：`package.ps1` 的 FFmpeg 供给 = ① bins 仓库下载 → ② 失败回退源码自建；pdfium = ①
  `resources\pdfium\` → ② bins 仓库 → ③ bblanchon。仓库/分支用 `-RuntimeRepo` / `-RuntimeBranch`
  （或 `VUICK_RUNTIME_REPO` 环境变量；CI 里用仓库变量 `VUICK_BINS_REPO`）指定，缺省
  `yuexiliuli/Vuick-bins` + `main`；`-RuntimeBaseUrl` 可完全覆盖下载基址。
- **职责边界**：只缓存**外部第三方**运行库。`media_ffmpeg.dll`（视频/音乐解码内核）是 Vuick 源码产物，
  发布时仍由 `package.ps1` 从源码构建（须与主 exe 同版本 ABI 同步），不在本仓库预编译。
- **合规不变**：资产仍是 LGPL 瘦化 FFmpeg / 三方 pdfium，分发包照旧随带 `THIRD_PARTY_NOTICES.md`
  与 `third_party\` 许可原文；因不再每次编译，可退出 MSYS2 工具链依赖（本地非要源码自建时才需要）。

## 分发布局与 DLL 清单

`scripts/package.ps1` 产出到 `dist\`：

```
dist\
├─ vuick.exe                          （dist 根）
├─ bin\ffmpeg\                        （media_ffmpeg.dll + FFmpeg 运行库）
│   ├─ media_ffmpeg.dll
│   ├─ avcodec-63.dll / avformat-63.dll / avutil-61.dll / swresample-7.dll / swscale-10.dll
├─ bin\pdf\pdfium-154.0.8035.0.dll    （pdfium，不再内嵌 exe，走磁盘分发）
├─ THIRD_PARTY_NOTICES.md + third_party\
   （不含任何 *.lib：导入库仅 build 期用，脚本装配后断言防混入）
```

| 文件 | 来源 | 说明 |
| --- | --- | --- |
| `vuick.exe` | 本仓库 `target\release\` | 主程序（release；debug 依赖调试 CRT 不入包） |
| `bin\ffmpeg\media_ffmpeg.dll` | 本仓库 `target\release\`（cdylib） | 视频/音乐解码内核：主 exe 打开视频时经 libloading **运行时**加载它 |
| `bin\ffmpeg\avcodec-63.dll` | `FFMPEG_DIR\bin` | 音视频编解码（按 media_ffmpeg.dll 实际导入表驱动，只带引用件） |
| `bin\ffmpeg\avformat-63.dll` | `FFMPEG_DIR\bin` | 容器格式（MP4 / MKV / AVI / MOV…）解封装 |
| `bin\ffmpeg\avutil-61.dll` | `FFMPEG_DIR\bin` | 通用工具库（内存 / 数学 / 字典…） |
| `bin\ffmpeg\swscale-10.dll` | `FFMPEG_DIR\bin` | 图像缩放与像素格式转换（→ BGRA 上屏） |
| `bin\ffmpeg\swresample-7.dll` | `FFMPEG_DIR\bin` | 音频重采样（→ F32 立体声） |
| `bin\pdf\pdfium-154.0.8035.0.dll` | `resources\pdfium\` 或 bblanchon/pdfium-binaries | PDF 渲染（**不再内嵌 exe**，磁盘分发，运行时按 `bin\pdf\` → exe 旁 → `resources\pdfium\` 顺序候选） |

缺其中任何 / 全部 → **exe 照常启动**，打开视频/PDF 时窗口内提示缺库。
`scripts/package.ps1` 按 media_ffmpeg.dll 的**实际导入表**只拷它引用的 FFmpeg dll（B1 shared 默认 5 件；
B2 静态链形态仅 `bin\ffmpeg\media_ffmpeg.dll` 一件），手工分发请以**与编译期同一 FFmpeg 构建**
（版本号一致，防 ABI 错位）为准补全。

- **必须用 release**：debug 版还依赖 `vcruntime140d.dll` / `ucrtbased.dll` 等调试 CRT，他人机器也没有；
- 把 `dist\` 整个目录（或打成 zip）发给对方，**exe 必须与 `bin\ffmpeg\` / `bin\pdf\` 子目录一起分发**；
- 其余依赖（`VCRUNTIME140.dll`、`api-ms-win-crt-*`、`d3dcompiler_47.dll`、`icuuc.dll`）均为
  Windows 10/11 系统自带，无需打包；对方是精简版 / 旧版系统缺 `VCRUNTIME140.dll` 时，安装
  「Microsoft Visual C++ 2015–2022 Redistributable (x64)」即可；
- DLL 须与编译期是**同一个** FFmpeg 构建（脚本直接从 `FFMPEG_DIR\bin` 取，版本号一致，不会 ABI 错位）。

## 许可证与分发合规

本体代码许可、FFmpeg / zstd / pdfium 等第三方组件许可与专利口径的完整明细，详见 `docs/licensing.md`；分发包（`scripts/package.ps1` 产出）内随包附 `THIRD_PARTY_NOTICES.md` 与 `third_party/` 许可原文，分发时请随包原样保留。

## 本地开发供给 = 执行 `scripts/run.ps1`（唯一入口）

本地开发（`cargo run` / `cargo build`）**不再附带任何自动下载/复制**（根 build.rs 已移除）——
FFmpeg/pdfium 运行库只由 `scripts/run.ps1` 显式装配；**首次 / `cargo clean` 后先跑一次**：

```powershell
pwsh scripts/run.ps1                  # 编译期供给 + cargo build（default-members）+ 运行库就位（默认装配 debug+release 两 profile）+ 就绪提示（不自动运行）
pwsh scripts/run.ps1 -Build           # 同默认（保留兼容）
pwsh scripts/run.ps1 --release        # 只装配 release（显式单 profile；--profile X 同理），build 也走 release
pwsh scripts/run.ps1 -SkipCargo       # 只做供给与 env 检查打印，不跑 cargo（测试/排查）
```

run.ps1 做什么：

- **编译期供给**：`FFMPEG_DIR`（ffmpeg-sys-next 编译期头/库，指向 `resources/ffmpeg/` 三层；
  缺失下载失败**报错 exit 1**，编译没它过不了）、`LIBCLANG_PATH`（bindgen 的 libclang.dll；
  探测常见路径仍无 → 打印 `winget install LLVM.LLVM` 指引报错）、pdfium 首次下载到
  `resources/pdfium/pdfium-154.0.8035.0.dll`（失败**只警告**，PDF 功能缺库提示）。
  **恒确保 `resources\ffmpeg` + `resources\pdfium` 两缓存都在**：即便本机已设 `FFMPEG_DIR`
  （编译/运行走它），run.ps1 也 best-effort 补下 `resources\ffmpeg\` 缓存（失败仅警告）——
  对齐 release 的 `bin\ffmpeg` + `bin\pdf`，且缓存可供全新机器复用。
- **构建**：`cargo build`（default-members，vuick.exe **和** media_ffmpeg.dll 都产出）。
- **运行库就位**（Add-RuntimeLayout）：**根工作集（可运行）**——av* 复制到 `target\<profile>\` 根
  （用户随后自行 `cargo run` 时 cargo 把 media_ffmpeg.dll 放根、根配 av*，bridge.find_lib 候选①
  直接可用）；**bin\ 发行镜像**——av*/media_ffmpeg.dll → `bin\ffmpeg\`、pdfium → `bin\pdf\`
  （release 布局展示）。media_ffmpeg.dll 留在根（cargo 产物原位不挪），仅镜像进 bin\ffmpeg。
- **不自动运行**：装配后打印就绪提示即退出，应用由用户自行 `cargo run` / `cargo run --release`
  （默认装配 debug + release 两 profile，提示两条命令；显式 `--release`/`--profile X` 只装配
  单个并只提示对应命令）。默认不 `cargo build --release`——release 未构建时其 `bin\ffmpeg` 的
  media 镜像缺失（根工作集 av* 已就位、功能不受影响），跑 `cargo build --release` 后重跑本脚本可补齐。

运行库从 **gitee** 下载（`https://gitee.com/yuexiliuli/Vuick-bins/raw/main/assets` 的
`ffmpeg-slim-win64.tar.gz` / `pdfium-win64.tgz`），与 `scripts/package.ps1` 的 release 打包同源
（package.ps1 默认仍走 github raw 供 release CI；本地 supply 走 gitee）。下载三链 = 直连 curl
（`-fL --ssl-no-revoke`，跟随 302）→ 自动复用 `git config --get http.proxy` 的 curl（`-x`）→
pwsh `Invoke-WebRequest` 兜底；本机直连 gitee 不通时靠第二条链。`VUICK_RUNTIME_BASE_URL` 全量
覆盖基址（另有 `VUICK_RUNTIME_REPO`/`VUICK_RUNTIME_BRANCH` 覆盖仓库/分支）。

幂等：**`FFMPEG_DIR` 默认 = `resources/ffmpeg`**（slim 三层包，编译/运行同源；在即用、缺则下载），
并**自动把用户级 `FFMPEG_DIR` 持久化指向它**（新起的 terminal/进程裸 cargo 也同源；User 作用域、
勿需管理员）；`VUICK_USE_ENV_FFMPEG_DIR=1` 且全局 `FFMPEG_DIR` 有效 → 逃生口尊重全局 env
（不覆盖、不改持久化值）；`resources/pdfium/*.dll`
已存在 → 不下载；`LIBCLANG_PATH` 已设且有效 → 不动；装配缺才拷、根工作集与 bin\ 镜像缺才拷，重复跑不重复搬。

纯 `cargo run`/`cargo build`（不经 run.ps1）**不会自动补任何 dll**——缺库时 exe 照常启动、
打开相应文件在窗口内提示缺库，与 release 的「缺库启动、功能内报缺库」哲学一致。

