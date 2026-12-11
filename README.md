# Vuick

**简体中文 ｜ [English](README.en.md)**

![CI](https://github.com/yuexiliuli/Vuick/actions/workflows/ci.yml/badge.svg)
![License](https://img.shields.io/badge/license-GPL--3.0--or--later-blue)

> Rust + GPUI 原生构建的文本 / 代码 / Markdown 编辑器，兼可阅读 PDF / EPUB、浏览图片、播放视频与音乐——无 webview，快、轻、离线可用。

<p align="center">
  <img width="85%" alt="Vuick 主界面" src="assets/Index.jpg">
</p>

## ✨ 特性

### 编辑

- **多文件选项卡**：新建 / 打开 / 拖放即开；关闭未保存的选项卡会弹原生确认框，误关不丢稿
- **代码编辑器**：语法高亮、行号、折叠、选择、撤销 / 重做；IME 与 UTF-16 光标让中文输入与定位准确不错位
- **编码友好**：`encoding_rs` 支持 GBK / GB18030 / UTF-16 等非 UTF-8 文件，编辑后按源编码回写——老文档、旧项目打开不乱码
- **效率**：命令面板（`Ctrl+Shift+P`）、工作区快速打开（`Ctrl+P`）、编辑区内查找（`F3`）、跳转到行（`Ctrl+G`，支持 `行:列`）
- **状态栏**：Ln / Col、字数、脏标记、字号调节

<p align="center">
  <img width="60%" alt="代码编辑" src="assets/Code.jpg">
</p>

### Markdown

- **虚拟化预览**：行级窗口化渲染，滚动开销与文档大小解耦——几万行的文档滚起来同样顺滑
- **WYSIWYG 实时编辑**：所见即所得；Mermaid 矢量图 + LaTeX / KaTeX 数学排版（ratex，纯 CPU，离线可用）

<p align="center">
  <img width="60%" alt="Markdown 预览与实时编辑" src="assets/Markdown.jpg">
</p>

### 阅读器

- **PDF**：pdfium 栅格化 + 视口瓦片虚拟化，长文档按需渲染不卡顿；叠加文本层，支持全文档搜索
- **视频**：FFmpeg 9.0 解码与重采样、倍速 0.5–2×、纯视频锁定模式、`Ctrl+滚轮` 缩放；FFmpeg 经运行时动态加载（`media_ffmpeg.dll`），缺库不影响启动
- **EPUB**：HTML 排版阅读（roxmltree + zip），脚注标记 `[!N]`
- **图片**：kimg 图像内核，PNG / JPEG / WebP / GIF / BMP / ICO / PNM / TIFF 解码
- **音乐**：cpal 输出，本地播放

<p align="center">
  <img width="60%" alt="PDF 阅读" src="assets/PDF.jpg">
  <img width="60%" alt="图片查看" src="assets/Image.jpg">
  <img width="60%" alt="视频播放" src="assets/Video.jpg">
  <img width="60%" alt="音乐播放" src="assets/Music.jpg">
</p>

<details>
<summary>✨ 更多日常细节</summary>

- **配置持久化**：主题、字号、侧栏宽等写入 `%APPDATA%\vuick\config.json`（可用 `VUICK_CONFIG` 环境变量覆盖路径）
- **会话恢复（默认开启）**：未命名选项卡原样恢复、活动 tab 保持，不依赖退出钩子
- **导出 / 导入设置**：配置与会话打包为自校验 `.json`，导入即时生效，带安全防护
- **常用快捷键**：`Ctrl+N/O/W/S`、`Ctrl+P/Shift+P`、`Ctrl+F/G/M`、`Ctrl+=/-/0`、`Ctrl+Z/Y`、`Ctrl+Q`——完整键位见 [快捷键](docs/shortcuts.md)

</details>

## 🚀 获取与安装

> 已发布版本可直接从 [GitHub Releases](https://github.com/yuexiliuli/Vuick/releases/latest) 下载（`vuick-win64` 打包产物随包内置 FFmpeg / pdfium，免配置即可运行）。从源码构建见下：
> **前置依赖（需用户自行安装）**：Rust 工具链、MSVC Build Tools，以及 **LLVM**（run.ps1 自动探测已装实例 / `LIBCLANG_PATH`，未安装时提示并退出：`winget install -e --id LLVM.LLVM`）。FFmpeg 与 pdfium 则由 `run.ps1` 自动从 gitee 下载，无需手动。
```bash
# 一键开发准备（自动从 Gitee 供给运行库，无需手动配置 FFmpeg / pdfium）
pwsh scripts/run.ps1
#   → 下载 FFmpeg(libav slim)/pdfium 到 resources\（FFMPEG_DIR 自动持久化为 resources\ffmpeg，新终端生效）
#   → 装配 target\debug\ 与 target\release\ 的发行布局（bin\ffmpeg、bin\pdf）
#   → 打印就绪提示（不自动运行，也不要求显式传 --release：默认装配 debug + release 两个 profile）
cargo run                # 自行运行；发布版用 cargo run --release

# 跳过视频功能的最小跑通路径（仅文档/代码编辑，无需 FFmpeg）
cargo build --workspace --no-default-features --exclude media_ffmpeg
```

> 运行库供给源默认 gitee（`gitee.com/yuexiliuli/vuick-bins`），可用 `VUICK_RUNTIME_BASE_URL` 换镜像/代理；`cargo clean` 后先跑一次 `run.ps1` 即可恢复 dll。
>


<details>
<summary>完整构建、打包与分发（FFmpeg / pdfium / 发布 artifact）</summary>

- 发布构建已配 `opt-level=z` + LTO + `strip` + `panic=abort`；`pwsh scripts/package.ps1` 产出 `dist\`
- 运行库自动供给：开发用 `scripts/run.ps1`（FFmpeg slim + pdfium + `FFMPEG_DIR`/`LIBCLANG_PATH` 全自动）；打包用 `scripts/package.ps1`（从 gitee 运行时二进制仓库拉预编译 FFmpeg slim + pdfium）
- PDF 依赖 pdfium 动态库（磁盘分发 `bin\pdf\`，不再内嵌 exe）；开发态由 run.ps1 供给到 `resources\pdfium\`
- 测试：`cargo test` 全量绿，fixtures 已入库（shell 全量 ≈80s / 271 passed）
- 完整环境配置、测试 fixture、DLL 清单与打包细节见 [构建、打包与分发](docs/build-packaging.md)

</details>

## 🧩 主要技术栈

| 技术 | 用途 | GitHub |
| --- | --- | --- |
| Rust (1.96.0) | 全仓构建语言 | [rust-lang/rust](https://github.com/rust-lang/rust) |
| GPUI | 原生 UI / 渲染 / 窗口 | [zed-industries/zed](https://github.com/zed-industries/zed) |
| ropey | UTF-8 / UTF-16 缓冲区与插入型文本 | [cessen/ropey](https://github.com/cessen/ropey) |
| syntect | 代码语法高亮 | [trishume/syntect](https://github.com/trishume/syntect) |
| pdfium-render | PDF 栅格化渲染 | [ajrcarey/pdfium-render](https://github.com/ajrcarey/pdfium-render) |
| FFmpeg | 视频解码与重采样 | [FFmpeg/FFmpeg](https://github.com/FFmpeg/FFmpeg) |
| kimg（图像解码） | 纯 Rust 图像编解码核心（[SimdCodecs](https://github.com/sdcb/SimdCodecs) 的 Rust 重写版） | [sdcb/SimdCodecs](https://github.com/sdcb/SimdCodecs) |

## 📚 文档

| 文档 | 内容 |
| --- | --- |
| [使用手册](docs/manual.md) | 用户偏好、会话恢复、导出 / 导入设置、已知限制 |
| [架构与技术](docs/architecture.md) | 技术栈、UI 组件库、目录结构 |
| [构建、打包与分发](docs/build-packaging.md) | 构建环境、测试 fixture、打包、DLL 清单 |
| [快捷键](docs/shortcuts.md) | 全部键位表 |
| [许可证与合规](docs/licensing.md) | 许可证与第三方合规 |

## 🤝 贡献与反馈

有这样的编辑器是你的刚需，还是想帮忙打磨它？欢迎以 [issue / PR](https://github.com/yuexiliuli/Vuick/issues) 提交纠错与建议（贡献指南见 [Contributing](https://github.com/yuexiliuli/Vuick/blob/master/README.md) 或直接在 [issues](https://github.com/yuexiliuli/Vuick/issues) 讨论），或直接修正本 README。

## 📄 许可

GPL-3.0-or-later（见 `LICENSE-GPL`）；第三方组件合规说明见 [许可证与合规](docs/licensing.md) 与发行包内 `THIRD_PARTY_NOTICES.md`。
