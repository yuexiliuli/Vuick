//! 自研的文本/代码编辑器组件（首版，原 `src/editor/`）。
//!
//! 这是**独立于 gpui-component `Editor`** 的自有实现：从缓冲、选区、光标移动、
//! 撤销/重做、语法高亮到视图渲染全部自持，可作为预览/编辑区的可替换组件。
//!
//! # 结构（2026-11 拆分为两 crate）
//!
//! - **`editor_core`（核心模型层）**：buffer/selection/undo/movement/rope_ext/
//!   highlight/fold/markdown/find/goto——纯状态与纯函数，零视图依赖；
//! - **本 crate（视图层）**：`view/`（render/document/layout/rows/interaction/
//!   editing/input/find_goto）+ `CodeEditor`/`EditorEvent`/`merge_highlights` 等。
//!   本 crate **全量重导出 `editor_core`**，既有 `editor::buffer::X` /
//!   `editor::movement::X` 等路径继续成立，消费者（shell / markdown-wysiwyg / ui）
//!   零代码改动。
//!
//! # 设计来源（调研吸收）
//!
//! - **zed `editor`/`text` crates**（本地 `.../zed-*/399258f/crates`）：
//!   - 只读快照 + 一次性查询模型：交互查询尽量只读、一步到位；
//!   - 坐标分层：字节偏移 ↔（行, 字符列）双射；选区存 `anchor/head`；
//!   - `SelectionGoal`（首选列）：上下移动在不等长行下保持目标列
//!     （[`selection::Selection::preferred_column`]）；
//!   - 事务 = 编辑单元，撤销/重做连选区一起恢复（[`undo`]）。
//! - **VSCode/Monaco**（[Text Buffer Reimplementation](https://code.visualstudio.com/blogs/2018/03/23/text-buffer-reimplementation)）：
//!   - 不建逐行对象：`ropey::Rope` 一棵树承载全文 + O(log n) 行号查询
//!     （[`buffer::Buffer`]），内存正比于文档；
//!   - 编辑记「操作」而非快照：撤销/重做成本 O(k)（[`buffer::Edit`]）；
//!   - 统一行高 + 只渲染可见行（gpui `ListState` 行级虚拟化）。
//! - **gpui-component `input`**（本地 `.../gpui-component-*/a8d1d26/crates/base/src/input`）：
//!   - 单一编辑入口 `insert_edit`（一切修改汇聚，撤销分组统一）；
//!   - 无定时器确定性事务合并：连续打字邻接合并 / 退格首尾相接 / 原子编辑永不合并
//!     （[`undo::UndoManager`]）；
//!   - 窗口式高亮：解析限定「可见窗口 + 回看行」，缓存 `(版本, 行窗口)`
//!     （[`highlight::Highlighter`]）；
//!   - IME/文本输入经 `EntityInputHandler`（`EditorElement::paint` →
//!     `window.handle_input`），与组件库同款挂钩。
//!
//! # 里程碑/取舍（首版）
//!
//! - 无行内软换行（display 行 ≡ buffer 行）；光标列按等宽字符近似命中；
//! - 单选区（模型已支持扩展）；IME 组合各步为独立撤销单元；
//! - 行数变更用 `ListState::splice` 增量对齐（大文档避免整树重建）；
//!   打开/整篇替换/撤销重做仍是单次 O(n)（API 所限）。

// ---------------------------------------------------------------------------
// 核心模型层全量重导出（`editor_core` 为拆出 crate；glob 带出全部 pub 模块与根级类型，
// 显式 `pub use` 保目录路径语义，既有 `editor::buffer::*` / `editor::movement::*` 等
// 消费者路径零改动即可继续解析）。
// ---------------------------------------------------------------------------
pub use editor_core::*;
#[allow(unused_imports)]
pub use editor_core::{
    buffer, find, fold, goto, highlight, line_stats, markdown, movement, rope_ext, selection, undo,
};

mod view;

// 编辑器滚动诊断（`VUICK_RP_DIAG=1` 开启追查「编辑区被拉回顶端」来源；默认关）。
mod diag;

#[cfg(test)]
mod tests;

#[allow(unused_imports)]
pub use editor_core::{Buffer, Edit, Selection, EditIntent, Transaction, UndoManager};
#[allow(unused_imports)]
pub use view::{CodeEditor, EditorEvent};
#[allow(unused_imports)]
pub(crate) use view::{rebuild_redo_rope, rebuild_undo_rope};

#[allow(unused_imports)]
pub(crate) use view::merge_highlights;

// ---------------------------------------------------------------------------
// 迁移期 crate-root 短别名（与根包 P1/P2/P3a 同一策略）：
// 让本 crate 内部既有的 `crate::editor::`（自引用）/ `config::` /
// `crate::actions::` / `crate::prof::` / `crate::util::` / `ime::` /
// `ui::` 旧路径在拆 crate 后零改动即可解析。
// ---------------------------------------------------------------------------
/// 迁移期别名：自引用。本 crate 根 = 原 bin 里 `editor` 模块，`crate::editor::X` → `crate::X`。
use crate as editor;
/// 迁移期别名：`crate::actions::` → `base::actions`（动作类型已下沉 base）。
use base::actions;
/// 迁移期别名：`crate::prof::` → `base::prof`。
use base::prof;
/// 迁移期别名：`crate::util::` → `base::util`。
use base::util;

/// 测试键位助手：`editor` 独立 crate 后其测试不能再调根包
/// `crate::actions::bind_local_keymaps`（该组合含 markdown 部分且定义在根包），
/// 本转向 `base::bind_input_keys`（Input 键上下文）+ `ui::root::bind_keys`
/// （Root 键上下文），即原组合去掉 markdown 后的片段，等价原 Input+Root 两套键上下文。
#[cfg(test)]
pub mod test_support;
