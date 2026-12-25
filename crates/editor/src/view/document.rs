//! 文档装载 / 文本与选择 / 编辑提交。`CodeEditor` 的文档生命周期
//! （`new` / `set_text` / `set_rope_with_stats*` / `apply_replaces` / `apply_live_replay`）、
//! 文本/选择/光标访问器，以及 `apply_edit_synced` 编辑主链与 `mark_scan_dirty_incremental`
//! 折痕扫描登记。

use std::{cell::Cell, ops::Range};

use gpui::{
    App, Bounds, Context, FocusHandle, ListAlignment, ListState, ScrollHandle, SharedString, px,
};
use ropey::Rope;

#[cfg(test)]
use super::CODE_EDITOR_FULL_RESET_CALLS;
use super::{
    CodeEditor, EditorEvent, FindTipState, HlFill, LIST_WINDOW_ROWS, RowCache, RowWidthCache,
    StyleLineStore, WrapCache,
};
use crate::editor::fold::FoldMap;
use crate::editor::highlight::Highlighter;
use crate::editor::line_stats::{DocumentShape, LinePolicy};
use crate::editor::markdown::MarkdownDecor;
use crate::editor::rope_ext::RopeExt;
use crate::editor::undo::{EditIntent, UndoManager};
use crate::editor::{Buffer, Selection};
use super::edit_delta::{EditDelta, EditEffects, EditOrigin, WrapPolicy};
use super::find_goto::{AsyncReplacePayload, map_replace_selection};

/// 字节是否为折叠候选/括号配对的扫描触发字符（括号字符：行内含它们才登记后台重扫）。
pub(super) fn is_bracket_byte(b: u8) -> bool {
    matches!(b, b'{' | b'}' | b'(' | b')' | b'[' | b']')
}

impl CodeEditor {
    /// 创建编辑器（空文档）。
    pub fn new(cx: &mut App) -> Self {
        let focus_handle = cx.focus_handle().tab_stop(true);
        let buffer = Buffer::default();
        let row_count = buffer.line_count().max(1);
        // 固定窗口虚拟化：ListState **恒持 `LIST_WINDOW_ROWS` 项**（与 `resync_list`
        // 的 `reset(LIST_WINDOW_ROWS)` 同一不变量）。绝不能用 `row_count` 初始化——
        // 空文档 row_count=1 → 列表只有 1 项，且 `apply_desired_to_window` 的窗口覆盖
        // 判定不会补建窗口 → 新建空标签后粘贴多行会「只有第一行能渲染」（回归测试
        // `empty_new_tab_paste_not_collapsed_to_first_row`）。
        let list_state = ListState::new(LIST_WINDOW_ROWS, ListAlignment::Top, px(16.));
        Self {
            buffer,
            selection: Selection::collapsed(0),
            undo: UndoManager::new(),
            focus_handle,
            list_state,
            h_handle: ScrollHandle::new(),
            highlighter: Highlighter::new(),
            long_hl: super::long_hl::LongHlState::default(),
            hl_dirty: None,
            hl_fill: HlFill::default(),
            hl_top_fill_pending: None,
            hl_top_fill_denied: None,
            sticky_reuse_stats: (0, 0, 0),
            style_store: StyleLineStore::default(),
            sticky_hl_cache: super::StickyHlCache::default(),
            global_style_rev: 1,
            bracket_style_rev: 1,
            row_cache: RowCache::default(),
            row_width_cache: RowWidthCache::default(),
            wrap: false,
            overview_ruler: config::layout::OVERVIEW_RULER,
            sticky_scroll: config::layout::STICKY_SCROLL,
            wrap_index: crate::editor::wrap::WrapIndex::new(),
            wrap_width_px: 0.,
            wrap_overflow_px: 0.,
            wrap_converge_budget: 256,
            #[cfg(test)]
            wrap_sync_calls: 0,
            #[cfg(test)]
            wrap_shape_requests: Cell::new(0),
            wrap_cache: WrapCache::default(),
            md_decor: MarkdownDecor::default(),
            md_mode: false,
            language: None,
            mono: SharedString::new_static(""),
            font_size: px(0.),
            line_height: px(0.),
            char_width: px(0.),
            metrics_ready: false,
            metric_fp: None,
            metric_compute_count: 0,
            row_count,
            hscroll_cols: 0,
            visible_chars: 80,
            gutter_chars: 3,
            gutter_width_px: px(0.),
            content_w_px: 0.,
            bg: ui::theme::Theme::light().colors.bg.into(),
            fg: ui::theme::Theme::light().colors.fg.into(),
            gutter_fg: ui::theme::Theme::light().colors.fg_muted.into(),
            sel_bg: ui::theme::Theme::light().colors.editor_selection_bg.into(),
            word_hl_click_bg: ui::theme::Theme::light()
                .colors
                .editor_word_hl_click_bg
                .into(),
            word_hl_click_peer_bg: ui::theme::Theme::light()
                .colors
                .editor_word_hl_click_peer_bg
                .into(),
            word_hl_dbl_bg: ui::theme::Theme::light()
                .colors
                .editor_word_hl_dbl_bg
                .into(),
            word_hl_dbl_peer_bg: ui::theme::Theme::light()
                .colors
                .editor_word_hl_dbl_peer_bg
                .into(),
            fold_bg: ui::theme::Theme::light().colors.editor_fold_bg.into(),
            active_line_bg: ui::theme::Theme::light()
                .colors
                .editor_active_line_bg
                .into(),
            caret_color: ui::theme::Theme::light().colors.fg.into(),
            marked_range: None,
            ime_compose_undo_depth: None,
            ime_compose_anchor: None,
            last_edit: None,
            font_override: None,
            dragging: false,
            // 光标闪烁相位状态机（`flip_when_blurred=false`：失焦不翻转，见 interaction.rs 策略）。
            caret: editor_core::caret::CaretPhase::new(false),
            focus_registered: false,
            element_bounds: Bounds::default(),
            pending_drag: None,
            drag_origin: None,
            word_hl: None,
            #[cfg(test)]
            word_hl_memo_hits: Cell::new(0),
            #[cfg(test)]
            drag_flush_calls: Cell::new(0),
            #[cfg(test)]
            long_row_layout_requests: Cell::new(0),
            hscroll_tail_gap: 0.0,
            // 固定窗口虚拟化：窗口首行绝对行号（初始 0）。
            window_base: 0,
            desired_scroll: std::rc::Rc::new(Cell::new(0.)),
            // 指标未就绪前收到的「滚动目标逻辑行」（见 [`Self::scroll_to_line`]）。
            pending_scroll_line: None,
            tab_size: 4,
            folds: FoldMap::new(),
            fold_candidates: Vec::new(),
            bracket_pairs: Vec::new(),
            bracket_char_depths: Vec::new(),
            fold_boundaries: Vec::new(),
            bracket_boundaries: Vec::new(),
            fold_snapshots: Vec::new(),
            bracket_snapshots: Vec::new(),
            scan_epoch: 0,
            scan_inflight: false,
            scan_dirty_edit: false,
            stats_completion_attempted: false,
            #[cfg(test)]
            stats_completion_spawns: Cell::new(0),
            scan_pending_edit: None,
            scan_multi_edit: false,
            ruler_color: ui::theme::Theme::light()
                .colors
                .fg_muted
                .opacity(0.55)
                .into(),
            guide_color: ui::theme::Theme::light().colors.guide_inactive.into(),
            active_guide_color: ui::theme::Theme::light().colors.guide_active.into(),
            bracket_guide_palette: ui::theme::Theme::light()
                .colors
                .bracket_guide_palette
                .map(|c| c.into()),
            live_replay_calls: Cell::new(0),
            apply_replaces_calls: Cell::new(0),
            #[cfg(test)]
            scan_inc_landings: Cell::new(0),
            #[cfg(test)]
            scan_full_landings: Cell::new(0),
            find: crate::editor::find::FindOverlay::default(),
            find_async_inflight: false,
            find_replace_all_inflight: false,
            lazy_replace_inflight: false,
            #[cfg(test)]
            replace_all_commit_ms: Cell::new(0.0),
            #[cfg(test)]
            undo_rope_revert_ms: Cell::new(0.0),
            _find_sub: None,
            find_match_bg: ui::theme::Theme::light().colors.editor_find_match_bg.into(),
            find_current_bg: ui::theme::Theme::light()
                .colors
                .editor_find_current_bg
                .into(),
            find_input: None,
            find_tip: FindTipState::default(),
            find_replace: None,
            _find_replace_sub: None,
            find_replace_text: String::new(),
            sticky_headers: Vec::new(),
            sticky_end_tree: Vec::new(),
            sticky_seg_size: 0,
            sticky_chain: Vec::new(),
            last_theme_dark: None,
            readonly: false,
            goto: crate::editor::goto::GoToOverlay::default(),
            _goto_sub: None,
            goto_input: None,
        }
    }

    pub fn focus_handle(&self) -> FocusHandle {
        self.focus_handle.clone()
    }

    /// 文档是否只读（替换/编辑被禁止的宿主标志）。只读时替换按钮置灰、替换动作 no-op。
    pub fn is_readonly(&self) -> bool {
        self.readonly
    }

    /// 设置文档只读：宿主（shell）对只读预览（EPUB/PDF 等）调用，替换/编辑入口据此
    /// 禁用，禁止在只读缓冲上落编辑。
    pub fn set_readonly(&mut self, readonly: bool) {
        self.readonly = readonly;
    }

    /// 设置语法高亮语言（`Some("rust")` / `None` 关闭）。
    pub fn set_language(&mut self, language: Option<&str>) {
        self.language = language.map(|s| s.to_owned());
        // Markdown 文档行渲染切到「所见即所得」滤镜（syntect 的 md 高亮不再使用，
        // 但仍保留 syntect 用于其余语言）。`.md` 由 app 统一以 "markdown" 接入。
        self.md_mode = matches!(language, Some("markdown"));
        self.highlighter.set_language(language);
        // 语言切换：背景 Long 行任务/结果同属旧语言，立即作废换代。
        self.invalidate_long_hl();
        // 语言切换：高亮缓存将整段重解析，滞留的增量登记一并清除（防跨语言误用）。
        self.hl_dirty = None;
        self.hl_top_fill_pending = None;
        self.hl_top_fill_denied = None;
        // 语言切换改变语法/滤镜样式（不涉及缓冲版本）→ 全局/括号样式修订推进 + 清样式存储。
        self.global_style_rev = self.global_style_rev.wrapping_add(1);
        self.bracket_style_rev = self.bracket_style_rev.wrapping_add(1);
        self.style_store.clear();
    }

    /// 设置文档文本（清空撤销/重做与选区）。
    pub fn set_text(&mut self, text: &str) {
        #[cfg(test)]
        CODE_EDITOR_FULL_RESET_CALLS.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        self.buffer = Buffer::new(text);
        self.reset_document(false);
    }

    /// 与 [`Self::set_text`] 相同，但**连 Rope 与行宽统计都复用调用方（后台）算好的
    /// 结果**（O(1) 装配，不再全量重扫）。统计须与 `text` 严格对应（见
    /// `Buffer::from_parts`），否则横向滑动条量程/最长行列估算失真。打开大文档的主路径。
    pub fn set_rope_with_stats(
        &mut self,
        text: Rope,
        max_line_chars: usize,
        line_width_histogram: crate::editor::buffer::LineWidthHistogram,
    ) {
        #[cfg(test)]
        CODE_EDITOR_FULL_RESET_CALLS.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        self.buffer = Buffer::from_parts(text, max_line_chars, line_width_histogram);
        self.reset_document(false);
    }

    /// 同 [`Self::set_rope_with_stats`]，但**延后折叠候选/括号配对扫描**：`defer_scans=true`
    /// 时首屏零同步重扫（`resync_list(true)` 置 `scan_dirty_edit`，折叠数据交给下一帧后台
    /// `refresh_fold_brackets` 补齐）——大文档渐进打开**首块挂载**即用此路径，把
    /// [*首屏即就绪*] 的同步全行扫描（首块 6561 行也 ~146ms）挪出首帧临界路径；文档
    /// 后续块持续追加、折叠扫描本就该整篇收尾后一次做。
    pub fn set_rope_with_stats_defer(
        &mut self,
        text: Rope,
        max_line_chars: usize,
        line_width_histogram: crate::editor::buffer::LineWidthHistogram,
    ) {
        #[cfg(test)]
        CODE_EDITOR_FULL_RESET_CALLS.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        self.buffer = Buffer::from_parts(text, max_line_chars, line_width_histogram);
        self.reset_document(true);
    }

    /// 同 [`Self::set_rope_with_stats`]，但直接接管调用方（后台）提供的**文档形状**：
    /// 不再在构造线程扫描/估计 `DocumentShape`（打开流水线携带后台形状的 O(1) 装配路径）。
    pub fn set_rope_with_stats_with_shape(
        &mut self,
        text: Rope,
        max_line_chars: usize,
        line_width_histogram: crate::editor::buffer::LineWidthHistogram,
        shape: DocumentShape,
    ) {
        #[cfg(test)]
        CODE_EDITOR_FULL_RESET_CALLS.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        self.buffer =
            Buffer::from_parts_with_shape(text, max_line_chars, line_width_histogram, shape);
        self.reset_document(false);
    }

    /// 同 [`Self::set_rope_with_stats_defer`]，并直接接管调用方提供的文档形状
    /// （首块挂载：零形状扫描）。
    pub fn set_rope_with_stats_defer_with_shape(
        &mut self,
        text: Rope,
        max_line_chars: usize,
        line_width_histogram: crate::editor::buffer::LineWidthHistogram,
        shape: DocumentShape,
    ) {
        #[cfg(test)]
        CODE_EDITOR_FULL_RESET_CALLS.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        self.buffer =
            Buffer::from_parts_with_shape(text, max_line_chars, line_width_histogram, shape);
        self.reset_document(true);
    }

    /// 大文档打开「整篇换装」专用（P3 之后）：替换全文 Rope 但**保留 Buffer id + 高亮
    /// 缓存**。换装前（挂载首块）已解析的可见窗口在新全文里逐位相同，尾交给 highlighter
    /// `tail_append` A0 门控跨版本复用→不再整窗零收益重解析（大 `.rs` 首窗 syntect
    /// ~620ms debug = 用户「打开 .rs 会卡一下」根因）。折叠/括号扫描仍走延后（同
    /// `set_rope_with_stats_defer`）。`tail_append_row` = 挂载首块行数（新内容起点）。
    /// **仅 open 流水线 EOF 收尾且未编辑时可调**；普通整篇替换仍走新 id 全量作废。
    pub fn set_rope_with_stats_keep_highlight(
        &mut self,
        text: Rope,
        max_line_chars: usize,
        line_width_histogram: crate::editor::buffer::LineWidthHistogram,
        tail_append_row: usize,
    ) {
        #[cfg(test)]
        CODE_EDITOR_FULL_RESET_CALLS.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        self.buffer.replace_text_keep_id(
            text,
            max_line_chars,
            line_width_histogram,
            tail_append_row,
        );
        self.reset_document_impl(true, true);
    }

    /// 同 [`Self::set_rope_with_stats_keep_highlight`]，并直接接管调用方（后台）算好的
    /// 精确文档形状（EOF 整篇换装：≤4MiB / 23MB+ 均不在 UI 线程做形状扫描/估计）。
    pub fn set_rope_with_stats_keep_highlight_with_shape(
        &mut self,
        text: Rope,
        max_line_chars: usize,
        line_width_histogram: crate::editor::buffer::LineWidthHistogram,
        tail_append_row: usize,
        shape: DocumentShape,
    ) {
        #[cfg(test)]
        CODE_EDITOR_FULL_RESET_CALLS.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        self.buffer.replace_text_keep_id_with_shape(
            text,
            max_line_chars,
            line_width_histogram,
            tail_append_row,
            shape,
        );
        self.reset_document_impl(true, true);
    }

    /// 直接替换文档形状（不推进版本、不改文本/行宽统计/行戳）：后台精确形状补齐用。
    pub fn apply_shape(&mut self, shape: DocumentShape) {
        self.buffer.apply_shape(shape);
    }

    /// 当前文档形状（行数、最长行字节/字符数、各类行计数）。
    pub fn document_shape(&self) -> &DocumentShape {
        self.buffer.shape()
    }

    /// 大文档「先瞬时显示、后台补齐统计」用：全文已经由 [`Self::set_rope_with_stats`]
    /// 挂上（统计为占位），后台算好真统计后 O(1) 修正横向滑动条量程/最长行。
    /// **要求调用方保证统计与当前文本一致**（打开后未编辑）。
    pub fn apply_stats(
        &mut self,
        max_line_chars: usize,
        line_width_histogram: crate::editor::buffer::LineWidthHistogram,
    ) {
        self.buffer
            .apply_stats(max_line_chars, line_width_histogram);
    }

    /// 一次性应用后台精确统计（行宽 + 文档形状）：等价先 [`Self::apply_stats`] 再
    /// [`Self::apply_shape`]（不推进版本；供 `ensure_stats_completed` 后台 heal 用）。
    pub fn apply_stats_with_shape(
        &mut self,
        max_line_chars: usize,
        line_width_histogram: crate::editor::buffer::LineWidthHistogram,
        shape: DocumentShape,
    ) {
        self.buffer
            .apply_stats_with_shape(max_line_chars, line_width_histogram, shape);
    }

    /// 「`Buffer::new`/`set_text` 抽样占位 / 近似形状」路径的后台补全：当前缓冲行宽统计
    /// 仍为抽样占位态 **或** `DocumentShape` 仍为近似/漂移态（`is_estimated()`；大文档
    /// 直连 `set_text`/`Buffer::new`、整树换装，未经 app 打开流水线的既有后台统计）时，
    /// 在后台 `compute_line_stats_and_shape` 单趟算出 `(max_line_chars, 直方图, 精确形状)`
    /// 后经 [`Self::apply_stats_with_shape`] O(1) 校正（镜像 app 打开流
    /// `finish_file_text` 的姿势与「已编辑」守卫语义）。
    ///
    /// 守卫：**文本自占位以来未编辑**（`Buffer` 的文档 id 与 version 均未变 —— id 防
    /// 期间被整篇换装成另一份文档、version 防被编辑）才 apply。单次触发
    /// （`stats_completion_attempted`）：在途期间不重复 spawn；apply 后精确统计使
    /// `stats_pending` 与 `shape.is_estimated()` 同时为 false（无重复后台循环）。
    /// 若 apply 守卫拒绝（扫描期间被编辑/换文档 → 快照已过期），复位
    /// `stats_completion_attempted = false` 并 notify，让后续 render 用**新快照**
    /// 重试补全（否则近似形状永久停留）；稳定态/无需补全时不再触发，不忙循环。
    /// render 每帧调用（仅两种待补态才做检查，O(1)）。
    pub fn ensure_stats_completed(&mut self, cx: &mut Context<Self>) {
        let pending = self.buffer.stats_pending();
        let estimated = self.buffer.shape().is_estimated();
        if (!pending && !estimated) || self.stats_completion_attempted {
            return;
        }
        self.stats_completion_attempted = true;
        #[cfg(test)]
        self.stats_completion_spawns
            .set(self.stats_completion_spawns.get() + 1);
        let buf_id = self.buffer.id();
        let ver = self.buffer.version();
        let rope = self.buffer.text().clone(); // O(1) COW 快照（后台只读）
        cx.spawn(async move |this, cx| {
            // 单趟扫描同时补齐行宽统计与精确形状（避免后台扫两遍）。
            let (mx, hist, shape) = cx
                .background_executor()
                .spawn(async move { crate::editor::buffer::compute_line_stats_and_shape(&rope) })
                .await;
            let _ = this.update(cx, |ed, cx| {
                // 同一文档、自占位以来未编辑（已编辑守卫）才 O(1) 校正。
                if ed.buffer.id() == buf_id && ed.buffer.version() == ver {
                    if ed.buffer.stats_pending() || ed.buffer.shape().is_estimated() {
                        ed.apply_stats_with_shape(mx, hist, shape);
                        // 最宽行/形状变了 → 横向内容宽/滚动条量程/长行策略消费方重排。
                        cx.notify();
                    }
                } else {
                    // 守卫拒绝（快照过期）：复位单次触发标记，后续 render 以新快照重试；
                    // 仅在仍处待补态时 notify 驱动下一帧（稳定文档不产生额外循环）。
                    ed.stats_completion_attempted = false;
                    if ed.buffer.stats_pending() || ed.buffer.shape().is_estimated() {
                        cx.notify();
                    }
                }
            });
        })
        .detach();
    }

    /// 大文档「分块渐进装配」追加一块已归一化文本（整行语义）：只把该块追到 Buffer
    /// 末尾并更新行数，**不重建列表 / 不回滚光标 / 不产生编辑事件**——打开期间的
    /// 滚动位置与撤销栈保留。首块仍走 [`Self::set_rope_with_stats`]（建立文档）。
    ///
    /// **不在此做折叠候选/括号配对扫描**（旧实现每块整篇重扫 → 打开 160k 行文档
    /// UI 线程卡 ~2s）。打开收尾（`file_ops` 末块落定）由 [`Self::refresh_fold_brackets`]
    /// 在后台统一重扫一次。
    pub fn append_mounted_chunk(
        &mut self,
        chunk: &str,
        chunk_max_chars: usize,
        chunk_hist: crate::editor::buffer::LineWidthHistogram,
    ) {
        self.buffer.append_chunk(chunk, chunk_max_chars, chunk_hist);
        if !chunk.is_empty() {
            // 追加块推进缓冲版本：背景 Long 行已落地结果/在途任务立即作废。
            self.invalidate_long_hl();
        }
        self.row_count = self.buffer.line_count().max(1);
        self.folds.set_total(self.row_count);
        // A1 WordWrap 段表同步到「折叠后可视行数」（占位；可见窗真值由 build_rows
        // 惰性修正）。P4/ISSUE#3：wrap=false 不消费段表 → 守卫，大档逐块打开不再
        // 每块 O(视觉行数)（收尾的 `resync_list → wrap_sync_after_rows` 会按 wrap
        // 状态置种子）。
        if self.wrap {
            self.wrap_index
                .set_total(self.folds.visual_line_count().max(1));
        }
    }

    /// 整篇替换文档后的通用复位（撤销/选区/横向滚动/标记清空 + 列表行数同步）。
    /// `defer_scans` 透传给 [`Self::resync_list`]：`false` = 同步重扫折叠候选/括号配对
    /// （内容全新、首屏即就绪，测试依赖）；`true` = 延到下一帧后台刷新（打开大文档
    /// 首块挂载走 [`Self::set_rope_with_stats_defer`]，首屏零同步重扫）。
    fn reset_document(&mut self, defer_scans: bool) {
        self.reset_document_impl(defer_scans, false);
    }

    /// [`Self::reset_document`] 的实现；`keep_highlight=true` 时**跳过高亮缓存作废**——
    /// 仅供大文档打开整篇换装（[`Self::set_rope_with_stats_keep_highlight`]）使用：换装后
    /// 顶部窗口与挂载首块逐位相同，由 `tail_append` A0 门控跨版本复用缓存，避免整窗
    /// 零收益重解析（大 `.rs` ~620ms debug）。
    fn reset_document_impl(&mut self, defer_scans: bool, keep_highlight: bool) {
        self.undo.clear();
        self.selection = Selection::collapsed(0);
        // 整篇替换 = 文档被换掉：查找匹配表全部失效，关条清高亮（保留 last_query 不重置）。
        self.find.close_bar();
        // 同步当前文档身份：换文档后 version 归零，缓存/新鲜度校验按 doc_id 拒绝旧文档结果。
        self.find.doc_id = self.buffer.id();
        // 整篇替换 = 文档被换掉：find 大档「无 ſ/K」memo 已随 Buffer 迁入内容实体，换文档
        // 即新 Buffer（新 id）或 replace_text_keep_id（版本推进）→ memo 自动失效，无需手动复位。
        // 任何进行中的鼠标拖选都失去意义，一并取消。
        // （否则 `set_text` 只收拢选区、却残留 `dragging=true`，宿主切回视图后仅移动
        // 鼠标就从 anchor=0 自动扩选——见 app::tests::*wysiwyg_toggle_off* 回归。
        // 走统一生命周期钩子，与 on_mouse_up/on_blur/on_mouse_up_out 同一复位语义。）
        self.cancel_mouse_drag();
        self.hscroll_cols = 0;
        self.marked_range = None;
        // 整篇替换 = 文档被换掉：同词高亮钉携带的绝对字节偏移/全文 ranges 全部失效，清钉
        // （其缓存键含文档 id + 行修订戳，重扫也无意义——钉的 focus/word 属旧文档）。
        self.word_hl = None;
        self.clear_ime_compose();
        self.last_edit = None;
        // 整篇替换：高亮增量登记 + 高亮缓存一并作废（下一帧整段重解析；
        // 防「新旧文档同 version=0」命中上一份文档的颜色）。
        self.hl_dirty = None;
        self.hl_top_fill_pending = None;
        self.hl_top_fill_denied = None;
        self.invalidate_long_hl();
        if !keep_highlight {
            self.highlighter.invalidate();
        }
        // 整树换文档：样式通道重置（不涉及新文档版本）→ 全局/括号样式修订推进。
        self.global_style_rev = self.global_style_rev.wrapping_add(1);
        self.bracket_style_rev = self.bracket_style_rev.wrapping_add(1);
        // 整篇替换：行级样式存储/缓存同样显式清空（`LineKey.doc_id` 随新 Buffer id 变化
        // 本已不可命中；仍显式清以回收旧条目内存，同防跨文档命中）。
        self.style_store.clear();
        self.sticky_hl_cache.clear();
        self.row_cache.clear();
        // 超长行宽度索引同源失效（doc_id 变化防旧索引命中新文档）。
        self.row_width_cache.clear();
        // 断行缓存同源失效（doc_id 变化防旧文档断行结果命中，显式清空回收内存）。
        self.wrap_cache.clear();
        // Markdown「所见即所得」滤镜缓存无需作废：缓存键含文档身份（`Buffer::id`，
        // O(1)）+ version，`Buffer::new` 后 version 归零、id 必新，也不会命中上一份
        // 文档的样式区间，`scan_window` 首扫即身份 miss → 按新文档自愈（M0.3；勿再手加
        // `md_decor.clear()` 兜底；命中帧零重哈希）。
        // 滚动目标回零（新文档从头开始；分帧增长中的深跳占位也随之复位）。
        self.desired_scroll.set(0.);
        // 整篇替换 = 新文档：就绪前暂存的旧滚动目标逻辑行失效，一并清位。
        self.pending_scroll_line = None;
        // 整篇替换 = 新文档：允许新一轮「行宽统计后台补全」触发（旧文档占位补全若
        // 在途会因文档 id 守卫天然失效）。
        self.stats_completion_attempted = false;
        // 诊断：`desired_scroll` 直写零的调用点（真机「47→2」若此处命中即编辑区被打回顶）。
        crate::diag::ed_scroll(
            "reset_document_impl.desired_zero",
            &format!(
                "row_count={} keep_highlight={keep_highlight}",
                self.row_count
            ),
        );
        // 整篇替换：折叠视图投影一并清空（文本结构已变）。
        self.folds.clear();
        self.resync_list(defer_scans);
    }

    /// 在选区处输入文本（等同连续打字：合并撤销、走同一编辑主链）。
    pub fn insert_text(&mut self, text: &str, cx: &mut Context<Self>) {
        self.insert_edit(self.selection.range(), text, EditIntent::Typing, cx);
    }

    /// 批量增量替换（切回「预览编辑测试」整篇写回用）：按**从后往前**应用一组互不
    /// 重叠、已整行对齐的 `(字节区间, 文本)`，把文档改写为目标内容。每处走
    /// [`Self::apply_edit_synced_core`] 的 O(log n) Rope 编辑 + 结构失效，高亮增量槽在
    /// 批次末尾统一发布一次，**不整篇
    /// 重建**（区别于 `set_text` 的 `reset_document`：保留滚动/折叠/行静态缓存，只在高亮
    /// 器按编辑登记/版本跳变局部重解析）——按 diff 改写大文档只在受影响区间重解析，
    /// 典型小改动落到数百 ms 内（旧整篇 `set_text` 级联重排 debug ~11s）。
    ///
    /// 语义对齐 `set_text`：清空撤销栈（写回 = 原子替换，undo/redo 不逐个回滚本次
    /// 写回事务）、光标收到行首、无编辑事件（宿主写回后自行同步行/字符计数与右栏）。
    /// 空列表 = no-op。
    pub fn apply_replaces(&mut self, replaces: &[(Range<usize>, String)]) {
        if replaces.is_empty() {
            return;
        }
        self.apply_replaces_calls
            .set(self.apply_replaces_calls.get() + 1);
        // 与 `set_text` 同语义：整篇写回 = 原子替换，撤销栈清空（旧内容快照作废）。
        self.undo.clear();
        let mut only_delta = None;
        for (range, text) in replaces.iter().rev() {
            // 缓冲写入 + 折叠同步 + 结构失效；高亮槽延后到批次末尾统一发布一次。
            let (_, delta) = self.apply_edit_synced_core(range.clone(), text, false);
            only_delta = Some(delta);
        }
        // 高亮槽：单 hunk 发布精确增量；多 hunk 留空走版本跳变回落。
        self.publish_hl_after_edits(replaces.len(), only_delta);
        // 与 `set_text` 一致：整篇写回后光标行首、无待重放的单笔编辑轨迹。
        self.selection = Selection::collapsed(0);
        self.last_edit = None;
        self.marked_range = None;
        self.clear_ime_compose();
        // 批量写回 = 文档在光标下被整篇改写：查找匹配表作废、关条清高亮（保留 last_query）。
        self.find.close_bar();
    }

    /// WYSIWYG 编辑日志**按序重放**（切回「预览编辑测试」有改动路径，方案2）：把 live2
    /// 缴存的 `(字节区间, 新文本)` op（含撤/重做的净逆操作）按发生顺序逐条应用到当前
    /// 缓冲区。两者从同一「toggle ON 的源码 COW Rope 快照」起步、live 会话期间本缓冲区
    /// 不被改写 → op 字节坐标恒等，按序重放即得最终态。语义对齐 [`Self::set_text`] /
    /// [`Self::apply_replaces`]：清空撤销栈（整篇写回 = 原子替换）、光标收行首、无编辑事件；
    /// 每处走 [`Self::apply_edit_synced_core`] 的 O(log n) Rope 编辑 + 结构失效，高亮增量槽
    /// 在批次末尾统一发布一次，**不整篇重建**（区别于 `set_text` 的 reset_document 级联）。
    ///
    /// **护栏**（护栏成本必须 O(编辑量)+O(1)，绝不做全篇 O(n) 比对——那会把 6.4MB 大文档
    /// 的「1 字符切回」顶到几十 ms）：先在临时 COW Rope 上按序干跑一次，逐 op 校验越界 /
    /// 切中多字节字符（这些会污染缓冲区，必须先拦下），最后做 **O(1) 总长度比对**——方案2
    /// 的现实漂移模式（CRLF / BOM / 漏 op）**全部改变总字节长**，长度不等即拦截返回
    /// `false`；同长异字在「同源 Rope + 确定性 op」下不可能发生（且由 app 层全文等价测试
    /// 兜底）。干跑 + 长度栏都不通过 → **不改动缓冲区**，由调用方回退既有行级 diff 管线
    /// （`app::diff`）。
    pub fn apply_live_replay(
        &mut self,
        ops: &[(Range<usize>, gpui::SharedString)],
        expected: &str,
    ) -> bool {
        if ops.is_empty() {
            return expected == self.text_string();
        }
        let exp_len = expected.len();
        // —— 干跑自检（护栏）：逐 op 边界/字符边界校验 + 终态 O(1) 长度栏 ——
        let mut probe = self.buffer_text().clone();
        for (r, t) in ops {
            if r.start > r.end || r.end > probe.len() {
                return false;
            }
            if !probe.is_char_boundary(r.start) || !probe.is_char_boundary(r.end) {
                return false;
            }
            probe.replace(r.clone(), t.as_ref());
        }
        if probe.len() != exp_len {
            return false;
        }
        // —— 自检通过：落盘（与 apply_replaces 同语义的原子整篇写回）——
        self.undo.clear();
        let mut only_delta = None;
        for (range, text) in ops {
            let (_, delta) = self.apply_edit_synced_core(range.clone(), text.as_ref(), false);
            only_delta = Some(delta);
        }
        self.publish_hl_after_edits(ops.len(), only_delta);
        self.selection = Selection::collapsed(0);
        self.last_edit = None;
        self.marked_range = None;
        self.clear_ime_compose();
        // 批量写回 = 文档被整篇改写：查找匹配表作废、关条清高亮（保留 last_query）。
        self.find.close_bar();
        self.live_replay_calls.set(self.live_replay_calls.get() + 1);
        true
    }
    /// （仅测试）本实例成功走 `apply_live_replay`（方案2 op 重放）的次数。
    // cfg(test) 探针面：拆 crate 后被 markdown 测试跨 crate 消费，转无条件 pub。
    pub fn live_replay_calls(&self) -> usize {
        self.live_replay_calls.get()
    }

    /// （仅测试）本实例成功走 `apply_replaces`（行级 diff 兜底）的次数（非空替换）。
    // cfg(test) 探针面：拆 crate 后被 markdown 测试跨 crate 消费，转无条件 pub。
    pub fn apply_replaces_calls(&self) -> usize {
        self.apply_replaces_calls.get()
    }

    /// （仅测试）后台折叠候选/括号配对落地次数 `(增量, 整篇)`——断言结构编辑后
    /// 走增量路径而非 O(全文) 整篇重扫。
    #[cfg(test)]
    pub(crate) fn test_scan_landings(&self) -> (usize, usize) {
        (self.scan_inc_landings.get(), self.scan_full_landings.get())
    }

    /// （仅测试）**同步**执行一轮折叠候选/括号配对刷新并落地——跳过 gpui 后台
    /// executor 调度（测试执行器对第二个及以后的 render 内 `cx.spawn` 不再轮询，
    /// 属观测器材性，生产由真实事件循环驱动），与后台刷新共用同一计算入口
    /// （[`crate::editor::fold::compute_fold_brackets`]）。返回是否走了增量路径。
    #[cfg(test)]
    pub(crate) fn test_scan_sync_land(&mut self) -> bool {
        use config::limits::FOLD_CANDIDATE_FULL_MAX_LINES as SCAN_LIMIT;
        if !self.scan_dirty_edit {
            return false; // 无待刷新：不落地、不计数
        }
        self.scan_dirty_edit = false;
        let rope = self.buffer.text();
        // 与生产 `refresh_fold_brackets` 共用同一条借用型 Rope 访问器路径
        // （`compute_fold_brackets_rope`）：不物化 Vec<LineText>/逐行 String，Extreme 行
        // 只扫行首前缀；同步与后台输出逐位一致（fold.rs 恒等测试护）。
        let (folds, brackets, bracket_chars, nfb, npb, nfsnaps, nbsnaps, was_incremental) =
            crate::editor::fold::compute_fold_brackets_rope(
                rope,
                self.row_count,
                SCAN_LIMIT,
                &self.fold_candidates,
                &self.bracket_pairs,
                &self.bracket_char_depths,
                &self.fold_boundaries,
                &self.bracket_boundaries,
                &self.fold_snapshots,
                &self.bracket_snapshots,
                self.scan_pending_edit,
                self.scan_multi_edit,
            );
        self.fold_candidates = folds;
        self.fold_candidates.sort_by_key(|f| f.start);
        self.bracket_pairs = brackets;
        self.bracket_pairs.sort_by_key(|p| p.open_line);
        self.bracket_char_depths = bracket_chars;
        self.bracket_char_depths.sort_by_key(|c| (c.line, c.col));
        // 括号字符覆色输入变化（不涉及缓冲版本）→ 括号样式修订 +1。
        self.bracket_style_rev = self.bracket_style_rev.wrapping_add(1);
        // Sticky Scroll 块头缓存随折叠/括号落地重建。
        self.rebuild_sticky_headers();
        self.fold_boundaries = nfb;
        self.bracket_boundaries = npb;
        self.fold_snapshots = nfsnaps;
        self.bracket_snapshots = nbsnaps;
        self.scan_pending_edit = None;
        self.scan_multi_edit = false;
        if was_incremental {
            self.scan_inc_landings.set(self.scan_inc_landings.get() + 1);
        } else {
            self.scan_full_landings
                .set(self.scan_full_landings.get() + 1);
        }
        was_incremental
    }

    /// 底层 Rope（只读；O(1) COW 快照给后台线程）。
    pub fn text(&self) -> &Rope {
        self.buffer.text()
    }

    /// Rope 别称（语义化：给预览同步取快照）。
    pub fn rope(&self) -> &Rope {
        self.buffer.text()
    }

    /// 整篇文本（O(n) 物化；导出/保存用）。
    pub fn text_string(&self) -> String {
        self.buffer.to_string()
    }

    /// 兼容 `EditorState::value()`：返回全文 String（保存/测试用）。
    pub fn value(&self) -> String {
        self.buffer.to_string()
    }

    /// 编辑版本号：每次编辑 +1（预览同步判断“扫描期间是否有新编辑”）。
    pub fn version(&self) -> u64 {
        self.buffer.version()
    }

    /// 文本行数（LF 计行，尾换行含幻影空行）——编辑器行模型语义。
    pub fn line_count(&self) -> usize {
        self.buffer.line_count()
    }

    /// 状态栏显示用行数（`str::lines()` 语义：`"a\nb\n"`→2，尾换行不追加一行）。
    pub fn display_line_count(&self) -> usize {
        self.buffer.display_line_count()
    }

    /// 字符总数。
    pub fn char_count(&self) -> usize {
        self.buffer.char_count()
    }

    /// 行内字符列 → 字节偏移（越界夹到行尾；搜索跳转/程序化定位用）。
    pub fn offset_for_line_col(&self, line: usize, column_char: usize) -> usize {
        self.buffer.offset_for_char_column(line, column_char)
    }

    /// 宿主导入/模式切换写回后恢复源码视口与选区（不置脏、不产生撤销、不发事件）：
    /// `top_line=None` 时按恢复后的光标所在行定位视口顶；偏移先夹到缓冲边界、再向下
    /// 取整到字符边界（避免多字节字符中部非法选区）；`anchor/head` 为同源字节偏移
    /// （折叠光标时相等）。**不更新查找锚点**（恢复视图/选区非用户显式光标操作，保持
    /// 现有 find 起点语义；显式选区收口见 [`Self::set_selection_range`]）。
    pub fn restore_view_and_selection(
        &mut self,
        top_line: Option<usize>,
        anchor: usize,
        head: usize,
    ) {
        let a = self.buffer.clip(anchor);
        let h = self.buffer.clip(head);
        let (a, h) = {
            let text = self.buffer.text();
            (text.floor_char_boundary(a), text.floor_char_boundary(h))
        };
        self.selection = Selection::from_range(a, h);
        // 程序化定位不并入撤销合并组（与 set_selection_range / set_caret_to 同姿势）。
        self.undo.set_cooperative(false);
        self.caret.kick();
        let line = top_line.unwrap_or_else(|| self.buffer.line_of_offset(h));
        let line = line.min(self.buffer.line_count().saturating_sub(1));
        self.scroll_to_line(line);
    }

    /// 选中字节区间（搜索跳转高亮/程序化选区）：滚动到可见并通知。
    /// 统一显式选区收口：同步查找锚点到 `selection.head()`（非 find 自身选中——find 静默
    /// 选中走 `find_select_match_silent`/`restore_replace_selection_silent` 直接写 selection，
    /// 不经本入口；仅在查找打开/可见时写入，见 [`Self::sync_find_anchor_from_selection`]）。
    pub fn set_selection_range(&mut self, range: Range<usize>, cx: &mut Context<Self>) {
        let s = self.buffer.clip(range.start);
        let e = self.buffer.clip(range.end);
        self.selection = Selection::from_range(s, e);
        self.undo.set_cooperative(false);
        self.caret.kick();
        // 程序化显式选区变化统一收口 → 同步查找锚点（侧栏搜索 set_caret_to +
        // set_selection_range 的最终锚 = 本选区 head，即匹配尾）。
        self.sync_find_anchor_from_selection();
        self.reveal_caret();
        // 程序化定位（搜索跳转/侧边栏目录）也发光标变化事件，状态栏跟随。
        cx.emit(EditorEvent::SelectionChanged);
        cx.notify();
    }

    /// 光标位置 `(行 0 基, 字符列 0 基)`。
    pub fn cursor_position(&self) -> (usize, usize) {
        let h = self.selection.head();
        (self.buffer.line_of_offset(h), self.buffer.char_column(h))
    }

    /// 取走最近一次编辑的字节区间 `(start, old_end, new_end)`（当前文本坐标）。
    /// 供预览增量扫描累积 dirty；取走后清空。
    pub fn take_last_edit(&mut self) -> Option<(usize, usize, usize)> {
        self.last_edit.take()
    }

    /// 清空 IME 组合撤销状态（组合非正常提交结束：取消/unmark/失焦/整篇替换/写回）。
    /// 组合起点锚定与截断深度随之失义，必须复位——否则下一组合会被当成旧组合的
    /// 延续、跳过锚定、提交时按旧深度过度截断（见 `view/input.rs` 组合状态机）。
    pub(super) fn clear_ime_compose(&mut self) {
        self.ime_compose_undo_depth = None;
        self.ime_compose_anchor = None;
    }

    /// 软换行开关（A1 WordWrap，设计 B7/C13）。
    ///
    /// 本切片只做**状态 + 失效**（断行实际由渲染态驱动——断行宽在 render 期才有）：
    /// - `wrap` 字段翻转；
    /// - 段表回到「全体 1 段」恒等态（`WrapIndex::mark_edit`）：wrap=false 恒走旧路径
    ///   （1 逻辑行 = 1 段 = 现状）；wrap=true 由下一帧 render 按当前可见窗逐行重算
    ///   段数后惰性修正（D8a 超窗估计占位）；
    /// - 断行缓存清空（断行结果按档失效）。
    pub fn set_soft_wrap(&mut self, enable: bool) {
        if self.wrap == enable {
            return;
        }
        self.wrap = enable;
        // A1：开关后段表同步到「当前折叠后可视行数」（字符宽预算占位种子；可见窗真值
        // 由 build_rows / `converge_wrap_segments` 惰性校正）。`wrap_sync_after_rows` 内部
        // 有 `self.wrap` 门控：enable 时播种、disable 时（wrap=false 不消费段表）早退。
        self.wrap_sync_after_rows();
        // 断行缓存按档失效（断行结果按档失效）。
        self.wrap_cache.clear();
        // 渲染（段表/窗口/量程随 `scroll_item_count` 在下一帧自动改观）。
    }

    /// 概览标尺（find 命中轨道标记）运行时开关。默认 `config::layout::OVERVIEW_RULER`；
    /// 宿主面板渲染期逐帧推送模型值。无需失效——`overview_markers`/`ruler_markers` 每
    /// 渲染帧从 find 状态现算，无按开关缓存的键。
    pub fn set_overview_ruler(&mut self, enable: bool) {
        self.overview_ruler = enable;
    }

    /// 编辑区代码标题吸顶（Sticky Scroll）运行时开关。默认 `config::layout::STICKY_SCROLL`；
    /// 宿主面板渲染期逐帧推送模型值。无需失效——`compute_sticky_chain` 每渲染帧现算
    /// （关 → 空链 → 钉头消失/滚动量程归位），无按开关缓存的键。
    pub fn set_sticky_scroll(&mut self, enable: bool) {
        self.sticky_scroll = enable;
    }

    /// A1 WordWrap：**行数/折叠结构变化**后重同步段表——按「折叠后可视行」逐行重新
    /// **种子**（字符宽预算占位，P4/D8）并置收敛前沿 0（后台摊平分批校正真值）。
    /// ISSUE#1 失效源：编辑/undo/redo/fold 切换会改变可视行动画 index 或行内断行数，
    /// 不失效则段表漂移（total_rows/量程/命中/gutter 错）。
    ///
    /// **P4/ISSUE#3 门控**：wrap=false 恒走旧路径（`scroll_item_count`/`build_rows`/
    /// `gutter`/命中全部按 `self.wrap` 分支，段表完全不消费）——不再每次行数变化整表
    /// 重建（原 `set_total`+`mark_edit` = O(视觉行数) 空转），false 路径零开销。
    pub(super) fn wrap_sync_after_rows(&mut self) {
        if !self.wrap {
            return;
        }
        #[cfg(test)]
        {
            self.wrap_sync_calls += 1;
        }
        let vcount = self.folds.visual_line_count().max(1);
        // 逐可视行算「字符宽预算」段数近似（比恒 1 段更接近真值）：精确由下一帧
        // render 的 `converge_wrap_segments` 按预算逐行 shape 校正收敛（D8a）。
        let estimates: Vec<usize> = (0..vcount)
            .map(|v| self.estimate_wrap_segments(v))
            .collect();
        self.wrap_index.rebuild_estimate(&estimates);
    }

    /// P4/D8：每（折叠后）可视行按**字符宽预算**近似段数 = `ceil(行字符数 ÷ (断行宽÷字宽))`，
    /// 恒 ≥1。占位种子口径（非精确真值——真实断行受词断/标点/全角与 gpui 像素断行
    /// 影响，由后台 shape 校正）；`wrap=false` / 断行宽未就绪 → 恒 1。
    pub(super) fn estimate_wrap_segments(&self, vis: usize) -> usize {
        let wa = self.wrap_width_px.max(0.);
        if !self.wrap || wa <= 1. {
            return 1;
        }
        let logical = self
            .folds
            .logical_row(vis.min(self.folds.visual_line_count().saturating_sub(1)));
        let line_len = self.buffer.line_len(logical);
        if line_len == 0 {
            return 1;
        }
        // Extreme 行：软折行下恒单条横向视觉行（不参与普通折行，也不扫描/复制整行）。
        if LinePolicy::wrap_single_row(LinePolicy::class_of(line_len)) {
            return 1;
        }
        let chars = self.buffer.line_char_count(logical);
        let cw = self.char_width.as_f32().max(1.);
        let per = (wa / cw).max(1.);
        ((chars as f32 / per).ceil() as usize).max(1)
    }

    /// 字号覆盖（px；`None` 走主题默认）。由应用 Ctrl+=/- 调节。
    ///
    /// 幂等：值未变直接 no-op（宿主渲染期每帧推送同一字号时不得反复清
    /// `metrics_ready`/字体度量与行宽索引缓存）；仅真正变化才置 `metrics_ready=false`。
    pub fn set_font_override(&mut self, size_px: Option<f32>) {
        if self.font_override == size_px {
            return;
        }
        self.font_override = size_px;
        self.metrics_ready = false;
    }

    /// 当前生效字号（px）。
    pub fn font_size_px(&self) -> f32 {
        self.font_size.as_f32()
    }

    pub fn buffer_text(&self) -> &ropey::Rope {
        self.buffer.text()
    }

    pub fn selection(&self) -> Selection {
        self.selection
    }

    /// 光标移动到字节偏移（折叠选区）。
    pub fn set_caret_to(&mut self, offset: usize) {
        self.selection.place(self.buffer.clip(offset));
        // 程序化显式光标跳转（侧栏搜索/目录/测试）→ 同步查找锚点（find 自身不调用本入口）。
        self.sync_find_anchor_from_selection();
        self.undo.set_cooperative(false);
    }

    pub fn can_undo(&self) -> bool {
        self.undo.can_undo()
    }

    pub fn can_redo(&self) -> bool {
        self.undo.can_redo()
    }

    /// 编辑 mutation 前快照（行数 + 折叠后可视行数），供 [`Self::commit_edit_delta`] 判断
    /// 行结构/可视行数是否变化。
    pub(super) fn capture_edit_origin(&self) -> EditOrigin {
        EditOrigin {
            prev_rows: self.row_count,
            visual_before: self.folds.visual_line_count(),
        }
    }

    /// 统一编辑提交：按固定顺序更新行数/长行高亮/折叠/高亮增量/换行段表。
    /// 调用方须已完成 buffer mutation，并在 mutation 前用 [`Self::capture_edit_origin`]
    /// 取好 `origin`。`publish_hl=false` 时不改高亮增量槽（供批量路径归并后自行发布）。
    pub(super) fn commit_edit_delta(
        &mut self,
        origin: EditOrigin,
        delta: EditDelta,
        effects: EditEffects,
    ) {
        self.row_count = self.buffer.line_count().max(1);
        // 编辑推进版本：背景 Long 行结果与在途任务立即作废（跨行上下文可能变化）。
        self.invalidate_long_hl();
        // 折叠同步：编辑进折叠体 → 自动展开；折叠后整体平移；锚被删 → 丢弃。
        self.folds.sync_edit_lines(
            delta.first_old,
            delta.last_old,
            delta.insert_lines(),
            self.row_count,
        );
        // 编辑推进版本：顶部过扫待补/no-retry 登记属于旧版本，立即作废。
        self.hl_top_fill_pending = None;
        self.hl_top_fill_denied = None;
        // 高亮增量登记：编辑前最小受影响行 + 编辑后首个未变尾部行 + 净行增量。
        // （一次性消费；`Highlighter` 据此从 `first_old - 回看` 局部重解析并收敛早退。）
        if effects.publish_hl {
            self.hl_dirty = delta.to_hl_dirty();
        }
        // A1 WordWrap（ISSUE#1 失效源）：`row_count` 变化（插/删换行）**或**折叠同步
        // 改变了可视行数（编辑进折叠体自动展开）→ 段表按可视行动画 index 全部失效。
        // A1 ISSUE#4：**行内编辑**（不改行结构、上面的重建不触发）也会让已收敛/半收敛
        // 段表在受影响行处 stale → 收敛前沿回缩到受影响首可视行。
        // wrap 关闭时段表不被消费 → 归一为 Skip（与各分支内 `self.wrap` 门控等价）。
        let wrap = if self.wrap {
            effects.wrap
        } else {
            WrapPolicy::Skip
        };
        match wrap {
            WrapPolicy::Normal => {
                if self.row_count != origin.prev_rows
                    || self.folds.visual_line_count() != origin.visual_before
                {
                    self.wrap_sync_after_rows();
                }
                let vis_affected = self.folds.visual_row(delta.first_old);
                self.wrap_index.rewind_converge(vis_affected);
            }
            WrapPolicy::FastIdentity => {
                if self.row_count != origin.prev_rows
                    || self.folds.visual_line_count() != origin.visual_before
                {
                    self.wrap_index
                        .set_total(self.folds.visual_line_count().max(1));
                    self.wrap_index.mark_edit();
                }
                let vis_affected = self.folds.visual_row(delta.first_old);
                self.wrap_index.rewind_converge(vis_affected);
            }
            WrapPolicy::Skip => {}
        }
    }

    /// 就地编辑并同步行数（O(log n) 缓冲编辑）。固定窗口虚拟化下列表条目数与文档
    /// 无关，无需 splice——只更新 `row_count`；后续 `reveal_caret` 会按新光标行
    /// 重新定位窗口。
    pub(super) fn apply_edit_synced(
        &mut self,
        range: Range<usize>,
        text: &str,
    ) -> crate::editor::buffer::Edit {
        self.apply_edit_synced_core(range, text, true).0
    }

    /// 批量路径末尾统一发布高亮增量槽：单 edit 发布精确增量，多 edit 留空走版本跳变
    /// 整段重解析回落；0 edit 为 no-op（不覆盖槽）。1/multi edit 批次后清零顶部过扫
    /// 待补/denied。
    fn publish_hl_after_edits(&mut self, edits: usize, only_delta: Option<EditDelta>) {
        if edits == 0 {
            return;
        }
        self.hl_dirty = if edits == 1 {
            only_delta.and_then(EditDelta::to_hl_dirty)
        } else {
            None
        };
        self.hl_top_fill_pending = None;
        self.hl_top_fill_denied = None;
    }

    /// [`Self::apply_edit_synced`] 的可复用核心：返回 `Edit` 与显式 [`EditDelta`]，
    /// `publish_hl=false` 时高亮增量槽由批量调用方（B1c）归并后自行发布。
    pub(super) fn apply_edit_synced_core(
        &mut self,
        range: Range<usize>,
        text: &str,
        publish_hl: bool,
    ) -> (crate::editor::buffer::Edit, EditDelta) {
        // WY_TRACE breakdown：编辑主链「缓冲应用」段（O(log n) Rope 编辑 + 高亮增量登记）。
        let _t_apply = crate::prof::begin();
        // 先取编辑前快照与被替换区间的**编辑前**行跨度（折叠区间同步需要，编辑后行号已变）。
        let origin = self.capture_edit_origin();
        let line_a = self.buffer.line_of_offset(range.start);
        let line_b = self.buffer.line_of_offset(range.end);
        let edit = self.buffer.apply_edit(range, text);
        let insert_rows = text.matches('\n').count() + 1;
        let delta = EditDelta::new(line_a, line_b, insert_rows);
        self.commit_edit_delta(
            origin,
            delta,
            EditEffects {
                publish_hl,
                wrap: WrapPolicy::Normal,
            },
        );
        // 折叠候选 / 括号配对：**不再同步整篇重扫**（大文档逐键卡顿）。行数变了或
        // 文本含括号字符 → 登记**单个**受影响行段描述，由下一帧 render 挂起一轮
        // 后台**增量**刷新（受影响包络局部重扫 + 尾部行号平移，见 `fold.rs`）。
        let has_bracket =
            text.bytes().any(is_bracket_byte) || edit.old_text.bytes().any(is_bracket_byte);
        if self.row_count != origin.prev_rows || has_bracket {
            // min_stop = 新坐标下首个未受影响行（替换文本占 `insert_rows` 行）。
            self.mark_scan_dirty_incremental(
                delta.first_old,
                delta.tail_new(),
                delta.line_delta(),
            );
        }
        crate::prof::end("ed.apply_sync", _t_apply);
        (edit, delta)
    }

    /// 大档「find 全部替换」后台化路径的**主线程核心交换**：把后台建好的新全文 Rope
    /// **整树交换**（O(1) 字段交换，见 [`Buffer::replace_text_full`]）+ 派生状态**定向失效**
    /// ——逐项对等 [`Self::apply_edit_synced`]（高亮增量 / 折叠同步 / 段表失效 / 括号
    /// 扫描登记），但**不做** `replace_region` 的应用期两次全档行扫（后台已建好新文；
    /// 行宽统计转抽样占位由 `ensure_stats_completed` 后台补齐，对齐大档打开通融语义）。
    /// 返回可逆 `Edit`（撤销/重做文本已在后台备好，主线程零大拷贝）。调用方
    /// （[`Self::finish_replace_all_background`]）负责撤销事务/选区/查找失效/通知尾部。
    fn apply_replace_all_swap(&mut self, payload: AsyncReplacePayload) -> crate::editor::buffer::Edit {
        let dbg = std::env::var_os("RPX_DEBUG").map(|_| std::time::Instant::now());
        // 编辑前快照 + 受影响行跨度（buffer 尚未交换，偏移仍锚旧文，供折叠同步/高亮增量登记）。
        let origin = self.capture_edit_origin();
        let line_a = self.buffer.line_of_offset(payload.start);
        let line_b = self.buffer.line_of_offset(payload.start + payload.old_span.len());
        if let Some(t) = dbg {
            eprintln!("[RPX] line_of_offset {:?}ms", t.elapsed().as_secs_f64() * 1000.0);
        }
        // 整树交换 + 版本推进 + 行宽统计抽样占位（O(1)，无全行扫）。
        let edit = self.buffer.replace_text_full(payload.new_text, payload.start);
        if let Some(t) = dbg {
            eprintln!("[RPX] replace_text_full {:?}ms", t.elapsed().as_secs_f64() * 1000.0);
        }
        // 行数/括号触发已由后台在构建 payload 时算好（主线程免 O(新文) 全扫）。
        let delta = EditDelta::new(line_a, line_b, payload.insert_rows);
        self.commit_edit_delta(
            origin,
            delta,
            EditEffects {
                publish_hl: true,
                wrap: WrapPolicy::FastIdentity,
            },
        );
        // 折叠候选 / 括号配对：行数变了或含括号字符 → 增量扫描登记（下一帧后台刷新）。
        // `has_bracket` 后台预判（见 `build_replace_all_payload`），主线程免新文扫描。
        if self.row_count != origin.prev_rows || payload.has_bracket {
            self.mark_scan_dirty_incremental(
                delta.first_old,
                delta.tail_new(),
                delta.line_delta(),
            );
        }
        // 整树交换 = 新内容 → 行宽统计回抽样占位，允许新一轮后台补全（镜像整篇替换）。
        self.stats_completion_attempted = false;
        edit
    }

    /// 大档「find 全部替换」后台化的**主线程提交主链**（`find_goto::start_replace_all_background`
    /// 后台产物经此毫秒级落地）：镜像 [`Self::insert_edit`]（`editing.rs`）的撤销事务 /
    /// 选区 / 光标 / 查找失效 / 通知尾部 + [`Self::apply_replace_all_swap`] 的 O(1) 整树交换。
    /// 测试探针 [`Self::replace_all_commit_ms`]：本函数全程主线程墙钟（判别式：撤 O(1)
    /// 交换改回 `apply_edit_synced` 全行扫 → 大档升至 ~4.2s → 红）。
    pub(super) fn finish_replace_all_background(
        &mut self,
        payload: AsyncReplacePayload,
        cx: &mut Context<Self>,
    ) {
        if self.readonly {
            return;
        }
        let _dbg = std::env::var_os("RPX_DEBUG").map(|_| std::time::Instant::now());
        #[cfg(test)]
        let _t_commit = std::time::Instant::now();
        // commit 时（swap 前）捕获选区 + 视口内容锚：后台运行期间用户可能已移动选区/滚动，
        // 必须映射「此刻」的状态，不能沿用派发时快照。视口锚记逻辑行/段/偏移而非旧 px
        // （swap 后 FastIdentity 段表重置为 1 段/行，旧 px 会指向另一逻辑行）。
        let before_sel = self.selection;
        let top_anchor = self.capture_replace_top_anchor();
        let saved_hscroll = self.hscroll_cols;
        // 撤销事务（单撤销单元，同 insert_edit(Atomic)）：before 选区 = 当前选区。
        self.undo
            .start_tx(EditIntent::Atomic, (before_sel.anchor, before_sel.head));
        if let Some(t) = _dbg {
            eprintln!("[RPX] start_tx {:.2}ms", t.elapsed().as_secs_f64() * 1000.0);
        }
        // 整树交换 + 派生定向失效（O(1)，不做 replace_region 全行扫）。
        // 替换区间几何元数据在 payload 被消费前取出（Edit 文本已瘦身，undo/redo 整树
        // 分支的 bounding box / 折叠同步据此推导，见 `ReplaceMeta`）。
        let replace_meta = crate::editor::undo::ReplaceMeta {
            start: payload.start,
            old_len: payload.old_span.len(),
            new_len: payload.new_span.len(),
        };
        // 惰性撤销三件套在 payload 被消费前克隆取出（matches 旧坐标 + 逐段原文 + 替换串，
        // KB 级）：随替换事务保存、替代旧「两棵全文 Rope 快照」——undo/redo 时后台由
        // 活文本 + 三件套重建全文 → 主线程 O(1) 整树换装，用户 126MB 档替换后内存回落
        // ≈ 活文本 + 匹配表（见 `undo::attach_replace_lazy` / `editing::start_lazy_apply`）。
        let lazy_matches = payload.matches.clone();
        let lazy_orig = payload.orig.clone();
        let lazy_repl = payload.repl.clone();
        // 把 commit 时选区经旧匹配区间映射到替换后偏移（方向保持）。
        let (mapped_anchor, mapped_head) =
            map_replace_selection(&lazy_matches, lazy_repl.len(), before_sel);
        let edit = self.apply_replace_all_swap(payload);
        if let Some(t) = _dbg {
            eprintln!("[RPX] swap+derived {:.2}ms", t.elapsed().as_secs_f64() * 1000.0);
        }
        // swap 内已完成 fold/wrap 同步（含 FastIdentity 段表重置）→ 先按新表恢复视口
        // 内容锚（旧 px 坐标系已失效）。lazy 三件套尚未移交 undo，可零克隆复用。
        self.restore_replace_top_anchor(top_anchor, &lazy_matches, lazy_repl.len());
        // Edit 已瘦身：插入区/被替换区终点与本事务尾段几何改由替换区间元数据推导。
        let head = replace_meta.start + replace_meta.new_len;
        let old_end = replace_meta.start + replace_meta.old_len;
        self.last_edit = Some((replace_meta.start, old_end, head));
        self.undo.push_edit(edit);
        // 惰性撤销三件套挂到本替换事务（不持全文 Rope；undo/redo 后台重建，见
        // `editing.rs::start_lazy_apply` 的逆/正向重建义务）。
        self.undo.attach_replace_lazy(lazy_matches, lazy_orig, lazy_repl);
        self.undo.attach_replace_meta(replace_meta);
        // 静默恢复映射后的选区（方向保持、不滚动、不 reveal_caret）；视口已在 swap 后
        // 按新 fold/wrap 表恢复内容锚。
        self.restore_replace_selection_silent(mapped_anchor, mapped_head);
        self.undo.set_cooperative(false);
        // 内存修复（3×→2×，2026-12-06）：本替换事务**立即**入 undo 栈并触发字节逐出。
        // 不显式 commit 时事务滞留 pending，靠下一次 start_tx 才 commit_pending 入栈；
        // 而字节逐出 `while total>UNDO_BYTE_CAP && len>1`（undo.rs:378）对栈仅 1 条时
        // 不触发 → 第 1 条事务（持原档+中间档）在 R2 完成↔下一次提交之间常驻栈上、pending
        // 再持 R2 事务（中间+新）→ 原+中间+新 **3 棵**全文并存（用户实测 190→340→487MB）。
        // 显式 commit 后：本次 finish 即入栈 + 逐出最旧一条，栈恒 1 条大事务、内存停 2×。
        // after = 映射后选区；commit 后 pending 腾空，undo()/redo() 照常 pop/push，
        // 撤销恢复 before、重做恢复映射后选区（语义不变）。
        self.undo
            .commit((self.selection.anchor, self.selection.head));
        self.caret.kick();
        self.set_hscroll(saved_hscroll);
        if let Some(t) = _dbg {
            eprintln!("[RPX] post-edit {:?}", t.elapsed().as_secs_f64() * 1000.0);
        }
        // 文本变更：查找匹配表按 buffer 版本失效重算（防抖同一条路径，见 find_edit_invalidate）。
        self.find_edit_invalidate(cx);
        if let Some(t) = _dbg {
            eprintln!("[RPX] find_invalidate {:?}", t.elapsed().as_secs_f64() * 1000.0);
        }
        cx.emit(EditorEvent::Edited);
        cx.notify();
        #[cfg(test)]
        self.replace_all_commit_ms
            .set(_t_commit.elapsed().as_secs_f64() * 1000.0);
    }

    /// 登记一次「折叠候选 / 括号配对后台增量刷新」的受影响行段：
    /// - 自上落地后仍只有**一个**未落地编辑段 → 记入 [`Self::scan_pending_edit`]；
    /// - 已有未落地段（本次是第二个或更多）→ 置 [`Self::scan_multi_edit`]（增量
    ///   前提不成立，下一轮退整篇重扫兜底），并始终打 [`Self::scan_dirty_edit`]。
    ///
    /// `line_a` = 编辑首行（编辑前坐标），`min_stop` = 新坐标下首个未受影响行
    /// （受影响包络闭区间上界），`delta` = 净行增量（新行数 − 旧行数）。
    pub(super) fn mark_scan_dirty_incremental(
        &mut self,
        line_a: usize,
        min_stop: usize,
        delta: i64,
    ) {
        self.scan_dirty_edit = true;
        if self.scan_multi_edit || self.scan_pending_edit.is_some() {
            self.scan_multi_edit = true;
        } else {
            self.scan_pending_edit = Some((line_a, min_stop, delta));
        }
    }

    /// 测试用：undo 栈当前事务数（探针断言「两次替换后栈恒 1 条」，映射
    /// [`Self::finish_replace_all_background`] 末尾显式 `undo.commit` 的逐出效果）。
    #[cfg(test)]
    pub(crate) fn test_undo_tx_count(&self) -> usize {
        self.undo.test_undo_tx_count()
    }

    /// 测试用：undo 是否存在滞留 pending 事务（探针断言「替换完成后 pending 已清空」；
    /// 修复前两次替换后 pending 仍持第 2 对 Rope → 红）。
    #[cfg(test)]
    pub(crate) fn test_undo_pending_exists(&self) -> bool {
        self.undo.test_undo_pending_exists()
    }
}
