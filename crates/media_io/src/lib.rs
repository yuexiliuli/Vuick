//! 媒体共享 IO crate（供 video / music 消费方迁移复用）：
//!
//! - [`bridge`]：`media_ffmpeg.dll` FFI 桥——运行时 libloading 加载，**全符号表 = 视频全集**
//!   （视频消费全集、音乐只取音频子集，桥层不特判消费方）；共享类型
//!   [`bridge::AudioParams`] / [`bridge::ParamFFI`] 亦放此处。
//! - [`audio_sink`]：CPAL 音频输出 sink——环形缓冲 + 播放位置 + 音量 + 健康计数
//!   （含 `dropped_samples` 的统一 5 元 stats）；`err` 标签可作构造参数（"[music]" / "[video]"）。
//!
//! 本批只沉淀共享组件，**不迁任何消费方**（video / music 迁移为下一批）。
//! 纪律对齐工作区：注释中文；unsafe 只存在于桥层（符号加载/transmute，逐字照抄原实现）。

pub mod audio_sink;
pub mod bridge;

#[cfg(target_os = "macos")]
pub mod mac_shim {
    //! macOS 链接 shim：给 cpal 0.18.2 CoreAudio loopback 引用提供符号桩。
    //!
    //! 背景：cpal macOS host 无条件编译 `mod loopback`，其
    //! `LoopbackDevice::drop` 引用 objc2_core_audio 的
    //! `AudioHardwareCreateProcessTap` / `AudioHardwareDestroyProcessTap`
    //! （CoreAudio Process Tap，macOS 12+ 才引入）。本机供给 = Apple CLT
    //! 的 MacOSX10.15.sdk：CoreAudio.framework 无这两个符号 -> `vuick` 最终
    //! 链接报 `Undefined symbols: _AudioHardwareDestroyProcessTap`。
    //!
    //! 本应用不使用 loopback 录音设备（AudioTap），两桩运行期不可达，仅满足
    //! 链接器。若未来升级 SDK（>= macOS 12）可删除本模块改回常规构建。
    //!
    //! **fail-closed（2026-12-15 加固）**：两桩当前不可达，但均为进程级 `no_mangle`
    //! 导出、与真 CoreAudio Process Tap 同名（SDK>=12 主机上会遮蔽 framework 真符号）。
    //! 一旦被任何 dlsym/进程内消费方误用，必须**显式失败**而非谎报成功：Create 先写
    //! `*_out_tap_id=0`（防调用方在错误返回后仍 `assume_init` 读未初始化内存），两桩
    //! 均返回 `kAudioHardwareUnsupportedOperationError`（'!opr' = 0x216F7072），
    //! 让调用方收到明确错误而非拿到一个“真存在但不工作”的虚设备。

    /// 返回 kAudioHardwareUnsupportedOperationError（'!opr'）；运行期不可达，fail-closed。
    #[unsafe(no_mangle)]
    pub unsafe extern "C-unwind" fn AudioHardwareDestroyProcessTap(_in_tap_id: u32) -> i32 {
        0x216F_7072
    }

    /// 返回 kAudioHardwareUnsupportedOperationError（'!opr'）；先写 0 到 *_out_tap_id，
    /// 运行期不可达，fail-closed。
    #[unsafe(no_mangle)]
    pub unsafe extern "C-unwind" fn AudioHardwareCreateProcessTap(
        _in_description: Option<*const core::ffi::c_void>,
        out_tap_id: *mut u32,
    ) -> i32 {
        if !out_tap_id.is_null() {
            unsafe { *out_tap_id = 0 };
        }
        0x216F_7072
    }
}
