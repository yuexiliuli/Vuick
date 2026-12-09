#!/usr/bin/env python3
"""重新生成 Windows 应用图标 `app-icon.ico`（GPUI 资源目录，随 gpui.rc 编译进 EXE）。

源   ：`crates/ui/assets/app-icon-228x228.png`（288×288 透明变色龙，与托盘 HICON / 标题栏共用）
输出 ：`vendor/zed/crates/gpui/resources/windows/app-icon.ico`（多样尺寸 16/20/24/32/40/48/64/256，
       由 gpui.rc `1 ICON` 引用 → EXE 文件图标 + 窗口类 hIcon → 任务栏 / Alt+Tab）。

用法：`python generate_app_icon_ico.py`（Pillow）
改图标流程：换 PNG → 跑本脚本 → 触达 gpui.rs 编译（icon 已进 build.rs rerun-if-changed）。
"""
import io
from pathlib import Path
from PIL import Image

REPO = Path(__file__).resolve().parents[3]  # crates/ui/assets → 仓库根
SRC = REPO / "crates" / "ui" / "assets" / "app-icon-228x228.png"
OUT = (
    REPO
    / "vendor"
    / "zed"
    / "crates"
    / "gpui"
    / "resources"
    / "windows"
    / "app-icon.ico"
)
SIZES = [(16, 16), (20, 20), (24, 24), (32, 32), (40, 40), (48, 48), (64, 64), (256, 256)]


def main() -> None:
    img = Image.open(SRC).convert("RGBA")
    buf = io.BytesIO()
    img.save(buf, format="ICO", sizes=SIZES)
    OUT.write_bytes(buf.getvalue())
    print(f"wrote {OUT} ({len(buf.getvalue())} bytes)")


if __name__ == "__main__":
    main()
