## v0.4.0

### macOS（构建-运行-分发全链路）
1. **原生 macOS 后端**：内置 gpui_macos / gpui_apple 后端（objc2 / Metal / Cocoa），并提供对应平台分支与运行时着色器
2. **一键装配脚本**：setup / build-slim-ffmpeg / package / run 四套脚本，覆盖「运行库供给 → FFmpeg 瘦编译 → 打包分发 → 运行」全流程
3. **正确性与安全加固**：mac 硬关 GPU 重着色（防画面空白）、cpal/CoreAudio 链接失败即关闭（fail-closed）、下载资产 SHA-256 校验、脚本 `rm -rf` / profile 边界防护

### Linux（构建-运行-分发 + 自绘标题栏）
1. **Linux 全链路**：pdfium 采用 win32 目标门控、media_ffmpeg 补 Linux 桩导出与 RUNPATH、FFmpeg 动态库统一收进 `bin/ffmpeg` 不再依赖 `LD_LIBRARY_PATH`、gpui_wgpu 补齐 tab 制表位、新增 `package-linux.sh` 与 CI Linux job
2. **自绘标题栏窗口控制**：标题栏拖拽移动、双击最大化/还原、最小化/最大化/关闭三钮（Windows 原生 WM_NCHITTEST 路径不变）
3. **亮色主题高亮适配**：选区 / 同词高亮 / 光标行 / 折叠行配色对齐 VS Code 默认并拉开区分度
4. **构建防无改动重编**：shell build.rs 补齐 rerun-if-changed/env 声明，run.sh 环境持久化到 `~/.bashrc`

### Windows / 跨平台体验
1. **关窗未保存确认**：逐 tab 原生对话框（脏/未命名），任一取消即阻止关窗；Ctrl+W 与点关闭钮走同一确认流
2. **发丝线按 DPI 统一**：接缝分隔线恒为 1 物理像素，选项卡分隔/激活顶线对齐 VS Code
3. **运行库供给入口**：`run.ps1` / `run.sh` 一键下载装配 FFmpeg 瘦包 + pdfium，覆盖 debug / release 双 profile

### 构建 / 分发
1. **Linux 随 tag 自动分发**：GitHub Release 不再只有 Windows——`v*` tag 推送时 Linux 产物一并构建并附入同一 Release（`vuick-linux64-*.zip`），与 Windows 双端齐发
