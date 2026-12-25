//! 行级物化 / 语法分片补色。`build_rows` 行数据窗口构建、行样式覆盖（`row_*`）与
//! syntect 分片补色（`syntect_fill_deferred` / `fill_place`）。（光标可见性已下沉
//! `editor_core::caret`，本批 Pattern 1。）

// 行折叠类型较长 → 放行
#![allow(clippy::type_complexity)]

use super::{merge_highlights, render};

use std::{ops::Range, rc::Rc};

use gpui::{Context, HighlightStyle, Hsla, SharedString, Window, px};

use super::{
    CodeEditor, HL_FILL_BUDGET_BYTES, HL_FILL_BUDGET_ROWS, HL_LOOKBACK_LINES, HlFill, LineStyle,
    RowContent, RowData, StickyHlKey, StyleLineKey, StyleLineStore, StyleRuns, StyleWindow,
    WordHlMode, bracket_chars_range, effective_bracket_rev, empty_style_runs,
};
use crate::editor::Buffer;
use crate::editor::fold::BracketChar;
use crate::editor::highlight::{
    CachedRowOrigin, Highlighter, TopFillOutcome, VisibleAccept,
};
use crate::editor::line_stats::{LineClass, LinePolicy};
use crate::editor::markdown::MarkdownDecor;

/// syntect `(Range, Hsla)` runs → 仅色 `HighlightStyle`（每行仅存储未命中时转换一次）。
fn convert_syntect_runs(runs: &[(Range<usize>, Hsla)]) -> Vec<(Range<usize>, HighlightStyle)> {
    runs.iter()
        .map(|(r, c)| {
            (
                r.clone(),
                HighlightStyle {
                    color: Some(*c),
                    ..Default::default()
                },
            )
        })
        .collect()
}

/// 把 syntect 窗口切片按行解析成不可变样式并放入 `out`（对齐 `out.lo_l`）。
/// 命中 [`StyleLineStore`] 直接复用 `Rc`（不转换/不克隆）；未命中才转换并按需做括号覆色。
#[allow(clippy::too_many_arguments)]
fn resolve_syntect_slice_into(
    out: &mut StyleWindow,
    buffer: &Buffer,
    store: &mut StyleLineStore,
    slice_lo: usize,
    raw_slice: &[Vec<(Range<usize>, Hsla)>],
    revs: &[u64],
    bracket_chars: &[BracketChar],
    palette: &[Hsla; 3],
    bracket_rev: u64,
    global_rev: u64,
) {
    for (i, (runs, &rev)) in raw_slice.iter().zip(revs.iter()).enumerate() {
        let logical = slice_lo + i;
        let Some(idx) = logical.checked_sub(out.lo_l) else {
            continue;
        };
        if idx >= out.lines.len() {
            continue;
        }
        let chars_range = bracket_chars_range(bracket_chars, logical);
        let chars = &bracket_chars[chars_range];
        let key = StyleLineKey {
            line: buffer.line_key(logical),
            base_rev: rev,
            bracket_rev: effective_bracket_rev(chars, bracket_rev),
            theme_rev: global_rev,
        };
        let style_runs = store.get_or_build(key, chars, palette, || convert_syntect_runs(runs));
        out.lines[idx] = Some(LineStyle {
            key,
            runs: style_runs,
        });
    }
}

/// markdown 单行样式修订：`resolved runs + 样式来源` 的确定性哈希。
///
/// Markdown 滤镜的 `style_epoch` 是全局修订（任意窗口重扫/滚动即推进），拿它当所有行
/// 的 `base_rev` 会让重叠可见行在每次滚动重扫时全部换键 → `StyleLineStore`/`RowCache`
/// 整窗失效。改为按「该行解析后的样式段内容 + 样式来源（全局样式修订，随主题/明暗/
/// 语言变化）」哈希：内容未变的行跨重扫/滚动保持同一修订（复用），编辑/换主题/改
/// 内容的行哈希变化（失配重算）。
fn md_runs_style_rev(runs: &[(Range<usize>, HighlightStyle)], source: u64) -> u64 {
    use std::hash::{Hash, Hasher};
    let mut hasher = std::collections::hash_map::DefaultHasher::new();
    source.hash(&mut hasher);
    runs.len().hash(&mut hasher);
    for (range, style) in runs {
        range.start.hash(&mut hasher);
        range.end.hash(&mut hasher);
        style.hash(&mut hasher);
    }
    // 0 留作无样式/占位哨兵值，避免与合法修订值混淆。
    let rev = hasher.finish();
    if rev == 0 { 1 } else { rev }
}

/// 把 markdown 滤镜窗口切片按行解析成不可变样式并放入 `out`（对齐 `out.lo_l`）。
/// 每行 `base_rev` = 该行 resolved runs 的稳定哈希（见 [`md_runs_style_rev`]），
/// 重叠行跨重扫/滚动保持同一 `StyleLineKey`。
#[allow(clippy::too_many_arguments)]
fn resolve_md_slice_into(
    out: &mut StyleWindow,
    buffer: &Buffer,
    store: &mut StyleLineStore,
    slice_lo: usize,
    raw_slice: &[Vec<(Range<usize>, HighlightStyle)>],
    bracket_chars: &[BracketChar],
    palette: &[Hsla; 3],
    bracket_rev: u64,
    global_rev: u64,
) {
    for (i, raw) in raw_slice.iter().enumerate() {
        let logical = slice_lo + i;
        let Some(idx) = logical.checked_sub(out.lo_l) else {
            continue;
        };
        if idx >= out.lines.len() {
            continue;
        }
        let chars_range = bracket_chars_range(bracket_chars, logical);
        let chars = &bracket_chars[chars_range];
        let key = StyleLineKey {
            line: buffer.line_key(logical),
            base_rev: md_runs_style_rev(raw, global_rev),
            bracket_rev: effective_bracket_rev(chars, bracket_rev),
            theme_rev: global_rev,
        };
        let style_runs = store.get_or_build(key, chars, palette, || raw.clone());
        out.lines[idx] = Some(LineStyle {
            key,
            runs: style_runs,
        });
    }
}

/// 同词高亮行级 memo 条目上限（按逻辑行计）：同 pin/版本滚动时重叠可见行命中复用，
/// 越过上限清零重来，保证长时间滚动内存有界（一屏可见行远小于此值）。
const WORD_HL_MEMO_CAP: usize = 512;

/// 可见逻辑行即时扫：对**一行文本**找出其中与 `word` 逐字节相同（等长 + 逐字节相等）的
/// 全部**整词 run**（升序、非重叠，行内相对字节）。词界复用 `movement::is_word_char` 词
/// 判定：run = 连续 is_word_char 字符段，段长 == word 长且逐字节相等才算匹配（不 substring
/// 匹配，防「concat」被「cat」误高亮）——与旧全文扫描的内层判定逐字一致，只是作用域缩到
/// 单行。逐运行 **O(行字节)**；CJK 连串/下划线整体成词与 `movement::word_range_at` 一致。
pub(crate) fn scan_line_word_runs(line_text: &str, word: &str) -> Vec<Range<usize>> {
    use crate::editor::movement::is_word_char;
    let word_bytes = word.len();
    let mut out: Vec<Range<usize>> = Vec::new();
    let mut run_start: Option<usize> = None;
    let mut byte = 0usize;
    for ch in line_text.chars() {
        let w = ch.len_utf8();
        if is_word_char(ch) {
            if run_start.is_none() {
                run_start = Some(byte);
            }
        } else if let Some(rs) = run_start.take() {
            let run_end = byte;
            if run_end - rs == word_bytes && &line_text[rs..run_end] == word {
                out.push(rs..run_end);
            }
        }
        byte += w;
    }
    if let Some(rs) = run_start.take() {
        let run_end = byte;
        if run_end - rs == word_bytes && &line_text[rs..run_end] == word {
            out.push(rs..run_end);
        }
    }
    out
}

impl CodeEditor {
    /// 测试：对指定逻辑行走真实的 `build_rows` 取数路径，返回该行**最终样式段**
    /// （Markdown 滤镜或 syntect，选区合并前）。用于验证 Markdown WYSIWYG 接线
    /// （`md_mode → scan_window → build_rows → merge_highlights`）。
    #[cfg(test)]
    pub(crate) fn test_line_styles(
        &mut self,
        window: &mut Window,
        logical_row: usize,
    ) -> Vec<(Range<usize>, HighlightStyle)> {
        if logical_row >= self.row_count || logical_row >= self.buffer.line_count() {
            return Vec::new();
        }
        self.test_warm_highlight(logical_row, logical_row);
        self.build_rows(window, logical_row, logical_row, logical_row, false, false)
            .into_iter()
            .next()
            .map(|rd| rd.content.highlights.clone())
            .unwrap_or_default()
    }

    /// 测试：走真实 `build_rows` 路径拍一行窗口快照（文本 + 渲染消费的合并后样式
    /// 段），供「无编辑滚动多帧后渲染不变 / 编辑后缓存失效」回归断言（M5-B2-3）。
    #[cfg(test)]
    #[allow(clippy::type_complexity)] // 测试专用（文本 + 样式段）复合快照类型。
    pub(crate) fn test_build_rows_snapshot(
        &mut self,
        window: &mut Window,
        lo: usize,
        hi: usize,
    ) -> Vec<(String, Vec<(Range<usize>, HighlightStyle)>)> {
        self.test_warm_highlight(lo, hi);
        self.build_rows(window, lo, hi, lo, false, false)
            .into_iter()
            .map(|rd| (rd.content.text.to_string(), rd.highlights().to_vec()))
            .collect()
    }

    /// 测试：不预热直接走 `build_rows`（含 `vis_top`），返回 `(文本, 合并后样式)`。
    /// 供 S1 上滚顶部过扫缺口（Partial 部分渲染 → 下一帧有界补齐）帧外确定性测试。
    #[cfg(test)]
    #[allow(clippy::type_complexity)]
    pub(crate) fn test_build_rows_window_unwarmed(
        &mut self,
        window: &mut Window,
        lo: usize,
        hi: usize,
        vis_top: usize,
    ) -> Vec<(String, Vec<(Range<usize>, HighlightStyle)>)> {
        self.build_rows(window, lo, hi, vis_top, false, false)
            .into_iter()
            .map(|rd| (rd.content.text.to_string(), rd.highlights().to_vec()))
            .collect()
    }

    /// 测试：只预热主高亮器缓存到 `[lo, hi]`（不构建行数据/不写 RowCache）。
    #[cfg(test)]
    pub(crate) fn test_warm_highlight_rows(&mut self, lo: usize, hi: usize) {
        self.test_warm_highlight(lo, hi);
    }

    /// 测试：**不预热**直接走 `build_rows` 的取数路径（每行最终样式段）。
    /// 方案 A 后首屏（空缓存）同步上色、不再延后 + `request_animation_frame`，故在
    /// 帧外直调 `build_rows` 安全——用「新开文档首屏」验证**首帧即有着色**（大 .rs
    /// 打开不再先纯文本、后补色）。仅适用于「新开文档首屏」窗口（小缺口），勿用于
    /// 滚动大缺口窗口（那帧仍会延后 + RAF，帧外直调会 debug_assert 炸）。
    #[cfg(test)]
    #[allow(clippy::type_complexity)] // 测试专用（文本 + 样式段）复合快照类型。
    pub(crate) fn test_build_rows_first_frame(
        &mut self,
        window: &mut Window,
        lo: usize,
        hi: usize,
    ) -> Vec<(String, Vec<(Range<usize>, HighlightStyle)>)> {
        self.build_rows(window, lo, hi, lo, false, false)
            .into_iter()
            .map(|rd| (rd.content.text.to_string(), rd.highlights().to_vec()))
            .collect()
    }

    /// 测试：走真实 `build_rows` 路径，返回窗口内每段的光标 x（`show_caret=true`
    /// 强制，不受光标闪烁相位影响）。A1 C6：光标字节落哪段，仅该段 `Some(x)`。
    #[cfg(test)]
    pub(crate) fn test_build_rows_carets(
        &mut self,
        window: &mut Window,
        lo: usize,
        hi: usize,
    ) -> Vec<Option<f32>> {
        self.build_rows(window, lo, hi, lo, true, false)
            .into_iter()
            .map(|rd| rd.caret)
            .collect()
    }

    /// 测试：走真实 `build_rows` 路径，返回窗口内每行折叠指示器 x（`Some(x)` = 折叠首行）。
    #[cfg(test)]
    pub(crate) fn test_build_rows_folded(
        &mut self,
        window: &mut Window,
        lo: usize,
        hi: usize,
    ) -> Vec<Option<f32>> {
        self.build_rows(window, lo, hi, lo, false, false)
            .into_iter()
            .map(|rd| rd.folded)
            .collect()
    }

    /// 测试：直接调 `build_rows` 前先预热高亮缓存（仅非 Markdown 的 syntect 路径需要）。
    /// 首屏（方案 A）虽已同步上色，但**滚动大缺口**帧仍走「延后上色」且在 `build_rows`
    /// 里 `request_animation_frame`（只能在真实帧内调用）——测试在帧外直调 build_rows 会
    /// debug_assert 炸。这里绕过高亮器把 pending/settle 契约**帧外安全**执行完（与
    /// `build_rows` 的快路径/延后路径同一组 API），之后 `build_rows` 自然命中缓存，不再
    /// 走延后分支。缓存已覆盖则幂等（命中/小扩展）。Markdown（`md_mode`）走
    /// `scan_window`，不经过该延后分支，无需预热。
    #[cfg(test)]
    fn test_warm_highlight(&mut self, lo: usize, hi: usize) {
        // Long 行窗口走背景路径（不得在测试/UI 同步调用主高亮器解析 Long 行）。
        if self.md_mode || self.window_needs_background_long_hl(lo, hi) {
            return;
        }
        if let Some(d) = self.hl_dirty.take() {
            self.highlighter.set_dirty(Some(d.as_tuple()));
        }
        let _ = self
            .highlighter
            .accept_deferred(&self.buffer, lo, hi, HL_LOOKBACK_LINES);
        let _ = self.highlighter.settle_pending(&self.buffer);
        let _ = self
            .highlighter
            .highlight_window(&self.buffer, lo, hi, HL_LOOKBACK_LINES)
            .len();
    }

    /// 测试：行缓存命中计数 / 条目数（滚动窗口内断言缓存复用、编辑后失效）。
    #[cfg(test)]
    pub(crate) fn test_row_cache(&self) -> (usize, usize) {
        self.row_cache.stats()
    }


    /// 测试：行样式存储统计 `(命中, 基样式转换次数, 括号覆色合并次数)`。
    #[cfg(test)]
    pub(crate) fn test_style_store_stats(&self) -> (usize, usize, usize) {
        self.style_store.stats()
    }

    /// 测试：RowCache 整向量样式比较次数（改修订键控后应恒 0）。
    #[cfg(test)]
    pub(crate) fn test_row_cache_vector_compares(&self) -> usize {
        self.row_cache.vector_compares()
    }

    /// 测试：当前全局/括号样式修订 `(global_style_rev, bracket_style_rev)`。
    #[cfg(test)]
    pub(crate) fn test_style_revs(&self) -> (u64, u64) {
        (self.global_style_rev, self.bracket_style_rev)
    }

    /// 测试：当前语法高亮「分片补色」进度快照 `(窗口(lo_l,hi_l), 可见顶, 游标)`。
    #[cfg(test)]
    pub(crate) fn test_hl_fill(&self) -> Option<((usize, usize), usize, usize)> {
        let f = self.hl_fill;
        Some((f.window, f.vis_top_l, f.cursor))
    }

    /// 测试：逻辑行 `logical` 当前在语法缓存里的真颜色段数（`0` = 未补色/不在缓存）。
    #[cfg(test)]
    pub(crate) fn test_hl_row_runs(&self, logical: usize) -> usize {
        self.highlighter.test_row_runs(logical)
    }

    // -----------------------------------------------------------------
    // 行数据
    // -----------------------------------------------------------------

    /// 光标 x：按帧状态现算（真实字形宽度，CJK 双宽不再按等宽列近似）→ 光标停在
    /// 真实字符边界上（横向滚动交给外层容器，行内文本从 x=0 全宽绘制，这里只算文本
    /// 本地 x）。不入缓存——光标位置每帧都在变，且空行分支与普通分支值一致
    /// （空行 head==line_start==line_end → byte_col=0 → x=0）。
    fn row_caret(&self, window: &mut Window, row: usize, show_caret: bool) -> Option<f32> {
        if !show_caret {
            return None;
        }
        let line_start = self.buffer.line_start(row);
        let line_end = self.buffer.line_end(row);
        let head = self.selection.head();
        if head < line_start || head > line_end {
            return None;
        }
        Some(self.caret_x_for_byte_col(window, row, head - line_start))
    }

    /// 单行内字节列 → 光标 x（px）：真实字形宽路径，兜底按等宽格估算。
    /// `row_caret` 与 `build_rows_legacy`（已前置算出 line_start/line_end）共用，
    /// 避免同一行每帧重复做 `line_start/line_end` 查询。
    fn caret_x_for_byte_col(&self, window: &mut Window, row: usize, byte_col: usize) -> f32 {
        self.row_x_for_byte(window, row, byte_col)
            .unwrap_or_else(|| byte_col as f32 * self.char_width.as_f32().max(1.))
    }

    /// 折叠首行指示：按帧状态现叠（折叠动作不失效内容缓存）。`Some(x)` = 折叠首行的
    /// 「…」指示器 x（= 行文本整形宽；独立元素渲染，不进 StyledText，不污染行内测量）。
    /// Normal 行走 `row_layout().width()` 精确路径；Long/Extreme 行走
    /// `RowCumWidths::total_width`（惰性索引，不整行 shape/不物化整行）。
    fn row_folded(&self, window: &mut Window, row: usize) -> Option<f32> {
        if self.folds.fold_starting_at(row).is_some() {
            Some(self.row_total_width(window, row).unwrap_or_else(|| {
                // 兜底 O(1)：按行字节长 × 格宽估算（不 `chars().count()` 扫整行）。
                self.buffer.line_len(row) as f32 * self.char_width.as_f32().max(1.)
            }))
        } else {
            None
        }
    }

    /// A1 WordWrap：单逻辑行按当前断行宽整形（`wrap_cache` ℞ 复用，R6 滚动零重排）。
    /// 空行 / 度量未就绪 / 断行宽无效 → `None`（调用方按「恒 1 段空段」兜底）。
    /// `pub(super)`：T 视图层（`editing.rs` 段间移动 / `rows.rs` 渲染）共用。
    pub(super) fn wrap_row_layout(
        &mut self,
        window: &mut Window,
        logical: usize,
    ) -> Option<Rc<gpui::WrappedLine>> {
        if !self.metrics_ready || self.font_size.as_f32() <= 0. || self.wrap_width_px <= 0. {
            return None;
        }
        let line_len = self.buffer.line_len(logical);
        if line_len == 0 {
            return None;
        }
        // Extreme 行：软折行策略为「单条横向视觉行」——不 shape 整行，返回 None 由
        // 调用方按既有水平几何/窗口化路径兜底（见 `build_rows_wrapped` 极长行分支）。
        if LinePolicy::wrap_single_row(LinePolicy::class_of(line_len)) {
            return None;
        }
        let key = (self.buffer.line_key(logical), self.wrap_width_px.to_bits());
        if let Some(v) = self.wrap_cache.get(key) {
            return Some(v);
        }
        let text = self.buffer.line_text(logical);
        if text.is_empty() {
            return None;
        }
        let run = gpui::TextRun {
            len: text.len(),
            font: gpui::font(self.mono.clone()),
            color: Hsla::default(),
            background_color: None,
            underline: None,
            strikethrough: None,
        };
        #[cfg(test)]
        self.wrap_shape_requests
            .set(self.wrap_shape_requests.get() + 1);
        let wrapped = window
            .text_system()
            .shape_text(
                text.into(),
                self.font_size,
                std::slice::from_ref(&run),
                Some(gpui::px(self.wrap_width_px)),
                None,
            )
            .ok();
        let wl = Rc::new(wrapped?.into_iter().next()?);
        self.wrap_cache.put(key, wl.clone());
        Some(wl)
    }

    /// A1 WordWrap：光标 x——`position_for_index(byte_col, lh)` → `(sub, x)`；
    /// 光标字节列 **落本段**（`sub == seg_i` 且 `byte_col ∈ [seg.start, seg.end]`）才
    /// `Some(x)`（x = 段内本地 px）。越段（含恰在段尾断点、属下一段）→ `None`。
    fn row_caret_seg(
        &self,
        logical: usize,
        seg_i: usize,
        seg: &Range<usize>,
        wl: &Option<Rc<gpui::WrappedLine>>,
        show_caret: bool,
    ) -> Option<f32> {
        if !show_caret {
            return None;
        }
        let line_start = self.buffer.line_start(logical);
        let line_end = self.buffer.line_end(logical);
        let head = self.selection.head();
        if head < line_start || head > line_end {
            return None;
        }
        let byte_col = head - line_start;
        if byte_col < seg.start || byte_col > seg.end {
            return None;
        }
        let lh = self.line_height.as_f32().max(1.);
        if let Some(wl) = wl {
            match wl.position_for_index(byte_col, px(lh)) {
                Some(pt) => {
                    let sub = (pt.y.as_f32() / lh) as usize;
                    if sub == seg_i {
                        Some(pt.x.as_f32())
                    } else {
                        None // 光标落在别的段（如段尾断点、属下一段首）
                    }
                }
                None => Some((byte_col - seg.start) as f32 * self.char_width.as_f32().max(1.)),
            }
        } else {
            // 兜底（未 shape / 空行）：段内等宽近似。
            Some((byte_col - seg.start) as f32 * self.char_width.as_f32().max(1.))
        }
    }

    /// 同词高亮（word highlight）的**行内层**：对**当前可见逻辑行**（`row`）现扫该词的
    /// 整词 run，再切成落在本行 `[rel_start, rel_end)` 窗口（0 = 行首；wrap 的段窗口）内的
    /// 片段。**两分支**（2026-12-08 用户三连决策）：
    /// - 选区坍缩 = **完全现状**：聚焦 range（== pin 的 focus）用「聚焦色」、其余相同词用
    ///   「peer 色」（都按 `mode` 取色对）。
    /// - 非空选区 = **三档片段镜像**：片段定位 = 锚词词内相对字节镜像到每个相同词同相对
    ///   位置；三档颜色统一一套、不随 mode——0 档整词基础 `click_peer_bg`（暗）、1 档
    ///   其它词选中片段 `click_bg`（亮）、2 档锚词选中片段 = 选区色（`merge_highlights`
    ///   选区路径上色，此处跳过该片段）。
    ///
    /// 改型（2026-12-07 用户性能裁定）：**无全文扫描**。数据来源 = 「本行即时扫」，不再是
    /// 「全文缓存 ranges → 行切片」——每帧 O(可见逻辑行字节总和)、与文档规模无关。按**逻辑
    /// 行**扫而非 wrap 视觉段：折行若把词劈成两半，段内扫描会把这个词错判（丢匹配）；整行
    /// 先扫、再按段窗口切，跨段词不丢。行级 memo `WordHlPin::line_matches` 键 `LineKey`
    /// 且**跨帧保留**（同 pin 重叠可见行直接命中，不再每帧重扫）；pin 换词/清除 = 整枚
    /// pin 换新/丢弃（memo 随 pin 清零）、编辑只使受影响行键失配（未受影响行 memo 保留
    /// 命中）；容量到顶清零防滚动无限累积。无 pin → 空数组（None 快返，零开销，无每帧
    /// 多余行查询）。
    ///
    /// 超长行（Extreme）残余：首帧仍按整行扫一次（行内 `scan_line_word_runs`），之后跨帧
    /// 命中 memo；本切片未引入「按横向可视窗只扫可见字节」的窗口化词扫（留待布局/命中
    /// 批量重写批次），残余成本 = 每次版本/行/词变化的首次整行扫。
    pub(crate) fn row_word_layers(
        &mut self,
        row: usize,
        line_start: usize,
        line_end: usize,
        rel_start: usize,
        rel_end: usize,
    ) -> Vec<(Range<usize>, Hsla)> {
        let line_len = line_end.saturating_sub(line_start);
        let rel_start = rel_start.min(line_len);
        let rel_end = rel_end.min(line_len);
        if rel_end <= rel_start {
            return Vec::new();
        }
        let Some(wh) = self.word_hl.as_mut() else {
            return Vec::new();
        };
        // 行级即时扫 memo：本行该词的整词 run（行内相对字节）。命中 = 同 LineKey 已被
        // 扫过（同帧多段 / 跨帧滚动 / 其它行编辑后本行戳不变复用）→ 浅复用；未命中 =
        // 现扫一次并写回。
        let key = self.buffer.line_key(row);
        let matches: Rc<Vec<Range<usize>>> = match wh.line_matches.get(&key) {
            Some(m) => {
                #[cfg(test)]
                self.word_hl_memo_hits.set(self.word_hl_memo_hits.get() + 1);
                m.clone()
            }
            None => {
                if wh.line_matches.len() >= WORD_HL_MEMO_CAP {
                    wh.line_matches.clear();
                }
                // `line_view`：单 chunk 行零拷贝借用（避免每行 `line_text` 的 to_string 分配）；
                // 跨 chunk 长行才回落 owned（Extreme 首扫残余见本函数文档）。
                let line = self.buffer.line_view(row);
                let runs = Rc::new(scan_line_word_runs(line.as_ref(), wh.word.as_ref()));
                wh.line_matches.insert(key, runs.clone());
                runs
            }
        };
        if matches.is_empty() {
            return Vec::new();
        }
        let focus_rel = (wh.focus.start >= line_start && wh.focus.end <= line_end)
            .then(|| (wh.focus.start - line_start)..(wh.focus.end - line_start));
        let (fc, pc) = match wh.mode {
            WordHlMode::Single => (self.word_hl_click_bg, self.word_hl_click_peer_bg),
            WordHlMode::Double => (self.word_hl_dbl_bg, self.word_hl_dbl_peer_bg),
        };
        // —— 非空选区：三档片段镜像（2026-12-08 用户三连决策）——
        // 片段定位 = **词内相对位置镜像**：锚词里选中 x..y 字节，其它相同词亮各自 x..y
        // 字节。三档颜色统一一套、**不随 mode**：0 档整词基础 `click_peer_bg`（暗
        // #182D36）、1 档其它词选中片段 `click_bg`（亮 #253A42）、2 档锚词选中片段 =
        // 选区色（`merge_highlights` 的选区路径上色，word 层跳过该片段）。坍缩分支（下方
        // 现有循环）原样保留 = 完全现状（focus/peer 整词按 mode）。
        let sel = self.selection.range();
        if sel.start != sel.end {
            let flen = wh.focus.end - wh.focus.start;
            // 锚词词内相对片段（clamp 到词长内）。
            let rs = sel.start.saturating_sub(wh.focus.start).min(flen);
            let re = sel.end.saturating_sub(wh.focus.start).min(flen);
            let base_c = self.word_hl_click_peer_bg;
            let slice_c = self.word_hl_click_bg;
            let mut layers: Vec<(Range<usize>, Hsla)> = Vec::new();
            let first = matches.partition_point(|r| r.end <= rel_start);
            for r in matches[first..].iter() {
                // 行/段窗口裁剪（行内相对 → 窗口相对），与坍缩分支同一口径。
                if r.start >= rel_end {
                    break;
                }
                let s0 = r.start.max(rel_start);
                let e0 = r.end.min(rel_end);
                if e0 <= s0 {
                    continue;
                }
                // 本 occurrence 的镜像片段区间（词内相对 rs/re 平移、clamp 到词界）。
                let rs_a = (r.start + rs).min(r.end);
                let re_a = (r.start + re).min(r.end);
                let is_anchor = Some(r) == focus_rel.as_ref();
                // 前段 [s0, rs_a) → 0 档整词基础。
                let lo = s0;
                let hi = rs_a.min(e0);
                if hi > lo {
                    layers.push((lo - rel_start..hi - rel_start, base_c));
                }
                // 中段 [rs_a, re_a) → 1 档（仅其它词产层；锚词片段由选区色 2 档接管，跳过）。
                let lo = rs_a.max(s0);
                let hi = re_a.min(e0);
                if hi > lo && !is_anchor {
                    layers.push((lo - rel_start..hi - rel_start, slice_c));
                }
                // 后段 [re_a, e0) → 0 档整词基础。
                let lo = re_a.max(s0);
                let hi = e0;
                if hi > lo {
                    layers.push((lo - rel_start..hi - rel_start, base_c));
                }
            }
            return layers;
        }
        let mut layers: Vec<(Range<usize>, Hsla)> = Vec::new();
        let first = matches.partition_point(|r| r.end <= rel_start);
        for r in matches[first..].iter() {
            // 段/行窗口裁剪（行内相对 → 窗口相对）。
            if r.start >= rel_end {
                break;
            }
            let s = r.start.max(rel_start);
            let e = r.end.min(rel_end);
            if e <= s {
                continue;
            }
            let color = if Some(r) == focus_rel.as_ref() { fc } else { pc };
            layers.push((s - rel_start..e - rel_start, color));
        }
        layers
    }

    /// 选区合并层（动态，不入缓存）：选区坍缩且**本行无同词层**返回 `None`（直接用缓存
    /// 的无选区合并结果，滚动帧零分配零合并）；选区活动 / 有同词层返回本帧动态合并——
    /// `merge_highlights` 输入用缓存的 raw runs，主题底色 `sel_bg` 用当前值。选区/IME
    /// 组合变化绝不被旧缓存吞掉。**word 层恒渲染**（2026-12-08 用户三连决策：坍缩=现状
    /// focus/peer 整词；非空选区=三档片段镜像——锚片段选区色 2 档、peer 片段 1 档、整词
    /// 基础 0 档，`row_word_layers` 按分支产出）；`merge_highlights` 内 word 层不盖过
    /// 选区底，见 render.rs。
    fn row_highlight_override(
        &mut self,
        row: usize,
        content: &RowContent,
    ) -> Option<Vec<(Range<usize>, HighlightStyle)>> {
        // 选区坍缩且无同词 pin：恒无动态层（旧路径也在此后返回 None）——不取行首/行尾
        // 边界、不扫同词，滚动帧每行省两次 buffer 行界查询。
        if self.selection.is_collapsed() && self.word_hl.is_none() {
            return None;
        }
        let line_start = self.buffer.line_start(row);
        let line_end = self.buffer.line_end(row);
        let line_len = line_end.saturating_sub(line_start);
        // 2026-12-08 用户三连决策：word 层恒渲染——坍缩走现状 focus/peer 整词、非空选区
        // 走三档片段镜像（`row_word_layers` 内分支）；`merge_highlights` 内 word 层不盖过
        // 选区底（拖选局部显示选区色、词未选中部分与别处同词保留同词底色）。
        let word_layers = self.row_word_layers(row, line_start, line_end, 0, line_len);
        if self.selection.is_collapsed() && word_layers.is_empty() {
            return None;
        }
        let sel = self.selection.range();
        let lo = sel.start.max(line_start);
        let hi = sel.end.min(line_end);
        let sel_range = if hi > lo {
            Some((lo - line_start)..(hi - line_start))
        } else {
            None
        };
        // 选区不覆盖本行且无同词层：`merge_highlights(hl_styles, None, _, &[])` 的结果
        // 与 `content.highlights`（物化时同一输入的无选区合并）逐字节相同 → 直接 None
        // 走缓存结果，免本行边界收集/排序/分配。
        if sel_range.is_none() && word_layers.is_empty() {
            return None;
        }
        Some(merge_highlights(
            &content.hl_styles,
            sel_range,
            self.sel_bg,
            &word_layers,
        ))
    }

    /// A1 WordWrap：选区的**段内**合并层（动态，不入缓存；wrap=false 走上面的整行版）。
    /// 语义同 [`Self::row_highlight_override`]，只是把选区与段 `[seg.start, seg.end)`
    /// （行内字节区间）求交后再平移段内——跨段选区在每段各染其与选区的交集；同词层同理
    /// 按段窗口切（`row_word_layers` 平移段内）。
    fn row_highlight_override_in_seg(
        &mut self,
        logical: usize,
        seg: &Range<usize>,
        content: &RowContent,
    ) -> Option<Vec<(Range<usize>, HighlightStyle)>> {
        // 同整行版：坍缩且无同词 pin → 恒 None，不取行界/不扫同词。
        if self.selection.is_collapsed() && self.word_hl.is_none() {
            return None;
        }
        let line_start = self.buffer.line_start(logical);
        let line_end = self.buffer.line_end(logical);
        // 2026-12-08 用户三连决策：word 层恒渲染（同 [`Self::row_highlight_override`]）。
        let word_layers = self.row_word_layers(logical, line_start, line_end, seg.start, seg.end);
        if self.selection.is_collapsed() && word_layers.is_empty() {
            return None;
        }
        let sel = self.selection.range();
        // 选区 → 行内字节，与 `[seg.start, seg.end)` 求交（夹在段界内）。
        let lo = sel
            .start
            .saturating_sub(line_start)
            .max(seg.start)
            .min(seg.end);
        let hi = sel
            .end
            .saturating_sub(line_start)
            .max(seg.start)
            .min(seg.end);
        let sel_range = if hi > lo {
            Some((lo - seg.start)..(hi - seg.start))
        } else {
            None
        };
        // 同整行版：本段无选区交集且无同词层 → 输出等于 `content.highlights`，走 None。
        if sel_range.is_none() && word_layers.is_empty() {
            return None;
        }
        Some(merge_highlights(
            &content.hl_styles,
            sel_range,
            self.sel_bg,
            &word_layers,
        ))
    }

    /// 行数据：渲染窗口内（`[lo, hi]`，wrap=false = 视觉行 / wrap=true = **段**）每行
    /// （含折叠）。**A1 WordWrap 分发**：wrap=true 走段空间 [`Self::build_rows_wrapped`]，
    /// wrap=false 恒走旧路径 [`Self::build_rows_legacy`]（全部既有测试即基线，0 漂移）。
    pub(super) fn build_rows(
        &mut self,
        window: &mut Window,
        lo: usize,
        hi: usize,
        vis_top: usize,
        show_caret: bool,
        focused: bool,
    ) -> Vec<RowData> {
        self.build_rows_impl(window, lo, hi, vis_top, show_caret, focused, None)
    }

    /// 渲染路径（持有 `Context`）：Long 行窗口需要时在此调度后台高亮任务。
    pub(super) fn build_rows_with_cx(
        &mut self,
        window: &mut Window,
        lo: usize,
        hi: usize,
        vis_top: usize,
        show_caret: bool,
        focused: bool,
        cx: &mut Context<Self>,
    ) -> Vec<RowData> {
        self.build_rows_impl(window, lo, hi, vis_top, show_caret, focused, Some(cx))
    }

    fn build_rows_impl(
        &mut self,
        window: &mut Window,
        lo: usize,
        hi: usize,
        vis_top: usize,
        show_caret: bool,
        focused: bool,
        cx: Option<&mut Context<Self>>,
    ) -> Vec<RowData> {
        if self.row_count == 0 {
            return Vec::new();
        }
        // 同词高亮行级 memo 跨帧保留（见 `WordHlPin::line_matches`）：不再每帧开头清空，
        // 同 pin 重叠可见行按 `LineKey` 直接命中（编辑仅使受影响行键失配）；pin 换词/清除
        // 随整枚 pin 换代，容量封顶在写入侧。
        if self.wrap {
            self.build_rows_wrapped(window, lo, hi, vis_top, show_caret, focused, cx)
        } else {
            self.build_rows_legacy(window, lo, hi, vis_top, show_caret, focused, cx)
        }
    }

    #[cfg(test)]
    #[allow(clippy::type_complexity)]
    pub(crate) fn test_build_rows_snapshot_with_cx(
        &mut self,
        window: &mut Window,
        lo: usize,
        hi: usize,
        cx: &mut Context<Self>,
    ) -> Vec<(String, Vec<(Range<usize>, HighlightStyle)>)> {
        self.test_warm_highlight(lo, hi);
        self.build_rows_impl(window, lo, hi, lo, false, false, Some(cx))
            .into_iter()
            .map(|rd| (rd.content.text.to_string(), rd.highlights().to_vec()))
            .collect()
    }

    /// wrap=true：行数据窗口（`[lo, hi]`，**段**空间；A1 B3 + D8a）。每段 →
    /// `line_of_seg` → 可视化行 → 逻辑行；取该逻辑行的 `wrap_cache` `WrappedLine`，
    /// 按 `wrap_segment_ranges` 切出本段字节区间 → 段文本 + 高亮段平移
    /// （[`render::shift_highlights`]）。`row_caret`/`row_folded` 按段内语义（光标须落
    /// 本段才 `Some(x)`、折叠「…」仅段 0）。
    ///
    /// **按行物化（防占位段表截断可见窗）**：`lo/hi` 只是目标跨度（render 按视口高
    /// 给出，不夹 `total−1`——占位段表低估时夹掉会令可见窗只剩「已算出的那几行」、
    /// 其余空白）。这里从 `lo` 所在**行**起逐行 shape、把该行全部段压入输出，直到
    /// 填满目标窗宽或到文末；每行顺带 `set_segment_count` 惰性修正段表（D8a：
    /// **可见窗内**即真值；文档大于渲染窗时，窗外行仍是 1 段占位，量程随滚入
    /// 逐行收敛，全量一致由 P4 后台修正承担）。
    fn build_rows_wrapped(
        &mut self,
        window: &mut Window,
        lo: usize,
        hi: usize,
        vis_top_seg: usize,
        show_caret: bool,
        focused: bool,
        cx: Option<&mut Context<Self>>,
    ) -> Vec<RowData> {
        let vtotal = self.folds.visual_line_count().max(1);
        if vtotal == 0 {
            return Vec::new();
        }
        // 目标段窗宽；`hi` 可能远超实际（后半由文末停止收口，不越界）。
        let target = hi.saturating_sub(lo).saturating_add(1).max(1);
        // 起始可视行 + 段内偏移（`lo` 可落在行内：首行只输出 `[start_seg_i..)`）。
        let (start_vis, start_seg_i) = self.wrap_index.line_of_seg(lo);
        let start_vis = start_vis.min(vtotal - 1);
        // 高亮窗口（逻辑行）：覆盖 `[start_vis .. start_vis+target]` 的行（每行 ≥1 段）。
        let lo_l = self.folds.logical_row(start_vis);
        let hi_l = self.folds.logical_row((start_vis + target).min(vtotal - 1));
        let vis_top_seg = vis_top_seg.min(self.wrap_index.total_rows().saturating_sub(1));
        let (vis_top_vis, _) = self.wrap_index.line_of_seg(vis_top_seg);
        let vis_top_l = self.folds.logical_row(vis_top_vis.min(vtotal - 1));
        let _t_br = crate::prof::begin();
        // 整窗一次批量解析（与 legacy 同源，见 `highlight_window_batch`）。
        let (hl_window, _colored_range) =
            self.highlight_window_batch(window, lo_l, hi_l, vis_top_l, cx);
        let version = self.buffer.version();
        let find_active = self.find.is_active(version);
        let head = self.selection.head();
        let head_selection_collapsed = self.selection.is_collapsed();
        // A1 WordWrap 横向量程联动（C10）：本帧物化窗口内最宽断段（px）；
        // 全 ≤ wrap_w → 0（content_w=harea）；超宽不可断 token 段保留横滚兜底。
        self.wrap_overflow_px = 0.;
        let mut out: Vec<RowData> = Vec::with_capacity(target);
        for vis in start_vis..vtotal {
            if out.len() >= target {
                break;
            }
            let logical = self.folds.logical_row(vis);
            let line_len = self.buffer.line_len(logical);
            // Extreme 行单行横向策略：恒 1 段，走 legacy 同款「整行文本 + 横向窗口化」
            // 渲染/几何路径（不 shape 整行、不按段复制行文本；RowContent 经行缓存复用）。
            if LinePolicy::wrap_single_row(LinePolicy::class_of(line_len)) {
                self.wrap_index.set_segment_count(vis, 1);
                let first_si = if vis == start_vis { start_seg_i } else { 0 };
                if first_si > 0 || out.len() >= target {
                    continue;
                }
                // 静态内容层（与 legacy 同源，RowCache 复用；命中零分配零合并）。
                let content = match hl_window.get(logical) {
                    Some(line_style) => match self.row_cache.probe(line_style.key) {
                        Some(c) => c,
                        None => {
                            let c = Rc::new(RowContent::materialize(
                                &self.buffer,
                                logical,
                                line_style.runs.clone(),
                            ));
                            self.row_cache.put(line_style.key, c.clone());
                            c
                        }
                    },
                    None => Rc::new(RowContent::materialize(
                        &self.buffer,
                        logical,
                        empty_style_runs(),
                    )),
                };
                // 选区/同词/find 动态合并层（整行口径，与 legacy 一致）。
                let mut hl_override = self.row_highlight_override(logical, &content);
                if find_active {
                    let ov = self.find_row_overlays(logical);
                    if !ov.is_empty() {
                        let base: &[(Range<usize>, HighlightStyle)] =
                            hl_override.as_deref().unwrap_or(&content.highlights);
                        hl_override = Some(render::merge_multi_highlights(base, &ov));
                    }
                }
                // 深横滚快道宽度索引：走渲染门控（hscroll<=0 不取/不建；已缓存复用；
                // 浅滚不建；深滚在行长上限内才建），不在此同步物化整行索引。
                let widths = self.row_widths_for_render(window, logical);
                // 单行横向内容宽：有索引用精确总宽；无索引（hscroll=0 / 未缓存 /
                // 超长行超上限）用 O(1) 估算（整篇最宽行单位 × 格宽）保留 wrap 模式
                // 下 Extreme 行的横向可滚量程，不扫整行/不建索引。
                let total_w = match widths.as_ref() {
                    Some(w) => w.total_width(),
                    None => {
                        self.buffer.max_line_units() as f32
                            * self.char_width.as_f32().max(1.)
                    }
                };
                if total_w > self.wrap_overflow_px {
                    self.wrap_overflow_px = total_w;
                }
                let line_start = self.buffer.line_start(logical);
                let line_end = self.buffer.line_end(logical);
                let active = focused
                    && head_selection_collapsed
                    && head >= line_start
                    && head <= line_end;
                out.push(RowData {
                    highlight_override: hl_override,
                    caret: self.row_caret(window, logical, show_caret),
                    folded: self.row_folded(window, logical),
                    active,
                    content,
                    widths,
                });
                continue;
            }
            let wl = self.wrap_row_layout(window, logical);
            let seg_count = wl
                .as_deref()
                .map(crate::editor::wrap::wrap_segment_count)
                .unwrap_or(1);
            // 惰性修正段表：本行段数成为真值（尾部前缀平移；不变 = no-op）。
            self.wrap_index.set_segment_count(vis, seg_count);
            let ranges = match wl.as_deref() {
                Some(wl) => crate::editor::wrap::wrap_segment_ranges(wl),
                None => {
                    let line_start = self.buffer.line_start(logical);
                    let line_end = self.buffer.line_end(logical);
                    vec![0..line_end.saturating_sub(line_start)]
                }
            };
            // C10：本行每段真实宽（`x_for_index(段尾)−x_for_index(段首)`，unwrapped 全局
            // 位移；段宽超 `wrap_w` 只可能是超 wrap_w 的不可断 token → 留横滚兜底）。
            if let Some(wl) = wl.as_deref() {
                for rng in &ranges {
                    let xr = wl.unwrapped_layout.x_for_index(rng.end).as_f32();
                    let xl = wl.unwrapped_layout.x_for_index(rng.start).as_f32();
                    let w = (xr - xl).max(0.);
                    if w > self.wrap_overflow_px {
                        self.wrap_overflow_px = w;
                    }
                }
            }
            // 高亮样式（syntect / md 滤镜 / 括号字符覆色）取逻辑行不可变 runs（存储已含
            // 括号覆色；命中直接借用 `Rc`，无转换/无合并/无克隆），同 legacy 口径。
            let styles: &[(Range<usize>, HighlightStyle)] = hl_window.runs(logical);
            // 首行可能从行中某段开始（`start_seg_i`）。
            let first_si = if vis == start_vis { start_seg_i } else { 0 };
            for (seg_i, seg) in ranges.iter().enumerate().skip(first_si) {
                if out.len() >= target {
                    break;
                }
                let seg = seg.clone();
                // 段静态内容：段文本 + 高亮段平移（行内字节区间 → 段内字节区间）。
                let line_text = self.buffer.line_text(logical);
                let seg_text = if seg.is_empty() {
                    SharedString::new_static("")
                } else {
                    SharedString::from(&line_text[seg.clone()])
                };
                let seg_hl_styles = render::shift_highlights(styles, seg.start, seg.len());
                let seg_highlights =
                    render::merge_highlights(&seg_hl_styles, None, Hsla::default(), &[]);
                let seg_content = Rc::new(RowContent {
                    text: seg_text,
                    hl_styles: Rc::new(seg_hl_styles),
                    highlights: seg_highlights,
                });
                // 选区动态合并（段内：与 `[seg.start, seg.end)` 交，再平移段内；P2 全量）。
                let hl_override = self.row_highlight_override_in_seg(logical, &seg, &seg_content);
                let mut hl_override = hl_override;
                // 查找高亮层：行内匹配区间按段平移后叠染。
                if find_active {
                    let ov = self.find_row_overlays(logical);
                    if !ov.is_empty() {
                        let ov = render::shift_highlights(&ov, seg.start, seg.len());
                        let base: &[(Range<usize>, HighlightStyle)] =
                            hl_override.as_deref().unwrap_or(&seg_content.highlights);
                        hl_override = Some(render::merge_multi_highlights(base, &ov));
                    }
                }
                let active = focused
                    && head_selection_collapsed
                    && head >= self.buffer.line_start(logical)
                    && head <= self.buffer.line_end(logical);
                let caret = self.row_caret_seg(logical, seg_i, &seg, &wl, show_caret);
                let folded = if seg_i == 0 {
                    self.row_folded(window, logical)
                } else {
                    None
                };
                out.push(RowData {
                    highlight_override: hl_override,
                    caret,
                    folded,
                    active,
                    content: seg_content,
                    // wrap=true 横向量程移交 C10/P3（P1 不建深横滚宽度索引）。
                    widths: None,
                });
            }
        }
        crate::prof::end("ed.build_rows", _t_br);
        out
    }

    /// wrap=false：旧路径（1 逻辑行 = 1 视觉行 = 1 段）。窗口/滚动在**视觉行**空间。
    ///
    /// 高亮必须整窗一次批量解析再按行进 `runs`：逐行调用 `highlight_window(row,row)`
    /// 会让缓存每行都失效并各自重解析 16 行回看上下文 → 每帧 O(窗口×回看) 重复解析，
    /// 是滚轮滚动"卡顿/不顺滑"的主因之一（syntect 上下文解析不便宜）。
    fn build_rows_legacy(
        &mut self,
        window: &mut Window,
        lo: usize,
        hi: usize,
        vis_top: usize,
        show_caret: bool,
        focused: bool,
        cx: Option<&mut Context<Self>>,
    ) -> Vec<RowData> {
        if self.row_count == 0 {
            return Vec::new();
        }
        // 窗口与滚动同在**视觉行**空间：折叠后行窗口以视觉行为界。
        let vtotal = self.folds.visual_line_count().max(1);
        let last_v = vtotal - 1;
        let lo = lo.min(last_v);
        let hi = hi.min(last_v);
        if hi < lo {
            return Vec::new();
        }
        // 把窗口两端映射成逻辑行，供高亮整窗批量解析与行文本提取；`vis_top` 也映射成
        // 逻辑行——延后「分片补色」从**可见区顶部**起（`lo_l` 含上方过扫，先给不可见
        // 行上色没用）。
        let lo_l = self.folds.logical_row(lo);
        let hi_l = self.folds.logical_row(hi);
        let vis_top_l = self.folds.logical_row(vis_top.min(last_v));
        // WY_TRACE breakdown：整窗行数据构建段（含语法/滤镜高亮解析 + 行内样式合并）。
        let _t_br = crate::prof::begin();
        // 整窗一次批量解析，快照成 owned（`.to_vec()` 结束内部的 `&mut self`
        // 借用，否则后续行物化/缓存写与高亮窗口的借用冲突）。
        // `colored_range`：本帧**有真颜色**的逻辑行区间（`None` = 占位空样式帧）。
        // 行缓存写入口径按它逐行判定：真色行走缓存 probe/write；占位空色行
        // **不入缓存**（否则把空色冻结进缓存 → 颜色永久缺失）。
        let (hl_window, _colored_range) =
            self.highlight_window_batch(window, lo_l, hi_l, vis_top_l, cx);
        // 输出按**视觉行**对齐（第 0 项 = 视觉 `lo` 行）：每个视觉行映射一个逻辑行。
        // 光标所在行判定（selection head 落行内即高亮）：与 `row_caret` 的头部窗口
        // 判定同源口径，但取 head 一次性快照、不受光标闪烁影响（稳定持焦高亮）。
        // **选区坍缩守卫**：存在非坍缩选区（文字被选中）时不高亮整行——只高亮选中
        // 的字符本身（`is_collapsed` 与 `row_highlight_override` 同款判法），避免
        // 鼠标选中某行字符时整行再叠一层底色喧宾夺主。纯点击/光标（选区坍缩）时才
        // 显示光标行整行高亮。
        let head = self.selection.head();
        let head_selection_collapsed = self.selection.is_collapsed();
        let find_active = self.find.is_active(self.buffer.version());
        // 无任何激活折叠 → `row_folded` 恒 None，跳过逐行 fold 查询（结果逐项等价）。
        let no_folds = self.folds.folds().is_empty();
        // 行内光标/活动行判定是否需要用行首/行尾（都关时整窗零行界查询）。
        let need_row_bounds = show_caret || (focused && head_selection_collapsed);
        // 光标所在逻辑行只算一次（旧路径每行各查 line_start/line_end 两次）。±1 邻近
        // 仍用原谓词 `head ∈ [line_start, line_end]` 校验，保证换行/空行边界逐位等价。
        let head_row = if need_row_bounds {
            self.buffer.line_of_offset(head)
        } else {
            usize::MAX
        };
        let mut out: Vec<RowData> = Vec::with_capacity(hi - lo + 1);
        for v in lo..=hi {
            let logical = self.folds.logical_row(v);
            // 只有光标行（及其 ±1 邻行）需要行界；其余行零 line_start/line_end 查询。
            let (line_start, head_in_row) =
                if need_row_bounds && logical.abs_diff(head_row) <= 1 {
                    let s = self.buffer.line_start(logical);
                    let e = self.buffer.line_end(logical);
                    (s, head >= s && head <= e)
                } else {
                    (0, false)
                };
            let active = focused && head_selection_collapsed && head_in_row;
            // 静态内容层（行级缓存）：`hl_window` 只为「本帧真颜色/opaque 行」产出样式
            // 条目（含括号覆色，已按行键 + 样式修订缓存）；占位空色行 `None` 不入缓存
            // （否则把空色冻结进缓存 → 颜色永久缺失），按空样式现物化。
            // 命中 `RowCache`（键含行键 + 样式修订）→ `Rc` 浅复用（O(1) 查键，不逐位
            // 比较样式向量）；未命中 → 物化新进窗口的行入缓存。
            let content = match hl_window.get(logical) {
                Some(line_style) => match self.row_cache.probe(line_style.key) {
                    Some(c) => c,
                    None => {
                        let c = Rc::new(RowContent::materialize(
                            &self.buffer,
                            logical,
                            line_style.runs.clone(),
                        ));
                        self.row_cache.put(line_style.key, c.clone());
                        c
                    }
                },
                None => Rc::new(RowContent::materialize(
                    &self.buffer,
                    logical,
                    empty_style_runs(),
                )),
            };
            // 选区合并层 + 查找高亮层：选区动态合并（`row_highlight_override`）之上再叠
            // find 匹配底色（当前命中/其余匹配）。find 已关闭或无本行命中 → 不分配。
            let mut hl_override = self.row_highlight_override(logical, &content);
            if find_active {
                let ov = self.find_row_overlays(logical);
                if !ov.is_empty() {
                    let base: &[(Range<usize>, HighlightStyle)] =
                        hl_override.as_deref().unwrap_or(&content.highlights);
                    hl_override = Some(render::merge_multi_highlights(base, &ov));
                }
            }
            // 深横滚快道的宽度索引：已缓存索引始终复用；未缓存时仅在 hscroll 超过
            // 前缀扫描阈值（`LONG_LINE_WIDTH_INDEX_MIN_HSCROLL_UNITS`）才建/取——
            // 小幅横移交给 `styled_row_text` 的有界前缀扫描，避免同步物化整行索引。
            let widths = self.row_widths_for_render(window, logical);
            let caret = (show_caret && head_in_row)
                .then(|| self.caret_x_for_byte_col(window, logical, head - line_start));
            let folded = if no_folds {
                None
            } else {
                self.row_folded(window, logical)
            };
            out.push(RowData {
                highlight_override: hl_override,
                caret,
                folded,
                active,
                content,
                widths,
            });
        }
        crate::prof::end("ed.build_rows", _t_br);
        out
    }

    /// 把已落地的背景 Long 行结果解析为窗口样式（对齐 `[lo_l, hi_l]`）。
    /// 返回 `(StyleWindow, 是否整窗由单一解析原点覆盖)`：整窗必须全部行命中同一
    /// `origin` 且行键有效才渲染（避免不同解析原点行混排）；否则整窗留 `None` 占位
    /// （不写 `RowCache`）并调度新后台请求。已覆盖行经 `StyleLineStore` 按高明修订键
    /// 缓存/reuse。
    fn resolve_long_hl_window(&mut self, lo_l: usize, hi_l: usize) -> (StyleWindow, bool) {
        self.sync_long_hl_context();
        let mut out = StyleWindow::new(lo_l, hi_l);
        if lo_l > hi_l {
            return (out, true);
        }
        // 整窗同源校验：缺行/行键失效/跨 origin 均视为未覆盖（整窗占位）。
        let mut window_origin: Option<u64> = None;
        {
            let rows = &self.long_hl.rows;
            let buffer = &self.buffer;
            for logical in lo_l..=hi_l {
                let Some(entry) = rows.get(&logical) else {
                    return (out, false);
                };
                if entry.line_key != buffer.line_key(logical) {
                    return (out, false);
                }
                match window_origin {
                    None => window_origin = Some(entry.origin),
                    Some(origin) if origin != entry.origin => return (out, false),
                    Some(_) => {}
                }
            }
        }
        let Some(_window_origin) = window_origin else {
            return (out, false);
        };
        let rows = &self.long_hl.rows;
        let buffer = &self.buffer;
        let store = &mut self.style_store;
        let bracket_chars = &self.bracket_char_depths;
        let palette = &self.bracket_guide_palette;
        let bracket_rev = self.bracket_style_rev;
        let global_rev = self.global_style_rev;
        for logical in lo_l..=hi_l {
            let Some(entry) = rows.get(&logical) else {
                continue;
            };
            let line_key = buffer.line_key(logical);
            let chars_range = bracket_chars_range(bracket_chars, logical);
            let chars = &bracket_chars[chars_range];
            let key = StyleLineKey {
                line: line_key,
                base_rev: entry.base_rev,
                bracket_rev: effective_bracket_rev(chars, bracket_rev),
                theme_rev: global_rev,
            };
            let runs = store.get_or_build(key, chars, palette, || {
                convert_syntect_runs(&entry.raw)
            });
            out.lines[logical - lo_l] = Some(LineStyle { key, runs });
        }
        (out, true)
    }

    /// 整窗一次批量解析高亮/滤镜行（对齐 `[lo_l, hi_l]`，第 0 项 = `lo_l` 行）。
    /// 从 `build_rows_legacy` 抽出，wrap 双路径共用（A1 B3）：
    /// - Markdown 走「所见即所得」滤镜（记号淡化 + 正文富样式）；
    /// - 其余语言走 syntect 语法高亮（`(Range, Hsla)` → 仅色 `HighlightStyle`）。
    /// 返回 `(StyleWindow, 本帧有真颜色的逻辑行区间)`——`None` 槽位 = 占位空样式帧
    /// （行缓存不写，防把空色冻结进缓存）。每行样式经 [`StyleLineStore`] 按
    /// 「行键 + 样式修订」缓存：稳定帧直接复用 `Rc`（零转换/零括号合并/零克隆）。
    fn highlight_window_batch(
        &mut self,
        window: &mut Window,
        lo_l: usize,
        hi_l: usize,
        vis_top_l: usize,
        cx: Option<&mut Context<Self>>,
    ) -> (StyleWindow, Option<(usize, usize)>) {
        // 含 Long 行的窗口：绝不在 UI 线程同步跑 syntect（quick/settle/分片均跳过）。
        // 已落地背景结果按行渲染；未覆盖行保持空样式占位（不写缓存），并调度后台。
        if self.window_needs_background_long_hl(lo_l, hi_l) {
            self.hl_top_fill_pending = None;
            self.hl_top_fill_denied = None;
            let (style_win, covered) = self.resolve_long_hl_window(lo_l, hi_l);
            if !covered {
                if let Some(cx) = cx {
                    self.schedule_long_hl_window(lo_l, hi_l, cx);
                }
            }
            return (style_win, Some((lo_l, hi_l)));
        }
        let colored_range: Option<(usize, usize)>;
        let style_win: StyleWindow = if self.md_mode {
            self.hl_top_fill_pending = None;
            self.hl_top_fill_denied = None;
            colored_range = Some((lo_l, hi_l));
            let mut out = StyleWindow::new(lo_l, hi_l);
            let slice = self
                .md_decor
                .scan_window(&self.buffer, lo_l, hi_l, HL_LOOKBACK_LINES);
            resolve_md_slice_into(
                &mut out,
                &self.buffer,
                &mut self.style_store,
                lo_l,
                slice,
                &self.bracket_char_depths,
                &self.bracket_guide_palette,
                self.bracket_style_rev,
                self.global_style_rev,
            );
            out
        } else {
            // 把最近编辑的增量登记喂给高亮器（局部重解析 + 收敛早退），只取走一次。
            // P1-C：编辑被延后/逐帧 fill 时高亮器会保留 dirty 跨帧使用；后续帧
            // `hl_dirty` 已空不得用 `set_dirty(None)` 把它清掉（否则增量丢失回落整窗）。
            if let Some(d) = self.hl_dirty.take() {
                self.highlighter.set_dirty(Some(d.as_tuple()));
            }
            let buf_version = self.buffer.version();
            let current_fill = (lo_l, hi_l, buf_version);
            // 顶部过扫缺口补齐（上一帧 Partial 部分渲染后登记）：仅同窗口 + 同版本才在有界
            // 预算内补；窗口/版本变化清 pending/no-retry 登记并允许重试（绝不对旧窗口补写）。
            if self
                .hl_top_fill_denied
                .is_some_and(|denied| denied != current_fill)
            {
                self.hl_top_fill_denied = None;
            }
            // 同窗口同版本已记录「预算拒绝 no-retry」：本帧不再尝试解析、不再预约 RAF。
            let mut top_fill_attempted = self.hl_top_fill_denied == Some(current_fill);
            if let Some(reg) = self.hl_top_fill_pending.take()
                && reg == current_fill
                && !top_fill_attempted
            {
                top_fill_attempted = true;
                match self.highlighter.fill_top_overscan_bounded_outcome(
                    &self.buffer,
                    lo_l,
                    hi_l,
                    HL_LOOKBACK_LINES,
                ) {
                    TopFillOutcome::Filled => {
                        self.hl_top_fill_denied = None;
                        // 主缓存行样式/修订可能被前插或失配重锚修正（同版本旧色）→
                        // 清 Sticky 缓存，确保下一帧钉头与正文同行一致。
                        self.sticky_hl_cache.clear();
                    }
                    TopFillOutcome::Covered => {
                        self.hl_top_fill_denied = None;
                    }
                    TopFillOutcome::BudgetDenied => {
                        self.hl_top_fill_denied = Some(current_fill);
                    }
                    TopFillOutcome::NotApplicable => {
                        self.hl_top_fill_denied = None;
                    }
                }
            }
            // 分片补色进行中：本帧继续逐 32 行往下补（不入 quick 同步整窗、不 settle 整窗
            // 重锚——两者都会在补色早期一次性同步解析整窗几百 ms，把「首帧先出纯文本」
            // 打回「一帧冻结空白」，见 `HlFill::active`）。
            let fill_active = self.hl_fill.active(buf_version, lo_l, hi_l);
            // 大文档拖滚动条：窗口未覆盖且需有界重锚时，本帧走「分片补色」——从可见区
            // 顶部起只解析 `HL_FILL_BUDGET_ROWS` 行真颜色（窗口其余行空样式），颜色
            // 逐帧往下长；滚动停住（相邻帧窗口一致）由 `settle_pending` 补一次有界
            // 重锚补齐整窗（含上方过扫）、清 pending。
            let prev_pending = self.highlighter.pending();
            let accept = self.highlighter.accept_deferred_with_visible(
                &self.buffer,
                lo_l,
                hi_l,
                HL_LOOKBACK_LINES,
                vis_top_l,
            );
            let quick = matches!(accept, VisibleAccept::Quick) && !fill_active;
            // 上滚小步：可见行已覆盖、仅顶部过扫 `lo_l < base` 缺口 → 部分渲染（缺口
            // 留 None、不写 RowCache），不置 pending / 不触发 settle 整窗重锚。
            let partial_covered_lo = match accept {
                VisibleAccept::Partial(cov_lo) if !fill_active => Some(cov_lo),
                _ => None,
            };
            // settle = 有界整窗重锚：同样受解析字节预算门控（窗口全为 Long 行时不得
            // 单帧同步解析数百 KiB；超预算改走下一帧分片/延后，保持可见区渐进着色）。
            let settle = !quick
                && partial_covered_lo.is_none()
                && prev_pending == Some((lo_l, hi_l, HL_LOOKBACK_LINES))
                && !fill_active
                && self.reanchor_within_budget(lo_l, hi_l, HL_LOOKBACK_LINES);
            if quick || settle {
                if settle {
                    self.highlighter.settle_pending(&self.buffer);
                    // 同版本有界重锚可能修正既有行样式/修订 → Sticky 缓存须失效。
                    self.sticky_hl_cache.clear();
                }
                // 整窗已覆盖：清分片进度（本帧真颜色全窗，之后走缓存命中快路径）。
                // 行样式修订由高亮器逐行推进（settle/整段重解析会给新修订），未变化行
                // 复用 `StyleLineStore` 条目，无需整表清空。
                self.hl_fill = HlFill::default();
                self.hl_top_fill_pending = None;
                self.hl_top_fill_denied = None;
                colored_range = Some((lo_l, hi_l));
                let mut out = StyleWindow::new(lo_l, hi_l);
                let (runs_slice, revs) = self.highlighter.highlight_window_with_revs(
                    &self.buffer,
                    lo_l,
                    hi_l,
                    HL_LOOKBACK_LINES,
                );
                resolve_syntect_slice_into(
                    &mut out,
                    &self.buffer,
                    &mut self.style_store,
                    lo_l,
                    runs_slice,
                    revs,
                    &self.bracket_char_depths,
                    &self.bracket_guide_palette,
                    self.bracket_style_rev,
                    self.global_style_rev,
                );
                out
            } else if let Some(cov_lo) = partial_covered_lo {
                // Partial 表示可见区已由主缓存覆盖（分片补色未激活）→ 清残留分片进度，
                // 稳定帧保持空闲默认态（避免上轮 overscan 延后收口后 cursor>hi 的陈旧态留存）。
                self.hl_fill = HlFill::default();
                // 只渲染已覆盖子区间 `[max(lo_l, base), hi_l]`（命中缓存，零解析）；
                // `[lo_l, cov_lo)` 顶部过扫缺口留 `None`（调用方按空样式现物化、不入
                // RowCache）。下一帧同窗口由 `fill_top_overscan_bounded` 有界补齐。
                // 底部小缺口 `small_bottom_gap` 场景下 `hi_l > 缓存尾`：下方
                // `highlight_window_with_revs(cov_lo, hi_l)` 走 `prepare_window` 的
                // `extend_down` 同步补齐该小缺口（≤ `EXTEND_SYNC_BUDGET_*`），使
                // `[cov_lo, hi_l]` 本帧完整覆盖；顶部缺口仍留待下一帧有界前插。
                let cov_lo = cov_lo.max(lo_l).min(hi_l);
                // 安全断言：Partial 缺口 `[lo_l, cov_lo)` 必须全部位于不可见过扫区
                // （可见顶 vis_top_l 及其下均已覆盖）；可见行一旦进入缺口必须落回
                // Deferred/fill/reanchor 路径，绝不以 None 永久占位可见行。
                debug_assert!(
                    cov_lo <= vis_top_l.max(lo_l),
                    "顶部补齐缺口仅允许位于不可见过扫区：cov_lo={cov_lo} vis_top={vis_top_l} lo={lo_l}"
                );
                colored_range = Some((cov_lo, hi_l));
                let mut out = StyleWindow::new(lo_l, hi_l);
                let (runs_slice, revs) = self.highlighter.highlight_window_with_revs(
                    &self.buffer,
                    cov_lo,
                    hi_l,
                    HL_LOOKBACK_LINES,
                );
                resolve_syntect_slice_into(
                    &mut out,
                    &self.buffer,
                    &mut self.style_store,
                    cov_lo,
                    runs_slice,
                    revs,
                    &self.bracket_char_depths,
                    &self.bracket_guide_palette,
                    self.bracket_style_rev,
                    self.global_style_rev,
                );
                if !top_fill_attempted {
                    // 本帧登记下一帧补齐并预约渲染帧；仅在真实渲染路径（有 Context）预约，
                    // 测试帧外直调 `build_rows` 不触发 RAF 断言。
                    self.hl_top_fill_pending = Some((lo_l, hi_l, buf_version));
                    if cx.is_some() {
                        window.request_animation_frame();
                    }
                }
                out
            } else {
                // 延后帧：从可见区顶部起逐帧往下补真颜色（其余行空样式占位），并预约
                // 下一帧继续推进；补齐（缓存覆盖整个请求窗）后不再预约，自动静止
                // （无空转帧）。
                let (win, range, done) = self.syntect_fill_deferred(lo_l, hi_l, vis_top_l);
                colored_range = range;
                // 仅在真实渲染帧（有 Context）预约下一帧；测试帧外直调 `build_rows`
                // 不走 RAF（与顶部过扫补齐分支同口径）。
                if !done && cx.is_some() {
                    window.request_animation_frame();
                }
                win
            }
        };
        (style_win, colored_range)
    }

    /// 单行「可进入 syntect 解析」的字节数：Extreme opaque 行计 0（不解析）。
    fn line_parse_bytes(&self, row: usize) -> usize {
        if row >= self.buffer.line_count() {
            return 0;
        }
        let len = self.buffer.line_len(row);
        if LinePolicy::is_extreme(len) { 0 } else { len }
    }

    /// 区间 `[lo, hi]`（含两端）可解析字节和（超出 `cap` 即提前返回，防大区间全扫）。
    fn parse_bytes_in_rows(&self, lo: usize, hi: usize, cap: usize) -> usize {
        if lo > hi || self.buffer.line_count() == 0 {
            return 0;
        }
        let last = self.buffer.line_count() - 1;
        let hi = hi.min(last);
        if lo > hi {
            return 0;
        }
        let mut bytes = 0usize;
        for row in lo..=hi {
            bytes = bytes.saturating_add(self.line_parse_bytes(row));
            if bytes > cap {
                return bytes;
            }
        }
        bytes
    }

    /// 有界回看行数：从 `start` 往前最多 `max_lookback` 行，且这些回看行的可解析字节
    /// 不超过 `byte_budget`（紧邻 `start` 连续回看，超预算即截断更远行）。用于隔离
    /// 高亮器 / 分片补色回看，防「16 行 Long 回看」一次同步解析数百 KiB。
    fn bounded_lookback_before(
        &self,
        start: usize,
        max_lookback: usize,
        byte_budget: usize,
    ) -> usize {
        if max_lookback == 0 || start == 0 || start >= self.buffer.line_count() {
            return 0;
        }
        let mut bytes = 0usize;
        let mut lookback = 0usize;
        let mut row = start;
        while lookback < max_lookback && row > 0 {
            row -= 1;
            let add = self.line_parse_bytes(row);
            if bytes.saturating_add(add) > byte_budget {
                break;
            }
            bytes += add;
            lookback += 1;
        }
        lookback
    }

    /// 整窗重锚（`full_reparse` 含 lookback + 窗口）是否在单帧解析字节预算内
    /// （恢复 db6c9a9 语义：只按解析字节上界 `≤ HL_FILL_BUDGET_BYTES`=64KiB 约束，
    /// 不设行数门——生产 3 屏请求窗 `[vis_top-nrows, vis_top+2*nrows]` + 回看可达
    /// 一百多行，短行字节上界仍是安全闸；Extreme opaque 行计 0 字节可廉价越过）。
    /// 超预算的同步重锚要延后（pending / 分片），不得一帧解析数百 KiB Long 行。
    fn reanchor_within_budget(&self, lo_l: usize, hi_l: usize, lookback: usize) -> bool {
        let start = lo_l.saturating_sub(lookback);
        self.parse_bytes_in_rows(start, hi_l, HL_FILL_BUDGET_BYTES) <= HL_FILL_BUDGET_BYTES
    }

    /// 分片补色本帧推进到哪一行：Long/Normal 行受「行数 ≤ `HL_FILL_BUDGET_ROWS` 且解析
    /// 字节 ≤ `HL_FILL_BUDGET_BYTES`」双闸；Extreme opaque 行不进入 syntect、不耗字节/
    /// 行数预算（成批直接越过，不阻塞后续普通行）。`lookback_bytes` = 本次请求会额外
    /// 解析的回看行字节（计入总预算）。即使首行可解析字节超预算也至少推进该行，防游标
    /// 不前进导致无限 RAF。
    fn fill_budget_end(&self, cursor: usize, hi_l: usize, lookback_bytes: usize) -> usize {
        let last = self.buffer.line_count().saturating_sub(1);
        let hi_l = hi_l.min(last);
        if cursor > hi_l {
            return cursor;
        }
        let mut row = cursor;
        let mut parsed_rows = 0usize;
        let mut bytes = lookback_bytes;
        while row <= hi_l {
            let len = self.buffer.line_len(row);
            let opaque = !LinePolicy::can_parse_syntect(LinePolicy::class_of(len));
            if opaque {
                row += 1;
                continue;
            }
            if parsed_rows >= HL_FILL_BUDGET_ROWS {
                break;
            }
            if parsed_rows > 0 && bytes.saturating_add(len) > HL_FILL_BUDGET_BYTES {
                break;
            }
            bytes = bytes.saturating_add(len);
            parsed_rows += 1;
            row += 1;
        }
        row.saturating_sub(1).max(cursor)
    }

    /// 延后帧「分片补色」：本帧只从可见区顶部 `vis_top_l` 起解析一截真颜色
    /// （`highlight_window` 命中/`extend_down` 增量续解析，不整窗重锚），窗口其余行
    /// 空样式。返回 `hl_lines`（对齐 `[lo_l, hi_l]`）+ 本帧真颜色的逻辑行区间
    /// （供 `build_rows` 行缓存写入口径：真色行走缓存、占位空色不入缓存）+ 是否已
    /// 整窗覆盖（`done=true` → 调用方不再预约下一帧，静止）。
    ///
    /// 已缓存可见前缀优先：进入时若缓存从 `start` 起连续覆盖到 `ce`（含窗口/版本变化
    /// 刚重置会话的场景），先把游标推进到 `max(cursor, ce+1)`（缓存行不计入本帧新解析
    /// 预算），本帧渲染范围 `[start, render_hi]` 连续包含该前缀 + 按 32 行/64KiB 双预算
    /// 新解析的行；`highlight_window_with_revs` 对缓存前缀零解析。`ce >= hi_l` 时直接
    /// 整窗命中收尾。
    ///
    /// 缓存失效/不覆盖 `start`（`valid_coverage_end` 为 `None`：主题/语言/文档切换、
    /// 脏/force_full 等）：**重置游标回 `start`**，本帧用 `reanchor_window_with_revs`
    /// 有界重锚（解析范围仅 `start-lookback..=fetch_hi`，绝不复用旧缓存跨缺口 extend
    /// 桥接行）——避免旧 cursor 让整段前缀单帧 full_reparse，也避免远跳时 `extend_down`
    /// 解析永不出屏的桥接行。
    ///
    /// 相邻帧窗口一致且未编辑 → 游标继续下推（每次前缀变长 `HL_FILL_BUDGET_ROWS`）；
    /// 窗口变了（仍在拖）/编辑器版本变了（编辑）→ 游标重锚回新窗口可见顶（缓存仍可用的
    /// 前缀立即由上述预推进纳入本帧输出）。下方（`vis_top_l → hi_l`）补完后，剩余
    /// 「上方过扫 `[lo_l, vis_top_l)`」优先走 `fill_top_overscan_bounded_outcome` 有界
    /// 前插/对齐到 `lo_l - lookback`（预算拒绝→收口不空转；不适用→回落有界重锚）；
    /// 滚动停稳的 `settle_pending` 仍可一次有界重锚补齐（本分支兜底）。整窗覆盖后返回
    /// `done=true`（无空转重绘，项目红线）。
    fn syntect_fill_deferred(
        &mut self,
        lo_l: usize,
        hi_l: usize,
        vis_top_l: usize,
    ) -> (StyleWindow, Option<(usize, usize)>, bool) {
        let version = self.buffer.version();
        let base_before = self.highlighter.base();
        // 窗口变了（仍在拖）/ 编辑器版本变了（编辑）→ 重锚回新窗口可见顶。
        // （`cursor > hi_l` 不是重锚触发：那是「下方已补完」，下面沿用会话继续收尾。）
        if self.hl_fill.window != (lo_l, hi_l) || self.hl_fill.version != version {
            self.hl_fill = HlFill {
                window: (lo_l, hi_l),
                version,
                vis_top_l,
                cursor: vis_top_l,
                first_pass_done: false,
            };
        }
        let start = self.hl_fill.vis_top_l;
        let mut out = StyleWindow::new(lo_l, hi_l);
        let mut colored: Option<(usize, usize)> = None;
        // P6：打开首帧零解析——仅在**文档顶部**（`vis_top==0`、高亮缓存仍为空，即首块刚
        // 挂载的开场帧）本帧**不解析任何 syntect**，只渲染纯文本，让「文件开头」在首个
        // 刷新帧即刻可见（省掉 ~50ms 的 32 行切片解析；颜色下一帧起每帧 32 行往下补）。
        // 只跳一次（`first_pass_done`）。滚动/深跳窗口（`vis_top>0`）照常首帧即补可见顶
        // 颜色（那是已展开会话，无「空白开场」问题）。
        if !self.hl_fill.first_pass_done
            && vis_top_l == 0
            && lo_l == 0
            && self.highlighter.is_cache_empty()
        {
            self.hl_fill.first_pass_done = true;
            return (out, None, false); // 未覆盖窗口 → 调用方预约下一帧开始补色
        }
        // 已缓存可见前缀预推进：缓存从 `start` 起连续有效覆盖到 `ce` → 游标直接越过
        // 该前缀（不占本帧解析预算），本帧渲染区间仍从 `start` 起连续输出（含前缀）。
        // 窗口/版本刚变重置会话时同样生效：缓存前缀立即可用，无需重补。
        let cache_prefix_end = self
            .highlighter
            .valid_coverage_end(&self.buffer, start)
            .map(|e| e.min(hi_l));
        match cache_prefix_end {
            Some(ce) if ce >= start => {
                self.hl_fill.cursor = self.hl_fill.cursor.max(ce + 1);
            }
            _ => {
                // 缓存失效/不覆盖 start/脏/force_full/换语言等：必须重置游标回 start，
                // 从 start 重来且每帧仍按有界预算推进（否则旧 cursor 会让本帧前缀整段
                // 落入 `full_reparse`，单帧解析远超 32 行/64KiB 预算）。
                self.hl_fill.cursor = start;
            }
        }
        if self.hl_fill.cursor <= hi_l {
            // 本帧可达上限：按「行数 + 解析字节」双预算推进（opaque 行不耗字节）。
            // 回看行（首次建缓存 `full_reparse` 会解析 `start-lookback..start`）同样
            // 计入字节预算：边界回看预算取半预算，防 16 行 Long 回看绕过双闸。
            let lookback = self.bounded_lookback_before(
                start,
                HL_LOOKBACK_LINES,
                HL_FILL_BUDGET_BYTES / 2,
            );
            let lookback_bytes = self.parse_bytes_in_rows(
                start.saturating_sub(lookback),
                start.saturating_sub(1),
                HL_FILL_BUDGET_BYTES,
            );
            let fetch_hi = self.fill_budget_end(self.hl_fill.cursor, hi_l, lookback_bytes);
            // 缓存前缀可用（`Some(ce)`）：请求整段 `[start, render_hi]`——前缀命中缓存
            // 零解析，只 `extend_down` 本帧新增的预算行（`render_hi = max(fetch_hi, ce)`）。
            // 缓存不可用（`None`）：走有界重锚 `reanchor_window_with_revs(start, fetch_hi)`，
            // 解析范围仅 `start-lookback..=fetch_hi`（回看 + 本帧 32 行预算），绝不让
            // `prepare_window` 从旧缓存尾跨缺口 `extend_down` 解析桥接行（远跳时旧缓存尾
            // 到 start 的缺口 ≤160 行会一帧解析上百行）。已解析行的行修订不变 →
            // `StyleLineStore` 直接复用旧样式，仅新行转换。
            let render_hi = match cache_prefix_end {
                Some(ce) if ce >= start => fetch_hi.max(ce).min(hi_l),
                _ => fetch_hi,
            };
            {
                let (runs_slice, revs) = match cache_prefix_end {
                    Some(ce) if ce >= start => {
                        self.highlighter.highlight_window_with_revs(
                            &self.buffer,
                            start,
                            render_hi,
                            lookback,
                        )
                    }
                    _ => self.highlighter.reanchor_window_with_revs(
                        &self.buffer,
                        start,
                        render_hi,
                        lookback,
                    ),
                };
                resolve_syntect_slice_into(
                    &mut out,
                    &self.buffer,
                    &mut self.style_store,
                    start,
                    runs_slice,
                    revs,
                    &self.bracket_char_depths,
                    &self.bracket_guide_palette,
                    self.bracket_style_rev,
                    self.global_style_rev,
                );
            }
            colored = Some((start, render_hi));
            self.hl_fill.cursor = render_hi + 1;
        }
        // 下方（可见区顶 → 窗口底）已补完：把整段 `[start, hi_l]` 取回渲染（命中缓存）。
        // 若缓存仍未盖到窗口顶（上方过扫 `[lo_l, start)` 未入缓存 / `base > lo_l`），先补
        // 一次整窗有界重锚（O(窗口+回看)≈一屏，`settle_pending` 同款）。正常路径滚动停稳
        // 时 settle 分支会先做这件事，此处是绕过 settle 的兜底。**受解析字节预算门控**：
        // 超预算（窗口全 Long 行）不解析整窗，改为跳过上方过扫（可见区 `[start, hi_l]`
        // 已着色）、本会话收口（`done=true`，不空转 RAF），后续由 settle 预算门控/滚动
        // 新窗口再处理。
        let mut overscan_deferred = false;
        if self.hl_fill.cursor > hi_l {
            if self.highlighter.base() > lo_l {
                let lookback = self.bounded_lookback_before(
                    lo_l,
                    HL_LOOKBACK_LINES,
                    HL_FILL_BUDGET_BYTES / 2,
                );
                match self.highlighter.fill_top_overscan_bounded_outcome(
                    &self.buffer,
                    lo_l,
                    hi_l,
                    lookback,
                ) {
                    TopFillOutcome::Filled => {
                        // 前缀已前插/对齐到 `lo_l - lookback`（base 前移，既有行样式
                        // 修订/同版本旧色可能被修正）→ 清 Sticky 缓存保持一致。
                        self.sticky_hl_cache.clear();
                    }
                    TopFillOutcome::Covered => {
                        // 请求窗本已完整覆盖且缓存有效（未改缓存）→ 无需求清 Sticky。
                    }
                    TopFillOutcome::BudgetDenied => {
                        // 预算拒绝：可见区已着色，本会话收口不空转（后续由 settle/
                        // 新窗口再处理上方过扫）；同时登记 no-retry 防收口后下一外部帧
                        // 转 Partial 再预约一轮 RAF 重试。
                        overscan_deferred = true;
                        self.hl_top_fill_denied = Some((lo_l, hi_l, version));
                    }
                    TopFillOutcome::NotApplicable => {
                        // 不适用（如缓存底未盖到 hi）：回落既有预算内整窗重锚。
                        if self.reanchor_within_budget(lo_l, hi_l, lookback) {
                            let _ = self.highlighter.highlight_window(
                                &self.buffer,
                                lo_l,
                                hi_l,
                                lookback,
                            );
                        } else {
                            overscan_deferred = true;
                        }
                    }
                }
            }
            self.hl_fill.cursor = hi_l + 1;
            {
                let (runs_slice, revs) = self.highlighter.highlight_window_with_revs(
                    &self.buffer,
                    start,
                    hi_l,
                    HL_LOOKBACK_LINES,
                );
                resolve_syntect_slice_into(
                    &mut out,
                    &self.buffer,
                    &mut self.style_store,
                    start,
                    runs_slice,
                    revs,
                    &self.bracket_char_depths,
                    &self.bracket_guide_palette,
                    self.bracket_style_rev,
                    self.global_style_rev,
                );
            }
            colored = Some((start, hi_l));
        }
        // 整窗覆盖 → `done`（调用方不再预约下一帧，静止）。上方过扫因超预算延后时
        // 同样收口（可见区已着色、不空转）。
        // 分片过程中发生同版本重锚（base 前移/改变 → 既有行样式可能被修正）→
        // Sticky 缓存同版本旧色须失效，下一帧按键重算与正文同行一致。
        if self.highlighter.base() != base_before {
            self.sticky_hl_cache.clear();
        }
        let done = self.hl_fill.cursor > hi_l
            && (self.highlighter.base() <= lo_l || overscan_deferred);
        (out, colored, done)
    }

    /// Sticky 钉头行样式（独立有界缓存，**隔离计算**、不碰可见窗口缓存）：
    /// - 命中 [`StickyHlCache`] 直接返回已合并/已括号覆色的 `Rc`（零解析/零转换/
    ///   零主高亮器与 md 滤镜缓存改动）；
    /// - 未命中（每 `LineKey`/修订只一次）：
    ///   - Markdown：用**临时 `MarkdownDecor`** 按 lookback 扫描该行，不写主
    ///     `md_decor`（主缓存 key/epoch/切片原样保留）；解析结果按 per-line 哈希修订
    ///     经 [`StyleLineStore`] 合并括号覆色（与普通行同键，可互相复用）；
    ///   - 语法：Extreme 行走 opaque 空样式（零 syntect 解析）；其余**先只读复用**
    ///     主 `Highlighter` 当前缓存 / LRU 快照中同一行（同文档/版本/明暗、行修订
    ///     有效）的 runs + rev，经 [`StyleLineStore`] 与正文行共享（零新建临时
    ///     Highlighter、零 syntect 解析、不改主高亮器 base/pending/epoch/reparse_count）；
    ///     主缓存与快照都不覆盖时才回落**临时 `Highlighter`** 按有界回看（≤
    ///     `HL_LOOKBACK_LINES` 行且回看字节 ≤ 半帧预算）兜底解析。
    ///     Long 钉头行仍走背景异步结果；Extreme 恒空样式不阻塞 UI。
    pub(super) fn sticky_row_styles(&mut self, row: usize) -> StyleRuns {
        if row >= self.buffer.line_count() {
            return empty_style_runs();
        }
        let chars_range = bracket_chars_range(&self.bracket_char_depths, row);
        let bracket_rev = {
            let chars = &self.bracket_char_depths[chars_range.clone()];
            effective_bracket_rev(chars, self.bracket_style_rev)
        };
        let line_key = self.buffer.line_key(row);
        let version = self.buffer.version();
        let key = StickyHlKey {
            line: line_key,
            base_rev: if self.md_mode { 0 } else { version },
            md_rev: if self.md_mode { version } else { 0 },
            bracket_rev,
            theme_rev: self.global_style_rev,
        };
        if let Some(runs) = self.sticky_hl_cache.get(key) {
            return runs;
        }
        let runs: StyleRuns = if self.md_mode {
            // 隔离的临时滤镜：扫描结果不写主 md_decor（不推进其 epoch / 不换其窗口切片）。
            let mut tmp = MarkdownDecor::default();
            tmp.set_dark(self.last_theme_dark.unwrap_or(false));
            let (slice, _epoch) =
                tmp.scan_window_with_epoch(&self.buffer, row, row, HL_LOOKBACK_LINES);
            let raw = slice.first().cloned().unwrap_or_default();
            let md_rev = md_runs_style_rev(&raw, self.global_style_rev);
            let style_key = StyleLineKey {
                line: line_key,
                base_rev: md_rev,
                bracket_rev,
                theme_rev: self.global_style_rev,
            };
            let chars = &self.bracket_char_depths[chars_range];
            self.style_store.get_or_build(
                style_key,
                chars,
                &self.bracket_guide_palette,
                || raw,
            )
        } else {
            let len = self.buffer.line_len(row);
            let class = LinePolicy::class_of(len);
            if class == LineClass::Long && self.highlighter.has_syntax() {
                // 背景 Long 行：命中当前上下文的已落地异步结果 → 经 StyleLineStore
                // 共享转换/括号合并并写入 Sticky 缓存；未落地 → 空样式占位**不入缓存**
                // （结果落地后同键重算不再被占位挡住），绝不在此同步解析 Long 整行。
                if !self.long_hl_context_matches() {
                    return empty_style_runs();
                }
                let rows = &self.long_hl.rows;
                let style_store = &mut self.style_store;
                let palette = &self.bracket_guide_palette;
                let global_rev = self.global_style_rev;
                let Some(entry) = rows.get(&row) else {
                    return empty_style_runs();
                };
                if entry.line_key != line_key {
                    return empty_style_runs();
                }
                let style_key = StyleLineKey {
                    line: line_key,
                    base_rev: entry.base_rev,
                    bracket_rev,
                    theme_rev: global_rev,
                };
                let chars = &self.bracket_char_depths[chars_range];
                let raw = &entry.raw;
                let runs = style_store.get_or_build(style_key, chars, palette, || {
                    convert_syntect_runs(raw)
                });
                self.sticky_hl_cache.put(key, runs.clone());
                return runs;
            }
            let expected_dark = self.last_theme_dark.unwrap_or(false);
            if LinePolicy::can_parse_syntect(class)
                && let Some((origin, rev, raw)) =
                    self.highlighter
                        .cached_row_for_reuse(&self.buffer, row, expected_dark)
            {
                // ① 主缓存 / 快照只读命中：与正文同行同修订键经 StyleLineStore 共享
                // （零新建临时 Highlighter、零 syntect parse、不碰主高亮器状态）。
                match origin {
                    CachedRowOrigin::Main => self.sticky_reuse_stats.0 += 1,
                    CachedRowOrigin::Snapshot => self.sticky_reuse_stats.1 += 1,
                }
                let style_key = StyleLineKey {
                    line: line_key,
                    base_rev: rev,
                    bracket_rev,
                    theme_rev: self.global_style_rev,
                };
                let chars = &self.bracket_char_depths[chars_range];
                let runs = self.style_store.get_or_build(
                    style_key,
                    chars,
                    &self.bracket_guide_palette,
                    || convert_syntect_runs(raw),
                );
                self.sticky_hl_cache.put(key, runs.clone());
                return runs;
            }
            if LinePolicy::can_parse_syntect(class) {
                // ② 主缓存与快照都没覆盖该行 → 保留临时 Highlighter 有界兜底解析。
                self.sticky_reuse_stats.2 += 1;
            }
            let base: Vec<(Range<usize>, HighlightStyle)> =
                if !LinePolicy::can_parse_syntect(class) {
                    // Extreme opaque：与主高亮器同口径（空 runs，不调 syntect）。
                    Vec::new()
                } else {
                    let lookback = self.bounded_lookback_before(
                        row,
                        HL_LOOKBACK_LINES,
                        HL_FILL_BUDGET_BYTES / 2,
                    );
                    let mut tmp = Highlighter::new();
                    tmp.set_language(self.language.as_deref());
                    if expected_dark {
                        tmp.set_dark(true);
                    }
                    let (runs_slice, _revs) = tmp.highlight_window_with_revs(
                        &self.buffer,
                        row,
                        row,
                        lookback,
                    );
                    convert_syntect_runs(runs_slice.first().map(Vec::as_slice).unwrap_or(&[]))
                };
            let chars = &self.bracket_char_depths[chars_range];
            if chars.is_empty() {
                Rc::new(base)
            } else {
                Rc::new(render::merge_color_overrides(
                    &base,
                    chars,
                    &self.bracket_guide_palette,
                ))
            }
        };
        self.sticky_hl_cache.put(key, runs.clone());
        runs
    }

    /// 测试：legacy 行窗口（`build_rows_legacy`）优化后结果 vs 旧算法逐项对拍——
    /// 活动行/光标 x/折叠指示/高亮合并层（含「无交集行跳过 merge_highlights 返回
    /// None」与旧「每行 Some(merge_highlights)」输出逐字节对比）及 find 激活叠层。
    #[cfg(test)]
    #[allow(clippy::too_many_arguments)]
    pub(crate) fn test_build_rows_legacy_matches_oracle(
        &mut self,
        window: &mut Window,
        lo: usize,
        hi: usize,
        vis_top: usize,
        show_caret: bool,
        focused: bool,
        cx: &mut Context<Self>,
    ) -> Result<(), String> {
        let rows = self.build_rows_legacy(window, lo, hi, vis_top, show_caret, focused, Some(cx));
        if self.row_count == 0 {
            return if rows.is_empty() {
                Ok(())
            } else {
                Err(format!("row_count=0 应返回空窗口，实得 {} 行", rows.len()))
            };
        }
        let vtotal = self.folds.visual_line_count().max(1);
        let last_v = vtotal - 1;
        let lo = lo.min(last_v);
        let hi = hi.min(last_v);
        if hi < lo {
            return if rows.is_empty() {
                Ok(())
            } else {
                Err(format!("空窗口应返回空，实得 {} 行", rows.len()))
            };
        }
        let expect_len = hi - lo + 1;
        if rows.len() != expect_len {
            return Err(format!("窗口行数 {expect_len}，实得 {}", rows.len()));
        }
        let head = self.selection.head();
        let head_selection_collapsed = self.selection.is_collapsed();
        let sel = self.selection.range();
        let find_active = self.find.is_active(self.buffer.version());
        for (i, rd) in rows.iter().enumerate() {
            let v = lo + i;
            let logical = self.folds.logical_row(v);
            let line_start = self.buffer.line_start(logical);
            let line_end = self.buffer.line_end(logical);
            let active_old = focused
                && head_selection_collapsed
                && head >= line_start
                && head <= line_end;
            if rd.active != active_old {
                return Err(format!(
                    "v={v} active 失配: 优化={} 旧={active_old}",
                    rd.active
                ));
            }
            let caret_old = self.row_caret(window, logical, show_caret);
            if rd.caret != caret_old {
                return Err(format!(
                    "v={v} caret 失配: 优化={:?} 旧={caret_old:?}",
                    rd.caret
                ));
            }
            let folded_old = self.row_folded(window, logical);
            if rd.folded != folded_old {
                return Err(format!(
                    "v={v} folded 失配: 优化={:?} 旧={folded_old:?}",
                    rd.folded
                ));
            }
            // 高亮 oracle：旧实现每行在非坍缩或无同词层时返回
            // `Some(merge_highlights(hl_styles, sel_range, sel_bg, &word_layers))`；
            // 坍缩且无同词层返回 None（= content.highlights）。两者都应等于 rd.highlights()。
            let line_len = line_end.saturating_sub(line_start);
            let word_layers = self.row_word_layers(logical, line_start, line_end, 0, line_len);
            let sel_range = {
                let lo_s = sel.start.max(line_start);
                let hi_s = sel.end.min(line_end);
                (hi_s > lo_s).then(|| (lo_s - line_start)..(hi_s - line_start))
            };
            let mut expected_owned = if head_selection_collapsed && word_layers.is_empty() {
                None
            } else {
                Some(merge_highlights(
                    &rd.content.hl_styles,
                    sel_range,
                    self.sel_bg,
                    &word_layers,
                ))
            };
            // find 激活叠层（旧路径在生产构建顺序中位于选区/同词合并之上）。
            if find_active {
                let ov = self.find_row_overlays(logical);
                if !ov.is_empty() {
                    let base: &[(Range<usize>, HighlightStyle)] = expected_owned
                        .as_deref()
                        .unwrap_or(&rd.content.highlights);
                    expected_owned = Some(render::merge_multi_highlights(base, &ov));
                }
            }
            let expected: &[(Range<usize>, HighlightStyle)] = match &expected_owned {
                Some(v) => v.as_slice(),
                None => rd.content.highlights.as_slice(),
            };
            if rd.highlights() != expected {
                return Err(format!(
                    "v={v} 高亮合并失配: 优化 {} 段 vs 旧 {} 段",
                    rd.highlights().len(),
                    expected.len()
                ));
            }
        }
        Ok(())
    }

    /// 测试：直接走一帧「分片补色」（不经过渲染帧，无 RAF），返回
    /// `(本帧真色起点, 本帧真色终点, 是否已整窗覆盖)`——供确定性回归锁定
    /// 「首帧补顶部、同窗口前缀变长、窗口重变锚、补满即停」的分片状态机。
    #[cfg(test)]
    pub(crate) fn test_fill_step(
        &mut self,
        lo_l: usize,
        hi_l: usize,
        vis_top_l: usize,
    ) -> ((usize, usize), bool) {
        let (_, range, done) = self.syntect_fill_deferred(lo_l, hi_l, vis_top_l);
        (range.unwrap_or((0, 0)), done)
    }
}
