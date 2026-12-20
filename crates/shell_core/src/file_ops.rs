//! file_ops 纯逻辑——[`PreparedText`] /
//! [`prepare_text`]（读预处理物化产物，纯函数后台线程可跑）/[`is_large_path`]（大文档
//! 后台打开判定）/[`AppModel::set_tab_text`]（会话恢复的未命名选项卡灌文本）。宿主
//! file_ops 流水线的 async / host 段（`load_file_text` / `spawn_progressive_open` /
//! `apply_open_chunk` / `open_file*`）仍留 shell，本模块只承载上述纯逻辑。

use std::path::Path;

use gpui::App;

use config::limits::OPEN_ASYNC_MIN_BYTES;

use crate::host::AppHost;
use crate::model::AppModel;
use editor::RopeExt;
use editor::line_stats::DocumentShape;

/// `prepare_text` 精确形状扫描的字节上限（与 `Buffer::from_parts` 的 2 MiB 口径一致）：
/// 超过后用 O(1) 近似估计，避免同步路径把大文本再多扫一遍；大文档真值由后台生产端
/// （首块 / EOF）经 [`prepare_chunk_text`] / EOF 形状在后台算出后直接接管。
const PREPARE_TEXT_EXACT_SHAPE_MAX_BYTES: usize = 2 * 1024 * 1024;

/// 读盘→归一化→Rope→行宽统计 的打开预处理产物：UI 线程据此 O(1) 装配，
/// 不在 UI 线程做任何 O(n) 重扫。可跨线程（`Rope`/`BTreeMap` 均 `Send`）。
pub struct PreparedText {
    /// 全文 Rope（编辑器 + WyEditor 预览共享，O(1) 克隆）。
    pub rope: ropey::Rope,
    /// 显示行数（`str::lines()` 语义，尾换行不追加行）。
    pub lines: usize,
    /// 字符总数（Unicode 标量）。
    pub chars: usize,
    /// 原文件字节数。
    pub src_len: usize,
    /// 全文最长行（字符数）。
    pub max_line_chars: usize,
    /// 行宽直方图（最宽行 / 横向滚动条量程依据；通常由后台线程算好）。
    pub line_width_histogram: editor::buffer::LineWidthHistogram,
    /// 文档形状（行数、最长行字节/字符数、各类行计数）：与
    /// `DocumentShape::from_rope(&rope)` 一致；由生产端在后台算好，编辑器装配时直接
    /// 接管（不经 UI 线程全扫）。
    pub shape: DocumentShape,
}

/// 由生产端后台算好的**首块**字段构造 [`PreparedText`]（在后台线程调用）：
/// Rope、文档行数（`chunk.hist` 求和，语义同旧 `str::lines().count().max(1)`）、
/// 精确字符数（`TextChunk::chars`，等价 `text.chars().count()`）、最长行、直方图
/// 与 [`DocumentShape::from_str`] 一次性建好；消费端只做 O(1) 所有权接管。
///
/// `hist` / `chars` 须与 `text` 严格对应（`ChunkReader` 的块不变量：块内均为完整行），
/// 否则行数/状态栏计数失真。
pub fn prepare_chunk_text(
    text: String,
    hist: editor::buffer::LineWidthHistogram,
    max_line_chars: usize,
    chars: usize,
) -> PreparedText {
    let src_len = text.len();
    // 块内统计口径：完整行（含 `\n` 终止）的直方图条目数即 old `text.lines().count()`
    // （尾换行不追加行），后缀块（非空无 `\n`）为 1 行；`.max(1)` 保持空块兜底一致。
    let lines = hist.values().sum::<usize>().max(1);
    let rope = ropey::Rope::from(text.as_str());
    let shape = DocumentShape::from_str(text.as_str());
    PreparedText {
        rope,
        lines,
        chars,
        src_len,
        max_line_chars,
        line_width_histogram: hist,
        shape,
    }
}

/// 把归一化文本预处理成编辑器装配产物（纯函数，可在后台线程跑）：
/// Rope::from + 行/字计数 + 行宽直方图 —— 这一整条 O(n) 链路（大文档合计
/// 几百 ms）由调用方决定放在后台线程，UI 线程不再背。
///
/// 大文档（> `LINE_STATS_FULL_MAX_LINES` 行）的**真全量行宽统计**不在本函数（UI
/// 线程打开小档/空兜底/未命名会话槽的公共面）同步计算——那会冻结 UI 线程（126MB/
/// 3.29M 行 debug 35.6s / release 2.37s）；大文档 app 打开走
/// `text_open::open_progress::produce_open_chunks` 后台生产（逐块精确统计，不经本
/// 函数全量）。本函数对越界输入用抽样占位作防线（<1ms），与 `Buffer::new` 的大文档
/// 口径一致（阈值 [`LINE_STATS_FULL_MAX_LINES`]）；正常调用面（受 size/槽界定）仍
/// 是精确全量，行为不变。
pub fn prepare_text(text: String) -> PreparedText {
    let src_len = text.len();
    let t = std::time::Instant::now();
    let lines = text.lines().count().max(1);
    let chars = text.chars().count();
    let counts_ms = t.elapsed().as_millis();
    let t = std::time::Instant::now();
    let rope = ropey::Rope::from(text.as_str());
    let rope_ms = t.elapsed().as_millis();
    let t = std::time::Instant::now();
    let stats_ms;
    let (max_line_chars, line_width_histogram) =
        if rope.lines_len() > editor::buffer::LINE_STATS_FULL_MAX_LINES {
            // 防线（正常调用面不可达：大档 open 不经本函数全量）：抽样占位，<1ms。
            let v = editor::buffer::sample_line_stats(&rope);
            stats_ms = t.elapsed().as_millis();
            v
        } else {
            // 小/中档全量精确（既有行为，逐字节不变）。
            let v = editor::buffer::compute_line_stats(&rope);
            stats_ms = t.elapsed().as_millis();
            v
        };
    // 文档形状：小/中档（≤2 MiB，与旧 `Buffer::from_parts` 精确阈值同口径）精确；超过用
    // O(1) 近似（后续大档打开由后台提供精确形状直接接管）。
    let shape = if src_len <= PREPARE_TEXT_EXACT_SHAPE_MAX_BYTES {
        DocumentShape::from_str(&text)
    } else {
        DocumentShape::estimate_for_parts(rope.lines_len(), max_line_chars)
    };
    if std::env::var_os("MD_OPEN_DEBUG").is_some() {
        eprintln!(
            "[MD_OPEN_DEBUG] 准备文本: 计数(lines+chars)={counts_ms} ms, Rope::from({src_len} B)={rope_ms} ms, compute_line_stats({lines} 行)={stats_ms} ms"
        );
    }
    PreparedText {
        rope,
        lines,
        chars,
        src_len,
        max_line_chars,
        line_width_histogram,
        shape,
    }
}

/// 是否走「后台打开」流水线：按文件大小元数据判断（无需读盘）。
pub fn is_large_path(p: &Path) -> bool {
    std::fs::metadata(p)
        .map(|m| m.len() > OPEN_ASYNC_MIN_BYTES)
        .unwrap_or(false)
}

impl AppModel {
    /// 把文本灌入**已建好**的选项卡（会话恢复的未命名选项卡用）：与宿主
    /// `load_file_text` 走同一条 O(n) 装配管线（`prepare_text` → Rope + 行宽统计 +
    /// 行/字计数），但不设 `file_path`（保持「未命名」语义）、不建 Markdown 预览
    /// （未命名选项卡 = 纯文本）。`make_tab` 已建空编辑器。
    pub fn set_tab_text(&mut self, host: &dyn AppHost, idx: usize, text: String, cx: &mut App) {
        if idx >= self.tabs.len() {
            return;
        }
        self.search_scan = None; // 同一选项卡内容被替换 → 搜索缓存失效
        let PreparedText {
            rope,
            lines,
            chars,
            max_line_chars,
            line_width_histogram,
            src_len: _,
            shape,
        } = prepare_text(text);
        let Some(tab) = self.tabs.get_mut(idx) else { return };
        tab.payload.editor.update(cx, |ed, _cx| {
            // O(1) 装配：与 load_file_text 同款（Rope 共享、统计/形状就地算好，零重扫）。
            ed.set_rope_with_stats_with_shape(
                rope,
                max_line_chars,
                line_width_histogram,
                shape,
            );
            // 未命名选项卡无文件 → 不设语言（保持纯文本高亮缺省）。
            ed.set_language(None);
        });
        // 未命名选项卡正文以编辑器 Rope 为准，不整份镜像到 content（同 load_file_text）。
        tab.payload.content = gpui::SharedString::default();
        tab.payload.line_count = lines;
        tab.payload.char_count = chars;
        tab.payload.cursor_row = 0;
        tab.payload.cursor_col = 0;
        tab.payload.dirty = false;
        host.notify_host(cx);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use editor::buffer::LineWidthHistogram;

    fn hist(entries: &[(usize, usize)]) -> LineWidthHistogram {
        let mut h = LineWidthHistogram::new();
        for (w, c) in entries {
            *h.entry(*w).or_insert(0) += c;
        }
        h
    }

    /// 生产端首块构造器：行数取 `chunk.hist` 求和（与旧 `prep_first_lines_hint` 的
    /// `text.lines().count().max(1)` 同值，含尾换行/幻影空行/无换行后缀块），字符数取
    /// `TextChunk::chars`（与 `text.chars().count()` 同值），形状精确等于 `from_rope`。
    #[test]
    fn prepare_chunk_text_matches_first_chunk_semantics() {
        let cases: [(&str, LineWidthHistogram, usize, usize); 5] = [
            // 完整行（尾换行）：str::lines() 不追加尾幻影行 → 2；chars 含换行。
            ("a\nb\n", hist(&[(1, 2)]), 1, 4),
            // 中间空行 / 连续换行：lines() = ["a", ""] → 2。
            ("a\n\n", hist(&[(1, 1), (0, 1)]), 1, 3),
            // 无换行后缀块：单行（字符宽度单位/字符数含中文）。
            ("suffix中文", hist(&[(10, 1)]), 6, 8),
            ("\n", hist(&[(0, 1)]), 0, 1),
            // 空块兜底：行数 max(1)，形状仍为空文档 1 行空串。
            ("", LineWidthHistogram::new(), 0, 0),
        ];
        for (text, h, mx, chars) in cases {
            let old_lines = text.lines().count().max(1);
            let old_chars = text.chars().count();
            assert_eq!(chars, old_chars, "用例 chars 口径应与旧路径一致: {text:?}");
            let prep = prepare_chunk_text(text.to_string(), h, mx, chars);
            assert_eq!(prep.lines, old_lines, "行数应与旧 prep 口径一致: {text:?}");
            assert_eq!(prep.chars, old_chars, "字符数应与旧路径一致: {text:?}");
            assert_eq!(prep.src_len, text.len());
            assert_eq!(prep.rope, ropey::Rope::from(text));
            assert_eq!(
                prep.shape,
                DocumentShape::from_rope(&prep.rope),
                "首块形状应精确等于 from_rope: {text:?}"
            );
        }
    }

    #[test]
    fn prepare_text_shape_matches_from_rope() {
        let mut cases: Vec<String> = ["", "a", "a\n", "a\nb", "\n\n", "中文\r\n尾行\n"]
            .iter()
            .map(|s| s.to_string())
            .collect();
        cases.push("x".repeat(3000));
        for text in cases {
            let prep = prepare_text(text.clone());
            assert_eq!(
                prep.shape,
                DocumentShape::from_rope(&prep.rope),
                "prepare_text 形状应精确等于 from_rope: {:.40}",
                text
            );
        }
    }
}
