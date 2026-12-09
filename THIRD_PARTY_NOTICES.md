# 第三方许可声明（THIRD-PARTY NOTICES）

本文件是 vuick 分发/源码的第三方组件合规说明。**本体代码一律 GPL-3.0-or-later**（见 `LICENSE-GPL`；因含 zorite 衍生识别层），下列为随分发捆绑或引用到的第三方组件。

`scripts/package.ps1` 会把本文件与 `third_party/`（许可原文）随包复制到发布目录，满足「随
分发提供许可证文本」义务。

## zorite（Markdown 识别与数学排版衍生来源）—— GPL-3.0-or-later

- **衍生位置**：`markdown/src/parse/{recognition,cells,inline_style}.rs` 与
  `markdown_wysiwyg_math`（`math_typeset.rs` / `math.rs` / `content_sync.rs::sync_math`）的识别与
  数学排版实现衍生自 [packetThrower/zorite]（GitHub，GPL-3.0-or-later）。
- **义务履行**：整个程序以 GPL-3.0-or-later 发布（`LICENSE-GPL` 全文随包/随源码提供），
  保留 zorite 作者版权与 GPL 通知；修改部分已在源码注明衍生来源。
- **许可原文**：`LICENSE-GPL`（GNU GPL v3，与 zorite 同源文本）。

## FFmpeg（视频/音频解码）—— LGPL v2.1+

- **形态**：`crates/media_ffmpeg`（Apache-2.0 Rust cdylib）经 `libloading` 运行时动态加载；
  B1（默认）导入 FFmpeg 共享库 `avcodec/avformat/avutil/swresample/swscale` 五件独立 dll，
  主 exe 不静态导入 FFmpeg；B2（opt-in `static-link`）将 FFmpeg 静态归档链入 `media_ffmpeg.dll`
  （提供 `third_party` 之外构建脚本与静态归档以满足 LGPL 可重链）。
- **来源**：未修改的 FFmpeg 上游主线，**pin n9.0.2**；configure 白名单做 **瘦化 decode-only**
  （`--disable-encoders/muxers/network/filters/devices/bsfs/avdevice/avfilter` + `--disable-everything`），
  只启用 FFmpeg **原生解码器**（h264/hevc/vp8/vp9/aac/mp3/opus/flac…）与 d3d11va/dxva2 硬解；
  **未启用** `--enable-gpl` / `--enable-nonfree`、无外部 GPL/专利库。构建脚本：
  `scripts/build-slim-ffmpeg.sh`、`scripts/build-slim-ffmpeg-static-msvc.sh`（部署/复现文档见本机
  `docs/ffmpeg/`，未入库、仅本地）。
- **许可原文**：`third_party/LGPL-2.1.txt`（GNU LGPL v2.1）、`third_party/FFmpeg-LICENSE.md`（FFmpeg
  官方 LICENSE 说明：LGPL 默认、部分组件为 LGPL v3 / GPL v2+，本构建未启用任何 GPL/外部组件）。
- **源码**：https://ffmpeg.org （FFmpeg 项目版权归其贡献者所有，署名见上游源码）
- 注意：不要把 gyan / BtbN 的 **GPL** FFmpeg 构建包分发出去（会带来 GPL 传染）；分发只应使用自建 LGPL 瘦包。

## zstd（`zstd` crate，PDF 载荷压缩）

- BSD-3-Clause / MIT（Ze 字节级数据压缩；build 编译自带 C 源，见根 `Cargo.toml`）。

## pdfium（PDF 栅格化）

- **pdfium-render**（Rust 包装 crate）：**MIT OR Apache-2.0**。
- **PDFium 预编译库**（`resources/pdfium/pdfium-154.0.8035.0.dll`，`crates/pdf/build.rs` 以 zstd 压缩
  内嵌；Chromium PDFium，经 `bblanchon/pdfium-binaries` 发布包获取 `pdfium-win-x64.tgz`）：
  **BSD-3-Clause + Apache-2.0**（Copyright 2014 The PDFium Authors）；其内嵌第三方组件各按其
  自有许可授权（FreeType / ICU / libjpeg-turbo / OpenJPEG / libpng / zlib / Little CMS / Abseil /
  AGG / simdutf / fast_float / LLVM libc 等）。**全部许可原文已 vendor 于 `third_party/pdfium/`**
  （`LICENSE`= 打包方 bblanchon 的 MIT；`licenses/pdfium.txt` = PDFium BSD-3 + Apache-2.0；
  `licenses/*` = 各内嵌第三方）。

## SimdCodecs（`crates/kimg*` 图像编解码内核的重写来源）—— MIT

- **形态**：`kimg`（crates/kimg* 家族：PNG/JPEG/WebP/GIF/BMP/ICO/PNM/TIFF 解码）为
  [sdcb/SimdCodecs](https://github.com/sdcb/SimdCodecs)（C#，MIT）的**纯 Rust 重写版**；
  Rust 实现经独立 SIMD 内核重构，非 C# 源码直译/逐字节复制。
- **义务履行**：MIT 宽松许可（保留上游版权与许可文本即可）；夹具 golden 数据来源与
  许可记录见 `crates/kimg_webp/tests/fixtures/webp/ATTRIBUTION.md`。

## VS Code Codicons（`settings-gear` 图标）—— CC BY 4.0

- **形态**：`crates/ui/src/icon.rs` 的 `IconName::SettingsCog` 采用
  [microsoft/vscode-codicons](https://github.com/microsoft/vscode-codicons)（© Microsoft
  Corporation，**Creative Commons Attribution 4.0 International**）的 `settings-gear` glyph
  路径，用于音乐播放器「设置」按钮。glyph 路径**原样使用、未改动**；仅按本仓「填充图标」
  姿势补外层 svg 属性（`fill=currentColor` / `stroke=none` / `viewBox`）以用既有渲染器显示
  （同 `IconName::Disc`），适配说明见 `crates/ui/src/icon.rs` 对应注释。
- **义务履行（CC BY 4.0）**：保留署名（Microsoft Corporation）、注明许可与出处链接（本文件
  本节 + 源码注释）、注明对整合层的技术性调整，并不附加额外使用限制。
- **许可原文**：https://creativecommons.org/licenses/by/4.0/（随包/分发时保留本声明）。

## 其余

- 所有未在此列出的 crates / 代码均为本仓库独立编写，随本体整体以 GPL-3.0-or-later 授权（Apache-2.0 声明仅存于部分仓库内模块的历史注释，不作为分发许可）。

---

## 专利口径（非法律意见）

HEVC/H.265、AAC 等属于标准必要专利（SEP）范畴，与代码许可证无关：Access Advance 等专利池
对**桌面软件、纯 CPU 解码的应用层软件**（浏览器/播放器/查看器）执行 royalty-free 政策；
若将来做商业分发 / 收费软件 / 云服务 / 进硬件，请在发货前另行评估专利池许可并与贵方法务确认。
