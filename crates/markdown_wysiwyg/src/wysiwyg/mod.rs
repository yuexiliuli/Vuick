// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright (C) 2026 Vuick contributors
//
// This program is free software: you can redistribute it and/or modify
// it under the terms of the GNU General Public License as published by
// the Free Software Foundation, either version 3 of the License, or
// (at your option) any later version.
//
// This program is distributed in the hope that it will be useful,
// but WITHOUT ANY WARRANTY; without even the implied warranty of
// MERCHANTABILITY or FITNESS FOR A PARTICULAR PURPOSE. See the
// GNU General Public License for more details.
//
// You should have received a copy of the GNU General Public License
// along with this program. If not, see <https://www.gnu.org/licenses/>.

//! `wysiwyg` 门面：WYSIWYG 编辑器宿主模块树的**装配与 re-export 面**。
//!
//! `WyEditor` 结构体 + 编辑/宿主语义 impl 已迁 `wysiwyg/editors/` 子树（hub），本文件
//! 只保留模块装配与全部既有 re-export——消费方 `markdown_wysiwyg::X` /
//! `crate::…::wysiwyg::X` 路径（`WyEditor`/`WyEvent`/`WyInstallState`/`bind_keys`/
//! `CONTEXT`/动作结构体，经下方 `pub use editors::*` 兜底）原样不变；渲染管线 sibling
//!（`element`/`frame`/`shape`/`cache_host`/`code_parse`/`warm`/`types`）原地不动，
//! 与引擎 `markdown_wysiwyg_engine` 交互路径不变。

/// `cache`（引擎渲染面）已迁 `markdown_wysiwyg_engine::cache`：此处**别名 re-export**
/// 保持 `wysiwyg::cache::X` 既有路径原样；宿主自留的 `MathSlotCache`/`CodeParseCache`
/// （依赖 `MathSlot`/`CodeParseKey`）迁入下方 `cache_host`，经 `wysiwyg::` 重导出。
pub(crate) use markdown_wysiwyg_engine::cache;
mod cache_host;
mod code_parse;
/// `prewarm`（跨帧预热状态 `Prewarm`/`PrewarmSig`）已迁 `markdown_wysiwyg_engine::prewarm`：
/// 别名 re-export 保持 `wysiwyg::prewarm::{Prewarm, PrewarmSig}` 原路径
/// （`frame/prewarm_band`、`settle_giant_blocks` 消费）。
pub(crate) use markdown_wysiwyg_engine::prewarm;
/// 三段横向滚动条（代码块 / 表格 / 数学卡）的统一 kind —— P3 / Slice C：枚举上移引擎
/// `markdown_wysiwyg_engine::model`（连同 `HScrollState` 状态桶收敛），本文件 re-export
/// 供 `editors/view.rs`/`editors/mouse.rs` 经 `super::*` 使用。
pub(crate) use markdown_wysiwyg_engine::model::HScrollKind;
/// `theme` 已随「元素引擎纯类型核心」拆为独立 crate `markdown_wysiwyg_engine`
/// （`git mv` 迁出 `wysiwyg/theme.rs`）：此处以内联 shim 模块**重导出**引擎 `theme::*`，
/// 下方 `self::theme::WyTheme` / `self::theme::{CaretVis, caret_vis, math_color,
/// set_caret_vis}` 等既有重导出路径原样不变；`impl From<&WyTheme> for MmTheme`
/// 已随 `WyTheme` 迁入引擎 `theme.rs`（引擎依赖 mermaid，宿主侧删除）。
mod theme {
    pub use markdown_wysiwyg_engine::theme::*;
}
mod types;
mod warm;

mod element;
/// `frame`：分带帧构建（`wysiwyg` 元素层核心管线）。原 `pub(crate) mod frame` 转 pub，
/// 供 shell/app 跨 crate 消费（`markdown::wysiwyg::frame::build_prebuild_pass1`）。
pub mod frame;
pub(crate) mod shape;

/// WYSIWYG 编辑器**宿主 hub**（`WyEditor` 结构体 + 编辑/宿主语义 impl 文件）。
mod editors;
/// 门面兜底重导出：`editors` 的 pub 项（`WyEditor`/`WyEvent`/`WyInstallState`/
/// `bind_keys`/`CONTEXT`/`MATH_EDIT_CONTEXT`/动作结构体等）扁平搬上 `wysiwyg::`，
/// 外部/兄弟对 `wysiwyg::…` 的引用不变。
pub use editors::*;

// 子模块扁平重导出：`element::*` 把布局类型 + geom/math/shape 的 pub(crate) 项一并带进
// mod.rs 命名空间，frame/shape/math 以 `use super::*` 共享（对应 `element::*` 路径原样保留）。
// frame 不整块重导出（其内部 `warm_emoji_rasterizer` 与根级同名函数冲突），由 element.rs
// 经 `use super::frame::{…}` 精确暴露。
pub(crate) use element::*;
// 显式 pub 重导出（遮蔽 element::* 全局的同名 pub(crate) 项）：`build_frame` / `NoteMarkerHit`
// 供 shell/app 测试跨 crate 消费。
pub use self::frame::build_frame;
pub use self::element::NoteMarkerHit;

// —— M2.1 拆出的子模块项按原可见性扁平重导出（外部/兄弟对 `wysiwyg::…` 的引用不变）——
pub use self::theme::WyTheme;
pub(crate) use self::cache::{zoom_band_for_top};
/// `NOTDEF_RETRY_ATTEMPTS` / `height_epoch` 仅供宿主测试消费
/// （`element/tests/{notdef,prebuild_pass1}.rs`）→ `#[cfg(test)]` 门控，规避生产 lib
/// 构建的 unused import 告警；`notdef_debug` 全仓无消费，随本次清告警一并删除。
#[cfg(test)]
pub(crate) use self::cache::{NOTDEF_RETRY_ATTEMPTS, height_epoch};
pub(crate) use self::cache_host::{CodeParseCache, MathSlotCache};
pub(crate) use self::code_parse::{CodeParseKey, CodeParseLookup, CodeParseState};
pub(crate) use self::prewarm::Prewarm;
pub(crate) use self::theme::{CaretVis, caret_vis, math_color, set_caret_vis};
/// 跨 crate 面（shell/app 预览目录/后台装载装配）：`TocEntries` 目录条目、`WyOpenResult` 后台装载结果。
pub use self::types::{TocDiag, TocEntries, WyOpenResult};
/// 图片编辑卡目标（`open_image_edit` 入参）：宿主 shell 测试端到端打开卡片用。
pub use self::types::ImageEditTarget;
pub(crate) use self::types::{
    BlockLayoutRef, BlockMathPin, BlockRegion, EditKind, ImageEditPopup, ImageResizeDrag,
    ImageSrcBlocks, InlineImageRef, MathEditDrag, MathEditPopup, PrebuildPass1, StickyIndex,
    TocCacheEntry, UNDO_LIMIT, UndoUnit, WyDerived, is_plain_region_line, region_line_sig,
};
pub(crate) use self::warm::{warm_emoji_is_done, warm_emoji_rasterizer};

// —— 跨 crate 面收口（shell/app 测试经 `wysiwyg::build_frame` 遍历 `Frame` 内部）——
// `element` 是私有模块，必须把 `Frame` 可达的几何/数据结构在 `wysiwyg::` 层 pub 重导出，
// 才能让 `build_frame` 的返回值跨 crate 可遍历（E0446 要求字段类型 ≥ 容器可见性）。
pub use self::element::{
    BlockCard, BlockLayout, Frame, InlineImageHit, NoteMarker, RowExtra, RowGutter, RowLink,
    ShapedImage, ShapedRow, ShapedTable, StickyRow, TableCellLayout, TableCellsLayout,
    TableRowCellsLayout,
};
/// 数学渲染子系统（自 `wysiwyg/math` + `math_typeset` 拆为独立 crate `markdown_wysiwyg_math`）：
/// `InlineMathText` 是 `Frame`（pub）携带的字段类型，保持 pub 重导出；其余原
/// `wysiwyg::math::*` 项（`MathSlot`/`inline_math_key`/`splice_math_text`/
/// `display_to_source`/`math_to_*`/`inline_math_fit*` 等）经 `element::*`
///（`element/mod.rs` 的 `pub(crate) use markdown_wysiwyg_math::*`）→ 本文件的
/// `pub(crate) use element::*` glob 链在 `wysiwyg::` 下可达，`crate::wysiwyg::math::X`
/// 语义不变。
pub use markdown_wysiwyg_math::InlineMathText;
pub use markdown_wysiwyg_mermaid::{MmFlowLayout, MmLayout, MmSeqLayout};

// —— mermaid 调色板解耦：`impl From<&WyTheme> for markdown_wysiwyg_mermaid::MmTheme`（11 字段
// 逐一映射）已随 `WyTheme` 迁入引擎 `markdown_wysiwyg_engine::theme`（`WyTheme` 定义在引擎、
// 满足 orphan 规则）；`mm_layout`/`paint_mermaid_layout` 等入口经 `MmTheme::from(&theme)`
// 取用，宿主路径语义不变，markdown_wysiwyg_mermaid 不反向依赖宿主。
pub use crate::ir::IrKind;
pub use crate::markdown::parse::inline_style::MathAlign;
pub use crate::markdown::parse::recognition::LinkHit;
