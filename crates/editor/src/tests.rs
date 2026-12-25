//! 编辑器组件测试： 纯逻辑（buffer/selection/movement/undo/highlight）+ 视图
//! （渲染、输入、撤销、选区、鼠标）。
// Split by theme (M2.4): include! splices text within the tests module, so test paths/count stay identical to before.
include!("tests/logic.rs");
include!("tests/view.rs");
include!("tests/find.rs");
include!("tests/goto.rs");
include!("tests/tab.rs");
include!("tests/focus_caret.rs");
include!("tests/row_layout_cache_probe.rs");
include!("tests/big_doc_freeze_probe.rs");
include!("tests/find_state_probe.rs");
include!("tests/find_replace_probe.rs");
include!("tests/wrap.rs");
include!("tests/long_line_probe.rs");
include!("tests/edit_invalidation.rs");
