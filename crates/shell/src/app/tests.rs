//! 单元测试（仅测试编译）。
// include! 拼接各主题测试文件；测试路径/计数与拆分前一致。
// 库内保留高外提域的宿主侧测试（tabs / panes / sidebar / preview / 文件 / 搜索族）；
// 其余低外提域已迁出为独立 integration target（crates/shell/tests/）——见 tests/ 对应文件。
// setup.rs 仍被本模块 include（余下域共用夹具）；tests/common/mod.rs 是与 setup.rs 同源的
// integration 版夹具。
include!("tests/setup.rs");
include!("tests/tabs_actions.rs");
include!("tests/tabs_context.rs");
include!("tests/sidebar.rs");
// 关窗确认测试依赖 `on_window_should_close` 钩子（init.rs `#[cfg(windows)]` 注册）；非
// windows 测试构建无钩子 → `simulate_close` 恒 false，用例必红，故整文件随钩子平台门控。
#[cfg(windows)]
include!("tests/close_window.rs");
include!("tests/linux_title_bar.rs");
include!("tests/preview.rs");
include!("tests/scroll_sync.rs");
include!("tests/tab_bar.rs");
include!("tests/file_open.rs");
include!("tests/notifications.rs");
include!("tests/file_tree.rs");
include!("tests/panes.rs");
include!("tests/about.rs");
include!("tests/theme_hot.rs");
include!("tests/theme_settings_ui.rs");
include!("tests/batch2a.rs");
include!("tests/batch2a2.rs");
include!("tests/batch4d2.rs");
include!("tests/batch4s.rs");
include!("tests/window_lifecycle.rs");
