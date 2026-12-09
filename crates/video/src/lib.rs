//! 视频查看器模块（src/video/ 独立文件夹）。
//!
//! 打开 / 拖入视频（mp4/mkv/webm/mov…）时以全屏阅读器展示 —— 与 [`::image_viewer`]
//! 同款「自包含阅读器」姿势：实体自持状态、后台解码线程、主线程包 `RenderImage` 上屏。
//!
//! 分步路线（守每步 clippy 零新增纪律）：
//! - **M0/M1**（已落地）：`decode` 核心（`VideoReader`：open/seek/逐帧 BGRA）+
//!   `VideoViewer` 首帧静态阅读 + 扩展名路由；
//! - **M2**（当前）：播放循环（帧钟 + 上屏 + play/pause/seek）+ 同文件夹切换；
//! - **M3**：缩放/适配 + 音频 + 性能定标（decode-to-display、缓存预算），对齐 image_viewer V2。
//!
//! 上屏方式与 [`crate::pdf::render_image_from_bgra`] 同构：解码帧转 BGRA → `RenderImage`。
//!
//! 模块结构：
//! - [`decode`]：`VideoReader` —— 可 seek 的持久解码器（open/params/seek/next_frame_bgra）
//! - [`viewer`]：`VideoViewer` 视图（后台解码线程 + 帧钟播放 + 控制 + 同文件夹切换）

mod decode;
// 双设备 GPU 直通（D3D11/Dxgi）仅 Windows：Windows 走真实现 src/hw.rs（#![cfg(windows)]），
// 非 Windows 走 src/hw_linux.rs 软解回退桩（create_worker_d3d11_device → None，生产 worker
// auto 模式回落 SAFE BGRA 硬解/软解，见 worker open_reader_for_mode 的 fallback）。模块级
// 门控保证 Linux 构建图不编译 windows/windows-future（Phase 1 Linux 编译解锁）。
#[cfg(windows)]
mod hw;
#[cfg(not(windows))]
#[path = "hw_linux.rs"]
mod hw;
mod subtitle;
mod viewer;

pub use subtitle::{SubtitleEntry, SubtitleStyle};
pub use viewer::VideoViewer;

// 拆 workspace 后 video 独立为 crate：`crate::video::` / `ui::` 短路径改为
// 指向本 crate 根或 ui；viewer 内原 `crate::viewer::folder/pan_zoom` 自引用
// 已改直书 `viewer::`（本 crate 有本地 `mod viewer`，不能用别名遮蔽）。
use crate as video;

/// 可识别的视频扩展名（小写；按文件头之外的扩展名路由，最终能否解出由 ffmpeg 决定）。
/// 供 `EditorApp::is_video_path`（打开路由）与后续「同文件夹扫描」共用。
pub const VIDEO_EXTENSIONS: &[&str] = &[
    "mp4", "mkv", "webm", "mov", "avi", "ts", "m4v", "wmv", "flv", "3gp",
];

/// 某路径是否可识别的视频文件（按扩展名判断）。
pub fn is_video_extension(p: &std::path::Path) -> bool {
    p.extension()
        .and_then(|e| e.to_str())
        .map(|e| VIDEO_EXTENSIONS.iter().any(|x| e.eq_ignore_ascii_case(x)))
        .unwrap_or(false)
}

/// MPEG-2 传输流（TS）包同步字节、包长（`.ts` 有「TypeScript 源码」与「MPEG-TS 视频」
/// 重名，扩展名无法区分，靠内容嗅探兜底——见 [`is_mpeg_ts_stream`]）。
const MPEG_TS_SYNC_BYTE: u8 = 0x47;
const MPEG_TS_PACKET_188: usize = 188;
/// 附加 RS FEC 的 DVB 变体包长（兜底判定第二路）。
const MPEG_TS_PACKET_204: usize = 204;
/// 嗅探读取上限：5×188 ≈ 940B，覆盖 188 包 4 个断言点与 204 包 4 个断言点（613B）。
const MPEG_TS_SNIFF_MAX: usize = 940;

/// 是否 `.ts` 扩展名（大小写不敏感；`foo.d.ts` 的 `extension()` 亦为 "ts"）。
fn is_ts_extension(p: &std::path::Path) -> bool {
    p.extension()
        .and_then(|e| e.to_str())
        .map(|e| e.eq_ignore_ascii_case("ts"))
        .unwrap_or(false)
}

/// 内容嗅探：读文件头判定是否真实 MPEG-TS 视频流。标准 188 字节包对齐（偏移
/// 0/188/376/564）同步字节 `0x47` 齐 ≥3 个 → 真；不足再追加 204 字节包（DVB 附加 RS FEC）
/// 对齐（偏移 0/204/408/612）同判。文件不存在 / 读取失败 → false（`.ts` 默认按代码打开）。
pub fn is_mpeg_ts_stream(p: &std::path::Path) -> bool {
    use std::io::Read;
    let Ok(mut f) = std::fs::File::open(p) else {
        return false;
    };
    let mut buf = [0u8; MPEG_TS_SNIFF_MAX];
    let mut filled = 0usize;
    while filled < MPEG_TS_SNIFF_MAX {
        match f.read(&mut buf[filled..]) {
            Ok(0) | Err(_) => break,
            Ok(n) => filled += n,
        }
    }
    let bytes = &buf[..filled];
    for stride in [MPEG_TS_PACKET_188, MPEG_TS_PACKET_204] {
        let syncs = [0usize, stride, 2 * stride, 3 * stride]
            .iter()
            .filter(|&&o| bytes.get(o) == Some(&MPEG_TS_SYNC_BYTE))
            .count();
        if syncs >= 3 {
            return true;
        }
    }
    false
}

/// 打开语义的视频判定（内容感知，单一决策）：`.ts` 扩展名默认按 TypeScript 代码打开、
/// 仅当内容嗅探确为 MPEG-TS 才视为视频；其余视频扩展名保持纯扩展名判定（行为不变）。
/// 供 `open_file` 全部入口（媒体重定向 `is_media_path` / 就地打开 `is_video_path`）共用，
/// 保证 `.ts` 在两处决策一致。
pub fn is_open_video_path(p: &std::path::Path) -> bool {
    if is_ts_extension(p) {
        return is_mpeg_ts_stream(p);
    }
    is_video_extension(p)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn fixture(name: &str) -> std::path::PathBuf {
        std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR"))
            .join("../../target")
            .join(name)
    }

    /// 按检测标准验证嗅探：真实 MPEG-TS 为真；TypeScript 源码为假；读取失败为假。
    #[test]
    fn is_mpeg_ts_stream_real_ts_vs_code() {
        let ts_video = fixture("ts视频.ts");
        let ts_code = fixture("ts代码.ts");
        if !ts_video.exists() || !ts_code.exists() {
            eprintln!("SKIP: missing target/ts视频.ts / ts代码.ts");
            return;
        }
        assert!(is_mpeg_ts_stream(&ts_video), "真实 MPEG-TS 同步字节齐 → 真");
        assert!(!is_mpeg_ts_stream(&ts_code), "TypeScript 源码头非 0x47 → 假");
        assert!(
            !is_mpeg_ts_stream(&std::path::Path::new("不存在的文件.noext")),
            "读取失败 → 假"
        );
    }

    /// 204 字节包（DVB 附加 RS FEC）兜底：前 4 个 204 包对齐同步仍判真。
    #[test]
    fn is_mpeg_ts_stream_204_byte_packet_fallback() {
        let mut bytes = vec![0u8; 204 * 4];
        for off in [0usize, 204, 408, 612] {
            bytes[off] = 0x47;
        }
        let dir = std::env::temp_dir();
        let path = dir.join(format!("ts204_fallback_{}.ts", std::process::id()));
        std::fs::write(&path, &bytes).unwrap();
        assert!(is_mpeg_ts_stream(&path), "204 包对齐同步 → 真");
        let _ = std::fs::remove_file(&path);
    }

    /// 打开语义：`.ts` 内容感知；其余扩展名纯扩展名判定（无 IO）。
    #[test]
    fn is_open_video_path_ts_content_aware() {
        let ts_video = fixture("ts视频.ts");
        let ts_code = fixture("ts代码.ts");
        if !ts_video.exists() || !ts_code.exists() {
            eprintln!("SKIP: missing target/ts视频.ts / ts代码.ts");
            return;
        }
        assert!(is_open_video_path(&ts_video), "真实 MPEG-TS .ts → 视频");
        assert!(!is_open_video_path(&ts_code), "TypeScript 源码 .ts → 非视频");
        assert!(is_open_video_path(&std::path::Path::new("x.mp4")), "其余视频扩展名不变");
        assert!(!is_open_video_path(&std::path::Path::new("x.tsx")), ".tsx 不受影响");
        assert!(
            !is_open_video_path(&std::path::Path::new("x.d.ts")),
            "缺失 .d.ts 嗅探为假（非视频）"
        );
    }
}
