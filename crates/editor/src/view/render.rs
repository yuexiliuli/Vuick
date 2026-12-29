//! 渲染层：`Render`/`Focusable`/`EventEmitter` 实现 + 行/gutter/滚动条/输入包装
//! 元素等渲染助手（`render()` 从「行数据窗口 → UI 骨架」的全阶段与行级元素构造）。

// 阴影/描边绘制与排版类型 → 放行
#![allow(clippy::too_many_arguments, clippy::type_complexity)]

use std::cell::{Cell, RefCell};
use std::collections::HashMap;
use std::ops::Range;
use std::rc::Rc;
use std::sync::{Arc, Weak};

use ropey::RopeSlice;

use crate::actions::{
    Backspace, Copy, Cut, Delete, DeleteToNextWordEnd, DeleteToPreviousWordStart, IndentInline,
    MoveDown, MoveEnd, MoveHome, MoveLeft, MovePageDown, MovePageUp, MoveRight, MoveToEnd,
    MoveToNextWord, MoveToPreviousWord, MoveToStart, MoveUp, OutdentInline, Paste, Redo, SelectAll,
    SelectToEnd, SelectToEndOfLine, SelectToNextWordEnd, SelectToPreviousWordStart, SelectToStart,
    SelectToStartOfLine, Undo,
};
use crate::editor::fold::{BracketChar, BracketPairLite};
use gpui::{
    Anchor, AnimationExt, AnyElement, App, Bounds, Context, DispatchPhase, Edges, Element,
    ElementId, ElementInputHandler, Entity, EventEmitter, FocusHandle, Focusable, GlobalElementId,
    HighlightStyle, Hsla, InteractiveElement, IntoElement, LayoutId, ListState, MouseButton,
    MouseDownEvent, MouseMoveEvent, MouseUpEvent, ParentElement, Pixels, Point, Render,
    ScrollDelta, ScrollWheelEvent,
    SharedString, StatefulInteractiveElement, Styled, StyledText, Window, anchored, canvas,
    deferred, div, list, point, prelude::FluentBuilder as _, px, size,
};
use ui::scrollbar::{Scrollbar, ScrollbarHandle, ScrollbarMarker, ScrollbarMode};

use super::editing::{ActiveGuideInfo, bracket_guide_color};
use super::{
    CARET_WIDTH_PX, CodeEditor, EditorEvent, FIND_TIP_GAP_PX, FOLD_ARROW_SLOT_PX, FindBtn,
    FindToggle, GUTTER_LEFT_PAD_PX, GUTTER_RIGHT_PAD_PX, MIN_VISIBLE_ROWS, RowData, RowView,
};
use config::layout::{
    BRACKET_GUIDE_ACTIVE_WIDTH, BRACKET_GUIDE_WIDTH, BRACKET_GUIDES_MODE, BracketGuidesMode,
    EDITOR_RULER_COLUMNS,
};

// -------------------------------------------------------------------------
// find 卡片几何 / 响应式布局（纯函数，渲染与单测共用）
// -------------------------------------------------------------------------

/// 卡片目标宽度（VSCode 风格 ~419px）；可用宽不足时按 92% 与右锚让位 clamp。
pub(crate) const FIND_CARD_WIDTH: f32 = 419.0;
/// 卡片距编辑区顶 / 左让位边距（px）；右锚让位 = 滚动条宽 + 该边距。
pub(crate) const FIND_CARD_EDGE_MARGIN: f32 = 8.0;
/// 卡片宽度不超过编辑区可用宽的 92%（窄窗 clamp）。
pub(crate) const FIND_CARD_WIDTH_RATIO: f32 = 0.92;
/// 响应式阈值（按卡片实际宽度）：<334 隐藏 count；<257 隐藏 prev/next；<310 隐藏替换动作。
pub(crate) const FIND_CARD_COUNT_MIN_W: f32 = 334.0;
pub(crate) const FIND_CARD_NAV_MIN_W: f32 = 257.0;
pub(crate) const FIND_CARD_ACTIONS_MIN_W: f32 = 310.0;
/// 卡片内边距 / 行边距 / 行间距（与 VSCode 两行卡对齐）。
pub(crate) const FIND_CARD_PAD_L: f32 = 9.0;
pub(crate) const FIND_CARD_PAD_R: f32 = 4.0;
// 实测证据：gpui 显式宽走 border-box、高度 auto 时 `border_1` 另加 2px；上下内边距按
// 「设计视觉 3/4px − 1px border」取 2/3，使实际折叠高=33、展开高=62（与 VSCode 对齐）。
pub(crate) const FIND_CARD_PAD_T: f32 = 2.0;
pub(crate) const FIND_CARD_PAD_B: f32 = 3.0;
/// 卡片边框宽（外高补偿用；行/绝对定位内缩 1px 计入几何测试）。
pub(crate) const FIND_CARD_BORDER: f32 = 1.0;
pub(crate) const FIND_ROW_MARGIN_L: f32 = 17.0;
pub(crate) const FIND_ROW_MARGIN_R: f32 = 25.0;
pub(crate) const FIND_ROW_GAP: f32 = 3.0;
/// 输入 wrapper 外高（24px Input Regular + 上下 1px 边框）与 Input 自身高（Regular 24）。
pub(crate) const FIND_INPUT_H: f32 = 26.0;
pub(crate) const FIND_INPUT_INNER_H: f32 = 24.0;
/// 计数固定宽（居中）、图标按钮 22×22 / 图标 16、折叠箭头槽 18、替换文本按钮宽。
pub(crate) const FIND_COUNT_W: f32 = 69.0;
pub(crate) const FIND_ICON_BTN: f32 = 22.0;
pub(crate) const FIND_ICON_SIZE: f32 = 16.0;
pub(crate) const FIND_TOGGLE_ARROW_W: f32 = 18.0;
pub(crate) const FIND_REPLACE_BTN_W: f32 = 46.0;
pub(crate) const FIND_REPLACE_ALL_W: f32 = 70.0;
/// 折叠 / 展开卡片预期高度（几何断言基准；tip 现锚按钮盒上方，不再用卡高定位）。
pub(crate) const FIND_CARD_COLLAPSED_H: f32 =
    FIND_CARD_BORDER + FIND_CARD_PAD_T + FIND_INPUT_H + FIND_CARD_PAD_B + FIND_CARD_BORDER;
pub(crate) const FIND_CARD_EXPANDED_H: f32 = FIND_CARD_BORDER
    + FIND_CARD_PAD_T
    + FIND_INPUT_H
    + FIND_ROW_GAP
    + FIND_INPUT_H
    + FIND_CARD_PAD_B
    + FIND_CARD_BORDER;

/// 把 find 卡片悬停目标按钮自身的窗口坐标盒写入 `cell`（prepaint 期 canvas 回调）：
/// `absolute().inset_0()` 脱离布局流、铺满按钮盒（对齐音乐 `theme::bounds_canvas` 姿势）。
/// 纯记录、无 hitbox/事件监听，不改按钮命中与 hover 结构。
fn find_bounds_canvas(cell: Rc<Cell<Bounds<Pixels>>>) -> AnyElement {
    canvas(move |b, _w, _app| cell.set(b), |_, _, _, _| {})
        .absolute()
        .inset_0()
        .into_any_element()
}

/// find 卡片响应式布局结果（纯计算，无 gpui 布局依赖）。
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct FindCardLayout {
    pub card_w: f32,
    pub row_w: f32,
    pub input_w: f32,
    pub show_count: bool,
    pub show_nav: bool,
    pub show_replace_actions: bool,
    pub collapsed_h: f32,
    pub expanded_h: f32,
}

/// 按编辑区可用宽计算 find 卡片尺寸/显隐（头尾同宽输入框：两行 input wrapper 固定同宽
/// 同 x，剩余空间由行尾留白吸收，绝不溢出/重叠）。
pub(crate) fn find_card_layout(avail_w: f32) -> FindCardLayout {
    let right_offset = ui::scrollbar::scrollbar_width().as_f32() + FIND_CARD_EDGE_MARGIN;
    let max_card = (avail_w - right_offset - FIND_CARD_EDGE_MARGIN).max(0.0);
    let card_w = FIND_CARD_WIDTH
        .min(avail_w.max(0.0) * FIND_CARD_WIDTH_RATIO)
        .min(max_card);
    let row_w = (card_w
        - 2.0 * FIND_CARD_BORDER
        - FIND_CARD_PAD_L
        - FIND_CARD_PAD_R
        - FIND_ROW_MARGIN_L
        - FIND_ROW_MARGIN_R)
        .max(0.0);
    let show_count = card_w >= FIND_CARD_COUNT_MIN_W;
    let show_nav = card_w >= FIND_CARD_NAV_MIN_W;
    let show_replace_actions = card_w >= FIND_CARD_ACTIONS_MIN_W;
    // 行右固定项总宽（含与输入之间的 gap）：行1 = [count? prev? next?]，行2 = [替换 全部替换?]。
    let row1_right = if show_nav {
        if show_count {
            FIND_ROW_GAP
                + FIND_COUNT_W
                + FIND_ROW_GAP
                + FIND_ICON_BTN
                + FIND_ROW_GAP
                + FIND_ICON_BTN
        } else {
            FIND_ROW_GAP + FIND_ICON_BTN + FIND_ROW_GAP + FIND_ICON_BTN
        }
    } else {
        0.0
    };
    let row2_right = if show_replace_actions {
        FIND_ROW_GAP + FIND_REPLACE_BTN_W + FIND_ROW_GAP + FIND_REPLACE_ALL_W
    } else {
        0.0
    };
    // 两行输入同宽同 x = 行宽 − max(两行右侧固定宽)；较短行的剩余空间自然留在行尾。
    let input_w = (row_w - row1_right.max(row2_right)).max(0.0);
    FindCardLayout {
        card_w,
        row_w,
        input_w,
        show_count,
        show_nav,
        show_replace_actions,
        collapsed_h: FIND_CARD_COLLAPSED_H,
        expanded_h: FIND_CARD_EXPANDED_H,
    }
}

// -------------------------------------------------------------------------
// Render / Focusable / 事件
// -------------------------------------------------------------------------

impl Focusable for CodeEditor {
    fn focus_handle(&self, _cx: &App) -> FocusHandle {
        self.focus_handle.clone()
    }
}

impl EventEmitter<EditorEvent> for CodeEditor {}

impl Render for CodeEditor {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        // WY_TRACE breakdown：编辑器 render 整段（含 sync/行构建/各叠层构造/元素树）。
        let _t_render = crate::prof::begin_gated();
        let entity = cx.entity();
        let _t_sync = crate::prof::begin_gated();
        // A1 WordWrap：在渲染期任何段表变更（度量重置/断行宽同步/收敛/可见窗物化）
        // 之前捕获滚顶锚（可视行+行内段序号+段内偏移比），变更后按新段表恢复，
        // 避免前缀段数变化把视口顶逻辑行带偏。
        let pre_anchor = self.capture_scroll_anchor();
        let avail_w = self.sync_render_state(window, cx);
        // A1 WordWrap：渲染期断行宽 = 文本区可视宽（harea），变化 → 段表/断行缓存
        // 失效（下一帧按新宽逐行重算可见段，D8a）。
        if self.wrap {
            self.sync_wrap_width(avail_w);
        }
        // A1 WordWrap：首帧前暂存的滚动目标逻辑行在断行宽/段表就绪后**同一帧**落地
        // （wrap 段换算；scroll_to_px 同步 apply_desired_to_window）。落地优先于旧锚。
        if !self.flush_pending_scroll_line() {
            self.restore_scroll_anchor(pre_anchor);
        }
        // P4/D8：断行宽就绪后，段表「后台摊平分批收敛」（每帧预算行 shape 校正至精确、
        // 下帧续；wrap=false/已收敛/度量未就绪零开销早退）——在 build_rows/拖选落地
        // 之前跑，本帧窗口映射即读到最新段表。收敛改变前缀段数前后用锚保持视口顶。
        let converge_anchor = self.capture_scroll_anchor();
        self.converge_wrap_segments(window);
        self.restore_scroll_anchor(converge_anchor);

        // 拖选帧级合并（B2）：`on_mouse_move` 只记最新拖点，这里每帧开头统一落地
        // 一次选区/滚动（在行窗口构建**之前** → 当帧即渲染新选区）。详见
        // `flush_pending_drag` 注释。
        self.flush_pending_drag(window, cx);
        crate::prof::end_gated("ed.sync", _t_sync);

        // 行级数据窗口（可见 + 过扫）——vis_top 用**绝对视觉行号 / 段号**（窗口基址 +
        // 相对滚动；wrap=false 视觉行 = 逻辑行 − 其前隐藏行数；wrap=true = 段下标）。
        let lh = self.line_height.as_f32().max(1.);
        let (vis_top, vis_off) = self.abs_scroll_top();
        let view_h = self.list_state.viewport_bounds().size.height.as_f32();
        let nrows = ((view_h / lh).ceil() as usize).max(MIN_VISIBLE_ROWS);
        let lo = vis_top.saturating_sub(nrows);
        let hi = if self.wrap {
            // A1 WordWrap：行窗口同在**段**空间（B0 不变量 3）。**不夹 `total−1`**——
            // 占位段表低估时夹掉会把可见窗截成「已算出的那几行」、其余空白；由
            // `build_rows_wrapped` 按行物化填满目标窗宽或在文末停止（D8a 自我修正）。
            vis_top.saturating_add(nrows * 2)
        } else {
            vis_top
                .saturating_add(nrows * 2)
                .min(self.folds.visual_line_count().saturating_sub(1))
        };
        let show_caret = self.caret.caret_shown_now();
        // build_rows 物化过扫窗会惰性修正行段数（可能改前缀）→ 前后以锚保持视口顶。
        let rows_anchor = self.capture_scroll_anchor();
        let rows = self.build_rows_with_cx(
            window,
            lo,
            hi,
            vis_top,
            show_caret,
            self.caret.focused,
            cx,
        );
        self.restore_scroll_anchor(rows_anchor);

        let (content_w_px, harea_w) = self.compute_content_width(avail_w);

        let rv = RowView {
            lo,
            rows,
            line_height: self.line_height,
            mono: self.mono.clone(),
            font_size: self.font_size,
            caret_color: self.caret_color,
            fold_color: self.gutter_fg,
            fold_bg: self.fold_bg,
            active_line_bg: self.active_line_bg,
            hscroll_px: self.hscroll_px(),
            harea_w,
            char_width: self.char_width.as_f32().max(1.),
        };
        let rv = std::rc::Rc::new(rv);
        let list_state = self.list_state.clone();
        let bg = self.bg;
        let fg = self.fg;

        // 折叠/光标行整行底色叠层：标尺之上、括号竖线之下（层级见 `row_bg_overlay`）。
        let _t_row_bg = crate::prof::begin_gated();
        let row_bg = self.row_bg_overlay(
            &rv,
            vis_top,
            vis_off,
            lh,
            view_h,
            window.scale_factor(),
        );
        crate::prof::end_gated("ed.row_bg", _t_row_bg);

        // 文本区（List 文本 + 横向滚动容器）、行号列、标尺/括号竖线叠层 → 各自 &self 助手
        // （`vscrollbar_overlay` 之后仍需 `list_state`，故此处给 text_area_layer 传克隆）。
        let harea = self.text_area_layer(rv.clone(), content_w_px, self.list_state.clone());

        // 行号 gutter：固定编辑区左缘、不随内容横向滚动；同一帧反推绝对行号叠层
        // （不建独立 O(N) 树，见 `gutter_overlay`）。
        let gv = std::rc::Rc::new(GutterView {
            line_height: self.line_height,
            mono: self.mono.clone(),
            font_size: self.font_size,
            fg: self.gutter_fg,
            active_fg: self.fg,
        });
        let _t_gutter = crate::prof::begin_gated();
        let gutter = self.gutter_overlay(&rv, view_h, lh, bg, gv);
        crate::prof::end_gated("ed.gutter", _t_gutter);

        // 垂直标尺（margin guide）：纯视觉覆盖层（见 `ruler_overlay`）。
        let ruler = self.ruler_overlay(avail_w);

        // 缩进引导线（indentation guides，§8 视觉主源）：逐可视行缩进级竖线叠层
        // （见 `indentation_guide_overlay`；默认开，VS Code 同款）。
        // 本帧 active 括对派生一次，供缩进高亮/钩线/竖线层复用（旧路径重复 2-4 次）。
        let _t_indent = crate::prof::begin_gated();
        let active_info = self.active_guide_info();
        let guides = self.indentation_guide_overlay(
            vis_top,
            vis_off,
            lh,
            harea_w,
            view_h,
            window.scale_factor(),
            active_info.as_ref(),
        );
        crate::prof::end_gated("ed.indent", _t_indent);

        // 括号竖线（bracket guides）：竖线层按模式挂载（Off = 不画括对彩线，只留钩线；
        // Active/All 见 config/layout.rs:94 `BRACKET_GUIDES_MODE`（默认 Off，翻转常量即
        // 还原））。钩线层独立恒挂（`bracket_guide_hooks_layer`，Off 模式也保留，
        // bracketPairsHorizontal='active' 口径）。
        let _t_brackets = crate::prof::begin_gated();
        let hooks = self.bracket_guide_hooks_layer(
            vis_top,
            vis_off,
            lh,
            window.scale_factor(),
            active_info.as_ref(),
        );
        let bracket_guides = (BRACKET_GUIDES_MODE != BracketGuidesMode::Off).then(|| {
            self.bracket_guide_overlay(
                vis_top,
                vis_off,
                lh,
                harea_w,
                view_h,
                window.scale_factor(),
                BRACKET_GUIDES_MODE,
                active_info.as_ref().map(|i| i.pair),
                active_info.as_ref().map(|i| i.highlight_color),
            )
        });
        crate::prof::end_gated("ed.brackets", _t_brackets);

        // —— 长文档阅读导航（Sticky Scroll + 概览标尺，2026-12-04；config 布尔开关）——
        // Sticky：由当前滚动顶所在块求「括号/缩进推断的块头行**祖先链**」
        // （外层→内层，Monaco 直移植；源 = 折叠候选 ∪ 括号配对，见 `sticky_headers`）。
        // 本帧快照写进 `self.sticky_chain`（命中换算 / 点击跳转 / DIAG 探针共用同一值）。
        let _t_sticky = crate::prof::begin_gated();
        let sticky_chain = self.compute_sticky_chain(view_h);
        self.sticky_chain = sticky_chain.clone();
        let sticky_px = self.sticky_px();
        let sticky_el = (!sticky_chain.is_empty()).then(|| {
            self.sticky_chain_element(&sticky_chain, view_h, harea_w, entity.clone(), window, cx)
        });
        crate::prof::end_gated("ed.sticky", _t_sticky);

        // 概览标尺已并入竖向滚动条轨道内（VSCode 同款：`vscrollbar_overlay` 在
        // `OVERVIEW_RULER` 开启时把 find 命中标记喂给 `Scrollbar::track_markers`）。

        // `GPUI_EDITOR_DIAG` 文本探针（仅人工冒烟取证；agent 验收以测试为准）。
        if crate::diag::nav_enabled() {
            let markers: Vec<ScrollbarMarker> = self.overview_markers(cx);
            let marker_n = markers.len();
            let t_range = if markers.is_empty() {
                "(none)".to_string()
            } else {
                let ts: Vec<f32> = markers.iter().map(|m| m.t).collect();
                let (mi, ma) = (
                    ts.iter().cloned().fold(f32::INFINITY, f32::min),
                    ts.iter().cloned().fold(f32::NEG_INFINITY, f32::max),
                );
                format!("t=[{mi:.3},{ma:.3}]")
            };
            let chain_str = if sticky_chain.is_empty() {
                String::new()
            } else {
                sticky_chain
                    .iter()
                    .map(|h| h.to_string())
                    .collect::<Vec<_>>()
                    .join(",")
            };
            eprintln!(
                "[STICKY] chain=[{}] top_logical={} sticky_px={:.1} headers={}",
                chain_str,
                self.viewport_top_line(),
                sticky_px,
                self.sticky_headers.len(),
            );
            eprintln!("[RULER] markers={marker_n} in_track {t_range} view_h={view_h:.1}");
        }

        // Sticky Scroll 内容叠层：行底色/缩进线/钩线/括对竖线/文本区/行号列整组作为
        // 「内容」下移 `sticky_px`、高度扣减同量（bottom 钉底不变）→ 钉头占用视口顶部
        // 一段高度、内容文本不与其重叠；滚动最大量程经 ListState 视口（`view − sticky_px`）
        // 与 `reach_px`/可见行窗口三处同步一致（无钉头时 `sticky_px=0`，几何逐位不变）。
        let mut content_children: Vec<AnyElement> = Vec::new();
        content_children.push(row_bg.into_any_element());
        content_children.push(guides.into_any_element());
        content_children.push(hooks.into_any_element());
        if let Some(bg) = bracket_guides {
            content_children.push(bg.into_any_element());
        }
        content_children.push(harea.into_any_element());
        content_children.push(gutter.into_any_element());
        let content_group = div()
            .id("ce-sticky-content")
            .debug_selector(|| "ce-sticky-content".into())
            .absolute()
            .top(px(sticky_px))
            .bottom(px(0.))
            .left(px(0.))
            .right(px(0.))
            .children(content_children);

        let core = div()
            .id("code-editor")
            .debug_selector(|| "code-editor".into())
            .size_full()
            .relative()
            .bg(bg)
            .text_color(fg)
            .key_context("Input")
            .track_focus(&self.focus_handle);
        let core = attach_input_actions(core, &entity, window);
        let core = core
            // 垂直标尺叠层：第一个子元素 → 位于文本/选区/滚动条之下（经典后台参考线）。
            .child(ruler)
            // 内容叠层组（Sticky Scroll 可整体下移，见上 `content_group` 注释）。
            .child(content_group)
            // Sticky 钉头（占视口顶部一段高度，opaque 底色；点击跳回块头行）。
            .when(sticky_el.is_some(), |this| {
                this.child(sticky_el.expect("已判 Some"))
            })
            // 常显滚动条（Always）：编辑器需要可随时拖动的量程正确的滚动条。
            // 用显式 Scrollbar 叠层（同 md 预览的横向条），而不是
            // `ScrollableElement::vertical_scrollbar`（默认 Scrolling 模式，
            // 空闲 2s 自动隐藏，用户误以为滚动条“时有时无/不准确”）。
            .child(self.vscrollbar_overlay(list_state, content_w_px, cx))
            .child(self.hscrollbar_overlay())
            // 编辑区内查找卡片（Ctrl+F 打开）：编辑区右上角内缘的紧凑悬浮卡片（输入框
            // + 计数 + 上一项/下一项/关闭按钮），盖在内容/滚动条之上；右缘避开滚动条命中
            // 区（元素 id find-* 命名；本卡片取代旧顶部通栏 `render_find_bar`）。
            .when(self.find.open, |this| {
                this.child(self.render_find_card(window, avail_w, cx))
            })
            // 编辑区内跳转行卡片（Ctrl+G）：顶部居中的紧凑悬浮卡片（可复用输入框 +
            // 内联提示区），盖在内容/滚动条之上；与右上 find 卡可共存（id/命中原样）。
            .when(self.goto.open, |this| {
                this.child(self.render_goto_card(window, cx))
            });

        let el = EditorElement::new(entity, core.into_any_element());
        crate::prof::end_gated("ed.render", _t_render);
        el
    }
}

impl CodeEditor {
    /// 文本区：List 文本列表（窗口内相对下标 → 绝对行取 `RowView.rows`，超窗空行）+
    /// 横向滚动容器（只包文本区，`left=gutter_width_px`；行号在下方固定叠层不横移）。
    fn text_area_layer(
        &self,
        rv: std::rc::Rc<RowView>,
        content_w_px: f32,
        list_state: ListState,
    ) -> gpui::Stateful<gpui::Div> {
        let window_base = self.window_base;
        // 列表 item_ix 是窗口内**相对**下标：绝对行 = `window_base + ix`。行数据窗口
        // (`rv.lo..rv.rows`) 用绝对行，超出窗口/文档末尾（含底部预留区）渲染空行。
        let content = list(list_state, move |ix, window, _cx| {
            let abs = window_base + ix;
            let rd = if abs >= rv.lo && abs - rv.lo < rv.rows.len() {
                &rv.rows[abs - rv.lo]
            } else {
                &RowData::empty()
            };
            row_element(rd, &rv, window).into_any_element()
        })
        // 关键：必须把 List 元素撑满容器（size_full → 视口=编辑器整块）。
        // 不加会走 List 的 Infer 测量——高度=内容高（一行 ~22px），视口≈0，
        // 列表永远不渲染任何行（md 预览正是这样挂的，见 markdown/view/mod.rs）。
        .size_full();
        let inner = div()
            .id("ce-list-wrap")
            .debug_selector(|| "ce-list-wrap".into())
            .w(px(content_w_px))
            .min_w_full()
            .h_full()
            .child(content);
        // 横向滚动容器只包住「文本区」：`absolute left=gutter_width` 使内容从行号
        // 列右缘开始滚动；行号本身在下方固定叠层（`gutter`）里，不随内容横移。
        div()
            .id("ce-harea")
            .debug_selector(|| "ce-harea".into())
            .absolute()
            .top(px(0.))
            .bottom(px(0.))
            .left(self.gutter_width_px)
            .right(px(0.))
            .overflow_x_scroll()
            .restrict_scroll_to_axis()
            .track_scroll(&self.h_handle)
            .child(inner)
    }

    /// 行号 gutter：固定左缘、不随内容横移。**不是独立的 O(N) ListState**——126MB/3.2M
    /// 行时那棵「纯行号树」白占 ~300MB。同一帧用文本列表的**绝对滚动顶**反推可见行号、
    /// 绝对定位叠层渲染：与 List 行绘制共用同一滚动状态/帧（序号不翻/不闪/不晃），
    /// 底部预留区自然不显示行号，视口外被 `overflow_hidden` 裁掉。
    fn gutter_overlay(
        &self,
        rv: &std::rc::Rc<RowView>,
        view_h: f32,
        lh: f32,
        bg: Hsla,
        gv: std::rc::Rc<GutterView>,
    ) -> gpui::Stateful<gpui::Div> {
        let (g_top_abs, gutter_offset) = self.abs_scroll_top();
        // A1 WordWrap：gutter 与文本区同坐标系——wrap=true 按**段**铺（续段行号去重
        // 是 P4/C11；本切片只保证坐标对齐不串位，故续段暂显示同一逻辑行号）。
        // 行数取「本帧 materialized 的段窗」（占位段表低估时也按实际产出覆盖，
        // 不把已渲染的续段误判为文档末尾空白）。
        let gutter_rows = if self.wrap {
            rv.lo.saturating_add(rv.rows.len()).max(1)
        } else {
            self.folds.visual_line_count().max(1)
        };
        // 可见行号 = 绝对顶行起、覆盖一屏（+1 行抗舍入）。叠层列 top = −已滚进顶行的
        // offset：与 List 把首个可见 item 画在 `origin − offset_in_item` 完全一致。
        // 折叠后 gutter 按**视觉行**取逻辑行号（隐藏行不占视觉行 → 行号呈缺口，
        // 折叠首行按 `fold_arrow_state` 渲染方向箭头：已折叠「▸」/仅候选「▾」）。
        // 先快照（closure 不捕获 self）。
        let gutter_items = self.gutter_items_for(rv, g_top_abs, gutter_rows, view_h, lh);
        let gutter_col = div()
            .id("ce-gutter-col")
            .debug_selector(|| "ce-gutter-col".into())
            .absolute()
            .left(px(0.))
            .top(px(-gutter_offset))
            .w_full()
            .children(gutter_items.into_iter().map(move |item| match item {
                Some((logical, arrow, bg, folded)) => {
                    number_element(logical, arrow, bg, folded, &gv).into_any_element()
                }
                None => div().h(gv.line_height).into_any_element(),
            }));
        div()
            .id("ce-gutter")
            .debug_selector(|| "ce-gutter".into())
            .absolute()
            .top(px(0.))
            .bottom(px(0.))
            .left(px(0.))
            .w(self.gutter_width_px)
            .bg(bg)
            .overflow_hidden()
            .child(gutter_col)
    }

    /// 垂直标尺（margin guide）：**纯视觉覆盖层**。坐标 = 行号列右缘 + 列×字宽 − 横向
    /// 滚动像素（随内容横移、左移出文本区即被 overflow_hidden 裁掉，行为同 VS Code
    /// 方案 A）。不参与文本布局、不依赖 ListState——折叠/滚动/分帧都无关。放在 `core`
    /// 第一个子元素 → 画在编辑器背景之上、文本/选区/滚动条之下。
    fn ruler_overlay(&self, avail_w: f32) -> gpui::Stateful<gpui::Div> {
        EDITOR_RULER_COLUMNS.iter().fold(
            div()
                .id("ce-rulers")
                .debug_selector(|| "ce-rulers".into())
                .absolute()
                .top(px(0.))
                .bottom(px(0.))
                .left(px(0.))
                .right(px(0.))
                .overflow_hidden(),
            |wrap, &col| match self.ruler_screen_x(col, avail_w) {
                Some(x) => wrap.child(
                    div()
                        .absolute()
                        .debug_selector(|| "ce-ruler-line".into())
                        .top(px(0.))
                        .bottom(px(0.))
                        .left(px(x))
                        .w(px(1.))
                        .bg(self.ruler_color),
                ),
                None => wrap,
            },
        )
    }

    /// 括号标尺竖线段端点吸附到**渲染行网格**（纯函数）。根因：sf 为小数（如 1.75）时
    /// `lh·sf` 为小数，1px 竖线按 lh 累计会与真实渲染行距逐行累积偏差。真实行距经 gpui
    /// `round_half_toward_zero` 预吸附成**整数设备 px**（vendored util.rs:130，正值 =
    /// `ceil(lh·sf − 0.5)`，与 taffy 同式）。顶部就近吸附到设备像素（保持贴行）；底部
    /// = 行顶 + 整行数×吸附行距，恰贴「下一行顶」、**永不越过**渲染行界（只会「贴」或
    /// 「短」，不会「超过」）。返回 `(新 top, 新高)`。
    fn snap_guide_extent(y: f32, h: f32, lh: f32, scale_factor: f32) -> (f32, f32) {
        let sf = scale_factor.max(1e-6);
        // 每行真实渲染设备像素（rhtz 正值变体：ceil(lh·sf−0.5)，实证 = taffy 预吸附）。
        let pitch_dev = super::layout::pitch_for_line_height(lh * sf);
        // 顶：就近吸附到设备像素。
        let top_dev = (y * sf).round();
        // 段占整行数（head/tail=0 时 h=n·pitch_log 恰整行；就地近取整）。分母用吸附行距
        // pitch_log（= pitch_dev/sf），防深块 P/P′（h 略超整行）通胀多算 1 行、溢过行界。
        let rows = (h / (pitch_dev / sf)).round().max(0.0);
        let bottom_dev = top_dev + rows * pitch_dev;
        (top_dev / sf, (bottom_dev - top_dev).max(0.0) / sf)
    }

    /// 括号标尺（bracket guides，对齐 VSCode bracket guides）：每个跨行括号配对一条
    /// 竖线，从开括号列画到闭行。坐标在**文本区本地**（x 含横向滚动换算、y 含纵向滚动
    /// 换算），随内容滚动；与标尺一样是纯视觉覆盖层，放在文本之下（`harea` 之前）。
    /// **按括对 `depth % 3` 循环池上色**（`theme colors.bracket_guide_palette`）：active
    /// 段（= 活动括对 [`active_pair`] 的段，由光标行**块体模型**派生、随光标移动跟随）
    /// alpha 1.0、inactive 段 alpha 0.3（VSCode 同口径）；宽度两态一致（1px，VSCode
    /// 不加宽）。
    /// `mode` = [`BracketGuidesMode`]（Off 默认：本竖线层不挂载、只留钩线，见
    /// [`Self::bracket_guide_hooks_layer`]；Active = 仅活动括对、All = 全部产段）。
    /// `sf` = `window.scale_factor()`，用于把段端点吸附到物理像素网格（见 `snap_guide_extent`）。
    fn bracket_guide_overlay(
        &self,
        vis_top: usize,
        vis_off: f32,
        lh: f32,
        harea_w: f32,
        view_h: f32,
        sf: f32,
        mode: BracketGuidesMode,
        active_pair: Option<BracketPairLite>,
        active_highlight: Option<Hsla>,
    ) -> gpui::Stateful<gpui::Div> {
        // Off → 不产竖线（只留钩线层；Active = 仅活动括对、All = 全部产段，见
        // `bracket_guide_segments_flagged`）。Off 由调用方守卫一般不到达，防御兜底。
        let guide_segments = if mode == BracketGuidesMode::Off {
            Vec::new()
        } else {
            self.bracket_guide_segments_flagged(
                vis_top,
                vis_off,
                lh,
                sf,
                harea_w,
                view_h,
                active_pair,
                mode,
            )
        };
        let palette = self.bracket_guide_palette;
        div()
            .id("ce-bracket-guides")
            .debug_selector(|| "ce-bracket-guides".into())
            .absolute()
            .top(px(0.))
            .bottom(px(0.))
            .left(self.gutter_width_px)
            .right(px(0.))
            .overflow_hidden()
            .children(guide_segments.into_iter().map(|(x, y, h, depth, active)| {
                // 端点吸附**渲染行网格**：底 = 行顶 + 整行数×吸附行距（rhtz，与 taffy
                // 同式）——恰贴「下一行顶」、绝不越过渲染行界（见 `snap_guide_extent`）。
                // x 不动（横向 1px 竖线，无需 snap）。
                let (gy, gh) = Self::snap_guide_extent(y, h, lh, sf);
                // 括对色取色单源：active 段与 getter/钩线/缩进共用 `active_highlight`
                // （`ActiveGuideInfo.highlight_color`）；inactive 段走同一 `bracket_guide_color`。
                let col = if active {
                    active_highlight.unwrap_or_else(|| bracket_guide_color(&palette, depth, active))
                } else {
                    bracket_guide_color(&palette, depth, active)
                };
                div()
                    .absolute()
                    .debug_selector(|| "ce-bracket-guide".into())
                    .left(px(x))
                    .top(px(gy))
                    .w(px(BRACKET_GUIDE_WIDTH))
                    .h(px(gh))
                    .bg(col)
            }))
    }

    /// 括号**横向钩线**层（bracketPairsHorizontal='active'，仅 active 括对、须**严格含光标**，
    /// 2026-11-14 第 4 片）：开行/闭行端点连到引导列。端点 x = 真实宽度单位列 × cw − hscroll
    /// （与竖线段同坐标空间 = 文本区本地）；行边界 y 用吸附行距 pitch（横线落在渲染行网格的
    /// 行界上）。**独立恒挂**（与 `BRACKET_GUIDES_MODE` 无关：用户真机口径下 Off 模式也保留
    /// 钩线，见 `bracket_guide_overlay`）。三分支：
    /// - 开行：开列 > 引导列 → **底边**横段（y = 开行下沿），否则不画；
    /// - 闭行前有文本（`} else` / `x }`，`hasTextBeforeClosingBracket`）→ **底边**横段
    ///   + 竖线段已含闭行；
    /// - 闭行独占 `}` → **顶边**横段 + 竖线段不含闭行。
    ///
    /// 横段厚 1 物理 px（÷sf），色 = active 括对色（palette[depth%3] 100%）。
    fn bracket_guide_hooks_layer(
        &self,
        vis_top: usize,
        vis_off: f32,
        lh: f32,
        sf: f32,
        active_info: Option<&ActiveGuideInfo>,
    ) -> gpui::Stateful<gpui::Div> {
        let mut hooks: Vec<(f32, f32, f32, f32, &'static str, Hsla)> = Vec::new();
        if let Some(info) = active_info {
            let ap = info.pair;
            let pitch = super::layout::pitch_for_line_height(lh * sf) / sf;
            let snap = |v: f32| (v * sf).round() / sf;
            let row_edge = |r: usize, top: bool| {
                // 行 r 的上/下沿（编辑器本地 y，相对叠层顶）：上沿 = (r−top)·pitch − off，
                // 下沿 = 上沿 + pitch。
                let y = (r as f32 - vis_top as f32) * pitch - vis_off;
                if top { y } else { y + pitch }
            };
            // col→px 走 `col_to_px`（d2 单源；下方再叠设备像素 snap，保留现状口径）。
            let guide_x = self.col_to_px(info.col);
            let open_x = self.col_to_px(self.guide_col_prefix_units(ap.open_line, ap.open_col));
            let close_x = self.col_to_px(self.guide_col_prefix_units(ap.close_line, ap.close_col));
            let vo = self.folds.visual_row(ap.open_line);
            let vc = self.folds.visual_row(ap.close_line);
            let hairline = 1.0 / sf;
            let active_col = info.highlight_color;
            // 开行：开列 > 引导列 → 底边横段（y = 开行下沿）。
            if open_x > guide_x {
                let y_top = row_edge(vo, false) - hairline;
                hooks.push((
                    snap(guide_x),
                    snap(y_top),
                    (snap(open_x) - snap(guide_x)).max(0.0),
                    hairline,
                    "ce-bracket-hook-open",
                    active_col,
                ));
            }
            // 闭行：闭列 > 引导列才画；前置文本 → 底边（含闭行）、独占 → 顶边。
            if close_x > guide_x {
                let top_edge = !self.has_text_before_close(ap.close_line, ap.close_col);
                let y_top = row_edge(vc, top_edge) - if top_edge { 0.0 } else { hairline };
                hooks.push((
                    snap(guide_x),
                    snap(y_top),
                    (snap(close_x) - snap(guide_x)).max(0.0),
                    hairline,
                    "ce-bracket-hook-close",
                    active_col,
                ));
            }
        }
        div()
            .id("ce-bracket-hooks")
            .debug_selector(|| "ce-bracket-hooks".into())
            .absolute()
            .top(px(0.))
            .bottom(px(0.))
            .left(self.gutter_width_px)
            .right(px(0.))
            .overflow_hidden()
            .children(hooks.into_iter().map(|(x, y, w, h, sel, col)| {
                div()
                    .absolute()
                    .debug_selector(move || sel.into())
                    .left(px(x))
                    .top(px(y))
                    .w(px(w))
                    .h(px(h))
                    .bg(col)
            }))
    }

    /// 缩进引导线（indentation guides，§8 视觉主源）：逐可视行按缩进级画竖线（折叠感知：
    /// 折叠体内不产线、头行照常画）。普通引导线用 `guide_color`、active 高亮行用
    /// [`Self::active_guide_highlight_color`]（active 视觉**块体模型**：高亮
    /// [`CodeEditor::active_guide_group`] 返回列在**块体区间** `[体首, 体末+1)` 内的**全部
    /// 连续段**，整块体点亮；2026-11-14 用户实测唯一真值——hl 色随「关联括对」括对色，
    /// 无关联括对则 VSCode 灰）。
    /// 坐标在**文本区本地**，随内容滚动；放在行底色之上、文本之下。端点同样经
    /// `snap_guide_extent` 吸附渲染行网格。
    fn indentation_guide_overlay(
        &self,
        vis_top: usize,
        vis_off: f32,
        lh: f32,
        harea_w: f32,
        view_h: f32,
        sf: f32,
        active_info: Option<&ActiveGuideInfo>,
    ) -> gpui::Stateful<gpui::Div> {
        // active 高亮 = `active_guide_group()` 块体模型（2026-11-14 用户实测唯一真值，统一
        // headless getter 与渲染路径）：(active_col, 体首可视, 体末可视+1) → `active` =
        // (col, 体首, 体末+1, 光标可视行)，半开区间 `[体首, 体末+1)` 与
        // `indentation_guide_segments_flagged` 的段化规则对齐（块体内全部连续段点亮，不只
        // 光标行）；方向键/点击/折叠均跟随（终稿块体口径见 editing.rs
        // active_pair / active_guide_group doc，2026-11-14 用户实测）。
        let active = active_info
            .and_then(|i| i.group)
            .map(|(col, first_vis, last_vis_excl)| {
                let caret = self.selection.head().min(self.buffer.len());
                let logical = self.buffer.line_of_offset(caret);
                let vmax = self.folds.visual_line_count().saturating_sub(1);
                (
                    col,
                    first_vis,
                    last_vis_excl,
                    self.folds.visual_row(logical).min(vmax),
                )
            });
        // C3 让位（2026-11-14 第 4 片）：仅 **All** 模式（全部括对彩色竖线接管画面）传让位表
        // 压掉缩进灰线/active 高亮；缺省 Off 与 Active 用空表 → 灰缩进与 active 全量回显、
        // 不受任何括对抑制（用户真机口径：彩线默认关掉后，缩进引导线是唯一竖线主源，须完整）。
        // 表由 `bracket_guide_suppress` 生成、与缩进段化同源（空表 → 行为与旧实现逐位一致）。
        let suppress = if BRACKET_GUIDES_MODE == BracketGuidesMode::All {
            self.bracket_guide_suppress(vis_top, view_h, lh, BRACKET_GUIDES_MODE)
        } else {
            Vec::new()
        };
        let guide_segments = self.indentation_guide_segments_flagged(
            vis_top, vis_off, lh, sf, harea_w, view_h, active, &suppress,
        );
        let guide_color = self.guide_color;
        // active 高亮色：光标行关联括对（`active_pair`，块体模型）→ 该括对色
        // （`bracket_guide_palette[depth % 3]`）；否则 VSCode 默认灰 `active_guide_color`
        // （2026-11-14 用户实测口径「active 高亮随关联括对」）。
        let active_color = active_info
            .map(|i| i.highlight_color)
            .unwrap_or(self.active_guide_color);
        div()
            .id("ce-indent-guides")
            .debug_selector(|| "ce-indent-guides".into())
            .absolute()
            .top(px(0.))
            .bottom(px(0.))
            .left(self.gutter_width_px)
            .right(px(0.))
            .overflow_hidden()
            .children(guide_segments.into_iter().map(|(x, y, h, active)| {
                // 端点吸附**渲染行网格**（与 bracket 段同式 `snap_guide_extent`）——
                // 底 = 行顶 + 整行数×吸附行距，恰贴「下一行顶」、绝不越过渲染行界。
                let (gy, gh) = Self::snap_guide_extent(y, h, lh, sf);
                div()
                    .absolute()
                    .debug_selector(|| "ce-indent-guide".into())
                    .left(px(x))
                    .top(px(gy))
                    .w(px(if active {
                        BRACKET_GUIDE_ACTIVE_WIDTH
                    } else {
                        BRACKET_GUIDE_WIDTH
                    }))
                    .h(px(gh))
                    .bg(if active { active_color } else { guide_color })
            }))
    }

    /// render 每帧的状态同步：焦点注册/对齐、度量刷新、后台折叠/括号扫描挂起、
    /// 窗口对齐用户滚动目标、横向滚动位置回读、可见字符数与主题明暗。
    /// 返回 `avail_w`（编辑区可视宽：上一帧元素宽，首帧退窗口宽）。
    fn sync_render_state(&mut self, window: &mut Window, cx: &mut Context<Self>) -> f32 {
        // 首次渲染注册焦点事件
        if !self.focus_registered {
            let _ = cx.on_focus(&self.focus_handle, window, Self::on_focus);
            let _ = cx.on_blur(&self.focus_handle, window, Self::on_blur);
            self.focus_registered = true;
        }
        // 补同步：应用启动时 window.focus() 发生在 on_focus 注册之前 → 事件丢失，
        // `focused` 永远是 false → 光标不显示但也无法输入。这里按当前焦点态对齐。
        // 双向对称（镜像 wysiwyg/core.rs `sync_focus`）：聚焦→开始闪；失焦（如
        // find/goto 输入框持焦使编辑区不再是焦点叶子）→ `on_blur` 置 false 停闪。
        // 两分支各只在 true↔false 转变帧触发一次（此后不再满足条件），不逐帧 notify。
        if self.focus_handle.is_focused(window) && !self.caret.focused {
            self.caret.focused = true;
            self.caret.kick();
            if !self.caret.blink_running {
                self.start_blink(cx);
            }
            cx.notify();
        } else if !self.focus_handle.is_focused(window) && self.caret.focused {
            self.on_blur(window, cx);
            cx.notify();
        }

        self.refresh_metrics(window, cx);
        // 编辑后待刷新的折叠候选/括号配对：下一帧在这里挂起**后台**刷新
        // （替代原「输入含括号字符即同步整篇重扫」的卡顿路径；单飞 + 版本号取消）。
        if self.scan_dirty_edit {
            self.scan_dirty_edit = false;
            self.refresh_fold_brackets(cx);
        }
        // 大文档（`Buffer::new` 抽样占位）的行宽统计后台补全：占位态才检查（O(1) 读
        // 布尔）；单次触发 = 后台 compute_line_stats → apply_stats 校正，防守卫失败后
        // 每帧重spawn。同 `refresh_fold_brackets` 的「render 挂后台」姿势。
        self.ensure_stats_completed(cx);
        // 每个 render 把固定窗口对齐到用户目标（desired_scroll）：滚动条拖动只写
        // desired、由这里落窗口；滚轮/键盘/跳转的 scroll_to_px 已同步，此处为幂等兜底。
        self.apply_desired_to_window();
        // 横向滚动位置以容器（h_handle）为准（滚动条拖动直接改它）→ 回读对齐 hscroll_cols。
        if self.char_width.as_f32() > 0. {
            self.hscroll_cols =
                ((-self.h_handle.offset().x.as_f32()) / self.char_width.as_f32()).round() as usize;
        }

        // 可见字符数（用上一帧元素宽，首帧退回窗口宽）
        let avail_w = if self.element_bounds.size.width > px(0.) {
            self.element_bounds.size.width.as_f32()
        } else {
            window.bounds().size.width.as_f32()
        };
        self.visible_chars = self.visible_chars_from_width(avail_w);

        // 高亮语言（主题明暗同步）
        let dark = ui::theme::Theme::global(cx).is_dark();
        if self.last_theme_dark != Some(dark) {
            self.last_theme_dark = Some(dark);
            // 明暗切换改变高亮/滤镜/括号色板（不涉及缓冲版本）→ 全局/括号样式修订推进
            // 并清样式存储（旧色板条目不再命中，回收内存）。
            self.global_style_rev = self.global_style_rev.wrapping_add(1);
            self.bracket_style_rev = self.bracket_style_rev.wrapping_add(1);
            self.style_store.clear();
            self.hl_top_fill_pending = None;
            self.hl_top_fill_denied = None;
            self.invalidate_long_hl();
        }
        self.highlighter.set_dark(dark);
        self.md_decor.set_dark(dark);

        avail_w
    }

    /// A1 WordWrap：渲染期断行宽同步（wrap 分支）。断行宽 = `harea_w = avail_w − gutter`
    /// （D1）；变化 → 段表/断行缓存失效（下一帧按新宽逐行重算可见段）。
    ///
    /// **P4/D8 种子时机**：`wrap_sync_after_rows` 在 `wrap_width_px` 尚未落地（=0）时
    /// 播种只能给出恒 1 段——这里在断行宽**首帧就绪/变化**时用「字符宽预算」重新播种
    /// （占位更接近真值），并把收敛前沿复位给后台摊平校正。
    fn sync_wrap_width(&mut self, avail_w: f32) {
        let harea_w = (avail_w - self.gutter_width_px.as_f32()).max(0.);
        let new_px = crate::editor::wrap::wrap_width_from(harea_w).unwrap_or(0.);
        // `set_width`：存储宽 + 变化（>0.5px）时内部 `mark_edit` 回恒等 + 置脏。
        let changed = self.wrap_index.set_width(new_px);
        self.wrap_width_px = new_px;
        if changed {
            if self.wrap && new_px > 0. {
                // 断行宽就绪/按新宽变化：以字符宽预算重种子（当前宽已写入，估计准确）。
                let vcount = self.folds.visual_line_count().max(1);
                let estimates: Vec<usize> = (0..vcount)
                    .map(|v| self.estimate_wrap_segments(v))
                    .collect();
                self.wrap_index.rebuild_estimate(&estimates);
            }
            // 断行宽变化 → 已缓存的断行结果全部失效。
            self.wrap_cache.clear();
        }
    }

    /// P4/D8：大档段表「后台摊平分批收敛」——每帧按 [`CodeEditor::wrap_converge_budget`]
    /// 行预算，把段表从「字符宽预算占位」逐行 shape 校正到精确
    /// （`wrap_index.total_rows() == Σ(boundaries+1)`），下帧从收敛前沿续扫。主线程单帧
    /// 增量 ≈ 预算×(单行 shape + 段表尾部平移)，默认预算下 ≪ 帧预算（>10ms 单帧卡顿
    /// 护栏由预算控制；见 `wrap.rs` 探针：全量 ~99ms / 窗口 ~1ms / 缓存 ~0.15ms）。
    ///
    /// - 与 `build_rows_wrapped` 同源：shape 走 `wrap_cache` ℞ 复用（滚动帧零重排）；
    /// - 与可见窗物化正交：`set_segment_count` 是幂等局部真值（delta=0 no-op），后台
    ///   到可见窗已修正的行时零成本跳过；本前沿只由 [`WrapIndex::advance_converge`]
    ///   推进，可见窗物化不改它；
    /// - wrap=false / 度量未就绪 / 断行宽未落地 / 已收敛 → 零开销早退。
    fn converge_wrap_segments(&mut self, window: &mut Window) {
        if !self.wrap || !self.metrics_ready || self.wrap_width_px <= 0. {
            return;
        }
        let vcount = self.folds.visual_line_count().max(1);
        // 空表（未种子，理论上 wrap=true 必有种子）视作「无事可做」收敛；已收敛同理。
        if self.wrap_index.is_converged() {
            return;
        }
        let start = self.wrap_index.converge_next();
        if start >= vcount {
            return;
        }
        // 预算 0 = 禁用后台收敛（测试观察“纯种子/可见窗物化”状态用）。
        let budget = self.wrap_converge_budget;
        if budget == 0 {
            return;
        }
        let end = (start + budget).min(vcount);
        let _tg = crate::prof::begin();
        // ISSUE#5：先收集窗口各行真值段数（够 budget 的 Vec），再一帧一次批量平移
        // （`set_segment_counts_range`：O(N)/帧 单次尾部平移，**非**每行 O(N) 平移 =
        // O(budget×N)/帧）。shape 走 `wrap_cache` ℞ 复用。
        let counts: Vec<usize> = (start..end)
            .map(|vis| {
                let logical = self.folds.logical_row(vis);
                self.wrap_row_layout(window, logical)
                    .as_deref()
                    .map(crate::editor::wrap::wrap_segment_count)
                    .unwrap_or(1)
            })
            .collect();
        self.wrap_index
            .set_segment_counts_range(start, end, |i| counts[i - start]);
        crate::prof::end("wrap.converge", _tg);
        self.wrap_index.advance_converge(end);
    }

    /// 横向内容宽度（整篇最长行，Buffer O(1) 精确，不再量化）+ 内容变短时夹紧 `h_handle`。
    /// 返回 `(content_w_px, harea_w)`（`harea_w` = 文本区可视宽，标尺/括号标尺共用）。
    fn compute_content_width(&mut self, avail_w: f32) -> (f32, f32) {
        // 横向内容宽度 = 整篇最长行的宽度单位数（Buffer O(1) 精确维护的直方图）
        // × 格宽，按**文本区**计：文本区可视宽 = 编辑区宽 − 行号列宽（横向滚动容器
        // `harea` 从行号列右缘开始）。此前用整编辑区宽，会多出行号宽度的“幻影可滚
        // 范围”（量程/滚动到达边界提前），也让首帧 `reveal_caret` 误以为可以横向滚动。
        // 此前提过：用「可见窗口的行 max + 单调上修」会在拖垂直滚动条经过首次出现
        // 的更长行时内容宽突跳；用全局最长行永远稳定，只在编辑产生更长行/窗口宽度/
        // 字号变化时才变化。
        let harea_w = (avail_w - self.gutter_width_px.as_f32()).max(0.);
        let cw_max = self.char_width.as_f32().max(1.);

        // A1 WordWrap 横向量程联动（C10）：
        // - wrap=true 且全部断段 ≤ wrap_w → 内容宽 = 文本区可视宽（`h_handle` 无横滚，
        //   `max_offset().x == 0`）——断行已把长内容摊进各段，横向量程自然归零；
        // - 超 wrap_w 的**不可断 token** 段（本帧 `build_rows_wrapped` 物化窗口内最宽段
        //   `wrap_overflow_px` > harea）→ 保留长行横滚**窗口化**兜底（内容宽 = 最宽段）。
        // - wrap=false 恒走下方 `max_line_units` 口径（零漂移基线）。
        if self.wrap {
            let content_w_px = if self.wrap_overflow_px > harea_w + 0.5 {
                self.wrap_overflow_px + self.hscroll_tail_gap
            } else {
                harea_w
            };
            self.content_w_px = content_w_px;
            let cur_px = self.hscroll_px();
            let max_px = (content_w_px - harea_w).max(0.);
            if cur_px > max_px + 1.0 {
                let cols = (max_px / cw_max).round() as usize;
                self.set_hscroll(cols);
            }
            return (content_w_px, harea_w);
        }

        // `max_line_units` 由 Buffer 行宽直方图（multiset）维护，编辑后**始终精确**
        // O(1) 读 → 内容宽就是最宽行的真实渲染宽（单调等宽：ASCII=1 格、全角=2 格、
        // Tab=4 格，与 `char_width` 同一口径），**不量化、不浮余**。
        //
        // 不再需要「64px 量化 + 120ms 冷却（ensure_uniform_hint）」历史补丁：
        // 纵向量程已由确定性像素模型承担（`VerticalScrollHandle.content_height =
        // 全文行数 × 行高`，与 `reach_px` 同源），gpui List 换宽清空 size_hint 不再
        // 导致量程坍缩；横向量程 = `h_handle.max_offset().x`——本容器按真实
        // `content_w_px` 布局后的**实测**值，滚动条/滚轮夹紧同读它，随内容实时精确。
        let raw_max_w = self.buffer.max_line_units() as f32 * cw_max;
        // 过滚带（呼吸余量）：行溢出可视区（有横向滚动）即给 content_w_px 追加一段过滚余量，
        // 让横向滚动条能滚到行尾真实像素之外（用户工作区「滚远点」需求）。短内容不加
        // （沿用显式 if）不产生幻影滚动条；与 `hscroll_tail_gap`（数学编辑卡显式设置）正交。
        let overscroll = if raw_max_w > harea_w {
            (harea_w * 0.2).max(12.0 * cw_max) // 可视宽 20%，至少 12 列
        } else {
            0.0
        };
        let content_w_px = if raw_max_w > harea_w {
            raw_max_w + self.hscroll_tail_gap + overscroll
        } else {
            harea_w
        };
        self.content_w_px = content_w_px;
        // 内容变短（量程缩小时）把 `h_handle` 夹回新量程（O(1)）——删除长内容后
        // 横向滚动位置不再停在旧更远处的空白处。ScrollableElement 布局也会夹，
        // 这里显式夹一遍即时生效（本帧容器即将按新 `content_w_px` 布局，用当前值
        // 夹最及时；量程口径与实测 `h_handle.max_offset().x` 一致）。
        let cur_px = self.hscroll_px();
        let max_px = (content_w_px - harea_w).max(0.);
        if cur_px > max_px + 1.0 {
            let cols = (max_px / cw_max).round() as usize;
            self.set_hscroll(cols);
        }
        (content_w_px, harea_w)
    }

    /// 单个「段/视觉行」下标 → gutter 显示的 `(行号值, 折叠箭头)`（**C11 续段去重**，
    /// 渲染与测试共用同一权威——`gutter_items_for` 与测试探针同源，禁分叉，K153）：
    /// - wrap=true：段 0（每逻辑行首段）→ `(逻辑行号, 折叠箭头)`；**续段 → 行号 None
    ///   （空白）+ 无箭头**（VS Code 默认，D9/C11）；
    /// - wrap=false：每视觉行恒等 → `(逻辑行号, 折叠箭头)`（既有项）。
    pub(super) fn gutter_seg_display(&self, vix: usize) -> (Option<usize>, Option<bool>) {
        if self.wrap {
            let (vis, seg_i) = self.wrap_index.line_of_seg(vix);
            let logical = self.folds.logical_row(vis);
            let arrow = if seg_i == 0 {
                self.fold_arrow_state(logical)
            } else {
                None
            };
            ((seg_i == 0).then_some(logical), arrow)
        } else {
            let logical = self.folds.logical_row(vix);
            (Some(logical), self.fold_arrow_state(logical))
        }
    }

    /// 可见行号叠层条目：`Some((行号显示值, 箭头状态, 行号单元格背景色, 是否折叠行))`
    /// 或 `None`（底部预留区/文档末尾）。**行号显示值**：wrap 续段为 `None`（空白，
    /// C11），段 0 / wrap=false 为 `Some(逻辑行号)`。第二项 = [`CodeEditor::fold_arrow_state`]
    /// 直接透传：`Some(true)`=已折叠首行、`Some(false)`=仅候选起点、`None`=不画箭头（渲染
    /// 口径与测试同源，不在此重判）。第三项 = 光标行/折叠行整行高亮延伸到行号列时的
    /// 单元格底色（折叠优先、否则持焦光标行，互斥口径与 `row_bg_overlay` 一致），无
    /// 高亮为 `None`；第四项 = 该视觉行是否折叠首行（决定 selector，见 `number_element`）。
    fn gutter_items_for(
        &self,
        rv: &std::rc::Rc<RowView>,
        gutter_start: usize,
        gutter_rows: usize,
        view_h: f32,
        lh: f32,
    ) -> Vec<Option<(Option<usize>, Option<bool>, Option<Hsla>, bool)>> {
        let gutter_count = ((view_h / lh).ceil() as usize).clamp(1, 4096) + 1;
        let last_v = if self.wrap {
            rv.lo.saturating_add(rv.rows.len()).saturating_sub(1)
        } else {
            self.folds.visual_line_count().saturating_sub(1)
        };
        let fold_bg = rv.fold_bg;
        let active_line_bg = rv.active_line_bg;
        (gutter_start..gutter_start + gutter_count)
            .map(|vix| {
                if vix < gutter_rows {
                    let (number, arrow) = self.gutter_seg_display(vix);
                    // 越窗/越过文档末尾（底部预留区）取空行兜底（未激活、无底色）：
                    // 折叠优先于光标行（同 `row_bg_overlay` 口径，两处叠层不打架）。
                    let rd = if vix <= last_v && vix >= rv.lo && vix - rv.lo < rv.rows.len() {
                        &rv.rows[vix - rv.lo]
                    } else {
                        &RowData::empty()
                    };
                    let folded = rd.folded.is_some();
                    let bg = if folded {
                        Some(fold_bg)
                    } else if rd.active {
                        Some(active_line_bg)
                    } else {
                        None
                    };
                    Some((number, arrow, bg, folded))
                } else {
                    None
                }
            })
            .collect()
    }

    /// 折叠行/光标行整行底色**独立背景叠层**：从行元素拆出（`row_element` 不再上
    /// 不透明底色），按可见行绝对定位铺底色（复刻 `gutter_overlay`/`gutter_items_for`
    /// 的列式叠层，不建第二棵 ListState）。层级 = 标尺 < 本叠层 < 括号竖线 < 文字/
    /// 选区 < 行号 → 跨行括号竖线在任何折叠行/光标行上都清晰可见且保持原色，文字仍
    /// 画在竖线之上（不挡文本）。
    ///
    /// 行单位与 gutter 同口径（第 idx 个孩子高 = idx×lh、列顶 −vis_off、越窗/文档
    /// 末尾取透明占位），与 List 把首个可见 item 画在 `origin − offset_in_item` 完全
    /// 一致。底色随「可视带」锚定（`left=gutter_width`/`right=0`，横向滚动不移），
    /// 与括号竖线同口径——横向滚动时底色保持视口锚定，是刻意行为而非 bug。
    fn row_bg_overlay(
        &self,
        rv: &std::rc::Rc<RowView>,
        vis_top: usize,
        vis_off: f32,
        lh: f32,
        view_h: f32,
        sf: f32,
    ) -> gpui::Stateful<gpui::Div> {
        let last_v = if self.wrap {
            rv.lo.saturating_add(rv.rows.len()).saturating_sub(1)
        } else {
            self.folds.visual_line_count().saturating_sub(1)
        };
        let count = ((view_h / lh).ceil() as usize).clamp(1, 4096) + 1;
        // 行网格吸附行距（与 taffy 逐行取整 / 括号竖线 snap_guide_extent 同源）：
        // 旧逐行流式 div 每行被设备像素取整 → 第 rel 行 y = rel × pitch（非 rel × lh）；
        // 非整数行高（如 font_override=14 → lh=21.53846）下直接 rel×lh 会累计漂移。
        let pitch = super::layout::pitch_for_line_height(lh * sf) / sf;
        let fold_bg = rv.fold_bg;
        let active_line_bg = rv.active_line_bg;
        // 先扫可见带：收集真正需要铺底的行 `(相对行下标, 是否折叠)`。
        // ① 无任何活动/折叠行 → 不构造占位行元素（旧路径构造 count 个透明占位 div，
        //    视觉零差异且省每帧 ~一屏 div/AnyElement 分配）；
        // ② 有底行 → 只构造底色行并绝对定位（y = 相对下标×行高，与旧列内逐行占位
        //    布局逐位等价），不再为中间空行构造透明占位。
        let mut bg_rows: Vec<(usize, bool)> = Vec::new();
        for vix in vis_top..vis_top + count {
            let rd = if vix <= last_v && vix >= rv.lo && vix - rv.lo < rv.rows.len() {
                &rv.rows[vix - rv.lo]
            } else {
                &RowData::empty()
            };
            // A1 WordWrap：active 底覆盖该逻辑行**全部段**（逐段判 `rd.active`）；
            // 折叠底仅段 0（`rd.folded` 只在段 0 有值）。
            if rd.folded.is_some() {
                bg_rows.push((vix - vis_top, true));
            } else if rd.active {
                bg_rows.push((vix - vis_top, false));
            }
        }
        let row_bg_col = div()
            .absolute()
            .left(px(0.))
            .top(px(-vis_off))
            .w_full();
        let row_bg_col = if bg_rows.is_empty() {
            row_bg_col
        } else {
            row_bg_col.children(bg_rows.into_iter().map(move |(rel, folded)| {
                let (sel, color) = if folded {
                    ("ce-fold-row-bg", fold_bg)
                } else {
                    ("ce-active-line-bg", active_line_bg)
                };
                div()
                    .absolute()
                    .left(px(0.))
                    .top(px(rel as f32 * pitch))
                    .debug_selector(move || sel.into())
                    .h(px(lh))
                    .w_full()
                    .bg(color)
                    .into_any_element()
            }))
        };
        div()
            .id("ce-row-bg-layer")
            .debug_selector(|| "ce-row-bg-layer".into())
            .absolute()
            .top(px(0.))
            .bottom(px(0.))
            .left(self.gutter_width_px)
            .right(px(0.))
            .overflow_hidden()
            .child(row_bg_col)
    }

    /// 概览标尺标记（`ScrollbarMarker` 输入，喂给 `Scrollbar::track_markers`）：仅
    /// 运行时开关 `overview_ruler`（默认种子 `config::layout::OVERVIEW_RULER`）开启且
    /// find 激活才产（track 内标记被删光 → 此函数空 = 判据红，
    /// 判别式「撤掉 markers 绘制 = 标尺标记消失」）。当前命中 accent、其余 fg_muted。
    pub(super) fn overview_markers(&self, cx: &mut Context<Self>) -> Vec<ScrollbarMarker> {
        if !(self.overview_ruler && self.find.is_active(self.buffer.version())) {
            return Vec::new();
        }
        let nav_colors = ui::theme::Theme::global(cx).colors;
        let cur_col: Hsla = nav_colors.accent.into();
        let other_col: Hsla = nav_colors.fg_muted.into();
        self.ruler_markers()
            .into_iter()
            .map(|(t, is_cur)| ScrollbarMarker {
                t,
                color: if is_cur { cur_col } else { other_col },
            })
            .collect()
    }

    /// 竖直滚动条叠层（Always 常显）：量程 = 全文条目数 × 行高（含底部预留），
    /// 与编辑器 `scroll_to_px` 共享同一份「全文量程」。`OVERVIEW_RULER` 开启时把 find
    /// 命中标记喂给 `Scrollbar::track_markers`（VSCode 同款：标尺画在轨道内、拇指之下，
    /// 不再有滚动条左侧的独立细竖带）。标记按 `ruler_markers` 的文档位置分数 t 映射进
    /// 轨道高（与滚动条同视口口径、无比例漂移）。
    fn vscrollbar_overlay(
        &self,
        list_state: ListState,
        content_w_px: f32,
        cx: &mut Context<Self>,
    ) -> gpui::Stateful<gpui::Div> {
        let v = VerticalScrollHandle {
            state: list_state,
            content_width: content_w_px,
            // 量程 = **全文**条目数 × 行高（含底部预留空行，见 pad_row_count）
            // ——与窗口大小无关，thumb 始终反映全文可滚范围。
            content_height: self.scroll_item_count() as f32 * self.line_height.as_f32().max(1.),
            desired_scroll: self.desired_scroll.clone(),
            // 单一来源：与编辑器 scroll_to_px 同一份「全文量程」。
            reach_px: self.reach_px(),
        };
        let sb = Scrollbar::vertical(&v)
            .mode(ScrollbarMode::Always)
            .viewport_from_layout()
            .track_markers(self.overview_markers(cx));
        div()
            .id("ce-vscrollbar-overlay")
            .debug_selector(|| "ce-vscrollbar-overlay".into())
            .absolute()
            .inset_0()
            .child(sb)
    }

    /// 横向滚动条叠层（Always 常显）。
    fn hscrollbar_overlay(&self) -> gpui::Stateful<gpui::Div> {
        div()
            .id("ce-hscrollbar-overlay")
            .debug_selector(|| "ce-hscrollbar-overlay".into())
            .absolute()
            .inset_0()
            .child(
                Scrollbar::horizontal(&self.h_handle.clone())
                    .mode(ScrollbarMode::Always)
                    .viewport_from_layout(),
            )
    }

    /// Sticky Scroll 钉头**祖先链**元素：视口顶部叠 `chain.len()` 行（每行 = 一个祖先
    /// 块头，外层在上、内层在下，占用 `链长 × 行高`），opaque 盖在内容叠层下方移出的
    /// 空带上。行**背景 = 编辑区背景**（`self.bg`，与正文逐字节一致，明暗双主题皆同）、
    /// 行间**无任何分隔线**；行文本 = 按该行真实 syntax token 配色的 `StyledText`
    /// （syntect/md 滤镜 + 括号覆色，与普通行 `build_rows` 同口径，见
    /// [`Self::sticky_row_styles`]）；每行左侧行号列**直接复用编辑区正式行号列元素**
    /// （[`number_element`] `w(gutter_width_px)`，含同款内边距/右对齐/箭头槽占位）→ 与
    /// 该行正常显示在 gutter 里的行号**逐像素对齐**（不再用近似宽度）；**整条钉头条带
    /// 最下沿**一条 1px 主题 border 细分隔线（钉头 ↘ 内容，不覆盖内容）。
    /// **每层可点击**跳回各自块头起始行（[`Self::sticky_row_mouse_down`]，按行号反查链）。
    /// 颜色/字体全走 `ui::theme`。
    fn sticky_chain_element(
        &mut self,
        chain: &[usize],
        view_h: f32,
        harea_w: f32,
        entity: Entity<CodeEditor>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> gpui::Stateful<gpui::Div> {
        let lh = self.line_height.as_f32().max(1.).min(view_h.max(0.));
        // 主题色/字体快照（在 `&mut self` 的准备阶段前取好；元素树构建阶段只读局部）。
        let nav_colors = ui::theme::Theme::global(cx).colors;
        let bg_col: Hsla = self.bg;
        let gutter_fg: Hsla = self.gutter_fg;
        let text_fg: Hsla = self.fg;
        let border_col: Hsla = nav_colors.border.into();
        let mono = self.mono.clone();
        let font_size = self.font_size;
        let char_width = self.char_width.as_f32().max(1.);
        let gutter_w = self.gutter_width_px.as_f32();
        let gv = GutterView {
            line_height: self.line_height,
            mono: mono.clone(),
            font_size,
            fg: gutter_fg,
            active_fg: text_fg,
        };
        let total_h = chain.len() as f32 * lh;
        // Sticky Long 块头：未落地时调度背景高亮（有主窗口任务在途则本轮跳过，避免互相顶替）。
        for &h in chain {
            self.schedule_long_hl_sticky_if_idle(h, cx);
        }
        // 整链一次性取好「行号 + 文本 + 语法段」（`&mut self`；完成后只读局部建树）。
        // 超长钉头行：走与普通行同一横向窗口化（`long_line_window`，视口宽 = 文本区
        // 可视宽、hscroll=0）→ 只裁剪可见子串 + 样式段同步裁剪/平移后再 char_align，
        // 绝不让整行 100k+ 文本进 `StyledText` 整形；短行（window=None）原样整行直送。
        let prepared: Vec<(usize, SharedString, Vec<(Range<usize>, HighlightStyle)>)> = chain
            .iter()
            .map(|&h| {
                let styles = self.sticky_row_styles(h);
                let line = self.buffer.line_view(h);
                let line_ref = line.as_ref();
                let (text, aligned) = if let Some(win) = long_line_window(
                    line_ref,
                    0.0,
                    harea_w.max(0.),
                    char_width,
                    &mono,
                    font_size,
                    None,
                    window,
                ) {
                    let LongLineWindow { bytes, .. } = win;
                    let cropped = SharedString::from(&line_ref[bytes.clone()]);
                    let aligned = crop_highlights_to_window(line_ref, styles.as_slice(), &bytes);
                    (cropped, aligned)
                } else {
                    let aligned = char_align_highlights(line_ref, styles.as_slice());
                    (SharedString::from(line_ref), aligned)
                };
                (h, text, aligned)
            })
            .collect();
        let rows = prepared
            .into_iter()
            .enumerate()
            .map(|(i, (header, text, aligned))| {
                let styled = StyledText::new(text).with_highlights(aligned);
                div()
                    .id(format!("ce-sticky-row-{i}"))
                    .debug_selector(move || format!("ce-sticky-row-{i}"))
                    .absolute()
                    .top(px(i as f32 * lh))
                    .left(px(0.))
                    .right(px(0.))
                    .h(px(lh))
                    .flex()
                    .overflow_hidden()
                    .cursor_pointer()
                    .on_mouse_down(
                        MouseButton::Left,
                        window.listener_for(&entity, move |ed, e, w, cx| {
                            ed.sticky_row_mouse_down(e, w, cx, i)
                        }),
                    )
                    .child(
                        // 行号列 = `gutter_width_px` 宽的盒子，内嵌**正式 gutter 行号元素**
                        // （`number_element`：无底色/无箭头，行号右缘钉在
                        // `gutter_w − 右内边距 − 箭头槽`）→ 与编辑区序号逐像素对齐。
                        div()
                            .debug_selector(|| "ce-sticky-row-number".into())
                            .w(px(gutter_w))
                            .child(number_element(Some(header), None, None, false, &gv)),
                    )
                    .child(
                        // 文本区：行号列之后开始（= 正文内容列起点），语法 token 配色。
                        div()
                            .debug_selector(|| "ce-sticky-row-text".into())
                            .flex_1()
                            .h_full()
                            .flex()
                            .items_center()
                            .overflow_hidden()
                            .font_family(mono.clone())
                            .text_size(font_size)
                            .text_color(text_fg)
                            .child(styled),
                    )
            })
            .collect::<Vec<_>>();
        div()
            .id("ce-sticky")
            .debug_selector(|| "ce-sticky".into())
            .absolute()
            .top(px(0.))
            .left(px(0.))
            .right(px(0.))
            .h(px(total_h))
            .bg(bg_col)
            .overflow_hidden()
            .children(rows)
            .child(
                // 整条钉头条带最下沿「发丝」细分隔线（钉头 ↘ 内容，不覆盖内容）。
                // 宽 0.5 逻辑像素 × 常见 2× 缩放 = 恰好 1 物理像素，HiDPI 不放大、1× 屏按半像素取整仍可见。
                div()
                    .debug_selector(|| "ce-sticky-bottom-line".into())
                    .absolute()
                    .bottom(px(0.))
                    .left(px(0.))
                    .right(px(0.))
                    .h(px(0.5))
                    .bg(border_col),
            )
    }

    /// 点击第 `index` 层钉头：跳回该层块头起始行（滚到视口顶 + 光标移到块头行首）——
    /// 该行成为视口顶行后自然不再钉住。事件 stop_propagation，不落到编辑区。
    fn sticky_row_mouse_down(
        &mut self,
        _e: &MouseDownEvent,
        _window: &mut Window,
        cx: &mut Context<Self>,
        index: usize,
    ) {
        if let Some(&h) = self.sticky_chain.get(index) {
            self.scroll_to_line(h);
            let ls = self.buffer.line_start(h);
            // set_selection_range 已统一收口同步查找锚点（不再重复显式调用）。
            self.set_selection_range(ls..ls, cx);
            cx.stop_propagation();
            cx.notify();
        }
    }

    /// 编辑区内查找卡片（Ctrl+F 打开 / Ctrl+H 展开替换）。VSCode 风格两行悬浮卡：
    /// 锚在**编辑区右上角内缘**（top 8 / right 滚动条宽+8），目标宽 419（可用宽不足
    /// 按 92% 与右锚让位 clamp，响应式隐藏 count / 替换动作 / prev+next）。
    /// - 折叠态（Ctrl+F 首开/重开）：高 33，仅第 1 行（查询输入内嵌 Aa/ab/.* chips
    ///   + 固定 69 计数 + 上一项/下一项 + 右上关闭）+ 左折叠箭头；
    /// - 展开态（Ctrl+H / 箭头）：高 62，第 2 行等宽替换输入 + 替换 / 全部替换文本钮；
    ///   只读隐藏折叠箭头与第 2 行（不是只禁用）；
    /// - 输入 wrapper 用 `code_block_bg`（亮/暗均与 `popover_bg` 有对比）+ 焦点环
    ///   `ui::focus_border_color`；无匹配错误红由 `FindOverlay::is_no_match` 纯谓词驱动。
    ///
    /// 键盘语义零改动：Enter/Shift+Enter/Escape 在 `on_key_down` 原样按键处理（用
    /// modifiers 区分 shift）——关键：此处**不挂 `on_action(&Enter)` 拦截**（gpui 键动作
    /// 先于 KeyDownEvent 派发，拦截会同时丢掉 Enter 导航与 Shift+Enter 的上一个，见旧
    /// render_find_bar 注释）。按钮只是附加鼠标通道，点击仍走同一套
    /// `find_step`/`close_find`（见 [`CodeEditor::find_btn_clicked`]），回焦输入框。
    ///
    /// 事件互斥（K15）：卡片自身 `on_mouse_down` stop——点卡片任意处（含按钮）不落
    /// 编辑区光标/不误触编辑；卡片**外**照常编辑文本。chips 额外 on_mouse_down stop
    /// 保护 Input 焦点/IME。既有 id（`find-bar`/`find-bar-input-wrap`/`find-count`/
    /// `find-prev-btn`/`find-next-btn`/`find-close-btn`/`find-replace-*`/toggle id）
    /// 保持稳定；新增 `find-toggle-replace-btn`/`find-replace-row`/input-host 探针 id
    /// 及无 id 的悬停提示小浮层（无 id → 无 hitbox → 不拦鼠标、不抢焦点）。
    fn render_find_card(
        &self,
        window: &mut Window,
        avail_w: f32,
        cx: &mut Context<Self>,
    ) -> gpui::Stateful<gpui::Div> {
        let status = self.find.status(self.buffer.version());
        let status_is_error = self.find.is_no_match(self.buffer.version());
        let input = self.find_input.clone();
        let replace_input = self.find_replace.clone();
        let colors = ui::theme::Theme::global(cx).colors;
        let layout = find_card_layout(avail_w);
        // 卡片底 = popover_bg；输入底色不能直接用 `colors.bg`（亮色 popover_bg == bg == #fff
        // 无对比）→ 取 `code_block_bg`：亮 #f5f5f5 vs #fff、暗 #262626 vs #333333 双侧对比；
        // 边框/文字/错误/悬停/禁用全走主题语义色（亮暗双主题可读，禁止裸色）。
        let card_bg: Hsla = colors.popover_bg.into();
        let input_bg: Hsla = colors.code_block_bg.into();
        let border: Hsla = colors.border.into();
        let fg: Hsla = colors.fg.into();
        let fg_muted: Hsla = colors.fg_muted.into();
        let fg_disabled: Hsla = colors.fg_disabled.into();
        let hover_fill: Hsla = colors.selected_bg.into();
        let error: Hsla = colors.error.into();
        // 悬浮阴影底色 = 主题 card_shadow（默认不透明黑，与旧散值 hsla(0,0,0,α) 逐通道同值）。
        let shadow_base: Hsla = colors.card_shadow.into();
        let replace_row_visible = self.find_replace_row_visible();
        // 聚焦边框：输入框持焦 → 主题 focus_ring（`ui::focus_border_color` 统一收敛）。
        let find_border = match input.as_ref() {
            Some(i) => {
                let fh = i.read(cx).focus_handle(cx);
                ui::focus_border_color(window, &fh, border, cx)
            }
            None => border,
        };
        let replace_border = match replace_input.as_ref() {
            Some(i) => {
                let fh = i.read(cx).focus_handle(cx);
                ui::focus_border_color(window, &fh, border, cx)
            }
            None => border,
        };

        // 卡片：右上角内缘（top 8 / right scrollbar+8），宽度目标 419（可用宽不足按 92%
        // 与右锚让位 clamp）；两行布局，左折叠箭头 / 右上关闭绝对定位。
        let card_right = ui::scrollbar::scrollbar_width() + px(FIND_CARD_EDGE_MARGIN);
        let mut card = div()
            .id("find-bar")
            .debug_selector(|| "find-bar".into())
            .absolute()
            .top(px(FIND_CARD_EDGE_MARGIN))
            .right(card_right)
            .w(px(layout.card_w))
            .flex()
            .flex_col()
            .gap(px(FIND_ROW_GAP))
            .pl(px(FIND_CARD_PAD_L))
            .pr(px(FIND_CARD_PAD_R))
            .pt(px(FIND_CARD_PAD_T))
            .pb(px(FIND_CARD_PAD_B))
            .bg(card_bg)
            .border_1()
            .border_color(border)
            .rounded_lg()
            // 悬浮阴影（弱单层，同 ui::tooltip 卡片）。
            .shadow(vec![
                gpui::BoxShadow::new(px(0.), px(2.), shadow_base.opacity(0.18)).blur_radius(px(8.)),
            ])
            // 点击卡片任意处不穿透到编辑区（移动光标）；Enter/Esc 已由输入框统一收敛
            // 为 Submit/Cancel 事件上抛（find_goto.rs 订阅处理），不再挂容器 on_key_down。
            .on_mouse_down(MouseButton::Left, cx.listener(Self::find_bar_mouse_down));

        // 第 1 行：①查询输入（内嵌 Aa/ab/.* chips）②固定 69 计数 ③上一项 ④下一项
        // （关闭按钮绝对定位在卡片右上，不占行内槽位）。
        let mut row1 = div()
            .flex()
            .items_center()
            .gap(px(FIND_ROW_GAP))
            .ml(px(FIND_ROW_MARGIN_L))
            .mr(px(FIND_ROW_MARGIN_R));
        let mut find_wrap = div()
            .id("find-bar-input-wrap")
            .debug_selector(|| "find-bar-input-wrap".into())
            .flex()
            .flex_none()
            .items_center()
            .w(px(layout.input_w))
            .h(px(FIND_INPUT_H))
            .pl(px(2.))
            .pr(px(2.))
            .rounded_md()
            .border_1()
            .border_color(find_border)
            .bg(input_bg)
            .overflow_hidden()
            .child(
                div()
                    .id("find-bar-input-host")
                    .debug_selector(|| "find-bar-input-host".into())
                    .flex()
                    .flex_1()
                    .min_w(px(0.))
                    .h(px(FIND_INPUT_INNER_H))
                    .items_center()
                    .child(
                        input
                            .map(|i| i.into_any_element())
                            .unwrap_or_else(|| div().into_any_element()),
                    ),
            );
        // 可选开关内嵌在查询输入右侧（sibling 置于 Input 之后 = 上层命中；点击 stop
        // propagation 不把焦点/鼠标事件漏进 Input，动作后统一回焦 find）。
        let mut chips = div().flex().flex_none().items_center().gap(px(2.));
        for toggle in [FindToggle::Case, FindToggle::WholeWord, FindToggle::Regex] {
            chips = chips.child(self.find_toggle_chip(toggle, &colors, cx));
        }
        find_wrap = find_wrap.child(chips);
        row1 = row1.child(find_wrap);
        if layout.show_count {
            row1 = row1.child(
                div()
                    .id("find-count")
                    .debug_selector(|| "find-count".into())
                    .flex()
                    .flex_none()
                    .items_center()
                    .justify_center()
                    .h(px(FIND_INPUT_H))
                    // 计数区固定宽 + 居中：状态文案宽窄不同（无匹配/i/N/扫描中…）不改变
                    // 行宽与卡片宽（卡片右锚 → 输入框文本不左右弹）。
                    .w(px(FIND_COUNT_W))
                    .px(px(2.))
                    .text_color(if status_is_error { error } else { fg_muted })
                    .text_size(px(12.))
                    .child(status),
            );
        }
        if layout.show_nav {
            for (btn, enabled) in [
                (FindBtn::Prev, self.find_btn_enabled(FindBtn::Prev)),
                (FindBtn::Next, self.find_btn_enabled(FindBtn::Next)),
            ] {
                row1 = row1.child(
                    self.find_icon_button(btn, enabled, fg, fg_disabled, hover_fill, cx),
                );
            }
        }
        card = card.child(row1);

        // 第 2 行（仅展开且非只读渲染；无动画直接显隐）：替换输入 + 替换 / 全部替换。
        if replace_row_visible {
            let mut row2 = div()
                .id("find-replace-row")
                .debug_selector(|| "find-replace-row".into())
                .flex()
                .items_center()
                .gap(px(FIND_ROW_GAP))
                .ml(px(FIND_ROW_MARGIN_L))
                .mr(px(FIND_ROW_MARGIN_R))
                .child(
                    div()
                        .id("find-replace-input-wrap")
                        .debug_selector(|| "find-replace-input-wrap".into())
                        .flex()
                        .flex_none()
                        .items_center()
                        .w(px(layout.input_w))
                        .h(px(FIND_INPUT_H))
                        .pl(px(2.))
                        .pr(px(2.))
                        .rounded_md()
                        .border_1()
                        .border_color(replace_border)
                        .bg(input_bg)
                        .overflow_hidden()
                        .child(
                            div()
                                .id("find-replace-input-host")
                                .debug_selector(|| "find-replace-input-host".into())
                                .flex()
                                .flex_1()
                                .min_w(px(0.))
                                .h(px(FIND_INPUT_INNER_H))
                                .items_center()
                                .child(
                                    replace_input
                                        .map(|i| i.into_any_element())
                                        .unwrap_or_else(|| div().into_any_element()),
                                ),
                        ),
                );
            if layout.show_replace_actions {
                let replace_allowed = self.find_replace_allowed();
                let replace_enabled = replace_allowed && !self.find.matches.is_empty();
                let replace_current_enabled = self.find_replace_current_ready();
                row2 = row2.child(self.find_replace_button(
                    "find-replace-btn",
                    "替换",
                    replace_current_enabled,
                    false,
                    &colors,
                    FIND_REPLACE_BTN_W,
                    cx,
                ));
                // FOLDRX（Task C）：大档「全部替换」后台扫描/提交进行中 → 按钮文案「替换中…」
                // + 整路置灰（单飞守卫本就防重复触发；后台完成/失败复位后下一帧恢复）。
                let replace_all_inflight = self.find_replace_all_inflight;
                let replace_all_label = if replace_all_inflight {
                    "替换中…"
                } else {
                    "全部替换"
                };
                row2 = row2.child(self.find_replace_button(
                    "find-replace-all-btn",
                    replace_all_label,
                    replace_enabled && !replace_all_inflight,
                    true,
                    &colors,
                    FIND_REPLACE_ALL_W,
                    cx,
                ));
            }
            card = card.child(row2);
        }

        // 左折叠箭头（非只读显示；只读隐藏整条替换线）：绝对定位在卡片左侧 18px 槽，
        // 行 ml17 + 卡 pl9 = 26 > 18 不压首项。
        if !self.readonly {
            let arrow_icon = if replace_row_visible {
                ui::icon::IconName::ChevronDown
            } else {
                ui::icon::IconName::ChevronRight
            };
            card = card.child(
                div()
                    .id("find-toggle-replace-btn")
                    .debug_selector(|| "find-toggle-replace-btn".into())
                    .absolute()
                    .left(px(0.))
                    .top(px(0.))
                    .bottom(px(0.))
                    .w(px(FIND_TOGGLE_ARROW_W))
                    .flex()
                    .items_center()
                    .justify_center()
                    .rounded(px(3.))
                    .cursor_pointer()
                    .hover(move |s| s.bg(hover_fill))
                    .child(
                        ui::icon::Icon::new(arrow_icon)
                            .size(px(14.))
                            .text_color(fg_muted),
                    )
                    .on_click(cx.listener(|this, _e, window, cx| {
                        this.find_toggle_replace_clicked(window, cx);
                    })),
            );
        }

        // 关闭按钮：绝对定位 top5 right4（行 mr25 + 卡 pr4 = 29 > close 4+22=26 不压按钮）。
        card = card.child(
            div()
                .absolute()
                .top(px(5.))
                .right(px(4.))
                .w(px(FIND_ICON_BTN))
                .h(px(FIND_ICON_BTN))
                .child(self.find_icon_button(
                    FindBtn::Close,
                    true,
                    fg,
                    fg_disabled,
                    hover_fill,
                    cx,
                )),
        );

        // 悬停提示小浮层：锚在**目标按钮盒上方居中**（按钮盒窗口坐标由 bounds_canvas
        // prepaint 记录，同音乐播放器 render_tooltip 姿势）；`deferred(anchored(Window))`
        // 绕过外层 pane_wrap overflow hidden，仅靠窗口 6px snap 防越界（不翻转）。
        // 无 id / 无 hitbox → 不拦鼠标、不抢焦点。
        if let Some(target) = self.find_tip.shown_target() {
            if let Some(b) = self.find_tip.shown_bounds() {
                let pos = point(b.center().x, px(b.origin.y.as_f32() - FIND_TIP_GAP_PX));
                let pill = div()
                    .debug_selector(|| "find-tip".into())
                    .bg(card_bg)
                    .border_1()
                    .border_color(border)
                    .rounded_lg()
                    .px_2()
                    .py_1()
                    .whitespace_nowrap()
                    .text_size(px(12.))
                    .text_color(fg_muted)
                    .child(target.tip_label().to_string());
                card = card.child(
                    deferred(
                        anchored()
                            .anchor(Anchor::BottomCenter)
                            .position(pos)
                            .snap_to_window_with_margin(Edges::all(px(6.)))
                            .child(pill),
                    )
                    .with_priority(120),
                );
            }
        }
        card
    }

    /// find 卡片开关 chip（Aa / ab / .*）：20×20 内嵌查询输入右侧。active = accent
    /// 18% 底 + 60% 边 + 前景色；hover/pressed/常态由纯函数 `find_toggle_colors` 派生。
    /// 点击 stop propagation 不扰动 Input 焦点/IME，动作后 `find_toggle_clicked` 回焦 find。
    fn find_toggle_chip(
        &self,
        toggle: FindToggle,
        colors: &ui::theme::ColorScheme,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let id = toggle.id();
        let on = toggle.is_on(&self.find);
        let base = super::find_goto::find_toggle_colors(on, false, false, colors);
        let hover = super::find_goto::find_toggle_colors(on, true, false, colors);
        let press = super::find_goto::find_toggle_colors(on, false, true, colors);
        let bounds_cell = self.find_tip.toggle_bounds_cell(toggle);
        div()
            .id(id)
            .debug_selector(move || id.to_string())
            .relative()
            .flex()
            .flex_none()
            .size(px(20.))
            .items_center()
            .justify_center()
            .rounded(px(3.))
            .border_1()
            .border_color(base.border)
            .cursor_pointer()
            .text_size(px(11.))
            .bg(base.bg)
            .text_color(base.fg)
            .child(toggle.label().to_string())
            .child(find_bounds_canvas(bounds_cell))
            .hover(move |s| s.bg(hover.bg).border_color(hover.border))
            .active(move |s| s.bg(press.bg).border_color(press.border))
            .on_hover(cx.listener(move |this, hovered, _window, cx| {
                this.find_toggle_hover(cx, toggle, *hovered);
            }))
            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
            .on_click(cx.listener(move |this, _e, window, cx| {
                this.find_toggle_clicked(window, cx, toggle);
            }))
    }

    /// find 卡片「替换 / 全部替换」文本按钮：22 高、固定宽；可用 = selected_bg 底 +
    /// hover/pressed accent 强调；禁用（只读/空查询/替换进行中）透明底 + 置灰。
    fn find_replace_button(
        &self,
        id: &'static str,
        label: &str,
        enabled: bool,
        all: bool,
        colors: &ui::theme::ColorScheme,
        width: f32,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let base = super::find_goto::find_replace_button_colors(enabled, false, false, colors);
        let hover = super::find_goto::find_replace_button_colors(enabled, true, false, colors);
        let press = super::find_goto::find_replace_button_colors(enabled, false, true, colors);
        div()
            .id(id)
            .debug_selector(move || id.to_string())
            .flex()
            .flex_none()
            .w(px(width))
            .h(px(22.))
            .items_center()
            .justify_center()
            .rounded(px(4.))
            .cursor_pointer()
            .text_size(px(12.))
            .bg(base.bg)
            .text_color(base.fg)
            .child(label.to_string())
            .when(enabled, |this| {
                this.hover(move |s| s.bg(hover.bg))
                    .active(move |s| s.bg(press.bg))
            })
            .on_click(cx.listener(move |this, _e, window, cx| {
                this.find_replace_clicked(window, cx, all);
            }))
    }

    /// find 卡片图标按钮（上一项/下一项/关闭）：22×22 容器 + 16px `ui::icon` 图标 +
    /// 悬停底色/提示 + 点击导航。禁态置灰文字、点击不动作（`find_btn_clicked` 守卫）；
    /// 关闭钮恒可用。点击导航后回焦输入框，按钮自身不抢键盘焦点。
    fn find_icon_button(
        &self,
        btn: FindBtn,
        enabled: bool,
        fg: Hsla,
        fg_disabled: Hsla,
        hover_fill: Hsla,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        // 悬停态由 `self.find_tip.hover` 派生（按钮内 hover 状态）。
        let hovered = self.find_tip.hovering_btn(btn);
        let id = btn.id();
        let icon_color = if enabled { fg } else { fg_disabled };
        let bounds_cell = self.find_tip.btn_bounds_cell(btn);
        // 事件（hover/click）先挂在本体元素上，`with_spring` 最后包装只做底色淡入
        // （对齐 ui::menu 同款顺序：事件监听留在内层元素，弹簧包装不改变命中/派发）。
        div()
            .id(id)
            .debug_selector(move || id.to_string())
            .relative()
            .flex()
            .flex_none()
            .size(px(FIND_ICON_BTN))
            .items_center()
            .justify_center()
            .rounded(px(4.))
            .cursor_pointer()
            .text_color(icon_color)
            .child(
                ui::icon::Icon::new(btn.icon_name())
                    .size(px(FIND_ICON_SIZE))
                    .text_color(icon_color),
            )
            .child(find_bounds_canvas(bounds_cell))
            .on_hover(cx.listener(move |this, hovered, _window, cx| {
                this.find_btn_hover(cx, btn, *hovered);
            }))
            .on_click(cx.listener(move |this, _e, window, cx| {
                this.find_btn_clicked(window, cx, btn);
            }))
            // 悬停底色淡入（对齐 ui::menu 同款 hover_spring），弹簧态按按钮 id 键控。
            .with_spring(
                format!("find-{id}-hover-bg"),
                ui::motion::hover_spring(if hovered { 1.0 } else { 0.0 }),
                move |d, v| d.bg(hover_fill.opacity(v)),
            )
    }

    /// find 条空白处点按：不穿透到编辑区（防止误把光标搬走）。
    fn find_bar_mouse_down(
        &mut self,
        _e: &MouseDownEvent,
        _window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        cx.stop_propagation();
    }

    /// 编辑区内跳转行卡片（Ctrl+G）。取代旧 shell 命令面板 GoToLine：一段紧凑悬浮卡片
    /// **顶部居中**（水平居中于编辑区，非整行通栏；不遮右上角 find 卡），含：
    /// ①输入框 ②内联提示区（钳制 / 非法 / 空）。圆角 + 边框 + 阴影，背景/边框/文字
    /// 全走 `ui::theme` 语义色（亮暗双主题可读）。
    ///
    /// 键盘语义：Enter = 立即 flush（取消防抖、当场跳转，卡片**不关**、输入框保持焦点）；
    /// Esc = 关闭（焦点归还编辑器）。点击卡片内部不穿透编辑区（on_mouse_down stop）；
    /// **点击卡片外**（含编辑区文本 / 滚动条）→ `on_mouse_down_out`（Capture 阶段按
    /// 「鼠标不在本卡 hitbox 内」触发）关闭卡片并还焦点，落点点击语义由编辑区
    /// `on_mouse_down` 照常处理（不吞事件）。
    ///
    /// 元素 id：`goto-card` / `goto-card-input` / `goto-card-hint`（新，稳定可测）。
    /// 链不变式：absolute 链不新增 relative 覆盖既有 absolute；卡片可与 find 卡（右上）
    /// 共存（id/命中原样）。
    fn render_goto_card(&self, _window: &mut Window, cx: &mut Context<Self>) -> gpui::Div {
        let input = self.goto_input.clone();
        let colors = ui::theme::Theme::global(cx).colors;
        // 悬浮卡片语义色：背景用「弹层卡」色（与编辑区底区分）、边框/文字/错误提示
        // 全走主题（亮暗双主题可读，禁止裸色）。
        let card_bg: Hsla = colors.popover_bg.into();
        let border: Hsla = colors.border.into();
        let fg_muted: Hsla = colors.fg_muted.into();
        let error: Hsla = colors.error.into();
        // 悬浮阴影底色 = 主题 card_shadow（默认不透明黑，与旧散值 hsla(0,0,0,α) 逐通道同值）。
        let shadow_base: Hsla = colors.card_shadow.into();
        // 内联提示文案（owned：`.when` 闭包内 child 需 'static）。
        let hint = self.goto.hint.clone();
        let is_err = self.goto.hint_error;

        // 卡片：顶部居中（外层通栏 absolute + flex 居中，无 id → 无 hitbox → 不拦鼠标、
        // 不抢焦点）；高度自适应内容；宽度紧凑自适。
        let mut card = div()
            .id("goto-card")
            .debug_selector(|| "goto-card".into())
            .flex()
            .items_center()
            .gap(px(6.))
            .pl(px(8.))
            .pr(px(8.))
            .py(px(3.))
            .bg(card_bg)
            .border_1()
            .border_color(border)
            .rounded_lg()
            // 悬浮阴影（弱单层，同 find 卡片）。
            .shadow(vec![
                gpui::BoxShadow::new(px(0.), px(2.), shadow_base.opacity(0.18)).blur_radius(px(8.)),
            ])
            // 点击卡片任意处不穿透到编辑区（不落光标）；点击卡片外（Capture 阶段按
            // hitbox 判定）关闭卡片；Enter/Esc 已由输入框统一收敛为 Submit/Cancel 事件
            // 上抛（find_goto.rs 订阅处理），不再挂容器 on_key_down。
            .on_mouse_down(MouseButton::Left, cx.listener(Self::goto_card_mouse_down))
            .on_mouse_down_out(cx.listener(Self::goto_card_mouse_down_out));

        // ①输入框（`ui::InputState`，IME/组合/UTF-16 依赖其既有实现，本任务不动）。
        card = card.child(
            div()
                .id("goto-card-input")
                .debug_selector(|| "goto-card-input".into())
                .w(px(120.))
                .h(px(24.))
                .child(
                    input
                        .map(|i| i.into_any_element())
                        .unwrap_or_else(|| div().into_any_element()),
                ),
        );
        // ②内联提示区（钳制 / 非法 / 空）：非法用错误色，其余次要前景。
        card = card.child(
            div()
                .id("goto-card-hint")
                .debug_selector(|| "goto-card-hint".into())
                .flex()
                .flex_none()
                .items_center()
                .h(px(24.))
                .px(px(2.))
                .text_size(px(12.))
                .text_color(if is_err { error } else { fg_muted })
                .whitespace_nowrap()
                .when(!hint.is_empty(), |this| this.child(hint.clone())),
        );

        // 外层：顶部通栏 absolute 定位 + 水平居中（无 id → 无 hitbox → 不拦鼠标）。
        div()
            .absolute()
            .top(px(8.))
            .left(px(0.))
            .right(px(0.))
            .flex()
            .justify_center()
            .child(card)
    }

    /// goto 卡片内部点按：不穿透到编辑区（防止误把光标搬走）。
    fn goto_card_mouse_down(
        &mut self,
        _e: &MouseDownEvent,
        _window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        cx.stop_propagation();
    }

    /// 点击卡片外（含编辑区文本 / 滚动条 / find 卡）：关闭卡片并还焦点编辑器；落点
    /// 点击语义由编辑区 `on_mouse_down` 照常处理（本钩子不 stop_propagation）。
    fn goto_card_mouse_down_out(
        &mut self,
        _e: &MouseDownEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.close_goto(window, cx);
    }
}

/// 把键盘/鼠标/输入 action 挂到核心元素上（keymap 由 `crate::actions::bind_input_keys`
/// 在 "Input" 上下文绑定，与菜单分发（dispatch_action Undo/Cut/…）共用同一套 handler）。
fn attach_input_actions(
    core: gpui::Stateful<gpui::Div>,
    entity: &Entity<CodeEditor>,
    window: &mut Window,
) -> gpui::Stateful<gpui::Div> {
    core.on_key_down(window.listener_for(entity, CodeEditor::on_key_down))
        .on_mouse_down(
            MouseButton::Left,
            window.listener_for(entity, CodeEditor::on_mouse_down),
        )
        // 拖选移动/收口改走窗口级监听（见 `EditorElement::paint`）：元素级
        // `on_mouse_move` 受 `hitbox.is_hovered` 门控，指针拖出编辑区/窗口外即收不到，
        // 无法做边缘自动滚动。元素级 on_mouse_up/on_mouse_up_out 保留为幂等兜底。
        .on_mouse_up(
            MouseButton::Left,
            window.listener_for(entity, CodeEditor::on_mouse_up),
        )
        // 拖出元素/窗口外松开（Capture 阶段、`!is_hovered`）→ 同样收口拖选态，防
        // `dragging` 残留（拖选生命周期终点之一，见 CodeEditor::cancel_mouse_drag）。
        .on_mouse_up_out(
            MouseButton::Left,
            window.listener_for(entity, CodeEditor::on_mouse_up_out),
        )
        // —— 输入 action（keymap 由 crate::actions::bind_input_keys 在 "Input" 上下文绑定，
        // 与菜单分发（dispatch_action Undo/Cut/…）共用同一套 handler ——
        .on_action(
            window.listener_for(entity, |ed: &mut CodeEditor, _: &MoveLeft, window, cx| {
                ed.arrow(false, -1, 0, window, cx);
                cx.stop_propagation()
            }),
        )
        .on_action(
            window.listener_for(entity, |ed: &mut CodeEditor, _: &MoveRight, window, cx| {
                ed.arrow(false, 1, 0, window, cx);
                cx.stop_propagation()
            }),
        )
        .on_action(
            window.listener_for(entity, |ed: &mut CodeEditor, _: &MoveUp, window, cx| {
                ed.arrow(false, 0, -1, window, cx);
                cx.stop_propagation()
            }),
        )
        .on_action(
            window.listener_for(entity, |ed: &mut CodeEditor, _: &MoveDown, window, cx| {
                ed.arrow(false, 0, 1, window, cx);
                cx.stop_propagation()
            }),
        )
        .on_action(
            window.listener_for(entity, |ed: &mut CodeEditor, _: &MoveHome, _w, cx| {
                ed.move_line_start(false, cx);
                cx.stop_propagation()
            }),
        )
        .on_action(
            window.listener_for(entity, |ed: &mut CodeEditor, _: &MoveEnd, _w, cx| {
                ed.move_line_end(false, cx);
                cx.stop_propagation()
            }),
        )
        .on_action(window.listener_for(
            entity,
            |ed: &mut CodeEditor, _: &SelectToStartOfLine, _w, cx| {
                ed.move_line_start(true, cx);
                cx.stop_propagation()
            },
        ))
        .on_action(window.listener_for(
            entity,
            |ed: &mut CodeEditor, _: &SelectToEndOfLine, _w, cx| {
                ed.move_line_end(true, cx);
                cx.stop_propagation()
            },
        ))
        .on_action(
            window.listener_for(entity, |ed: &mut CodeEditor, _: &MoveToStart, _w, cx| {
                ed.move_doc_start(false, cx);
                cx.stop_propagation()
            }),
        )
        .on_action(
            window.listener_for(entity, |ed: &mut CodeEditor, _: &MoveToEnd, _w, cx| {
                ed.move_doc_end(false, cx);
                cx.stop_propagation()
            }),
        )
        .on_action(
            window.listener_for(entity, |ed: &mut CodeEditor, _: &SelectToStart, _w, cx| {
                ed.move_doc_start(true, cx);
                cx.stop_propagation()
            }),
        )
        .on_action(
            window.listener_for(entity, |ed: &mut CodeEditor, _: &SelectToEnd, _w, cx| {
                ed.move_doc_end(true, cx);
                cx.stop_propagation()
            }),
        )
        .on_action(window.listener_for(
            entity,
            |ed: &mut CodeEditor, _: &MoveToPreviousWord, _w, cx| {
                ed.move_word_left(cx);
                cx.stop_propagation()
            },
        ))
        .on_action(window.listener_for(
            entity,
            |ed: &mut CodeEditor, _: &MoveToNextWord, _w, cx| {
                ed.move_word_right(cx);
                cx.stop_propagation()
            },
        ))
        .on_action(window.listener_for(
            entity,
            |ed: &mut CodeEditor, _: &SelectToPreviousWordStart, _w, cx| {
                ed.select_word_left(cx);
                cx.stop_propagation()
            },
        ))
        .on_action(window.listener_for(
            entity,
            |ed: &mut CodeEditor, _: &SelectToNextWordEnd, _w, cx| {
                ed.select_word_right(cx);
                cx.stop_propagation()
            },
        ))
        .on_action(window.listener_for(
            entity,
            |ed: &mut CodeEditor, _: &MovePageUp, window, cx| {
                ed.page(false, -1, window, cx);
                cx.stop_propagation()
            },
        ))
        .on_action(window.listener_for(
            entity,
            |ed: &mut CodeEditor, _: &MovePageDown, window, cx| {
                ed.page(false, 1, window, cx);
                cx.stop_propagation()
            },
        ))
        .on_action(
            window.listener_for(entity, |ed: &mut CodeEditor, _: &Backspace, _w, cx| {
                ed.backspace(cx);
                cx.stop_propagation()
            }),
        )
        .on_action(
            window.listener_for(entity, |ed: &mut CodeEditor, _: &Delete, _w, cx| {
                ed.delete_forward(cx);
                cx.stop_propagation()
            }),
        )
        .on_action(window.listener_for(
            entity,
            |ed: &mut CodeEditor, _: &DeleteToPreviousWordStart, _w, cx| {
                ed.backspace_word(cx);
                cx.stop_propagation()
            },
        ))
        .on_action(window.listener_for(
            entity,
            |ed: &mut CodeEditor, _: &DeleteToNextWordEnd, _w, cx| {
                ed.delete_word_forward(cx);
                cx.stop_propagation()
            },
        ))
        .on_action(
            window.listener_for(entity, |ed: &mut CodeEditor, _: &IndentInline, _w, cx| {
                ed.tab(false, cx);
                cx.stop_propagation()
            }),
        )
        .on_action(
            window.listener_for(entity, |ed: &mut CodeEditor, _: &OutdentInline, _w, cx| {
                ed.tab(true, cx);
                cx.stop_propagation()
            }),
        )
        .on_action(
            window.listener_for(entity, |ed: &mut CodeEditor, _: &SelectAll, _w, cx| {
                ed.select_all(cx);
                cx.stop_propagation()
            }),
        )
        .on_action(
            window.listener_for(entity, |ed: &mut CodeEditor, _: &Undo, _w, cx| {
                ed.undo(cx);
                cx.stop_propagation()
            }),
        )
        .on_action(
            window.listener_for(entity, |ed: &mut CodeEditor, _: &Redo, _w, cx| {
                ed.redo(cx);
                cx.stop_propagation()
            }),
        )
        .on_action(
            window.listener_for(entity, |ed: &mut CodeEditor, _: &Copy, window, cx| {
                ed.copy(window, cx);
                cx.stop_propagation()
            }),
        )
        .on_action(
            window.listener_for(entity, |ed: &mut CodeEditor, _: &Cut, window, cx| {
                ed.cut(window, cx);
                cx.stop_propagation()
            }),
        )
        .on_action(
            window.listener_for(entity, |ed: &mut CodeEditor, _: &Paste, window, cx| {
                ed.paste(window, cx);
                cx.stop_propagation()
            }),
        )
}

/// 行元素：文本 + 光标。行号 gutter 已是编辑区左侧固定叠层（见 render `gutter`），
/// 不放进本行，否则会跟随横向滚动容器一起被推走；文本从行左缘（叠层右缘）开始。
/// （超长行先经 `styled_row_text` 横向窗口化裁剪，再交 gpui 整形。）
/// 折叠行/光标行的整行底色**不在本行**——已拆到独立背景叠层
/// `CodeEditor::row_bg_overlay`（层级 = 标尺 < 行底色 < 括号竖线 < 文字/选区 < 行号，
/// 否则不透明整行底色会把跨行括号竖线盖住，见 `bracket_guides_stay_visible_...`）。
fn row_element(rd: &RowData, rv: &RowView, window: &mut Window) -> gpui::Div {
    // 超长行窗口化的文本起点：短行 = 0（整行从行左缘开始）；超长行 = 裁剪子串在
    // 行本地坐标的 x（真实前缀整形宽，见 `styled_row_text`）——横向滚动依赖该起点，
    // 否则左缘被裁的内容会错误地顶到行首。
    let (styled, text_x) = styled_row_text(rd, rv, window);
    div()
        .h(rv.line_height)
        .relative()
        .w_full()
        // 兜底：行高固定 = 一屏行高。即使某行字形宽一度超出内容宽（宽度单位估算
        // 永远只增不减、正常情况下不会），也绝不把溢出文本画到下一行去（否则行号
        // 错位、点击/光标重叠）。
        .overflow_hidden()
        .child(
            div()
                .absolute()
                .top(px(0.))
                .left(px(text_x))
                .h(rv.line_height)
                .font_family(rv.mono.clone())
                .text_size(rv.font_size)
                .child(styled),
        )
        .when(rd.caret.is_some(), |this| {
            this.child(
                div()
                    .absolute()
                    .debug_selector(|| "ce-caret".into())
                    .top(px(0.))
                    .left(px(rd.caret.unwrap_or(0.)))
                    .w(px(CARET_WIDTH_PX))
                    .h(rv.line_height)
                    .bg(rv.caret_color),
            )
        })
        // 折叠首行的「…」指示器：独立绝对定位元素（不进 StyledText，不污染行内
        // 测量），尾随在行文本之后，颜色用次要前景。
        .when(rd.folded.is_some(), |this| {
            let x = rd.folded.unwrap_or(0.);
            this.child(
                div()
                    .absolute()
                    .debug_selector(|| "ce-fold-marker".into())
                    .top(px(0.))
                    .left(px(x))
                    .h(rv.line_height)
                    .font_family(rv.mono.clone())
                    .text_size(rv.font_size)
                    .text_color(rv.fold_color)
                    .child("…"),
            )
        })
}

/// 超长行「横向窗口化」的触发下限（字节数）：短于它的行一律整行直送 `StyledText`，
/// 不做窗口截取（避免为收益可忽略的行走「字符→宽度」换算与 `layout_width` 调用）。
/// 有效触发阈值 = 行宽 > `可视窗宽 + 2×[`LONG_LINE_HVIEW_MARGIN_UNITS`] 余量`
/// （见 [`styled_row_text`]：行在 `x_right` 内放得下即回落整行，None）。
/// pub(crate)：`rows::build_rows` 用它预筛「可能深横滚的超长行」才建宽度索引。
pub(crate) const LONG_LINE_HVIEW_MIN_CHARS: usize = 128;

/// 渲染期「浅横滚不建整行宽度索引」的阈值（宽度单位，× 当前格宽 = px）。
///
/// 未达此阈值且该行尚无已缓存索引时，`build_rows` 不把 `RowData.widths` 传给
/// `long_line_window`，改走从行首扫描到 `x_right = hscroll + 可视宽 + 两侧余量`
/// 的有界路径（扫描字符数 ≈ 阈值 + 视口字符 + 2×余量，与整行长度无关）；避免
/// 小横移就同步物化每字符索引（超长行 O(行内字符数)）。超过阈值（深横滚）仍按
/// 原路径建/取 `RowWidthCache`；**已缓存索引无论 hscroll 大小都继续复用**
/// （`RowWidthCache` 语义不变，回到浅横滚也不丢深滚快道）。256 格 ≈ 默认字号下
/// ~2k px，仍远小于典型整行字符数。
pub(crate) const LONG_LINE_WIDTH_INDEX_MIN_HSCROLL_UNITS: f32 = 256.0;

/// 超长行「横向窗口化」的可视窗两侧**过扫余量**（宽度单位，× 格宽 = px）：
/// 裁剪左/右缘都取「可视窗 ± 余量」，再按**真实字形宽**（`layout_width`）落字符边界。
/// 作用：①横滚时新字符提前入窗被整形（不出现“滚到边缘才突然出现”）；②Tab/emoji
/// 等真实宽度大于单位估算的字符不会被边界截缺；③边界上的亚像素字形足够充裕。
pub(crate) const LONG_LINE_HVIEW_MARGIN_UNITS: usize = 32;

/// 整行前缀宽索引的**行长上限**（字节）：超过此长度的行拒绝物化稠密索引
/// （`RowWidthCache::get_or_build_line` 在建之前早退），防超大单行按每字节 ~8B
/// 物化索引造成数百 MB 分配；此类行走有界前缀扫描 / O(1) 估算回退。
pub(crate) const LONG_LINE_WIDTH_INDEX_MAX_LINE_BYTES: usize = 2 * 1024 * 1024;

/// Long/Extreme 行前缀**直接扫描**的字节预算：`row_x_for_byte` /
/// `row_closest_index_for_x` 从行首扫描时最多消费这么多字节；预算内不建/不取稠密
/// 索引（防点击浅列或计算浅光标触发整行索引分配），超出预算且行在上限内才回退到
/// `RowWidthCache` 的整行索引。
pub(crate) const LONG_LINE_DIRECT_SCAN_BUDGET_BYTES: usize = 64 * 1024;

/// 超长行横滚窗口的截取结果（见 [`window_bytes_and_offset`]）。
#[derive(Clone, PartialEq, Debug)]
pub(crate) struct LongLineWindow {
    /// 截取字节区间（行内，两端均落在 UTF-8 字符边界——绝不劈开多字节字符/emoji）。
    pub(crate) bytes: Range<usize>,
    /// 截取子串左侧在**行本地坐标**的 x（px）= 前缀字符的真实整形宽（`layout_width`
    /// 逐字累加）——与 `row_layout`/光标 x 用的是同一真实字形宽口径：裁剪后文本与
    /// 光标/命中坐标严格对齐（CJK 全角按真实字形宽而非 2× 格宽近似，深滚无累积漂移）。
    pub(crate) offset_px: f32,
}

/// 超长行横向窗口化：行文本 + 合并后样式段 → 按「横向可视窗 ± 余量」截取子串进
/// `StyledText`（左/右被裁部分**不参与 shape**），样式段同步平移收窄（首尾 run 被
/// 截断则收窄范围、整体字节偏移减 `bytes.start`、裁剪边界外的 run 丢弃）。
///
/// - 仅对超过 [`LONG_LINE_HVIEW_MIN_CHARS`] **且**行宽超出可视窗（含余量）的行走
///   窗口化：短行/未超窗行走 `window_bytes_and_offset` 返回 `None` → 原样整行直送，
///   零额外开销（只多做一次长度判断与单位换算）。
/// - 窗口按当前 `hscroll`（渲染期快照于 `RowView`）现算，每次横滚都随重绘更新；
///   不给窗口/偏移加缓存层（任务约束），成本 = 一次「0 → 窗口右缘」的逐字宽累加
///   （≤ 可视窗 + 2×余量字符数，与行总长无关的算术，远低于整行 shape）。
/// - **深横滚快道**：超长行且已横滚（`build_rows` 预建了每字符前缀宽索引
///   [`RowCumWidths`]，随 `rd.widths` 传入）时，走 `window_bytes_and_offset_with_widths`
///   的二分路径——起点/偏移/终点直接由索引定位，每帧不再重扫 O(hscroll) 前缀
///   （minified JS/JSON 等的每帧 O(前缀) 扫描，见 `window_bytes_and_offset_with_widths`）。
/// - 返回 `(StyledText, 左偏移 px)`；`row_element` 用偏移定位子串，保持滚动几何。
fn styled_row_text(rd: &RowData, rv: &RowView, window: &mut Window) -> (StyledText, f32) {
    let text = rd.content.text.as_ref();
    // 超长行先算横向窗口再处理样式：窗口命中时只对**裁剪后的子串 + 相交的少量样式段**
    // 做字符边界对齐（`crop_highlights_to_window`），避免先对整行（可能 200k+ 字节、
    // 大量 run）排序/全量对齐的每帧成本；短行/未超窗（window=None）保持原整行路径。
    if let Some(win) = long_line_window(
        text,
        rv.hscroll_px,
        rv.harea_w,
        rv.char_width,
        &rv.mono,
        rv.font_size,
        rd.widths.as_deref(),
        window,
    ) {
        let (bytes, offset_px) = tab_safe_crop_for_render(
            text,
            win,
            rd.widths.as_deref(),
            &rv.mono,
            rv.font_size,
            window,
        );
        let cropped = SharedString::from(&text[bytes.clone()]);
        let aligned = crop_highlights_to_window(text, rd.highlights(), &bytes);
        return (StyledText::new(cropped).with_highlights(aligned), offset_px);
    }
    // 咽喉点兜底：`rd.highlights()` 是行内字节区间（md 滤镜 / syntect 缓存 / 选区合并
    // 后），编辑→重析后行文本变短或区间按字节切进 CJK/emoji 多字节字符内部时，gpui
    // `StyledText::with_highlights` 的 `is_char_boundary(run.end)` debug_assert 会崩
    // （`elements/text.rs`，dev 构建 panic）。这里把每个段吸收到行文本的字符边界、
    // 钳入行尾、空段丢弃、段间不重叠——`StyledText` 永不看到坏区间。
    let highlights = char_align_highlights(text, rd.highlights());
    (
        StyledText::new(rd.content.text.clone()).with_highlights(highlights),
        0.,
    )
}

/// 超长行横向窗口化的「计算侧」公共入口（`styled_row_text` 与测试探针共用，保证
/// 测试走的就是生产同一条路径）：行文本 + 当前横滚/可视宽/格宽 + 字体 → 窗口子串。
/// 阈值/余量/右缘判据集中于此（见 `window_bytes_and_offset`）。
pub(crate) fn long_line_window(
    text: &str,
    hscroll_px: f32,
    harea_w: f32,
    char_width: f32,
    mono: &SharedString,
    font_size: Pixels,
    widths: Option<&RowCumWidths>,
    window: &mut Window,
) -> Option<LongLineWindow> {
    if text.len() <= LONG_LINE_HVIEW_MIN_CHARS
        || harea_w <= 0.
        || char_width <= 0.
        || !char_width.is_finite()
    {
        return None;
    }
    let margin_px = LONG_LINE_HVIEW_MARGIN_UNITS as f32 * char_width;
    let x_left = (hscroll_px - margin_px).max(0.);
    let x_right = (hscroll_px + harea_w + margin_px).max(x_left + 1.);
    let mut char_w = real_char_width_memo(window, mono, font_size);
    window_bytes_and_offset_with_widths(text, x_left, x_right, &mut char_w, widths)
}

/// 超长行裁剪窗口若含 `\t`，DirectWrite 在裁剪子串内从 0 重置制表位，会丢失窗口
/// 起点的行绝对制表位相位。返回「安全前缀」起点：行首，或窗口起点前最后一个 Tab
/// 的结束字节（该处绝对 x 必为 tab_advance 整数倍，子串内 Tab 展开相位与整行一致）。
/// 无 Tab / 起点已在行首或紧邻 Tab 后（相位天然对齐）→ None。
pub(crate) fn tab_safe_crop_start(text: &str, bytes: &Range<usize>) -> Option<usize> {
    let start = bytes.start.min(text.len());
    let end = bytes.end.min(text.len()).max(start);
    if start == 0 || !text[start..end].contains('\t') {
        return None;
    }
    match text[..start].rfind('\t') {
        Some(tab) => {
            let safe = tab + 1;
            (safe < start).then_some(safe)
        }
        None => Some(0),
    }
}

/// [`tab_safe_crop_start`] 的 RopeSlice 版：零拷贝反向扫窗口起点前的最后一个 Tab
/// （只扫到上一个 Tab/行首为止，不物化整行字符串）。
pub(crate) fn tab_safe_crop_start_rope(line: RopeSlice<'_>, bytes: &Range<usize>) -> Option<usize> {
    let start = bytes.start.min(line.len());
    let end = bytes.end.min(line.len()).max(start);
    if start == 0 || !line.slice(start..end).chars().any(|ch| ch == '\t') {
        return None;
    }
    let mut pos = start;
    let mut rev = line.chars_at(start).reversed();
    while let Some(ch) = rev.next() {
        pos -= ch.len_utf8();
        if ch == '\t' {
            let safe = pos + 1;
            return (safe < start).then_some(safe);
        }
    }
    Some(0)
}

/// 扫描 `line[..end_byte]` 的行本地前缀真实宽（Tab 走行绝对制表位；与 `RowCumWidths`
/// 逐位同口径）。仅在裁剪窗口含 Tab 且尚无宽度索引时可忽略地补算安全前缀偏移。
pub(crate) fn line_prefix_x_scan(
    line: &str,
    end_byte: usize,
    mut char_w: impl FnMut(char) -> f32,
) -> f32 {
    let end_byte = end_byte.min(line.len());
    let mut x = 0.0f32;
    let mut base = 0.0f64;
    let mut tab_advance: Option<f32> = None;
    for (byte, ch) in line.char_indices() {
        if byte >= end_byte {
            break;
        }
        let w = if ch == '\t' {
            let ta = match tab_advance {
                Some(ta) => ta,
                None => {
                    let ta = char_w('\t');
                    tab_advance = Some(ta);
                    ta
                }
            };
            char_advance_at(ch, base, ta, ta)
        } else {
            char_w(ch)
        };
        if w > 0.0 {
            x += w;
            base += w as f64;
        }
    }
    x
}

/// 渲染侧裁剪窗口的 Tab 相位修正：窗口含 Tab 时把裁剪起点前推到安全前缀并返回
/// 该前缀的行本地 x（`StyledText` 从该处整形后 Tab 展开与整行绝对列一致）；
/// 无 Tab/已对齐时原样返回 `win`。正常无 Tab 超长行零额外扫描。
pub(crate) fn tab_safe_crop_for_render(
    text: &str,
    win: LongLineWindow,
    widths: Option<&RowCumWidths>,
    mono: &SharedString,
    font_size: Pixels,
    window: &mut Window,
) -> (Range<usize>, f32) {
    let LongLineWindow { bytes, offset_px } = win;
    let Some(safe) = tab_safe_crop_start(text, &bytes) else {
        return (bytes, offset_px);
    };
    let safe_offset = match widths {
        Some(w) => w.x_at_byte(safe),
        None => {
            let mut char_w = real_char_width_memo(window, mono, font_size);
            line_prefix_x_scan(text, safe, &mut char_w)
        }
    };
    (safe..bytes.end, safe_offset)
}

/// 持久字形前进宽缓存的键空间上限：每项 = (WindowTextSystem 身份, 字体族, 字号,
/// FontId) → 一张字符宽表。窗口/测试常新建 WindowTextSystem，FIFO/LRU 封顶防跨会话
/// 无界累积；每项内 ASCII 128 槽 + 非 ASCII 有界 HashMap（见 [`AdvanceTable`]）。
const ADVANCE_CACHE_MAX_KEYS: usize = 8;
/// 单键非 ASCII 字符宽表条目上限（防极端多语言语料把 thread-local 表撑大；超限后
/// 仅当前闭包内局部缓存，见 [`real_char_width_memo`]，数值语义不变）。
const ADVANCE_CACHE_MAX_NON_ASCII: usize = 8192;

/// 字符 → 前进宽持久表。ASCII 用定长数组（热路径零哈希），非 ASCII 用 HashMap。
/// 未计算槽为 `None`；写入值严格等于 `TextSystem::layout_width(font_id, font_size, ch)`
/// （含 Tab/CJK/emoji/组合符/零宽字符的真实字形宽，不做单位估算）。
struct AdvanceTable {
    ascii: [Option<f32>; 128],
    non_ascii: HashMap<char, f32>,
}

impl AdvanceTable {
    fn new() -> Self {
        Self {
            ascii: [None; 128],
            non_ascii: HashMap::new(),
        }
    }

    fn get(&self, ch: char) -> Option<f32> {
        if ch.is_ascii() {
            self.ascii[ch as usize]
        } else {
            self.non_ascii.get(&ch).copied()
        }
    }

    fn insert(&mut self, ch: char, w: f32) {
        if ch.is_ascii() {
            self.ascii[ch as usize] = Some(w);
        } else if self.non_ascii.len() < ADVANCE_CACHE_MAX_NON_ASCII
            || self.non_ascii.contains_key(&ch)
        {
            self.non_ascii.insert(ch, w);
        }
    }
}

/// 一项缓存条目：`ts` 以 `Weak` 持有旧 WindowTextSystem 的分配（保持地址唯一、防
/// ABA 复用；淘汰时随条目释放），比较身份用 `Weak::as_ptr == Arc::as_ptr`。任何
/// 键分量变化（不同窗口/TextSystem、字体族字符串、字号 bits、解析后的 FontId）都
/// 不命中 → 自动新建条目，杜绝跨字体/跨字号/跨窗口陈旧命中。
struct AdvanceCacheEntry {
    ts: Weak<gpui::WindowTextSystem>,
    mono: SharedString,
    font_size_bits: u32,
    font_id: gpui::FontId,
    table: Rc<RefCell<AdvanceTable>>,
    last_used: u64,
}

impl AdvanceCacheEntry {
    fn matches(
        &self,
        ts_ptr: *const gpui::WindowTextSystem,
        mono: &SharedString,
        font_size_bits: u32,
        font_id: gpui::FontId,
    ) -> bool {
        self.font_size_bits == font_size_bits
            && self.font_id == font_id
            && self.mono == *mono
            && Weak::as_ptr(&self.ts) == ts_ptr
    }
}

struct AdvanceCacheStore {
    entries: Vec<AdvanceCacheEntry>,
    clock: u64,
}

impl Default for AdvanceCacheStore {
    fn default() -> Self {
        Self {
            entries: Vec::new(),
            clock: 0,
        }
    }
}

thread_local! {
    /// 单线程 UI 路径的持久字符宽表（按窗口 TextSystem 指针 + 字体族 + 字号 + FontId
    /// 区分，有界）；跨线程互不共享，窗口/测试间不串用。键变化即不命中重建。
    static ADVANCE_CACHE: RefCell<AdvanceCacheStore> =
        RefCell::new(AdvanceCacheStore::default());
}

// 测试计数：(实际调用 `layout_width` 的次数, 命中持久表次数)。
#[cfg(test)]
thread_local! {
    static ADVANCE_CACHE_TEST_COUNTS: Cell<(u64, u64)> = Cell::new((0, 0));
}

#[cfg(test)]
fn advance_test_note_layout_call() {
    ADVANCE_CACHE_TEST_COUNTS.with(|c| {
        let (calls, hits) = c.get();
        c.set((calls + 1, hits));
    });
}

#[cfg(test)]
fn advance_test_note_cache_hit() {
    ADVANCE_CACHE_TEST_COUNTS.with(|c| {
        let (calls, hits) = c.get();
        c.set((calls, hits + 1));
    });
}

/// 测试探针：返回本线程 `(layout_width 实际调用次数, 持久表命中次数)`。
#[cfg(test)]
pub(crate) fn test_advance_cache_stats() -> (u64, u64) {
    ADVANCE_CACHE_TEST_COUNTS.with(|c| c.get())
}

/// 测试探针：清空本线程持久字符宽表并复位计数（隔离各测试/强制重新验证 miss）。
#[cfg(test)]
pub(crate) fn test_reset_advance_cache() {
    ADVANCE_CACHE.with(|c| c.borrow_mut().entries.clear());
    ADVANCE_CACHE_TEST_COUNTS.with(|c| c.set((0, 0)));
}

fn advance_table_for(
    ts: &Arc<gpui::WindowTextSystem>,
    mono: &SharedString,
    font_size: Pixels,
    font_id: gpui::FontId,
) -> Rc<RefCell<AdvanceTable>> {
    let font_size_bits = font_size.as_f32().to_bits();
    let ts_ptr = Arc::as_ptr(ts);
    ADVANCE_CACHE.with(|cache| {
        let mut cache = cache.borrow_mut();
        // 清掉已销毁窗口的条目（Weak 仅用于钉住地址身份与防 ABA；窗口已死即可释放）。
        cache.entries.retain(|e| e.ts.strong_count() > 0);
        cache.clock = cache.clock.wrapping_add(1);
        let tick = cache.clock;
        if let Some(entry) = cache
            .entries
            .iter_mut()
            .find(|e| e.matches(ts_ptr, mono, font_size_bits, font_id))
        {
            entry.last_used = tick;
            return entry.table.clone();
        }
        let table = Rc::new(RefCell::new(AdvanceTable::new()));
        cache.entries.push(AdvanceCacheEntry {
            ts: Arc::downgrade(ts),
            mono: mono.clone(),
            font_size_bits,
            font_id,
            table: table.clone(),
            last_used: tick,
        });
        while cache.entries.len() > ADVANCE_CACHE_MAX_KEYS {
            let oldest = cache
                .entries
                .iter()
                .enumerate()
                .min_by_key(|(_, e)| e.last_used)
                .map(|(i, _)| i)
                .unwrap_or(0);
            cache.entries.remove(oldest);
        }
        table
    })
}

/// DirectWrite 制表位推进纯函数（与 `expand_tab_stops_in_layout` 同一公式）：
/// `next_stop = ceil(base / tab_advance) * tab_advance`，`push = next_stop - base`；
/// 已恰在档位（`push <= 1e-3`）仍强制前进一整档。内部用 f64 累加基数，避免长行
/// f32 前缀累加漂移把「恰在档位」误判成越过档位。`tab_advance <= 0`/非有限 → 0。
pub(crate) fn tab_stop_advance(base: f64, tab_advance: f64) -> f64 {
    if !(tab_advance > 0.0) || !tab_advance.is_finite() || !base.is_finite() {
        return 0.0;
    }
    let next_stop = (base / tab_advance).ceil() * tab_advance;
    let mut push = next_stop - base;
    if push <= 1e-3 {
        push = tab_advance;
    }
    push
}

/// 单字符在行内位置 `base` 处的横向前进量：普通字符 = `char_width`（`layout_width`
/// 真实宽）；Tab 走 [`tab_stop_advance`]（`tab_advance` 来自 `layout_width('\t')`）。
/// `tab_advance <= 0`/非有限时回落普通字符宽（通常同为 0 → 不推进，保持 cum 单调）。
pub(crate) fn char_advance_at(
    ch: char,
    base: f64,
    char_width: f32,
    tab_advance: f32,
) -> f32 {
    if ch != '\t' {
        return char_width;
    }
    if !(tab_advance > 0.0) || !tab_advance.is_finite() {
        return char_width.max(0.0);
    }
    tab_stop_advance(base, tab_advance as f64) as f32
}

/// 生产侧「逐字真实宽」oracle（`long_line_window` / [`RowCumWidths`] 构建 / 浅滚扫描
/// 共用同一 `TextSystem::layout_width` 口径；[`real_char_width_memo`] 是其闭包外壳）。
/// 首次遇到某字符才调用 `layout_width`（不预计算未用字符），值逐位等于旧实现。
/// 内部两级缓存：
/// - `table`：跨闭包/跨帧持久表（键 = WindowTextSystem 身份 + `mono` + `font_size`
///   + `FontId`，有界；任一分量变化即不命中新表）；
/// - `local_ascii` / `local_other` / `last`：闭包/本次构建局部快表，使一次构建内每个
///   不同字符最多触碰一次持久表、重复字符零 `RefCell` 借用/零查表。
struct RealCharWidth {
    ts: Arc<gpui::WindowTextSystem>,
    font_id: gpui::FontId,
    font_size: Pixels,
    table: Rc<RefCell<AdvanceTable>>,
    local_ascii: [Option<f32>; 128],
    local_other: HashMap<char, f32>,
    last: Option<(char, f32)>,
}

impl RealCharWidth {
    fn new(window: &mut Window, mono: &SharedString, font_size: Pixels) -> Self {
        let ts = window.text_system().clone();
        let font_id = ts.resolve_font(&gpui::font(mono.clone()));
        let table = advance_table_for(&ts, mono, font_size, font_id);
        Self {
            ts,
            font_id,
            font_size,
            table,
            local_ascii: [None; 128],
            local_other: HashMap::new(),
            last: None,
        }
    }

    /// ASCII 字节的前进宽（局部表命中零借表；未命中查持久表/必要时调用 layout_width）。
    fn width_ascii(&mut self, byte: u8) -> f32 {
        let idx = byte as usize;
        if let Some(w) = self.local_ascii[idx] {
            return w;
        }
        let cached = self.table.borrow().ascii[idx];
        let w = match cached {
            Some(w) => {
                #[cfg(test)]
                advance_test_note_cache_hit();
                w
            }
            None => {
                let w = self
                    .ts
                    .layout_width(self.font_id, self.font_size, byte as char)
                    .as_f32();
                #[cfg(test)]
                advance_test_note_layout_call();
                self.table.borrow_mut().ascii[idx] = Some(w);
                w
            }
        };
        self.local_ascii[idx] = Some(w);
        w
    }

    fn width(&mut self, ch: char) -> f32 {
        if ch == '\t' {
            // Tab 的横向推进取决于当前位置（制表位），不是固定逐字宽；这里只取持久表里的
            // `layout_width('\t')` 作为 tab_advance，绕过 `last` 连续同字备忘。
            return self.width_ascii(b'\t');
        }
        if let Some((lc, lw)) = self.last
            && lc == ch
        {
            return lw;
        }
        let w = if ch.is_ascii() {
            self.width_ascii(ch as u8)
        } else if let Some(&w) = self.local_other.get(&ch) {
            w
        } else {
            let cached = self.table.borrow().get(ch);
            let w = match cached {
                Some(w) => {
                    #[cfg(test)]
                    advance_test_note_cache_hit();
                    w
                }
                None => {
                    let w = self
                        .ts
                        .layout_width(self.font_id, self.font_size, ch)
                        .as_f32();
                    #[cfg(test)]
                    advance_test_note_layout_call();
                    self.table.borrow_mut().insert(ch, w);
                    w
                }
            };
            self.local_other.insert(ch, w);
            w
        };
        self.last = Some((ch, w));
        w
    }

    /// 行内位置 `base` 处的单字符前进量：Tab 直接查持久表 `layout_width('\t')` 作
    /// tab_advance（绕过 `last` 连续同字备忘）并走位置相关制表位推进；其余同 `width`。
    fn advance_at(&mut self, ch: char, base: f64) -> f32 {
        if ch == '\t' {
            let tab_advance = self.width_ascii(b'\t');
            char_advance_at(ch, base, tab_advance, tab_advance)
        } else {
            self.width(ch)
        }
    }
}

/// 生产侧「逐字真实宽」闭包（`long_line_window` / 命中窗口扫描等共用同一 `RealCharWidth`
/// oracle）：持有的 `Arc<WindowTextSystem>` 克隆与 `window` 借用解耦，返回后调用方
/// 仍可继续用 `&mut Window` 做 `shape_line` 等操作。
pub(crate) fn real_char_width_memo(
    window: &mut Window,
    mono: &SharedString,
    font_size: Pixels,
) -> impl FnMut(char) -> f32 + use<> {
    let mut oracle = RealCharWidth::new(window, mono, font_size);
    move |ch: char| -> f32 { oracle.width(ch) }
}

/// 深横滚快道的「每字符前缀真实宽」扁平索引（由 [`build_row_cum_widths`] 一次物化，
/// 跨帧缓存于 `RowWidthCache`、随 `RowData.widths` 传入渲染）。
///
/// - `cum[i]` = 前 `i` 个字符的**真实渲染宽**和（`cum.len() == 字符数+1`、`cum[0]==0`）；
/// - `byte_offs[i]` = 第 `i` 个字符起点的**字节偏移**（与 `cum` 平行、同长，落到 UTF-8
///   字符边界；u32 存以省内存，行 > 4 GiB 时不建索引回落逐字扫描）；
/// - 零宽字符（组合符等 `w<=0`）不推进 `cum`——与逐字扫描的 `w <= 0.0 → continue`
///   逐位一致，故二分定位结果与扫描等价。
///
/// 宽度单调不减 → 起点/终点的「首个越过阈值」都可在 `cum` 上二分（O(log 字符数)），
/// 起点偏移直接读 `cum[s]`（= 前缀真实宽，与扫描累加同值），把超长行深横滚每帧的
/// 「0 → 右缘」O(前缀) 逐字布局查询降为 O(log + 可视窗) 量级（minified 行收益最大）。
pub(crate) struct RowCumWidths {
    pub(crate) cum: Vec<f32>,
    pub(crate) byte_offs: Vec<u32>,
}

impl RowCumWidths {
    /// 行总真实宽（px）。
    pub(crate) fn total_width(&self) -> f32 {
        self.cum.last().copied().unwrap_or(0.0)
    }

    /// 行内容字节长（索引末尾的字节偏移）。
    pub(crate) fn line_byte_len(&self) -> usize {
        self.byte_offs.last().copied().unwrap_or(0) as usize
    }

    /// 索引常驻堆内存估算（字节）：`RowWidthCache` 全局字节预算淘汰使用。
    pub(crate) fn heap_bytes(&self) -> usize {
        self.cum.len() * std::mem::size_of::<f32>()
            + self.byte_offs.len() * std::mem::size_of::<u32>()
    }

    /// 行内字节列 → 该字节起点的前缀真实宽（px）。
    ///
    /// - `byte_col <= 0` → `0`；`byte_col >= 行字节长` → 行总宽；
    /// - 字符边界 → 对应字符起点前缀宽（与整行 `x_for_index` 同值）；
    /// - 落在多字节字符内部 → 取所在字符起点（向下对齐字符边界，不劈字）。
    pub(crate) fn x_at_byte(&self, byte_col: usize) -> f32 {
        let Some(&total) = self.cum.last() else {
            return 0.0;
        };
        if byte_col == 0 {
            return self.cum[0];
        }
        let line_len = self.line_byte_len();
        if byte_col >= line_len {
            return total;
        }
        // 最后一个 `byte_offs <= byte_col` 的下标 = 所在字符起点下标。
        let idx = self
            .byte_offs
            .partition_point(|&off| off as usize <= byte_col)
            .saturating_sub(1);
        self.cum[idx.min(self.cum.len().saturating_sub(1))]
    }

    /// 行本地 x（px）→ 最近字符边界的字节偏移（与整行 `closest_index_for_x` 同口径：
    /// 边界中点平局取左；零宽字符同 x 取序列中最左的边界；越过行尾 → 行字节长）。
    pub(crate) fn byte_at_x(&self, x_px: f32) -> usize {
        let n = self.cum.len().saturating_sub(1);
        if n == 0 {
            return 0;
        }
        let idx = self.cum.partition_point(|&c| c < x_px);
        if idx == 0 {
            return 0;
        }
        if idx >= self.cum.len() {
            return self.line_byte_len();
        }
        let choose = if self.cum[idx] - x_px < x_px - self.cum[idx - 1] {
            idx
        } else {
            idx - 1
        };
        self.byte_offs
            .get(choose)
            .copied()
            .unwrap_or(0) as usize
    }
}

/// 按「字节偏移 + 字符」迭代器物化前缀宽索引（`&str::char_indices` / `RopeSlice` 共用）。
fn build_row_cum_widths_iter(
    line_len: usize,
    char_indices: impl Iterator<Item = (usize, char)>,
    char_w: &mut impl FnMut(char) -> f32,
) -> Option<RowCumWidths> {
    if line_len > u32::MAX as usize {
        return None; // u32 字节偏移溢出 → 回落逐字扫描
    }
    let mut cum = Vec::with_capacity(line_len.saturating_add(1));
    let mut byte_offs = Vec::with_capacity(cum.capacity());
    cum.push(0.0);
    byte_offs.push(0);
    let mut x = 0.0f32;
    // f64 精确前缀位置：用于制表位基数，避免长行 f32 累加漂移误判档位；cum 仍保持
    // 原 f32 逐字符累加顺序（与整行 shape/既有测试逐位一致）。
    let mut base = 0.0f64;
    let mut tab_advance: Option<f32> = None;
    for (byte, ch) in char_indices {
        let w = if ch == '\t' {
            // 泛型闭包可能把 '\t' 当固定单位宽（如 char_width_units=4）：此处取
            // char_w('\t') 作 tab_advance，再按当前位置算真实制表位推进。
            let char_width = char_w(ch);
            let ta = match tab_advance {
                Some(ta) => ta,
                None => {
                    tab_advance = Some(char_width);
                    char_width
                }
            };
            char_advance_at(ch, base, char_width, ta)
        } else {
            char_w(ch)
        };
        if w > 0.0 {
            x += w;
            base += w as f64;
        }
        cum.push(x);
        byte_offs.push((byte + ch.len_utf8()) as u32);
    }
    Some(RowCumWidths { cum, byte_offs })
}

/// 物化一行的前缀宽索引：按行文本逐字符用 `char_w`（生产 = TextSystem 真实字形宽，
/// 测试 = `char_width_units` 等宽度函数）累加一次，O(字符数)。偶发性的一次成本，
/// 之后深横滚窗口化每帧只 O(log + 视窗) 消费本索引。`None` = 行超 4GiB（u32 偏移
/// 溢出）或极短行无收益（外层另有长度门）。
pub(crate) fn build_row_cum_widths(
    text: &str,
    char_w: &mut impl FnMut(char) -> f32,
) -> Option<RowCumWidths> {
    build_row_cum_widths_iter(text.len(), text.char_indices(), char_w)
}

/// slice/迭代器版物化：直接消费 `RopeSlice`（零拷贝、不物化整行 `String`），语义与
/// [`build_row_cum_widths`] 逐位一致（同一 `char_w` 与累加顺序）。
#[allow(dead_code)] // 保留既有 API；生产真实宽快路径走 `build_row_cum_widths_real_chunks`
pub(crate) fn build_row_cum_widths_slice(
    line: RopeSlice<'_>,
    char_w: &mut impl FnMut(char) -> f32,
) -> Option<RowCumWidths> {
    build_row_cum_widths_iter(line.len(), line.char_indices(), char_w)
}

/// 生产侧真实宽快路径建索引：与 [`build_row_cum_widths_iter`] 同累加顺序/同
/// 字节偏移语义，但对 UTF-8 块走「ASCII 字节直查 [`RealCharWidth::width_ascii`]」，
/// 非 ASCII 才解码字符查同一 oracle（Tab/控制符/组合符/零宽字符等仍逐字取
/// `layout_width` 精确值，不做等宽/单位估算）。`line_len > u32::MAX` 时回落 `None`。
fn build_row_cum_widths_real_chunks<'a>(
    line_len: usize,
    chunks: impl Iterator<Item = &'a str>,
    oracle: &mut RealCharWidth,
) -> Option<RowCumWidths> {
    if line_len > u32::MAX as usize {
        return None;
    }
    let mut cum = Vec::with_capacity(line_len.saturating_add(1));
    let mut byte_offs = Vec::with_capacity(cum.capacity());
    cum.push(0.0);
    byte_offs.push(0);
    let mut x = 0.0f32;
    let mut base = 0.0f64;
    let mut byte = 0usize;
    for chunk in chunks {
        let bytes = chunk.as_bytes();
        let mut i = 0usize;
        while i < bytes.len() {
            let b = bytes[i];
            if b < 0x80 {
                let w = if b == b'\t' {
                    // ASCII 快路径特判 Tab：按当前位置走制表位推进（tab_advance 由持久
                    // 字形宽表 width_ascii(b'\t') 给出，不当固定逐字宽累加）。
                    oracle.advance_at('\t', base)
                } else {
                    oracle.width_ascii(b)
                };
                if w > 0.0 {
                    x += w;
                    base += w as f64;
                }
                byte += 1;
                cum.push(x);
                byte_offs.push(byte as u32);
                i += 1;
            } else {
                let ch = chunk[i..]
                    .chars()
                    .next()
                    .expect("RopeSlice/&str chunk 必为合法 UTF-8");
                let w = oracle.advance_at(ch, base);
                if w > 0.0 {
                    x += w;
                    base += w as f64;
                }
                let clen = ch.len_utf8();
                byte += clen;
                cum.push(x);
                byte_offs.push(byte as u32);
                i += clen;
            }
        }
    }
    Some(RowCumWidths { cum, byte_offs })
}

/// 生产侧建索引（`build_rows` 用）：等宽字体族 + 字号解析真实字形宽后建
/// [`RowCumWidths`]。与 `long_line_window` 的 `char_w` 同一 `layout_width` 口径；
/// ASCII 走字节快路径（同一持久字形宽 oracle），非 ASCII 仍逐字真实取宽。
#[allow(dead_code)] // 保留既有 API（测试/外部消费方）；生产路径走 RopeSlice 版
pub(crate) fn build_row_cum_widths_real(
    text: &str,
    mono: &SharedString,
    font_size: Pixels,
    window: &mut Window,
) -> Option<RowCumWidths> {
    let mut oracle = RealCharWidth::new(window, mono, font_size);
    build_row_cum_widths_real_chunks(text.len(), std::iter::once(text), &mut oracle)
}

/// [`build_row_cum_widths_real`] 的 `RopeSlice` 版：不物化整行 `String`，直接按
/// `buffer.text().slice_line(row)` 的 UTF-8 块与字节偏移建索引（ASCII 快路径 +
/// 同一持久字形宽 oracle；非 ASCII 精确逐字宽）。
pub(crate) fn build_row_cum_widths_real_slice(
    line: RopeSlice<'_>,
    mono: &SharedString,
    font_size: Pixels,
    window: &mut Window,
) -> Option<RowCumWidths> {
    let mut oracle = RealCharWidth::new(window, mono, font_size);
    build_row_cum_widths_real_chunks(line.len(), line.chunks(), &mut oracle)
}

/// 用 [`RowCumWidths`] 的二分路径定位横向窗口（结果与逐字扫描逐位等价，见
/// `window_bytes_and_offset_with_widths` 的推导）：
/// - 终点字符（排他）`e` = 首个 `cum[k] ≥ x_right` 的 `k`；若行尾恰切在右缘
///   （`e == n` 且 `cum[n] == x_right`，最后一个字符以右缘结束、其后整行都放得下）
///   → 回落 `None`（与扫描的「循环走完 → None」一致）；
/// - 起点字符 `s` = 首个 `cum[j] > x_left` 的 `j − 1`（该字符下沿越过 x_left，整字包含）；
/// - `offset_px = cum[s]`（起点前真实前缀宽）、字节区间 `byte_offs[s] .. byte_offs[e]`。
/// 未锁定左缘（整行窄于 x_left，`s` 不存在）→ 走扫描同款防御分支（`0 .. byte_offs[e]`）。
fn window_by_width_index(
    x_left: f32,
    x_right: f32,
    widths: &RowCumWidths,
) -> Option<LongLineWindow> {
    let cum = &widths.cum;
    let byte_offs = &widths.byte_offs;
    let n = cum.len().saturating_sub(1); // 字符数
    if n == 0 {
        return None;
    }
    // 终点（排他字符下标 e）与起点（字符下标 s），均在单调不减的 cum 上二分。
    let e = cum.partition_point(|&c| c < x_right); // 首个 cum ≥ x_right 的下标
    let e = (e <= n).then_some(e); // e==len → 整行 < x_right → 放得下 → None
    let s = {
        let j = cum.partition_point(|&c| c <= x_left); // 首个 cum > x_left 的下标
        (j > 0 && j <= n).then_some(j - 1) // 起点字符 = j−1；J==len → 未锁定左缘 → None
    };
    match (s, e) {
        (Some(s), Some(e)) if e > s && !(e == n && cum[n] == x_right) => Some(LongLineWindow {
            bytes: byte_offs[s] as usize..byte_offs[e] as usize,
            offset_px: cum[s],
        }),
        // 未锁定左缘（整行窄于 x_left）：终点命中处 = 前缀 + 偏移 0（扫描防御分支）。
        (None, Some(e)) if e > 0 => Some(LongLineWindow {
            bytes: 0..byte_offs[e] as usize,
            offset_px: 0.0,
        }),
        _ => None,
    }
}

/// 纯函数（核心窗口算法）：给定「每字符渲染宽度」`char_w`，求横向窗口的字节区间与
/// 左偏移。`x_left`/`x_right` = 行本地坐标的可见窗（含余量）。行程进入 `x_right`
/// 内被完整放下 → 返回 `None`（整行直送）；否则返回覆盖 `[x_left, x_right)` 的
/// 子串区间——起点取**第一个越过 `x_left` 右缘的字符**（部分可见的左缘字符整字
/// 包含，不劈字），终点排他（**第一个起点 ≥ `x_right` 的字符**，其前的整字都含），
/// 两端均落在 UTF-8 字符边界；`offset_px` = 前缀（`0..bytes.start`）真实宽累加。
///
/// 生产用 `text_system.layout_width` 真实字形宽；测试可用 `char_width_units` 等
/// 宽度函数驱动，验证 CJK/emoji/短行/空行等边界（字符列↔字节换算沿用
/// [`crate::buffer::char_width_units`] 同一宽度口径）。
// 仅测试直接消费（生产统一经 `window_bytes_and_offset_with_widths`）→ 按测试门控，
// 防非测试构建 dead_code 警告。
#[cfg(test)]
pub(crate) fn window_bytes_and_offset(
    text: &str,
    x_left: f32,
    x_right: f32,
    char_w: impl FnMut(char) -> f32,
) -> Option<LongLineWindow> {
    window_bytes_and_offset_with_widths(text, x_left, x_right, char_w, None)
}

/// [`window_bytes_and_offset`] 的**深横滚快道**：额外的 `widths` = 该行的前缀真实宽
/// 索引（[`RowCumWidths`]，由 `build_rows` 预建、随 `RowData.widths` 传入）。
///
/// - `widths = Some` 且 `x_left > 0`（已深横滚）→ 走 `window_by_width_index` 二分：
///   起点/终点/偏移直接由索引定位，**不再逐字重扫码前缀**——把每帧 O(hscroll) 的
///   `layout_width` 查询降为 O(log 字符数) 数组二分 + 视窗量级的 O(1) 读数。
/// - `widths = None` 或未横滚 → 回落下方**逐字扫描**（原实现，语义逐位不变）。
///
/// 两条路径结果**逐位等价**（宽度单调不减 → 累计宽在字符上二分成立）：起点 = 首个
/// 越过 x_left 右缘的整字、终点排他 = 首个起点 ≥ x_right 的字符、偏移 = 起点前真实
/// 前缀宽——CJK/emoji 多字节字符不被劈开（字节区间取自 `byte_offs[s..e]`，落字符
/// 边界）。
pub(crate) fn window_bytes_and_offset_with_widths(
    text: &str,
    x_left: f32,
    x_right: f32,
    mut char_w: impl FnMut(char) -> f32,
    widths: Option<&RowCumWidths>,
) -> Option<LongLineWindow> {
    if text.is_empty() || x_right <= x_left {
        return None;
    }
    // 深横滚快道：已具宽度索引 → 二分定位，不重扫前缀。
    if x_left > 0.0
        && let Some(w) = widths
    {
        return window_by_width_index(x_left, x_right, w);
    }
    // —— 逐字扫描（未深滚 / 无索引时语义不变；Tab 走位置相关制表位推进）——
    let mut x = 0.0f32;
    let mut base = 0.0f64;
    let mut tab_advance: Option<f32> = None;
    let mut byte = 0usize;
    let mut start_byte = 0usize;
    let mut start_x = 0.0f32;
    let mut started = x_left <= 0.0;
    for ch in text.chars() {
        let ch_byte = byte;
        byte += ch.len_utf8();
        // 本字符起点已在窗右之外 → 其前内容即窗口，本字符（及其后）不参与。
        if x >= x_right {
            return if started {
                Some(LongLineWindow {
                    bytes: start_byte..ch_byte,
                    offset_px: start_x,
                })
            } else {
                // 防御：尚未锁定左缘却已到右缘（异常宽度输入），回落整行前缀。
                Some(LongLineWindow {
                    bytes: 0..ch_byte,
                    offset_px: 0.0,
                })
            };
        }
        let w = if ch == '\t' {
            // 泛型闭包（含 real_char_width_memo）对 '\t' 返回 tab_advance；按当前位置
            // 换算制表位推进（与 build_row_cum_widths_iter/real_chunks 同一 helper）。
            let ta = match tab_advance {
                Some(ta) => ta,
                None => {
                    let ta = char_w('\t');
                    tab_advance = Some(ta);
                    ta
                }
            };
            char_advance_at(ch, base, ta, ta)
        } else {
            char_w(ch)
        };
        if w <= 0.0 {
            continue;
        }
        let x_after = x + w;
        if !started && x_after > x_left {
            start_byte = ch_byte;
            start_x = x;
            started = true;
        }
        if x_after > x_right {
            // 本字符起点在窗内、宽度越过右缘（部分可见）→ 整字包含后收尾。
            return if started {
                Some(LongLineWindow {
                    bytes: start_byte..byte,
                    offset_px: start_x,
                })
            } else {
                Some(LongLineWindow {
                    bytes: 0..byte,
                    offset_px: 0.0,
                })
            };
        }
        x = x_after;
        base += w as f64;
    }
    None
}

/// 长行横向窗口的样式段裁剪 + 对齐：给定整行文本、整行样式段（`RowData.highlights()`
/// 产出的升序、非重叠区间）与窗口字节区间，只取与窗口相交的段、收窄并平移到窗口子串
/// 坐标系，最后只对**裁剪子串 + 裁剪段**调用 [`char_align_highlights`]（吸收多字节
/// 字符内部边界、去重/不重叠）。
///
/// 与旧「先整行 `char_align_highlights`（排序/全量对齐）再 `shift_highlights`」相比：
/// 长行每帧不再对整行 run 排序/扫描——升序非重叠前提下 `partition_point` 二分定位首个
/// `end > window.start` 的段，只迭代与窗口相交的段（`start >= window.end` 即停）。
/// 窗口端点由 [`long_line_window`] 保证落在 UTF-8 字符边界；段端点若切进字符内部，
/// 由末尾 `char_align_highlights` 按裁剪子串吸收。
pub(crate) fn crop_highlights_to_window(
    text: &str,
    highlights: &[(Range<usize>, HighlightStyle)],
    window: &Range<usize>,
) -> Vec<(Range<usize>, HighlightStyle)> {
    let crop_start = window.start.min(text.len());
    let crop_end = window.end.min(text.len()).max(crop_start);
    if crop_start >= crop_end {
        return Vec::new();
    }
    let first = highlights.partition_point(|(r, _)| r.end <= crop_start);
    let mut shifted: Vec<(Range<usize>, HighlightStyle)> = Vec::new();
    for (r, style) in &highlights[first..] {
        if r.start >= crop_end {
            break;
        }
        let rs = r.start.max(crop_start) - crop_start;
        let re = r.end.min(crop_end) - crop_start;
        if re > rs {
            shifted.push((rs..re, *style));
        }
    }
    char_align_highlights(&text[crop_start..crop_end], &shifted)
}

/// 把整行（已对齐）样式段按窗口截取**平移收窄**：与 `[start, start+len)` 无关的段
/// 丢弃；首/尾被截断的段把越界部分裁掉；剩余段字节偏移整体减 `start`（落在窗口
/// 子串坐标系）。输出继续交给 [`char_align_highlights`] 做最终字符边界兜底。
/// `pub(super)`：A1 WordWrap 的 `build_rows_wrapped`（段切片）同模块复用。
pub(super) fn shift_highlights(
    runs: &[(Range<usize>, HighlightStyle)],
    crop_start: usize,
    crop_len: usize,
) -> Vec<(Range<usize>, HighlightStyle)> {
    let crop_end = crop_start + crop_len;
    let mut out = Vec::with_capacity(runs.len());
    for (r, style) in runs {
        if r.end <= crop_start || r.start >= crop_end {
            continue;
        }
        let rs = (r.start.max(crop_start) - crop_start).min(crop_len);
        let re = (r.end.min(crop_end) - crop_start).min(crop_len);
        if re > rs {
            out.push((rs..re, *style));
        }
    }
    out
}

/// 把「着色/滤镜段 +（可重叠的）选区底色」合并为**非重叠、总量不超订**的连续
/// 样式段，供 `StyledText` 使用。输入已是最终 `HighlightStyle`（`build_rows` 里
/// syntect 的 `(Range, Hsla)` 已转成仅 `color` 的样式；Markdown 滤镜直接产出完整
/// 富样式：加粗 / 斜体 / 删除线 / 淡化 / 底色）。
///
/// 决不能把选区（通常横跨多个语法段）作为**重叠**的独立 highlight 附在语法段
/// 后面：gpui `StyledText::compute_runs` 假定 highlight 互不重叠（`text.rs` 里
/// 逐段按全长入 run，重叠会令 run 总长 > 行字节长），而 `shape_text` 消费到行尾
/// 即停 → 尾部的选区整段被丢弃（选中底色不显示，表现为“语法高亮文件无法鼠标
/// 选择”，同字节的 .txt/.md 因无语法段而正常）。
///
/// 这里把 0..行尾 按「样式段边界 ∪ 选区边界」切成连续单元，逐单元：取覆盖该单元
/// 的首个样式段的**完整样式**（color/weight/italic/strike/fade/背景），选区覆盖则
/// 覆盖 `background_color`。产出严格递增、不重叠、每段都在行内，run 总量恰为各
/// 覆盖区间之和 ≤ 行字节长。
pub(crate) fn merge_highlights(
    runs: &[(Range<usize>, HighlightStyle)],
    sel: Option<Range<usize>>,
    sel_bg: Hsla,
    word_layers: &[(Range<usize>, Hsla)],
) -> Vec<(Range<usize>, HighlightStyle)> {
    // 收集所有切分边界：样式段边界 ∪ 选区边界 ∪ word 层边界。
    let mut bounds: Vec<usize> =
        Vec::with_capacity(runs.len() * 2 + sel.as_ref().map_or(0, |_| 2) + word_layers.len() * 2 + 3);
    for (r, _) in runs {
        let s = r.start.min(r.end);
        let e = r.end.max(r.start);
        if e <= s {
            continue;
        }
        bounds.push(s);
        bounds.push(e);
    }
    if let Some(s) = &sel
        && s.end > s.start
    {
        bounds.push(s.start);
        bounds.push(s.end);
    }
    for (r, _) in word_layers {
        let s = r.start.min(r.end);
        let e = r.end.max(r.start);
        if e > s {
            bounds.push(s);
            bounds.push(e);
        }
    }
    bounds.sort_unstable();
    bounds.dedup();

    let mut out: Vec<(Range<usize>, HighlightStyle)> = Vec::new();
    // 双指针归并：`bounds`、`runs`、`word_layers` 均升序（后两者互不重叠），`ri`/`wi`
    // 随 `a` 单调前进——每段只需跳到「首个 end > a」的 run/层，整段线性 O(边界总数)。
    // 行级窗口裁剪由调用方（`row_word_layers` 逐可见逻辑行现扫后按段窗口切）在传参前
    // 完成，这里不再重复。
    let mut ri = 0usize;
    let mut wi = 0usize;
    for (i, a) in bounds.iter().copied().enumerate() {
        let Some(&b) = bounds.get(i + 1) else { break };
        if b <= a {
            continue;
        }
        while ri < runs.len() && runs[ri].0.end <= a {
            ri += 1;
        }
        while wi < word_layers.len() && word_layers[wi].0.end <= a {
            wi += 1;
        }
        let mut style = HighlightStyle::default();
        // 跳过 `end <= a` 后，`runs[ri]` 即首个可能覆盖 [a, b) 的段：`start < b` 则覆盖
        // （runs 非重叠 ⇒ 其后段起点更大，不可能更早覆盖本单元）。
        if let Some((r, s)) = runs.get(ri)
            && r.start < b
        {
            style = *s;
        }
        if sel.as_ref().is_some_and(|s| a >= s.start && b <= s.end) {
            style.background_color = Some(sel_bg);
        }
        // word 层：与选区同理但**后置**——覆盖本单元则底色改为 word 色；但**不盖过真实
        // 选区**：选中单元保留选区色，词未选中部分与 peer 保留同词底色（2026-12-08 用户
        // 决策）。word 层互不重叠 → 首个 end > a 者即唯一可能覆盖本单元的层。
        if let Some((wl, bg)) = word_layers.get(wi)
            && wl.start < b
            && wl.end > a
            && !sel.as_ref().is_some_and(|s| a >= s.start && b <= s.end)
        {
            style.background_color = Some(*bg);
        }
        if style != HighlightStyle::default() {
            out.push((a..b, style));
        }
    }
    out
}

/// 通用版 `merge_highlights`：叠加**一组**（互不重叠、升序）overlay 段，每段覆盖
/// `background_color`（`merge_highlights` 只支持单个选区的特化；find 高亮层有多段、
/// 两种底色：当前命中/其余匹配）。
///
/// 输入：`runs`（非重叠、升序，含既有语法/选区合并结果）与 `overlays`（非重叠、升序）
/// 均按字节区间切单元，产出严格递增、不重叠、每段都在行内的合并结果。overlay 只改
/// 底色，其余样式保留 base run 的。
pub(crate) fn merge_multi_highlights(
    runs: &[(Range<usize>, HighlightStyle)],
    overlays: &[(Range<usize>, HighlightStyle)],
) -> Vec<(Range<usize>, HighlightStyle)> {
    if overlays.is_empty() {
        return runs.to_vec();
    }
    // 收集所有切分边界：样式段边界 ∪ overlay 边界。
    let mut bounds: Vec<usize> = Vec::with_capacity(runs.len() * 2 + overlays.len() * 2 + 2);
    for (r, _) in runs {
        let s = r.start.min(r.end);
        let e = r.end.max(r.start);
        if e <= s {
            continue;
        }
        bounds.push(s);
        bounds.push(e);
    }
    for (r, _) in overlays {
        let s = r.start.min(r.end);
        let e = r.end.max(r.start);
        if e <= s {
            continue;
        }
        bounds.push(s);
        bounds.push(e);
    }
    bounds.sort_unstable();
    bounds.dedup();

    let mut out: Vec<(Range<usize>, HighlightStyle)> = Vec::new();
    let mut ri = 0usize;
    let mut oi = 0usize;
    for (i, a) in bounds.iter().copied().enumerate() {
        let Some(&b) = bounds.get(i + 1) else { break };
        if b <= a {
            continue;
        }
        while ri < runs.len() && runs[ri].0.end <= a {
            ri += 1;
        }
        while oi < overlays.len() && overlays[oi].0.end <= a {
            oi += 1;
        }
        let mut style = HighlightStyle::default();
        if let Some((r, s)) = runs.get(ri)
            && r.start < b
        {
            style = *s;
        }
        // overlays 互不重叠：首个 `end > a` 者即唯一可能覆盖本单元的 overlay。
        if let Some((o, os)) = overlays.get(oi)
            && o.start < b
            && o.end > a
            && let Some(bg) = os.background_color
        {
            style.background_color = Some(bg);
        }
        if style != HighlightStyle::default() {
            out.push((a..b, style));
        }
    }
    out
}

/// 括号字符**前景色**叠层（括号文本着色，对齐 VS Code bracketPairColorization）：
/// 与 [`merge_multi_highlights`] 同构，但 overlay 是**单字节**字符 span（`col..col+1`）
/// 且只覆 `color`（`palette[depth % 3]`，与括号引导线同色池），bg/weight/italic/其余
/// span 保持 `base` 原样。输入 `base`（非重叠、升序，含语法/选区合并结果）与 `chars`
/// （按 line 内的 col 升序）均按字节区间切单元，产出严格递增、不重叠、每段都在行内。
///
/// find/选区叠层只改 bg → 不吞括号前景色（VSCode 口径：颜色与选中底色正交）。
pub(crate) fn merge_color_overrides(
    base: &[(Range<usize>, HighlightStyle)],
    chars: &[BracketChar],
    palette: &[Hsla; 3],
) -> Vec<(Range<usize>, HighlightStyle)> {
    if chars.is_empty() {
        return base.to_vec();
    }
    // 收集所有切分边界：样式段边界 ∪ 括号字符 span 边界。
    let mut bounds: Vec<usize> = Vec::with_capacity(base.len() * 2 + chars.len() * 2 + 2);
    for (r, _) in base {
        let s = r.start.min(r.end);
        let e = r.end.max(r.start);
        if e <= s {
            continue;
        }
        bounds.push(s);
        bounds.push(e);
    }
    for c in chars {
        bounds.push(c.col);
        bounds.push(c.col + 1);
    }
    bounds.sort_unstable();
    bounds.dedup();

    let mut out: Vec<(Range<usize>, HighlightStyle)> = Vec::new();
    let mut bi = 0usize;
    let mut ci = 0usize;
    for (i, a) in bounds.iter().copied().enumerate() {
        let Some(&b) = bounds.get(i + 1) else { break };
        if b <= a {
            continue;
        }
        while bi < base.len() && base[bi].0.end <= a {
            bi += 1;
        }
        while ci < chars.len() && chars[ci].col < a {
            ci += 1;
        }
        let mut style = HighlightStyle::default();
        if let Some((r, s)) = base.get(bi)
            && r.start < b
        {
            style = *s;
        }
        // chars 互不重叠（单字节升序）：首个 `col+1 > a` 者即唯一可能覆盖本单元的字符。
        if let Some(c) = chars.get(ci)
            && c.col < b
            && c.col + 1 > a
        {
            style.color = Some(palette[c.depth % 3]);
        }
        if style != HighlightStyle::default() {
            out.push((a..b, style));
        }
    }
    out
}

/// 把 `text` 上的一组样式段钳到 UTF-8 **字符边界**内（向前进位 + 钳入行尾，基元
/// [`crate::util::char_align_byte`]，与预览 `markdown::view::row::char_align_range`、
/// WYSIWYG `shape::runs_to_text_runs` 三处合一）、空段丢弃，并保持段间**互不
/// 重叠递增**（起点取 `max(对齐起点, 上一段终点)`、按 start 排序）。
///
/// 必要性：`StyledText::with_highlights` 在 gpui `elements/text.rs` 里有
/// `debug_assert!(text.is_char_boundary(run.start/end))`——编辑→重析后行文本变短、
/// 或上游（md 滤镜 / syntect 缓存 / 选区）按字节搬运的区间切进 CJK/emoji 多字节字符
/// 内部时，直接喂 `StyledText` 会在 dev 下 panic（用户实测「WYSIWYG 删除标题记号 →
/// 切换」即崩在 `run.end`）。本函数在 `styled_row_text` 的咽喉点兜底：返回的每个段
/// 都是合法边界内的不重叠段，越界 / 反向 / 中切字符的区间被吸收或丢弃。
pub(crate) fn char_align_highlights(
    text: &str,
    highlights: &[(Range<usize>, HighlightStyle)],
) -> Vec<(Range<usize>, HighlightStyle)> {
    // 快路径：输入已升序、互不重叠（`prev.end <= r.start`）、非空、且两端均在
    // `text` 内且落在 UTF-8 字符边界上——逐段 `char_align_byte` 恒等、`cursor` 不
    // 钳位、sort 无变化 ⇒ 输出逐字节等于输入克隆。样式合并/语法分片产物常态满足
    // 该前提，免每行 `sorted` Vec 分配 + O(n log n) 排序 + 逐段对齐扫描。
    let len = text.len();
    let mut prev_end = 0usize;
    let fast = highlights.iter().all(|(r, _)| {
        r.start <= r.end
            && r.start >= prev_end
            && r.end <= len
            && r.start < r.end
            && text.is_char_boundary(r.start)
            && text.is_char_boundary(r.end)
            && {
                prev_end = r.end;
                true
            }
    });
    if fast {
        return highlights.to_vec();
    }
    let mut sorted: Vec<&(Range<usize>, HighlightStyle)> = highlights.iter().collect();
    sorted.sort_by_key(|(r, _)| (r.start, r.end));
    let mut out: Vec<(Range<usize>, HighlightStyle)> = Vec::with_capacity(sorted.len());
    let mut cursor = 0usize;
    for (r, style) in sorted {
        let s = crate::util::char_align_byte(text, r.start).max(cursor);
        let e = crate::util::char_align_byte(text, r.end).max(s);
        if e <= s {
            continue;
        }
        out.push((s..e, *style));
        cursor = e;
    }
    out
}

/// 行号列渲染上下文（供 gutter 列表闭包只读捕获）。
struct GutterView {
    line_height: Pixels,
    mono: SharedString,
    font_size: Pixels,
    /// 行号常规色（`gutter_fg`，折叠/普通行灰显用）。
    fg: Hsla,
    /// 活动行（持焦光标行）行号强调色（= 编辑器主文字色 `self.fg`，主题驱动、
    /// 比 `gutter_fg` 亮）。
    active_fg: Hsla,
}

/// 行号单元格：行高与文本行一致，由共享 ListState 的第二个 `list()` 驱动 → 行号与
/// 文本行对齐、随滚动同步移动且不闪烁。`arrow` = 折叠指示箭头状态
/// （[`CodeEditor::fold_arrow_state`] 透传）：`Some(true)`=已折叠首行 → 右向「▸」；
/// `Some(false)`=候选起点 → 下向「▾」；`None`=不画。
///
/// `bg` = 光标行/折叠行整行高亮延伸到行号列时的单元格底色（`Some` 时铺满整格、
/// 兼顾行号+箭头槽；`None` 无底色）；`folded` = 该行是否折叠首行，决定底色
/// selector（折叠行 `ce-gutter-fold-bg` / 光标行 `ce-gutter-active-bg`，镜像文本侧
/// `ce-fold-row-bg`/`ce-active-line-bg` 的分叉命名）。**行号数字本身**在活动行
/// （有底色且非折叠行）用 `gv.active_fg`（主文字色）强调并挂
/// `ce-gutter-number-active`；其余行保持 `gv.fg` 与 `ce-gutter-number`。布局：
/// flex-grow 的**数字格**（内部 `justify_end` 右对齐）+ 固定宽**箭头槽**（恒占位）→
/// 无论有无箭头，数字右缘都钉在「gutter 右缘 − 右内边距 − 槽宽」，有箭头行不把行号
/// 左推、与无箭头行数字列对齐（避免真机「行号被挤/错位」回归）。
/// 行号元素。`ix` = 行号显示值（`None` = wrap 续段，空白不显示行号，C11；箭头/底色
/// 仍按格渲染保持一致高度）。`arrow` = 折叠箭头（`Some(true)` 右向「▸」/`Some(false)`
/// 下向「▾」/`None` 不画）。`bg` = 折叠/光标行整格底色；`folded` = 折叠首行 selector。
fn number_element(
    ix: Option<usize>,
    arrow: Option<bool>,
    bg: Option<Hsla>,
    folded: bool,
    gv: &GutterView,
) -> gpui::Div {
    let number = match ix {
        Some(ix) => SharedString::from((ix + 1).to_string()),
        None => SharedString::default(),
    };
    // 活动行 = 有底色且非折叠行（折叠行保持灰显在折叠底色上）。
    let active = bg.is_some() && !folded;
    let number_selector = if active {
        "ce-gutter-number-active"
    } else {
        "ce-gutter-number"
    };
    div()
        .h(gv.line_height)
        .flex()
        .items_center()
        .pl(px(GUTTER_LEFT_PAD_PX))
        .pr(px(GUTTER_RIGHT_PAD_PX))
        .text_color(gv.fg)
        .text_size(gv.font_size)
        .font_family(gv.mono.clone())
        // 光标行/折叠行高亮延伸到行号列：整格（含行号+箭头槽）铺同一底色；有底色时
        // 按行语义挂分叉 selector（折叠 `ce-gutter-fold-bg` / 光标 `ce-gutter-active-bg`）。
        .when_some(bg, |this, color| {
            let sel = if folded {
                "ce-gutter-fold-bg"
            } else {
                "ce-gutter-active-bg"
            };
            this.debug_selector(move || sel.into()).bg(color)
        })
        .child(
            div()
                .debug_selector(move || number_selector.into())
                .h_full()
                .flex()
                .flex_grow(1.0)
                .justify_end()
                .items_center()
                .text_color(if active { gv.active_fg } else { gv.fg })
                .child(number),
        )
        .child(
            div()
                .debug_selector(|| "ce-gutter-arrow-slot".into())
                .w(px(FOLD_ARROW_SLOT_PX))
                .flex()
                .items_center()
                .justify_end()
                .when(arrow.is_some(), |this| {
                    let glyph = if arrow == Some(true) { "▸" } else { "▾" };
                    this.child(div().debug_selector(|| "ce-fold-arrow".into()).child(glyph))
                }),
        )
}

/// 纵向滚动条的「确定性量程」句柄：内容高 = 行数 × 行高（固定），而不用
/// `ListState::max_offset_for_scrollbar()`——gpui 在布局宽度变化（长行末尾输入使
/// 内容宽逐帧变化）时会清空全部 size_hint，使后者瞬时坍缩，滚动条 thumb 表现为
/// “突然变长又变短”。
///
/// 恒走像素模型（固定窗口虚拟化下条目不预铺高度、summary 恒为 0，**完全不能**走
/// `scroll_px_offset_for_scrollbar`/`set_offset_from_scrollbar`——它们按 summary
/// 换算）。偏移读取与设置全部用「行数×行高」的像素模型：读/写 `desired_scroll`。
/// 量程永远正确，天然没有坍缩问题（F2/F3 的根治）。若未来恢复
/// `pixel_scroll=false`（小文档委托 ListState 的拖拽冻结逻辑），需重加
/// `start_drag`/`end_drag` 的 `scrollbar_drag_started/ended` 与 offset 回退分支。
#[derive(Clone)]
struct VerticalScrollHandle {
    state: ListState,
    content_width: f32,
    content_height: f32,
    /// 用户请求的竖向滚动（px，内容坐标）——与编辑器共享（`Rc<Cell<f32>>`）。
    /// 深跳占位期 thumb 用它显示目标（可能超出 ListState 实际可滚范围，Scrollbar
    /// 会把它夹到量程尾 = 「已到当前可滚底部」）；常规期恒等于 ListState 位置。
    /// 拖动滚动条也写它（新目标可落 ListState 的钳回由 `scroll_to` 承担）。
    desired_scroll: std::rc::Rc<Cell<f32>>,
    /// 拖动回钳上限 = 「已增长可滚范围」（px，与编辑器 [`CodeEditor::reach_px`]
    /// 同一来源：render 构造时快照）。量程增长中 thumb 拖动也到不了未增长的部分。
    reach_px: f32,
}

impl ScrollbarHandle for VerticalScrollHandle {
    fn viewport_bounds(&self) -> Bounds<Pixels> {
        self.state.viewport_bounds()
    }

    fn offset(&self) -> Point<Pixels> {
        // 用「用户请求位置」而非 ListState 实际滚动顶：深跳占位期 thumb 指示
        // 目标（超量程时 Scrollbar 夹到量程尾端）；常规期二者一致。
        point(px(0.), px(-self.desired_scroll.get()))
    }

    fn set_offset(&self, offset: Point<Pixels>) {
        let off = (-offset.y.as_f32()).max(0.).min(self.reach_px);
        // 拖动滚动条 = 写用户目标（desired_scroll，全文绝对坐标）。这里的 ListState
        // 是固定窗口内的相对坐标，不能直接 scroll_to 绝对 px——窗口重定位由 render
        // 每帧的 `apply_desired_to_window` 承担（O(窗口)，即时生效）。
        self.desired_scroll.set(off);
    }

    fn content_size(&self) -> gpui::Size<Pixels> {
        size(px(self.content_width), px(self.content_height))
    }
}

/// 包装元素：把内部 UI 委托给 gpui 布局/绘制，同时在 paint 阶段挂上
/// `hand_input`（IME/文本输入），并回写元素边界供坐标换算。
struct EditorElement {
    editor: Entity<CodeEditor>,
    inner: AnyElement,
}

impl EditorElement {
    fn new(editor: Entity<CodeEditor>, inner: AnyElement) -> Self {
        Self { editor, inner }
    }
}

impl IntoElement for EditorElement {
    type Element = Self;

    fn into_element(self) -> Self::Element {
        self
    }
}

impl Element for EditorElement {
    type RequestLayoutState = ();
    type PrepaintState = gpui::Hitbox;

    fn id(&self) -> Option<ElementId> {
        None
    }

    fn source_location(&self) -> Option<&'static std::panic::Location<'static>> {
        base::util::source_location()
    }

    fn request_layout(
        &mut self,
        _id: Option<&GlobalElementId>,
        _inspector_id: Option<&gpui::InspectorElementId>,
        window: &mut Window,
        cx: &mut App,
    ) -> (LayoutId, Self::RequestLayoutState) {
        // WY_TRACE breakdown：编辑器根元素布局请求段（`ViewElement::prepaint` 内
        // `layout_as_root` 的首步；与 `ed.render`/`ed.prepaint` 一起解释残差）。
        let _t_layout = crate::prof::begin_gated();
        let layout_id = self.inner.request_layout(window, cx);
        crate::prof::end_gated("ed.layout", _t_layout);
        (layout_id, ())
    }

    fn prepaint(
        &mut self,
        _id: Option<&GlobalElementId>,
        _inspector_id: Option<&gpui::InspectorElementId>,
        bounds: Bounds<Pixels>,
        _request_layout: &mut Self::RequestLayoutState,
        window: &mut Window,
        cx: &mut App,
    ) -> Self::PrepaintState {
        // WY_TRACE breakdown：编辑器 prepaint/布局段（元素 bounds 回写 + 内部树）。
        let _t_pp = crate::prof::begin();
        self.editor
            .update(cx, |editor, _| editor.element_bounds = bounds);
        // 编辑区 Normal hitbox：供窗口级滚轮监听按 gpui 遮挡语义门控
        // （`should_handle_scroll` 被浮层 `occlude()` 排除后不响应，同内建滚动容器）。
        let hitbox = window.insert_hitbox(bounds, gpui::HitboxBehavior::Normal);
        self.inner.prepaint(window, cx);
        crate::prof::end("ed.prepaint", _t_pp);
        hitbox
    }

    fn paint(
        &mut self,
        _id: Option<&GlobalElementId>,
        _inspector_id: Option<&gpui::InspectorElementId>,
        bounds: Bounds<Pixels>,
        _request_layout: &mut Self::RequestLayoutState,
        prepaint: &mut Self::PrepaintState,
        window: &mut Window,
        cx: &mut App,
    ) {
        // WY_TRACE：编辑器 paint 段（帧内 editor 自身绘制）+ 操作级实时计时结算——
        // 与 WyEditorElement::paint 同构，编辑/滚动/撤销重做在此以「开始→绘制完成」
        // 墙钟结算一行 OP 记录。
        let _t_paint = crate::prof::begin();
        crate::prof::paint_mark();
        // 首帧光栅预热（一次/进程）：先打热 DWrite 彩字管线再画任何文字——冷进程首次
        // COLR 彩字光栅失败 → emoji 变空白/方框且被 sprite_atlas 钉住。
        // 源码编辑区若先于预览/WYSIWYG 画文本，也必须先预热
        // `base::warm::warm_emoji_rasterizer`）。warm 实现自 P1 下沉到 base，
        // editor 不再依赖 markdown（后者在 `wysiwyg/warm.rs` 保留薄转发）。
        if !base::warm::warm_emoji_is_done() {
            base::warm::warm_emoji_rasterizer(window, "editor");
        }
        self.inner.paint(window, cx);
        let focus = self.editor.read(cx).focus_handle();
        window.handle_input(
            &focus,
            ElementInputHandler::new(bounds, self.editor.clone()),
            cx,
        );

        // 滚轮：在列表原生滚动之前拦截，把 Line 增量按「行高 × 3 行/格」折算成
        // 像素再滚动（原生 List 用 20px/行 → 一格只见 ~1 行，太慢）。touchpad 的
        // Pixels 增量原样透传。注册在 `inner.paint` 之后 → bubble 先于列表触发，
        // `stop_propagation` 使列表原生 handler 不会二次滚动。
        // 遮挡门控：编辑区 Normal hitbox 的 `should_handle_scroll` 与内建滚动容器/元素级
        // on_scroll_wheel 同语义——被浮层 `occlude()` 排除时不滚动（不穿透）。
        let editor = self.editor.clone();
        let scroll_hitbox = prepaint.id;
        window.on_mouse_event(move |event: &ScrollWheelEvent, phase, window, cx| {
            if phase != DispatchPhase::Bubble {
                return;
            }
            if !scroll_hitbox.should_handle_scroll(window) {
                return;
            }
            if !editor.read(cx).element_bounds.contains(&event.position) {
                return;
            }
            let (line_h, char_w) = editor.read(cx).scroll_factors();
            let (dx, dy) = match event.delta {
                ScrollDelta::Pixels(p) => (p.x.as_f32(), p.y.as_f32()),
                ScrollDelta::Lines(l) => {
                    // Windows 一格已送 Lines(y=±3)：行高×3 ≈ 3 行/格（标准手感）。
                    // 别再乘回 3，否则一格滚 ~9 行。
                    const LINES_PER_NOTCH: f32 = 1.0;
                    (
                        l.x * char_w * LINES_PER_NOTCH,
                        l.y * line_h * LINES_PER_NOTCH,
                    )
                }
            };
            editor.update(cx, |ed, cx| {
                if dy != 0. {
                    // 像素两段式：取反（正 dy=内容上移）→ scroll_to_px；小文档走 ListState。
                    ed.scroll_vertical(dy);
                }
                if dx != 0. {
                    ed.scroll_horizontal_px(dx);
                }
                cx.notify();
            });
            cx.stop_propagation();
        });
        // 拖选窗口级监听：不依赖 event.pressed_button（用 editor.dragging 真源），也不受
        // 元素 hitbox.is_hovered 门控——拖出编辑区/窗口外仍持续收到 move（Windows
        // SetCapture 带符号坐标）→ 边缘自动横/纵向滚动 + 继续扩选。不 stop_propagation。
        let move_editor = self.editor.clone();
        window.on_mouse_event(move |event: &MouseMoveEvent, phase, window, cx| {
            if phase != DispatchPhase::Bubble {
                return;
            }
            // 未在拖选态时零 update 早退（鼠标悬停/滚动条拖动/他层拖动都不触碰编辑器）。
            if !move_editor.read(cx).dragging {
                return;
            }
            move_editor.update(cx, |ed, cx| ed.on_mouse_move(event, window, cx));
        });
        // 拖选结束兜底（窗口级 Capture）：顶层叠层/菜单 stop_propagation 或窗口外松手
        // 使元素级 on_mouse_up/on_mouse_up_out 收不到时，先 flush 最后拖点再清 dragging。
        let up_editor = self.editor.clone();
        window.on_mouse_event(move |event: &MouseUpEvent, phase, window, cx| {
            if phase != DispatchPhase::Capture {
                return;
            }
            if !up_editor.read(cx).dragging {
                return;
            }
            up_editor.update(cx, |ed, cx| ed.on_window_mouse_up(event, window, cx));
        });
        crate::prof::end("ed.paint", _t_paint);
        // 操作级实时计时结算：本帧若含未结算操作（ed_edit/ed_undo/ed_redo/ed_scroll…），
        // 在此以「开始→绘制完成」的墙钟 + 帧内阶段 breakdown 落地一行 OP 记录。
        crate::prof::op_finish_after_paint();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::buffer::char_width_units;

    /// 把 `char_width_units`（空格=1/Tab=4/CJK=2）转成「每字符 px」驱动窗口算法——
    /// 与生产 `layout_width` 同一「字符→宽度」映射口径，纯算术、无需真实字体。
    fn units_w(ch: char) -> f32 {
        char_width_units(ch) as f32
    }

    /// 行网格吸附（单元）：顶就近吸附设备像素格、底 = 行顶 + 整行数×渲染行距
    /// floor(lh·sf)；顶/底都落设备格，底不越过原底。
    #[test]
    fn snap_guide_extent_snaps_to_row_grid() {
        // sf=2.0、lh=10.0 → 渲染行距 floor(10*2)=20。6 行块 h=60：
        // 顶 round(10.2*2=20.4)=20 → 10.0（向下取整 → 底不越过）；底 20+6*20=140。
        let (top, h) = CodeEditor::snap_guide_extent(10.2, 60.0, 10.0, 2.0);
        assert_eq!((top, h), (10.0, 60.0));
        assert_eq!(top * 2.0, 20.0, "(a) 顶在设备格");
        assert_eq!((top + h) * 2.0, 140.0, "(a) 底在设备格");
        assert!(
            (top + h) * 2.0 <= (10.2 + 60.0) * 2.0,
            "(b) 底不越过原底 140.4"
        );

        // .5 临界：round 半离开 0 → 顶 10.75*2=21.5 → 22 → 11.0；底 22+3*20=82。
        let (top, h) = CodeEditor::snap_guide_extent(10.75, 30.0, 10.0, 2.0);
        assert_eq!(top, 11.0, "round(21.5)=22");
        assert_eq!(h, 30.0);
        assert_eq!((top + h) * 2.0, 82.0, "(a) 底在设备格");

        // sf=1.0：整数输入零变化（常规/测试环境不动画）。
        assert_eq!(
            CodeEditor::snap_guide_extent(10.0, 20.0, 10.0, 1.0),
            (10.0, 20.0)
        );
    }

    /// 复刻本机真实数据：lh=43.077、sf=1.75（lh·sf=75.385 为小数）→ 渲染行距
    /// floor=75。6 行块（y=43.08,h=258.46）：顶 round(75.39)=75、底 75+6*75=525；
    /// 3 行块（h=129.23）：底 75+3*75=300——底落在 75 的行网格上、不越过原底。
    #[test]
    fn snap_guide_extent_lands_on_row_grid() {
        let lh = 43.077_f32;
        let sf = 1.75_f32;
        // 6 行块：y*sf=75.39 → 顶 75；rows=round(258.46/43.077)=6 → 底 525。
        let (gy, gh) = CodeEditor::snap_guide_extent(43.08, 258.46, lh, sf);
        assert_eq!(gy * sf, 75.0, "(a) 顶就近在设备格");
        assert_eq!((gy + gh) * sf, 525.0, "(c) 底 = 75 + 6*75 行网格");
        assert!(((gy + gh) * sf).fract() == 0.0, "(a) 顶/底都在设备格");
        assert!(
            (gy + gh) * sf <= (43.08 + 258.46) * sf,
            "(b) 不越过原底 527.695"
        );

        // 3 行块：底 75 + 3*75 = 300。
        let (gy, gh) = CodeEditor::snap_guide_extent(43.08, 129.23, lh, sf);
        assert_eq!(gy * sf, 75.0);
        assert_eq!((gy + gh) * sf, 300.0, "(c) 3 行档 = 75+3*75");
        assert!(
            (gy + gh) * sf <= (43.08 + 129.23) * sf,
            "(b) 不越过原底 301.54"
        );
    }

    /// 退化输入（`h` 极小，仅纯函数边界用例，真实路径 `h ≥ lh` 恒满足）：段占整行数
    /// 就近取整到 0 → `bottom_dev == top_dev` → `gh` 被 `.max(0)` 夹 0，不 panic。
    #[test]
    fn snap_guide_extent_clamps_degenerate_negative_height() {
        // rows = round(0.2/10)=0 → 底 == 顶 → gh 夹 0（不画反向/负高竖线）。
        let (top, gh) = CodeEditor::snap_guide_extent(10.75, 0.2, 10.0, 2.0);
        assert_eq!(top, 11.0, "顶仍就近吸附 10.75*2=21.5 → round 22 → 11.0");
        assert_eq!(gh, 0.0, "(d) rows=0 → gh 夹 0");
        assert!(gh >= 0.0, "不产生负高");
    }

    /// lh·sf 小数部分 >0.5 时，旧 floor 行距每行短 1px、底端累计不贴行（旧代码会短
    /// rows×1px）；rhtz（ceil(lh·sf−0.5)）与 taffy 同式 → 底恰贴「下一行顶」。
    /// lh=43.2、sf=1.75：lh·sf=75.6 → 吸附行距 76 设备px（旧 floor=75，每行短 1px）。
    #[test]
    fn snap_guide_extent_frac_above_half_lands_on_real_row_top() {
        let lh = 43.2_f32;
        let sf = 1.75_f32;
        let pitch = 76.0_f32 / sf; // rhtz 吸附行距（设备 76px；旧 floor 会 75px）。
        // 浅块：y=0、6 行。底 = 0 + 6·76 = 456（旧 floor 会 450，短 6 = rows×1px）。
        let (top, h) = CodeEditor::snap_guide_extent(0.0, 6.0 * pitch, lh, sf);
        assert!(
            ((top + h) * sf - 456.0).abs() < 0.01,
            "6 行 → 底 456 == 行6顶精确（旧 floor=450 短 1px/行）"
        );
        // 深块+滚动：y=10·pitch−1.3（= ct−top_vis=10 行、off=1.3、head=0）、6 行。
        // top_dev=round(10·76 − 1.3·1.75)=round(757.725)=758；底=758+6·76=1214==行cb顶。
        let y = 10.0 * pitch - 1.3;
        let (top2, h2) = CodeEditor::snap_guide_extent(y, 6.0 * pitch, lh, sf);
        assert_eq!(top2 * sf, 758.0, "顶就近吸附 758 设备px");
        assert!(
            ((top2 + h2) * sf - 1214.0).abs() < 0.01,
            "底 1214 == 行cb顶精确（旧 floor 会短 6px）"
        );
        assert!((h2 * sf - 456.0).abs() < 0.01, "段高 6 行 = 456 设备px");
        // 20 行：底 = 20·76 = 1520（旧 floor=1500，短 20px）。
        let (top3, h3) = CodeEditor::snap_guide_extent(0.0, 20.0 * pitch, lh, sf);
        assert!(
            ((top3 + h3) * sf - 1520.0).abs() < 0.01,
            "20 行 → 底 1520（旧 floor=1500 短 20px）"
        );
    }

    /// head/tail 非零（HEAD=TAIL=0.25·lh）时，段 y/h 含端点半行、经吸附后底仍落
    /// 「≥ 行cb顶、< 行cb底」区间、不越过渲染行界。段由 `bracket_guide_segments_flagged`
    /// 发射（y=(ct−top_vis)·pitch−off+head、h=(cb−ct)·pitch−head+tail，off=top_vis=0），
    /// head/tail 相互抵消于高 → h = 整行数×pitch；底 = round(y·sf) + rows·pitch_dev。
    #[test]
    fn snap_guide_extent_head_tail_bottom_stays_within_close_row() {
        let lh = 43.2_f32;
        let sf = 1.75_f32;
        // BRACKET_GUIDE_OPEN_HEAD_LINES / BRACKET_GUIDE_CLOSE_TAIL_LINES 现为 0.0/0.0；
        // 本用例手写 0.25 常数验证「非零端点半行」语义（与 config 常量无关的纯几何用例）。
        let head = 0.25_f32 * lh;
        let tail = 0.25_f32 * lh;
        let pitch = 76.0_f32 / sf;
        let (ct, cb) = (2.0_f32, 5.0_f32); // 段覆盖视觉行 2..5（3 行），闭行 = 行5
        let y = ct * pitch + head; // = (ct−top_vis)·pitch − off + head
        let h = (cb - ct) * pitch - head + tail; // 3·pitch（head/tail 抵消）
        let (top, gh) = CodeEditor::snap_guide_extent(y, h, lh, sf);
        // 底（设备px）推导：round(y·sf) = round(2·76 + 0.25·lh·sf) = round(152+18.9) = 171；
        // rows = round(3·pitch/pitch) = 3；底 = 171 + 3·76 = 399。行 cb(=5) 顶 = 5·76 = 380、
        // 底 = 6·76 = 456 → 399 ∈ [380, 456) 且不越过行 cb 底（旧 floor 行距会 375/450）。
        let bottom = (top + gh) * sf;
        assert!(
            (bottom - 399.0).abs() < 0.01,
            "非零 head/tail 底仍精确贴行网格 399"
        );
        assert!(
            bottom >= 380.0 && bottom < 456.0,
            "底落在行 cb(=5) 区间 [行顶 380, 行底 456)、不越过渲染行界：{bottom}"
        );
    }

    #[test]
    fn window_ascii_slices_by_columns() {
        let text = "x".repeat(200);
        // 窗 [50, 150)：逐字宽 1，起点 = 越过 50 右缘的首字符（x=50），终点排他 = 起点 ≥ 150。
        let w = window_bytes_and_offset(&text, 50., 150., units_w).unwrap();
        assert_eq!(w.bytes, 50..150, "ASCII 字宽 1 → 字节=列");
        assert_eq!(w.offset_px, 50., "左偏移 = 前缀真实宽");
        // 起点落在字符右缘上（x_after == x_left → 该字符整字在窗内，下个字符起点 = x_left）。
        let w = window_bytes_and_offset(&text, 100., 140., units_w).unwrap();
        assert_eq!(w.bytes, 100..140);
        assert_eq!(w.offset_px, 100.);
    }

    #[test]
    fn window_falls_back_when_line_fits() {
        // 行短于/等于可视窗右缘 → None（整行直送，不窗口化）。
        assert!(window_bytes_and_offset("abc", 0., 10., units_w).is_none());
        assert!(window_bytes_and_offset("abc", 2., 5., units_w).is_none());
        // 空行 / 空窗 → None。
        assert!(window_bytes_and_offset("", 0., 10., units_w).is_none());
        assert!(window_bytes_and_offset("abc", 5., 2., units_w).is_none());
    }

    #[test]
    fn window_starts_at_line_head_for_left_edge() {
        // x_left ≤ 0（没往右滚 / 滚回行首）→ 从字节 0 起，不丢行首内容。
        let w = window_bytes_and_offset("abcdef", 0., 3., units_w).unwrap();
        assert_eq!(w.bytes, 0..3);
        assert_eq!(w.offset_px, 0.);
        let w = window_bytes_and_offset("abcdef", -10., 4., units_w).unwrap();
        assert_eq!(w.bytes, 0..4);
        assert_eq!(w.offset_px, 0.);
    }

    #[test]
    fn window_cjk_keeps_char_boundaries() {
        // 中文每字 2 格（3 字节）。窗 [10, 30)：第 5 字（单位起点 10，越过 10 右缘）起、
        // 下一字起点 ≥ 30（第 15 字）止 → 字节 5*3 .. 15*3，偏移 = 前缀真实宽 10。
        let text = "中".repeat(30);
        let w = window_bytes_and_offset(&text, 10., 30., units_w).unwrap();
        assert_eq!(w.bytes, 15..45, "CJK 窗起点/终点都落在 UTF-8 字符边界");
        assert_eq!(w.offset_px, 10.);
        // 起始位置切在某个「中」中间（单位 11）→ 整字包含、起点抬到该字开头。
        let w = window_bytes_and_offset(&text, 11., 31., units_w).unwrap();
        assert_eq!(
            w.bytes,
            15..48,
            "不劈开 CJK：起点落到包含 11 的首字（单位 10）"
        );
        // 结束位置落在字中间（29）→ 终点止于「起点 ≥ 29」的下一字（单位 30 起），
        // 之前整字（第 14 字，单位 [28,30) 部分可见）全含 → 字节 0 .. 15*3。
        let w = window_bytes_and_offset(&text, 0., 29., units_w).unwrap();
        assert_eq!(w.bytes, 0..45, "不劈开 CJK：终点止于起点 ≥ 29 的首字前");
    }

    #[test]
    fn window_emoji_survives_multibyte_utf8() {
        // 🍎 4 字节/字、宽 2 格。窗 [6, 14)：起点 = 首字「终点 > 6」= 第 3 字（单位 [6,8)），
        // 终点 = 首字「起点 ≥ 14」= 第 7 字（单位 [14,16)）→ 字节 3*4 .. 7*4。
        let text = "🍎".repeat(20);
        let w = window_bytes_and_offset(&text, 6., 14., units_w).unwrap();
        assert_eq!(w.bytes, 12..28, "emoji 4 字节不被劈开");
        assert_eq!(w.offset_px, 6.);
        // 窗切进 emoji 字节内部（如 9）→ 起点抬到整字（第 4 字单位 [8,10)），
        // 终点止于起点 ≥ 15 的首字（第 7 字单位 [14,16) 起 14<15，含；第 8 字不含）。
        let w = window_bytes_and_offset(&text, 9., 15., units_w).unwrap();
        assert_eq!(w.bytes, 16..32);
        assert_eq!(w.offset_px, 8.);
    }

    #[test]
    fn window_mixed_ascii_cjk_offset_is_prefix_width() {
        // "a中b中c"：宽 1/2/1/2/1。窗 [2, 4)：`中`(1..3) 越过 2 → 起于 '中'；
        // `中`(4..6) 起点 4 ≥ 4 → 止于其前 → 字节 1..5（"中b"），偏移 = 'a' 宽 1。
        let w = window_bytes_and_offset("a中b中c", 2., 4., units_w).unwrap();
        assert_eq!(w.bytes, 1..5);
        assert_eq!(w.offset_px, 1.);
    }

    #[test]
    fn window_zero_width_char_at_head_is_kept() {
        // 组合字符（生产 `layout_width` 真实整形宽 ≈ 0）在行首：x_left≤0 → 从 0 起，
        // 组合字符随首字一起入窗（不劈开序列、不把前缀组合字丢弃）。
        let text = "e\u{301}x"; // e(1B) + 组合重音(2B、≈0 宽) + x(1B) = 4 字节
        let w =
            window_bytes_and_offset(text, 0., 1.5, |ch| if ch == '\u{301}' { 0.0 } else { 1.0 })
                .unwrap();
        assert_eq!(w.bytes, 0..4, "行首组合字符随首字一起入窗");
        assert_eq!(w.offset_px, 0.);
    }

    #[test]
    fn shift_highlights_clips_and_translates_runs() {
        // 整行 runs：跨窗/窗内/窗外（右）。
        let s = HighlightStyle::default();
        let runs = vec![(0..10, s), (8..20, s), (100..110, s)];
        let out = shift_highlights(&runs, 5, 10); // 窗 [5, 15)
        assert_eq!(
            out,
            vec![(0..5, s), (3..10, s)],
            "首段收窄+平移、窗内段平移、窗外段丢弃"
        );
        // 空窗不产出。
        assert!(shift_highlights(&runs, 20, 0).is_empty());
    }

    /// 效果证据（纯算法层，真实字体路径见 `tests/view.rs` 同名集成测试）：200k 单行
    /// 窗口化产出的文本长度 ≈ 可视窗口（远小于整行 200k）。
    #[test]
    fn window_200k_line_shapes_only_visible_span() {
        let text = "x".repeat(200_000);
        // 可视窗 ≈ 80 列（宽 80）+ 过扫余量：产物 ≈ 80 + 2×16 字 = 112 字量级。
        let w = window_bytes_and_offset(&text, 0., 80., units_w).unwrap();
        let len = w.bytes.end - w.bytes.start;
        assert!(
            len < 200 && len > 50,
            "200k 行走窗口化后产出的文本应 ≈ 可视窗（len={len}）"
        );
        // 深滚到 ~100k 列：窗口仍只覆盖可视段，左/右被裁部分不入窗（不做整行整形）。
        let w = window_bytes_and_offset(&text, 100_000., 100_080., units_w).unwrap();
        let len = w.bytes.end - w.bytes.start;
        assert!(
            len < 200 && len > 50,
            "深滚 100k 后窗口文本应仍 ≈ 可视窗（len={len}）"
        );
        assert_eq!(w.offset_px, 100_000., "深滚左偏移 = 前缀宽");
    }

    /// 红测（性能结构）：深横滚既有宽度索引时，窗口化不得再逐字重扫前缀。
    /// 判别式：把 `window_bytes_and_offset_with_widths` 的 `Some(widths)` 分支退回
    /// 逐字扫描 → `char_w` 访问 O(100k)、本断言红；实现二分快道后 → 绿。
    #[test]
    fn window_deep_scroll_widths_index_not_prefix_scan() {
        let text = "x".repeat(200_000);
        // 建索引 = 一次性摊销价（每字符一次真实宽查询，属缓存构建，不计窗口化成本）。
        let widths = build_row_cum_widths(&text, &mut |_| 1.0).unwrap();
        // 已建索引的深横滚（x_left=100k）窗口化自身的字符访问：不得 O(100k)。
        let mut calls = 0usize;
        let w = window_bytes_and_offset_with_widths(
            &text,
            100_000.,
            100_080.,
            |ch| {
                calls += 1;
                units_w(ch)
            },
            Some(&widths),
        )
        .unwrap();
        assert!(
            calls <= 8,
            "深横滚窗口化应走索引/二分、不逐字查宽（calls={calls}）"
        );
        assert_eq!(w.bytes, 100_000..100_080);
        assert_eq!(w.offset_px, 100_000.);
    }

    /// 快道（宽度索引二分）与逐字扫描必须逐位等价——覆盖 CJK/emoji/混排/右缘恰切
    /// 行尾/零宽等既有边界：改快道不得悄悄改窗口语义。
    #[test]
    fn width_index_fast_path_matches_scan_equivalence() {
        let cases: Vec<(String, f32, f32)> = vec![
            ("中".repeat(30), 10., 30.),
            ("中".repeat(30), 11., 31.),
            ("中".repeat(30), 0., 29.),
            ("🍎".repeat(20), 9., 15.),
            ("a中b中c".to_string(), 2., 4.),
            ("x".repeat(200), 100., 140.),
            ("x".repeat(3), 0., 3.), // 行尾恰切在右缘：循环走完 → None
            ("x".repeat(200_000), 100_000., 100_080.),
        ];
        for (text, xl, xr) in cases {
            let widths = build_row_cum_widths(&text, &mut units_w).unwrap();
            let scan = window_bytes_and_offset(&text, xl, xr, units_w);
            let fast = window_bytes_and_offset_with_widths(&text, xl, xr, units_w, Some(&widths));
            assert_eq!(fast, scan, "快道与扫描对 {text:?}[{xl},{xr}) 应等价");
        }
    }

    /// 零宽字符（组合符）+ 深滚：快道不劈开、不把前缀组合字丢弃，且与扫描等价。
    #[test]
    fn width_index_fast_path_matches_scan_zero_width() {
        // "x…x" 前缀含组合重音（≈0 宽）：扫描与快道在 x_left 落在组合字位置时同解。
        let text = format!("x\u{301}{}", "y".repeat(1000));
        let widths = build_row_cum_widths(&text, &mut |ch| {
            if ch == '\u{301}' { 0.0 } else { 1.0 }
        })
        .unwrap();
        for (xl, xr) in [(0.5, 200.), (1.5, 210.), (500., 700.)] {
            let scan =
                window_bytes_and_offset(
                    &text,
                    xl,
                    xr,
                    |ch| {
                        if ch == '\u{301}' { 0.0 } else { 1.0 }
                    },
                );
            let fast = window_bytes_and_offset_with_widths(
                &text,
                xl,
                xr,
                |ch| {
                    if ch == '\u{301}' { 0.0 } else { 1.0 }
                },
                Some(&widths),
            );
            assert_eq!(fast, scan, "快道与扫描对 x_left={xl} 应等价");
        }
    }

    /// 合成宽度闭包：ASCII/空格=10、CJK=20、emoji=25、Tab=40（tab_advance 非单位整数倍）。
    fn synthetic_tab_w(ch: char) -> f32 {
        match ch {
            '\t' => 40.0,
            '中' => 20.0,
            '😀' => 25.0,
            _ => 10.0,
        }
    }

    /// 制表位推进公式与 DirectWrite `expand_tab_stops_in_layout` 一致（文档/纯函数断言）：
    /// `"a\tb"`（空格宽 8.8、tab_advance 35.2）b @ 35.2、push=26.4（非固定 35.2）。
    #[test]
    fn tab_stop_advance_matches_direct_write_formula() {
        assert!((tab_stop_advance(8.8, 35.2) - 26.4).abs() < 1e-3);
        assert_eq!(tab_stop_advance(0.0, 35.2), 35.2);
        assert_eq!(tab_stop_advance(35.2, 35.2), 35.2);
        assert!((tab_stop_advance(44.0, 35.2) - 26.4).abs() < 1e-3);
        assert_eq!(tab_stop_advance(10.0, 0.0), 0.0);
        assert_eq!(tab_stop_advance(10.0, f32::NAN as f64), 0.0);
    }

    /// Long/Extreme 前缀宽索引的 Tab 制表位语义（合成宽度，逐字面期望值）：
    /// `"a\tb"` b@40 总宽 50、`"\tkilo"` k@40、`"a\t\tb"` b@80、`"abc\t"` 总宽 40、
    /// CJK/emoji/非整数倍位置后的 Tab 推进。
    #[test]
    fn row_cum_widths_tab_stops_are_position_aware() {
        let mut w = synthetic_tab_w;
        let widths = build_row_cum_widths("a\tb", &mut w).unwrap();
        assert_eq!(widths.cum, vec![0.0, 10.0, 40.0, 50.0], "\"a\\tb\" b@40 总宽 50");
        assert_eq!(widths.total_width(), 50.0);
        assert_eq!(widths.x_at_byte(2), 40.0, "b 起点 @40");

        let widths = build_row_cum_widths("\tkilo", &mut w).unwrap();
        assert_eq!(widths.cum, vec![0.0, 40.0, 50.0, 60.0, 70.0, 80.0]);
        assert_eq!(widths.x_at_byte(1), 40.0, "k @40");
        assert_eq!(widths.total_width(), 80.0);

        let widths = build_row_cum_widths("a\t\tb", &mut w).unwrap();
        assert_eq!(widths.cum, vec![0.0, 10.0, 40.0, 80.0, 90.0]);
        assert_eq!(widths.x_at_byte(3), 80.0, "b @80");

        let widths = build_row_cum_widths("abc\t", &mut w).unwrap();
        assert_eq!(widths.cum, vec![0.0, 10.0, 20.0, 30.0, 40.0]);
        assert_eq!(widths.total_width(), 40.0, "行尾 tab 补齐到 40");

        // CJK/emoji/非整数倍 x：中(20)→下一档 40 push20；😀(25)→push15；ab(20)→push20；
        // a中b=40 恰在档位 → push 仍一整档 40。
        let widths = build_row_cum_widths("中\tX", &mut w).unwrap();
        assert_eq!(widths.cum, vec![0.0, 20.0, 40.0, 50.0]);
        assert_eq!(widths.x_at_byte(4), 40.0);
        let widths = build_row_cum_widths("😀\tX", &mut w).unwrap();
        assert_eq!(widths.cum, vec![0.0, 25.0, 40.0, 50.0]);
        assert_eq!(widths.x_at_byte(5), 40.0);
        let widths = build_row_cum_widths("ab\tc", &mut w).unwrap();
        assert_eq!(widths.cum, vec![0.0, 10.0, 20.0, 40.0, 50.0]);
        assert_eq!(widths.x_at_byte(3), 40.0);
        let widths = build_row_cum_widths("a中b\tc", &mut w).unwrap();
        assert_eq!(widths.cum, vec![0.0, 10.0, 30.0, 40.0, 80.0, 90.0]);
        assert_eq!(widths.x_at_byte(5), 40.0, "Tab 起点在 40");
        assert_eq!(widths.x_at_byte(6), 80.0, "恰在档位仍前进一整档");

        // 泛型闭包把 Tab 当单位宽（4）也可用：tab_advance=4，普通宽=1。
        let widths = build_row_cum_widths("a\tb", &mut units_w).unwrap();
        assert_eq!(widths.cum, vec![0.0, 1.0, 4.0, 5.0]);

        // tab_advance<=0 的闭包：回落普通宽（0 → 不推进），cum 仍单调不减。
        let widths = build_row_cum_widths("a\tb", &mut |ch| {
            if ch == '\t' {
                0.0
            } else {
                10.0
            }
        })
        .unwrap();
        assert_eq!(widths.cum, vec![0.0, 10.0, 10.0, 20.0]);
    }

    /// Tab 感知的宽索引 vs 窗口逐字扫描逐位一致；x_at_byte/byte_at_x 字符边界往返。
    #[test]
    fn row_cum_widths_tab_scan_paths_bit_identical_and_roundtrip() {
        let texts = [
            "a\tb",
            "\tkilo",
            "a\t\tb",
            "abc\t",
            "中\tX",
            "😀\tX",
            "ab\tc",
            "a中b\tc",
            "a\t中\t😀\tbc\t",
        ];
        let windows = [
            (0.0, 10.0),
            (5.0, 45.0),
            (15.0, 70.0),
            (30.0, 45.0),
            (40.0, 60.0),
            (39.0, 41.0),
            (45.0, 100.0),
        ];
        for text in texts {
            let widths = build_row_cum_widths(text, &mut synthetic_tab_w).unwrap();
            // 不变式：cum 单调不减、byte_offs 全部落 UTF-8 字符边界。
            assert!(
                widths.cum.windows(2).all(|pair| pair[1] >= pair[0]),
                "{text:?} cum 必须单调不减"
            );
            for &off in &widths.byte_offs {
                let off = off as usize;
                assert!(
                    text.is_char_boundary(off),
                    "{text:?} byte_offs={off} 应落字符边界"
                );
            }
            // 每个字符边界（含行尾）：x_at_byte → byte_at_x 往返一致。
            for (byte_idx, _) in text.char_indices() {
                let x = widths.x_at_byte(byte_idx);
                assert_eq!(
                    widths.byte_at_x(x),
                    byte_idx,
                    "{text:?} byte={byte_idx} x={x} 往返应返回同一字节"
                );
            }
            let end = text.len();
            assert_eq!(widths.byte_at_x(widths.x_at_byte(end)), end);

            // 逐字扫描路径（widths=None）与宽索引二分/快道（widths=Some）必须逐位一致。
            for (xl, xr) in windows {
                let scan = window_bytes_and_offset_with_widths(
                    text,
                    xl,
                    xr,
                    synthetic_tab_w,
                    None,
                );
                let fast = window_bytes_and_offset_with_widths(
                    text,
                    xl,
                    xr,
                    synthetic_tab_w,
                    Some(&widths),
                );
                assert_eq!(
                    fast, scan,
                    "{text:?} 窗 [{xl},{xr}) 快道与扫描应逐位一致"
                );
            }
        }
    }

    /// 长行样式裁剪回归：窗口字节区间落在 ASCII/CJK 边界、样式段跨窗口左/右缘时，
    /// 只保留与窗口相交的段并平移到裁剪子串坐标，段端切进多字节字符内部由
    /// `char_align_highlights` 吸收；窗口外段被丢弃。
    #[test]
    fn crop_highlights_across_ascii_cjk_window_edges() {
        // 文本 "a中b中c"：a=0..1、中=1..4、b=4..5、中=5..8、c=8..9。
        // 窗口 1..8 = "中b中"（裁剪子串边界：中 0..3、b 3..4、中 4..7）。
        let text = "a中b中c";
        let s0 = HighlightStyle {
            color: Some(gpui::hsla(0.0, 1.0, 0.5, 1.0)),
            ..Default::default()
        };
        let s1 = HighlightStyle {
            color: Some(gpui::hsla(0.6, 1.0, 0.5, 1.0)),
            ..Default::default()
        };
        let s2 = HighlightStyle {
            color: Some(gpui::hsla(0.3, 1.0, 0.5, 1.0)),
            ..Default::default()
        };
        // 段（升序非重叠）：
        // - 0..3 跨左缘（始在窗前，止于首「中」内部 2）→ 平移后 0..2，字符边界吸收到 0..3；
        // - 3..5 起于首「中」内部、跨 b → 平移后 2..4，起点吸收到 3 → 3..4；
        // - 5..9 跨右缘（止于窗口外 c 之后）→ 平移后 4..7（裁到窗口尾），覆盖第二「中」。
        let runs = vec![(0..3, s0), (3..5, s1), (5..9, s2)];
        let got = crop_highlights_to_window(text, &runs, &(1..8));
        assert_eq!(
            got,
            vec![(0..3, s0), (3..4, s1), (4..7, s2)],
            "跨窗段应裁剪/平移/字符边界吸收且不劈开 CJK"
        );

        // 纯窗外段（左端完全在窗前 / 右端完全在窗后）被丢弃；窗口尾恰为边界时保留。
        let runs_outer = vec![(0..1, s0), (1..4, s1), (5..8, s2), (8..9, s0)];
        let got = crop_highlights_to_window(text, &runs_outer, &(1..8));
        assert_eq!(
            got,
            vec![(0..3, s1), (4..7, s2)],
            "窗外段应丢弃（仅保留与窗口相交段）"
        );

        // 空/反向窗口 → 空样式段。
        assert!(crop_highlights_to_window(text, &runs, &(4..4)).is_empty());
    }

    /// ASCII 内普通窗口裁剪（无多字节吸收）：段端点保持原字节相对窗口平移。
    #[test]
    fn crop_highlights_ascii_window_translates_sorted_runs() {
        let text = "0123456789";
        let s = HighlightStyle {
            color: Some(gpui::hsla(0.0, 0.0, 0.0, 1.0)),
            ..Default::default()
        };
        let runs = vec![(0..4, s), (4..9, s), (10..12, s)];
        let got = crop_highlights_to_window(text, &runs, &(2..8));
        assert_eq!(got, vec![(0..2, s), (2..6, s)]);
    }

    /// 旧实现（逐字转写：clone refs → sort(start,end) → 逐段 char_align_byte+cursor
    /// 钳位/丢空 → 输出）作 oracle；用于验证快路径与慢路径逐字节等价。
    fn char_align_highlights_legacy(
        text: &str,
        highlights: &[(Range<usize>, HighlightStyle)],
    ) -> Vec<(Range<usize>, HighlightStyle)> {
        let mut sorted: Vec<&(Range<usize>, HighlightStyle)> = highlights.iter().collect();
        sorted.sort_by_key(|(r, _)| (r.start, r.end));
        let mut out: Vec<(Range<usize>, HighlightStyle)> = Vec::with_capacity(sorted.len());
        let mut cursor = 0usize;
        for (r, style) in sorted {
            let s = crate::util::char_align_byte(text, r.start).max(cursor);
            let e = crate::util::char_align_byte(text, r.end).max(s);
            if e <= s {
                continue;
            }
            out.push((s..e, *style));
            cursor = e;
        }
        out
    }

    fn style(i: usize) -> HighlightStyle {
        HighlightStyle {
            color: Some(gpui::hsla((i as f32 * 0.07) % 1.0, 1.0, 0.5, 1.0)),
            ..Default::default()
        }
    }

    /// `char_align_highlights` 快路径（已排序/不重叠/字符边界）与旧 oracle 逐字节一致；
    /// 慢路径（乱序/重叠/越界/字符内部/空段/反向段）同样与 oracle 一致。
    #[test]
    fn char_align_highlights_matches_legacy_oracle() {
        let text = "ab中文🎉cd\r\nefg中文";
        // 1) 快路径输入：升序、相邻/不重叠、全在字符边界与长度内。
        let fast_inputs = vec![
            vec![],
            vec![(0..2, style(0))],
            vec![(0..2, style(0)), (2..5, style(1)), (5..9, style(2))],
            vec![(0..0, style(0))], // 空段走慢路径（快路径要求 start < end）
            vec![(2..5, style(0)), (5..5, style(1)), (5..9, style(2))],
        ];
        for input in &fast_inputs {
            assert_eq!(
                char_align_highlights(text, input),
                char_align_highlights_legacy(text, input),
                "fast-path 输入应与旧 oracle 逐字节一致: {input:?}"
            );
        }
        // 2) 慢路径输入：乱序、重叠、越界、切进多字节字符内部、反向区间、空段。
        let messy_inputs = vec![
            vec![(5..9, style(0)), (0..2, style(1))],
            vec![(0..5, style(0)), (2..5, style(1)), (5..9, style(2))],
            vec![(0..999, style(0)), (3..4, style(1))],
            vec![(1..3, style(0)), (4..6, style(1)), (8..10, style(2))],
            vec![(8..5, style(0)), (5..5, style(1)), (0..2, style(2))],
            vec![(0..text.len() + 10, style(0))],
        ];
        for input in &messy_inputs {
            assert_eq!(
                char_align_highlights(text, input),
                char_align_highlights_legacy(text, input),
                "slow-path 输入应与旧 oracle 逐字节一致: {input:?}"
            );
        }
        // 3) 判别式（撤掉快路径仍绿，但输入必须是快路径条件时输出等于原样克隆；
        //    构造 mixed 输入验证快路径不误命中：中间夹越界/乱序 → 走慢路径）。
        let not_fast = vec![(0..2, style(0)), (2..5, style(1)), (1..3, style(2))];
        assert_eq!(
            char_align_highlights(text, &not_fast),
            char_align_highlights_legacy(text, &not_fast)
        );
    }

    /// headless 隔离微基准（`#[ignore]`）：快路径 vs 旧 oracle（排序+对齐）。
    /// 注意：仅单函数 79-run 夹具的 debug 微读数（典型 ~1.1–1.3×，总量 µs 级），
    /// 不代表帧级收益；慢路径与乱序/坏段仍走旧算法。
    /// 运行：`cargo test -p editor char_align_highlights_bench -- --ignored --nocapture`
    #[test]
    #[ignore]
    fn bench_char_align_highlights_fast_path_vs_legacy() {
        use std::time::Instant;
        let text: String = std::iter::repeat("let x = 12345; // comment line 中文\n")
            .take(20)
            .collect();
        let mut runs = Vec::new();
        let mut off = 0usize;
        while off + 10 <= text.len() {
            let s = text.floor_char_boundary(off);
            let e = text.floor_char_boundary((off + 10).min(text.len()));
            if e > s {
                runs.push((s..e, style(runs.len())));
            }
            off = e;
            if off >= text.len() {
                break;
            }
        }
        let n = 5000usize;
        let mut acc = 0usize;
        let t0 = Instant::now();
        for _ in 0..n {
            acc += char_align_highlights_legacy(&text, &runs).len();
        }
        let old_ms = t0.elapsed().as_secs_f64() * 1000.0;
        let t1 = Instant::now();
        for _ in 0..n {
            acc += char_align_highlights(&text, &runs).len();
        }
        let new_ms = t1.elapsed().as_secs_f64() * 1000.0;
        assert_eq!(acc, n * runs.len() * 2);
        println!(
            "char_align_highlights runs={} N={n}: legacy={old_ms:.2}ms fast={new_ms:.2}ms speedup={:.2}x",
            runs.len(),
            old_ms / new_ms.max(1e-9)
        );
    }
}

