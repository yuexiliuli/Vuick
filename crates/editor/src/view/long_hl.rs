//! 背景 Long 行高亮（`LineClass::Long`：>4096B 且 ≤16384B）。
//!
//! 策略（与 `LinePolicy` 单一真源对齐）：
//! - 请求窗口 `[lo..=hi]`（含 `HL_LOOKBACK_LINES` 回看）出现 Long 行时，UI 线程
//!   **不**再同步调用 syntect；先用已落地的背景结果渲染，未覆盖行保持空样式占位
//!   （占位不写 `RowCache`/`StyleLineStore`，不会冻结成最终样式）。
//! - 后台用 `Buffer` COW 快照 + 隔离 `Highlighter`（同语言/明暗配置）整窗解析
//!   （Normal/Long 正常解析，Extreme 维持 opaque 状态屏障），结果携带
//!   `(doc_id, version, dark, language, style_rev, generation)` 回到主线程；过期即丢。
//! - 单飞/代际：同一窗口在途不重复 spawn；滚动到未覆盖窗口时换代并 spawn 新任务
//!   （旧任务结果因代际失配丢弃）；结果落地仅 `notify` 一次，后续帧直接复用已落地
//!   行样式（经 `StyleLineStore` 高明修订空间键控，不重复转换）。
//! - 解析原点一致性：每条已落地行带 `origin`（产出它的后台请求代际）；接受新结果时
//!   整段覆盖结果区间内全部行（不保留同 `LineKey` 的旧原点行，避免不同解析原点混排）。
//!   可见窗口只有在整窗行都命中同一 `origin` 且行键有效时才渲染；否则整窗空样式占位
//!   并调度新任务（滚动落在已落地结果覆盖范围内则直接复用，不重新解析）。
//! - 编辑版本推进 / 语言 / 明暗 / 文档重置 → 清空已落地结果与在途 pending 并换代。

use std::{
    collections::{HashMap, VecDeque},
    ops::Range,
};

use gpui::{Context, Hsla};

use super::{CodeEditor, HL_LOOKBACK_LINES};
use crate::editor::buffer::LineKey;
use crate::editor::highlight::Highlighter;
use crate::editor::line_stats::{LineClass, LinePolicy};

/// 已落地背景行样式上限（有界 FIFO，防大文档一路滚动常驻增长）。
const LONG_HL_ROWS_CAP: usize = 4096;

/// 背景高亮结果的有效性上下文：任一变化即视为陈旧。
#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct LongHlContext {
    pub(super) doc_id: u64,
    pub(super) version: u64,
    pub(super) dark: bool,
    pub(super) language: Option<String>,
    pub(super) style_rev: u64,
}

/// 单行已落地的背景样式（原始 syntect `(Range, Hsla)` 段 + 专属修订）。
pub(super) struct LongHlRow {
    pub(super) line_key: LineKey,
    /// 产出该行的后台请求代际（解析原点标识）。
    pub(super) origin: u64,
    /// 高明修订空间（`1 << 63`）的基样式修订，避免与主高亮器行修订撞键；
    /// 作为 `StyleLineKey::base_rev` 复用 `StyleLineStore`/`RowCache`。
    pub(super) base_rev: u64,
    pub(super) raw: Vec<(Range<usize>, Hsla)>,
}

struct LongHlPending {
    context: LongHlContext,
    request_lo: usize,
    request_hi: usize,
    generation: u64,
}

struct LongHlResult {
    context: LongHlContext,
    generation: u64,
    install_lo: usize,
    rows: Vec<Vec<(Range<usize>, Hsla)>>,
    worker_parse_count: usize,
}

#[derive(Default)]
pub(super) struct LongHlState {
    pub(super) context: Option<LongHlContext>,
    pub(super) rows: HashMap<usize, LongHlRow>,
    order: VecDeque<usize>,
    pending: Option<LongHlPending>,
    generation: u64,
    next_rev: u64,
    #[cfg(test)]
    spawns: usize,
    #[cfg(test)]
    completed: usize,
    #[cfg(test)]
    landings: usize,
    #[cfg(test)]
    stale_drops: usize,
    #[cfg(test)]
    worker_parse_count: usize,
}

impl LongHlState {
    fn bump_generation(&mut self) {
        self.generation = self.generation.wrapping_add(1).max(1);
    }

    /// 上下文变化：清空已落地行与在途 pending，并换代（旧任务结果作废）。
    fn sync_context(&mut self, context: &LongHlContext) {
        let pending_ctx_changed = self.pending.as_ref().is_some_and(|p| p.context != *context);
        if self.context.as_ref() != Some(context) || pending_ctx_changed {
            let had_state = !self.rows.is_empty() || self.pending.is_some() || self.generation == 0;
            self.rows.clear();
            self.order.clear();
            self.pending = None;
            self.context = Some(context.clone());
            if had_state {
                self.bump_generation();
            }
        }
    }

    /// 显式作废（编辑 / 换语言 / 切明暗 / 文档重置等）。
    pub(super) fn invalidate(&mut self) {
        self.rows.clear();
        self.order.clear();
        self.context = None;
        self.pending = None;
        self.bump_generation();
    }

    fn alloc_rev(&mut self) -> u64 {
        self.next_rev = self.next_rev.wrapping_add(1).max(1);
        (1u64 << 63) | self.next_rev
    }
}

impl CodeEditor {
    /// 当前背景高亮上下文戳（文档身份 + 版本 + 明暗 + 语言 + 全局样式修订）。
    pub(super) fn current_long_hl_context(&self) -> LongHlContext {
        let dark = self
            .last_theme_dark
            .unwrap_or_else(|| self.highlighter.is_dark());
        LongHlContext {
            doc_id: self.buffer.id(),
            version: self.buffer.version(),
            dark,
            language: self.language.clone(),
            style_rev: self.global_style_rev,
        }
    }

    /// 当前上下文是否与已落地背景状态一致（不分配语言字符串的快速比较）。
    pub(super) fn long_hl_context_matches(&self) -> bool {
        let Some(c) = self.long_hl.context.as_ref() else {
            return false;
        };
        let dark = self
            .last_theme_dark
            .unwrap_or_else(|| self.highlighter.is_dark());
        c.doc_id == self.buffer.id()
            && c.version == self.buffer.version()
            && c.dark == dark
            && c.style_rev == self.global_style_rev
            && c.language == self.language
    }

    /// 同步上下文：版本/主题/语言/重置变化时清空已落地结果并换代（渲染前调用）。
    pub(super) fn sync_long_hl_context(&mut self) {
        let context = self.current_long_hl_context();
        self.long_hl.sync_context(&context);
    }

    /// 显式清空背景 Long 行结果与在途请求（编辑/语言/主题/重置入口调用）。
    pub(super) fn invalidate_long_hl(&mut self) {
        self.long_hl.invalidate();
    }

    /// 请求窗口 `[lo_l, hi_l]` 及其回看内是否含 Long 行（廉价 O(rows)）。
    /// Markdown 模式走自己的滤镜窗口扫描，不进入背景 syntect 路径。
    pub(super) fn window_needs_background_long_hl(&self, lo_l: usize, hi_l: usize) -> bool {
        // 无语法（纯文本 .txt 等）不进 syntect：空样式同步路径本就零解析成本。
        if self.md_mode || !self.highlighter.has_syntax() {
            return false;
        }
        let line_count = self.buffer.line_count();
        if line_count == 0 {
            return false;
        }
        let last = line_count - 1;
        let lo = lo_l.saturating_sub(HL_LOOKBACK_LINES).min(last);
        let hi = hi_l.min(last);
        if lo > hi {
            return false;
        }
        for row in lo..=hi {
            if LinePolicy::class_of(self.buffer.line_len(row)) == LineClass::Long {
                return true;
            }
        }
        false
    }

    /// 逻辑行是否为 Long（行分类单一真源）；越界返回 false。
    pub(super) fn row_is_long_line(&self, row: usize) -> bool {
        row < self.buffer.line_count()
            && LinePolicy::class_of(self.buffer.line_len(row)) == LineClass::Long
    }

    /// 逻辑行是否已有与当前上下文/行键匹配的已落地背景样式。
    pub(super) fn long_hl_row_available(&self, row: usize) -> bool {
        if self.md_mode || !self.long_hl_context_matches() {
            return false;
        }
        self.long_hl
            .rows
            .get(&row)
            .is_some_and(|entry| entry.line_key == self.buffer.line_key(row))
    }

    /// Sticky 钉头 Long 行：若未落地则按空闲调度背景任务（有在途任务时跳过，
    /// 等主窗口任务完成后下一帧再接，避免互相顶替导致抖动）。
    pub(super) fn schedule_long_hl_sticky_if_idle(
        &mut self,
        row: usize,
        cx: &mut Context<Self>,
    ) {
        // 先同步上下文：上一版本的陈旧 pending/已落地行不能挡在新上下文调度之前。
        self.sync_long_hl_context();
        if self.md_mode
            || !self.highlighter.has_syntax()
            || !self.row_is_long_line(row)
            || self.long_hl_row_available(row)
        {
            return;
        }
        if self.long_hl.pending.is_some() {
            return;
        }
        self.schedule_long_hl_window(row, row, cx);
    }

    /// 调度（或复用）单个背景 Long 行高亮任务。
    ///
    /// - 同一上下文 + 已覆盖当前请求窗口的在途任务 → 不重复 spawn；
    /// - 请求窗口变化（滚动到未覆盖窗口）→ 换代并 spawn 新任务（旧结果因代际失配丢弃）；
    /// - 后台快照 `Buffer`（COW Rope）与隔离 `Highlighter`，不阻塞 UI。
    pub(super) fn schedule_long_hl_window(
        &mut self,
        lo_l: usize,
        hi_l: usize,
        cx: &mut Context<Self>,
    ) {
        let line_count = self.buffer.line_count();
        if line_count == 0 {
            return;
        }
        let last = line_count - 1;
        let lo_l = lo_l.min(last);
        let hi_l = hi_l.min(last);
        if lo_l > hi_l {
            return;
        }
        let context = self.current_long_hl_context();
        self.long_hl.sync_context(&context);
        if let Some(pending) = self.long_hl.pending.as_ref()
            && pending.context == context
            && pending.request_lo <= lo_l
            && pending.request_hi >= hi_l
        {
            return;
        }
        self.long_hl.bump_generation();
        let generation = self.long_hl.generation;
        self.long_hl.pending = Some(LongHlPending {
            context: context.clone(),
            request_lo: lo_l,
            request_hi: hi_l,
            generation,
        });
        #[cfg(test)]
        {
            self.long_hl.spawns += 1;
        }
        // 安装范围含回看前缀：向后小滚动命中已落地行，不必重算 Long 整行。
        let install_lo = lo_l.saturating_sub(HL_LOOKBACK_LINES).min(last);
        let install_hi = hi_l;
        let buffer = self.buffer.clone();
        let language = context.language.clone();
        let dark = context.dark;
        cx.spawn(async move |this, cx| {
            let result = cx
                .background_executor()
                .spawn(async move {
                    let mut worker = Highlighter::new();
                    worker.set_language(language.as_deref());
                    worker.set_dark(dark);
                    let (runs_slice, _revs) = worker.highlight_window_with_revs(
                        &buffer,
                        install_lo,
                        install_hi,
                        HL_LOOKBACK_LINES,
                    );
                    let rows = runs_slice.to_vec();
                    let worker_parse_count = worker.test_syntect_parse_count();
                    LongHlResult {
                        context,
                        generation,
                        install_lo,
                        rows,
                        worker_parse_count,
                    }
                })
                .await;
            let _ = this.update(cx, |ed, cx| {
                if ed.accept_long_hl_result(result) {
                    cx.notify();
                }
            });
        })
        .detach();
    }

    /// 接收后台结果：仅当上下文与代际仍匹配才安装；否则记陈旧丢弃。
    fn accept_long_hl_result(&mut self, result: LongHlResult) -> bool {
        #[cfg(test)]
        {
            self.long_hl.completed += 1;
            self.long_hl.worker_parse_count += result.worker_parse_count;
        }
        let current = self.current_long_hl_context();
        let pending_matches = self
            .long_hl
            .pending
            .as_ref()
            .is_some_and(|p| p.generation == result.generation);
        let context_ok = !self.md_mode
            && result.context == current
            && result.context.doc_id == self.buffer.id()
            && result.context.version == self.buffer.version();
        if !context_ok || !pending_matches || self.long_hl.generation != result.generation {
            #[cfg(test)]
            {
                self.long_hl.stale_drops += 1;
            }
            // 若陈旧结果正是当前 pending 的代（例如上下文状态在不同步路径变化），
            // 清掉 pending 并返回 true 触发 notify → 下一帧重新同步上下文/调度；
            // 更新的在途任务不受影响（此时不 notify，避免无谓重绘）。
            let cleared_pending = self
                .long_hl
                .pending
                .as_ref()
                .is_some_and(|p| p.generation == result.generation);
            if cleared_pending {
                self.long_hl.pending = None;
            }
            return cleared_pending;
        }
        if self.long_hl.context.as_ref() != Some(&result.context) {
            self.long_hl.context = Some(result.context.clone());
            self.long_hl.rows.clear();
            self.long_hl.order.clear();
        }
        let rev = self.long_hl.alloc_rev();
        let origin = result.generation;
        let line_count = self.buffer.line_count();
        for (i, raw) in result.rows.into_iter().enumerate() {
            let logical = result.install_lo + i;
            if logical >= line_count {
                break;
            }
            let line_key = self.buffer.line_key(logical);
            // 整段覆盖新原点：不保留同 LineKey 旧原点行（跨原点混排会让相邻
            // Normal/Long 行颜色来自不同解析起点）。
            let existed = self
                .long_hl
                .rows
                .insert(
                    logical,
                    LongHlRow {
                        line_key,
                        origin,
                        base_rev: rev,
                        raw,
                    },
                )
                .is_some();
            if !existed {
                self.long_hl.order.push_back(logical);
            }
        }
        while self.long_hl.rows.len() > LONG_HL_ROWS_CAP {
            let Some(old) = self.long_hl.order.pop_front() else {
                break;
            };
            self.long_hl.rows.remove(&old);
        }
        self.long_hl.pending = None;
        // 新结果整段覆盖了可能同 LineKey 的旧原点行（新 base_rev）→ Sticky 缓存键不含
        // origin/base_rev，必须清掉，防 Sticky 钉头继续复用旧原点着色。
        self.sticky_hl_cache.clear();
        #[cfg(test)]
        {
            self.long_hl.landings += 1;
        }
        true
    }
}

#[cfg(test)]
impl CodeEditor {
    /// 测试探针：`(spawns, completed, landings, stale_drops)`。
    pub(crate) fn test_long_hl_stats(&self) -> (usize, usize, usize, usize) {
        (
            self.long_hl.spawns,
            self.long_hl.completed,
            self.long_hl.landings,
            self.long_hl.stale_drops,
        )
    }

    /// 测试探针：后台隔离高亮器累计 syntect parse 次数（全部返回结果，含陈旧）。
    pub(crate) fn test_long_hl_worker_parse_count(&self) -> usize {
        self.long_hl.worker_parse_count
    }

    /// 测试探针：当前已落地背景行条目数。
    pub(crate) fn test_long_hl_installed_rows(&self) -> usize {
        self.long_hl.rows.len()
    }

    /// 测试探针：是否存在在途背景 Long 行请求。
    pub(crate) fn test_long_hl_pending_exists(&self) -> bool {
        self.long_hl.pending.is_some()
    }

    /// 测试入口：走生产 Sticky 空闲调度路径（验证上下文同步/空闲重调度）。
    pub(crate) fn test_schedule_long_hl_sticky_if_idle(
        &mut self,
        row: usize,
        cx: &mut Context<Self>,
    ) {
        self.schedule_long_hl_sticky_if_idle(row, cx);
    }
}
