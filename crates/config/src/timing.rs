//! 与时间相关的配置常量（去抖、自动隐藏、提示时长）。

/// Markdown 搜索跳转高亮停留时长（ms），随后自动消失。
pub const HIGHLIGHT_MS: u64 = 2200;
/// 注记标记 `[n]` 单击跳转的「单击确认」窗口（ms）：首击后等待该时长，期间未出现
/// 第二击（双击）才执行跳转；双击会取消首击的待跳转——否则双击注记段落（尤其 EPUB
/// 尾部 90 条注记）首击即整页位移、加亮闪烁（P4-2 回归，用户报告双击闪烁/掉行）。
/// 取值权衡：越大防双击越全（系统双击窗默认 ~500ms），但跳转延迟越高。用户反馈
/// 300ms 体感延迟明显（不如未迁移前立即跳转），2026-10-12 缩至 120ms：只拦截快双击，
/// 触摸板/慢动作双击（>120ms）会先跳再撤——明确以速度优先换取保护范围。
pub const NOTE_NAV_CONFIRM_MS: u64 = 120;
/// 通知（`Notification::autohide(true)`）自动消失秒数（通用默认时长）。
pub const NOTIFICATION_AUTOHIDE_SECS: u64 = 5;
/// 打开文件失败通知自动消失秒数（保留旧名兼容既有引用；与通用常量同值）。
pub const OPEN_FAILURE_AUTOHIDE_SECS: u64 = NOTIFICATION_AUTOHIDE_SECS;
/// 选项卡栏横向滚动条自动隐藏（ms，停止滚动后该时长隐藏）。
pub const TAB_HSCROLL_HIDE_MS: u64 = 900;